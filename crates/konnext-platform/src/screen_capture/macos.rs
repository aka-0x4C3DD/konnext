//! macOS screen and window capture via `CoreGraphics` (`CGDisplayCreateImageForRect`,
//! `CGWindowListCreateImage`, and `CGBitmapContext` RGBA8 conversion).

use konnext_proto::screen::MAX_DISPLAY_DIMENSION;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDirectDisplayID, CGDisplayBounds, CGError,
    CGGetActiveDisplayList, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
    CGPreflightScreenCaptureAccess, CGRectNull, CGWindowID, CGWindowImageOption,
    CGWindowListOption, kCGNullWindowID,
};

use super::{CapturedFrame, capture_err};
use crate::error::PlatformError;

fn ensure_screen_capture_access() -> Result<(), PlatformError> {
    if !CGPreflightScreenCaptureAccess() {
        return Err(capture_err(
            "macOS Screen Recording permission is not granted; allow Konnext in System Settings > Privacy & Security > Screen & System Audio Recording",
        ));
    }
    Ok(())
}

fn find_containing_display(x: i32, y: i32, w: u32, h: u32) -> Option<(CGDirectDisplayID, CGRect)> {
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    // SAFETY: `ids` holds 16 writable `CGDirectDisplayID` slots and `count` is a valid out-pointer.
    let err = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &raw mut count) };
    if err != CGError::Success || count == 0 {
        return None;
    }
    let rx = f64::from(x);
    let ry = f64::from(y);
    let rw = f64::from(w);
    let rh = f64::from(h);
    let len = usize::try_from(count).unwrap_or(0).min(ids.len());
    for &did in &ids[..len] {
        let bounds = CGDisplayBounds(did);
        let contains_x =
            rx >= bounds.origin.x && (rx + rw) <= (bounds.origin.x + bounds.size.width);
        let contains_y =
            ry >= bounds.origin.y && (ry + rh) <= (bounds.origin.y + bounds.size.height);
        if contains_x && contains_y {
            let local = CGRect {
                origin: CGPoint {
                    x: rx - bounds.origin.x,
                    y: ry - bounds.origin.y,
                },
                size: CGSize {
                    width: rw,
                    height: rh,
                },
            };
            return Some((did, local));
        }
    }
    None
}

// `CGDisplayCreateImageForRect` and `CGWindowListCreateImage` carry SDK deprecation attributes on
// macOS 14.4+/15.0 pointing to Objective-C `ScreenCaptureKit`; they remain the synchronous
// `CoreGraphics` entry points exposed by `objc2-core-graphics` 0.3.2.
#[allow(deprecated)]
fn create_region_cgimage(x: i32, y: i32, w: u32, h: u32) -> Option<CFRetained<CGImage>> {
    use objc2_core_graphics::{CGDisplayCreateImageForRect, CGWindowListCreateImage};

    if let Some((display_id, local_rect)) = find_containing_display(x, y, w, h)
        && let Some(img) = CGDisplayCreateImageForRect(display_id, local_rect)
    {
        return Some(img);
    }
    let global_rect = CGRect {
        origin: CGPoint {
            x: f64::from(x),
            y: f64::from(y),
        },
        size: CGSize {
            width: f64::from(w),
            height: f64::from(h),
        },
    };
    CGWindowListCreateImage(
        global_rect,
        CGWindowListOption::OptionOnScreenOnly,
        kCGNullWindowID,
        CGWindowImageOption::Default,
    )
}

#[allow(deprecated)]
fn create_window_cgimage(window_id: CGWindowID) -> Option<CFRetained<CGImage>> {
    use objc2_core_graphics::CGWindowListCreateImage;

    // SAFETY: `CGRectNull` is an immutable `CoreGraphics` constant exported by the framework.
    let null_rect = unsafe { CGRectNull };
    CGWindowListCreateImage(
        null_rect,
        CGWindowListOption::OptionIncludingWindow,
        window_id,
        CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::ShouldBeOpaque,
    )
}

