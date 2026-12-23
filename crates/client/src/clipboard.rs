//! Zwischenablage: Text, Bilder und Dateien.

use std::ffi::OsString;
use std::io::Cursor;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use image::codecs::bmp::BmpDecoder;
use image::{DynamicImage, ImageFormat};
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::core::w;

pub enum Content {
    Files(Vec<PathBuf>),
    Text(String),
    /// Als PNG.
    Image(Vec<u8>),
}

/// Schließt die Zwischenablage am Ende wieder, sonst kämen andere Programme nicht heran.
struct Open;

impl Open {
    fn new() -> Option<Self> {
        unsafe { OpenClipboard(None) }.ok().map(|_| Self)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

pub fn read() -> Option<Content> {
    let open = Open::new()?;
    let files = files();
    if !files.is_empty() {
        return Some(Content::Files(files));
    }
    // Text vor Bild: Tabellenprogramme legen beides ab, gemeint ist dann der Text.
    if let Some(data) = data(CF_UNICODETEXT.0 as u32) {
        let (units, _) = data.as_chunks::<2>();
        let units: Vec<_> = units.iter().map(|b| u16::from_le_bytes(*b)).collect();
        let end = units.iter().position(|c| *c == 0).unwrap_or(units.len());
        return Some(Content::Text(String::from_utf16_lossy(&units[..end])));
    }
    let png = data(unsafe { RegisterClipboardFormatW(w!("PNG")) });
    let bitmap = match &png {
        None => data(CF_DIB.0 as u32),
        Some(_) => None,
    };
    drop(open);
    png.or_else(|| to_png(&bitmap?)).map(Content::Image)
}

fn files() -> Vec<PathBuf> {
    unsafe {
        let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) else {
            return Vec::new();
        };
        let drop = HDROP(handle.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        let file = |i| {
            let mut name = vec![0; DragQueryFileW(drop, i, None) as usize + 1];
            let length = DragQueryFileW(drop, i, Some(&mut name)) as usize;
            PathBuf::from(OsString::from_wide(&name[..length]))
        };
        (0..count).map(file).collect()
    }
}

fn data(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let memory = HGLOBAL(GetClipboardData(format).ok()?.0);
        let start = GlobalLock(memory).cast::<u8>();
        if start.is_null() {
            return None;
        }
        let data = std::slice::from_raw_parts(start, GlobalSize(memory)).to_vec();
        let _ = GlobalUnlock(memory);
        Some(data)
    }
}

fn to_png(bitmap: &[u8]) -> Option<Vec<u8>> {
    let decoder = BmpDecoder::new_without_file_header(Cursor::new(bitmap)).ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    // Viele Programme lassen die Deckkraft einfach auf 0 stehen.
    if let DynamicImage::ImageRgba8(pixels) = &image
        && pixels.pixels().all(|p| p.0[3] == 0)
    {
        for pixel in image.as_mut_rgba8()?.pixels_mut() {
            pixel.0[3] = 255;
        }
    }
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .ok()?;
    Some(png)
}

pub fn set_text(text: &str) {
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let Some(_open) = Open::new() else { return };
    unsafe {
        let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2) else {
            return;
        };
        let start = GlobalLock(memory).cast::<u16>();
        if start.is_null() {
            return;
        }
        start.copy_from_nonoverlapping(units.as_ptr(), units.len());
        let _ = GlobalUnlock(memory);
        let _ = EmptyClipboard();
        // Danach gehört der Speicher Windows.
        let _ = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bildschirmfotos kommen oft mit einer Deckkraft von 0 überall.
    #[test]
    fn bitmaps_become_visible_pictures() {
        let mut bitmap = Vec::new();
        for n in [40u32, 2, 1, 1 | 32 << 16, 0, 8, 0, 0, 0, 0] {
            bitmap.extend_from_slice(&n.to_le_bytes());
        }
        bitmap.extend_from_slice(&[1, 2, 3, 0, 4, 5, 6, 0]);
        let image = image::load_from_memory(&to_png(&bitmap).unwrap()).unwrap();
        assert_eq!(
            image.into_rgba8().as_raw()[..],
            [3, 2, 1, 255, 6, 5, 4, 255]
        );
    }
}
