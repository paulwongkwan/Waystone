use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::{Child, Command};

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Process supervisor ensuring all spawned stdio MCP servers terminate cleanly
/// when Waystone exits (Win32 Job Object on Windows; process-group cleanup on macOS/Unix).
#[cfg(windows)]
pub struct WindowsJobObject {
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for WindowsJobObject {}
#[cfg(windows)]
unsafe impl Sync for WindowsJobObject {}

#[cfg(windows)]
impl WindowsJobObject {
    pub fn new() -> Result<Self> {
        use windows::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        unsafe {
            let handle = CreateJobObjectW(None, None).context("CreateJobObjectW failed")?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .context("SetInformationJobObject failed")?;

            Ok(Self { handle })
        }
    }

    pub fn assign(&self, child: &Child) -> Result<()> {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::AssignProcessToJobObject;
        if let Some(raw) = child.raw_handle() {
            unsafe {
                AssignProcessToJobObject(self.handle, HANDLE(raw as *mut _))
                    .context("AssignProcessToJobObject failed")?;
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for WindowsJobObject {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(unix)]
pub struct WindowsJobObject {
    pgids: std::sync::Mutex<Vec<i32>>,
}

#[cfg(unix)]
impl WindowsJobObject {
    pub fn new() -> Result<Self> {
        Ok(Self {
            pgids: std::sync::Mutex::new(Vec::new()),
        })
    }

    pub fn assign(&self, child: &Child) -> Result<()> {
        if let Some(pid) = child.id() {
            if let Ok(mut guard) = self.pgids.lock() {
                // Prune process groups that have already exited so long-running sessions
                // do not accumulate stale PGIDs across idle reaps.
                guard.retain(|&pgid| pgid > 0 && unsafe { libc::killpg(pgid, 0) == 0 });
                guard.push(pid as i32);
            }
        }
        Ok(())
    }

    /// Unregisters a PGID immediately when `StdioClient::shutdown()` terminates the child,
    /// preventing recycled PIDs from being signaled later on Drop.
    pub fn unregister(&self, pid: u32) {
        let target = pid as i32;
        if let Ok(mut guard) = self.pgids.lock() {
            guard.retain(|&pgid| pgid != target);
        }
    }
}

#[cfg(unix)]
impl Drop for WindowsJobObject {
    fn drop(&mut self) {
        let pgids: Vec<i32> = if let Ok(mut guard) = self.pgids.lock() {
            guard.drain(..).collect()
        } else {
            return;
        };
        let mut alive = Vec::new();
        for pgid in pgids {
            if pgid > 0 {
                unsafe {
                    if libc::killpg(pgid, libc::SIGTERM) == 0 {
                        alive.push(pgid);
                    }
                }
            }
        }
        if !alive.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(300));
            for pgid in alive {
                unsafe {
                    if libc::killpg(pgid, 0) == 0 {
                        let _ = libc::killpg(pgid, libc::SIGKILL);
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
fn fallback_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = waystone_core::home_dir() {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".cargo").join("bin"));
    }
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
        dirs.push(appdata.join("npm"));
    }
    dirs
}

#[cfg(not(windows))]
fn fallback_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/opt/homebrew/sbin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/snap/bin"),
    ];
    if let Some(home) = waystone_core::home_dir() {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".cargo").join("bin"));
        dirs.push(home.join(".npm-global").join("bin"));
        dirs.push(home.join(".volta").join("bin"));
        dirs.push(home.join(".asdf").join("shims"));
        dirs.push(home.join(".local").join("share").join("mise").join("shims"));

        let nvm_versions = home.join(".nvm").join("versions").join("node");
        if let Ok(entries) = std::fs::read_dir(&nvm_versions) {
            let mut versions: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|x| x.path().join("bin")))
                .filter(|p| p.is_dir())
                .collect();
            versions.sort();
            versions.reverse();
            dirs.extend(versions);
        }
    }
    dirs
}

