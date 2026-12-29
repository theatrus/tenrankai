//! Applies Camera Raw settings to the preview that a camera put inside a RAW
//! file. The result is close to what Lightroom makes of the RAW file, not the
//! same: the curves here were fitted to pairs of previews and exports.

use image::{DynamicImage, RgbImage, imageops};
use serde::{Deserialize, Serialize};

/// Goes up when the same settings give another picture
pub const RENDER_VERSION: u32 = 1;

/// The sliders go from -1 to 1, and 0 changes nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraRawEdits {
    /// In stops
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub brightness: f32,
    pub vibrance: f32,
    pub saturation: f32,
    pub grayscale: bool,
    pub crop: Option<Crop>,
    /// The EXIF orientation, where it isn't the one from the camera
    pub orientation: Option<u8>,
}

/// Two corners as shares of the width and height of the image before it is
/// turned upright, and the angle of the frame between them in degrees
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Crop {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub angle: f32,
}

impl Crop {
    /// None if there is no area between the corners
    pub fn size(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        let (sin, cos) = self.angle.to_radians().sin_cos();
        let x = (self.right.clamp(0.0, 1.0) - self.left.clamp(0.0, 1.0)) * width as f32;
        let y = (self.bottom.clamp(0.0, 1.0) - self.top.clamp(0.0, 1.0)) * height as f32;
        let (w, h) = (x * cos + y * sin, y * cos - x * sin);
        (w >= 1.0 && h >= 1.0).then_some((w as u32, h as u32))
    }

    fn apply(&self, image: &RgbImage) -> Option<RgbImage> {
        let (width, height) = image.dimensions();
        let (w, h) = self.size(width, height)?;
        if self.angle == 0.0 {
            let x = (self.left.clamp(0.0, 1.0) * width as f32) as u32;
            let y = (self.top.clamp(0.0, 1.0) * height as f32) as u32;
            return Some(imageops::crop_imm(image, x, y, w, h).to_image());
        }
        let (sin, cos) = self.angle.to_radians().sin_cos();
        let center_x = (self.left + self.right) / 2.0 * width as f32;
        let center_y = (self.top + self.bottom) / 2.0 * height as f32;
        Some(RgbImage::from_fn(w, h, |x, y| {
            let x = x as f32 + 0.5 - w as f32 / 2.0;
            let y = y as f32 + 0.5 - h as f32 / 2.0;
            let source_x = (center_x + x * cos - y * sin - 0.5).clamp(0.0, width as f32 - 1.0);
            let source_y = (center_y + x * sin + y * cos - 0.5).clamp(0.0, height as f32 - 1.0);
            let (x0, y0) = (source_x as u32, source_y as u32);
            let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
            let (fx, fy) = (source_x - x0 as f32, source_y - y0 as f32);
            let corners =
                [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| image.get_pixel(x, y));
            image::Rgb(std::array::from_fn(|channel| {
                let [a, b, c, d] = corners.map(|pixel| f32::from(pixel[channel]));
                let top = a + (b - a) * fx;
                let bottom = c + (d - c) * fx;
                (top + (bottom - top) * fy).round() as u8
            }))
        }))
    }
}

/// Curves have their points at these brightnesses: stops from -10 to 2, where
/// white is 2.
const POINTS: usize = 14;
const DARKEST: f32 = -10.0;
const STOPS: f32 = 12.0;

/// From stops to the values of an image, between 0 and 1
const TONE: [f32; POINTS] = [
    0.0, 0.0043, 0.0115, 0.0226, 0.0397, 0.0927, 0.1965, 0.3678, 0.5699, 0.7689, 0.8982, 0.9536,
    0.9834, 1.0,
];
/// By how many stops each slider moves a brightness
const CONTRAST: [f32; POINTS] = [
    -0.586, -0.5476, -0.5122, -0.4826, -0.4587, -0.435, -0.3972, -0.3288, -0.2412, -0.1475,
    -0.0293, 0.1035, 0.2412, 0.3786,
];
const HIGHLIGHTS: [f32; POINTS] = [
    0.0698, 0.2527, 0.4306, 0.5846, 0.6788, 0.6667, 0.5743, 0.4968, 0.5034, 0.5914, 0.724, 0.8627,
    0.992, 1.1134,
];
const SHADOWS: [f32; POINTS] = [
    0.1236, 0.4985, 0.8681, 1.2, 1.4182, 1.4215, 1.1969, 0.8685, 0.5456, 0.287, 0.0989, 0.0, 0.0,
    0.0,
];
const WHITES: [f32; POINTS] = [
    0.0, 0.04, 0.2434, 0.4645, 0.6996, 0.9278, 1.0786, 1.0628, 0.929, 0.8129, 0.7399, 0.7017,
    0.6841, 0.6738,
];
const BLACKS: [f32; POINTS] = [
    1.0478, 0.844, 0.6362, 0.4311, 0.2431, 0.0841, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0055,
];
const BRIGHTNESS: [f32; POINTS] = [
    0.9476, 0.9611, 0.9784, 1.0064, 1.0531, 1.1262, 1.2285, 1.3517, 1.455, 1.4897, 1.43, 1.3203,
    1.1917, 1.0589,
];