fn cgimage_to_rgba(image: &CGImage) -> Result<CapturedFrame, PlatformError> {
    let width_usize = CGImage::width(Some(image));
    let height_usize = CGImage::height(Some(image));
    if width_usize == 0 || height_usize == 0 {
        return Err(capture_err("captured CGImage has zero dimensions"));
    }
    let width =
        u32::try_from(width_usize).map_err(|_| capture_err("CGImage width overflows u32"))?;
    let height =
        u32::try_from(height_usize).map_err(|_| capture_err("CGImage height overflows u32"))?;
    if width > MAX_DISPLAY_DIMENSION || height > MAX_DISPLAY_DIMENSION {
        return Err(capture_err(format!(
            "CGImage dimensions {width}x{height} exceed limit {MAX_DISPLAY_DIMENSION}"
        )));
    }
    let bytes_per_row = width_usize
        .checked_mul(4)
        .ok_or_else(|| capture_err("row stride overflow"))?;
    let total_bytes = bytes_per_row
        .checked_mul(height_usize)
        .ok_or_else(|| capture_err("frame buffer size overflow"))?;
    let mut rgba = vec![0u8; total_bytes];

    let color_space = CGColorSpace::new_device_rgb()
        .ok_or_else(|| capture_err("CGColorSpaceCreateDeviceRGB failed"))?;
    let bitmap_info = CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order32Big.0;

    // SAFETY: `rgba` is a live, writable buffer of `bytes_per_row * height_usize` bytes that
    // outlives `ctx` (which is explicitly dropped before `rgba` is read or returned).
    let ctx = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            width_usize,
            height_usize,
            8,
            bytes_per_row,
            Some(&color_space),
            bitmap_info,
        )
    }
    .ok_or_else(|| capture_err("CGBitmapContextCreate failed"))?;

    #[expect(clippy::cast_precision_loss)]
    let draw_rect = CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize {
            width: width_usize as f64,
            height: height_usize as f64,
        },
    };
    CGContext::draw_image(Some(&ctx), draw_rect, Some(image));
    drop(ctx);

    for px in rgba.as_chunks_mut::<4>().0 {
        px[3] = 0xFF;
    }
    Ok(CapturedFrame {
        width,
        height,
        rgba,
    })
}

/// Capture a Quartz global-coordinate rectangle `(x, y, w, h)`.
pub(super) fn capture_region(
    x: i32,
    y: i32,
    w: u32,
    h: u32,
) -> Result<CapturedFrame, PlatformError> {
    if w == 0 || h == 0 {
        return Err(capture_err("empty capture area"));
    }
    if w > MAX_DISPLAY_DIMENSION || h > MAX_DISPLAY_DIMENSION {
        return Err(capture_err(format!(
            "capture dimensions {w}x{h} exceed limit {MAX_DISPLAY_DIMENSION}"
        )));
    }
    ensure_screen_capture_access()?;
    let image = create_region_cgimage(x, y, w, h).ok_or_else(|| {
        capture_err(format!(
            "CoreGraphics failed to capture region {w}x{h} at ({x}, {y})"
        ))
    })?;
    cgimage_to_rgba(&image)
}

/// Capture a single on-screen `CGWindowID`.
pub(super) fn capture_window(window_id: u64) -> Result<CapturedFrame, PlatformError> {
    let wid = CGWindowID::try_from(window_id)
        .map_err(|_| capture_err("window id is not a valid 32-bit CGWindowID"))?;
    if wid == kCGNullWindowID {
        return Err(capture_err("null CGWindowID"));
    }
    ensure_screen_capture_access()?;
    let image = create_window_cgimage(wid).ok_or_else(|| {
        capture_err(format!(
            "window {wid} could not be captured (does not exist or is off-screen)"
        ))
    })?;
    cgimage_to_rgba(&image)
}
