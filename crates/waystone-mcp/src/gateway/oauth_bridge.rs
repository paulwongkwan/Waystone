use anyhow::{Context, Result};
use url::Url;
use waystone_core::{
    AppConfig, AuthMode, PluginRuntime,
    PluginUserConfig,
};

use crate::protocol::TransportError;
use crate::transport::http::HttpAuth;

use super::*;
impl McpGateway {
    pub async fn start_plugin_oauth(&self, plugin_id: &str) -> Result<String> {
        self.start_plugin_oauth_for_account(plugin_id, None).await
    }

    /// Starts Chrome OAuth 2.1 login for an OAuth-enabled remote plugin under an optional named account.
    pub async fn start_plugin_oauth_for_account(
        &self,
        plugin_id: &str,
        account: Option<&str>,
    ) -> Result<String> {
        let manifest = self
            .all_manifests()
            .into_iter()
            .find(|m| m.id == plugin_id)
            .with_context(|| format!("Unknown plugin `{plugin_id}`"))?;
        let cfg = self.config_snapshot();
        let user_cfg = cfg.plugins.get(plugin_id).cloned().unwrap_or_default();

        let PluginRuntime::RemoteHttp { url, auth_mode } = &manifest.runtime else {
            anyhow::bail!("Plugin `{plugin_id}` does not use remote HTTP/OAuth");
        };
        let AuthMode::OAuth2 {
            scopes,
            client_id,
            authorization_endpoint,
            token_endpoint,
        } = auth_mode
        else {
            anyhow::bail!("Plugin `{plugin_id}` does not use OAuth2");
        };

        let cid = self.resolved_oauth_client_id_with(plugin_id, &cfg, &user_cfg, client_id.as_deref());
        let csec = self.resolved_oauth_client_secret(plugin_id);
        let using_relay = self.uses_manifest_oauth_relay(
            plugin_id,
            cid.as_deref(),
            client_id.as_deref(),
            token_endpoint.as_deref(),
        );
        let effective_token_ep = if plugin_id.starts_with("google-") && !using_relay {
            Some("https://oauth2.googleapis.com/token")
        } else {
            token_endpoint.as_deref()
        };
        let effective_csec = if using_relay { None } else { csec.as_deref() };
        let clean_account = account
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        self.append_plugin_log(
            plugin_id,
            format!(
                "Starting Chrome OAuth login (account: {})",
                clean_account.as_deref().unwrap_or("default")
            ),
        );
        self.oauth
            .start_chrome_login_for_account(
                plugin_id,
                clean_account.as_deref(),
                url,
                cfg.effective_port(),
                scopes,
                cid.as_deref(),
                effective_csec,
                authorization_endpoint.as_deref(),
                effective_token_ep,
                cfg.chrome_path.as_deref(),
            )
            .await
    }

    pub fn resolved_oauth_client_id(&self, plugin_id: &str) -> Option<String> {
        let cfg = self.config_snapshot();
        let user_cfg = cfg.plugins.get(plugin_id).cloned().unwrap_or_default();
        let manifest_cid = self
            .all_manifests_from_cfg(&cfg)
            .into_iter()
            .find(|m| m.id == plugin_id)
            .and_then(|m| match m.runtime {
                PluginRuntime::RemoteHttp {
                    auth_mode: AuthMode::OAuth2 { client_id, .. },
                    ..
                } => client_id,
                _ => None,
            });
        self.resolved_oauth_client_id_with(plugin_id, &cfg, &user_cfg, manifest_cid.as_deref())
    }

