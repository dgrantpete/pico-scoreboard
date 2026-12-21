use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, header};
use axum::response::IntoResponse;

use crate::AppState;
use crate::error::AppError;

/// Get a unit's hardware description
///
/// The body of a `200` is the description in its stored form: the bytes a
/// unit keeps in flash and compares the next answer with. That comparison is
/// the whole of change detection, so there is no `ETag`, and `no-store`
/// keeps anything between here and the unit from answering in this server's
/// place after a row has changed.
#[utoipa::path(
    get,
    path = "/hw/{device_id}",
    tag = "hw",
    params(
        ("device_id" = String, Path, description = "The unit's chip ID: sixteen lowercase hex digits, as it sends in X-Device-Id"),
    ),
    responses(
        (status = 200, description = "The unit's hardware description, in its stored form", content_type = "application/json"),
        (status = 404, description = "The table holds no usable row for this chip ID", body = crate::error::ErrorResponse),
    )
)]
pub async fn get_hardware(
    State(state): State<Arc<AppState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let fw_version = headers
        .get("x-fw-version")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("-");

    let Some(stored) = state.hardware.get(&device_id) else {
        // WARN, and with the ID: this line is how the ID of a unit that has
        // no row yet is learned, and a unit asking in vain is a unit with a
        // dark panel.
        tracing::warn!(
            device_id,
            fw_version,
            "no hardware description for this device"
        );
        return Err(AppError::NoHardwareDescription);
    };

    tracing::info!(device_id, fw_version, "hardware description served");
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        stored.to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use axum::http::{StatusCode, header};

    use crate::AppState;
    use crate::fw_update::FwImages;
    use crate::hardware::Table;
    use crate::testing::{self, Reply};

    const WITH_ROW: &str = "00000000000000aa";
    const AS_WRITTEN: &str = r#"{
        "v": 1,
        "i2c": [],
        "display": { "data_base": 0, "clock_base": 6, "output_enable": 8, "address_base": 9 },
        "light_sensor": null,
        "controls": { "type": "encoder", "a": 18, "b": 19, "push": 20 },
        "panel_power": null
    }"#;
    const AS_STORED: &str = concat!(
        r#"{"v":1,"i2c":[],"#,
        r#""display":{"data_base":0,"clock_base":6,"output_enable":8,"address_base":9},"#,
        r#""light_sensor":null,"#,
        r#""controls":{"type":"encoder","a":18,"b":19,"push":20},"#,
        r#""panel_power":null}"#,
    );

    fn server() -> AppState {
        let (table, faults) = Table::read(&format!(r#"{{"{WITH_ROW}":{AS_WRITTEN}}}"#));
        assert_eq!(faults, []);
        testing::state(table, FwImages::default())
    }

    async fn ask(path: &str, headers: &[(&str, &str)]) -> Reply {
        testing::get(server(), path, headers).await
    }

    #[tokio::test]
    async fn a_unit_with_a_row_is_served_its_description_in_the_stored_form() {
        let reply = ask(
            &format!("/hw/{WITH_ROW}"),
            &[("X-Fw-Version", "2026.12.22-a1b2c3d")],
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body, AS_STORED.as_bytes());
        assert_eq!(
            reply.headers.get(header::CONTENT_TYPE).unwrap(),
            "application/json"
        );
        assert_eq!(
            reply.headers.get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        // The unit compares bytes. There is nothing here to ask "has it
        // changed?" with, so nothing that can answer "no" wrongly.
        assert!(reply.headers.get(header::ETAG).is_none());
    }

    #[tokio::test]
    async fn what_is_served_is_what_the_firmware_binds_to_and_would_store() {
        use scoreboard_hardware::sync::{Answer, Decision, Image, State, reconcile};

        let reply = ask(&format!("/hw/{WITH_ROW}"), &[]).await;
        let answer = Answer::from_response(reply.status.as_u16(), &reply.body);
        let unbound = State {
            bound: None,
            set_aside: None,
        };
        // A unit in the field, in the trial of the update that brought it
        // here: the firmware's own decision, on this server's own bytes.
        let Decision::Bind(bound) = reconcile(&unbound, Image::OnTrial, answer, None) else {
            panic!("an unbound unit is bound to the description it is served");
        };
        let mut stored = [0u8; scoreboard_hardware::MAX_JSON_LEN];
        let len = bound.record().description().to_json(&mut stored).unwrap();
        assert_eq!(&stored[..len], &reply.body[..]);
    }

    #[tokio::test]
    async fn no_key_is_asked_for_even_where_both_are_configured() {
        // A key could only ever fail, and a unit it failed for would be a
        // unit with no description: see the module docs.
        let mut state = server();
        state.config.api_key = Some("the app key".to_string());
        state.config.fw_api_key = Some("the firmware key".to_string());
        let reply = testing::get(state, &format!("/hw/{WITH_ROW}"), &[]).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body, AS_STORED.as_bytes());
    }

    #[tokio::test]
    async fn a_unit_with_no_row_is_told_so() {
        for path in [
            "/hw/00000000000000bb",
            // An ID is matched as it is sent.
            "/hw/00000000000000AA",
            "/hw/unknown",
        ] {
            let reply = ask(path, &[]).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
            assert_eq!(reply.error(), "no_hardware_description", "{path}");
            // The firmware reads the status and nothing else as "no row".
            let answer =
                scoreboard_hardware::sync::Answer::from_response(reply.status.as_u16(), &[]);
            assert_eq!(answer, scoreboard_hardware::sync::Answer::NoRow, "{path}");
        }
    }

    #[tokio::test]
    async fn the_route_is_one_segment_under_hw_and_nothing_else() {
        for path in ["/hw", "/hw/", &format!("/hw/{WITH_ROW}/pins")] {
            let reply = ask(path, &[]).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
            assert!(reply.body.is_empty(), "{path} was answered by a handler");
        }
    }
}
