//! Pictures of RAW files: the preview that a camera put inside, that preview
//! with Camera Raw settings applied to it, or what a RAW processor makes.

pub mod edits;
pub mod preview;
pub mod processor;
pub mod xmp;

pub use edits::{CameraRawEdits, Crop, RENDER_VERSION};
pub use processor::{ProcessorError, RawProcessorConfig};