const EXPOSURE: f32 = 1.0213;
const SATURATION: f32 = 1.1691;
const VIBRANCE: f32 = 1.2862;
/// How fast vibrance fades in strong colours
const VIBRANCE_FADE: f32 = 1.7159;
const CONTRAST_SATURATION: f32 = -0.0854;

const MAX_THREADS: usize = 4;

const LUMINANCE: [f32; 3] = [0.2126, 0.7152, 0.0722];

fn curve(points: &[f32; POINTS], stops: f32) -> f32 {
    let last = (POINTS - 1) as f32;
    let position = ((stops - DARKEST) / STOPS * last).clamp(0.0, last);
    let index = (position as usize).min(POINTS - 2);
    points[index] + (points[index + 1] - points[index]) * (position - index as f32)
}

fn stops_of(value: f32) -> f32 {
    let index = TONE[1..POINTS - 1].partition_point(|point| *point <= value);
    let share = (value - TONE[index]) / (TONE[index + 1] - TONE[index]);
    DARKEST + STOPS * (index as f32 + share) / (POINTS - 1) as f32
}

/// A function of the brightness, worked out in advance
struct Table(Vec<f32>);

impl Table {
    const START: f32 = -20.0;
    const END: f32 = 12.0;
    const STEPS_PER_STOP: f32 = 128.0;

    fn new(function: impl Fn(f32) -> f32) -> Self {
        let steps = ((Self::END - Self::START) * Self::STEPS_PER_STOP) as usize;
        Self(
            (0..=steps)
                .map(|step| function(Self::START + step as f32 / Self::STEPS_PER_STOP))
                .collect(),
        )
    }

    fn get(&self, stops: f32) -> f32 {
        let last = (self.0.len() - 1) as f32;
        let position = ((stops - Self::START) * Self::STEPS_PER_STOP).clamp(0.0, last);
        let index = (position as usize).min(self.0.len() - 2);
        self.0[index] + (self.0[index + 1] - self.0[index]) * (position - index as f32)
    }
}

/// The brightness around each place of an image, without halos at edges: a
/// guided filter, worked out on a small copy.
struct Surroundings {
    width: usize,
    height: usize,
    slope: Vec<f32>,
    offset: Vec<f32>,
}

impl Surroundings {
    const SIZE: u32 = 384;
    const EDGE: f32 = 0.35;

    fn new(image: &RgbImage, light: &[f32; 256]) -> Self {
        let (width, height) = image.dimensions();
        let scale = (Self::SIZE as f32 / width.max(height) as f32).min(1.0);
        let size = |length: u32| ((length as f32 * scale).round() as u32).max(1);
        let small = imageops::thumbnail(image, size(width), size(height));
        let (width, height) = (small.width() as usize, small.height() as usize);
        let radius = ((width.max(height) as f32 / 24.0).round() as usize).max(2);
        let blur = |values: &[f32]| blur(values, width, height, radius);

        let stops: Vec<f32> = small
            .pixels()
            .map(|pixel| brightness(&pixel.0, light))
            .collect();
        let mean = blur(&stops);
        let squares: Vec<f32> = stops.iter().map(|value| value * value).collect();
        let slope: Vec<f32> = blur(&squares)
            .iter()
            .zip(&mean)
            .map(|(square, mean)| {
                let variance = (square - mean * mean).max(0.0);
                variance / (variance + Self::EDGE)
            })
            .collect();
        let offset: Vec<f32> = slope
            .iter()
            .zip(&mean)
            .map(|(slope, mean)| (1.0 - slope) * mean)
            .collect();
        Self {
            width,
            height,
            slope: blur(&slope),
            offset: blur(&offset),
        }
    }

    /// Where a row or column of the image lies in the small copy
    fn place(position: u32, length: u32, small: usize) -> (usize, usize, f32) {
        let place = ((position as f32 + 0.5) * small as f32 / length as f32 - 0.5)
            .clamp(0.0, small as f32 - 1.0);
        let index = place as usize;
        (index, (index + 1).min(small - 1), place - index as f32)
    }

    fn row(&self, y: u32, height: u32) -> Vec<(f32, f32)> {
        let (above, below, share) = Self::place(y, height, self.height);
        let mix = |values: &[f32], x: usize| {
            let top = values[above * self.width + x];
            top + (values[below * self.width + x] - top) * share
        };
        (0..self.width)
            .map(|x| (mix(&self.slope, x), mix(&self.offset, x)))
            .collect()
    }
}

