use super::*;
pub(super) fn ensure_per_monitor_dpi_aware() {
    static DPI_INIT: Once = Once::new();
    DPI_INIT.call_once(|| unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
}

pub(super) struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    pub(super) fn init() -> Result<Self, DesktopError> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(DesktopError::state_unavailable(format!(
                "Failed to initialize Windows COM (0x{:08X})",
                hr.0
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

pub(super) struct ScreenDcGuard(pub(super) HDC);
impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe { ReleaseDC(None, self.0) };
        }
    }
}

pub(super) struct MemDcGuard(pub(super) HDC);
impl Drop for MemDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

pub(super) struct GdiObjGuard(pub(super) HGDIOBJ);
impl Drop for GdiObjGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

/// Restores the previously selected GDI object into `dc` on drop (must be declared AFTER
/// the `GdiObjGuard` owning the selected bitmap so it drops BEFORE `DeleteObject`).
pub(super) struct SelectedObjGuard {
    dc: HDC,
    old: HGDIOBJ,
}

impl SelectedObjGuard {
    pub(super) unsafe fn select(dc: HDC, obj: HGDIOBJ) -> Self {
        let old = unsafe { SelectObject(dc, obj) };
        Self { dc, old }
    }
}

impl Drop for SelectedObjGuard {
    fn drop(&mut self) {
        if !self.dc.is_invalid() && !self.old.is_invalid() {
            unsafe {
                let _ = SelectObject(self.dc, self.old);
            }
        }
    }
}

pub(super) struct TlsUiaEntry {
    uia: IUIAutomation,
    children_req: IUIAutomationCacheRequest,
    subtree_req: IUIAutomationCacheRequest,
    _com: ComGuard,
}

thread_local! {
    static TLS_UIA: RefCell<Option<TlsUiaEntry>> = const { RefCell::new(None) };
}

pub(super) fn build_uia_cache_request(
    uia: &IUIAutomation,
    scope: TreeScope,
) -> Result<IUIAutomationCacheRequest, DesktopError> {
    let req = unsafe { uia.CreateCacheRequest() }.map_err(|e| {
        DesktopError::state_unavailable(format!("CreateCacheRequest failed: {e}"))
    })?;
    unsafe {
        let _ = req.SetTreeScope(scope);
        if let Ok(cond) = uia.ControlViewCondition() {
            let _ = req.SetTreeFilter(&cond);
        }
        for prop in [
            UIA_NamePropertyId,
            UIA_ControlTypePropertyId,
            UIA_AutomationIdPropertyId,
            UIA_ClassNamePropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_IsEnabledPropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_IsPasswordPropertyId,
            UIA_HasKeyboardFocusPropertyId,
            UIA_NativeWindowHandlePropertyId,
            UIA_ProcessIdPropertyId,
            UIA_RuntimeIdPropertyId,
            UIA_ValueValuePropertyId,
            UIA_ValueIsReadOnlyPropertyId,
            UIA_ToggleToggleStatePropertyId,
            UIA_ExpandCollapseExpandCollapseStatePropertyId,
            UIA_SelectionItemIsSelectedPropertyId,
            UIA_IsInvokePatternAvailablePropertyId,
            UIA_IsValuePatternAvailablePropertyId,
            UIA_IsTogglePatternAvailablePropertyId,
            UIA_IsSelectionItemPatternAvailablePropertyId,
            UIA_IsExpandCollapsePatternAvailablePropertyId,
            UIA_IsScrollPatternAvailablePropertyId,
            UIA_IsScrollItemPatternAvailablePropertyId,
            UIA_IsRangeValuePatternAvailablePropertyId,
            UIA_IsLegacyIAccessiblePatternAvailablePropertyId,
        ] {
            let _ = req.AddProperty(prop);
        }
    }
    Ok(req)
}

pub(super) fn get_or_init_tls_uia() -> Result<(IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCacheRequest), DesktopError> {
    TLS_UIA.with(|cell| {
        if let Some(ref cached) = *cell.borrow() {
            return Ok((
                cached.uia.clone(),
                cached.children_req.clone(),
                cached.subtree_req.clone(),
            ));
        }
        let com = ComGuard::init()?;
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.map_err(|e| {
                DesktopError::state_unavailable(format!("CoCreateInstance(CUIAutomation) failed: {e}"))
            })?;
        let children_req =
            build_uia_cache_request(&uia, TreeScope(TreeScope_Element.0 | TreeScope_Children.0))?;
        let subtree_req = build_uia_cache_request(&uia, TreeScope_Subtree)?;
        let res = (uia.clone(), children_req.clone(), subtree_req.clone());
        *cell.borrow_mut() = Some(TlsUiaEntry {
            uia,
            children_req,
            subtree_req,
            _com: com,
        });
        Ok(res)
    })
}

pub(super) fn create_uia_and_cache() -> Result<(IUIAutomation, IUIAutomationCacheRequest), DesktopError> {
    let (uia, children_req, _) = get_or_init_tls_uia()?;
    Ok((uia, children_req))
}

pub(super) fn create_uia_and_subtree_cache() -> Result<(IUIAutomation, IUIAutomationCacheRequest), DesktopError> {
    let (uia, _, subtree_req) = get_or_init_tls_uia()?;
    Ok((uia, subtree_req))
}

/// Explicitly drops the worker thread's COM/UIA cache before thread teardown so COM objects
/// are never released after `CoUninitialize` inside `thread_local!` destructors.
pub fn release_worker_com() {
    TLS_UIA.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

