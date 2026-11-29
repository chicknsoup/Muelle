//! Copying a rectangle of the composed desktop.

use std::{ffi::c_void, mem::size_of};

use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SRCCOPY,
        SelectObject,
    },
    Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow},
    UI::WindowsAndMessaging::GetWindowRect,
};

use crate::icons::IconImage;

/// Captures `rect` (screen coordinates) as opaque BGRA pixels, top row first.
#[must_use]
pub fn capture(rect: RECT) -> Option<IconImage> {
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    if width <= 0 || height <= 0 {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative height: top-down rows.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: Every GDI object created here is released before returning, and
    // `bits` points to `width * height * 4` bytes owned by the DIB section
    // while it is alive.
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let image = match bitmap {
            Ok(bitmap) if !bits.is_null() => {
                let previous = SelectObject(memory, bitmap.into());
                let copied = BitBlt(
                    memory,
                    0,
                    0,
                    width,
                    height,
                    Some(screen),
                    rect.left,
                    rect.top,
                    SRCCOPY | CAPTUREBLT,
                );
                let image = copied.is_ok().then(|| {
                    let len = (width * height * 4) as usize;
                    let mut bgra = std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec();
                    // GDI leaves the alpha byte undefined.
                    bgra.as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .for_each(|pixel| pixel[3] = 255);
                    IconImage {
                        width: width as u32,
                        height: height as u32,
                        bgra,
                    }
                });
                SelectObject(memory, previous);
                let _ = DeleteObject(bitmap.into());
                image
            }
            _ => None,
        };
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        image
    }
}

/// Captures an individual window (even when occluded behind other windows)
/// cropped to its `visible` screen rectangle.
#[must_use]
pub fn capture_window(hwnd: isize, visible: RECT) -> Option<IconImage> {
    const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
    let mut full = RECT::default();
    // SAFETY: Read-only window rectangle query.
    if unsafe { GetWindowRect(HWND(hwnd as *mut _), &mut full) }.is_err() {
        return None;
    }
    let (full_w, full_h) = (full.right - full.left, full.bottom - full.top);
    let (vis_w, vis_h) = (visible.right - visible.left, visible.bottom - visible.top);
    if full_w <= 0 || full_h <= 0 || vis_w <= 0 || vis_h <= 0 {
        return None;
    }
    let crop_x = (visible.left - full.left).clamp(0, full_w);
    let crop_y = (visible.top - full.top).clamp(0, full_h);
    let out_w = vis_w.min(full_w - crop_x);
    let out_h = vis_h.min(full_h - crop_y);
    if out_w <= 0 || out_h <= 0 {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: full_w,
            biHeight: -full_h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: Every GDI object created here is released before returning, and
    // `bits` points to `full_w * full_h * 4` bytes owned by the DIB section.
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let image = match bitmap {
            Ok(bitmap) if !bits.is_null() => {
                let previous = SelectObject(memory, bitmap.into());
                let printed = PrintWindow(HWND(hwnd as *mut _), memory, PW_RENDERFULLCONTENT);
                let image = printed.as_bool().then(|| {
                    let src = std::slice::from_raw_parts(
                        bits.cast::<u8>(),
                        (full_w * full_h * 4) as usize,
                    );
                    let stride = full_w as usize * 4;
                    let row_bytes = out_w as usize * 4;
                    let mut bgra = Vec::with_capacity(row_bytes * out_h as usize);
                    for row in 0..out_h as usize {
                        let start = (crop_y as usize + row) * stride + crop_x as usize * 4;
                        bgra.extend_from_slice(&src[start..start + row_bytes]);
                    }
                    let mut non_black = false;
                    for pixel in bgra.as_chunks_mut::<4>().0 {
                        if pixel[0] != 0 || pixel[1] != 0 || pixel[2] != 0 {
                            non_black = true;
                        }
                        pixel[3] = 255;
                    }
                    non_black.then_some(IconImage {
                        width: out_w as u32,
                        height: out_h as u32,
                        bgra,
                    })
                });
                SelectObject(memory, previous);
                let _ = DeleteObject(bitmap.into());
                image.flatten()
            }
            _ => None,
        };
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        image
    }
}
