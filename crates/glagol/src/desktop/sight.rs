//! A picture of one window for the model. Used when the text of the window is not enough.

use anyhow::{Result, bail};
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, RgbImage};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

/// The longer side. Small text is still readable, and the picture travels fast.
const LONGEST: u32 = 1280;
const QUALITY: u8 = 70;
/// Without it programs drawn by the video card come out black.
const RENDER_FULL_CONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);

pub struct Shot {
    /// `data:image/jpeg;base64,…`
    pub url: String,
    pub width: u32,
    pub height: u32,
    /// The window at that moment, in pixels of the screen.
    pub area: RECT,
}

/// Works also for a window behind others. The picture never touches the disk.
pub fn shoot(window: HWND) -> Result<Shot> {
    let mut area = RECT::default();
    unsafe { GetWindowRect(window, &mut area) }?;
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    if width < 1 || height < 1 || width > 16_000 || height > 16_000 {
        bail!("у окна нет видимой части");
    }
    let picture = DynamicImage::ImageRgb8(pixels(window, width, height)?);
    if picture.as_bytes().iter().all(|value| *value == picture.as_bytes()[0]) {
        bail!("окно не даёт себя снять");
    }
    let picture = if width.max(height) as u32 > LONGEST {
        picture.resize(LONGEST, LONGEST, FilterType::Triangle)
    } else {
        picture
    };
    let mut jpeg = Vec::new();
    picture.write_with_encoder(JpegEncoder::new_with_quality(&mut jpeg, QUALITY))?;
    let url = format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpeg));
    Ok(Shot { url, width: picture.width(), height: picture.height(), area })
}

fn pixels(window: HWND, width: i32, height: i32) -> Result<RgbImage> {
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        // Rows from top to bottom.
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
    unsafe {
        let canvas = CreateCompatibleDC(None);
        let mut bits = std::ptr::null_mut();
        let bitmap = match CreateDIBSection(Some(canvas), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) if !bits.is_null() => bitmap,
            _ => {
                let _ = DeleteDC(canvas);
                bail!("не хватило памяти для снимка");
            }
        };
        let old = SelectObject(canvas, bitmap.into());
        let printed = PrintWindow(window, canvas, RENDER_FULL_CONTENT).as_bool();
        let raw = std::slice::from_raw_parts(bits.cast::<u8>(), (width * height * 4) as usize);
        let rgb = raw.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
        SelectObject(canvas, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(canvas);
        if !printed {
            bail!("окно не даёт себя снять");
        }
        RgbImage::from_raw(width as u32, height as u32, rgb).ok_or_else(|| anyhow::anyhow!("снимок не получился"))
    }
}
