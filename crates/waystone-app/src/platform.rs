use anyhow::Result;
use slint::ComponentHandle;
use std::path::Path;

use crate::gui::WaystoneWindow;

/// Shows a blocking native error dialog (Windows GUI builds have no console for stderr).
pub fn show_fatal_error(title: &str, message: &str) {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
        let t = wide(title);
        let m = wide(message);
        unsafe {
            MessageBoxW(None, PCWSTR(m.as_ptr()), PCWSTR(t.as_ptr()), MB_OK | MB_ICONERROR);
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("{title}: {message}");
    }
}

pub fn open_url(raw_url: &str) -> Result<()> {
    let trimmed = raw_url.trim();
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| anyhow::anyhow!("Invalid URL '{trimmed}': {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => anyhow::bail!("Refusing to open non-HTTP(S) URL scheme '{other}'"),
    }
    #[cfg(windows)]
    {
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", parsed.as_str()])
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(parsed.as_str())
            .spawn()?;
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(parsed.as_str())
            .spawn()?;
        Ok(())
    }
}

pub fn open_folder(dir: &Path) -> Result<()> {
    if !dir.exists() {
        anyhow::bail!("Directory does not exist: {}", dir.display());
    }
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(dir).spawn()?;
        Ok(())
    }
}

pub fn restore_and_focus_window(ui_weak: &slint::Weak<WaystoneWindow>) {
    if let Some(w) = ui_weak.upgrade() {
        let _ = w.show();
        #[cfg(windows)]
        {
            focus_waystone_win32_window();
            // When launched with `--minimized`, `w.show()` registers the window in
            // Slint's `inactive_windows` and creates the Win32 HWND on the next
            // `about_to_wait` tick. Retry focus shortly after so first-time restore works.
            slint::Timer::single_shot(std::time::Duration::from_millis(60), || {
                focus_waystone_win32_window();
            });
        }
    }
}

#[cfg(windows)]
pub fn is_window_minimized() -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    };

    struct Probe {
        pid: u32,
        minimized: AtomicBool,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let probe = &*(lparam.0 as *const Probe);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == probe.pid && IsWindowVisible(hwnd).as_bool() {
            let mut buf = [0u16; 64];
            let len = GetClassNameW(hwnd, &mut buf);
            if len > 0 {
                let cls = String::from_utf16_lossy(&buf[..len as usize]);
                if cls == "Window Class" {
                    if IsIconic(hwnd).as_bool() {
                        probe.minimized.store(true, Ordering::Relaxed);
                    }
                    return BOOL(0);
                }
            }
        }
        BOOL(1)
    }

    unsafe {
        let probe = Probe {
            pid: GetCurrentProcessId(),
            minimized: AtomicBool::new(false),
        };
        let _ = EnumWindows(Some(enum_proc), LPARAM(&probe as *const Probe as isize));
        probe.minimized.load(Ordering::Relaxed)
    }
}

#[cfg(not(windows))]
pub fn is_window_minimized() -> bool {
    false
}

#[cfg(windows)]
fn focus_waystone_win32_window() {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::System::Threading::{
        AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, FlashWindowEx, GetClassNameW, GetForegroundWindow,
        GetWindowThreadProcessId, SetForegroundWindow, SetWindowPos, ShowWindow, FLASHWINFO,
        FLASHW_ALL, FLASHW_TIMERNOFG, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE,
        SWP_SHOWWINDOW, SW_RESTORE, SW_SHOW,
    };

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let target_pid = lparam.0 as u32;
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == target_pid {
            let mut buf = [0u16; 64];
            let len = GetClassNameW(hwnd, &mut buf);
            if len > 0 {
                let cls = String::from_utf16_lossy(&buf[..len as usize]);
                if cls == "Window Class" {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
                    let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
                    let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
                    let _ = BringWindowToTop(hwnd);

                    if !SetForegroundWindow(hwnd).as_bool() {
                        let fg = GetForegroundWindow();
                        let fg_tid = if !fg.0.is_null() {
                            GetWindowThreadProcessId(fg, None)
                        } else {
                            0
                        };
                        let cur_tid = GetCurrentThreadId();
                        let attached = fg_tid != 0
                            && fg_tid != cur_tid
                            && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
                        let focused = SetForegroundWindow(hwnd).as_bool();
                        if attached {
                            let _ = AttachThreadInput(cur_tid, fg_tid, false);
                        }
                        if !focused {
                            let fi = FLASHWINFO {
                                cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                                hwnd,
                                dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
                                uCount: 5,
                                dwTimeout: 0,
                            };
                            let _ = FlashWindowEx(&fi);
                        }
                    }
                    return BOOL(0);
                }
            }
        }
        BOOL(1)
    }

    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(GetCurrentProcessId() as isize));
    }
}

