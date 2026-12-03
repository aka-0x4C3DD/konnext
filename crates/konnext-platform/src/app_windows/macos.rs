//! macOS top-level window enumeration (`CGWindowListCopyWindowInfo`) and Accessibility positioning
//! (`AXUIElement` / `AXPosition`).

use core::ptr::NonNull;

use konnext_proto::screen::{AppWindowInfo, MAX_APP_WINDOWS, MAX_NAME_BYTES, MAX_TITLE_BYTES};
use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect,
    CGSize,
};
use objc2_core_graphics::{
    CGPreflightScreenCaptureAccess, CGRectMakeWithDictionaryRepresentation, CGWindowID,
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID, kCGWindowBounds,
    kCGWindowIsOnscreen, kCGWindowLayer, kCGWindowName, kCGWindowNumber, kCGWindowOwnerName,
    kCGWindowOwnerPID,
};

use super::{monitor_index_for, truncate_utf8, window_err};
use crate::display_kvm::{MonitorInfo, enumerate_monitors};
use crate::error::PlatformError;

type WindowInfoDict = CFDictionary<CFString, CFType>;

struct TargetWindowMeta {
    owner_pid: i32,
    bounds: CGRect,
    title: Option<String>,
}

fn dict_i64(dict: &WindowInfoDict, key: &CFString) -> Option<i64> {
    let val = dict.get(key)?;
    val.downcast_ref::<CFNumber>()?.as_i64()
}

fn dict_string(dict: &WindowInfoDict, key: &CFString) -> Option<String> {
    let val = dict.get(key)?;
    Some(val.downcast_ref::<CFString>()?.to_string())
}

fn dict_bool(dict: &WindowInfoDict, key: &CFString) -> Option<bool> {
    let val = dict.get(key)?;
    Some(val.downcast_ref::<CFBoolean>()?.as_bool())
}

fn dict_bounds(dict: &WindowInfoDict) -> Option<CGRect> {
    // SAFETY: `kCGWindowBounds` is an immutable CoreGraphics `CFString` constant.
    let key = unsafe { kCGWindowBounds };
    let val = dict.get(key)?;
    let raw_bounds = val.downcast_ref::<CFDictionary>()?;
    let mut rect = CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize {
            width: 0.0,
            height: 0.0,
        },
    };
    // SAFETY: `raw_bounds` is the `CFDictionary` produced by `CGWindowListCopyWindowInfo` for
    // `kCGWindowBounds`, and `rect` is a valid writable `CGRect`.
    let ok = unsafe { CGRectMakeWithDictionaryRepresentation(Some(raw_bounds), &raw mut rect) };
    ok.then_some(rect)
}

#[expect(clippy::cast_possible_truncation)]
fn parse_window_entry(
    dict: &WindowInfoDict,
    monitors: &[MonitorInfo],
    has_screen_access: bool,
) -> Option<AppWindowInfo> {
    // SAFETY: All `kCGWindow*` statics below are immutable framework `CFString` constants.
    let (layer_key, onscreen_key, num_key, pid_key, owner_key, name_key) = unsafe {
        (
            kCGWindowLayer,
            kCGWindowIsOnscreen,
            kCGWindowNumber,
            kCGWindowOwnerPID,
            kCGWindowOwnerName,
            kCGWindowName,
        )
    };
    if dict_i64(dict, layer_key)? != 0 {
        return None;
    }
    if dict_bool(dict, onscreen_key) == Some(false) {
        return None;
    }
    let window_id = u64::try_from(dict_i64(dict, num_key)?).ok()?;
    let owner_pid = dict_i64(dict, pid_key)?;
    if window_id == 0 || owner_pid <= 0 {
        return None;
    }

    let bounds = dict_bounds(dict)?;
    let raw_w = bounds.size.width.round() as i64;
    let raw_h = bounds.size.height.round() as i64;
    let width = u32::try_from(raw_w).ok()?;
    let height = u32::try_from(raw_h).ok()?;
    if width <= 1 || height <= 1 {
        return None;
    }
    let x = bounds.origin.x.round() as i32;
    let y = bounds.origin.y.round() as i32;

    let owner_name = dict_string(dict, owner_key).unwrap_or_default();
    if owner_name.trim().is_empty() {
        return None;
    }
    let title = match dict_string(dict, name_key) {
        Some(name) if !name.trim().is_empty() => name,
        // Without Screen Recording permission, macOS redacts `kCGWindowName` (`None`); fall back
        // to the owning app name so window enumeration remains usable. When permission IS granted,
        // skip untitled helper windows.
        None if !has_screen_access => owner_name.clone(),
        _ => return None,
    };

    Some(AppWindowInfo {
        window_id,
        app_name: truncate_utf8(&owner_name, MAX_NAME_BYTES),
        title: truncate_utf8(&title, MAX_TITLE_BYTES),
        monitor_id: monitor_index_for(monitors, x, y, width, height),
        x,
        y,
        width,
        height,
    })
}

