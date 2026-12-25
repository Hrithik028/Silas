//! A picture of one window, also when others cover it.
use anyhow::{bail, ensure, Result};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};

use super::window::{bounds, handle};
use crate::Window;

/// `PW_RENDERFULLCONTENT` in winuser.h since Windows 8.1: also draws what DirectComposition shows,
/// which plain `PrintWindow` leaves black.
const FULL_CONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
const LARGEST: i32 = 16_384;

pub(super) struct Pixels {
    pub(super) bgra: Vec<u8>,
    pub(super) width: usize,
    pub(super) height: usize,
}

pub(super) fn window(window: &Window) -> Result<Pixels> {
    let hwnd = handle(window.id);
    let rect = bounds(hwnd)?;
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    ensure!((1..=LARGEST).contains(&width) && (1..=LARGEST).contains(&height), "The window has no picture.");
    let mut bgra = vec![0_u8; width as usize * height as usize * 4];
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: width, biHeight: -height, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
        ..Default::default()
    };
    let drawn = unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let before = SelectObject(memory, bitmap.into());
        let printed = PrintWindow(hwnd, memory, FULL_CONTENT).as_bool();
        // GetDIBits needs a bitmap that is not selected.
        SelectObject(memory, before);
        let lines = GetDIBits(memory, bitmap, 0, height as u32, Some(bgra.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        printed && lines == height
    };
    if !drawn || bgra.iter().all(|byte| *byte == 0) {
        bail!("This app does not let its window be pictured. Read it with app_read.");
    }
    Ok(Pixels { bgra, width: width as usize, height: height as usize })
}
