//! Tags images with RAM++ (<https://github.com/xinyu1205/recognize-anything>),
//! which runs in this process. No image leaves the machine.
//!
//! The model's files, and how to use them, are from
//! <https://github.com/logic/photo-tagger> (MIT, see `LICENSE-photo-tagger`).

use image::{DynamicImage, imageops::FilterType};
use rten::{Model, NodeId, RunOptions, ThreadPool};
use rten_tensor::prelude::*;
use rten_tensor::{NdTensor, Tensor};
use std::path::Path;
use std::sync::Arc;

pub const MODEL_FILE: &str = "ram.onnx";
pub const LABELS_FILE: &str = "labels.tsv";

/// The model takes images of this size, whatever their shape was.
const SIDE: u32 = 384;
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];

#[derive(Debug, thiserror::Error)]
pub enum TaggerError {
    #[error("Tag model: {0}")]
    Model(String),
    #[error("Tag list: {0}")]
    Labels(String),
}

fn model_error(error: impl std::fmt::Display) -> TaggerError {
    TaggerError::Model(error.to_string())
}

#[derive(Debug, PartialEq)]
struct Label {
    name: String,
    /// An image needs a higher score than this to get the tag
    threshold: f32,
}

pub struct Tagger {
    model: Model,
    input: NodeId,
    output: NodeId,
    labels: Vec<Label>,
    threads: Arc<ThreadPool>,
}

impl Tagger {
    /// Loads the model's two files from `directory`.
    pub fn load(directory: &Path, threads: usize) -> Result<Self, TaggerError> {
        let labels = std::fs::read_to_string(directory.join(LABELS_FILE))
            .map_err(|e| TaggerError::Labels(e.to_string()))?;
        let model = Model::load_file(directory.join(MODEL_FILE)).map_err(model_error)?;
        Ok(Self {
            input: model.node_id("image").map_err(model_error)?,
            output: model.node_id("scores").map_err(model_error)?,
            labels: parse_labels(&labels)?,
            threads: Arc::new(ThreadPool::with_num_threads(threads.max(1))),
            model,
        })
    }

    /// The tags of an upright image, most certain first, without the ones in
    /// `ignore`.
    pub fn tag(
        &self,
        image: &DynamicImage,
        ignore: &[String],
        max: usize,
    ) -> Result<Vec<String>, TaggerError> {
        let small = image::imageops::resize(&image.to_rgb8(), SIDE, SIDE, FilterType::Triangle);
        let side = SIDE as usize;
        let input = NdTensor::from_fn([1, 3, side, side], |[_, channel, y, x]| {
            let value = small.get_pixel(x as u32, y as u32)[channel];
            (f32::from(value) / 255.0 - MEAN[channel]) / STD[channel]
        });
        let options = RunOptions::default().with_thread_pool(Some(self.threads.clone()));
        let output = self
            .model
            .run(
                vec![(self.input, input.view().into())],
                &[self.output],
                Some(options),
            )
            .map_err(model_error)?
            .into_iter()
            .next()
            .ok_or_else(|| model_error("no scores"))?;
        let scores: Tensor<f32> = output.try_into().map_err(model_error)?;
        pick(&self.labels, &scores.to_vec(), ignore, max)
    }
}

/// One tag per line, with a tab before its threshold
fn parse_labels(text: &str) -> Result<Vec<Label>, TaggerError> {
    text.lines()
        .enumerate()
        .map(|(i, line)| {
            line.split_once('\t')
                .and_then(|(name, threshold)| {
                    Some(Label {
                        name: name.to_string(),
                        threshold: threshold.parse().ok()?,
                    })
                })
                .ok_or_else(|| TaggerError::Labels(format!("line {} is broken", i + 1)))
        })
        .collect()
}

fn pick(
    labels: &[Label],
    scores: &[f32],
    ignore: &[String],
    max: usize,
) -> Result<Vec<String>, TaggerError> {
    if labels.len() != scores.len() {
        return Err(TaggerError::Labels(format!(
            "{} tags for {} scores",
            labels.len(),
            scores.len()
        )));
    }
    let ignored = |name: &str| {
        ignore
            .iter()
            .any(|tag| tag.trim().to_lowercase() == name.to_lowercase())
    };
    let mut found: Vec<_> = labels
        .iter()
        .zip(scores)
        .filter(|(label, score)| **score > label.threshold && !ignored(&label.name))
        .collect();
    found.sort_by(|a, b| b.1.total_cmp(a.1));
    found.truncate(max);
    Ok(found
        .into_iter()
        .map(|(label, _)| label.name.clone())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn labels() -> Vec<Label> {
        parse_labels("car\t0.5\nrace car\t0.7\nstand\t0.6").unwrap()
    }

    #[test]
    fn picks_tags_above_their_own_threshold_most_certain_first() {
        let tags = pick(&labels(), &[0.6, 0.9, 0.55], &[], 10).unwrap();
        assert_eq!(tags, ["race car", "car"]);
    }

    #[test]
    fn leaves_out_ignored_tags_and_stops_at_the_maximum() {
        let ignore = [" Race Car".to_string()];
        let tags = pick(&labels(), &[0.6, 0.9, 0.95], &ignore, 1).unwrap();
        assert_eq!(tags, ["stand"]);
    }

    #[test]
    fn refuses_labels_that_are_broken_or_do_not_fit() {
        assert!(parse_labels("car 0.5").is_err());
        assert!(parse_labels("car\tmany").is_err());
        assert!(pick(&labels(), &[0.6], &[], 10).is_err());
    }

    #[test]
    fn runs_a_model() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let tagger = Tagger::load(&directory, 1).unwrap();
        for (color, expected) in [
            ([255, 0, 0], vec!["Red"]),
            ([0, 255, 255], vec!["blue", "green"]),
            ([0, 0, 0], vec![]),
        ] {
            let image = RgbImage::from_pixel(8, 4, Rgb(color));
            let tags = tagger.tag(&image.into(), &[], 10).unwrap();
            assert_eq!(tags, expected, "{color:?}");
        }
        assert!(Tagger::load(Path::new("nowhere"), 1).is_err());
    }
}
