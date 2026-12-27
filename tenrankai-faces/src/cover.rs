use crate::{FaceError, Region};
use image::{DynamicImage, ImageBuffer, Pixel, Primitive};
use num_traits::ToPrimitive;
use serde::{Deserialize, Serialize};

/// The patch reaches past the box, which ends at the forehead and chin.
const GROWTH: f32 = 1.4;
/// Width of the soft edge outside the patch, and of the ring that the colour
/// of a solid patch comes from.
const EDGE: f32 = 1.15;
const MOSAIC_BLOCKS: f32 = 4.0;

/// Plain blur is left out on purpose: faces can be restored from it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverStyle {
    /// One colour, taken from around the face. Nothing of the face is left.
    #[default]
    Solid,
    /// About four blocks across the face.
    Mosaic,
}

impl CoverStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Mosaic => "mosaic",
        }
    }
}

pub fn cover(
    image: &mut DynamicImage,
    regions: &[Region],
    style: CoverStyle,
) -> Result<(), FaceError> {
    match image {
        DynamicImage::ImageLuma8(buffer) => cover_buffer(buffer, regions, style),
        DynamicImage::ImageLumaA8(buffer) => cover_buffer(buffer, regions, style),
        DynamicImage::ImageRgb8(buffer) => cover_buffer(buffer, regions, style),
        DynamicImage::ImageRgba8(buffer) => cover_buffer(buffer, regions, style),
        DynamicImage::ImageLuma16(buffer) => cover_buffer(buffer, regions, style),
        DynamicImage::ImageLumaA16(buffer) => cover_buffer(buffer, regions, style),
        DynamicImage::ImageRgb16(buffer) => cover_buffer(buffer, regions, style),
        DynamicImage::ImageRgba16(buffer) => cover_buffer(buffer, regions, style),
        DynamicImage::ImageRgb32F(buffer) => cover_buffer(buffer, regions, style),
        DynamicImage::ImageRgba32F(buffer) => cover_buffer(buffer, regions, style),
        other => return Err(FaceError::PixelFormat(format!("{:?}", other.color()))),
    }
    Ok(())
}

struct Ellipse {
    center: (f32, f32),
    radius: (f32, f32),
}

impl Ellipse {
    fn new(region: &Region, width: u32, height: u32) -> Self {
        let (width, height) = (width as f32, height as f32);
        Self {
            center: (
                (region.x + region.width / 2.0) * width,
                (region.y + region.height / 2.0) * height,
            ),
            radius: (
                (region.width * width * GROWTH / 2.0).max(1.0),
                (region.height * height * GROWTH / 2.0).max(1.0),
            ),
        }
    }

    /// 1 on the edge, less inside.
    fn distance(&self, x: u32, y: u32) -> f32 {
        let dx = (x as f32 + 0.5 - self.center.0) / self.radius.0;
        let dy = (y as f32 + 0.5 - self.center.1) / self.radius.1;
        (dx * dx + dy * dy).sqrt()
    }

    fn pixels(&self, width: u32, height: u32) -> impl Iterator<Item = (u32, u32)> + use<> {
        let span = |center: f32, radius: f32, side: u32| {
            let start = (center - radius * EDGE).floor().max(0.0) as u32;
            let end = ((center + radius * EDGE).ceil().max(0.0) as u32).min(side);
            start..end
        };
        let columns = span(self.center.0, self.radius.0, width);
        span(self.center.1, self.radius.1, height)
            .flat_map(move |y| columns.clone().map(move |x| (x, y)))
    }
}

#[derive(Default, Clone)]
struct Average {
    sums: [f64; 4],
    count: f64,
}

impl Average {
    fn add<T: Primitive>(&mut self, channels: &[T]) {
        for (sum, channel) in self.sums.iter_mut().zip(channels) {
            *sum += channel.to_f64().unwrap_or(0.0);
        }
        self.count += 1.0;
    }

    fn color(&self) -> [f64; 4] {
        self.sums.map(|sum| sum / self.count.max(1.0))
    }
}

