use std::borrow::Cow;
use std::io::Cursor;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use anyhow::Context;
use clipboard_win::{formats, raw, register_format, Clipboard};
use image::{codecs::bmp::BmpEncoder, ExtendedColorType, ImageFormat, RgbaImage};
use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};

pub fn decode_png(png: &[u8]) -> anyhow::Result<RgbaImage> {
    Ok(image::load_from_memory_with_format(png, ImageFormat::Png)?.to_rgba8())
}

pub fn encode_png(img: &RgbaImage) -> anyhow::Result<Vec<u8>> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::ImageEncoder;
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive).write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(out)
}

pub fn png_size(png: &[u8]) -> anyhow::Result<(u32, u32)> {
    Ok(image::ImageReader::with_format(Cursor::new(png), ImageFormat::Png).into_dimensions()?)
}

pub fn set_image(img: &RgbaImage) -> anyhow::Result<()> {
    let mut cb = arboard::Clipboard::new()?;
    cb.set_image(arboard::ImageData {
        width: img.width() as usize,
        height: img.height() as usize,
        bytes: Cow::Borrowed(img.as_raw()),
    })?;
    Ok(())
}

pub fn set_png(png: &[u8]) -> anyhow::Result<()> {
    set_image(&decode_png(png)?)
}

pub fn set_saved_image(path: &Path, png: &[u8]) -> anyhow::Result<()> {
    set_file_clipboard(path, Some(png))
}

pub fn copy_file(path: &Path) -> anyhow::Result<()> {
    set_file_clipboard(path, None)
}

fn set_file_clipboard(path: &Path, png: Option<&[u8]>) -> anyhow::Result<()> {
    const DROPFILES_SIZE: u32 = 20;
    const DROPEFFECT_COPY: u32 = 1;

    // DROPFILES header followed by a double-NUL-terminated list of UTF-16 paths.
    let mut drop_files: Vec<u8> = [DROPFILES_SIZE, 0, 0, 0, 1]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let absolute = std::path::absolute(path)?;
    for unit in absolute.as_os_str().encode_wide().chain([0, 0]) {
        drop_files.extend_from_slice(&unit.to_le_bytes());
    }

    let preferred_effect = register_format("Preferred DropEffect").context("无法注册文件复制格式")?;
    let image = png
        .map(|png| -> anyhow::Result<_> {
            let png_format = register_format("PNG").context("无法注册 PNG 剪贴板格式")?;
            Ok((png_format, png, bitmap_data(png)?))
        })
        .transpose()?;

    // Clipboard writes need an owner window. A message-only window also works for the CLI.
    let owner = ClipboardOwner(unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("Static"),
            w!(""),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )?
    });
    let _clipboard = Clipboard::new_attempts_for(owner.0.0, 10)?;
    raw::empty()?;
    if let Some((png_format, png, bitmap)) = image.as_ref() {
        raw::set_without_clear(png_format.get(), png)?;
        // CF_DIB starts at the bitmap information header, after the 14-byte BMP file header.
        raw::set_without_clear(formats::CF_DIB, &bitmap[14..])?;
    }
    raw::set_without_clear(formats::CF_HDROP, &drop_files)?;
    raw::set_without_clear(preferred_effect.get(), &DROPEFFECT_COPY.to_le_bytes())?;
    Ok(())
}

struct ClipboardOwner(HWND);

impl Drop for ClipboardOwner {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn bitmap_data(png: &[u8]) -> anyhow::Result<Vec<u8>> {
    // PNG retains transparency. Publish a 24-bit bitmap for apps that only accept CF_DIB.
    let img = image::load_from_memory_with_format(png, ImageFormat::Png)?.into_rgb8();
    let mut bitmap = Vec::new();
    BmpEncoder::new(&mut bitmap).encode(img.as_raw(), img.width(), img.height(), ExtendedColorType::Rgb8)?;
    Ok(bitmap)
}

pub fn set_text(text: &str) -> anyhow::Result<()> {
    arboard::Clipboard::new()?.set_text(text.to_string())?;
    Ok(())
}

pub fn get_image() -> Option<RgbaImage> {
    let img = arboard::Clipboard::new().ok()?.get_image().ok()?;
    RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned())
}
