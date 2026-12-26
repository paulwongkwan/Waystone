use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::config::{rename_with_retry, unique_tmp_path, waystone_data_dir};

static CORRUPT_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid mutable reference to an initialized u8.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

struct ZeroizingVec(Vec<u8>);

impl Drop for ZeroizingVec {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.0);
    }
}

/// OAuth token payload stored encrypted via OS-native vault.
#[derive(Clone, Serialize, Deserialize)]
pub struct OAuthTokenBundle {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub token_type: Option<String>,
    #[serde(default)]
    pub expires_at_unix: Option<i64>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub token_endpoint: Option<String>,
    #[serde(default)]
    pub account_label: Option<String>,
}

impl std::fmt::Debug for OAuthTokenBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthTokenBundle")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("token_type", &self.token_type)
            .field("expires_at_unix", &self.expires_at_unix)
            .field("scope", &self.scope)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("token_endpoint", &self.token_endpoint)
            .field("account_label", &self.account_label)
            .finish()
    }
}

/// Windows DPAPI encrypted secret store persisted to `%APPDATA%\Waystone\secrets.bin`.
#[derive(Clone)]
pub struct SecretVault {
    path: PathBuf,
    entries: Arc<Mutex<BTreeMap<String, String>>>,
}

impl SecretVault {
    pub fn open_default() -> Result<Self> {
        Self::open_path(waystone_data_dir().join("secrets.bin"))
    }

