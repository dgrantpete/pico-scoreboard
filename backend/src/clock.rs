use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use chrono::{Offset, Utc};
use chrono_tz::Tz;
use serde::Serialize;
use std::net::IpAddr;
use std::sync::Arc;
use utoipa::ToSchema;

use crate::AppState;

/// Response from the /time endpoint
#[derive(Serialize, ToSchema)]
pub struct TimeResponse {
    /// Current Unix timestamp in seconds (UTC)
    pub timestamp: i64,
    /// UTC offset in seconds for the client's inferred timezone.
    /// Add this value to `timestamp` to get approximate local time.
    /// Null when the client's timezone cannot be determined.
    pub utc_offset: Option<i32>,
}

/// Extract the client's IP address from reverse-proxy headers.
///
/// Checks Fly-Client-IP first (set by Fly.io's proxy), then falls back
/// to the first address in X-Forwarded-For.
fn client_ip(headers: &HeaderMap) -> Option<IpAddr> {
    if let Some(ip) = headers
        .get("fly-client-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<IpAddr>().ok())
    {
        return Some(ip);
    }

    if let Some(ip) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .and_then(|s| s.trim().parse::<IpAddr>().ok())
    {
        return Some(ip);
    }

    None
}

/// GET /time — current timestamp and client's UTC offset via GeoIP
#[utoipa::path(
    get,
    path = "/time",
    operation_id = "get_time",
    responses(
        (status = 200, description = "Current time and timezone offset", body = TimeResponse),
    ),
    tag = "clock"
)]
pub async fn time(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Json<TimeResponse> {
    let now = Utc::now();
    let timestamp = now.timestamp();
    let utc_offset = resolve_utc_offset(&state, &headers, &now);
    log_answer(&headers, utc_offset);

    Json(TimeResponse {
        timestamp,
        utc_offset,
    })
}

/// The unit's own name for itself, for the log.
fn device_id(headers: &HeaderMap) -> &str {
    headers
        .get("x-device-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-")
}

/// Log which offset a unit was given: a unit that shows start times in the
/// wrong timezone is found here.
///
/// Never the address the offset was looked up from, nor the place found for
/// it. The device ID is enough to tell the units apart.
fn log_answer(headers: &HeaderMap, utc_offset: Option<i32>) {
    tracing::info!(
        device_id = device_id(headers),
        utc_offset = utc_offset.map_or_else(|| "-".to_string(), |offset| offset.to_string()),
        "time served"
    );
}

/// Attempt to resolve the UTC offset for the client.
/// Returns None on any failure (missing IP, DB miss, bad timezone).
fn resolve_utc_offset(
    state: &AppState,
    headers: &HeaderMap,
    now: &chrono::DateTime<Utc>,
) -> Option<i32> {
    let reader = state.geoip_reader.as_ref()?;

    let ip = client_ip(headers).or_else(|| {
        tracing::debug!("No client IP found in headers for timezone resolution");
        None
    })?;

    let city: maxminddb::geoip2::City = reader
        .lookup(ip)
        .map_err(|e| {
            tracing::warn!(device_id = device_id(headers), error = %e, "GeoIP lookup failed");
            e
        })
        .ok()?;

    let tz_name = city.location?.time_zone?;

    let tz: Tz = tz_name
        .parse()
        .inspect_err(|&e| {
            tracing::warn!(timezone = tz_name, error = ?e, "Failed to parse IANA timezone");
        })
        .ok()?;

    let offset_seconds = now.with_timezone(&tz).offset().fix().local_minus_utc();

    Some(offset_seconds)
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::{Arc, Mutex};

    use axum::http::{HeaderMap, StatusCode};
    use tracing::subscriber::DefaultGuard;

    use super::log_answer;
    use crate::fw_update::FwImages;
    use crate::hardware::Table;
    use crate::testing;

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Log {
        /// What this thread logs until the guard is dropped.
        fn capture() -> (Log, DefaultGuard) {
            let log = Log::default();
            let writer = log.clone();
            let subscriber = tracing_subscriber::fmt()
                .json()
                .with_writer(move || writer.clone())
                .finish();
            (log, tracing::subscriber::set_default(subscriber))
        }

        fn lines(&self) -> Vec<serde_json::Value> {
            serde_json::Deserializer::from_slice(&self.0.lock().unwrap())
                .into_iter()
                .map(Result::unwrap)
                .collect()
        }
    }

    const DEVICE: &str = "00000000000000aa";

    #[tokio::test]
    async fn an_answer_with_no_offset_is_one_line_with_the_unit_and_no_address() {
        for (device, logged) in [(Some(DEVICE), DEVICE), (None, "-")] {
            let mut headers = vec![("Fly-Client-IP", "203.0.113.7")];
            headers.extend(device.map(|id| ("X-Device-Id", id)));
            let (table, _) = Table::read("{}");
            let state = testing::state(table, FwImages::default());

            let (log, guard) = Log::capture();
            let reply = testing::get(state, "/time", &headers).await;
            drop(guard);

            assert_eq!(reply.status, StatusCode::OK);
            let body: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
            assert!(body["utc_offset"].is_null());
            let lines = log.lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert_eq!(lines[0]["level"], "INFO");
            assert_eq!(
                lines[0]["fields"],
                serde_json::json!({
                    "message": "time served",
                    "device_id": logged,
                    "utc_offset": "-",
                })
            );
            assert!(!lines[0].to_string().contains("203.0.113.7"));
        }
    }

    #[test]
    fn an_offset_is_logged_in_seconds() {
        let mut headers = HeaderMap::new();
        headers.insert("x-device-id", DEVICE.parse().unwrap());
        let (log, guard) = Log::capture();
        log_answer(&headers, Some(-18_000));
        drop(guard);
        assert_eq!(
            log.lines()[0]["fields"],
            serde_json::json!({
                "message": "time served",
                "device_id": DEVICE,
                "utc_offset": "-18000",
            })
        );
    }
}
