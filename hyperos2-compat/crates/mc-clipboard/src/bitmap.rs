//! Convert an inline phone image to a size-limited Windows `CF_DIB`.
//! Decode before opening the clipboard so invalid data never clears it.

use image::{ImageFormat, ImageReader, Limits};
use std::io::{self, Cursor};

const MAX_ENCODED: usize = 16 * 1024 * 1024;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;

fn reader(bytes: &[u8]) -> io::Result<ImageReader<Cursor<&[u8]>>> {
    if bytes.is_empty() || bytes.len() > MAX_ENCODED {
        return Err(io::Error::other("图片数据为空或超过 16 MiB"));
    }
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Bmp)
    ) {
        return Err(io::Error::other("未收到支持的完整图片"));
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader)
}

pub(super) fn to_dib(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let (width, height) = reader(bytes)?.into_dimensions().map_err(io::Error::other)?;
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 || pixels > MAX_PIXELS {
        return Err(io::Error::other("图片像素数超出限制"));
    }
    let mut rgba = reader(bytes)?
        .decode()
        .map_err(io::Error::other)?
        .into_rgba8();
    if rgba.dimensions() != (width, height) {
        return Err(io::Error::other("图片尺寸不一致"));
    }
    image::imageops::flip_vertical_in_place(&mut rgba);
    let mut dib = vec![0_u8; 40];
    dib[..4].copy_from_slice(&40_u32.to_le_bytes());
    dib[4..8].copy_from_slice(&width.to_le_bytes());
    dib[8..12].copy_from_slice(&height.to_le_bytes());
    dib[12..14].copy_from_slice(&1_u16.to_le_bytes());
    dib[14..16].copy_from_slice(&32_u16.to_le_bytes());
    dib.reserve(rgba.len());
    // CF_DIB with BI_RGB uses BGRX. Flatten transparency onto white.
    for pixel in rgba.pixels() {
        let [r, g, b, a] = pixel.0;
        let blend = |c: u8| {
            255 - u8::try_from((u16::from(255 - c) * u16::from(a) + 127) / 255).unwrap_or(255)
        };
        dib.extend_from_slice(&[blend(b), blend(g), blend(r), 0]);
    }
    Ok(dib)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_to_dib_preserves_orientation_and_channels() {
        let input = image::RgbaImage::from_raw(1, 2, vec![255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
        let mut png = Cursor::new(Vec::new());
        input.write_to(&mut png, ImageFormat::Png).unwrap();
        let dib = to_dib(png.get_ref()).unwrap();
        assert_eq!(&dib[4..12], &[1, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(&dib[40..], &[255, 0, 0, 0, 0, 0, 255, 0]);
    }

    #[test]
    fn never_opens_paths_or_urls_as_clipboard_images() {
        for bad in [
            b"content://provider/1".as_slice(),
            b"file:///C:/photo.png",
            b"not an image",
            b"\x89PNG\r\n\x1a\n",
        ] {
            assert!(to_dib(bad).is_err());
        }
    }
}
