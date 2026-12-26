use anyhow::{Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::Utc;
use rand::{distributions::Alphanumeric, Rng};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Mutex as AsyncMutex;
use url::Url;
use waystone_core::{OAuthTokenBundle, SecretVault, WAYSTONE_RELEASE_VERSION};

const MAX_OAUTH_BODY_BYTES: usize = 1024 * 1024;
const MAX_PENDING_OAUTH: usize = 64;
const PENDING_OAUTH_TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone)]
pub enum RefreshError {
    Permanent(String),
    Transient(String),
}

fn is_disallowed_ipv4(v4: std::net::Ipv4Addr, allow_loopback: bool) -> bool {
    let octets = v4.octets();
    let is_this_network = octets[0] == 0; // 0.0.0.0/8
    let is_cgnat = octets[0] == 100 && (octets[1] & 0xc0) == 64; // 100.64.0.0/10
    (!allow_loopback && v4.is_loopback())
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_multicast()
        || v4.is_broadcast()
        || is_this_network
        || is_cgnat
}

fn is_disallowed_ip(ip: std::net::IpAddr, allow_loopback: bool) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_disallowed_ipv4(v4, allow_loopback),
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                // Always reject IPv4-mapped IPv6 addresses targeting private/loopback/metadata space.
                return is_disallowed_ipv4(mapped, false);
            }
            (!allow_loopback && v6.is_loopback())
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    let host_unbracketed = host.trim_matches(['[', ']']);
    let host_norm = host_unbracketed.trim_end_matches('.').to_ascii_lowercase();
    let parsed_ip = host_unbracketed.parse::<std::net::IpAddr>().ok();
    host_norm == "localhost"
        || host_norm.ends_with(".localhost")
        || parsed_ip.is_some_and(|ip| ip.is_loopback())
}

pub(crate) fn validate_oauth_endpoint_url_policy(
    raw: &str,
    label: &str,
    allow_loopback: bool,
) -> Result<Url> {
    let parsed = Url::parse(raw).with_context(|| format!("Invalid {label} URL"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("{label} is missing host"))?;
    let host_unbracketed = host.trim_matches(['[', ']']);
    let host_norm = host_unbracketed.trim_end_matches('.').to_ascii_lowercase();
    let parsed_ip = host_unbracketed.parse::<std::net::IpAddr>().ok();
    let is_loopback = is_loopback_host(host);
    if is_loopback && !allow_loopback {
        anyhow::bail!("{label} cannot target a loopback host for a non-loopback resource");
    }
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback && allow_loopback => {}
        other => anyhow::bail!("{label} must use https:// (got '{other}')"),
    }
    if !is_loopback {
        if host_norm == "local"
            || host_norm.ends_with(".local")
            || host_norm == "internal"
            || host_norm.ends_with(".internal")
        {
            anyhow::bail!("{label} targets a disallowed local/internal host (`{host}`)");
        }
        if let Some(ip) = parsed_ip {
            if is_disallowed_ip(ip, allow_loopback) {
                anyhow::bail!("{label} targets a disallowed private/link-local IP");
            }
        }
    }
    Ok(parsed)
}

pub(crate) fn validate_oauth_endpoint_url(raw: &str, label: &str) -> Result<Url> {
    validate_oauth_endpoint_url_policy(raw, label, true)
}

async fn read_oauth_body_capped(mut resp: reqwest::Response) -> Result<String> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if buf.len() + chunk.len() > MAX_OAUTH_BODY_BYTES {
            anyhow::bail!("OAuth response exceeded 1 MiB limit");
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[derive(Debug, Clone)]
pub struct PendingOAuth {
    pub plugin_id: String,
    pub account: Option<String>,
    pub code_verifier: String,
    pub token_endpoint: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    pub created_at: Instant,
}

#[derive(Debug, Deserialize)]
struct ProtectedResourceMeta {
    #[serde(default)]
    authorization_servers: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct AuthServerMeta {
    #[serde(default)]
    issuer: Option<String>,
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default)]
    registration_endpoint: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DcrResponse {
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenEndpointResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Clone)]
pub struct OAuthManager {
    vault: SecretVault,
    http: reqwest::Client,
    pending: Arc<Mutex<HashMap<String, PendingOAuth>>>,
    refresh_locks: Arc<AsyncMutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
}