/// Enumerate visible layer-0 on-screen application windows via `CGWindowListCopyWindowInfo`.
pub(super) fn list_windows() -> Result<Vec<AppWindowInfo>, PlatformError> {
    let monitors = enumerate_monitors();
    let has_screen_access = CGPreflightScreenCaptureAccess();
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let raw_list = CGWindowListCopyWindowInfo(options, kCGNullWindowID)
        .ok_or_else(|| window_err("CGWindowListCopyWindowInfo returned null"))?;

    // SAFETY: `CGWindowListCopyWindowInfo` returns a `CFArray` whose elements are `CFDictionary`
    // instances with `CFString` keys and `CFType` values.
    let list = unsafe { CFRetained::cast_unchecked::<CFArray<WindowInfoDict>>(raw_list) };

    let mut out = Vec::new();
    for idx in 0..list.len() {
        if let Some(dict) = list.get(idx)
            && let Some(info) = parse_window_entry(&dict, &monitors, has_screen_access)
        {
            out.push(info);
            if out.len() >= MAX_APP_WINDOWS {
                break;
            }
        }
    }
    Ok(out)
}

fn lookup_target_window(wid: CGWindowID) -> Result<TargetWindowMeta, PlatformError> {
    let raw_list = CGWindowListCopyWindowInfo(CGWindowListOption::OptionIncludingWindow, wid)
        .ok_or_else(|| window_err(format!("window {wid} could not be queried")))?;
    // SAFETY: `CGWindowListCopyWindowInfo` returns a `CFArray` of `CFDictionary<CFString, CFType>`.
    let list = unsafe { CFRetained::cast_unchecked::<CFArray<WindowInfoDict>>(raw_list) };
    let dict = list
        .get(0)
        .ok_or_else(|| window_err(format!("window {wid} does not exist")))?;

    // SAFETY: `kCGWindowOwnerPID` and `kCGWindowName` are immutable framework `CFString` statics.
    let (pid_key, name_key) = unsafe { (kCGWindowOwnerPID, kCGWindowName) };
    let pid_i64 =
        dict_i64(&dict, pid_key).ok_or_else(|| window_err(format!("window {wid} has no PID")))?;
    let owner_pid =
        i32::try_from(pid_i64).map_err(|_| window_err(format!("window {wid} PID out of range")))?;
    let bounds =
        dict_bounds(&dict).ok_or_else(|| window_err(format!("window {wid} has no bounds")))?;
    let title = dict_string(&dict, name_key).filter(|s| !s.is_empty());
    Ok(TargetWindowMeta {
        owner_pid,
        bounds,
        title,
    })
}

fn copy_ax_attr(elem: &AXUIElement, name: &'static str) -> Option<CFRetained<CFType>> {
    let attr = CFString::from_static_str(name);
    let mut raw: *const CFType = core::ptr::null();
    // SAFETY: `raw` is a valid non-null out-pointer; on `AXError::Success`, CoreFoundation's
    // Copy rule transfers +1 ownership of the returned `CFType` into `raw`.
    let err = unsafe { elem.copy_attribute_value(&attr, NonNull::from(&mut raw)) };
    if err != AXError::Success {
        return None;
    }
    let ptr = NonNull::new(raw.cast_mut())?;
    // SAFETY: `copy_attribute_value` succeeded and returned an owned (+1) `CFType` pointer.
    Some(unsafe { CFRetained::from_raw(ptr) })
}

fn ax_window_geometry(win: &AXUIElement) -> Option<(CGPoint, CGSize)> {
    let pos_cf = copy_ax_attr(win, "AXPosition")?;
    let size_cf = copy_ax_attr(win, "AXSize")?;
    let pos_ax = pos_cf.downcast_ref::<AXValue>()?;
    let size_ax = size_cf.downcast_ref::<AXValue>()?;
    let mut pt = CGPoint { x: 0.0, y: 0.0 };
    let mut sz = CGSize {
        width: 0.0,
        height: 0.0,
    };
    // SAFETY: `pt` and `sz` match `AXValueType::CGPoint` and `AXValueType::CGSize` respectively.
    let ok_pt = unsafe { pos_ax.value(AXValueType::CGPoint, NonNull::from(&mut pt).cast()) };
    // SAFETY: `sz` is a valid writable `CGSize`.
    let ok_sz = unsafe { size_ax.value(AXValueType::CGSize, NonNull::from(&mut sz).cast()) };
    (ok_pt && ok_sz).then_some((pt, sz))
}

