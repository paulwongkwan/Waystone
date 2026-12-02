use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

use crate::config::waystone_data_dir;

/// OAuth token payload stored encrypted via Windows DPAPI.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
        let entries = if path.exists() {
            let cipher = std::fs::read(&path)
                .with_context(|| format!("Failed to read secret vault at {}", path.display()))?;
            if cipher.is_empty() {
                BTreeMap::new()
            } else {
                let plain = dpapi_unprotect(&cipher)?;
                serde_json::from_slice(&plain).unwrap_or_default()
            }
        } else {
            BTreeMap::new()
        };
        Ok(Self {
            path,
            entries: Arc::new(Mutex::new(entries)),
        })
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
        guard.insert(key.into(), value.into());
        Self::persist(&self.path, &guard)
    }

    pub fn remove(&self, key: &str) -> Result<bool> {
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| anyhow::anyhow!("Vault lock poisoned"))?;
        let removed = guard.remove(key).is_some();
        if removed {
            Self::persist(&self.path, &guard)?;
        }
        Ok(removed)
    }

    pub fn get_oauth_token(&self, plugin_id: &str) -> Option<OAuthTokenBundle> {
        let raw = self.get(&format!("oauth:{plugin_id}"))?;
        serde_json::from_str(&raw).ok()
    }

    pub fn set_oauth_token(&self, plugin_id: &str, bundle: &OAuthTokenBundle) -> Result<()> {
        let raw = serde_json::to_string(bundle)?;
        self.set(format!("oauth:{plugin_id}"), raw)
    }

    pub fn remove_oauth_token(&self, plugin_id: &str) -> Result<bool> {
        self.remove(&format!("oauth:{plugin_id}"))
    }

    pub fn has_oauth_token(&self, plugin_id: &str) -> bool {
        self.get_oauth_token(plugin_id).is_some()
    }

    fn persist(path: &Path, map: &BTreeMap<String, String>) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let plain = serde_json::to_vec(map)?;
        let cipher = dpapi_protect(&plain)?;
        let tmp = path.with_extension("bin.tmp");
        std::fs::write(&tmp, cipher)?;
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// Encrypt bytes with Windows DPAPI for the current user and free native allocations.
pub fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>> {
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

        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let result = slice.to_vec();
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        Ok(result)
    }
}

/// Decrypt bytes encrypted by `dpapi_protect` and free native allocations.
pub fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>> {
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

        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let result = slice.to_vec();
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        Ok(result)
    }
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
        };
        vault.set_oauth_token("linear", &bundle).unwrap();

        let reopened = SecretVault::open_path(vault_path).unwrap();
        let loaded = reopened.get_oauth_token("linear").unwrap();
        assert_eq!(loaded.access_token, "tok_abc123");
        assert_eq!(loaded.refresh_token.as_deref(), Some("ref_xyz789"));
        assert!(reopened.remove_oauth_token("linear").unwrap());
        assert!(!reopened.has_oauth_token("linear"));
    }
}
