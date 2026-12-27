use crate::{FaceError, Region};
use image::{DynamicImage, GenericImageView, RgbImage, imageops::FilterType};
use rten::{Model, NodeId};
use rten_tensor::NdTensor;
use rten_tensor::prelude::*;

static MODEL: &[u8] = include_bytes!("../model/face_detection_yunet_2023mar.onnx");

/// Change this when the model or the way it is used changes, so that images
/// are searched again.
pub const DETECTOR_VERSION: &str = "yunet-2023mar-1";

const INPUT: u32 = 640;
const OVERLAP: u32 = 160;
const STRIDES: [usize; 3] = [8, 16, 32];
/// The model finds faces of about 10 to 300 pixels. Searching the image at
/// several sizes covers both close-ups and crowds.
/// Largest first: each is made from the one before.
const LONG_SIDES: [u32; 4] = [2560, 1280, 640, 320];
/// Low on purpose: an extra patch costs less than a missed face.
const MIN_SCORE: f32 = 0.4;
const SAME_FACE_OVERLAP: f32 = 0.3;

#[derive(Debug, Clone, Copy)]
struct Candidate {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    score: f32,
}

pub struct FaceDetector {
    model: Model,
    input: NodeId,
    outputs: Vec<NodeId>,
    min_score: f32,
    long_sides: Vec<u32>,
}