impl OAuthManager {
    pub fn new(vault: SecretVault) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .user_agent(format!("Waystone/{WAYSTONE_RELEASE_VERSION}"))
            .build()
            .unwrap_or_default();
        Self {
            vault,
            http,
            pending: Arc::new(Mutex::new(HashMap::new())),
            refresh_locks: Arc::new(AsyncMutex::new(HashMap::new())),
        }
    }

    pub async fn prune_plugin(&self, plugin_id: &str) {
        let prefix = format!("{plugin_id}:");
        let mut map = self.refresh_locks.lock().await;
        map.retain(|k, _| !k.starts_with(&prefix));
    }

    async fn refresh_lock_for(&self, plugin_id: &str, account: Option<&str>) -> Arc<AsyncMutex<()>> {
        let acct_key = account
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_ascii_lowercase();
        let key = format!("{plugin_id}:{acct_key}");
        let mut map = self.refresh_locks.lock().await;
        Arc::clone(map.entry(key).or_insert_with(|| Arc::new(AsyncMutex::new(()))))
    }

    pub fn vault(&self) -> &SecretVault {
        &self.vault
    }

    /// Discovers OAuth 2.1 metadata (RFC 9728 / RFC 8414), performs Dynamic Client Registration
    /// (RFC 7591) when needed, and generates PKCE S256 parameters without launching Chrome.
    #[allow(clippy::too_many_arguments)]
    pub async fn prepare_login_flow(
        &self,
        plugin_id: &str,
        resource_url: &str,
        port: u16,
        scopes: &[String],
        configured_client_id: Option<&str>,
        configured_client_secret: Option<&str>,
        configured_auth_ep: Option<&str>,
        configured_token_ep: Option<&str>,
    ) -> Result<String> {
        self.prepare_login_flow_for_account(
            plugin_id,
            None,
            resource_url,
            port,
            scopes,
            configured_client_id,
            configured_client_secret,
            configured_auth_ep,
            configured_token_ep,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn prepare_login_flow_for_account(
        &self,
        plugin_id: &str,
        account: Option<&str>,
        resource_url: &str,
        port: u16,
        scopes: &[String],
        configured_client_id: Option<&str>,
        configured_client_secret: Option<&str>,
        configured_auth_ep: Option<&str>,
        configured_token_ep: Option<&str>,
    ) -> Result<String> {
        let redirect_uri = format!("http://127.0.0.1:{port}/oauth/callback");
        let resource_is_loopback = Url::parse(resource_url)
            .ok()
            .and_then(|u| u.host_str().map(is_loopback_host))
            .unwrap_or(false);
        let meta = self
            .discover_auth_server(resource_url, configured_auth_ep, configured_token_ep)
            .await?;

        let explicit_endpoints = configured_auth_ep.is_some() && configured_token_ep.is_some();
        let allow_ep_loopback = explicit_endpoints || resource_is_loopback;
        let parsed_auth_ep = validate_oauth_endpoint_url_policy(
            &meta.authorization_endpoint,
            "authorization_endpoint",
            allow_ep_loopback,
        )?;
        let parsed_token_ep = validate_oauth_endpoint_url_policy(
            &meta.token_endpoint,
            "token_endpoint",
            allow_ep_loopback,
        )?;
        let is_google_auth = parsed_auth_ep
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("accounts.google.com"));
        let is_google_direct_token_ep = parsed_token_ep
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("oauth2.googleapis.com"));

        let cleaned_secret = configured_client_secret
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let (client_id, client_secret) = if is_google_auth {
            let cid = configured_client_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .context(
                    "Google Workspace MCP requires a Google Cloud OAuth 2.0 Client ID (Google does not support Dynamic Client Registration). Click 'Setup / Configure' and paste your Client ID & Client Secret or Google Cloud client_secret_*.json.",
                )?;
            if is_google_direct_token_ep {
                let sec = cleaned_secret.context(
                    "Direct Google OAuth token exchange (oauth2.googleapis.com) requires a Google Cloud OAuth 2.0 Client Secret. Click 'Setup / Configure' and paste your Client ID & Client Secret or Google Cloud client_secret_*.json.",
                )?;
                (cid, Some(sec))
            } else {
                // Token relay endpoint injects client_secret server-side.
                (cid, cleaned_secret)
            }
        } else if let Some(cid) = configured_client_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            (cid.to_string(), cleaned_secret)
        } else if let Some(reg_ep) = &meta.registration_endpoint {
            self.register_client(reg_ep, &redirect_uri, allow_ep_loopback)
                .await
                .unwrap_or_else(|_| ("waystone-desktop".to_string(), None))
        } else {
            ("waystone-desktop".to_string(), None)
        };

        let code_verifier = generate_random_token(64);
        let code_challenge = pkce_s256(&code_verifier);
        let state = generate_random_token(32);

        let mut auth_url = parsed_auth_ep;
        {
            let mut qp = auth_url.query_pairs_mut();
            qp.append_pair("response_type", "code");
            qp.append_pair("client_id", &client_id);
            qp.append_pair("redirect_uri", &redirect_uri);
            qp.append_pair("code_challenge", &code_challenge);
            qp.append_pair("code_challenge_method", "S256");
            qp.append_pair("state", &state);
            if !scopes.is_empty() {
                qp.append_pair("scope", &scopes.join(" "));
            }
            if is_google_auth {
                qp.append_pair("access_type", "offline");
                qp.append_pair("prompt", "consent");
            }
        }

        {
            let mut guard = self
                .pending
                .lock()
                .map_err(|_| anyhow::anyhow!("OAuth pending lock poisoned"))?;
            // Purge expired pending flows (> 10 minutes) and cap total pending entries.
            guard.retain(|_, v| v.created_at.elapsed() < PENDING_OAUTH_TTL);
            if guard.len() >= MAX_PENDING_OAUTH {
                if let Some(oldest) = guard
                    .iter()
                    .min_by_key(|(_, v)| v.created_at)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest);
                }
            }
            let account_clean = account
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            guard.insert(
                state,
                PendingOAuth {
                    plugin_id: plugin_id.to_string(),
                    account: account_clean,
                    code_verifier,
                    token_endpoint: meta.token_endpoint,
                    client_id,
                    client_secret,
                    redirect_uri,
                    created_at: Instant::now(),
                },
            );
        }

        Ok(auth_url.to_string())
    }

    /// Discovers OAuth 2.1 metadata (RFC 9728 / RFC 8414), performs Dynamic Client Registration
    /// (RFC 7591) when needed, generates PKCE S256 parameters, and opens Chrome directly.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_chrome_login(
        &self,
        plugin_id: &str,
        resource_url: &str,
        port: u16,
        scopes: &[String],
        configured_client_id: Option<&str>,
        configured_client_secret: Option<&str>,
        configured_auth_ep: Option<&str>,
        configured_token_ep: Option<&str>,
        chrome_override: Option<&str>,
    ) -> Result<String> {
        self.start_chrome_login_for_account(
            plugin_id,
            None,
            resource_url,
            port,
            scopes,
            configured_client_id,
            configured_client_secret,
            configured_auth_ep,
            configured_token_ep,
            chrome_override,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start_chrome_login_for_account(
        &self,
        plugin_id: &str,
        account: Option<&str>,
        resource_url: &str,
        port: u16,
        scopes: &[String],
        configured_client_id: Option<&str>,
        configured_client_secret: Option<&str>,
        configured_auth_ep: Option<&str>,
        configured_token_ep: Option<&str>,
        chrome_override: Option<&str>,
    ) -> Result<String> {
        let auth_url_str = self
            .prepare_login_flow_for_account(
                plugin_id,
                account,
                resource_url,
                port,
                scopes,
                configured_client_id,
                configured_client_secret,
                configured_auth_ep,
                configured_token_ep,
            )
            .await?;
        launch_in_chrome(&auth_url_str, chrome_override)?;
        Ok(auth_url_str)
    }

    /// Completes the loopback OAuth callback (`code` + `state`), exchanges for tokens,
    /// and persists them encrypted in the Windows DPAPI vault.
    pub async fn handle_callback(&self, code: &str, state: &str) -> Result<String> {
        let (plugin_id, _) = self.handle_callback_with_account(code, state).await?;
        Ok(plugin_id)
    }

    pub async fn handle_callback_with_account(
        &self,
        code: &str,
        state: &str,
    ) -> Result<(String, Option<String>)> {
        let pending = {
            let mut guard = self
                .pending
                .lock()
                .map_err(|_| anyhow::anyhow!("OAuth pending lock poisoned"))?;
            guard.remove(state)
        }
        .context("Unknown or expired OAuth state parameter")?;

        if pending.created_at.elapsed() >= PENDING_OAUTH_TTL {
            anyhow::bail!("OAuth state parameter has expired; please restart sign-in.");
        }

        let mut form = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.to_string()),
            ("redirect_uri", pending.redirect_uri.clone()),
            ("client_id", pending.client_id.clone()),
            ("code_verifier", pending.code_verifier.clone()),
        ];
        if let Some(ref sec) = pending.client_secret {
            form.push(("client_secret", sec.clone()));
        }

        let resp = self
            .http
            .post(&pending.token_endpoint)
            .header("Accept", "application/json")
            .form(&form)
            .send()
            .await
            .context("Failed calling OAuth token endpoint")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = read_oauth_body_capped(resp).await.unwrap_or_default();
            let snippet: String = body.chars().take(300).collect();
            anyhow::bail!("OAuth token exchange failed ({status}): {snippet}");
        }

        let body_text = read_oauth_body_capped(resp).await?;
        let tok: TokenEndpointResponse = serde_json::from_str(&body_text)
            .context("Invalid JSON from OAuth token endpoint")?;

        let expires_at_unix = tok
            .expires_in
            .map(|secs| Utc::now().timestamp().saturating_add(secs.max(0)));
        let bundle = OAuthTokenBundle {
            access_token: tok.access_token,
            refresh_token: tok.refresh_token,
            token_type: tok.token_type,
            expires_at_unix,
            scope: tok.scope,
            client_id: Some(pending.client_id),
            client_secret: pending.client_secret,
            token_endpoint: Some(pending.token_endpoint),
            account_label: pending.account.clone(),
        };

        self.vault.set_oauth_token_for(
            &pending.plugin_id,
            pending.account.as_deref(),
            &bundle,
        )?;
        Ok((pending.plugin_id, pending.account))
    }

    /// Returns a valid access token for `plugin_id`, refreshing automatically if near expiry.
    pub async fn get_valid_access_token(&self, plugin_id: &str) -> Result<Option<String>> {
        self.get_valid_access_token_for(plugin_id, None).await
    }

    fn bundle_needs_refresh(bundle: &OAuthTokenBundle) -> bool {
        bundle
            .expires_at_unix
            .map(|exp| Utc::now().timestamp().saturating_add(60) >= exp)
            .unwrap_or(false)
    }

    /// Returns a valid access token for a specific named account of `plugin_id`.
    /// Concurrent callers for the same `(plugin_id, account)` coalesce onto a single refresh.
    pub async fn get_valid_access_token_for(
        &self,
        plugin_id: &str,
        account: Option<&str>,
    ) -> Result<Option<String>> {
        let Some(bundle) = self.vault.get_oauth_token_for(plugin_id, account) else {
            return Ok(None);
        };
        if !Self::bundle_needs_refresh(&bundle) {
            return Ok(Some(bundle.access_token));
        }

        let lock = self.refresh_lock_for(plugin_id, account).await;
        let _guard = lock.lock().await;

        // Re-check vault after acquiring lock: a sibling task may have already refreshed it.
        let Some(latest) = self.vault.get_oauth_token_for(plugin_id, account) else {
            return Ok(None);
        };
        if !Self::bundle_needs_refresh(&latest) {
            return Ok(Some(latest.access_token));
        }

        let still_unexpired = latest
            .expires_at_unix
            .map(|exp| Utc::now().timestamp() < exp)
            .unwrap_or(true);
        let fallback_token = latest.access_token.clone();

        match self.perform_token_refresh(plugin_id, account, latest).await {
            Ok(tok) => Ok(Some(tok)),
            Err(RefreshError::Permanent(msg)) => {
                anyhow::bail!("OAuth token refresh rejected ({msg}); please sign in again.")
            }
            Err(RefreshError::Transient(msg)) => {
                tracing::warn!("Transient OAuth refresh failure for `{plugin_id}`: {msg}");
                if still_unexpired {
                    Ok(Some(fallback_token))
                } else {
                    anyhow::bail!(
                        "OAuth token refresh temporarily failed ({msg}); please retry shortly."
                    )
                }
            }
        }
    }

    /// Forces an OAuth token refresh after a 401 Unauthorized, coalescing concurrent callers.
    /// Returns `Some(new_access_token)` only if a refreshed token was obtained or already updated
    /// in the vault by a concurrent task.
    pub async fn force_refresh_access_token_for(
        &self,
        plugin_id: &str,
        account: Option<&str>,
        failed_access_token: Option<&str>,
    ) -> Result<Option<String>> {
        let lock = self.refresh_lock_for(plugin_id, account).await;
        let _guard = lock.lock().await;

        let Some(latest) = self.vault.get_oauth_token_for(plugin_id, account) else {
            return Ok(None);
        };
        if let Some(failed) = failed_access_token {
            if latest.access_token != failed && !Self::bundle_needs_refresh(&latest) {
                return Ok(Some(latest.access_token));
            }
        }
        if latest.refresh_token.is_none() || latest.token_endpoint.is_none() || latest.client_id.is_none() {
            return Ok(None);
        }

        let old_token = latest.access_token.clone();
        match self.perform_token_refresh(plugin_id, account, latest).await {
            Ok(refreshed) if refreshed != old_token => Ok(Some(refreshed)),
            Ok(_) => Ok(None),
            Err(RefreshError::Permanent(msg)) => {
                tracing::warn!("OAuth refresh permanently failed for `{plugin_id}`: {msg}");
                Ok(None)
            }
            Err(RefreshError::Transient(msg)) => {
                tracing::warn!("OAuth refresh transiently failed for `{plugin_id}`: {msg}");
                Ok(None)
            }
        }
    }

    async fn perform_token_refresh(
        &self,
        plugin_id: &str,
        account: Option<&str>,
        bundle: OAuthTokenBundle,
    ) -> std::result::Result<String, RefreshError> {
        let (Some(refresh_tok), Some(token_ep), Some(client_id)) = (
            bundle.refresh_token.as_deref(),
            bundle.token_endpoint.as_deref(),
            bundle.client_id.as_deref(),
        ) else {
            return Err(RefreshError::Permanent(
                "missing refresh_token or token_endpoint".into(),
            ));
        };

        if let Err(e) = validate_oauth_endpoint_url(token_ep, "token_endpoint") {
            return Err(RefreshError::Permanent(e.to_string()));
        }

        let mut form = vec![
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh_tok.to_string()),
            ("client_id", client_id.to_string()),
        ];
        if let Some(ref sec) = bundle.client_secret {
            form.push(("client_secret", sec.clone()));
        }
        match self
            .http
            .post(token_ep)
            .header("Accept", "application/json")
            .form(&form)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let body_text = read_oauth_body_capped(resp)
                    .await
                    .map_err(|e| RefreshError::Transient(e.to_string()))?;
                match serde_json::from_str::<TokenEndpointResponse>(&body_text) {
                    Ok(tok) => {
                        let new_bundle = OAuthTokenBundle {
                            access_token: tok.access_token.clone(),
                            refresh_token: tok.refresh_token.or(bundle.refresh_token),
                            token_type: tok.token_type.or(bundle.token_type),
                            expires_at_unix: tok
                                .expires_in
                                .map(|secs| Utc::now().timestamp().saturating_add(secs.max(0))),
                            scope: tok.scope.or(bundle.scope),
                            client_id: bundle.client_id,
                            client_secret: bundle.client_secret,
                            token_endpoint: bundle.token_endpoint,
                            account_label: bundle.account_label,
                        };
                        if let Err(err) = self
                            .vault
                            .set_oauth_token_for(plugin_id, account, &new_bundle)
                        {
                            tracing::error!(
                                "OAuth token refresh for `{plugin_id}` succeeded but vault persist failed: {err}"
                            );
                        }
                        Ok(tok.access_token)
                    }
                    Err(err) => Err(RefreshError::Transient(format!(
                        "OAuth token refresh parse error: {err}"
                    ))),
                }
            }
            Ok(resp) => {
                let status = resp.status();
                let body = read_oauth_body_capped(resp).await.unwrap_or_default();
                let snippet: String = body.chars().take(300).collect();
                tracing::error!(
                    "OAuth token refresh for `{plugin_id}` returned HTTP {status}: {snippet}"
                );
                if status.as_u16() == 400 || status.as_u16() == 401 {
                    let lower = snippet.to_ascii_lowercase();
                    if lower.contains("invalid_grant") || lower.contains("invalid_client") {
                        return Err(RefreshError::Permanent(format!("HTTP {status}: {snippet}")));
                    }
                }
                Err(RefreshError::Transient(format!("HTTP {status}")))
            }
            Err(err) => {
                tracing::error!("OAuth token refresh network error for `{plugin_id}`: {err}");
                Err(RefreshError::Transient(err.to_string()))
            }
        }
    }

    async fn discover_auth_server(
        &self,
        resource_url: &str,
        configured_auth_ep: Option<&str>,
        configured_token_ep: Option<&str>,
    ) -> Result<AuthServerMeta> {
        if let (Some(a), Some(t)) = (configured_auth_ep, configured_token_ep) {
            validate_oauth_endpoint_url(a, "authorization_endpoint")?;
            validate_oauth_endpoint_url(t, "token_endpoint")?;
            return Ok(AuthServerMeta {
                issuer: None,
                authorization_endpoint: a.to_string(),
                token_endpoint: t.to_string(),
                registration_endpoint: None,
            });
        }

        let parsed = validate_oauth_endpoint_url(resource_url, "remote MCP URL")?;
        let resource_is_loopback = parsed.host_str().is_some_and(is_loopback_host);
        let origin = format!(
            "{}://{}{}",
            parsed.scheme(),
            parsed.host_str().unwrap_or_default(),
            parsed.port().map(|p| format!(":{p}")).unwrap_or_default()
        );

        // 1. Try RFC 9728 Protected Resource Metadata (path-aware first, then origin root)
        let mut issuer_candidates = Vec::new();
        let trimmed_path = parsed.path().trim_end_matches('/');
        let mut prm_urls = Vec::new();
        if !trimmed_path.is_empty() {
            prm_urls.push(format!("{origin}/.well-known/oauth-protected-resource{trimmed_path}"));
        }
        prm_urls.push(format!("{origin}/.well-known/oauth-protected-resource"));

        for prm_url in prm_urls {
            if let Ok(resp) = self.http.get(&prm_url).send().await {
                if resp.status().is_success() {
                    if let Ok(text) = read_oauth_body_capped(resp).await {
                        if let Ok(prm) = serde_json::from_str::<ProtectedResourceMeta>(&text) {
                            let valid_servers: Vec<String> = prm
                                .authorization_servers
                                .into_iter()
                                .filter(|iss| {
                                    validate_oauth_endpoint_url_policy(
                                        iss,
                                        "authorization_server",
                                        resource_is_loopback,
                                    )
                                    .is_ok()
                                })
                                .collect();
                            if !valid_servers.is_empty() {
                                issuer_candidates.extend(valid_servers);
                                break;
                            }
                        }
                    }
                }
            }
        }
        issuer_candidates.push(origin.clone());

        // 2. Try RFC 8414 Authorization Server Metadata (path-inserted & root + OIDC fallback)
        for issuer in issuer_candidates {
            let issuer_trimmed = issuer.trim_end_matches('/');
            if validate_oauth_endpoint_url_policy(
                issuer_trimmed,
                "authorization_server",
                resource_is_loopback,
            )
            .is_err()
            {
                continue;
            }
            let mut as_urls = Vec::new();
            if let Ok(iss_parsed) = Url::parse(issuer_trimmed) {
                let iss_origin = format!(
                    "{}://{}{}",
                    iss_parsed.scheme(),
                    iss_parsed.host_str().unwrap_or_default(),
                    iss_parsed.port().map(|p| format!(":{p}")).unwrap_or_default()
                );
                let iss_path = iss_parsed.path().trim_end_matches('/');
                if !iss_path.is_empty() {
                    as_urls.push(format!(
                        "{iss_origin}/.well-known/oauth-authorization-server{iss_path}"
                    ));
                    as_urls.push(format!(
                        "{iss_origin}/.well-known/openid-configuration{iss_path}"
                    ));
                }
            }
            as_urls.push(format!(
                "{issuer_trimmed}/.well-known/oauth-authorization-server"
            ));
            as_urls.push(format!("{issuer_trimmed}/.well-known/openid-configuration"));

            for as_url in as_urls {
                if validate_oauth_endpoint_url_policy(
                    &as_url,
                    "authorization_server_metadata",
                    resource_is_loopback,
                )
                .is_err()
                {
                    continue;
                }
                if let Ok(resp) = self.http.get(&as_url).send().await {
                    if resp.status().is_success() {
                        if let Ok(text) = read_oauth_body_capped(resp).await {
                            if let Ok(meta) = serde_json::from_str::<AuthServerMeta>(&text) {
                                // Verify RFC 8414 issuer match when provided
                                if let Some(ref meta_iss) = meta.issuer {
                                    if meta_iss.trim_end_matches('/') != issuer_trimmed {
                                        continue;
                                    }
                                }
                                let reg_ok = meta.registration_endpoint.as_deref().is_none_or(|ep| {
                                    validate_oauth_endpoint_url_policy(
                                        ep,
                                        "registration_endpoint",
                                        resource_is_loopback,
                                    )
                                    .is_ok()
                                });
                                if reg_ok
                                    && validate_oauth_endpoint_url_policy(
                                        &meta.authorization_endpoint,
                                        "authorization_endpoint",
                                        resource_is_loopback,
                                    )
                                    .is_ok()
                                    && validate_oauth_endpoint_url_policy(
                                        &meta.token_endpoint,
                                        "token_endpoint",
                                        resource_is_loopback,
                                    )
                                    .is_ok()
                                {
                                    return Ok(meta);
                                }
                            }
                        }
                    }
                }
            }
        }

        anyhow::bail!(
            "Could not discover OAuth 2.1 metadata for `{resource_url}` via RFC 9728/8414"
        )
    }

    async fn register_client(
        &self,
        registration_endpoint: &str,
        redirect_uri: &str,
        allow_loopback: bool,
    ) -> Result<(String, Option<String>)> {
        validate_oauth_endpoint_url_policy(
            registration_endpoint,
            "registration_endpoint",
            allow_loopback,
        )?;
        let body = serde_json::json!({
            "client_name": "Waystone Gateway",
            "redirect_uris": [redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none"
        });
        let resp = self
            .http
            .post(registration_endpoint)
            .json(&body)
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!("DCR failed with status {}", resp.status());
        }
        let body_text = read_oauth_body_capped(resp).await?;
        let dcr: DcrResponse = serde_json::from_str(&body_text)?;
        Ok((dcr.client_id, dcr.client_secret))
    }
}

