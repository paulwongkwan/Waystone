use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::{Child, Command};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Windows Job Object ensuring all spawned stdio MCP servers terminate cleanly
/// if Waystone exits or crashes (no orphaned `node.exe` / `uvx.exe` processes).
pub struct WindowsJobObject {
    handle: HANDLE,
}

unsafe impl Send for WindowsJobObject {}
unsafe impl Sync for WindowsJobObject {}

impl WindowsJobObject {
    pub fn new() -> Result<Self> {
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
        if let Some(raw) = child.raw_handle() {
            unsafe {
                AssignProcessToJobObject(self.handle, HANDLE(raw as *mut _))
                    .context("AssignProcessToJobObject failed")?;
            }
        }
        Ok(())
    }
}

impl Drop for WindowsJobObject {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

fn windows_fallback_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".cargo").join("bin"));
    }
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
        dirs.push(appdata.join("npm"));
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

    let mut search_dirs: Vec<PathBuf> = path_var
        .split(';')
        .map(|entry| entry.trim().replace('"', ""))
        .filter(|entry| !entry.is_empty())
        .map(PathBuf::from)
        .collect();
    for dir in extra_dirs {
        if !search_dirs.iter().any(|existing| existing == dir) {
            search_dirs.push(dir.clone());
        }
    }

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

    for dir in &search_dirs {
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

/// Resolves a CLI executable on Windows cleanly, tolerating malformed `PATH` quotes
/// and prioritizing `.exe`/`.cmd`/`.bat`/`.com` over extensionless Unix wrapper scripts.
pub fn resolve_command(cmd: &str) -> PathBuf {
    let path_var = std::env::var("PATH").unwrap_or_default();
    let extras = windows_fallback_bin_dirs();
    if let Some(found) = resolve_command_in_path(cmd, &path_var, &extras) {
        return found;
    }
    which::which(cmd).unwrap_or_else(|_| PathBuf::from(cmd))
}

fn quote_cmd_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".to_string();
    }
    let needs_quotes = arg
        .chars()
        .any(|c| c == ' ' || c == '\t' || c == '"' || c == '&' || c == '|' || c == '<' || c == '>' || c == '^');
    if !needs_quotes {
        return arg.to_string();
    }
    let escaped = arg.replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn build_cmd_line(resolved: &Path, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(quote_cmd_arg(&resolved.to_string_lossy()));
    for a in args {
        parts.push(quote_cmd_arg(a));
    }
    parts.join(" ")
}

/// Resolves a command on Windows (`npx` -> `npx.cmd`, `uvx` -> `uvx.exe`) and spawns it
/// with `CREATE_NO_WINDOW` attached to the Waystone Job Object.
pub fn spawn_hidden_stdio(
    cmd: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    job: Option<&WindowsJobObject>,
) -> Result<Child> {
    let resolved = resolve_command(cmd);
    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let mut command = if ext == "cmd" || ext == "bat" {
        let mut c = Command::new("cmd.exe");
        let cmdline = build_cmd_line(&resolved, args);
        c.raw_arg("/D /S /C");
        c.raw_arg(format!("\"{cmdline}\""));
        c
    } else {
        let mut c = Command::new(&resolved);
        c.args(args);
        c
    };

    for (k, v) in env {
        command.env(k, v);
    }

    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    let child = command
        .spawn()
        .with_context(|| format!("Failed to spawn MCP server `{cmd}` ({})", resolved.display()))?;

    if let Some(j) = job {
        let _ = j.assign(&child);
    }

    Ok(child)
}

/// Checks whether a runtime command (`npx`, `uvx`, etc.) exists on the local Windows machine.
pub fn runtime_available(cmd: &str) -> bool {
    resolve_command(cmd).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let quoted = build_cmd_line(&npx, &["-y".into(), "@playwright/mcp@latest".into()]);
        assert!(quoted.starts_with('"') && quoted.contains("npx.cmd\" -y @playwright/mcp@latest"));
    }
}