fn blur(values: &[f32], width: usize, height: usize, radius: usize) -> Vec<f32> {
    let sigma = (radius as f32 / 2.0).max(0.5);
    let weights: Vec<f32> = (0..=2 * radius)
        .map(|at| (-(at as f32 - radius as f32).powi(2) / (2.0 * sigma * sigma)).exp())
        .collect();
    let total: f32 = weights.iter().sum();
    let pass = |value: &dyn Fn(usize) -> f32, at: usize, length: usize| {
        let sum: f32 = weights
            .iter()
            .enumerate()
            .map(|(k, weight)| weight * value((at + k).saturating_sub(radius).min(length - 1)))
            .sum();
        sum / total
    };
    let mut across = Vec::with_capacity(values.len());
    for row in values.chunks_exact(width) {
        across.extend((0..width).map(|x| pass(&|x| row[x], x, width)));
    }
    let mut down = Vec::with_capacity(values.len());
    for y in 0..height {
        down.extend((0..width).map(|x| pass(&|y| across[y * width + x], y, height)));
    }
    down
}

fn brightness(pixel: &[u8; 3], light: &[f32; 256]) -> f32 {
    let sum: f32 = pixel
        .iter()
        .zip(LUMINANCE)
        .map(|(value, share)| light[usize::from(*value)] * share)
        .sum();
    sum.log2()
}

impl CameraRawEdits {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn changes_colors(&self) -> bool {
        Self {
            crop: None,
            orientation: None,
            ..*self
        } != Self::default()
    }

    /// The size of the picture that [`Self::apply`] makes, before it is
    /// turned upright
    pub fn cropped_size(&self, width: u32, height: u32) -> (u32, u32) {
        self.crop
            .and_then(|crop| crop.size(width, height))
            .unwrap_or((width, height))
    }

    /// Takes an sRGB image that isn't turned upright yet, and leaves that to
    /// the caller.
    pub fn apply(&self, image: DynamicImage) -> DynamicImage {
        let mut image = image.into_rgb8();
        if let Some(cropped) = self.crop.and_then(|crop| crop.apply(&image)) {
            image = cropped;
        }
        if self.changes_colors() {
            self.change_colors(&mut image);
        }
        image.into()
    }