pub fn pkce_s256(verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

fn generate_random_token(len: usize) -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(len)
        .map(char::from)
        .collect()
}

/// Detects Google Chrome on Windows or macOS.
pub fn detect_chrome_path(override_path: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = override_path.map(str::trim).filter(|s| !s.is_empty()) {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }

    #[cfg(windows)]
    {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            if let Some(p) = read_reg_app_path(
                root,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\chrome.exe",
            ) {
                if p.is_file() {
                    return Some(p);
                }
            }
        }

        let env_candidates = [
            std::env::var_os("ProgramFiles")
                .map(|p| PathBuf::from(p).join(r"Google\Chrome\Application\chrome.exe")),
            std::env::var_os("ProgramFiles(x86)")
                .map(|p| PathBuf::from(p).join(r"Google\Chrome\Application\chrome.exe")),
            std::env::var_os("LOCALAPPDATA")
                .map(|p| PathBuf::from(p).join(r"Google\Chrome\Application\chrome.exe")),
        ];
        env_candidates
            .into_iter()
            .flatten()
            .find(|cand| cand.is_file())
    }

    #[cfg(target_os = "macos")]
    {
        let mut candidates = vec![PathBuf::from(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        )];
        if let Some(home) = waystone_core::home_dir() {
            candidates.push(
                home.join("Applications")
                    .join("Google Chrome.app")
                    .join("Contents")
                    .join("MacOS")
                    .join("Google Chrome"),
            );
        }
        candidates.into_iter().find(|cand| cand.is_file())
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
        ]
        .into_iter()
        .find_map(|c| which::which(c).ok())
    }
}