    pub fn open_path(path: PathBuf) -> Result<Self> {
        let bak = path.with_extension("bin.bak");
        let entries = if !path.exists() {
            if bak.exists() {
                match Self::load_entries_from_path(&bak, &path) {
                    Ok(map) => {
                        let _ = Self::persist(&path, &map);
                        map
                    }
                    Err(err) => {
                        tracing::error!("Secret vault backup unreadable at {}: {err:#}", bak.display());
                        BTreeMap::new()
                    }
                }
            } else {
                BTreeMap::new()
            }
        } else {
            match Self::load_entries_from_path(&path, &path) {
                Ok(map) => map,
                Err(err) => {
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    let seq = CORRUPT_SEQ.fetch_add(1, Ordering::Relaxed);
                    let corrupt = path.with_extension(format!("bin.corrupt-{stamp}-{seq}"));
                    let _ = std::fs::copy(&path, &corrupt);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(&corrupt, std::fs::Permissions::from_mode(0o600));
                    }
                    tracing::error!(
                        "Secret vault unreadable ({err:#}); saved copy to {}",
                        corrupt.display()
                    );
                    if bak.exists() {
                        match Self::load_entries_from_path(&bak, &path) {
                            Ok(map) => {
                                let _ = Self::persist(&path, &map);
                                map
                            }
                            Err(bak_err) => {
                                tracing::error!("Secret vault backup also unreadable: {bak_err:#}");
                                BTreeMap::new()
                            }
                        }
                    } else {
                        BTreeMap::new()
                    }
                }
            }
        };
        Ok(Self {
            path,
            entries: Arc::new(Mutex::new(entries)),
        })
    }

    fn load_entries_from_path(
        file_path: &Path,
        key_vault_path: &Path,
    ) -> Result<BTreeMap<String, String>> {
        let cipher = std::fs::read(file_path)
            .with_context(|| format!("Failed to read secret vault at {}", file_path.display()))?;
        if cipher.is_empty() {
            anyhow::bail!(
                "Secret vault file at {} is empty (0 bytes)",
                file_path.display()
            );
        }
        let plain = ZeroizingVec(vault_unprotect(key_vault_path, &cipher)?);
        let map: BTreeMap<String, String> = serde_json::from_slice(&plain.0).with_context(|| {
            format!("Failed to parse secret vault JSON at {}", file_path.display())
        })?;
        Ok(map)
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.entries
            .lock()
            .ok()
            .and_then(|map| map.get(key).cloned())
    }

    pub fn set(&self, key: impl Into<String>, value: impl Into<String>) -> Result<()> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| anyhow::anyhow!("Vault lock poisoned"))?;
        let mut next = guard.clone();
        next.insert(key.into(), value.into());
        Self::persist(&self.path, &next)?;
        *guard = next;
        Ok(())
    }

    pub fn remove(&self, key: &str) -> Result<bool> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| anyhow::anyhow!("Vault lock poisoned"))?;
        if !guard.contains_key(key) {
            return Ok(false);
        }
        let mut next = guard.clone();
        next.remove(key);
        Self::persist(&self.path, &next)?;
        *guard = next;
        Ok(true)
    }

    fn normalize_account(account: Option<&str>) -> Option<String> {
        let trimmed = account.map(str::trim).unwrap_or("");
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
            None
        } else {
            let safe: String = trimmed
                .to_ascii_lowercase()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
                .collect();
            if safe.is_empty() || safe == "default" {
                None
            } else {
                Some(safe)
            }
        }
    }

    fn oauth_key(plugin_id: &str, account: Option<&str>) -> String {
        match Self::normalize_account(account) {
            Some(acct) => format!("oauth:{plugin_id}:{acct}"),
            None => format!("oauth:{plugin_id}"),
        }
    }

    pub fn get_oauth_token_for(
        &self,
        plugin_id: &str,
        account: Option<&str>,
    ) -> Option<OAuthTokenBundle> {
        let raw = self.get(&Self::oauth_key(plugin_id, account))?;
        serde_json::from_str(&raw).ok()
    }

    pub fn set_oauth_token_for(
        &self,
        plugin_id: &str,
        account: Option<&str>,
        bundle: &OAuthTokenBundle,
    ) -> Result<()> {
        let mut to_store = bundle.clone();
        to_store.account_label = Self::normalize_account(account).or_else(|| Some("default".into()));
        let raw = serde_json::to_string(&to_store)?;
        self.set(Self::oauth_key(plugin_id, account), raw)
    }

    pub fn remove_oauth_token_for(&self, plugin_id: &str, account: Option<&str>) -> Result<bool> {
        self.remove(&Self::oauth_key(plugin_id, account))
    }

    pub fn has_oauth_token_for(&self, plugin_id: &str, account: Option<&str>) -> bool {
        self.get_oauth_token_for(plugin_id, account).is_some()
    }

    pub fn list_oauth_accounts(&self, plugin_id: &str) -> Vec<String> {
        let legacy_key = format!("oauth:{plugin_id}");
        let named_prefix = format!("oauth:{plugin_id}:");
        let mut accounts = Vec::new();
        if let Ok(guard) = self.entries.lock() {
            if guard.contains_key(&legacy_key) {
                accounts.push("default".to_string());
            }
            for k in guard.keys() {
                if let Some(rest) = k.strip_prefix(&named_prefix) {
                    if !rest.is_empty() && !accounts.iter().any(|a| a == rest) {
                        accounts.push(rest.to_string());
                    }
                }
            }
        }
        accounts.sort_by(|a, b| match (a == "default", b == "default") {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.cmp(b),
        });
        accounts
    }

    pub fn get_oauth_token(&self, plugin_id: &str) -> Option<OAuthTokenBundle> {
        self.get_oauth_token_for(plugin_id, None)
    }

    pub fn set_oauth_token(&self, plugin_id: &str, bundle: &OAuthTokenBundle) -> Result<()> {
        self.set_oauth_token_for(plugin_id, None, bundle)
    }

    pub fn remove_oauth_token(&self, plugin_id: &str) -> Result<bool> {
        self.remove_oauth_token_for(plugin_id, None)
    }

    pub fn has_oauth_token(&self, plugin_id: &str) -> bool {
        !self.list_oauth_accounts(plugin_id).is_empty()
    }

    fn persist(path: &Path, map: &BTreeMap<String, String>) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let plain = ZeroizingVec(serde_json::to_vec(map)?);
        let cipher = vault_protect(path, &plain.0)?;
        let tmp = unique_tmp_path(path, "secrets");
        if let Err(err) = write_secure_file(&tmp, &cipher) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        if path.is_file() {
            // Only refresh `.bak` when the existing primary vault is non-empty and decrypts
            // cleanly, so a corrupt primary file never overwrites a good backup.
            if let Ok(existing_bytes) = std::fs::read(path) {
                let existing_valid = !existing_bytes.is_empty()
                    && vault_unprotect(path, &existing_bytes)
                        .ok()
                        .map(ZeroizingVec)
                        .is_some_and(|existing_plain| {
                            serde_json::from_slice::<BTreeMap<String, String>>(&existing_plain.0)
                                .is_ok()
                        });
                if existing_valid {
                    let bak = path.with_extension("bin.bak");
                    let bak_tmp = unique_tmp_path(&bak, "secrets-bak");
                    if write_secure_file(&bak_tmp, &existing_bytes).is_ok() {
                        if rename_with_retry(&bak_tmp, &bak).is_err() {
                            let _ = std::fs::remove_file(&bak_tmp);
                        }
                    } else {
                        let _ = std::fs::remove_file(&bak_tmp);
                    }
                }
            }
        }
        if let Err(err) = rename_with_retry(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }
}

