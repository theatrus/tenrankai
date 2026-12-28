use fast_image_resize::Resizer;
use image::{DynamicImage, imageops::FilterType};

/// Resize to the largest size within `max_width` x `max_height` with the same
/// aspect ratio.
pub fn resize_to_fit(image: &DynamicImage, max_width: u32, max_height: u32) -> DynamicImage {
    let (width, height) = (f64::from(image.width()), f64::from(image.height()));
    let ratio = (f64::from(max_width) / width).min(f64::from(max_height) / height);
    resize_exact(
        image,
        ((width * ratio).round() as u32).max(1),
        ((height * ratio).round() as u32).max(1),
    )
}

/// Resize with a Lanczos filter, like `DynamicImage::resize_exact`. That one
/// needs 16 more bytes for each pixel of an image as wide as the original and
/// as high as the result, which is a lot for a very large image.
pub fn resize_exact(image: &DynamicImage, width: u32, height: u32) -> DynamicImage {
    let mut resized = DynamicImage::new(width, height, image.color());
    let done = resized
        .set_color_space(image.color_space())
        .is_ok_and(|()| Resizer::new().resize(image, &mut resized, None).is_ok());
    if done {
        resized
    } else {
        image.resize_exact(width, height, FilterType::Lanczos3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ColorType, GenericImageView, Rgba, Rgba32FImage};

    fn sample() -> DynamicImage {
        DynamicImage::ImageRgba32F(Rgba32FImage::from_fn(301, 200, |x, y| {
            let (x, y) = (x as f32 / 300.0, y as f32 / 199.0);
            Rgba([x, y, (x * 9.0).sin().abs(), 1.0])
        }))
    }

    #[test]
    fn looks_the_same_as_before_in_every_format() {
        let sample = sample();
        for image in [
            DynamicImage::ImageLuma8(sample.to_luma8()),
            DynamicImage::ImageLumaA8(sample.to_luma_alpha8()),
            DynamicImage::ImageRgb8(sample.to_rgb8()),
            DynamicImage::ImageRgba8(sample.to_rgba8()),
            DynamicImage::ImageLuma16(sample.to_luma16()),
            DynamicImage::ImageLumaA16(sample.to_luma_alpha16()),
            DynamicImage::ImageRgb16(sample.to_rgb16()),
            DynamicImage::ImageRgba16(sample.to_rgba16()),
            DynamicImage::ImageRgb32F(sample.to_rgb32f()),
            sample.clone(),
        ] {
            let resized = resize_exact(&image, 90, 60);
            let before = image.resize_exact(90, 60, FilterType::Lanczos3);
            assert_eq!(resized.color(), image.color());
            assert_eq!(resized.color_space(), image.color_space());
            for (new, old) in resized.pixels().zip(before.pixels()) {
                for (new, old) in new.2.0.iter().zip(old.2.0) {
                    assert!(new.abs_diff(old) <= 2, "{:?}: {new} {old}", image.color());
                }
            }
        }
    }

    #[test]
    fn transparent_pixels_do_not_color_their_neighbors() {
        let image = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(80, 80, |x, _| {
            Rgba(if x < 41 {
                [255, 0, 0, 255]
            } else {
                [0, 255, 0, 0]
            })
        }));
        for (_, _, pixel) in resize_exact(&image, 20, 20).pixels() {
            assert!(pixel[3] == 0 || pixel[1] == 0, "{pixel:?}");
        }
    }

    #[test]
    fn keeps_the_aspect_ratio() {
        for (size, max, expected) in [
            ((4000, 3000), (1200, 1200), (1200, 900)),
            ((3000, 4000), (1200, 1200), (900, 1200)),
            ((5000, 2), (100, 100), (100, 1)),
        ] {
            let image = DynamicImage::new(size.0, size.1, ColorType::Rgb8);
            assert_eq!(resize_to_fit(&image, max.0, max.1).dimensions(), expected);
            let before = image.resize(max.0, max.1, FilterType::Lanczos3);
            assert_eq!(before.dimensions(), expected);
        }
    }
}