pub fn current_working_set_mb() -> f64 {
    #[cfg(windows)]
    {
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows::Win32::System::Threading::GetCurrentProcess;

        unsafe {
            let mut pmc = PROCESS_MEMORY_COUNTERS {
                cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                ..Default::default()
            };
            if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).is_ok() {
                pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)
            } else {
                0.0
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let pid = std::process::id().to_string();
        std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f64>().ok())
            .map(|kb| kb / 1024.0)
            .unwrap_or(0.0)
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| {
                status.lines().find_map(|line| {
                    let rest = line.strip_prefix("VmRSS:")?;
                    let kb_str = rest.split_whitespace().next()?;
                    kb_str.parse::<f64>().ok().map(|kb| kb / 1024.0)
                })
            })
            .unwrap_or(0.0)
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        0.0
    }
}

pub fn copy_to_clipboard(text: &str) -> Result<()> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{GlobalFree, HANDLE};
        use windows::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
        const CF_UNICODETEXT_ID: u32 = 13;

        struct ClipboardGuard;
        impl Drop for ClipboardGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseClipboard();
                }
            }
        }

        let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let bytes = wide.len() * 2;
        unsafe {
            OpenClipboard(None).map_err(|e| anyhow::anyhow!("OpenClipboard failed: {e}"))?;
            let _guard = ClipboardGuard;
            EmptyClipboard().map_err(|e| anyhow::anyhow!("EmptyClipboard failed: {e}"))?;
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes)
                .map_err(|e| anyhow::anyhow!("GlobalAlloc failed: {e}"))?;
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                let _ = GlobalFree(hmem);
                anyhow::bail!("GlobalLock returned null");
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);
            if let Err(e) = SetClipboardData(CF_UNICODETEXT_ID, HANDLE(hmem.0)) {
                let _ = GlobalFree(hmem);
                anyhow::bail!("SetClipboardData failed: {e}");
            }
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        use std::process::Stdio;
        let mut child = std::process::Command::new("pbcopy")
            .stdin(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() {
            anyhow::bail!("pbcopy exited with status {status}");
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        use std::process::Stdio;

        let mut candidates: Vec<(&str, &[&str])> = Vec::new();
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            candidates.push(("wl-copy", &[]));
        }
        candidates.push(("xclip", &["-selection", "clipboard"]));
        candidates.push(("xsel", &["--clipboard", "--input"]));

        for (cmd, args) in candidates {
            if let Ok(mut child) = std::process::Command::new(cmd)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                if let Ok(status) = child.wait() {
                    if status.success() {
                        return Ok(());
                    }
                }
            }
        }
        anyhow::bail!("Clipboard copy requires wl-copy, xclip, or xsel on Linux")
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = text;
        Ok(())
    }
}

