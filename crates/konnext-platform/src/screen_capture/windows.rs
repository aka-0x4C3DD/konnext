//! Windows screen and window capture via GDI (`BitBlt`, `PrintWindow`, top-down `GetDIBits`).
//!
//! # DPI-awareness caveat
//!
//! GDI screen and window coordinates (`GetDC(None)`, `GetWindowRect`, `BitBlt`, `PrintWindow`)
//! are interpreted in the calling thread/process DPI awareness context. When the process runs
//! under `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`, coordinates and output dimensions match
//! physical desktop pixels; when system-DPI-aware or DPI-unaware on a scaled (>100%) monitor,
//! DWM DPI-virtualizes coordinates and captures logical 96-DPI pixels instead.

use std::mem::size_of;

use konnext_proto::screen::MAX_DISPLAY_DIMENSION;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, GetWindowDC,
    HBITMAP, HDC, HGDIOBJ, RGBQUAD, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, IsIconic, IsWindow, IsWindowVisible, PW_RENDERFULLCONTENT,
};

use super::{CapturedFrame, capture_err};
use crate::error::PlatformError;

struct ReleasedDc {
    hwnd: Option<HWND>,
    hdc: HDC,
}

impl Drop for ReleasedDc {
    fn drop(&mut self) {
        // SAFETY: `self.hdc` was acquired from `GetDC` or `GetWindowDC` for `self.hwnd` and has
        // not yet been released.
        unsafe {
            let _ = ReleaseDC(self.hwnd, self.hdc);
        }
    }
}

struct DeletedDc(HDC);

impl Drop for DeletedDc {
    fn drop(&mut self) {
        // SAFETY: `self.0` was created by `CreateCompatibleDC` and any selected object guard
        // declared after it has already restored the original object before this drop runs.
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

struct DeletedBitmap(HBITMAP);

impl Drop for DeletedBitmap {
    fn drop(&mut self) {
        // SAFETY: `self.0` was created by `CreateCompatibleBitmap` and is deselected from any
        // memory DC before this guard drops.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.0.0));
        }
    }
}

struct SelectedGdiObject {
    hdc: HDC,
    previous: HGDIOBJ,
}

impl Drop for SelectedGdiObject {
    fn drop(&mut self) {
        // SAFETY: `self.hdc` is live and `self.previous` is the original object returned when
        // selecting our compatible bitmap into `self.hdc`.
        unsafe {
            let _ = SelectObject(self.hdc, self.previous);
        }
    }
}

fn validate_dimensions(w: u32, h: u32) -> Result<(i32, i32), PlatformError> {
    if w == 0 || h == 0 {
        return Err(capture_err("empty capture area"));
    }
    if w > MAX_DISPLAY_DIMENSION || h > MAX_DISPLAY_DIMENSION {
        return Err(capture_err(format!(
            "capture dimensions {w}x{h} exceed limit {MAX_DISPLAY_DIMENSION}"
        )));
    }
    let cw = i32::try_from(w).map_err(|_| capture_err("width out of i32 range"))?;
    let ch = i32::try_from(h).map_err(|_| capture_err("height out of i32 range"))?;
    Ok((cw, ch))
}

fn extract_rgba_from_bitmap(
    dc: HDC,
    bitmap: HBITMAP,
    w: u32,
    h: u32,
    cw: i32,
    ch: i32,
) -> Result<CapturedFrame, PlatformError> {
    let byte_len = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| capture_err("frame buffer size overflow"))?;
    let mut bgra = vec![0u8; byte_len];
    let header_size = u32::try_from(size_of::<BITMAPINFOHEADER>())
        .map_err(|_| capture_err("BITMAPINFOHEADER size overflow"))?;
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: header_size,
            biWidth: cw,
            // Negative height requests a top-down DIB (origin at top-left, no vertical flip).
            biHeight: -ch,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [RGBQUAD::default(); 1],
    };

    // SAFETY: `dc` is a valid device context, `bitmap` is deselected from any DC, `bgra` has
    // `w * h * 4` writable bytes matching the 32-bpp `cw x -ch` `BITMAPINFOHEADER`, and `bmi`
    // is a valid initialized `BITMAPINFO`.
    let scanlines = unsafe {
        GetDIBits(
            dc,
            bitmap,
            0,
            h,
            Some(bgra.as_mut_ptr().cast()),
            &raw mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if scanlines != ch {
        return Err(capture_err(format!(
            "GetDIBits copied {scanlines} scanlines, expected {ch}"
        )));
    }

    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 0xFF;
    }
    Ok(CapturedFrame {
        width: w,
        height: h,
        rgba: bgra,
    })
}