fn resolve_command_in_path(
    cmd: &str,
    path_var: &str,
    extra_dirs: &[PathBuf],
) -> Option<PathBuf> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = Path::new(trimmed);
    if direct.is_file() {
        return Some(direct.to_path_buf());
    }

    let sep = if cfg!(windows) { ';' } else { ':' };
    let mut search_dirs: Vec<PathBuf> = path_var
        .split(sep)
        .map(|entry| entry.trim().replace('"', ""))
        .filter(|entry| !entry.is_empty())
        .map(PathBuf::from)
        .collect();
    for dir in extra_dirs {
        if !search_dirs.iter().any(|existing| existing == dir) {
            search_dirs.push(dir.clone());
        }
    }

    #[cfg(windows)]
    {
        let has_ext = Path::new(trimmed).extension().is_some();
        if !has_ext {
            for dir in &search_dirs {
                for ext in ["exe", "cmd", "bat", "com"] {
                    let candidate = dir.join(format!("{trimmed}.{ext}"));
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }

    for dir in &search_dirs {
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

/// Resolves a CLI executable cleanly across platforms (handling Windows `.cmd`/`.exe`
/// shims and macOS GUI Homebrew/nvm/uv paths).
pub fn resolve_command(cmd: &str) -> PathBuf {
    let path_var = std::env::var("PATH").unwrap_or_default();
    let extras = fallback_bin_dirs();
    if let Some(found) = resolve_command_in_path(cmd, &path_var, &extras) {
        return found;
    }
    which::which(cmd).unwrap_or_else(|_| PathBuf::from(cmd))
}

#[cfg(unix)]
fn enriched_unix_path() -> String {
    let existing = std::env::var("PATH").unwrap_or_default();
    let mut parts: Vec<String> = existing
        .split(':')
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    for d in fallback_bin_dirs() {
        if d.is_dir() {
            let s = d.to_string_lossy().into_owned();
            if !parts.iter().any(|p| p == &s) {
                parts.push(s);
            }
        }
    }
    parts.join(":")
}

#[cfg(windows)]
fn sanitize_windows_path(raw: &str, prepend_dir: Option<&Path>) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut push_unique = |candidate: &str| {
        let cleaned = candidate.trim().replace('"', "");
        if cleaned.is_empty() {
            return;
        }
        if !parts
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&cleaned))
        {
            parts.push(cleaned);
        }
    };

    if let Some(dir) = prepend_dir {
        push_unique(&dir.to_string_lossy());
    }
    for entry in raw.split(';') {
        push_unique(entry);
    }
    for dir in fallback_bin_dirs() {
        if dir.is_dir() {
            push_unique(&dir.to_string_lossy());
        }
    }
    parts.join(";")
}

#[cfg(windows)]
fn resolve_windows_npx_direct(resolved_npx: &Path) -> Option<(PathBuf, PathBuf)> {
    let check_dir = |dir: &Path| -> Option<(PathBuf, PathBuf)> {
        let node_exe = dir.join("node.exe");
        let npx_cli = dir
            .join("node_modules")
            .join("npm")
            .join("bin")
            .join("npx-cli.js");
        if node_exe.is_file() && npx_cli.is_file() {
            Some((node_exe, npx_cli))
        } else {
            None
        }
    };

    if let Some(hit) = resolved_npx.parent().and_then(check_dir) {
        return Some(hit);
    }
    let node_path = resolve_command("node");
    node_path.parent().and_then(check_dir)
}

#[cfg(windows)]
fn quote_cmd_arg(arg: &str) -> Result<String> {
    if arg.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        anyhow::bail!("Disallowed control character in stdio command argument");
    }
    if arg
        .chars()
        .any(|c| matches!(c, '%' | '!' | '"' | '&' | '|' | '<' | '>' | '^'))
    {
        anyhow::bail!(
            "Disallowed cmd.exe batch metacharacter in stdio command argument `{arg}`"
        );
    }
    if arg.is_empty() {
        return Ok("\"\"".to_string());
    }
    let needs_quotes = arg
        .chars()
        .any(|c| matches!(c, ' ' | '\t' | ',' | ';' | '=' | '(' | ')'));
    if !needs_quotes {
        return Ok(arg.to_string());
    }
    let mut out = String::with_capacity(arg.len() + 4);
    out.push('"');
    out.push_str(arg);
    // Double trailing backslashes so Windows CRT does not escape the closing quote.
    let trailing_bs = arg.chars().rev().take_while(|&c| c == '\\').count();
    for _ in 0..trailing_bs {
        out.push('\\');
    }
    out.push('"');
    Ok(out)
}

