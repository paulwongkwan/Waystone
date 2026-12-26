use anyhow::{Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const RELEASES_LATEST_API: &str =
    "https://api.github.com/repos/paulwongkwan/Waystone/releases/latest";
const MAX_CHECKSUMS_BYTES: usize = 1024 * 1024;
const MAX_INSTALLER_BYTES: usize = 256 * 1024 * 1024;
static DOWNLOAD_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn build_trusted_update_client(
    connect_timeout: Duration,
    timeout: Duration,
) -> Result<reqwest::Client> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("Too many redirects during update request");
        }
        if let Err(err) = validate_trusted_github_url(attempt.url().as_str()) {
            return attempt.error(err.to_string());
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .https_only(true)
        .redirect(policy)
        .connect_timeout(connect_timeout)
        .timeout(timeout)
        .user_agent("Waystone-Updater/0.1")
        .build()
        .map_err(Into::into)
}

pub fn sanitize_installer_filename(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        anyhow::bail!("Invalid installer filename '{trimmed}'");
    }
    let safe_name: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if safe_name.is_empty()
        || safe_name == "."
        || safe_name == ".."
        || safe_name.starts_with('.')
        || safe_name.contains("..")
    {
        anyhow::bail!("Invalid installer filename '{trimmed}'");
    }
    Ok(safe_name)
}

pub fn validate_trusted_github_url(raw: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(raw.trim())
        .with_context(|| format!("Invalid update URL: {raw}"))?;
    if parsed.scheme() != "https" {
        anyhow::bail!("Update URL must use HTTPS: {raw}");
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let allowed = matches!(
        host.as_str(),
        "github.com"
            | "api.github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    ) || host.ends_with(".githubusercontent.com");
    if !allowed {
        anyhow::bail!("Untrusted update download host '{host}'");
    }
    Ok(parsed)
}

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub tag: String,
    pub release_url: String,
    pub notes_preview: String,
    pub installer_name: String,
    pub installer_url: String,
    pub checksums_url: String,
}

#[derive(Debug, Clone)]
pub enum UpdateCheckResult {
    UpToDate { latest: String },
    Available(UpdateInfo),
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum PreId {
    Numeric(u64),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedVersion {
    major: u64,
    minor: u64,
    patch: u64,
    /// SemVer 2.0.0 prerelease identifiers (`None` = stable release > any prerelease).
    prerelease: Option<Vec<PreId>>,
}

fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    // SemVer 2.0.0 §10: build metadata after '+' is ignored for version precedence.
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (base, pre) = match without_build.split_once('-') {
        Some((b, p)) => (b, Some(p)),
        None => (without_build, None),
    };
    let mut parts = base.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let prerelease = match pre {
        Some(p) => {
            let mut ids = Vec::new();
            for seg in p.split('.') {
                if seg.is_empty() {
                    return None;
                }
                if let Ok(num) = seg.parse::<u64>() {
                    ids.push(PreId::Numeric(num));
                } else {
                    ids.push(PreId::Text(seg.to_ascii_lowercase()));
                }
            }
            Some(ids)
        }
        None => None,
    };
    Some(ParsedVersion {
        major,
        minor,
        patch,
        prerelease,
    })
}

/// Returns true when `latest` is strictly newer than `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let (Some(cur), Some(lat)) = (parse_version(current), parse_version(latest)) else {
        return false;
    };
    if (lat.major, lat.minor, lat.patch) != (cur.major, cur.minor, cur.patch) {
        return (lat.major, lat.minor, lat.patch) > (cur.major, cur.minor, cur.patch);
    }
    match (cur.prerelease, lat.prerelease) {
        // Stable is newer than prerelease on the same base version
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (None, None) => false,
        (Some(cp), Some(lp)) => lp > cp,
    }
}