/// Capture a virtual-desktop rectangle `(x, y, w, h)` using GDI `BitBlt`.
pub(super) fn capture_region(
    x: i32,
    y: i32,
    w: u32,
    h: u32,
) -> Result<CapturedFrame, PlatformError> {
    let (cw, ch) = validate_dimensions(w, h)?;

    // SAFETY: `GetDC(None)` acquires a DC for the entire virtual screen; null check follows.
    let raw_screen_dc = unsafe { GetDC(None) };
    if raw_screen_dc.0.is_null() {
        return Err(capture_err("GetDC(None) returned null"));
    }
    let screen_dc = ReleasedDc {
        hwnd: None,
        hdc: raw_screen_dc,
    };

    // SAFETY: `screen_dc.hdc` is a valid screen DC; null check follows.
    let raw_mem_dc = unsafe { CreateCompatibleDC(Some(screen_dc.hdc)) };
    if raw_mem_dc.0.is_null() {
        return Err(capture_err("CreateCompatibleDC failed"));
    }
    let mem_dc = DeletedDc(raw_mem_dc);

    // SAFETY: `screen_dc.hdc` is used (not `mem_dc`) so the bitmap gets full screen color depth.
    let raw_bmp = unsafe { CreateCompatibleBitmap(screen_dc.hdc, cw, ch) };
    if raw_bmp.0.is_null() {
        return Err(capture_err("CreateCompatibleBitmap failed"));
    }
    let bmp = DeletedBitmap(raw_bmp);

    // SAFETY: `mem_dc.0` and `bmp.0` are valid handles created above.
    let previous = unsafe { SelectObject(mem_dc.0, HGDIOBJ(bmp.0.0)) };
    if previous.0.is_null() {
        return Err(capture_err("SelectObject failed"));
    }
    let selected = SelectedGdiObject {
        hdc: mem_dc.0,
        previous,
    };

    // SAFETY: `mem_dc.0` has a `cw x ch` compatible bitmap selected and `screen_dc.hdc` is valid.
    unsafe {
        BitBlt(
            mem_dc.0,
            0,
            0,
            cw,
            ch,
            Some(screen_dc.hdc),
            x,
            y,
            SRCCOPY | CAPTUREBLT,
        )
    }
    .map_err(|e| capture_err(format!("BitBlt failed: {e}")))?;

    // `GetDIBits` requires the target bitmap not to be selected into a DC.
    drop(selected);
    extract_rgba_from_bitmap(screen_dc.hdc, bmp.0, w, h, cw, ch)
}

/// Capture a visible, non-minimized top-level window by `HWND` value.
pub(super) fn capture_window(window_id: u64) -> Result<CapturedFrame, PlatformError> {
    let raw_hwnd =
        usize::try_from(window_id).map_err(|_| capture_err("window id overflows HWND"))?;
    if raw_hwnd == 0 {
        return Err(capture_err("null window id"));
    }
    let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);

    // SAFETY: `IsWindow`, `IsWindowVisible`, and `IsIconic` safely validate arbitrary `HWND` values.
    let valid_visible = unsafe {
        IsWindow(Some(hwnd)).as_bool()
            && IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
    };
    if !valid_visible {
        return Err(capture_err(format!(
            "window {window_id:#x} does not exist, is hidden, or is minimized"
        )));
    }

    let mut rect = RECT::default();
    // SAFETY: `hwnd` was verified live above and `rect` is a valid writable `RECT`.
    unsafe { GetWindowRect(hwnd, &raw mut rect) }
        .map_err(|e| capture_err(format!("GetWindowRect({window_id:#x}) failed: {e}")))?;
    let raw_w = rect.right.saturating_sub(rect.left);
    let raw_h = rect.bottom.saturating_sub(rect.top);
    let w = u32::try_from(raw_w).map_err(|_| capture_err("window has non-positive width"))?;
    let h = u32::try_from(raw_h).map_err(|_| capture_err("window has non-positive height"))?;
    let (cw, ch) = validate_dimensions(w, h)?;

    // SAFETY: `hwnd` is a valid window; null check follows.
    let raw_win_dc = unsafe { GetWindowDC(Some(hwnd)) };
    if raw_win_dc.0.is_null() {
        return Err(capture_err(format!(
            "GetWindowDC({window_id:#x}) returned null"
        )));
    }
    let win_dc = ReleasedDc {
        hwnd: Some(hwnd),
        hdc: raw_win_dc,
    };

    // SAFETY: `win_dc.hdc` is a valid DC; null check follows.
    let raw_mem_dc = unsafe { CreateCompatibleDC(Some(win_dc.hdc)) };
    if raw_mem_dc.0.is_null() {
        return Err(capture_err("CreateCompatibleDC failed"));
    }
    let mem_dc = DeletedDc(raw_mem_dc);

    // SAFETY: `win_dc.hdc` provides full color depth for the compatible bitmap.
    let raw_bmp = unsafe { CreateCompatibleBitmap(win_dc.hdc, cw, ch) };
    if raw_bmp.0.is_null() {
        return Err(capture_err("CreateCompatibleBitmap failed"));
    }
    let bmp = DeletedBitmap(raw_bmp);

    // SAFETY: `mem_dc.0` and `bmp.0` are valid GDI handles.
    let previous = unsafe { SelectObject(mem_dc.0, HGDIOBJ(bmp.0.0)) };
    if previous.0.is_null() {
        return Err(capture_err("SelectObject failed"));
    }
    let selected = SelectedGdiObject {
        hdc: mem_dc.0,
        previous,
    };

    // Prefer `PrintWindow` with `PW_RENDERFULLCONTENT` so DirectComposition / GPU-accelerated
    // windows render even when occluded; fall back to `BitBlt` from `GetWindowDC` if unsupported.
    // SAFETY: `hwnd` is a valid window and `mem_dc.0` has a `cw x ch` bitmap selected.
    let printed =
        unsafe { PrintWindow(hwnd, mem_dc.0, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() };
    if !printed {
        // SAFETY: `mem_dc.0` and `win_dc.hdc` are valid DCs with `cw x ch` destination bounds.
        unsafe { BitBlt(mem_dc.0, 0, 0, cw, ch, Some(win_dc.hdc), 0, 0, SRCCOPY) }.map_err(
            |e| {
                capture_err(format!(
                    "PrintWindow and BitBlt failed for {window_id:#x}: {e}"
                ))
            },
        )?;
    }

    drop(selected);
    extract_rgba_from_bitmap(win_dc.hdc, bmp.0, w, h, cw, ch)
}
