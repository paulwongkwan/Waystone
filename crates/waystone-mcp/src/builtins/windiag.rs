use anyhow::Result;
use serde_json::{json, Value};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use crate::protocol::{McpCallToolResult, McpToolDef};

pub fn tools() -> Vec<McpToolDef> {
    vec![
        McpToolDef {
            name: "system_info".into(),
            description: Some("Return host OS CPU count and physical RAM utilization.".into()),
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        McpToolDef {
            name: "list_processes".into(),
            description: Some("List active processes optionally filtered by substring.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "filter": { "type": "string", "description": "Optional case-insensitive executable name filter" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                }
            }),
        },
        McpToolDef {
            name: "read_clipboard".into(),
            description: Some("Read current plain-text contents of the system clipboard.".into()),
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        McpToolDef {
            name: "check_port".into(),
            description: Some("Check whether a TCP port is accepting connections on localhost or a host.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Defaults to 127.0.0.1" },
                    "port": { "type": "integer", "minimum": 1, "maximum": 65535 }
                },
                "required": ["port"]
            }),
        },
    ]
}

pub fn call(tool_name: &str, args: Value) -> Result<McpCallToolResult> {
    match tool_name {
        "system_info" => Ok(McpCallToolResult::json_text(&platform_system_info())),
        "list_processes" => {
            let filter = args
                .get("filter")
                .and_then(|v| v.as_str())
                .map(|s| s.to_lowercase());
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(40)
                .clamp(1, 100) as usize;
            let procs = platform_list_processes(filter.as_deref(), limit);
            Ok(McpCallToolResult::json_text(&json!({ "processes": procs })))
        }
        "read_clipboard" => {
            let text = read_clipboard_text().unwrap_or_default();
            Ok(McpCallToolResult::json_text(&json!({ "text": text })))
        }
        "check_port" => {
            let host = args
                .get("host")
                .and_then(|v| v.as_str())
                .unwrap_or("127.0.0.1");
            let port = args.get("port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
            if port == 0 {
                return Ok(McpCallToolResult::error("Invalid port"));
            }
            let addr_str = format!("{host}:{port}");
            let listening = addr_str
                .parse::<SocketAddr>()
                .map(|sa| TcpStream::connect_timeout(&sa, Duration::from_millis(500)).is_ok())
                .unwrap_or(false);
            Ok(McpCallToolResult::json_text(&json!({
                "address": addr_str,
                "listening": listening
            })))
        }
        _ => Ok(McpCallToolResult::error(format!(
            "Unknown diagnostics tool: {tool_name}"
        ))),
    }
}

#[cfg(windows)]
fn platform_system_info() -> Value {
    use windows::Win32::System::SystemInformation::{
        GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
    };
    let (cpus, total_mb, avail_mb, load_pct) = unsafe {
        let mut si = SYSTEM_INFO::default();
        GetSystemInfo(&mut si);
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        let _ = GlobalMemoryStatusEx(&mut ms);
        (
            si.dwNumberOfProcessors,
            ms.ullTotalPhys / (1024 * 1024),
            ms.ullAvailPhys / (1024 * 1024),
            ms.dwMemoryLoad,
        )
    };
    json!({
        "os": "windows",
        "logical_cpus": cpus,
        "total_ram_mb": total_mb,
        "available_ram_mb": avail_mb,
        "memory_load_percent": load_pct
    })
}

#[cfg(windows)]
fn platform_list_processes(filter: Option<&str>, limit: usize) -> Vec<Value> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut procs = Vec::new();
    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    let matches = filter
                        .map(|f| name.to_lowercase().contains(f))
                        .unwrap_or(true);
                    if matches {
                        procs.push(json!({
                            "pid": entry.th32ProcessID,
                            "name": name,
                            "threads": entry.cntThreads
                        }));
                        if procs.len() >= limit {
                            break;
                        }
                    }
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }
    procs
}

#[cfg(windows)]
fn read_clipboard_text() -> Option<String> {
    use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    const CF_UNICODETEXT_ID: u32 = 13;

    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT_ID).ok()?;
            let hglobal = HGLOBAL(handle.0 as *mut _);
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 && len < 256_000 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let s = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(hglobal);
            let _ = GlobalFree(None);
            Some(s)
        })();
        let _ = CloseClipboard();
        result
    }
}

#[cfg(target_os = "macos")]
fn platform_system_info() -> Value {
    let cpus: u32 = std::process::Command::new("sysctl")
        .args(["-n", "hw.ncpu"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(1);
    let total_bytes: u64 = std::process::Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(0);
    let total_mb = total_bytes / (1024 * 1024);
    let (avail_mb, load_pct) = macos_vm_stat_avail_mb(total_mb);
    json!({
        "os": "macos",
        "logical_cpus": cpus,
        "total_ram_mb": total_mb,
        "available_ram_mb": avail_mb,
        "memory_load_percent": load_pct
    })
}

#[cfg(target_os = "macos")]
fn macos_vm_stat_avail_mb(total_mb: u64) -> (u64, u64) {
    let out = match std::process::Command::new("vm_stat").output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned(),
        Err(_) => return (0, 0),
    };
    let page_size: u64 = out
        .lines()
        .next()
        .and_then(|l| l.split("page size of ").nth(1))
        .and_then(|r| r.split(" bytes").next())
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(16384);
    let parse_pages = |label: &str| -> u64 {
        out.lines()
            .find(|l| l.starts_with(label))
            .and_then(|l| l.split(':').nth(1))
            .and_then(|v| v.trim().trim_end_matches('.').parse::<u64>().ok())
            .unwrap_or(0)
    };
    let avail_pages =
        parse_pages("Pages free") + parse_pages("Pages inactive") + parse_pages("Pages speculative");
    let avail_mb = avail_pages.saturating_mul(page_size) / (1024 * 1024);
    let load = if total_mb > 0 {
        ((total_mb.saturating_sub(avail_mb)) * 100) / total_mb
    } else {
        0
    };
    (avail_mb.min(total_mb), load.min(100))
}

#[cfg(target_os = "macos")]
fn platform_list_processes(filter: Option<&str>, limit: usize) -> Vec<Value> {
    let Ok(out) = std::process::Command::new("ps")
        .args(["-axo", "pid=,comm="])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut procs = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(pid_s) = parts.next() else { continue };
        let Ok(pid) = pid_s.trim().parse::<u32>() else {
            continue;
        };
        let comm = parts.next().unwrap_or("").trim();
        let name = std::path::Path::new(comm)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(comm);
        let matches = filter
            .map(|f| name.to_lowercase().contains(f) || comm.to_lowercase().contains(f))
            .unwrap_or(true);
        if matches {
            procs.push(json!({ "pid": pid, "name": name, "path": comm }));
            if procs.len() >= limit {
                break;
            }
        }
    }
    procs
}

#[cfg(target_os = "macos")]
fn read_clipboard_text() -> Option<String> {
    let out = std::process::Command::new("pbpaste").output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn platform_system_info() -> Value {
    json!({ "os": std::env::consts::OS })
}

#[cfg(not(any(windows, target_os = "macos")))]
fn platform_list_processes(_filter: Option<&str>, _limit: usize) -> Vec<Value> {
    Vec::new()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn read_clipboard_text() -> Option<String> {
    None
}
