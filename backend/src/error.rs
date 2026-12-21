use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use utoipa::ToSchema;

/// Application error types
#[derive(Debug)]
pub enum AppError {
    /// Error fetching image from ESPN CDN
    ImageFetch(reqwest::Error),
    /// Error decoding or encoding image
    ImageDecode(String),
    /// Invalid hex color format
    InvalidColor(String),
    /// Requested image dimensions outside the allowed range
    InvalidDimensions { width: u32, height: u32 },
    /// Team abbreviation not found at ESPN CDN
    TeamNotFound(String),
    /// Missing API key header
    MissingApiKey,
    /// Invalid API key
    Unauthorized,
    /// Network / HTTP status failure against ESPN
    EspnRequest(reqwest::Error),
    /// ESPN JSON response failed to deserialize
    EspnDeserialize {
        url: String,
        json_path: String,
        message: String,
    },
    /// Game ID not found or not currently live
    GameNotFound(String),
    /// Unknown league path segment for a sport's routes
    InvalidLeague {
        league: String,
        valid: &'static str,
    },
    /// Team color hex string could not be parsed
    InvalidTeamColor { team: String, raw: String },
    /// No device app image published on this deployment
    AppImageUnavailable,
    /// No firmware image published on the requested channel.
    FwImageUnavailable,
    /// `?channel=` was something other than `stable` or `dev`.
    InvalidFwChannel,
    /// The device table holds no usable row for the chip ID asked about.
    NoHardwareDescription,
    /// A firmware request from a unit with no row in the device table, which
    /// did not say it holds a description of its own.
    FwWithheld,
}

/// Error response body
#[derive(Serialize, ToSchema)]
pub struct ErrorResponse {
    /// Error code (e.g., "unauthorized")
    pub error: String,
    /// Human-readable error message
    pub message: String,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, error, message) = match self {
            AppError::ImageFetch(e) => (
                StatusCode::BAD_GATEWAY,
                "image_fetch_error".to_string(),
                format!("Failed to fetch logo from ESPN: {}", e),
            ),
            AppError::ImageDecode(msg) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "image_decode_error".to_string(),
                format!("Failed to process image: {}", msg),
            ),
            AppError::InvalidColor(c) => (
                StatusCode::BAD_REQUEST,
                "invalid_color".to_string(),
                format!(
                    "Invalid hex color '{}'. Expected 6-digit RGB hex (e.g., 'FF0000')",
                    c
                ),
            ),
            AppError::TeamNotFound(abbrev) => (
                StatusCode::NOT_FOUND,
                "team_not_found".to_string(),
                format!("Team '{}' not found", abbrev),
            ),
            AppError::InvalidDimensions { width, height } => (
                StatusCode::BAD_REQUEST,
                "invalid_dimensions".to_string(),
                format!(
                    "Requested dimensions {}x{} outside allowed range 1..=512",
                    width, height
                ),
            ),
            AppError::MissingApiKey => (
                StatusCode::UNAUTHORIZED,
                "missing_api_key".to_string(),
                "X-Api-Key header is required".to_string(),
            ),
            AppError::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "unauthorized".to_string(),
                "Invalid API key".to_string(),
            ),
            AppError::EspnRequest(e) => (
                StatusCode::BAD_GATEWAY,
                "espn_request_error".to_string(),
                format!("ESPN upstream request failed: {}", e),
            ),
            AppError::EspnDeserialize {
                json_path, message, ..
            } => (
                StatusCode::BAD_GATEWAY,
                "espn_deserialize_error".to_string(),
                format!(
                    "Upstream response at {} failed to parse: {}",
                    json_path, message
                ),
            ),
            AppError::GameNotFound(id) => (
                StatusCode::NOT_FOUND,
                "game_not_found".to_string(),
                format!(
                    "Game '{}' is not on today's scoreboard (or is in a non-displayable delay)",
                    id
                ),
            ),
            // 404, not 400: an unknown league is a path segment with no
            // resource behind it, same as an unknown team abbreviation.
            AppError::InvalidLeague { league, valid } => (
                StatusCode::NOT_FOUND,
                "invalid_league".to_string(),
                format!("Unknown league '{}'. Valid leagues: {}", league, valid),
            ),
            AppError::InvalidTeamColor { team, raw } => (
                StatusCode::BAD_GATEWAY,
                "invalid_team_color".to_string(),
                format!(
                    "Upstream returned invalid team color for '{}': '{}'",
                    team, raw
                ),
            ),
            AppError::AppImageUnavailable => (
                StatusCode::NOT_FOUND,
                "app_image_unavailable".to_string(),
                "No device app image is published on this deployment".to_string(),
            ),
            AppError::FwImageUnavailable => (
                StatusCode::NOT_FOUND,
                "fw_image_unavailable".to_string(),
                "No firmware image is published on this channel".to_string(),
            ),
            AppError::InvalidFwChannel => (
                StatusCode::BAD_REQUEST,
                "invalid_fw_channel".to_string(),
                "Unknown firmware channel. Valid channels: stable, dev".to_string(),
            ),
            AppError::NoHardwareDescription => (
                StatusCode::NOT_FOUND,
                "no_hardware_description".to_string(),
                "No hardware description is held for this device".to_string(),
            ),
            // 404, as an unpublished channel is. Firmware released before
            // hardware descriptions reads a 404 here as "nothing published"
            // and checks again in an hour, which is what it should do; any
            // other status it reports as the backend refusing it.
            AppError::FwWithheld => (
                StatusCode::NOT_FOUND,
                "fw_withheld".to_string(),
                "No firmware is offered to a device with no hardware description".to_string(),
            ),
        };

        // Every 5xx response gets one structured log line HERE, so a
        // failure's server-side visibility never depends on the producing
        // code path remembering to log. Producer-side lines (the client's
        // deserialize choke point, the transform parsers) add raw-value
        // context on top; this is the floor. 4xx responses are normal flow
        // (game rotation 404s every day) and stay quiet.
        if status.is_server_error() {
            tracing::error!(
                status = status.as_u16(),
                error = %error,
                message = %message,
                "serving error response"
            );
        }

        let body = ErrorResponse { error, message };

        (status, Json(body)).into_response()
    }
}
