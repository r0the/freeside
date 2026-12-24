use axum::response::{IntoResponse, Response};
use serde_json::json;

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub code: Option<String>,
    pub message: String,
    pub retry_after: Option<u64>,
}

impl ApiError {
    pub fn new(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: Some(code.to_string()),
            message: message.into(),
            retry_after: None,
        }
    }

    pub fn model_not_found(requested: &str) -> Self {
        Self::new(
            404,
            "model_not_found",
            format!("model '{requested}' is not configured in freeside"),
        )
    }

    pub fn body_too_large(limit: usize) -> Self {
        Self::new(
            413,
            "request_too_large",
            format!("request body exceeds the configured limit of {limit} bytes"),
        )
    }

    pub fn engine_failed(message: impl Into<String>) -> Self {
        Self::new(503, "engine_failed", message)
    }

    pub fn to_openai_json(&self) -> serde_json::Value {
        let ty = if self.status >= 500 {
            "server_error"
        } else {
            "invalid_request_error"
        };
        json!({
            "error": {
                "message": self.message,
                "type": ty,
                "code": self.code,
            }
        })
    }

    pub fn into_response(self) -> Response {
        let mut res = axum::Json(self.to_openai_json()).into_response();
        *res.status_mut() = axum::http::StatusCode::from_u16(self.status)
            .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        if let Some(ra) = self.retry_after
            && let Ok(v) = axum::http::HeaderValue::from_str(&ra.to_string())
        {
            res.headers_mut().insert("retry-after", v);
        }
        res
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        ApiError::into_response(self)
    }
}
