use thiserror::Error;

#[derive(Debug, Error)]
pub enum GalleryError {
    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),

    #[error("Image error: {0}")]
    ImageError(#[from] image::ImageError),

    #[error("Serialization error: {0}")]
    SerdeError(#[from] serde_json::Error),

    #[error("Task join error: {0}")]
    JoinError(#[from] tokio::task::JoinError),

    #[error("Storage error: {0}")]
    StorageError(#[from] crate::storage::StorageError),

    #[error("Metadata error: {0}")]
    MetadataError(#[from] crate::metadata_storage::MetadataStorageError),

    #[error("Cache error: {0}")]
    CacheError(String),

    #[error("Invalid path")]
    InvalidPath,

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("An owner has to check the faces in this image first")]
    FacesNotChecked,

    #[error("The image file has changed")]
    ImageChanged,

    #[error("Access denied")]
    AccessDenied,

    #[error("{path} has an error, so it can't be changed: {error}")]
    BrokenFolderFile { path: String, error: String },

    #[error("The server is stopping. It will finish this when it is back.")]
    Interrupted,

    #[error("The server is restarting. Try again in a moment.")]
    Restarting,

    #[error("Processing error: {0}")]
    ProcessingError(String),
}

impl From<tenrankai_image::ImageError> for GalleryError {
    fn from(e: tenrankai_image::ImageError) -> Self {
        GalleryError::ProcessingError(e.to_string())
    }
}
