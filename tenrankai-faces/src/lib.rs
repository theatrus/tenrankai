//! Finds faces with a model that runs in this process, and covers them.
//! No image leaves the machine.

mod cover;
mod detect;

pub use cover::{CoverStyle, cover};
pub use detect::{DETECTOR_VERSION, FaceDetector};

use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum FaceError {
    #[error("Face model: {0}")]
    Model(String),
    #[error("Unsupported pixel format: {0}")]
    PixelFormat(String),
}

/// The `[hide_faces]` table of a gallery. Faces are hidden if it is there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HideFaces {
    #[serde(default)]
    pub style: CoverStyle,
    /// Show an image only after an owner has checked it
    #[serde(default)]
    pub check_first: bool,
}

/// A box around a face, as fractions of the width and height of the upright
/// image, so it fits every size of it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Region {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Region {
    /// The part of the box inside the image, if there is any.
    pub fn clamped(self) -> Option<Self> {
        let values = [self.x, self.y, self.width, self.height];
        if values.iter().any(|value| !value.is_finite()) || self.width <= 0.0 || self.height <= 0.0
        {
            return None;
        }
        let x = self.x.clamp(0.0, 1.0);
        let y = self.y.clamp(0.0, 1.0);
        let width = (self.x + self.width).clamp(0.0, 1.0) - x;
        let height = (self.y + self.height).clamp(0.0, 1.0) - y;
        (width > 0.0 && height > 0.0).then_some(Self {
            x,
            y,
            width,
            height,
        })
    }
}