    fn resolved_oauth_client_id_with(
        &self,
        plugin_id: &str,
        cfg: &AppConfig,
        user_cfg: &PluginUserConfig,
        manifest_client_id: Option<&str>,
    ) -> Option<String> {
        user_cfg
            .oauth_client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                if plugin_id.starts_with("google-") {
                    cfg.plugins
                        .get("google-workspace")
                        .and_then(|c| c.oauth_client_id.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .or_else(|| self.vault.get("secret:google-workspace:OAUTH_CLIENT_ID"))
                } else {
                    None
                }
            })
            .or_else(|| {
                manifest_client_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
    }

    fn uses_manifest_oauth_relay(
        &self,
        plugin_id: &str,
        effective_cid: Option<&str>,
        manifest_cid: Option<&str>,
        token_endpoint: Option<&str>,
    ) -> bool {
        let is_non_google_direct_ep = token_endpoint
            .and_then(|ep| Url::parse(ep).ok())
            .and_then(|u| {
                u.host_str()
                    .map(|h| !h.eq_ignore_ascii_case("oauth2.googleapis.com"))
            })
            .unwrap_or(false);
        let matches_manifest_cid = match (
            effective_cid.map(str::trim).filter(|s| !s.is_empty()),
            manifest_cid.map(str::trim).filter(|s| !s.is_empty()),
        ) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
        is_non_google_direct_ep && matches_manifest_cid && !self.has_oauth_client_secret(plugin_id)
    }

    pub fn resolved_oauth_client_secret(&self, plugin_id: &str) -> Option<String> {
        self.vault
            .get(&format!("oauth_client_secret:{plugin_id}"))
            .or_else(|| {
                if plugin_id.starts_with("google-") {
                    self.vault.get("secret:google-workspace:OAUTH_CLIENT_SECRET")
                } else {
                    None
                }
            })
    }

    pub fn has_oauth_client_secret(&self, plugin_id: &str) -> bool {
        self.resolved_oauth_client_secret(plugin_id).is_some()
    }

    pub fn last_plugin_error(&self, plugin_id: &str) -> Option<String> {
        self.read_plugin_errors().get(plugin_id).cloned()
    }

    pub fn plugin_auth_requirement(&self, plugin_id: &str) -> PluginAuthRequirement {
        let Some(manifest) = self
            .all_manifests()
            .into_iter()
            .find(|m| m.id == plugin_id)
        else {
            return PluginAuthRequirement::Ready;
        };

        match &manifest.runtime {
            PluginRuntime::RemoteHttp {
                auth_mode:
                    AuthMode::OAuth2 {
                        client_id,
                        token_endpoint,
                        ..
                    },
                ..
            } => {
                let has_pat = self
                    .vault
                    .get(&format!("pat:{plugin_id}"))
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false);
                if self.vault.has_oauth_token(plugin_id) || has_pat {
                    return PluginAuthRequirement::Ready;
                }
                if plugin_id.starts_with("google-") {
                    let effective_cid = self.resolved_oauth_client_id(plugin_id);
                    let using_relay = self.uses_manifest_oauth_relay(
                        plugin_id,
                        effective_cid.as_deref(),
                        client_id.as_deref(),
                        token_endpoint.as_deref(),
                    );
                    if !using_relay
                        && (effective_cid.is_none() || !self.has_oauth_client_secret(plugin_id))
                    {
                        return PluginAuthRequirement::NeedsGoogleOAuthCredentials;
                    }
                }
                PluginAuthRequirement::NeedsOAuthLogin
            }
            PluginRuntime::RemoteHttp {
                auth_mode: AuthMode::BearerSecret { secret_key, .. }
                    | AuthMode::HeaderSecret { secret_key, .. },
                ..
            } if manifest.secret_required => {
                let configured = self
                    .vault
                    .get(&format!("secret:{plugin_id}:{secret_key}"))
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false);
                if configured {
                    PluginAuthRequirement::Ready
                } else {
                    PluginAuthRequirement::NeedsRequiredSecret
                }
            }
            PluginRuntime::Stdio { env_keys, .. }
                if manifest.secret_required && !env_keys.is_empty() =>
            {
                let configured = env_keys.iter().any(|k| {
                    self.vault
                        .get(&format!("secret:{plugin_id}:{k}"))
                        .map(|v| !v.trim().is_empty())
                        .unwrap_or(false)
                });
                if configured {
                    PluginAuthRequirement::Ready
                } else {
                    PluginAuthRequirement::NeedsRequiredSecret
                }
            }
            _ => PluginAuthRequirement::Ready,
        }
    }

    /// Completes the OAuth callback, refreshes and indexes tools for the authenticated plugin,
    /// clears or records any refresh error, and notifies listeners.
    pub async fn complete_oauth_callback(
        &self,
        code: &str,
        oauth_state: &str,
    ) -> Result<(String, std::result::Result<usize, String>)> {
        let (plugin_id, account) = self
            .oauth
            .handle_callback_with_account(code, oauth_state)
            .await?;
        if let Some(acct) = account {
            let _ = self.update_config(|c| {
                c.plugins
                    .entry(plugin_id.clone())
                    .or_default()
                    .active_oauth_account = Some(acct);
            });
        }
        let refresh_res = match self.refresh_plugin_tools(&plugin_id).await {
            Ok(count) => Ok(count),
            Err(err) => {
                let msg = err.to_string();
                tracing::warn!("Tool refresh after OAuth callback `{plugin_id}`: {msg}");
                self.write_plugin_errors()
                    .insert(plugin_id.clone(), msg.clone());
                Err(msg)
            }
        };
        self.notify_plugins_changed();
        Ok((plugin_id, refresh_res))
    }

    pub(super) async fn with_oauth_retry<T, F, Fut>(
        &self,
        plugin_id: &str,
        url: &str,
        auth_mode: &AuthMode,
        auth: Option<&HttpAuth>,
        op: F,
    ) -> Result<T>
    where
        F: Fn(Option<HttpAuth>) -> Fut,
        Fut: std::future::Future<Output = Result<T>>,
    {
        match op(auth.cloned()).await {
            Ok(v) => Ok(v),
            Err(err)
                if matches!(auth_mode, AuthMode::OAuth2 { .. })
                    && err
                        .downcast_ref::<TransportError>()
                        .is_some_and(TransportError::is_unauthorized) =>
            {
                let failed_tok = match auth {
                    Some(HttpAuth::Bearer(t)) => Some(t.as_str()),
                    _ => None,
                };
                let acct = self.active_plugin_oauth_account(plugin_id);
                if let Ok(Some(new_tok)) = self
                    .oauth
                    .force_refresh_access_token_for(plugin_id, acct.as_deref(), failed_tok)
                    .await
                {
                    self.http_client.invalidate_session(url, auth).await;
                    let fresh_auth = HttpAuth::Bearer(new_tok);
                    op(Some(fresh_auth)).await
                } else {
                    Err(err)
                }
            }
            Err(err) => Err(err),
        }
    }
}

