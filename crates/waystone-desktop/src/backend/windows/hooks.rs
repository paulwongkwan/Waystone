use super::*;
pub(super) struct HeldModifiersGuard {
    vks: Vec<VIRTUAL_KEY>,
}

impl HeldModifiersGuard {
    pub(super) fn vks(&self) -> &[VIRTUAL_KEY] {
        &self.vks
    }

    pub(super) fn press(modifiers: &[Modifier]) -> Result<Self, DesktopError> {
        if modifiers.is_empty() {
            return Ok(Self { vks: Vec::new() });
        }
        let vks: Vec<VIRTUAL_KEY> = modifiers.iter().copied().map(modifier_vk).collect();
        ensure_no_user_modifiers_held(&[])?;
        let inputs: Vec<INPUT> = vks
            .iter()
            .map(|&vk| {
                let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) } as u16;
                let mut flags = KEYBD_EVENT_FLAGS(0);
                if crate::keys::is_windows_extended_vk(vk.0) {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: vk,
                            wScan: scan,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: EVENT_TAG,
                        },
                    },
                }
            })
            .collect();
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent != inputs.len() as u32 {
            return Err(DesktopError::action_failed("Failed to press modifier keys"));
        }
        std::thread::sleep(Duration::from_millis(10));
        Ok(Self { vks })
    }
}

impl Drop for HeldModifiersGuard {
    fn drop(&mut self) {
        if self.vks.is_empty() {
            return;
        }
        let inputs: Vec<INPUT> = self
            .vks
            .iter()
            .rev()
            .map(|&vk| {
                let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) } as u16;
                let mut flags = KEYEVENTF_KEYUP;
                if crate::keys::is_windows_extended_vk(vk.0) {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: vk,
                            wScan: scan,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: EVENT_TAG,
                        },
                    },
                }
            })
            .collect();
        unsafe {
            let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }
}

type HookSinkList = Vec<(u64, mpsc::Sender<UserEvent>)>;

pub(super) static NEXT_HOOK_SUB_ID: AtomicU64 = AtomicU64::new(1);
pub(super) static HOOK_SINKS: OnceLock<Mutex<HookSinkList>> = OnceLock::new();
pub(super) static HOOK_CLOCK: OnceLock<Instant> = OnceLock::new();

pub(super) fn hook_now_ms() -> u64 {
    HOOK_CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64
}

pub(super) fn remove_hook_subscriber(sub_id: u64) {
    if let Some(sinks) = HOOK_SINKS.get() {
        if let Ok(mut guard) = sinks.lock() {
            guard.retain(|(id, _)| *id != sub_id);
        }
    }
}

