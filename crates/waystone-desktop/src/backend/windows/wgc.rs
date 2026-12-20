use windows::Win32::Foundation::HWND;

/// Attempts Windows Graphics Capture / DXGI surface capture for GPU-accelerated or private windows.
/// Currently returns `None` when WinRT `Graphics_Capture` is not enabled in the build so callers
/// seamlessly fall back to `PrintWindow(PW_RENDERFULLCONTENT)` / `BitBlt`.
#[allow(dead_code)]
pub(super) fn try_capture_wgc_bgra(_hwnd: HWND, _width: u32, _height: u32) -> Option<Vec<u8>> {
    None
}
