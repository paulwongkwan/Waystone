use anyhow::Result;
use slint::{ModelRc, VecModel};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use waystone_core::{AppConfig, Database, SecretVault};

use crate::gui::ctx::GuiContext;
use crate::gui::helpers::redact_secrets_for_export;
use crate::gui::{DoctorCheckRow, WaystoneWindow};
use crate::logging;

#[derive(Debug, Clone)]
pub struct DiagnosticCheck {
    pub id: String,
    pub name: String,
    pub status: &'static str,
    pub detail: String,
}

pub fn run_diagnostics_checks(port_override: Option<u16>) -> Vec<DiagnosticCheck> {
    let mut checks = Vec::new();
    let cfg_path = AppConfig::config_path();
    let cfg = AppConfig::load_or_default();
    let port = port_override.unwrap_or_else(|| cfg.effective_port());

    // 1. Config check
    if cfg_path.is_file() {
        checks.push(DiagnosticCheck {
            id: "config".into(),
            name: "Configuration".into(),
            status: "ok",
            detail: format!(
                "Loaded {} (port={}, profile={})",
                cfg_path.display(),
                port,
                cfg.active_profile.as_deref().unwrap_or("default")
            ),
        });
    } else {
        checks.push(DiagnosticCheck {
            id: "config".into(),
            name: "Configuration".into(),
            status: "warn",
            detail: format!("Using defaults (no file at {})", cfg_path.display()),
        });
    }

    // 2. Database check
    match Database::open_default() {
        Ok(db) => {
            let audit_count = db.recent_audit_logs(50).map(|v| v.len()).unwrap_or(0);
            checks.push(DiagnosticCheck {
                id: "database".into(),
                name: "SQLite Catalog & Audit DB".into(),
                status: "ok",
                detail: format!("Opened cleanly ({audit_count} recent audit entries)"),
            });
        }
        Err(err) => checks.push(DiagnosticCheck {
            id: "database".into(),
            name: "SQLite Catalog & Audit DB".into(),
            status: "fail",
            detail: format!("Database open failed: {err}"),
        }),
    }

    // 3. Vault check
    match SecretVault::open_default() {
        Ok(_) => checks.push(DiagnosticCheck {
            id: "vault".into(),
            name: "Encrypted Secret Vault".into(),
            status: "ok",
            detail: "SecretVault initialized and readable".into(),
        }),
        Err(err) => checks.push(DiagnosticCheck {
            id: "vault".into(),
            name: "Encrypted Secret Vault".into(),
            status: "fail",
            detail: format!("SecretVault error: {err}"),
        }),
    }

    // 4. Gateway HTTP health check
    let health_ok = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::time::Duration::from_millis(400),
    )
    .is_ok();
    checks.push(DiagnosticCheck {
        id: "gateway_port".into(),
        name: "Local Gateway Endpoint".into(),
        status: if health_ok { "ok" } else { "warn" },
        detail: if health_ok {
            format!("127.0.0.1:{port} is accepting connections")
        } else {
            format!("127.0.0.1:{port} is not currently listening")
        },
    });

    // 5. AI clients check
    let agents = waystone_agents::detect_all_agents(&cfg);
    let installed = agents.iter().filter(|a| a.installed).count();
    let connected = agents.iter().filter(|a| a.connected).count();
    checks.push(DiagnosticCheck {
        id: "clients".into(),
        name: "AI Client Integrations".into(),
        status: if installed > 0 { "ok" } else { "warn" },
        detail: format!(
            "{installed}/{} supported clients detected, {connected} connected",
            agents.len()
        ),
    });

    // 6. Crash log check
    let crash_tail = logging::read_recent_crash_logs(10);
    checks.push(DiagnosticCheck {
        id: "crash_log".into(),
        name: "Crash History".into(),
        status: if crash_tail.trim().is_empty() { "ok" } else { "warn" },
        detail: if crash_tail.trim().is_empty() {
            "No crash entries recorded".into()
        } else {
            format!("Recent crash entries present in {}", logging::crash_log_path().display())
        },
    });

    checks
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Writes a valid stored (uncompressed) ZIP archive using pure Rust.
pub fn write_stored_zip(out_path: &Path, entries: &[(&str, &[u8])]) -> Result<()> {
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut buf = Vec::new();
    let mut central = Vec::new();

    for &(name, data) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(data);
        let size = data.len() as u32;
        let offset = buf.len() as u32;

        // Local file header
        buf.write_all(&0x0403_4b50u32.to_le_bytes())?;
        buf.write_all(&20u16.to_le_bytes())?; // version needed
        buf.write_all(&0u16.to_le_bytes())?; // flags
        buf.write_all(&0u16.to_le_bytes())?; // method: stored (0)
        buf.write_all(&0u16.to_le_bytes())?; // mod time
        buf.write_all(&0u16.to_le_bytes())?; // mod date
        buf.write_all(&crc.to_le_bytes())?;
        buf.write_all(&size.to_le_bytes())?;
        buf.write_all(&size.to_le_bytes())?;
        buf.write_all(&(name_bytes.len() as u16).to_le_bytes())?;
        buf.write_all(&0u16.to_le_bytes())?; // extra len
        buf.write_all(name_bytes)?;
        buf.write_all(data)?;

        // Central directory header
        central.write_all(&0x0201_4b50u32.to_le_bytes())?;
        central.write_all(&20u16.to_le_bytes())?;
        central.write_all(&20u16.to_le_bytes())?;
        central.write_all(&0u16.to_le_bytes())?;
        central.write_all(&0u16.to_le_bytes())?;
        central.write_all(&0u16.to_le_bytes())?;
        central.write_all(&0u16.to_le_bytes())?;
        central.write_all(&crc.to_le_bytes())?;
        central.write_all(&size.to_le_bytes())?;
        central.write_all(&size.to_le_bytes())?;
        central.write_all(&(name_bytes.len() as u16).to_le_bytes())?;
        central.write_all(&0u16.to_le_bytes())?;
        central.write_all(&0u16.to_le_bytes())?;
        central.write_all(&0u16.to_le_bytes())?;
        central.write_all(&0u16.to_le_bytes())?;
        central.write_all(&0u32.to_le_bytes())?;
        central.write_all(&offset.to_le_bytes())?;
        central.write_all(name_bytes)?;
    }

    let cd_offset = buf.len() as u32;
    let cd_size = central.len() as u32;
    buf.write_all(&central)?;

    // End of central directory
    buf.write_all(&0x0605_4b50u32.to_le_bytes())?;
    buf.write_all(&0u16.to_le_bytes())?;
    buf.write_all(&0u16.to_le_bytes())?;
    buf.write_all(&(entries.len() as u16).to_le_bytes())?;
    buf.write_all(&(entries.len() as u16).to_le_bytes())?;
    buf.write_all(&cd_size.to_le_bytes())?;
    buf.write_all(&cd_offset.to_le_bytes())?;
    buf.write_all(&0u16.to_le_bytes())?;

    std::fs::write(out_path, &buf)?;
    Ok(())
}