fn cover_buffer<P>(
    buffer: &mut ImageBuffer<P, Vec<P::Subpixel>>,
    regions: &[Region],
    style: CoverStyle,
) where
    P: Pixel,
{
    let (width, height) = buffer.dimensions();
    for region in regions.iter().filter_map(|region| region.clamped()) {
        let ellipse = Ellipse::new(&region, width, height);
        let block = (
            (ellipse.radius.0 * 2.0 / MOSAIC_BLOCKS).max(1.0),
            (ellipse.radius.1 * 2.0 / MOSAIC_BLOCKS).max(1.0),
        );
        let blocks = MOSAIC_BLOCKS as usize + 2;
        let block_of = |x: u32, y: u32| {
            let index = |value: u32, center: f32, radius: f32, size: f32| {
                let offset = (value as f32 + 0.5 - (center - radius)) / size;
                ((offset.floor() + 1.0).max(0.0) as usize).min(blocks - 1)
            };
            index(y, ellipse.center.1, ellipse.radius.1, block.1) * blocks
                + index(x, ellipse.center.0, ellipse.radius.0, block.0)
        };

        let mut averages = match style {
            CoverStyle::Solid => vec![Average::default()],
            CoverStyle::Mosaic => vec![Average::default(); blocks * blocks],
        };
        let mut everything = Average::default();
        for (x, y) in ellipse.pixels(width, height) {
            let channels = buffer.get_pixel(x, y).channels();
            everything.add(channels);
            match style {
                CoverStyle::Solid if ellipse.distance(x, y) >= 1.0 => averages[0].add(channels),
                CoverStyle::Solid => {}
                CoverStyle::Mosaic => averages[block_of(x, y)].add(channels),
            }
        }
        if style == CoverStyle::Solid && averages[0].count == 0.0 {
            averages[0] = everything;
        }
        let colors: Vec<_> = averages.iter().map(Average::color).collect();

        for (x, y) in ellipse.pixels(width, height) {
            let distance = f64::from(ellipse.distance(x, y));
            let strength = ((f64::from(EDGE) - distance) / (f64::from(EDGE) - 1.0)).clamp(0.0, 1.0);
            if strength == 0.0 {
                continue;
            }
            let color = match style {
                CoverStyle::Solid => colors[0],
                CoverStyle::Mosaic => colors[block_of(x, y)],
            };
            for (channel, target) in buffer
                .get_pixel_mut(x, y)
                .channels_mut()
                .iter_mut()
                .zip(color)
            {
                let current = channel.to_f64().unwrap_or(0.0);
                let mixed = current + (target - current) * strength;
                if let Some(value) = <P::Subpixel as num_traits::NumCast>::from(mixed) {
                    *channel = value;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};
    use std::collections::HashSet;

    fn noise() -> RgbImage {
        RgbImage::from_fn(200, 200, |x, y| {
            let value = (x * 7919 + y * 104_729 + x * y * 31) % 251;
            Rgb([
                value as u8,
                (value * 3 % 251) as u8,
                (value * 7 % 251) as u8,
            ])
        })
    }

    const FACE: Region = Region {
        x: 0.3,
        y: 0.3,
        width: 0.4,
        height: 0.4,
    };

    fn colors(image: &DynamicImage) -> usize {
        let image = image.to_rgb8();
        let inside = (60..140).flat_map(|y| (60..140).map(move |x| (x, y)));
        inside
            .filter(|&(x, y)| {
                let (dx, dy) = (x as f32 - 99.5, y as f32 - 99.5);
                (dx * dx + dy * dy).sqrt() < 40.0
            })
            .map(|(x, y)| image.get_pixel(x, y).0)
            .collect::<HashSet<_>>()
            .len()
    }

    #[test]
    fn leaves_one_colour_or_a_few_blocks_and_nothing_else_changes() {
        for (style, most) in [(CoverStyle::Solid, 1), (CoverStyle::Mosaic, 16)] {
            let mut image = DynamicImage::ImageRgb8(noise());
            assert!(colors(&image) > 200);
            cover(&mut image, &[FACE], style).unwrap();
            let left = colors(&image);
            assert!((1..=most).contains(&left), "{style:?}: {left}");
            let (image, before) = (image.to_rgb8(), noise());
            for (x, y) in [(0, 0), (100, 10), (199, 199), (10, 100)] {
                assert_eq!(image.get_pixel(x, y), before.get_pixel(x, y));
            }
        }
    }

    #[test]
    fn covers_every_pixel_format_and_faces_on_the_edge() {
        let edge = Region {
            x: 0.8,
            y: -0.1,
            width: 0.4,
            height: 0.3,
        };
        let image = DynamicImage::ImageRgb8(noise());
        for image in [
            DynamicImage::ImageLuma8(image.to_luma8()),
            DynamicImage::ImageLumaA8(image.to_luma_alpha8()),
            DynamicImage::ImageRgba8(image.to_rgba8()),
            DynamicImage::ImageLuma16(image.to_luma16()),
            DynamicImage::ImageLumaA16(image.to_luma_alpha16()),
            DynamicImage::ImageRgb16(image.to_rgb16()),
            DynamicImage::ImageRgba16(image.to_rgba16()),
            DynamicImage::ImageRgb32F(image.to_rgb32f()),
            DynamicImage::ImageRgba32F(image.to_rgba32f()),
        ] {
            let mut covered = image.clone();
            cover(&mut covered, &[FACE, edge], CoverStyle::Solid).unwrap();
            assert_eq!(covered.color(), image.color());
            assert_eq!(colors(&covered), 1, "{:?}", image.color());
            assert_ne!(
                covered.to_rgb8().get_pixel(198, 5),
                image.to_rgb8().get_pixel(198, 5)
            );
        }
    }
}