    fn change_colors(&self, image: &mut RgbImage) {
        let (width, height) = image.dimensions();
        if width == 0 || height == 0 {
            return;
        }
        let stops: [f32; 256] = std::array::from_fn(|value| stops_of(value as f32 / 255.0));
        let light = stops.map(f32::exp2);
        let surroundings = Surroundings::new(image, &light);
        let local = Table::new(|stops| {
            self.exposure * EXPOSURE
                + self.highlights * curve(&HIGHLIGHTS, stops)
                + self.shadows * curve(&SHADOWS, stops)
        });
        let plain = Table::new(|stops| curve(&TONE, stops));
        let edited = Table::new(|stops| {
            let moved = stops
                + self.contrast * curve(&CONTRAST, stops)
                + self.whites * curve(&WHITES, stops)
                + self.blacks * curve(&BLACKS, stops)
                + self.brightness * curve(&BRIGHTNESS, stops);
            curve(&TONE, moved)
        });
        let columns: Vec<_> = (0..width)
            .map(|x| Surroundings::place(x, width, surroundings.width))
            .collect();

        let change_row = |y: usize, row: &mut [u8]| {
            let around = surroundings.row(y as u32, height);
            for (pixel, &(left, right, share)) in
                row.as_chunks_mut::<3>().0.iter_mut().zip(&columns)
            {
                let own = brightness(pixel, &light);
                let slope = around[left].0 + (around[right].0 - around[left].0) * share;
                let offset = around[left].1 + (around[right].1 - around[left].1) * share;
                let nearby = slope * own + offset;
                let gain = local.get(nearby);

                let moved = pixel.map(|value| stops[usize::from(value)] + gain);
                let highest = moved[0].max(moved[1]).max(moved[2]);
                let lowest = moved[0].min(moved[1]).min(moved[2]);
                let (low, high) = (plain.get(lowest), plain.get(highest));
                let (new_low, new_high) = (edited.get(lowest), edited.get(highest));
                // The middle channel keeps its place between the others, and
                // so the pixel its hue
                let stretch = (new_high - new_low) / (high - low + 1e-4);
                let values = moved.map(|stops| new_low + (plain.get(stops) - low) * stretch);

                let gray: f32 = values
                    .iter()
                    .zip(LUMINANCE)
                    .map(|(v, share)| v * share)
                    .sum();
                let chroma = values.iter().copied().fold(0.0, f32::max)
                    - values.iter().copied().fold(1.0, f32::min);
                let color = if self.grayscale {
                    0.0
                } else {
                    let vibrance = if self.vibrance == 0.0 {
                        0.0
                    } else {
                        self.vibrance * VIBRANCE * (-chroma * VIBRANCE_FADE).exp()
                    };
                    (1.0 + self.saturation * SATURATION
                        + vibrance
                        + self.contrast * CONTRAST_SATURATION)
                        .max(0.0)
                };
                *pixel = values.map(|value| {
                    ((gray + (value - gray) * color).clamp(0.0, 1.0) * 255.0).round() as u8
                });
            }
        };
        let row_length = width as usize * 3;
        let threads =
            std::thread::available_parallelism().map_or(1, |cores| cores.get().min(MAX_THREADS));
        let rows = (height as usize).div_ceil(threads);
        std::thread::scope(|scope| {
            for (part, pixels) in image.chunks_mut(rows * row_length).enumerate() {
                let change_row = &change_row;
                scope.spawn(move || {
                    for (y, row) in pixels.chunks_exact_mut(row_length).enumerate() {
                        change_row(part * rows + y, row);
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn ramp() -> RgbImage {
        RgbImage::from_fn(256, 64, |x, y| {
            let x = x as u8;
            Rgb([x, x.saturating_sub(y as u8), 255 - x])
        })
    }

    fn average(image: &DynamicImage) -> f32 {
        let image = image.to_luma8();
        image.pixels().map(|pixel| f32::from(pixel[0])).sum::<f32>() / image.pixels().len() as f32
    }

    #[test]
    fn small_changes_stay_small() {
        let edits = CameraRawEdits {
            exposure: 0.001,
            ..Default::default()
        };
        let changed = edits.apply(ramp().into()).into_rgb8();
        for (before, after) in ramp().pixels().zip(changed.pixels()) {
            for (before, after) in before.0.into_iter().zip(after.0) {
                assert!(before.abs_diff(after) <= 2, "{before} became {after}");
            }
        }
    }

    #[test]
    fn sliders_go_the_right_way() {
        type Slider = fn(&mut CameraRawEdits) -> &mut f32;
        let sliders: [(&str, Slider); 6] = [
            ("exposure", |edits| &mut edits.exposure),
            ("highlights", |edits| &mut edits.highlights),
            ("shadows", |edits| &mut edits.shadows),
            ("whites", |edits| &mut edits.whites),
            ("blacks", |edits| &mut edits.blacks),
            ("brightness", |edits| &mut edits.brightness),
        ];
        let before = average(&ramp().into());
        for (name, slider) in sliders {
            let result = |value| {
                let mut edits = CameraRawEdits::default();
                *slider(&mut edits) = value;
                average(&edits.apply(ramp().into()))
            };
            assert!(result(-0.5) < before, "{name}");
            assert!(result(0.5) > before, "{name}");
        }
    }

    #[test]
    fn colors_fade_and_vanish() {
        let color = |edits: CameraRawEdits| {
            let image = RgbImage::from_pixel(8, 8, Rgb([180, 90, 60]));
            let pixel = edits.apply(image.into()).into_rgb8().get_pixel(4, 4).0;
            pixel[0] - pixel[2]
        };
        let with = |saturation, vibrance, grayscale| {
            color(CameraRawEdits {
                saturation,
                vibrance,
                grayscale,
                ..Default::default()
            })
        };
        assert!(with(0.5, 0.0, false) > 120);
        assert!(with(0.0, 0.5, false) > 120);
        assert!(with(-0.5, 0.0, false) < 120);
        assert_eq!(with(0.0, 0.0, true), 0);
    }

    #[test]
    fn crops_with_and_without_an_angle() {
        let mut crop = Crop {
            left: 0.25,
            top: 0.5,
            right: 0.75,
            bottom: 1.0,
            angle: 0.0,
        };
        let edits = CameraRawEdits {
            crop: Some(crop),
            ..Default::default()
        };
        let cropped = edits.apply(ramp().into()).into_rgb8();
        assert_eq!(cropped.dimensions(), (128, 32));
        assert_eq!(edits.cropped_size(256, 64), (128, 32));
        assert_eq!(cropped.get_pixel(0, 0), ramp().get_pixel(64, 32));

        crop.angle = 2.0;
        let turned = crop.apply(&ramp()).unwrap();
        assert_eq!(Some(turned.dimensions()), crop.size(256, 64));
        let (middle, before) = (turned.get_pixel(64, 13), ramp().get_pixel(128, 48).0);
        assert!(middle[0].abs_diff(before[0]) < 3, "{middle:?}");

        crop.right = 0.1;
        assert_eq!(crop.size(256, 64), None);
    }
}