impl FaceDetector {
    pub fn new() -> Result<Self, FaceError> {
        let model = Model::load_static_slice(MODEL).map_err(model_error)?;
        let input = model.node_id("input").map_err(model_error)?;
        let outputs = ["cls", "obj", "bbox"]
            .iter()
            .flat_map(|name| STRIDES.map(|stride| format!("{name}_{stride}")))
            .map(|name| model.node_id(&name).map_err(model_error))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            model,
            input,
            outputs,
            min_score: MIN_SCORE,
            long_sides: LONG_SIDES.to_vec(),
        })
    }

    #[doc(hidden)]
    pub fn with_settings(mut self, min_score: f32, long_sides: Vec<u32>) -> Self {
        self.min_score = min_score;
        self.long_sides = long_sides;
        self
    }

    pub fn detect(&self, image: &DynamicImage) -> Result<Vec<Region>, FaceError> {
        let (width, height) = image.dimensions();
        if width == 0 || height == 0 {
            return Ok(Vec::new());
        }
        let long_side = width.max(height);
        let mut candidates = Vec::new();
        let mut current: Option<RgbImage> = None;
        for &target in &self.long_sides {
            // A small image is enlarged once: its faces can be tiny too.
            let target = target.min(long_side.max(INPUT * 2));
            let scaled = |side: u32| {
                ((side as f32 * target as f32 / long_side as f32).round() as u32).max(1)
            };
            let size = (scaled(width), scaled(height));
            let resized = match current.take() {
                Some(previous) if previous.dimensions() == size => {
                    current = Some(previous);
                    continue;
                }
                Some(previous) => {
                    image::imageops::resize(&previous, size.0, size.1, FilterType::Triangle)
                }
                None => image
                    .resize_exact(size.0, size.1, FilterType::Triangle)
                    .to_rgb8(),
            };
            for top in tile_starts(resized.height()) {
                for left in tile_starts(resized.width()) {
                    for found in self.detect_tile(&resized, left, top)? {
                        candidates.push(Candidate {
                            x: (found.x + left as f32) / resized.width() as f32,
                            y: (found.y + top as f32) / resized.height() as f32,
                            width: found.width / resized.width() as f32,
                            height: found.height / resized.height() as f32,
                            score: found.score,
                        });
                    }
                }
            }
            current = Some(resized);
        }
        Ok(merge(candidates))
    }

    fn detect_tile(
        &self,
        image: &RgbImage,
        left: u32,
        top: u32,
    ) -> Result<Vec<Candidate>, FaceError> {
        let side = INPUT as usize;
        let mut input = NdTensor::<f32, 4>::zeros([1, 3, side, side]);
        let width = INPUT.min(image.width() - left);
        let height = INPUT.min(image.height() - top);
        for y in 0..height {
            for x in 0..width {
                let [red, green, blue] = image.get_pixel(left + x, top + y).0;
                for (channel, value) in [blue, green, red].into_iter().enumerate() {
                    input[[0, channel, y as usize, x as usize]] = f32::from(value);
                }
            }
        }
        let outputs = self
            .model
            .run(vec![(self.input, input.into())], &self.outputs, None)
            .map_err(model_error)?
            .into_iter()
            .map(|value| {
                value
                    .into_tensor::<f32>()
                    .map(|tensor| tensor.to_vec())
                    .ok_or_else(|| FaceError::Model("an output is not a float tensor".into()))
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut found = Vec::new();
        for (index, stride) in STRIDES.into_iter().enumerate() {
            let columns = side / stride;
            let cells = columns * columns;
            let (classes, objects, boxes) =
                (&outputs[index], &outputs[index + 3], &outputs[index + 6]);
            if classes.len() != cells || objects.len() != cells || boxes.len() != cells * 4 {
                return Err(FaceError::Model("an output has the wrong size".into()));
            }
            for cell in 0..cells {
                let score = (classes[cell].clamp(0.0, 1.0) * objects[cell].clamp(0.0, 1.0)).sqrt();
                if score < self.min_score {
                    continue;
                }
                let stride = stride as f32;
                let values = &boxes[cell * 4..cell * 4 + 4];
                let center_x = ((cell % columns) as f32 + values[0]) * stride;
                let center_y = ((cell / columns) as f32 + values[1]) * stride;
                let width = values[2].exp() * stride;
                let height = values[3].exp() * stride;
                found.push(Candidate {
                    x: center_x - width / 2.0,
                    y: center_y - height / 2.0,
                    width,
                    height,
                    score,
                });
            }
        }
        Ok(found)
    }
}

fn model_error(error: impl std::fmt::Display) -> FaceError {
    FaceError::Model(error.to_string())
}

fn tile_starts(length: u32) -> Vec<u32> {
    if length <= INPUT {
        return vec![0];
    }
    let last = length - INPUT;
    let mut starts: Vec<u32> = (0..last).step_by((INPUT - OVERLAP) as usize).collect();
    starts.push(last);
    starts
}

fn overlap(a: &Candidate, b: &Candidate) -> f32 {
    let width = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    let height = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
    if width <= 0.0 || height <= 0.0 {
        return 0.0;
    }
    let shared = width * height;
    shared / (a.width * a.height + b.width * b.height - shared)
}

fn merge(mut candidates: Vec<Candidate>) -> Vec<Region> {
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        if kept
            .iter()
            .all(|other| overlap(other, &candidate) <= SAME_FACE_OVERLAP)
        {
            kept.push(candidate);
        }
    }
    kept.into_iter()
        .filter_map(|found| {
            Region {
                x: found.x,
                y: found.y,
                width: found.width,
                height: found.height,
            }
            .clamped()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_cover_every_length() {
        for length in [1, 640, 641, 1000, 1280, 2560, 4001] {
            let starts = tile_starts(length);
            let mut covered = 0;
            for start in starts {
                assert!(start <= covered, "gap before {start} in {length}");
                covered = start + INPUT;
            }
            assert!(covered >= length);
        }
    }

    #[test]
    fn finds_nothing_in_a_plain_image() {
        let detector = FaceDetector::new().unwrap();
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(1500, 900, image::Rgb([90; 3])));
        assert_eq!(detector.detect(&image).unwrap(), Vec::new());
    }

    #[test]
    fn finds_a_face_at_any_size_and_place() {
        let detector = FaceDetector::new().unwrap();
        let portrait = image::load_from_memory(include_bytes!("../testdata/face.jpg")).unwrap();
        // The nose, as fractions of the portrait
        let nose = (0.43, 0.25);
        for (side, x, y) in [(512, 0, 0), (160, 1500, 900), (1400, 300, 0)] {
            let mut canvas = RgbImage::from_pixel(2000, 1400, image::Rgb([90, 110, 90]));
            let resized = portrait.resize_exact(side, side, FilterType::Triangle);
            image::imageops::replace(&mut canvas, &resized.to_rgb8(), x, y);
            let nose = (
                (x as f32 + nose.0 * side as f32) / 2000.0,
                (y as f32 + nose.1 * side as f32) / 1400.0,
            );
            let faces = detector.detect(&DynamicImage::ImageRgb8(canvas)).unwrap();
            assert!(
                faces.iter().any(|face| {
                    (face.x..face.x + face.width).contains(&nose.0)
                        && (face.y..face.y + face.height).contains(&nose.1)
                        && face.width < 0.4 * side as f32 / 2000.0
                }),
                "{side}: {faces:?}"
            );
        }
    }
}
