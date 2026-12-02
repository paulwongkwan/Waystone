use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::path::Path;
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

/// Resolves a command on Windows (`npx` -> `npx.cmd` via `which`) and spawns it
/// with `CREATE_NO_WINDOW` attached to the Waystone Job Object.
pub fn spawn_hidden_stdio(
    cmd: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    job: Option<&WindowsJobObject>,
) -> Result<Child> {
    let resolved = which::which(cmd).unwrap_or_else(|_| cmd.into());
    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let mut command = if ext == "cmd" || ext == "bat" {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(&resolved).args(args);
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
    if Path::new(cmd).is_file() {
        return true;
    }
    which::which(cmd).is_ok()
}
