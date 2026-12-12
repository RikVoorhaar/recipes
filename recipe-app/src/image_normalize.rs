use std::io::Cursor;

pub(super) fn normalize_generated_image(bytes: Vec<u8>) -> Result<Vec<u8>, &'static str> {
    if bytes.is_empty() || bytes.len() > 10 * 1024 * 1024 {
        return Err("Generated image must be non-empty and no larger than 10 MiB");
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "Generated image format is invalid")?;
    let format = reader.format().ok_or("Generated image format is invalid")?;
    if !matches!(
        format,
        image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::WebP
    ) {
        return Err("Generated image format is not supported");
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8_192);
    limits.max_image_height = Some(8_192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| "Generated image is invalid")?;
    if image.width() as u64 * image.height() as u64 > 16_000_000 {
        return Err("Generated image exceeds 16 megapixels");
    }
    let thumbnail = image.thumbnail(1600, 1600);
    let mut output = Cursor::new(Vec::new());
    thumbnail
        .write_to(&mut output, image::ImageFormat::Jpeg)
        .map_err(|_| "Generated image could not be normalized")?;
    if output.get_ref().len() > 10 * 1024 * 1024 {
        return Err("Generated image exceeds size limit");
    }
    Ok(output.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage};

    #[test]
    fn generated_image_is_resized_and_reencoded_as_jpeg() {
        let source = DynamicImage::ImageRgb8(RgbImage::from_pixel(2000, 1000, Rgb([120, 80, 40])));
        let mut png = Cursor::new(Vec::new());
        source.write_to(&mut png, ImageFormat::Png).unwrap();
        let jpeg = normalize_generated_image(png.into_inner()).unwrap();
        assert_eq!(image::guess_format(&jpeg).unwrap(), ImageFormat::Jpeg);
        assert_eq!(
            image::load_from_memory(&jpeg).unwrap().dimensions(),
            (1600, 800)
        );
    }

    #[test]
    fn generated_image_rejects_empty_and_invalid_data() {
        assert!(normalize_generated_image(Vec::new()).is_err());
        assert!(normalize_generated_image(b"not an image".to_vec()).is_err());
    }
}
