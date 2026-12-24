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

pub(super) static HOOK_SINK: OnceLock<Mutex<Option<mpsc::Sender<UserEvent>>>> = OnceLock::new();
pub(super) static HOOK_CLOCK: OnceLock<Instant> = OnceLock::new();
pub(super) static HOOK_LOST: AtomicBool = AtomicBool::new(false);

pub(super) fn hook_now_ms() -> u64 {
    HOOK_CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64
}

pub(super) fn forward_hook_event(ev: UserEvent) {
    if let Some(sink) = HOOK_SINK.get() {
        if let Ok(guard) = sink.lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.send(ev);
            }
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
/// Zero background threads when idle.
pub struct ScopedInputMonitor {
    rx: mpsc::Receiver<UserEvent>,
    thread_id: u32,
    arbiter: InputArbiter,
}

impl ScopedInputMonitor {
    pub fn start() -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        let sink = HOOK_SINK.get_or_init(|| Mutex::new(None));
        *sink.lock().ok()? = Some(tx);
        HOOK_LOST.store(false, Ordering::SeqCst);
        hook_now_ms();
        let (ready_tx, ready_rx) = mpsc::channel::<Option<u32>>();
        std::thread::Builder::new()
            .name("waystone-desktop-monitor".into())
            .spawn(move || unsafe {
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
                let mut msg = MSG::default();
                // Force creation of the thread message queue BEFORE signaling readiness so
                // an immediate Drop -> PostThreadMessageW(WM_QUIT) can never be lost.
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                let _ = ready_tx.send(Some(GetCurrentThreadId()));
                loop {
                    let gm = GetMessageW(&mut msg, None, 0, 0).0;
                    if gm == 0 {
                        break;
                    }
                    if gm == -1 {
                        HOOK_LOST.store(true, Ordering::SeqCst);
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(kb);
                let _ = UnhookWindowsHookEx(ms);
            })
            .ok()?;
        let thread_id = ready_rx.recv_timeout(Duration::from_millis(500)).ok()??;
        Some(Self {
            rx,
            thread_id,
            arbiter: InputArbiter::new(),
        })
    }

    pub fn set_expected_pointer(&mut self, x: i32, y: i32) {
        self.arbiter.set_expected_pointer(x, y);
    }

    pub fn check_user_takeover(&mut self) -> Result<(), DesktopError> {
        if HOOK_LOST.swap(false, Ordering::SeqCst) {
            return Err(DesktopError::action_failed(
                "Aborted: input safety hook stopped unexpectedly.",
            ));
        }
        while let Ok(ev) = self.rx.try_recv() {
            match self.arbiter.observe(ev, true) {
                ArbiterDecision::Ignore => {}
                ArbiterDecision::Interrupt => {
                    return Err(DesktopError::action_failed(
                        "Interrupted by user mouse/keyboard input.",
                    ));
                }
                ArbiterDecision::KillAll => {
                    return Err(DesktopError::action_failed(
                        "Emergency stop: Esc pressed twice by user.",
                    ));
                }
            }
        }
        Ok(())
    }
}

impl Drop for ScopedInputMonitor {
    fn drop(&mut self) {
        if let Some(sink) = HOOK_SINK.get() {
            if let Ok(mut g) = sink.lock() {
                if let Some(ref tx) = *g {
                    // Only clear if our receiver is still the active sink (prevents nested clobber).
                    if tx.send(UserEvent { kind: UserEventKind::KeyUp, tag: EVENT_TAG, t_ms: 0 }).is_err() {
                        *g = None;
                    }
                }
            }
        }
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

