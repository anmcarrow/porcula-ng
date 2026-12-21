use image::GenericImageView;
use image::codecs::jpeg::JpegEncoder;
use std::io::Cursor;

#[derive(Clone, Copy)]
pub struct CoverLimits {
    pub max_pixels: usize,
    pub max_alloc: usize,
}

pub fn resize(src: &[u8], width: u32, height: u32, limits: CoverLimits) -> Result<Vec<u8>, String> {
    //catch assert in core when decoding broken image
    let decoded = std::panic::catch_unwind(|| {
        let reader = || -> Result<image::ImageReader<Cursor<&[u8]>>, String> {
            let mut reader = image::ImageReader::new(Cursor::new(src))
                .with_guessed_format()
                .map_err(|error| error.to_string())?;
            let mut decoder_limits = image::Limits::default();
            decoder_limits.max_image_width = Some(16_384);
            decoder_limits.max_image_height = Some(16_384);
            decoder_limits.max_alloc = Some(limits.max_alloc as u64);
            reader.limits(decoder_limits);
            Ok(reader)
        };
        let (image_width, image_height) = reader()?
            .into_dimensions()
            .map_err(|error| error.to_string())?;
        if u64::from(image_width) * u64::from(image_height) > limits.max_pixels as u64 {
            return Err("Cover pixel limit exceeded".to_string());
        }
        reader()?.decode().map_err(|error| error.to_string())
    });
    match decoded {
        Ok(Ok(src)) => {
            //Lanczos3 is slow
            //let dst = src.resize(width, height, image::imageops::FilterType::Lanczos3);
            let dst = src.thumbnail(width, height);
            let mut buf = Vec::<u8>::new();
            let mut enc = JpegEncoder::new(&mut buf);
            let dim = dst.dimensions();
            match enc.encode(
                &dst.into_rgb8(),
                dim.0,
                dim.1,
                image::ExtendedColorType::Rgb8,
            ) {
                Ok(()) => Ok(buf),
                Err(e) => Err(e.to_string()),
            }
        }
        Ok(Err(e)) => Err(e),
        Err(_) => Err("image decode error".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_cover_dimensions_before_decoding() {
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let limits = CoverLimits {
            max_pixels: 4,
            max_alloc: 1024 * 1024,
        };
        assert!(resize(bytes.get_ref(), 1, 1, limits).is_ok());
        assert!(
            resize(
                bytes.get_ref(),
                1,
                1,
                CoverLimits {
                    max_pixels: 3,
                    ..limits
                }
            )
            .is_err()
        );
        assert!(
            resize(
                bytes.get_ref(),
                1,
                1,
                CoverLimits {
                    max_alloc: 1,
                    ..limits
                }
            )
            .is_err()
        );
    }
}
