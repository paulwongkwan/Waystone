//! On-demand Win32 `SetWinEventHook(WINEVENT_OUTOFCONTEXT)` accessibility event watcher.
//!
//! - Zero DLL injection (`WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS`).
//! - Zero cross-process COM calls inside the callback (~nanosecond PID lookup + counter bump).
//! - Excludes mouse cursor (`OBJID_CURSOR`), blinking caret (`OBJID_CARET`), and noisy
//!   per-child location spam, plus suppresses steadily ticking controls via `Recent`.
//! - Auto-exits cleanly after 30s of inactivity (`WATCHER_IDLE_TIMEOUT`) so zero idle
//!   background threads remain.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, GetWindowThreadProcessId, KillTimer, SetTimer,
    TranslateMessage, EVENT_OBJECT_CREATE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_VALUECHANGE,
    EVENT_SYSTEM_DIALOGEND, EVENT_SYSTEM_MENUSTART, MSG, OBJID_CARET, OBJID_CLIENT, OBJID_CURSOR,
    OBJID_WINDOW, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_TIMER,
};

use crate::settle::{idle_duration, record_platform_event, Recent, WATCHER_IDLE_TIMEOUT};

static WATCHER_RUNNING: AtomicBool = AtomicBool::new(false);

struct NoiseFilterState {
    started: Instant,
    own_pid: u32,
    recent: HashMap<(u32, u64), Recent>,
}

impl NoiseFilterState {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            own_pid: std::process::id(),
            recent: HashMap::new(),
        }
    }

    fn should_count(&mut self, pid: u32, hwnd: HWND, id_object: i32, id_child: i32) -> bool {
        if pid == 0 || pid == self.own_pid {
            return false;
        }
        let sec = self.started.elapsed().as_secs();
        if self.recent.len() > 4096 {
            self.recent
                .retain(|_, r| r.last_second().is_some_and(|s| sec.saturating_sub(s) < 10));
        }
        let key = ((hwnd.0 as usize as u64).rotate_left(17))
            ^ ((id_object as u32 as u64) << 32)
            ^ (id_child as u32 as u64);
        !self.recent.entry((pid, key)).or_default().noisy(sec)
    }
}

thread_local! {
    static NOISE_FILTER: RefCell<NoiseFilterState> = RefCell::new(NoiseFilterState::new());
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if hwnd.0.is_null() {
        return;
    }
    if id_object == OBJID_CURSOR.0 || id_object == OBJID_CARET.0 {
        return;
    }
    if event == EVENT_OBJECT_LOCATIONCHANGE
        && id_object != OBJID_WINDOW.0
        && id_object != OBJID_CLIENT.0
    {
        return;
    }
    let mut pid: u32 = 0;
    let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 {
        return;
    }
    let accept = NOISE_FILTER.with(|cell| {
        cell.borrow_mut()
            .should_count(pid, hwnd, id_object, id_child)
    });
    if accept {
        record_platform_event(pid);
    }
}

/// Ensures the background WinEvent watcher thread is running.
/// Returns `true` if the watcher is active (or just started successfully).
pub fn ensure_win_event_watcher() -> bool {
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
        .name("waystone-win-events".into())
        .spawn(move || {
            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            let h_sys = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_MENUSTART,
                    EVENT_SYSTEM_DIALOGEND,
                    None,
                    Some(win_event_proc),
                    0,
                    0,
                    flags,
                )
            };
            let h_obj = unsafe {
                SetWinEventHook(
                    EVENT_OBJECT_CREATE,
                    EVENT_OBJECT_VALUECHANGE,
                    None,
                    Some(win_event_proc),
                    0,
                    0,
                    flags,
                )
            };

            let ok = !h_sys.0.is_null() || !h_obj.0.is_null();
            if !ok {
                WATCHER_RUNNING.store(false, Ordering::Release);
                let _ = ready_tx.send(false);
                return;
            }

            let timer_id = unsafe { SetTimer(None, 0, 5_000, None) };
            let _ = ready_tx.send(true);

            let mut msg = MSG::default();
            loop {
                let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                if ret.0 <= 0 {
                    break;
                }
                if msg.message == WM_TIMER && idle_duration() >= WATCHER_IDLE_TIMEOUT {
                    break;
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            unsafe {
                if timer_id != 0 {
                    let _ = KillTimer(None, timer_id);
                }
                if !h_sys.0.is_null() {
                    let _ = UnhookWinEvent(h_sys);
                }
                if !h_obj.0.is_null() {
                    let _ = UnhookWinEvent(h_obj);
                }
            }
            WATCHER_RUNNING.store(false, Ordering::Release);
        });

    if spawned.is_err() {
        WATCHER_RUNNING.store(false, Ordering::Release);
        return false;
    }

    ready_rx
        .recv_timeout(Duration::from_millis(500))
        .unwrap_or(false)
}