pub fn export_diagnostics_zip(out_path: Option<PathBuf>) -> Result<PathBuf> {
    let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let target = out_path.unwrap_or_else(|| {
        logging::logs_dir().join(format!("waystone-diagnostics-{ts}.zip"))
    });
    let checks = run_diagnostics_checks(None);
    let doctor_report = checks
        .iter()
        .map(|c| format!("[{}] {}: {}", c.status.to_uppercase(), c.name, c.detail))
        .collect::<Vec<_>>()
        .join("\n");

    let cfg_raw = std::fs::read_to_string(AppConfig::config_path()).unwrap_or_default();
    let cfg_redacted = redact_secrets_for_export(&cfg_raw);
    let app_logs = redact_secrets_for_export(&logging::read_recent_app_logs(400));
    let crash_logs = redact_secrets_for_export(&logging::read_recent_crash_logs(200));

    let cfg = AppConfig::load_or_default();
    let agents_json = serde_json::to_string_pretty(&waystone_agents::detect_all_agents(&cfg))
        .unwrap_or_else(|_| "[]".into());

    write_stored_zip(
        &target,
        &[
            ("doctor.txt", doctor_report.as_bytes()),
            ("config-redacted.toml", cfg_redacted.as_bytes()),
            ("agents.json", agents_json.as_bytes()),
            ("app-recent.log", app_logs.as_bytes()),
            ("crash-recent.log", crash_logs.as_bytes()),
        ],
    )?;
    Ok(target)
}

pub fn run_cli_doctor(port_override: Option<u16>) -> Result<()> {
    let checks = run_diagnostics_checks(port_override);
    let mut has_fail = false;
    for chk in &checks {
        println!("[{:4}] {}: {}", chk.status.to_uppercase(), chk.name, chk.detail);
        if chk.status == "fail" {
            has_fail = true;
        }
    }
    if has_fail {
        std::process::exit(1);
    }
    Ok(())
}

pub fn run_cli_export_diagnostics(out_path: Option<PathBuf>) -> Result<()> {
    let path = export_diagnostics_zip(out_path)?;
    println!("Exported redacted diagnostics archive to {}", path.display());
    Ok(())
}

pub fn wire_doctor_callbacks(w: &WaystoneWindow, ctx: GuiContext) {
    let ctx_run = ctx.clone();
    w.on_run_doctor_checks(move || {
        let c = ctx_run.clone();
        c.rt.spawn(async move {
            let checks = tokio::task::spawn_blocking(|| run_diagnostics_checks(None))
                .await
                .unwrap_or_default();
            let summary = format!(
                "{} checks: {} ok, {} warn, {} fail",
                checks.len(),
                checks.iter().filter(|x| x.status == "ok").count(),
                checks.iter().filter(|x| x.status == "warn").count(),
                checks.iter().filter(|x| x.status == "fail").count(),
            );
            let ui_weak = c.ui_weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ui_weak.upgrade() {
                    let rows: Vec<DoctorCheckRow> = checks
                        .into_iter()
                        .map(|x| DoctorCheckRow {
                            id: x.id.into(),
                            name: x.name.into(),
                            status: x.status.into(),
                            detail: x.detail.into(),
                        })
                        .collect();
                    w.set_doctor_checks(ModelRc::from(Rc::new(VecModel::from(rows))));
                    w.set_doctor_summary(summary.into());
                }
            });
        });
    });

    let ctx_exp = ctx;
    w.on_export_diagnostics_zip(move || {
        let c = ctx_exp.clone();
        let rt = c.rt.clone();
        rt.spawn(async move {
            let res = tokio::task::spawn_blocking(|| export_diagnostics_zip(None)).await;
            match res {
                Ok(Ok(path)) => {
                    let _ = crate::platform::open_folder(
                        path.parent().unwrap_or_else(|| Path::new(".")),
                    );
                    c.show_banner(
                        false,
                        format!("Exported diagnostics ZIP: {}", path.display()),
                    );
                }
                Ok(Err(err)) => c.show_banner(true, format!("Diagnostics export failed: {err}")),
                Err(err) => c.show_banner(true, format!("Diagnostics task error: {err}")),
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_stored_zip_produces_valid_pk_headers() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("diag.zip");
        write_stored_zip(&zip_path, &[("doctor.txt", b"ok\n"), ("a.log", b"hello")]).unwrap();
        let bytes = std::fs::read(&zip_path).unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"));
        assert!(bytes.windows(4).any(|w| w == b"PK\x05\x06"));
    }
}