#[cfg(windows)]
fn build_cmd_line(resolved: &Path, args: &[String]) -> Result<String> {
    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(quote_cmd_arg(&resolved.to_string_lossy())?);
    for a in args {
        parts.push(quote_cmd_arg(a)?);
    }
    Ok(parts.join(" "))
}

fn neutral_npx_cwd() -> Option<PathBuf> {
    let dir = waystone_core::waystone_data_dir().join("npx-cwd");
    std::fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Some(dir)
}

fn is_npx_command(cmd: &str, resolved: &Path) -> bool {
    let raw_stem = Path::new(cmd.trim())
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let res_stem = resolved.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    raw_stem.eq_ignore_ascii_case("npx") || res_stem.eq_ignore_ascii_case("npx")
}

/// Resolves a command (`npx`, `uvx`, etc.) and spawns it cleanly without an orphan console,
/// attached to the Waystone process supervisor.
pub fn spawn_hidden_stdio(
    cmd: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    job: Option<&WindowsJobObject>,
) -> Result<Child> {
    let resolved = resolve_command(cmd);

    #[cfg(windows)]
    let mut command = {
        let raw_path = std::env::var("PATH").unwrap_or_default();
        if is_npx_command(cmd, &resolved) {
            if let Some((node_exe, npx_cli_js)) = resolve_windows_npx_direct(&resolved) {
                let mut c = Command::new(&node_exe);
                c.arg(&npx_cli_js);
                c.args(args);
                c.env("PATH", sanitize_windows_path(&raw_path, node_exe.parent()));
                for (k, v) in [
                    ("npm_config_update_notifier", "false"),
                    ("npm_config_fund", "false"),
                    ("npm_config_audit", "false"),
                ] {
                    if !env.contains_key(k) {
                        c.env(k, v);
                    }
                }
                c
            } else {
                let mut c = Command::new("cmd.exe");
                let cmdline = build_cmd_line(&resolved, args)?;
                c.raw_arg("/D /S /C");
                c.raw_arg(format!("\"{cmdline}\""));
                c.env("PATH", sanitize_windows_path(&raw_path, resolved.parent()));
                c
            }
        } else {
            let ext = resolved
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "cmd" || ext == "bat" {
                let mut c = Command::new("cmd.exe");
                let cmdline = build_cmd_line(&resolved, args)?;
                c.raw_arg("/D /S /C");
                c.raw_arg(format!("\"{cmdline}\""));
                c.env("PATH", sanitize_windows_path(&raw_path, resolved.parent()));
                c
            } else {
                let mut c = Command::new(&resolved);
                c.args(args);
                c.env("PATH", sanitize_windows_path(&raw_path, resolved.parent()));
                c
            }
        }
    };

    #[cfg(not(windows))]
    let mut command = {
        let mut c = Command::new(&resolved);
        c.args(args);
        c.env("PATH", enriched_unix_path());
        c
    };

    if is_npx_command(cmd, &resolved) {
        if let Some(dir) = neutral_npx_cwd() {
            command.current_dir(dir);
        }
    }

    for (k, v) in env {
        command.env(k, v);
    }

    command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }

    let child = command
        .spawn()
        .with_context(|| format!("Failed to spawn MCP server `{cmd}` ({})", resolved.display()))?;

    if let Some(j) = job {
        let _ = j.assign(&child);
    }

    Ok(child)
}