pub(super) fn forward_hook_event(ev: UserEvent) {
    if let Some(sinks) = HOOK_SINKS.get() {
        if let Ok(mut guard) = sinks.lock() {
            guard.retain(|(_, tx)| tx.send(ev).is_ok());
        }
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let wp = wparam.0 as u32;
        let kind = match wp {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(UserEventKind::KeyDown {
                escape: k.vkCode == 0x1B,
            }),
            WM_KEYUP | WM_SYSKEYUP => Some(UserEventKind::KeyUp),
            _ => None,
        };
        if let Some(kind) = kind {
            forward_hook_event(UserEvent {
                kind,
                tag: k.dwExtraInfo,
                t_ms: hook_now_ms(),
            });
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn ll_mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let wp = wparam.0 as u32;
        let kind = match wp {
            WM_MOUSEMOVE => Some(UserEventKind::MouseMove {
                x: m.pt.x,
                y: m.pt.y,
            }),
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => Some(UserEventKind::MouseDown),
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => Some(UserEventKind::MouseUp),
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => Some(UserEventKind::Scroll),
            _ => None,
        };
        if let Some(kind) = kind {
            forward_hook_event(UserEvent {
                kind,
                tag: m.dwExtraInfo,
                t_ms: hook_now_ms(),
            });
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Scoped low-level keyboard/mouse monitor active only during multi-step operations.
/// Zero background threads when idle. Supports nested monitors via unique subscriber IDs.
pub struct ScopedInputMonitor {
    sub_id: u64,
    rx: mpsc::Receiver<UserEvent>,
    thread_id: u32,
    arbiter: InputArbiter,
    hook_lost: Arc<AtomicBool>,
    kill_latched: Option<Arc<AtomicBool>>,
}

impl ScopedInputMonitor {
    #[allow(dead_code)]
    pub fn start() -> Option<Self> {
        Self::start_with_kill_latch(None)
    }

    pub fn start_with_kill_latch(kill_latched: Option<Arc<AtomicBool>>) -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        let sub_id = NEXT_HOOK_SUB_ID.fetch_add(1, Ordering::Relaxed);
        let sinks = HOOK_SINKS.get_or_init(|| Mutex::new(Vec::new()));
        {
            let mut guard = sinks.lock().ok()?;
            guard.push((sub_id, tx));
        }
        hook_now_ms();
        let hook_lost = Arc::new(AtomicBool::new(false));
        let hook_lost_thread = Arc::clone(&hook_lost);
        let abort = Arc::new(AtomicBool::new(false));
        let abort_thread = Arc::clone(&abort);
        let (ready_tx, ready_rx) = mpsc::channel::<Option<u32>>();
        let spawn_res = std::thread::Builder::new()
            .name("waystone-desktop-monitor".into())
            .spawn(move || unsafe {
                if abort_thread.load(Ordering::Acquire) {
                    return;
                }
                let module = GetModuleHandleW(None)
                    .ok()
                    .map(|m| windows::Win32::Foundation::HINSTANCE(m.0))
                    .unwrap_or_default();
                let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), module, 0);
                let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse_proc), module, 0);
                let (kb, ms) = match (kb, ms) {
                    (Ok(k), Ok(m)) => (k, m),
                    (k, m) => {
                        if let Ok(h) = k {
                            let _ = UnhookWindowsHookEx(h);
                        }
                        if let Ok(h) = m {
                            let _ = UnhookWindowsHookEx(h);
                        }
                        let _ = ready_tx.send(None);
                        return;
                    }
                };
                if abort_thread.load(Ordering::Acquire) {
                    let _ = UnhookWindowsHookEx(kb);
                    let _ = UnhookWindowsHookEx(ms);
                    return;
                }
                let mut msg = MSG::default();
                // Force creation of the thread message queue BEFORE signaling readiness so
                // an immediate Drop -> PostThreadMessageW(WM_QUIT) can never be lost.
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                if ready_tx.send(Some(GetCurrentThreadId())).is_err()
                    || abort_thread.load(Ordering::Acquire)
                {
                    let _ = UnhookWindowsHookEx(kb);
                    let _ = UnhookWindowsHookEx(ms);
                    return;
                }
                loop {
                    if abort_thread.load(Ordering::Acquire) {
                        break;
                    }
                    let gm = GetMessageW(&mut msg, None, 0, 0).0;
                    if gm == 0 {
                        break;
                    }
                    if gm == -1 {
                        hook_lost_thread.store(true, Ordering::SeqCst);
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(kb);
                let _ = UnhookWindowsHookEx(ms);
            });
        if spawn_res.is_err() {
            remove_hook_subscriber(sub_id);
            return None;
        }
        let thread_id = match ready_rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Some(tid)) => tid,
            Ok(None) => {
                remove_hook_subscriber(sub_id);
                return None;
            }
            Err(_) => {
                abort.store(true, Ordering::Release);
                if let Ok(Some(tid)) = ready_rx.try_recv() {
                    unsafe {
                        let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                    }
                }
                remove_hook_subscriber(sub_id);
                return None;
            }
        };
        Some(Self {
            sub_id,
            rx,
            thread_id,
            arbiter: InputArbiter::new(),
            hook_lost,
            kill_latched,
        })
    }

    pub fn set_expected_pointer(&mut self, x: i32, y: i32) {
        self.arbiter.set_expected_pointer(x, y);
    }

    pub fn check_user_takeover(&mut self) -> Result<(), DesktopError> {
        if self.hook_lost.swap(false, Ordering::SeqCst) {
            return Err(DesktopError::action_failed(
                "Aborted: input safety hook stopped unexpectedly.",
            ));
        }
        let mut interrupted = false;
        while let Ok(ev) = self.rx.try_recv() {
            match self.arbiter.observe(ev, true) {
                ArbiterDecision::Ignore => {}
                ArbiterDecision::Interrupt => {
                    interrupted = true;
                }
                ArbiterDecision::KillAll => {
                    if let Some(ref latch) = self.kill_latched {
                        latch.store(true, Ordering::Release);
                    }
                    return Err(DesktopError::action_failed(
                        "Emergency stop: Esc pressed twice by user.",
                    ));
                }
            }
        }
        if interrupted {
            return Err(DesktopError::action_failed(
                "Interrupted by user mouse/keyboard input.",
            ));
        }
        Ok(())
    }
}

impl Drop for ScopedInputMonitor {
    fn drop(&mut self) {
        remove_hook_subscriber(self.sub_id);
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

