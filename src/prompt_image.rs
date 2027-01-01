use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, imageops::FilterType};
use std::io::Cursor;

// Match the daemon's default attachment limits before an AOT daemon needs Photon.
const MAX_DIMENSION: u32 = 2000;
const MAX_ENCODED_BYTES: usize = 4_718_592;
const MAX_SOURCE_PIXELS: u64 = 50_000_000;
const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;

pub fn prepare(images: &mut [(String, String)]) -> Result<(), &'static str> {
    for (data, mime) in images {
        if mime != "image/png" {
            continue;
        }
        if data.len() > MAX_SOURCE_BYTES {
            return Err("Image attachment exceeds the source size limit");
        }
        let invalid = "Could not read the PNG attachment";
        let bytes = STANDARD.decode(&*data).map_err(|_| invalid)?;
        let reader = ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Png);
        let (width, height) = reader.into_dimensions().map_err(|_| invalid)?;
        if u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS {
            return Err("Image attachment exceeds the source pixel limit");
        }
        if width.max(height) <= MAX_DIMENSION && data.len() <= MAX_ENCODED_BYTES {
            continue;
        }
        let source =
            image::load_from_memory_with_format(&bytes, ImageFormat::Png).map_err(|_| invalid)?;
        let mut bound = width.max(height).min(MAX_DIMENSION);
        loop {
            let resized = source.resize(bound, bound, FilterType::Triangle);
            let mut output = Cursor::new(Vec::new());
            resized
                .write_to(&mut output, ImageFormat::Png)
                .map_err(|_| "Could not encode the resized PNG attachment")?;
            let bytes = output.into_inner();
            if bytes.len().div_ceil(3) * 4 <= MAX_ENCODED_BYTES {
                *data = STANDARD.encode(bytes);
                break;
            }
            bound = bound * 3 / 4;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizes_wide_screenshots_and_preserves_small_pngs() {
        let png = |width, height| {
            let mut bytes = Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(width, height)
                .write_to(&mut bytes, ImageFormat::Png)
                .unwrap();
            STANDARD.encode(bytes.into_inner())
        };
        let small = png(800, 400);
        let mut images = [
            (png(2554, 824), "image/png".to_owned()),
            (small.clone(), "image/png".to_owned()),
        ];
        prepare(&mut images).unwrap();
        let (data, mime) = &images[0];
        assert_eq!(mime, "image/png");
        assert!(data.len() <= MAX_ENCODED_BYTES);
        let image = image::load_from_memory(&STANDARD.decode(data).unwrap()).unwrap();
        assert_eq!((image.width(), image.height()), (2000, 645));
        assert_eq!(images[1].0, small);
    }
}
