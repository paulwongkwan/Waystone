//! On-demand Linux AT-SPI2 accessibility signal watcher (`zbus`).
//!
//! Subscribes to `org.a11y.atspi.Event.{Object,Window,Focus,Document}` on the AT-SPI2
//! session bus, maps sender bus names to Unix PIDs (cached per sender), filters out
//! steadily ticking noisy controls via `Recent`, and auto-exits after 30s of inactivity
//! (`WATCHER_IDLE_TIMEOUT`) so zero idle background threads remain.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use zbus::message::Type as MessageType;
use zbus::zvariant::Value as ZValue;
use zbus::{Connection, MessageStream};

use crate::settle::{idle_duration, record_platform_event, Recent, WATCHER_IDLE_TIMEOUT};

static WATCHER_RUNNING: AtomicBool = AtomicBool::new(false);

const INTERFACES: [&str; 4] = [
    "org.a11y.atspi.Event.Object",
    "org.a11y.atspi.Event.Window",
    "org.a11y.atspi.Event.Focus",
    "org.a11y.atspi.Event.Document",
];

fn hash_path(path: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    h.finish()
}

/// Ensures the background AT-SPI2 signal watcher thread is running.
/// Returns `true` if the watcher is active (or just started successfully).
pub fn ensure_atspi_event_watcher() -> bool {
    if WATCHER_RUNNING.load(Ordering::Acquire) {
        return true;
    }
    if WATCHER_RUNNING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return true;
    }

    let (ready_tx, ready_rx) = mpsc::sync_channel::<bool>(1);
    let spawned = std::thread::Builder::new()
        .name("waystone-atspi-events".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                WATCHER_RUNNING.store(false, Ordering::Release);
                let _ = ready_tx.send(false);
                return;
            };
            rt.block_on(run_atspi_watch(ready_tx));
            WATCHER_RUNNING.store(false, Ordering::Release);
        });

    if spawned.is_err() {
        WATCHER_RUNNING.store(false, Ordering::Release);
        return false;
    }

    ready_rx
        .recv_timeout(Duration::from_millis(800))
        .unwrap_or(false)
}

async fn connect_atspi_async() -> Option<Connection> {
    let session = Connection::session().await.ok()?;
    let _ = session
        .call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &("org.a11y.Status", "IsEnabled", ZValue::from(true)),
        )
        .await;
    let bus_addr: String = session
        .call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.a11y.Bus"),
            "GetAddress",
            &(),
        )
        .await
        .ok()
        .and_then(|m| m.body().deserialize().ok())
        .unwrap_or_default();
    if bus_addr.is_empty() {
        return Some(session);
    }
    zbus::connection::Builder::address(bus_addr.as_str())
        .ok()?
        .build()
        .await
        .ok()
}

async fn resolve_sender_pid(conn: &Connection, sender: &str) -> Option<u32> {
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "GetConnectionUnixProcessID",
        &(sender,),
    )
    .await
    .ok()
    .and_then(|m| m.body().deserialize::<u32>().ok())
    .filter(|&pid| pid > 0)
}

async fn run_atspi_watch(ready_tx: mpsc::SyncSender<bool>) {
    let Some(conn) = connect_atspi_async().await else {
        let _ = ready_tx.send(false);
        return;
    };

    for interface in INTERFACES {
        if conn
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "AddMatch",
                &format!("type='signal',interface='{interface}'"),
            )
            .await
            .is_err()
        {
            let _ = ready_tx.send(false);
            return;
        }
    }
    for event in ["object:", "window:", "focus:", "document:"] {
        let _ = conn
            .call_method(
                Some("org.a11y.atspi.Registry"),
                "/org/a11y/atspi/registry",
                Some("org.a11y.atspi.Registry"),
                "RegisterEvent",
                &event,
            )
            .await;
    }

    let mut stream = MessageStream::from(&conn);
    let _ = ready_tx.send(true);

    let started = Instant::now();
    let own_pid = std::process::id();
    let mut pid_by_sender: HashMap<String, u32> = HashMap::new();
    let mut recent: HashMap<(u32, u64), Recent> = HashMap::new();

    loop {
        let next_msg = tokio::time::timeout(Duration::from_secs(5), stream.next()).await;
        match next_msg {
            Err(_) => {
                if idle_duration() >= WATCHER_IDLE_TIMEOUT {
                    break;
                }
            }
            Ok(None) => break,
            Ok(Some(Err(_))) => continue,
            Ok(Some(Ok(message))) => {
                if idle_duration() >= WATCHER_IDLE_TIMEOUT {
                    break;
                }
                if message.message_type() != MessageType::Signal {
                    continue;
                }
                let header = message.header();
                let is_event = header
                    .interface()
                    .is_some_and(|i| i.as_str().starts_with("org.a11y.atspi.Event."));
                if !is_event {
                    continue;
                }
                let Some(sender) = header.sender() else {
                    continue;
                };
                let sender_str = sender.as_str();
                let pid = if let Some(&cached) = pid_by_sender.get(sender_str) {
                    cached
                } else {
                    let Some(resolved) = resolve_sender_pid(&conn, sender_str).await else {
                        continue;
                    };
                    if pid_by_sender.len() > 256 {
                        pid_by_sender.clear();
                    }
                    pid_by_sender.insert(sender_str.to_string(), resolved);
                    resolved
                };
                if pid == 0 || pid == own_pid {
                    continue;
                }
                let sec = started.elapsed().as_secs();
                if recent.len() > 4096 {
                    recent.retain(|_, r| r.last_second().is_some_and(|s| sec.saturating_sub(s) < 10));
                }
                let path_hash = header.path().map(|p| hash_path(p.as_str())).unwrap_or(0);
                if recent.entry((pid, path_hash)).or_default().noisy(sec) {
                    continue;
                }
                record_platform_event(pid);
            }
        }
    }
}
