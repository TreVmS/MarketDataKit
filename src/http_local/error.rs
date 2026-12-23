//! Small transport adapter for the read-only market routes; no account or credential subsystem.
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;
pub type ApiResult<T> = Result<T, ApiError>;
#[derive(Debug)]
pub enum ApiError {
    BadRequest(String),
    NotFound(String),
    Database,
}
impl From<sqlx::Error> for ApiError {
    fn from(_: sqlx::Error) -> Self {
        Self::Database
    }
}
impl From<anyhow::Error> for ApiError {
    fn from(_: anyhow::Error) -> Self {
        Self::Database
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (code, message) = match self {
            Self::BadRequest(s) => (StatusCode::BAD_REQUEST, s),
            Self::NotFound(s) => (StatusCode::NOT_FOUND, s),
            Self::Database => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "local database query failed".to_owned(),
            ),
        };
        (code, Json(json!({"error":message}))).into_response()
    }
}