fn write_secure_file(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    let mut f = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?
    };
    #[cfg(not(unix))]
    let mut f = std::fs::File::create(path)?;
    f.write_all(data)?;
    f.sync_all()?;
    Ok(())
}

#[cfg(windows)]
fn vault_protect(_vault_path: &Path, plain: &[u8]) -> Result<Vec<u8>> {
    dpapi_protect(plain)
}

#[cfg(windows)]
fn vault_unprotect(_vault_path: &Path, cipher: &[u8]) -> Result<Vec<u8>> {
    dpapi_unprotect(cipher)
}

/// Encrypt bytes with Windows DPAPI for the current user and free native allocations.
#[cfg(windows)]
pub fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let desc: Vec<u16> = "Waystone Secret\0".encode_utf16().collect();

    unsafe {
        CryptProtectData(
            &input,
            PCWSTR(desc.as_ptr()),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .context("Windows DPAPI CryptProtectData failed")?;

        if output.pbData.is_null() {
            if output.cbData == 0 {
                return Ok(Vec::new());
            }
            anyhow::bail!("Windows DPAPI CryptProtectData returned null output buffer");
        }
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let result = slice.to_vec();
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        Ok(result)
    }
}

/// Decrypt bytes encrypted by `dpapi_protect` and free native allocations.
#[cfg(windows)]
pub fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .context("Windows DPAPI CryptUnprotectData failed")?;

        if output.pbData.is_null() {
            if output.cbData == 0 {
                return Ok(Vec::new());
            }
            anyhow::bail!("Windows DPAPI CryptUnprotectData returned null output buffer");
        }
        let slice = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = slice.to_vec();
        zeroize_bytes(slice);
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        Ok(result)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
const UNIX_VAULT_MAGIC: &[u8; 4] = b"WSV1";

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn load_key_file(vault_path: &Path) -> Result<Option<[u8; 32]>> {
    let key_path = vault_path.with_extension("key");
    if !key_path.exists() {
        return Ok(None);
    }
    let bytes = ZeroizingVec(std::fs::read(&key_path)?);
    if bytes.0.len() != 32 {
        anyhow::bail!(
            "Secret vault key file at {} has invalid length {}",
            key_path.display(),
            bytes.0.len()
        );
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes.0);
    Ok(Some(key))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn write_key_file(vault_path: &Path, key: &[u8; 32]) -> Result<()> {
    let key_path = vault_path.with_extension("key");
    if let Some(parent) = key_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = unique_tmp_path(&key_path, "key");
    if let Err(err) = write_secure_file(&tmp, key) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = rename_with_retry(&tmp, &key_path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn load_or_create_key_file(vault_path: &Path) -> Result<[u8; 32]> {
    use rand::RngCore;

    let key_path = vault_path.with_extension("key");
    if key_path.exists() {
        let bytes = ZeroizingVec(std::fs::read(&key_path)?);
        if bytes.0.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes.0);
            return Ok(key);
        }
    }
    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    if let Err(err) = write_key_file(vault_path, &key) {
        zeroize_bytes(&mut key);
        return Err(err);
    }
    Ok(key)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn should_use_sandbox_key_file(vault_path: &Path) -> bool {
    if cfg!(test)
        || std::env::var_os("WAYSTONE_DATA_DIR").is_some()
        || std::env::var_os("CI").is_some()
    {
        return true;
    }
    match crate::config::default_appdata_dir() {
        Ok(dir) => dir.join("secrets.bin") != vault_path,
        Err(_) => true,
    }
}

#[cfg(target_os = "macos")]
fn load_unix_key(vault_path: &Path) -> Result<[u8; 32]> {
    let use_sandbox_file = should_use_sandbox_key_file(vault_path);
    if !use_sandbox_file {
        const SERVICE: &str = "com.waystone.gateway";
        const ACCOUNT: &str = "vault-master-key";
        if let Ok(existing) = security_framework::passwords::generic_password(
            security_framework::passwords::PasswordOptions::new_generic_password(SERVICE, ACCOUNT),
        ) {
            let existing = ZeroizingVec(existing);
            if existing.0.len() == 32 {
                let mut key = [0u8; 32];
                key.copy_from_slice(&existing.0);
                return Ok(key);
            }
        }
    }
    load_key_file(vault_path)?
        .ok_or_else(|| anyhow::anyhow!("Secret vault master key not found"))
}

#[cfg(target_os = "macos")]
fn load_or_create_unix_key(vault_path: &Path) -> Result<[u8; 32]> {
    use rand::RngCore;

    let use_sandbox_file = should_use_sandbox_key_file(vault_path);
    if !use_sandbox_file {
        const SERVICE: &str = "com.waystone.gateway";
        const ACCOUNT: &str = "vault-master-key";
        if let Ok(existing) = security_framework::passwords::generic_password(
            security_framework::passwords::PasswordOptions::new_generic_password(SERVICE, ACCOUNT),
        ) {
            let existing = ZeroizingVec(existing);
            if existing.0.len() == 32 {
                let mut key = [0u8; 32];
                key.copy_from_slice(&existing.0);
                return Ok(key);
            }
        }
        if let Ok(Some(key)) = load_key_file(vault_path) {
            return Ok(key);
        }
        let mut key = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut key);
        if security_framework::passwords::set_generic_password(SERVICE, ACCOUNT, &key).is_ok() {
            return Ok(key);
        }
        if let Err(err) = write_key_file(vault_path, &key) {
            zeroize_bytes(&mut key);
            return Err(err);
        }
        return Ok(key);
    }

    load_or_create_key_file(vault_path)
}

#[cfg(target_os = "linux")]
fn decode_hex_key(hex_str: &str) -> Option<[u8; 32]> {
    let trimmed = hex_str.trim();
    if trimmed.len() != 64 {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, chunk) in trimmed.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let pair = std::str::from_utf8(chunk).ok()?;
        key[i] = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(key)
}

#[cfg(target_os = "linux")]
fn encode_hex_key(key: &[u8; 32]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(target_os = "linux")]
fn load_unix_key(vault_path: &Path) -> Result<[u8; 32]> {
    use std::process::Command;

    let use_sandbox_file = should_use_sandbox_key_file(vault_path);
    if use_sandbox_file || vault_path.with_extension("key").exists() {
        return load_key_file(vault_path)?
            .ok_or_else(|| anyhow::anyhow!("Secret vault key file not found"));
    }

    const SERVICE: &str = "com.waystone.gateway";
    const ACCOUNT: &str = "vault-master-key";

    if let Ok(out) = Command::new("secret-tool")
        .args(["lookup", "service", SERVICE, "account", ACCOUNT])
        .output()
    {
        let stdout = ZeroizingVec(out.stdout);
        if out.status.success() {
            if let Some(key) = std::str::from_utf8(&stdout.0)
                .ok()
                .and_then(decode_hex_key)
            {
                return Ok(key);
            }
        }
    }

    anyhow::bail!("Secret vault master key not found in secret service or key file")
}

#[cfg(target_os = "linux")]
fn load_or_create_unix_key(vault_path: &Path) -> Result<[u8; 32]> {
    use rand::RngCore;
    use std::io::Write;
    use std::process::{Command, Stdio};

    let use_sandbox_file = should_use_sandbox_key_file(vault_path);
    if use_sandbox_file || vault_path.with_extension("key").exists() {
        return load_or_create_key_file(vault_path);
    }

    const SERVICE: &str = "com.waystone.gateway";
    const ACCOUNT: &str = "vault-master-key";

    if let Ok(out) = Command::new("secret-tool")
        .args(["lookup", "service", SERVICE, "account", ACCOUNT])
        .output()
    {
        let stdout = ZeroizingVec(out.stdout);
        if out.status.success() {
            if let Some(key) = std::str::from_utf8(&stdout.0)
                .ok()
                .and_then(decode_hex_key)
            {
                return Ok(key);
            }
        }
    }

    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    let hex_bytes = ZeroizingVec(encode_hex_key(&key).into_bytes());

    if let Ok(mut child) = Command::new("secret-tool")
        .args([
            "store",
            "--label=Waystone Vault Master Key",
            "service",
            SERVICE,
            "account",
            ACCOUNT,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&hex_bytes.0);
        }
        if let Ok(status) = child.wait() {
            if status.success() {
                return Ok(key);
            }
        }
    }

    if let Err(err) = write_key_file(vault_path, &key) {
        zeroize_bytes(&mut key);
        return Err(err);
    }
    Ok(key)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn vault_protect(vault_path: &Path, plain: &[u8]) -> Result<Vec<u8>> {
    use aes_gcm::{
        aead::{Aead, KeyInit},
        Aes256Gcm, Nonce,
    };
    use rand::RngCore;

    let mut key = load_or_create_unix_key(vault_path)?;
    let cipher_res = Aes256Gcm::new_from_slice(&key);
    zeroize_bytes(&mut key);
    let cipher = cipher_res.map_err(|_| anyhow::anyhow!("Invalid AES-256 key"))?;
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(nonce, plain)
        .map_err(|_| anyhow::anyhow!("Unix vault AES-GCM encryption failed"))?;

    let mut out = Vec::with_capacity(UNIX_VAULT_MAGIC.len() + nonce_bytes.len() + ct.len());
    out.extend_from_slice(UNIX_VAULT_MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn vault_unprotect(vault_path: &Path, cipher_bytes: &[u8]) -> Result<Vec<u8>> {
    use aes_gcm::{
        aead::{Aead, KeyInit},
        Aes256Gcm, Nonce,
    };

    if cipher_bytes.len() < 16 || &cipher_bytes[..4] != UNIX_VAULT_MAGIC {
        anyhow::bail!("Corrupted or unrecognized Unix secret vault format");
    }
    let mut key = load_unix_key(vault_path)?;
    let cipher_res = Aes256Gcm::new_from_slice(&key);
    zeroize_bytes(&mut key);
    let cipher = cipher_res.map_err(|_| anyhow::anyhow!("Invalid AES-256 key"))?;
    let nonce = Nonce::from_slice(&cipher_bytes[4..16]);
    cipher
        .decrypt(nonce, &cipher_bytes[16..])
        .map_err(|_| anyhow::anyhow!("Unix vault decryption failed (key mismatch)"))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn vault_protect(_vault_path: &Path, _plain: &[u8]) -> Result<Vec<u8>> {
    anyhow::bail!("Unsupported platform: no secure secret vault backend available")
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn vault_unprotect(_vault_path: &Path, _cipher: &[u8]) -> Result<Vec<u8>> {
    anyhow::bail!("Unsupported platform: no secure secret vault backend available")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_and_vault_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let vault_path = dir.path().join("secrets.bin");
        let vault = SecretVault::open_path(vault_path.clone()).unwrap();

        let bundle = OAuthTokenBundle {
            access_token: "tok_abc123".into(),
            refresh_token: Some("ref_xyz789".into()),
            token_type: Some("Bearer".into()),
            expires_at_unix: Some(1_900_000_000),
            scope: Some("read write".into()),
            client_id: Some("cid_1".into()),
            client_secret: None,
            token_endpoint: Some("https://example.com/token".into()),
            account_label: None,
        };
        vault.set_oauth_token("linear", &bundle).unwrap();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert!(std::fs::read(&vault_path).unwrap().starts_with(b"WSV1"));

        let reopened = SecretVault::open_path(vault_path).unwrap();
        let loaded = reopened.get_oauth_token("linear").unwrap();
        assert_eq!(loaded.access_token, "tok_abc123");
        assert_eq!(loaded.refresh_token.as_deref(), Some("ref_xyz789"));
        assert!(reopened.remove_oauth_token("linear").unwrap());
        assert!(!reopened.has_oauth_token("linear"));

        let work_bundle = OAuthTokenBundle {
            access_token: "tok_work".into(),
            ..bundle.clone()
        };
        let personal_bundle = OAuthTokenBundle {
            access_token: "tok_personal".into(),
            ..bundle
        };
        reopened
            .set_oauth_token_for("google-gmail", Some("work"), &work_bundle)
            .unwrap();
        reopened
            .set_oauth_token_for("google-gmail", Some("personal"), &personal_bundle)
            .unwrap();
        assert_eq!(
            reopened.list_oauth_accounts("google-gmail"),
            vec!["personal".to_string(), "work".to_string()]
        );
        assert_eq!(
            reopened
                .get_oauth_token_for("google-gmail", Some("work"))
                .unwrap()
                .access_token,
            "tok_work"
        );
        assert!(reopened
            .remove_oauth_token_for("google-gmail", Some("personal"))
            .unwrap());
        assert_eq!(
            reopened.list_oauth_accounts("google-gmail"),
            vec!["work".to_string()]
        );
    }

    #[test]
    fn vault_creates_bak_and_recovers_from_corrupt_primary() {
        let dir = tempfile::tempdir().unwrap();
        let vault_path = dir.path().join("secrets.bin");
        let bak_path = vault_path.with_extension("bin.bak");
        let vault = SecretVault::open_path(vault_path.clone()).unwrap();

        vault.set("k1", "v1").unwrap();
        vault.set("k2", "v2").unwrap();
        assert!(bak_path.is_file(), "expected secrets.bin.bak after second write");

        // Corrupt the primary file -> open_path should preserve .corrupt-* and recover from .bak
        std::fs::write(&vault_path, b"corrupted-garbage-bytes").unwrap();
        let recovered = SecretVault::open_path(vault_path.clone()).unwrap();
        assert_eq!(recovered.get("k1").as_deref(), Some("v1"));

        let corrupt_files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("bin.corrupt-"))
            .collect();
        assert_eq!(corrupt_files.len(), 1);

        // Recovery persist must NOT have clobbered .bak with the corrupt primary bytes.
        let bak_loaded = SecretVault::load_entries_from_path(&bak_path, &vault_path).unwrap();
        assert_eq!(bak_loaded.get("k1").map(String::as_str), Some("v1"));
    }

    #[test]
    fn zero_byte_vault_triggers_backup_recovery_and_preserves_bak() {
        let dir = tempfile::tempdir().unwrap();
        let vault_path = dir.path().join("secrets.bin");
        let bak_path = vault_path.with_extension("bin.bak");
        let vault = SecretVault::open_path(vault_path.clone()).unwrap();

        vault.set("k1", "v1").unwrap();
        vault.set("k2", "v2").unwrap();
        assert!(bak_path.is_file());

        // Truncate primary to 0 bytes -> must be treated as corrupt and recovered from `.bak`.
        std::fs::write(&vault_path, b"").unwrap();
        let recovered = SecretVault::open_path(vault_path.clone()).unwrap();
        assert_eq!(recovered.get("k1").as_deref(), Some("v1"));

        // `.bak` must still decrypt cleanly (not overwritten with 0 bytes).
        let bak_loaded = SecretVault::load_entries_from_path(&bak_path, &vault_path).unwrap();
        assert_eq!(bak_loaded.get("k1").map(String::as_str), Some("v1"));
    }

    #[test]
    fn set_and_remove_are_transactional_on_persist_failure() {
        let dir = tempfile::tempdir().unwrap();
        let vault_path = dir.path().join("secrets.bin");
        let vault = SecretVault::open_path(vault_path.clone()).unwrap();
        vault.set("existing", "keep").unwrap();

        // Replace file with a directory to force persist failure.
        std::fs::remove_file(&vault_path).unwrap();
        std::fs::create_dir(&vault_path).unwrap();

        assert!(vault.set("new_key", "val").is_err());
        assert_eq!(vault.get("new_key"), None);
        assert_eq!(vault.get("existing").as_deref(), Some("keep"));

        assert!(vault.remove("existing").is_err());
        assert_eq!(vault.get("existing").as_deref(), Some("keep"));
    }
}
