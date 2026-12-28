use bytes::Bytes;
use image::{DynamicImage, ImageBuffer, Rgba};

/// Creates a composite preview image from up to four images in a 2x2 grid
pub fn create_composite_preview(images: &[Bytes]) -> DynamicImage {
    let grid_size: usize = 2;
    let cell_size: u32 = 600;
    let padding: u32 = 10;
    let total_size = cell_size * grid_size as u32 + padding * (grid_size as u32 - 1);

    // Create a white background
    let mut composite =
        ImageBuffer::from_pixel(total_size, total_size, Rgba([255u8, 255u8, 255u8, 255u8]));

    // Load and place images
    for (idx, image) in images.iter().take(grid_size * grid_size).enumerate() {
        match tenrankai_image::decode_oriented(image) {
            Ok(img) => {
                // Calculate position in grid
                let row = idx / grid_size;
                let col = idx % grid_size;
                let x = (col as u32) * (cell_size + padding);
                let y = (row as u32) * (cell_size + padding);

                // Resize image to fit cell while maintaining aspect ratio
                let resized =
                    img.resize_to_fill(cell_size, cell_size, image::imageops::FilterType::Lanczos3);

                // Copy to composite
                image::imageops::overlay(&mut composite, &resized, x as i64, y as i64);
            }
            Err(e) => {
                tracing::warn!("Failed to read an image for a folder preview: {}", e);
            }
        }
    }

    // Add a subtle border
    let bordered = add_border(&composite, 2, Rgba([200u8, 200u8, 200u8, 255u8]));

    // Convert to RGB for better compatibility (JPEG doesn't support alpha)
    let rgb_image = DynamicImage::ImageRgba8(bordered).to_rgb8();
    DynamicImage::ImageRgb8(rgb_image)
}

/// Adds a border around an image with the specified width and color
pub fn add_border(
    img: &ImageBuffer<Rgba<u8>, Vec<u8>>,
    border_width: u32,
    border_color: Rgba<u8>,
) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    let (width, height) = img.dimensions();
    let new_width = width + 2 * border_width;
    let new_height = height + 2 * border_width;

    let mut bordered = ImageBuffer::from_pixel(new_width, new_height, border_color);

    image::imageops::overlay(&mut bordered, img, border_width as i64, border_width as i64);

    bordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GenericImageView, ImageFormat};
    use std::io::Cursor;

    #[test]
    fn test_add_border() {
        // Create a small test image
        let original = ImageBuffer::from_pixel(100, 100, Rgba([255, 0, 0, 255])); // Red
        let border_color = Rgba([0, 0, 255, 255]); // Blue
        let border_width = 5;

        let bordered = add_border(&original, border_width, border_color);

        // Check dimensions
        assert_eq!(bordered.dimensions(), (110, 110));

        // Check border pixels (corners should be border color)
        assert_eq!(bordered.get_pixel(0, 0), &border_color);
        assert_eq!(bordered.get_pixel(109, 0), &border_color);
        assert_eq!(bordered.get_pixel(0, 109), &border_color);
        assert_eq!(bordered.get_pixel(109, 109), &border_color);

        // Check that center pixel is from original image
        assert_eq!(bordered.get_pixel(55, 55), &Rgba([255, 0, 0, 255]));
    }

    #[test]
    fn test_create_composite_preview() {
        let red = Rgba([255, 0, 0, 255]);
        let blue = Rgba([0, 0, 255, 255]);
        let white = Rgba([255, 255, 255, 255]);
        let png = |color| {
            let mut data = Cursor::new(Vec::new());
            ImageBuffer::from_pixel(800, 600, color)
                .write_to(&mut data, ImageFormat::Png)
                .unwrap();
            Bytes::from(data.into_inner())
        };
        let broken = Bytes::from_static(b"not an image");

        for (images, colors) in [
            (vec![], [white; 4]),
            (vec![png(red), png(blue)], [red, blue, white, white]),
            (vec![png(red), broken, png(blue)], [red, white, blue, white]),
            (vec![png(red); 5], [red; 4]),
        ] {
            let composite = create_composite_preview(&images);
            // 2x2 grid of 600px cells + 10px padding + 2px border
            assert_eq!(composite.dimensions(), (1214, 1214));
            let cells = [(300, 300), (900, 300), (300, 900), (900, 900)];
            assert_eq!(cells.map(|(x, y)| composite.get_pixel(x, y)), colors);
        }
    }
}
