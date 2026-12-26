use std::time::{Duration, Instant};

use windows::core::Interface;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

fn create_d3d11_device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut device = None;
        let mut context = None;
        let res = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        if res.is_ok() {
            if let (Some(d), Some(c)) = (device, context) {
                return Some((d, c));
            }
        }
    }
    None
}

/// Captures a single occlusion-free BGRA frame of `hwnd` via Windows Graphics Capture (WGC)
/// and Direct3D11 staging readback, handling GPU-accelerated / UWP / Chromium windows that
/// `PrintWindow` may render black. Returns `Some((bgra, cap_w, cap_h))` on success, or `None`
/// if WGC is unsupported on the current OS/session so callers fall back to PrintWindow/BitBlt.
pub(super) fn try_capture_wgc_bgra(hwnd: HWND) -> Option<(Vec<u8>, u32, u32)> {
    let (d3d_device, d3d_ctx) = create_d3d11_device()?;
    let dxgi_device: IDXGIDevice = d3d_device.cast().ok()?;
    let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }.ok()?;
    let winrt_device: IDirect3DDevice = inspectable.cast().ok()?;

    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ok()?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd) }.ok()?;
    let size = item.Size().ok()?;
    if size.Width < 24 || size.Height < 24 || size.Width > 8192 || size.Height > 8192 {
        return None;
    }

    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt_device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        size,
    )
    .ok()?;
    let session = pool.CreateCaptureSession(&item).ok()?;
    let _ = session.SetIsCursorCaptureEnabled(false);
    let _ = session.SetIsBorderRequired(false);
    session.StartCapture().ok()?;

    let deadline = Instant::now() + Duration::from_millis(350);
    let mut frame_opt = None;
    while Instant::now() < deadline {
        if let Ok(frame) = pool.TryGetNextFrame() {
            frame_opt = Some(frame);
            break;
        }
        std::thread::sleep(Duration::from_millis(12));
    }

    let result = if let Some(frame) = frame_opt {
        let extracted = (|| -> Option<(Vec<u8>, u32, u32)> {
            let surface = frame.Surface().ok()?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast().ok()?;
            let src_tex: ID3D11Texture2D = unsafe { access.GetInterface() }.ok()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { src_tex.GetDesc(&mut desc) };
            let w = desc.Width;
            let h = desc.Height;
            if w < 24 || h < 24 || w > 8192 || h > 8192 {
                return None;
            }
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: desc.SampleDesc,
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging_opt: Option<ID3D11Texture2D> = None;
            unsafe { d3d_device.CreateTexture2D(&staging_desc, None, Some(&mut staging_opt)) }.ok()?;
            let staging = staging_opt?;
            unsafe { d3d_ctx.CopyResource(&staging, &src_tex) };

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe { d3d_ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }.ok()?;
            let row_pitch = mapped.RowPitch as usize;
            let row_bytes = (w as usize).checked_mul(4)?;
            let total_bytes = row_bytes.checked_mul(h as usize)?;
            let mut bgra = vec![0u8; total_bytes];
            let mut any_nonzero_rgb = false;
            if !mapped.pData.is_null() && row_pitch >= row_bytes {
                let src_base = mapped.pData.cast::<u8>();
                for y in 0..h as usize {
                    let src_row = unsafe {
                        std::slice::from_raw_parts(src_base.add(y * row_pitch), row_bytes)
                    };
                    let dst_row = &mut bgra[y * row_bytes..(y + 1) * row_bytes];
                    dst_row.copy_from_slice(src_row);
                    for px in dst_row.as_chunks_mut::<4>().0 {
                        if px[0] != 0 || px[1] != 0 || px[2] != 0 {
                            any_nonzero_rgb = true;
                        }
                        px[3] = 255;
                    }
                }
            }
            unsafe { d3d_ctx.Unmap(&staging, 0) };
            if !any_nonzero_rgb {
                return None;
            }
            Some((bgra, w, h))
        })();
        let _ = frame.Close();
        extracted
    } else {
        None
    };

    let _ = session.Close();
    let _ = pool.Close();
    result
}