/// Parses a SHA-256 hex digest from `SHA256SUMS.txt` matching `filename`.
pub fn parse_sha256_for_file(checksums_text: &str, filename: &str) -> Option<String> {
    let wanted = filename
        .trim()
        .trim_start_matches("./")
        .trim_start_matches(".\\");
    let text = checksums_text.trim_start_matches('\u{FEFF}');
    for line in text.lines() {
        let trimmed = line.trim_start_matches('\u{FEFF}').trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(ws_idx) = trimmed.find(char::is_whitespace) else {
            continue;
        };
        let hash = &trimmed[..ws_idx];
        let rest = trimmed[ws_idx..].trim_start();
        if rest.is_empty() {
            continue;
        }
        let target = rest
            .trim_start_matches('*')
            .trim_start_matches("./")
            .trim_start_matches(".\\");
        if target.eq_ignore_ascii_case(wanted)
            && hash.len() == 64
            && hash.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Verifies `bytes` against an expected lowercase/uppercase SHA-256 hex string.
#[cfg(test)]
pub fn verify_bytes_sha256(bytes: &[u8], expected_hex: &str) -> bool {
    let actual = format!("{:x}", Sha256::digest(bytes));
    actual.eq_ignore_ascii_case(expected_hex.trim())
}

/// Checks GitHub `releases/latest` for a newer Waystone release.
pub async fn check_for_updates(current_version: &str) -> Result<UpdateCheckResult> {
    let client = build_trusted_update_client(Duration::from_secs(10), Duration::from_secs(12))?;

    let rel: GhRelease = client
        .get(RELEASES_LATEST_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("Failed reaching GitHub Releases API")?
        .error_for_status()
        .context("GitHub Releases API returned error status")?
        .json()
        .await
        .context("Invalid JSON from GitHub Releases API")?;

    if !is_newer_version(current_version, &rel.tag_name) {
        return Ok(UpdateCheckResult::UpToDate {
            latest: rel.tag_name,
        });
    }

    let asset_names: Vec<&str> = rel.assets.iter().map(|a| a.name.as_str()).collect();
    let installer_idx = select_installer_asset_name(&asset_names).with_context(|| {
        if cfg!(target_os = "macos") {
            "Latest release is missing a macOS Apple Silicon .dmg asset".to_string()
        } else if cfg!(target_os = "linux") {
            format!(
                "Latest release is missing a Linux {} AppImage/.deb asset",
                std::env::consts::ARCH
            )
        } else {
            format!(
                "Latest release is missing a Windows {} setup.exe asset",
                std::env::consts::ARCH
            )
        }
    })?;
    let installer = &rel.assets[installer_idx];
    let checksums = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .context("Latest release is missing SHA256SUMS.txt")?;

    let preview: String = rel
        .body
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim().starts_with('<'))
        .take(4)
        .collect::<Vec<_>>()
        .join("\n");

    Ok(UpdateCheckResult::Available(UpdateInfo {
        tag: rel.tag_name,
        release_url: rel.html_url,
        notes_preview: preview,
        installer_name: installer.name.clone(),
        installer_url: installer.browser_download_url.clone(),
        checksums_url: checksums.browser_download_url.clone(),
    }))
}

/// Downloads `SHA256SUMS.txt` and the setup executable into `<waystone_data_dir>/updates/`,
/// streaming incrementally while hashing SHA-256 directly to a private temporary file,
/// verifying its digest before renaming into place, and cleaning up on error or mismatch.
pub async fn download_and_verify_installer(info: &UpdateInfo) -> Result<PathBuf> {
    let checksums_url = validate_trusted_github_url(&info.checksums_url)?;
    let installer_url = validate_trusted_github_url(&info.installer_url)?;
    let safe_name = sanitize_installer_filename(&info.installer_name)?;

    let client = build_trusted_update_client(Duration::from_secs(15), Duration::from_secs(180))?;

    let mut sums_resp = client
        .get(checksums_url)
        .send()
        .await
        .context("Failed downloading SHA256SUMS.txt")?
        .error_for_status()?;
    if sums_resp
        .content_length()
        .is_some_and(|len| len > MAX_CHECKSUMS_BYTES as u64)
    {
        anyhow::bail!("SHA256SUMS.txt exceeds size limit");
    }
    let mut sums_bytes = Vec::new();
    while let Some(chunk) = sums_resp
        .chunk()
        .await
        .context("Failed reading SHA256SUMS.txt stream")?
    {
        if sums_bytes.len().saturating_add(chunk.len()) > MAX_CHECKSUMS_BYTES {
            anyhow::bail!("SHA256SUMS.txt exceeds size limit");
        }
        sums_bytes.extend_from_slice(&chunk);
    }
    let sums_text = String::from_utf8(sums_bytes).context("SHA256SUMS.txt is not valid UTF-8")?;

    let expected_hash = parse_sha256_for_file(&sums_text, &info.installer_name)
        .with_context(|| format!("No SHA-256 checksum entry found for {}", info.installer_name))?;

    let updates_dir = waystone_core::waystone_data_dir().join("updates");
    std::fs::create_dir_all(&updates_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&updates_dir, std::fs::Permissions::from_mode(0o700));
    }

    let seq = DOWNLOAD_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = chrono::Utc::now().timestamp_millis();
    let tmp_path = updates_dir.join(format!("{safe_name}.{}.{ts}.{seq}.tmp", std::process::id()));
    let out_path = updates_dir.join(&safe_name);

    let mut inst_resp = client
        .get(installer_url)
        .send()
        .await
        .context("Failed downloading installer")?
        .error_for_status()?;
    if inst_resp
        .content_length()
        .is_some_and(|len| len > MAX_INSTALLER_BYTES as u64)
    {
        anyhow::bail!("Installer download exceeds 256 MiB size limit");
    }

    let mut open_opts = std::fs::OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }
    let mut tmp_file = open_opts
        .open(&tmp_path)
        .with_context(|| format!("Failed creating temporary update file {}", tmp_path.display()))?;

    let mut hasher = Sha256::new();
    let mut total_bytes: usize = 0;
    let stream_res: Result<()> = async {
        while let Some(chunk) = inst_resp
            .chunk()
            .await
            .context("Failed reading installer download stream")?
        {
            total_bytes = total_bytes.saturating_add(chunk.len());
            if total_bytes > MAX_INSTALLER_BYTES {
                anyhow::bail!("Installer download exceeds 256 MiB size limit");
            }
            hasher.update(&chunk);
            tmp_file
                .write_all(&chunk)
                .context("Failed writing installer chunk to disk")?;
        }
        tmp_file.flush()?;
        tmp_file.sync_all()?;
        Ok(())
    }
    .await;

    drop(tmp_file);
    if let Err(err) = stream_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    let actual_hex = format!("{:x}", hasher.finalize());
    if !actual_hex.eq_ignore_ascii_case(expected_hash.trim()) {
        let _ = std::fs::remove_file(&tmp_path);
        anyhow::bail!(
            "SHA-256 verification failed for {}! Aborting update installation.",
            info.installer_name
        );
    }

    if let Err(err) = waystone_core::config::rename_with_retry(&tmp_path, &out_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(out_path)
}

pub fn select_installer_asset_name(names: &[&str]) -> Option<usize> {
    select_installer_asset_for_target_arch(names, std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(test)]
pub fn select_installer_asset_for_target(names: &[&str], target_os: &str) -> Option<usize> {
    select_installer_asset_for_target_arch(names, target_os, "x86_64")
}

pub fn select_installer_asset_for_target_arch(
    names: &[&str],
    target_os: &str,
    target_arch: &str,
) -> Option<usize> {
    let lower: Vec<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    if target_os == "macos" {
        if target_arch == "aarch64" {
            lower
                .iter()
                .position(|n| n.ends_with("-macos-arm64.dmg"))
                .or_else(|| lower.iter().position(|n| n.ends_with("-macos-universal.dmg")))
        } else {
            lower
                .iter()
                .position(|n| n.ends_with("-macos-x86_64.dmg") || n.ends_with("-macos-x64.dmg"))
                .or_else(|| lower.iter().position(|n| n.ends_with("-macos-universal.dmg")))
        }
    } else if target_os == "linux" {
        if target_arch == "aarch64" {
            lower
                .iter()
                .position(|n| n.ends_with("-linux-aarch64.appimage"))
                .or_else(|| lower.iter().position(|n| n.ends_with("-linux-arm64.deb")))
                .or_else(|| lower.iter().position(|n| n.ends_with("-linux-aarch64.tar.gz")))
        } else {
            lower
                .iter()
                .position(|n| n.ends_with("-linux-x86_64.appimage"))
                .or_else(|| lower.iter().position(|n| n.ends_with("-linux-amd64.deb")))
                .or_else(|| lower.iter().position(|n| n.ends_with("-linux-x86_64.tar.gz")))
        }
    } else {
        if target_arch == "aarch64" {
            lower
                .iter()
                .position(|n| n.ends_with("-arm64-setup.exe"))
                .or_else(|| lower.iter().position(|n| n.ends_with("-x64-setup.exe")))
        } else {
            lower.iter().position(|n| n.ends_with("-x64-setup.exe"))
        }
    }
}

pub fn launch_installer(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .with_context(|| format!("Failed opening installer image {}", path.display()))?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const DETACHED_PROCESS: u32 = 0x0000_0008;

        // Delegate to explorer.exe so the installer starts outside Waystone's process tree,
        // falling back to a detached process group if Explorer cannot be spawned.
        if std::process::Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .is_err()
        {
            std::process::Command::new(path)
                .creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS)
                .spawn()
                .with_context(|| format!("Failed launching installer {}", path.display()))?;
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;

        let is_appimage = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("appimage"));

        if is_appimage {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
            let target_dir = path.parent().unwrap_or(path);
            std::process::Command::new("xdg-open")
                .arg(target_dir)
                .spawn()
                .with_context(|| {
                    format!(
                        "Failed opening folder for AppImage {}",
                        target_dir.display()
                    )
                })?;
        } else {
            std::process::Command::new("xdg-open")
                .arg(path)
                .spawn()
                .with_context(|| format!("Failed opening installer {}", path.display()))?;
        }
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        std::process::Command::new(path)
            .spawn()
            .with_context(|| format!("Failed launching installer {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_platform_installer_asset() {
        let assets = [
            "SHA256SUMS.txt",
            "Waystone-0.1.0-beta.4-x64-portable.zip",
            "Waystone-0.1.0-beta.4-x64-setup.exe",
            "Waystone-0.1.0-beta.4-macos-arm64.dmg",
            "Waystone-0.1.0-beta.4-linux-amd64.deb",
            "Waystone-0.1.0-beta.4-linux-x86_64.AppImage",
        ];
        assert_eq!(select_installer_asset_for_target(&assets, "windows"), Some(2));
        assert_eq!(
            select_installer_asset_for_target_arch(&assets, "macos", "aarch64"),
            Some(3)
        );
        // Intel macOS must NOT pick an arm64-only DMG
        assert_eq!(
            select_installer_asset_for_target_arch(&assets, "macos", "x86_64"),
            None
        );
        assert_eq!(select_installer_asset_for_target(&assets, "linux"), Some(5));

        let deb_only = [
            "Waystone-0.1.0-beta.4-x64-setup.exe",
            "Waystone-0.1.0-beta.4-linux-amd64.deb",
            "Waystone-0.1.0-beta.4-linux-x86_64.tar.gz",
        ];
        assert_eq!(select_installer_asset_for_target(&deb_only, "linux"), Some(1));

        let universal_only = [
            "Waystone-0.1.0-beta.4-x64-setup.exe",
            "Waystone-0.1.0-beta.4-macos-universal.dmg",
        ];
        assert_eq!(
            select_installer_asset_for_target(&universal_only, "macos"),
            Some(1)
        );

        let linux_arm_assets = [
            "Waystone-0.1.0-beta.11-linux-x86_64.AppImage",
            "Waystone-0.1.0-beta.11-linux-arm64.deb",
            "Waystone-0.1.0-beta.11-linux-aarch64.AppImage",
            "Waystone-0.1.0-beta.11-linux-aarch64.tar.gz",
        ];
        assert_eq!(
            select_installer_asset_for_target_arch(&linux_arm_assets, "linux", "aarch64"),
            Some(2)
        );
        let linux_arm_deb_only = [
            "Waystone-0.1.0-beta.11-linux-x86_64.AppImage",
            "Waystone-0.1.0-beta.11-linux-arm64.deb",
            "Waystone-0.1.0-beta.11-linux-aarch64.tar.gz",
        ];
        assert_eq!(
            select_installer_asset_for_target_arch(&linux_arm_deb_only, "linux", "aarch64"),
            Some(1)
        );
        let linux_arm_tar_only = [
            "Waystone-0.1.0-beta.11-linux-x86_64.AppImage",
            "Waystone-0.1.0-beta.11-linux-aarch64.tar.gz",
        ];
        assert_eq!(
            select_installer_asset_for_target_arch(&linux_arm_tar_only, "linux", "aarch64"),
            Some(1)
        );

        let win_arm_assets = [
            "Waystone-0.1.0-beta.12-x64-setup.exe",
            "Waystone-0.1.0-beta.12-arm64-setup.exe",
        ];
        assert_eq!(
            select_installer_asset_for_target_arch(&win_arm_assets, "windows", "aarch64"),
            Some(1)
        );
        assert_eq!(
            select_installer_asset_for_target_arch(&win_arm_assets, "windows", "x86_64"),
            Some(0)
        );
        let win_x64_only = ["Waystone-0.1.0-beta.12-x64-setup.exe"];
        assert_eq!(
            select_installer_asset_for_target_arch(&win_x64_only, "windows", "aarch64"),
            Some(0)
        );
    }

    #[test]
    fn version_comparison_handles_beta_rc_and_stable() {
        assert!(!is_newer_version("0.1.0-beta.2", "v0.1.0-beta.2"));
        assert!(!is_newer_version("0.1.0-beta.2", "v0.1.0-beta.1"));
        assert!(is_newer_version("0.1.0-beta.2", "v0.1.0-beta.3"));
        assert!(is_newer_version("0.1.0-beta.2", "v0.1.0-beta.10"));
        assert!(is_newer_version("0.1.0-beta.2", "v0.1.0-beta.2.1"));
        assert!(!is_newer_version("0.1.0-beta.2+build.1", "v0.1.0-beta.2+build.99"));
        assert!(is_newer_version("0.1.0-beta.2+meta", "v0.1.0+20261226"));
        assert!(is_newer_version("0.1.0-beta.2", "v0.1.0-rc.1"));
        assert!(is_newer_version("0.1.0-beta.2", "v0.1.0"));
        assert!(is_newer_version("0.1.0-beta.2", "v0.2.0-beta.1"));
        assert!(!is_newer_version("0.1.0", "v0.1.0-beta.9"));
    }

    #[test]
    fn parses_checksum_and_verifies_sha256_bytes() {
        let sums = "\u{FEFF}# comment\r\nmalformed-single-token-line\r\n909d2c1a357dcdd41f5bd4ab3e477d4ede41ec5ac7c2dcb030dee01b2105dec3  *./Waystone-0.1.0-beta.2-x64-setup.exe\r\n";
        let found = parse_sha256_for_file(sums, "Waystone-0.1.0-beta.2-x64-setup.exe").unwrap();
        assert_eq!(
            found,
            "909d2c1a357dcdd41f5bd4ab3e477d4ede41ec5ac7c2dcb030dee01b2105dec3"
        );

        let spaced = "909d2c1a357dcdd41f5bd4ab3e477d4ede41ec5ac7c2dcb030dee01b2105dec3  Waystone Setup 0.1.exe\n";
        assert_eq!(
            parse_sha256_for_file(spaced, "Waystone Setup 0.1.exe").as_deref(),
            Some("909d2c1a357dcdd41f5bd4ab3e477d4ede41ec5ac7c2dcb030dee01b2105dec3")
        );

        let payload = b"waystone-installer-payload";
        let digest = format!("{:x}", Sha256::digest(payload));
        assert!(verify_bytes_sha256(payload, &digest.to_uppercase()));
        assert!(!verify_bytes_sha256(b"tampered", &digest));
    }

    #[test]
    fn sanitize_installer_filename_rejects_traversal_and_dots() {
        assert!(sanitize_installer_filename(".").is_err());
        assert!(sanitize_installer_filename("..").is_err());
        assert!(sanitize_installer_filename("../evil.exe").is_err());
        assert!(sanitize_installer_filename("foo/bar.exe").is_err());
        assert!(sanitize_installer_filename(".hidden").is_err());
        assert!(sanitize_installer_filename("a..b.exe").is_err());
        assert_eq!(
            sanitize_installer_filename("Waystone-0.1.0-beta.26-x64-setup.exe").unwrap(),
            "Waystone-0.1.0-beta.26-x64-setup.exe"
        );
    }

    #[test]
    fn validate_trusted_github_url_enforces_https_and_host() {
        assert!(validate_trusted_github_url("https://github.com/paulwongkwan/Waystone/releases").is_ok());
        assert!(validate_trusted_github_url("https://objects.githubusercontent.com/abc").is_ok());
        assert!(validate_trusted_github_url("http://github.com/paulwongkwan/Waystone").is_err());
        assert!(validate_trusted_github_url("https://evil.example.com/setup.exe").is_err());
    }
}
