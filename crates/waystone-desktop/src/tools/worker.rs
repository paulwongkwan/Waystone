use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

type BoxedDesktopJob = Box<dyn FnOnce() + Send + 'static>;
static NEXT_WORKER_GEN: AtomicU64 = AtomicU64::new(1);
static DESKTOP_WORKER: Mutex<Option<(u64, mpsc::Sender<BoxedDesktopJob>)>> = Mutex::new(None);
const WORKER_CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Run blocking desktop/UIA/GDI work on a warm single worker thread that auto-exits after 30s idle.
/// Enforces a per-call timeout and recycles the worker channel if a blocking OS call stalls.
pub(super) async fn run_desktop_blocking<F, R>(f: F) -> Result<R, String>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let (res_tx, res_rx) = tokio::sync::oneshot::channel();
    let job: BoxedDesktopJob = Box::new(move || {
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        let _ = res_tx.send(out);
    });

    {
        let mut guard = DESKTOP_WORKER
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut pending = Some(job);
        if let Some((_, ref tx)) = *guard {
            if let Some(j) = pending.take() {
                if let Err(mpsc::SendError(returned)) = tx.send(j) {
                    pending = Some(returned);
                }
            }
        }
        if let Some(j) = pending {
            let my_gen = NEXT_WORKER_GEN.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = mpsc::channel::<BoxedDesktopJob>();
            std::thread::Builder::new()
                .name("waystone-desktop-worker".into())
                .spawn(move || {
                    loop {
                        match rx.recv_timeout(Duration::from_secs(30)) {
                            Ok(task) => task(),
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                let mut wguard = DESKTOP_WORKER
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                if let Ok(task) = rx.try_recv() {
                                    drop(wguard);
                                    task();
                                    continue;
                                }
                                if wguard.as_ref().is_some_and(|(g, _)| *g == my_gen) {
                                    *wguard = None;
                                }
                                break;
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    #[cfg(target_os = "windows")]
                    crate::backend::windows::release_worker_com();
                })
                .map_err(|e| format!("Failed to spawn desktop worker: {e}"))?;
            tx.send(j)
                .map_err(|_| "Desktop worker channel closed immediately".to_string())?;
            *guard = Some((my_gen, tx));
        }
    }

    match tokio::time::timeout(WORKER_CALL_TIMEOUT, res_rx).await {
        Ok(Ok(Ok(val))) => Ok(val),
        Ok(Ok(Err(_))) => Err("Desktop worker panicked".to_string()),
        Ok(Err(_)) => Err("Desktop worker dropped result".to_string()),
        Err(_) => {
            // Recycle the stalled worker slot so subsequent calls get a fresh thread.
            if let Ok(mut guard) = DESKTOP_WORKER.lock() {
                *guard = None;
            }
            Err("Desktop worker timed out after 30s".to_string())
        }
    }
}