/// Checks whether a runtime command (`npx`, `uvx`, etc.) exists on the local machine.
pub fn runtime_available(cmd: &str) -> bool {
    resolve_command(cmd).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn resolve_command_handles_broken_path_quotes_and_prefers_cmd_over_extensionless() {
        let dir = tempfile::tempdir().unwrap();
        let node_dir = dir.path().join("node bin");
        let uv_dir = dir.path().join("local bin");
        std::fs::create_dir_all(&node_dir).unwrap();
        std::fs::create_dir_all(&uv_dir).unwrap();

        std::fs::write(node_dir.join("npx"), "#!/bin/sh\n").unwrap();
        std::fs::write(node_dir.join("npx.cmd"), "@echo off\n").unwrap();
        std::fs::write(uv_dir.join("uvx.exe"), b"MZ").unwrap();

        // Simulate broken Windows PATH entry with unmatched trailing quote before real dirs
        let broken_path = format!(
            "C:\\Program Files\\WSL\";{};{}",
            node_dir.display(),
            uv_dir.display()
        );

        let npx = resolve_command_in_path("npx", &broken_path, &[]).unwrap();
        assert_eq!(npx, node_dir.join("npx.cmd"));

        let uvx = resolve_command_in_path("uvx", &broken_path, &[]).unwrap();
        assert_eq!(uvx, uv_dir.join("uvx.exe"));

        let quoted = build_cmd_line(&npx, &["-y".into(), "@playwright/mcp@latest".into()]).unwrap();
        assert!(quoted.starts_with('"') && quoted.contains("npx.cmd\" -y @playwright/mcp@latest"));
    }

    #[cfg(windows)]
    #[test]
    fn sanitize_windows_path_strips_quotes_and_prepends_node_dir() {
        let dir = tempfile::tempdir().unwrap();
        let node_dir = dir.path().join("node24");
        std::fs::create_dir_all(&node_dir).unwrap();
        let raw = format!(
            "C:\\Program Files\\WSL\";C:\\Windows\\System32;{};C:\\WINDOWS\\system32",
            node_dir.display()
        );
        let sanitized = sanitize_windows_path(&raw, Some(&node_dir));
        assert!(!sanitized.contains('"'));
        let parts: Vec<&str> = sanitized.split(';').collect();
        assert_eq!(parts[0], node_dir.to_string_lossy());
        assert!(parts.contains(&"C:\\Program Files\\WSL"));
        assert_eq!(
            parts
                .iter()
                .filter(|p| p.eq_ignore_ascii_case("C:\\Windows\\System32"))
                .count(),
            1
        );
    }

    #[cfg(windows)]
    #[test]
    fn resolve_windows_npx_direct_finds_bundled_node_and_npx_cli() {
        let dir = tempfile::tempdir().unwrap();
        let node_dir = dir.path().join("nodejs");
        let npx_bin = node_dir.join("node_modules").join("npm").join("bin");
        std::fs::create_dir_all(&npx_bin).unwrap();
        let node_exe = node_dir.join("node.exe");
        let npx_cmd = node_dir.join("npx.cmd");
        let npx_cli = npx_bin.join("npx-cli.js");
        std::fs::write(&node_exe, b"MZ").unwrap();
        std::fs::write(&npx_cmd, "@echo off\n").unwrap();
        std::fs::write(&npx_cli, "// npx-cli\n").unwrap();

        let (found_node, found_cli) = resolve_windows_npx_direct(&npx_cmd).unwrap();
        assert_eq!(found_node, node_exe);
        assert_eq!(found_cli, npx_cli);
    }

    #[cfg(windows)]
    #[test]
    fn quote_cmd_arg_quotes_delimiters_and_rejects_batch_metacharacters() {
        assert_eq!(quote_cmd_arg("--port=8080").unwrap(), "\"--port=8080\"");
        assert_eq!(quote_cmd_arg("a,b").unwrap(), "\"a,b\"");
        assert_eq!(quote_cmd_arg("a;b").unwrap(), "\"a;b\"");
        assert_eq!(quote_cmd_arg("plain-arg").unwrap(), "plain-arg");
        assert_eq!(quote_cmd_arg("").unwrap(), "\"\"");
        assert_eq!(
            quote_cmd_arg("C:\\Program Files\\dir\\").unwrap(),
            "\"C:\\Program Files\\dir\\\\\""
        );
        for unsafe_arg in [
            "%PATH%",
            "!VAR!",
            "foo\"bar",
            "foo&calc",
            "foo|bar",
            "foo>out",
            "foo<in",
            "foo^bar",
            "line\nbreak",
        ] {
            assert!(
                quote_cmd_arg(unsafe_arg).is_err(),
                "expected rejection for `{unsafe_arg}`"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn resolve_command_finds_executables_in_extra_unix_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("homebrew-bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(bin_dir.join("npx"), "#!/bin/sh\n").unwrap();

        let found =
            resolve_command_in_path("npx", "/usr/bin:/bin", std::slice::from_ref(&bin_dir))
                .unwrap();
        assert_eq!(found, bin_dir.join("npx"));
    }
}