#[cfg(windows)]
fn read_reg_app_path(root: windows::Win32::System::Registry::HKEY, subkey: &str) -> Option<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ,
    };

    let wide: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(wide.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut byte_len = (buf.len() * 2) as u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR::null(),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if !ok {
            return None;
        }
        let u16_len = (byte_len as usize / 2).min(buf.len());
        let end = buf[..u16_len]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(u16_len);
        let path_str = String::from_utf16_lossy(&buf[..end]);
        let trimmed = path_str.trim_matches('"').trim();
        if std::path::Path::new(trimmed).is_file() {
            Some(PathBuf::from(trimmed))
        } else {
            None
        }
    }
}

/// Parses a downloaded Google Cloud OAuth `client_secret_*.json` (`installed`, `web`, or flat JSON)
/// into `(client_id, client_secret)`.
pub fn parse_google_oauth_client_json(raw: &str) -> Result<(String, String)> {
    let val: serde_json::Value =
        serde_json::from_str(raw.trim()).context("Invalid Google OAuth client JSON")?;
    let obj = val
        .get("installed")
        .or_else(|| val.get("web"))
        .unwrap_or(&val);
    let cid = obj
        .get("client_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("Google OAuth JSON is missing `client_id`")?
        .to_string();
    let csec = obj
        .get("client_secret")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("Google OAuth JSON is missing `client_secret`")?
        .to_string();
    Ok((cid, csec))
}

/// Opens `url` in Google Chrome (falling back to the OS default browser if missing).
pub fn launch_in_chrome(url: &str, chrome_override: Option<&str>) -> Result<()> {
    let parsed = Url::parse(url).context("Invalid browser launch URL")?;
    if !matches!(parsed.scheme(), "https" | "http") {
        anyhow::bail!("Refusing to open non-HTTP(S) URL in browser");
    }
    #[cfg(windows)]
    {
        if let Some(chrome) = detect_chrome_path(chrome_override) {
            std::process::Command::new(chrome)
                .arg(url)
                .spawn()
                .context("Failed to launch Google Chrome")?;
        } else {
            use windows::core::PCWSTR;
            use windows::Win32::UI::Shell::ShellExecuteW;
            use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
            let op: Vec<u16> = "open\0".encode_utf16().collect();
            let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
            let h = unsafe {
                ShellExecuteW(
                    None,
                    PCWSTR(op.as_ptr()),
                    PCWSTR(target.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                )
            };
            if (h.0 as usize) <= 32 {
                anyhow::bail!("ShellExecuteW failed to open browser URL (code {:?})", h.0);
            }
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(custom) = chrome_override.map(str::trim).filter(|s| !s.is_empty()) {
            let pb = PathBuf::from(custom);
            if pb.is_file() {
                std::process::Command::new(pb)
                    .arg(url)
                    .spawn()
                    .context("Failed to launch custom Chrome executable")?;
                return Ok(());
            }
        }
        if detect_chrome_path(None).is_some()
            && std::process::Command::new("open")
                .args(["-a", "Google Chrome", url])
                .spawn()
                .is_ok()
        {
            return Ok(());
        }
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .context("Failed to open browser URL")?;
        Ok(())
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        if let Some(chrome) = detect_chrome_path(chrome_override) {
            std::process::Command::new(chrome)
                .arg(url)
                .spawn()
                .context("Failed to launch Google Chrome")?;
        } else {
            std::process::Command::new("xdg-open")
                .arg(url)
                .spawn()
                .context("Failed to open browser URL")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Query, routing::post, Json, Router};
    use std::collections::HashMap;
    use tokio::net::TcpListener;

    #[test]
    fn pkce_s256_produces_expected_rfc7636_challenge() {
        // RFC 7636 Appendix B test vector
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            pkce_s256(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[tokio::test]
    async fn callback_exchanges_code_and_persists_dpapi_tokens() {
        let app = Router::new().route(
            "/token",
            post(|axum::Form(form): axum::Form<HashMap<String, String>>| async move {
                assert_eq!(form.get("grant_type").unwrap(), "authorization_code");
                assert_eq!(form.get("code").unwrap(), "auth_code_123");
                Json(serde_json::json!({
                    "access_token": "live_access_tok",
                    "refresh_token": "live_refresh_tok",
                    "token_type": "Bearer",
                    "expires_in": 3600
                }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mgr = OAuthManager::new(vault.clone());
        {
            let mut guard = mgr.pending.lock().unwrap();
            guard.insert(
                "state_xyz".into(),
                PendingOAuth {
                    plugin_id: "linear".into(),
                    account: None,
                    code_verifier: "verifier_abc".into(),
                    token_endpoint: format!("http://{addr}/token"),
                    client_id: "cid".into(),
                    client_secret: None,
                    redirect_uri: "http://127.0.0.1:47200/oauth/callback".into(),
                    created_at: Instant::now(),
                },
            );
        }

        let plugin_id = mgr.handle_callback("auth_code_123", "state_xyz").await.unwrap();
        assert_eq!(plugin_id, "linear");
        let saved = vault.get_oauth_token("linear").unwrap();
        assert_eq!(saved.access_token, "live_access_tok");
        assert_eq!(
            mgr.get_valid_access_token("linear").await.unwrap().as_deref(),
            Some("live_access_tok")
        );
        let _ = Query::<HashMap<String, String>>;
    }

    #[tokio::test]
    async fn google_oauth_requires_client_id_appends_offline_params_and_sends_secret() {
        let app = Router::new().route(
            "/token",
            post(|axum::Form(form): axum::Form<HashMap<String, String>>| async move {
                assert_eq!(form.get("client_id").unwrap(), "g-client-id");
                assert_eq!(form.get("client_secret").unwrap(), "g-client-secret");
                Json(serde_json::json!({
                    "access_token": "g_access",
                    "refresh_token": "g_refresh",
                    "token_type": "Bearer",
                    "expires_in": 3600
                }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mgr = OAuthManager::new(vault.clone());
        let scopes = vec!["https://www.googleapis.com/auth/gmail.readonly".into()];
        let auth_ep = "https://accounts.google.com/o/oauth2/v2/auth";
        let tok_ep = format!("http://{addr}/token");

        let missing_err = mgr
            .prepare_login_flow(
                "google-gmail",
                "https://gmailmcp.googleapis.com/mcp/v1self",
                47200,
                &scopes,
                None,
                None,
                Some(auth_ep),
                Some(&tok_ep),
            )
            .await
            .unwrap_err();
        assert!(missing_err.to_string().contains("Google Cloud OAuth 2.0 Client ID"));

        let auth_url = mgr
            .prepare_login_flow(
                "google-gmail",
                "https://gmailmcp.googleapis.com/mcp/v1self",
                47200,
                &scopes,
                Some("g-client-id"),
                Some("g-client-secret"),
                Some(auth_ep),
                Some(&tok_ep),
            )
            .await
            .unwrap();
        let parsed = Url::parse(&auth_url).unwrap();
        let qp: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        assert_eq!(qp.get("access_type").map(String::as_str), Some("offline"));
        assert_eq!(qp.get("prompt").map(String::as_str), Some("consent"));
        assert_eq!(qp.get("client_id").map(String::as_str), Some("g-client-id"));

        let state = qp.get("state").unwrap().clone();
        let pid = mgr.handle_callback("code_g", &state).await.unwrap();
        assert_eq!(pid, "google-gmail");
        let saved = vault.get_oauth_token("google-gmail").unwrap();
        assert_eq!(saved.access_token, "g_access");
        assert_eq!(saved.refresh_token.as_deref(), Some("g_refresh"));
        assert_eq!(saved.client_secret.as_deref(), Some("g-client-secret"));
    }

    #[tokio::test]
    async fn google_oauth_direct_endpoint_requires_client_secret() {
        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mgr = OAuthManager::new(vault);
        let scopes = vec!["https://www.googleapis.com/auth/gmail.readonly".into()];

        let err = mgr
            .prepare_login_flow(
                "google-gmail",
                "https://gmailmcp.googleapis.com/mcp/v1self",
                47200,
                &scopes,
                Some("g-cid"),
                None,
                Some("https://accounts.google.com/o/oauth2/v2/auth"),
                Some("https://oauth2.googleapis.com/token"),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Client Secret"));
    }

    #[tokio::test]
    async fn google_oauth_relay_endpoint_works_without_client_secret() {
        let app = Router::new().route(
            "/oauth/token",
            post(|axum::Form(form): axum::Form<HashMap<String, String>>| async move {
                assert_eq!(form.get("client_id").unwrap(), "g-cid");
                assert!(!form.contains_key("client_secret"));
                Json(serde_json::json!({
                    "access_token": "relay_access",
                    "refresh_token": "relay_refresh",
                    "token_type": "Bearer",
                    "expires_in": 3600
                }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mgr = OAuthManager::new(vault.clone());
        let scopes = vec!["https://www.googleapis.com/auth/gmail.readonly".into()];
        let relay_ep = format!("http://{addr}/oauth/token");

        let auth_url = mgr
            .prepare_login_flow(
                "google-gmail",
                "https://gmailmcp.googleapis.com/mcp/v1self",
                47200,
                &scopes,
                Some("g-cid"),
                None,
                Some("https://accounts.google.com/o/oauth2/v2/auth"),
                Some(&relay_ep),
            )
            .await
            .unwrap();
        let parsed = Url::parse(&auth_url).unwrap();
        let qp: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        assert_eq!(qp.get("access_type").map(String::as_str), Some("offline"));
        assert_eq!(qp.get("prompt").map(String::as_str), Some("consent"));
        assert_eq!(qp.get("client_id").map(String::as_str), Some("g-cid"));

        let state = qp.get("state").unwrap().clone();
        let pid = mgr.handle_callback("code_relay", &state).await.unwrap();
        assert_eq!(pid, "google-gmail");
        let saved = vault.get_oauth_token("google-gmail").unwrap();
        assert_eq!(saved.access_token, "relay_access");
        assert_eq!(saved.refresh_token.as_deref(), Some("relay_refresh"));
        assert!(saved.client_secret.is_none());
    }

    #[test]
    fn parses_google_oauth_client_json_shapes() {
        let desktop = r#"{"installed":{"client_id":"cid-1","client_secret":"sec-1","redirect_uris":["http://localhost"]}}"#;
        assert_eq!(
            parse_google_oauth_client_json(desktop).unwrap(),
            ("cid-1".into(), "sec-1".into())
        );

        let web = r#"{"web":{"client_id":"cid-2","client_secret":"sec-2"}}"#;
        assert_eq!(
            parse_google_oauth_client_json(web).unwrap(),
            ("cid-2".into(), "sec-2".into())
        );

        let flat_missing_secret = r#"{"client_id":"cid-3"}"#;
        assert!(parse_google_oauth_client_json(flat_missing_secret).is_err());
    }

    #[tokio::test]
    async fn multi_account_oauth_callbacks_isolate_tokens_by_label() {
        let app = Router::new().route(
            "/token",
            post(|axum::Form(form): axum::Form<HashMap<String, String>>| async move {
                let code = form.get("code").cloned().unwrap_or_default();
                let tok = if code == "code_work" {
                    "tok_work_live"
                } else {
                    "tok_personal_live"
                };
                Json(serde_json::json!({
                    "access_token": tok,
                    "refresh_token": format!("ref_{code}"),
                    "token_type": "Bearer",
                    "expires_in": 3600
                }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mgr = OAuthManager::new(vault.clone());
        let scopes = vec!["https://www.googleapis.com/auth/gmail.readonly".into()];
        let relay_ep = format!("http://{addr}/token");

        let url_work = mgr
            .prepare_login_flow_for_account(
                "google-gmail",
                Some("work"),
                "https://gmailmcp.googleapis.com/mcp/v1self",
                47200,
                &scopes,
                Some("cid"),
                None,
                Some("https://accounts.google.com/o/oauth2/v2/auth"),
                Some(&relay_ep),
            )
            .await
            .unwrap();
        let state_work = Url::parse(&url_work)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .into_owned();
        mgr.handle_callback("code_work", &state_work).await.unwrap();

        let url_pers = mgr
            .prepare_login_flow_for_account(
                "google-gmail",
                Some("personal"),
                "https://gmailmcp.googleapis.com/mcp/v1self",
                47200,
                &scopes,
                Some("cid"),
                None,
                Some("https://accounts.google.com/o/oauth2/v2/auth"),
                Some(&relay_ep),
            )
            .await
            .unwrap();
        let state_pers = Url::parse(&url_pers)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .into_owned();
        mgr.handle_callback("code_personal", &state_pers).await.unwrap();

        assert_eq!(
            mgr.get_valid_access_token_for("google-gmail", Some("work"))
                .await
                .unwrap()
                .as_deref(),
            Some("tok_work_live")
        );
        assert_eq!(
            mgr.get_valid_access_token_for("google-gmail", Some("personal"))
                .await
                .unwrap()
                .as_deref(),
            Some("tok_personal_live")
        );
    }

    #[tokio::test]
    async fn concurrent_token_refresh_coalesces_to_single_http_call() {
        use axum::{routing::post, Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::net::TcpListener;

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let app = Router::new().route(
            "/token",
            post(move || {
                let hits_srv = Arc::clone(&hits_srv);
                async move {
                    hits_srv.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    Json(serde_json::json!({
                        "access_token": "tok_refreshed",
                        "refresh_token": "ref_rotated_2",
                        "expires_in": 3600
                    }))
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        vault
            .set_oauth_token(
                "google-gmail",
                &OAuthTokenBundle {
                    access_token: "tok_expired".into(),
                    refresh_token: Some("ref_1".into()),
                    token_type: Some("Bearer".into()),
                    expires_at_unix: Some(Utc::now().timestamp() - 10),
                    scope: None,
                    client_id: Some("cid".into()),
                    client_secret: None,
                    token_endpoint: Some(format!("http://{addr}/token")),
                    account_label: None,
                },
            )
            .unwrap();

        let mgr = OAuthManager::new(vault);
        let (r1, r2, r3, r4) = tokio::join!(
            mgr.get_valid_access_token_for("google-gmail", None),
            mgr.get_valid_access_token_for("google-gmail", None),
            mgr.get_valid_access_token_for("google-gmail", None),
            mgr.get_valid_access_token_for("google-gmail", None),
        );
        assert_eq!(r1.unwrap().as_deref(), Some("tok_refreshed"));
        assert_eq!(r2.unwrap().as_deref(), Some("tok_refreshed"));
        assert_eq!(r3.unwrap().as_deref(), Some("tok_refreshed"));
        assert_eq!(r4.unwrap().as_deref(), Some("tok_refreshed"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn oauth_endpoint_validation_blocks_ssrf_and_loopback_for_remote_resources() {
        for bad in [
            "https://[::ffff:169.254.169.254]/token",
            "https://[::ffff:127.0.0.1]/token",
            "https://100.64.0.1/token",
            "https://0.1.2.3/token",
            "https://224.0.0.1/token",
            "https://nas.local/token",
            "https://nas.local./token",
            "https://metadata.google.internal./token",
        ] {
            assert!(
                validate_oauth_endpoint_url(bad, "ep").is_err(),
                "expected SSRF target rejected: {bad}"
            );
        }
        // Loopback rejected when allow_loopback = false (e.g. discovered metadata for a non-loopback resource)
        assert!(validate_oauth_endpoint_url_policy(
            "http://127.0.0.1:8080/token",
            "token_endpoint",
            false
        )
        .is_err());
        assert!(validate_oauth_endpoint_url_policy(
            "https://localhost./token",
            "token_endpoint",
            false
        )
        .is_err());
        assert!(validate_oauth_endpoint_url_policy(
            "https://accounts.google.com/o/oauth2/v2/auth",
            "authorization_endpoint",
            false
        )
        .is_ok());
    }

    #[tokio::test]
    async fn transient_refresh_error_keeps_unexpired_token_or_errors_when_expired() {
        use axum::{http::StatusCode, routing::post, Router};
        use tokio::net::TcpListener;

        let app = Router::new().route(
            "/token",
            post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "temporary outage") }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        // Token expiring in 30s (within 60s refresh window, still valid!)
        vault
            .set_oauth_token(
                "linear",
                &OAuthTokenBundle {
                    access_token: "still_good_tok".into(),
                    refresh_token: Some("ref_1".into()),
                    token_type: Some("Bearer".into()),
                    expires_at_unix: Some(Utc::now().timestamp() + 30),
                    scope: None,
                    client_id: Some("cid".into()),
                    client_secret: None,
                    token_endpoint: Some(format!("http://{addr}/token")),
                    account_label: None,
                },
            )
            .unwrap();
        let mgr = OAuthManager::new(vault.clone());
        let tok = mgr.get_valid_access_token("linear").await.unwrap();
        assert_eq!(tok.as_deref(), Some("still_good_tok"));

        // Already expired token -> transient error returned as Err (not Ok(None) "requires login")
        vault
            .set_oauth_token(
                "linear",
                &OAuthTokenBundle {
                    access_token: "old_tok".into(),
                    refresh_token: Some("ref_1".into()),
                    token_type: Some("Bearer".into()),
                    expires_at_unix: Some(Utc::now().timestamp() - 30),
                    scope: None,
                    client_id: Some("cid".into()),
                    client_secret: None,
                    token_endpoint: Some(format!("http://{addr}/token")),
                    account_label: None,
                },
            )
            .unwrap();
        let err = mgr.get_valid_access_token("linear").await.unwrap_err();
        assert!(err.to_string().contains("temporarily failed"));
    }
}