fn match_ax_window(
    windows: &CFArray<CFType>,
    meta: &TargetWindowMeta,
) -> Option<CFRetained<AXUIElement>> {
    let mut geom_fallback: Option<CFRetained<AXUIElement>> = None;
    let mut single_size_candidate: Option<CFRetained<AXUIElement>> = None;
    let len = windows.len();

    for idx in 0..len {
        let Ok(ax_win) = windows.get(idx)?.downcast::<AXUIElement>() else {
            continue;
        };
        let Some((pt, sz)) = ax_window_geometry(&ax_win) else {
            continue;
        };
        let size_matches = (sz.width - meta.bounds.size.width).abs() <= 2.0
            && (sz.height - meta.bounds.size.height).abs() <= 2.0;
        let pos_matches = (pt.x - meta.bounds.origin.x).abs() <= 2.0
            && (pt.y - meta.bounds.origin.y).abs() <= 2.0;

        if len == 1 && size_matches {
            single_size_candidate = Some(ax_win.clone());
        }
        if pos_matches && size_matches {
            if let Some(expected_title) = &meta.title {
                let ax_title = copy_ax_attr(&ax_win, "AXTitle")
                    .and_then(|v| v.downcast_ref::<CFString>().map(ToString::to_string));
                if ax_title.as_deref() == Some(expected_title.as_str()) {
                    return Some(ax_win);
                }
            } else {
                return Some(ax_win);
            }
            if geom_fallback.is_none() {
                geom_fallback = Some(ax_win);
            }
        }
    }
    geom_fallback.or(single_size_candidate)
}

/// Move `window_id` to Quartz global screen coordinates `(x, y)` via `AXUIElement` (`AXPosition`).
pub(super) fn move_window_to(window_id: u64, x: i32, y: i32) -> Result<(), PlatformError> {
    let wid = CGWindowID::try_from(window_id)
        .map_err(|_| window_err("window id is not a valid 32-bit CGWindowID"))?;
    if wid == kCGNullWindowID {
        return Err(window_err("null CGWindowID"));
    }
    let meta = lookup_target_window(wid)?;

    // SAFETY: `AXIsProcessTrusted` takes no pointers and queries the process's TCC trust status.
    if !unsafe { AXIsProcessTrusted() } {
        return Err(window_err(
            "macOS Accessibility permission is not granted; allow Konnext in System Settings > Privacy & Security > Accessibility to move windows",
        ));
    }

    // SAFETY: `meta.owner_pid` is a positive process ID obtained from `CGWindowListCopyWindowInfo`.
    let app = unsafe { AXUIElement::new_application(meta.owner_pid) };
    let windows_cf = copy_ax_attr(&app, "AXWindows").ok_or_else(|| {
        window_err(format!(
            "Accessibility AXWindows query failed for pid {} (window {wid})",
            meta.owner_pid
        ))
    })?;
    let raw_arr = windows_cf
        .downcast::<CFArray>()
        .map_err(|_| window_err("AXWindows attribute did not return a CFArray"))?;
    // SAFETY: `AXWindows` returns a `CFArray` of `CFType` (`AXUIElement`) objects.
    let windows_arr = unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(raw_arr) };

    let target_ax = match_ax_window(&windows_arr, &meta).ok_or_else(|| {
        window_err(format!(
            "window {wid} (pid {}) could not be matched to an Accessibility window element",
            meta.owner_pid
        ))
    })?;

    let mut target_point = CGPoint {
        x: f64::from(x),
        y: f64::from(y),
    };
    // SAFETY: `target_point` is a valid initialized `CGPoint` matching `AXValueType::CGPoint`.
    let ax_pos = unsafe {
        AXValue::new(
            AXValueType::CGPoint,
            NonNull::from(&mut target_point).cast(),
        )
    }
    .ok_or_else(|| window_err("AXValueCreate(CGPoint) failed"))?;

    let pos_attr = CFString::from_static_str("AXPosition");
    // SAFETY: `target_ax`, `pos_attr`, and `ax_pos` are valid live CoreFoundation objects.
    let err = unsafe { target_ax.set_attribute_value(&pos_attr, ax_pos.as_ref()) };
    if err != AXError::Success {
        return Err(window_err(format!(
            "AXUIElementSetAttributeValue(AXPosition) failed for window {wid} (AXError {})",
            err.0
        )));
    }
    Ok(())
}