pub fn set_autostart(enabled: bool) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
        use windows::Win32::System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
            KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
        };

        let subkey: Vec<u16> = std::ffi::OsStr::new("Software\\Microsoft\\Windows\\CurrentVersion\\Run")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let value_name: Vec<u16> = std::ffi::OsStr::new("Waystone")
            .encode_wide()
            .chain(Some(0))
            .collect();

        unsafe {
            let mut hkey = HKEY::default();
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            );
            if status != ERROR_SUCCESS {
                anyhow::bail!("RegCreateKeyExW failed with status {}", status.0);
            }

            let op_res = if enabled {
                let exe = std::env::current_exe()?;
                let cmd = format!("\"{}\" --minimized", exe.display());
                let data: Vec<u16> = std::ffi::OsStr::new(&cmd)
                    .encode_wide()
                    .chain(Some(0))
                    .collect();
                let bytes = std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2);
                let set_status = RegSetValueExW(
                    hkey,
                    PCWSTR(value_name.as_ptr()),
                    0,
                    REG_SZ,
                    Some(bytes),
                );
                if set_status == ERROR_SUCCESS {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!(
                        "RegSetValueExW failed with status {}",
                        set_status.0
                    ))
                }
            } else {
                let del_status = RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr()));
                if del_status == ERROR_SUCCESS || del_status == ERROR_FILE_NOT_FOUND {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!(
                        "RegDeleteValueW failed with status {}",
                        del_status.0
                    ))
                }
            };

            let _ = RegCloseKey(hkey);
            op_res
        }
    }
    #[cfg(target_os = "macos")]
    {
        let Some(home) = waystone_core::home_dir() else {
            anyhow::bail!("Cannot resolve HOME directory for LaunchAgent");
        };
        let agents_dir = home.join("Library").join("LaunchAgents");
        let plist_path = agents_dir.join("com.waystone.gateway.plist");
        if enabled {
            let exe = std::env::current_exe()?;
            let exe_str = exe
                .to_string_lossy()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            let plist = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>com.waystone.gateway</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe_str}</string>
    <string>--minimized</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
</dict>
</plist>
"#
            );
            std::fs::create_dir_all(&agents_dir)?;
            std::fs::write(&plist_path, plist)?;
        } else if plist_path.exists() {
            std::fs::remove_file(&plist_path)?;
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let config_root = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| waystone_core::home_dir().map(|h| h.join(".config")))
            .ok_or_else(|| anyhow::anyhow!("Cannot resolve XDG_CONFIG_HOME or HOME for autostart"))?;
        let autostart_dir = config_root.join("autostart");
        let desktop_path = autostart_dir.join("waystone.desktop");
        if enabled {
            let exe = std::env::var_os("APPIMAGE")
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from)
                .unwrap_or(std::env::current_exe()?);
            let exec_line = format_linux_desktop_exec(&exe.to_string_lossy())?;
            let desktop = format!(
                "[Desktop Entry]\n\
                 Type=Application\n\
                 Name=Waystone\n\
                 Comment=Skill & MCP Gateway\n\
                 Exec={exec_line}\n\
                 Icon=waystone\n\
                 Terminal=false\n\
                 Categories=Development;Utility;\n\
                 X-GNOME-Autostart-enabled=true\n"
            );
            std::fs::create_dir_all(&autostart_dir)?;
            std::fs::write(&desktop_path, desktop)?;
        } else if desktop_path.exists() {
            std::fs::remove_file(&desktop_path)?;
        }
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = enabled;
        Ok(())
    }
}

#[cfg(any(target_os = "linux", test))]
fn format_linux_desktop_exec(exe: &str) -> Result<String> {
    if exe.contains(['\r', '\n', '\0']) {
        anyhow::bail!("Executable path contains illegal control characters");
    }
    let mut escaped = String::with_capacity(exe.len() + 8);
    for ch in exe.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '`' => escaped.push_str("\\`"),
            '$' => escaped.push_str("\\$"),
            '%' => escaped.push_str("%%"),
            other => escaped.push(other),
        }
    }
    Ok(format!("\"{escaped}\" --minimized"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_linux_desktop_exec_escapes_special_chars_and_rejects_control_chars() {
        assert_eq!(
            format_linux_desktop_exec("/opt/waystone/waystone").unwrap(),
            "\"/opt/waystone/waystone\" --minimized"
        );
        assert_eq!(
            format_linux_desktop_exec(r#"/home/u/a"b`c$d\e%f/waystone"#).unwrap(),
            r#""/home/u/a\"b\`c\$d\\e%%f/waystone" --minimized"#
        );
        assert!(format_linux_desktop_exec("/tmp/bad\nExec=evil").is_err());
        assert!(format_linux_desktop_exec("/tmp/bad\rpath").is_err());
        assert!(format_linux_desktop_exec("/tmp/bad\0path").is_err());
    }
}
