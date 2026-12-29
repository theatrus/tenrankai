use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;

#[derive(Debug)]
pub enum AdminError {
    Unauthorized,
    Forbidden(String),
    NotFound(String),
    AlreadyExists(String),
    BadRequest(String),
    /// Possible, but only when the request says that it's meant
    NeedsConfirmation(String),
    Internal(String),
}

#[derive(Serialize)]
struct ErrorResponse {
    error: String,
}

impl IntoResponse for AdminError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            AdminError::Unauthorized => (StatusCode::UNAUTHORIZED, "Unauthorized".to_string()),
            AdminError::Forbidden(msg) => (StatusCode::FORBIDDEN, msg),
            AdminError::NotFound(msg) => (StatusCode::NOT_FOUND, msg),
            AdminError::AlreadyExists(msg) => (StatusCode::CONFLICT, msg),
            AdminError::NeedsConfirmation(msg) => (StatusCode::PRECONDITION_REQUIRED, msg),
            AdminError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
            AdminError::Internal(msg) => (StatusCode::INTERNAL_SERVER_ERROR, msg),
        };

        (status, Json(ErrorResponse { error: message })).into_response()
    }
}

impl From<crate::gallery::GalleryError> for AdminError {
    fn from(err: crate::gallery::GalleryError) -> Self {
        match err {
            crate::gallery::GalleryError::BrokenFolderFile { .. } => {
                AdminError::BadRequest(err.to_string())
            }
            _ => AdminError::Internal(err.to_string()),
        }
    }
}

impl From<tenrankai_users::UserStorageError> for AdminError {
    fn from(err: tenrankai_users::UserStorageError) -> Self {
        match err {
            tenrankai_users::UserStorageError::UserNotFound(u) => {
                AdminError::NotFound(format!("User not found: {}", u))
            }
            tenrankai_users::UserStorageError::UserAlreadyExists(u) => {
                AdminError::AlreadyExists(format!("User already exists: {}", u))
            }
            _ => AdminError::Internal(err.to_string()),
        }
    }
}

impl From<crate::gallery::moves::MoveError> for AdminError {
    fn from(err: crate::gallery::moves::MoveError) -> Self {
        use crate::gallery::moves::MoveError;
        match err {
            MoveError::Exists(_) => AdminError::BadRequest(err.to_string()),
            MoveError::Empty(_) => AdminError::NotFound(err.to_string()),
            MoveError::Gallery(e) => e.into(),
            _ => AdminError::Internal(err.to_string()),
        }
    }
}
