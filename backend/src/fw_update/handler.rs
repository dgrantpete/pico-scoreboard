use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::IntoResponse;
use scoreboard_hardware::gate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::{IntoParams, ToSchema};

use crate::AppState;
use crate::auth::FwApiKey;
use crate::error::AppError;

/// Log the device-identity headers the Rust firmware sends.
///
/// Separate from `app_update`'s despite doing the same job: the two fleets send
/// different header sets (`X-Fw-Version` here, `X-Mpy` and `X-Romfs-Bytes`
/// there), and merging them would couple two contracts that must be free to
/// diverge — one of them is frozen forever and the other is not.
fn log_device_meta(endpoint: &str, channel: Channel, headers: &HeaderMap) {
    let get = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("-")
            .to_string()
    };
    tracing::info!(
        endpoint,
        channel = channel.as_str(),
        device_id = get("x-device-id"),
        fw_version = get("x-fw-version"),
        context = get("x-ota-context"),
        hardware = get(gate::DESCRIBED_HEADER),
        "fw device request"
    );
}

/// Turn away a request that firmware should not be handed to.
///
/// The rule is [`scoreboard_hardware::gate`]'s: an image is offered to a unit
/// with a row in the device table, or to one that says it is running from a
/// description of its own. Anything else would install it, find no
/// description, drive nothing for five minutes and roll back.
///
/// That includes a request with no `X-Device-Id` at all. Asking by hand needs
/// one of the two as well: a chip ID that has a row, or the header.
fn offered(state: &AppState, endpoint: &str, headers: &HeaderMap) -> Result<(), AppError> {
    let device_id = headers.get("x-device-id").and_then(|v| v.to_str().ok());
    let has_row = device_id.is_some_and(|id| state.hardware.get(id).is_some());
    let described = headers
        .get(gate::DESCRIBED_HEADER)
        .map(HeaderValue::as_bytes);
    if gate::offers_firmware(has_row, described) {
        return Ok(());
    }

    tracing::warn!(
        endpoint,
        device_id = device_id.unwrap_or("-"),
        fw_version = headers
            .get("x-fw-version")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("-"),
        "firmware withheld: no hardware description for this device"
    );
    Err(AppError::FwWithheld)
}

/// Which artifact a device is asking for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Dev,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Dev => "dev",
        }
    }
}

/// `?channel=stable|dev`, defaulting to stable.
#[derive(Debug, Default, Deserialize, IntoParams)]
pub struct ChannelQuery {
    channel: Option<String>,
}

impl ChannelQuery {
    /// Resolve the parameter.
    ///
    /// An unrecognised value is an error rather than a silent fall back to
    /// stable. The device sends the channel it is pinned to, so a typo that
    /// quietly resolved to stable would ship the stable image to a unit that
    /// asked for staging — and it would do it silently, one poll interval
    /// later, with the device's own logs saying it asked for `dev`.
    fn resolve(&self) -> Result<Channel, AppError> {
        match self.channel.as_deref() {
            None | Some("") | Some("stable") => Ok(Channel::Stable),
            Some("dev") => Ok(Channel::Dev),
            Some(other) => {
                tracing::warn!(channel = other, "unknown fw channel requested");
                Err(AppError::InvalidFwChannel)
            }
        }
    }
}

/// The sidecar `publish-fw` writes next to an image.
///
/// It carries only what cannot be derived from the bytes. The size and the
/// hash deliberately are *not* in it — see [`FwImage::load`].
#[derive(Debug, Deserialize)]
struct Sidecar {
    version: String,
    /// 64-byte detached ed25519 signature over `SHA-512(image)`, lowercase hex.
    signature: String,
    /// The newest hardware-description format the image reads. Optional here
    /// so that a sidecar from before the key existed is refused in words of
    /// its own: see [`FwImage::load`].
    hardware: Option<u32>,
}

/// One channel's artifact, loaded at startup.
pub struct FwImage {
    pub bytes: Vec<u8>,
    pub version: String,
    pub signature: String,
    /// Computed here, from `bytes`. Never read from the sidecar.
    pub sha256: String,
    /// The newest hardware-description format the image reads.
    pub hardware: u32,
}

impl FwImage {
    /// Load `<dir>/image.bin` and `<dir>/manifest.json`.
    ///
    /// Returns `None` — with a log line — for every failure, so the endpoints
    /// 404 rather than serving something half-formed. That matches
    /// `AppImage::load`'s dev-friendly behaviour and matters more here: a
    /// device that downloads a megabyte and then rejects the signature has
    /// spent a minute of dark panel to learn what this could have said at
    /// startup.
    pub fn load(dir: &str) -> Option<Self> {
        let dir = Path::new(dir);
        let bytes = match std::fs::read(dir.join("image.bin")) {
            Ok(bytes) => bytes,
            Err(e) => {
                tracing::warn!(
                    dir = %dir.display(),
                    error = %e,
                    "no firmware image — /fw endpoints will 404 for this channel"
                );
                return None;
            }
        };

        let sidecar = std::fs::read_to_string(dir.join("manifest.json"))
            .map_err(|e| e.to_string())
            .and_then(|text| serde_json::from_str::<Sidecar>(&text).map_err(|e| e.to_string()));
        let sidecar = match sidecar {
            Ok(sidecar) => sidecar,
            Err(e) => {
                tracing::error!(
                    dir = %dir.display(),
                    error = %e,
                    "firmware image present but its manifest.json is unreadable"
                );
                return None;
            }
        };

        // Validated at load, not per request. A signature of the wrong length
        // or the wrong alphabet cannot verify on any device, so serving it
        // would cost every unit in the fleet a download to discover that.
        if sidecar.version.is_empty() {
            tracing::error!(dir = %dir.display(), "firmware manifest.json has an empty version");
            return None;
        }
        let signature_ok = sidecar.signature.len() == 128
            && sidecar
                .signature
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !signature_ok {
            tracing::error!(
                dir = %dir.display(),
                len = sidecar.signature.len(),
                "firmware manifest.json signature is not 128 lowercase hex digits"
            );
            return None;
        }

        // An image published before hardware descriptions drives the pins it
        // was compiled with. On a unit wired any other way those are the
        // wrong pins, and the unit would take the image and drive them. Such
        // an image is not served to anyone.
        let Some(hardware) = sidecar.hardware else {
            tracing::error!(
                dir = %dir.display(),
                version = sidecar.version,
                "firmware manifest.json has no \"hardware\": the image was published before \
                 hardware descriptions and has one fixed set of pins. Publish it again"
            );
            return None;
        };
        // And one that reads only older formats than the device table is
        // served in would start on every unit with a description it cannot
        // read, which is none.
        if hardware < scoreboard_hardware::VERSION {
            tracing::error!(
                dir = %dir.display(),
                version = sidecar.version,
                hardware,
                served = scoreboard_hardware::VERSION,
                "firmware image reads older hardware descriptions than this server serves"
            );
            return None;
        }

        let sha256 = hex::encode(Sha256::digest(&bytes));
        tracing::info!(
            dir = %dir.display(),
            version = sidecar.version,
            size = bytes.len(),
            sha256,
            hardware,
            "firmware image loaded"
        );
        Some(Self {
            bytes,
            version: sidecar.version,
            signature: sidecar.signature,
            sha256,
            hardware,
        })
    }
}

/// Both channels' artifacts.
#[derive(Default)]
pub struct FwImages {
    pub stable: Option<FwImage>,
    pub dev: Option<FwImage>,
}

impl FwImages {
    pub fn load(stable_dir: &str, dev_dir: &str) -> Self {
        Self {
            stable: FwImage::load(stable_dir),
            dev: FwImage::load(dev_dir),
        }
    }

    fn get(&self, channel: Channel) -> Option<&FwImage> {
        match channel {
            Channel::Stable => self.stable.as_ref(),
            Channel::Dev => self.dev.as_ref(),
        }
    }
}

/// What the firmware polls to decide whether to update.
#[derive(Serialize, ToSchema)]
pub struct FwManifest {
    /// The image's identity, stamped into it at build time.
    pub version: String,
    /// Hex sha256 of the image bytes, computed from what `/fw/image` serves.
    pub sha256: String,
    pub size: usize,
    /// Hex ed25519 signature over `SHA-512(image)`.
    pub signature: String,
    /// Echoed so the device can check it got the channel it asked for.
    pub channel: Channel,
    /// The newest hardware-description format the image reads. A device
    /// refuses an image that could not read the description it keeps.
    ///
    /// Last, and it stays last: firmware released before this key existed
    /// skips a key it does not know, and what it was tested on is this
    /// struct's serialized form as it stands
    /// (`crates/scoreboard-ota/tests/fielded_manifest.rs`).
    pub hardware: u32,
}

/// Get the current firmware manifest
#[utoipa::path(
    get,
    path = "/fw/manifest",
    tag = "fw",
    params(ChannelQuery),
    responses(
        (status = 200, description = "Current firmware image identity", body = FwManifest),
        (status = 400, description = "Unknown channel", body = crate::error::ErrorResponse),
        (status = 404, description = "No firmware published on this channel, or none offered to this device: it has no row in the hardware table and did not send `X-Hardware: described`", body = crate::error::ErrorResponse),
        (status = 401, description = "Missing or invalid API key", body = crate::error::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub async fn get_fw_manifest(
    _auth: FwApiKey,
    State(state): State<Arc<AppState>>,
    Query(query): Query<ChannelQuery>,
    headers: HeaderMap,
) -> Result<Json<FwManifest>, AppError> {
    let channel = query.resolve()?;
    log_device_meta("manifest", channel, &headers);
    offered(&state, "manifest", &headers)?;
    let image = state
        .fw_images
        .get(channel)
        .ok_or(AppError::FwImageUnavailable)?;
    Ok(Json(FwManifest {
        version: image.version.clone(),
        sha256: image.sha256.clone(),
        size: image.bytes.len(),
        signature: image.signature.clone(),
        channel,
        hardware: image.hardware,
    }))
}

/// Download the current firmware image
#[utoipa::path(
    get,
    path = "/fw/image",
    tag = "fw",
    params(ChannelQuery),
    responses(
        (status = 200, description = "Signed firmware image bytes", content_type = "application/octet-stream"),
        (status = 400, description = "Unknown channel", body = crate::error::ErrorResponse),
        (status = 404, description = "No firmware published on this channel, or none offered to this device: it has no row in the hardware table and did not send `X-Hardware: described`", body = crate::error::ErrorResponse),
        (status = 401, description = "Missing or invalid API key", body = crate::error::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub async fn get_fw_image(
    _auth: FwApiKey,
    State(state): State<Arc<AppState>>,
    Query(query): Query<ChannelQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppError> {
    let channel = query.resolve()?;
    log_device_meta("image", channel, &headers);
    offered(&state, "image", &headers)?;
    let image = state
        .fw_images
        .get(channel)
        .ok_or(AppError::FwImageUnavailable)?;
    Ok((
        [(header::CONTENT_TYPE, "application/octet-stream")],
        image.bytes.clone(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, Reply};
    use axum::http::StatusCode;

    fn query(channel: Option<&str>) -> ChannelQuery {
        ChannelQuery {
            channel: channel.map(str::to_string),
        }
    }

    #[test]
    fn an_absent_or_empty_channel_is_stable() {
        assert_eq!(query(None).resolve().unwrap(), Channel::Stable);
        assert_eq!(query(Some("")).resolve().unwrap(), Channel::Stable);
    }

    #[test]
    fn the_two_known_channels_resolve() {
        assert_eq!(query(Some("stable")).resolve().unwrap(), Channel::Stable);
        assert_eq!(query(Some("dev")).resolve().unwrap(), Channel::Dev);
    }

    #[test]
    fn an_unknown_channel_is_refused_rather_than_read_as_stable() {
        // Including a near miss in case: a device pinned to staging that got
        // the stable image would be silently downgraded.
        for bad in ["Dev", "DEV", "prod", "nightly", "stable "] {
            assert!(
                query(Some(bad)).resolve().is_err(),
                "{bad:?} should not resolve"
            );
        }
    }

    /// A throwaway directory holding one channel's artifacts.
    struct Fixture(std::path::PathBuf);

    impl Fixture {
        fn new(name: &str, image: &[u8], sidecar: &str) -> Fixture {
            let dir = std::env::temp_dir().join(format!(
                "fw-{}-{}-{}",
                name,
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("image.bin"), image).unwrap();
            std::fs::write(dir.join("manifest.json"), sidecar).unwrap();
            Fixture(dir)
        }

        fn load(&self) -> Option<FwImage> {
            FwImage::load(self.0.to_str().unwrap())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sidecar(version: &str, signature: &str) -> String {
        format!(r#"{{"version":"{version}","signature":"{signature}","hardware":1}}"#)
    }

    /// A sidecar whose `hardware` member is whatever `hardware` holds, which
    /// is nothing at all for one written before the key existed.
    fn sidecar_reading(hardware: &str) -> String {
        format!(r#"{{"version":"v","signature":"{GOOD_SIG}"{hardware}}}"#)
    }

    const GOOD_SIG: &str = "ab12cd34ef567890ab12cd34ef567890ab12cd34ef567890ab12cd34ef567890ab12cd34ef567890ab12cd34ef567890ab12cd34ef567890ab12cd34ef567890";

    #[test]
    fn the_manifest_describes_the_bytes_that_are_served() {
        // The property the whole design turns on: `sha256` and `size` are
        // computed from the image, so a manifest cannot describe anything but
        // what `/fw/image` hands over.
        let image = b"not really a firmware image, but it hashes the same way";
        let fixture = Fixture::new("good", image, &sidecar("2026.08.08-a1b2c3d", GOOD_SIG));
        let loaded = fixture.load().expect("a well-formed channel loads");

        assert_eq!(loaded.bytes, image);
        assert_eq!(loaded.bytes.len(), image.len());
        assert_eq!(loaded.sha256, hex::encode(Sha256::digest(image)));
        assert_eq!(loaded.version, "2026.08.08-a1b2c3d");
        assert_eq!(loaded.signature, GOOD_SIG);
        assert_eq!(loaded.hardware, 1);
    }

    #[test]
    fn a_sidecar_as_publish_fw_writes_it_loads() {
        // The text `tools/build.py`'s `fw_sidecar` produces, which
        // `tools/test_build.py` holds it to. If one changes, change the other.
        let written = format!(
            "{{\n  \"version\": \"2026.12.22-a1b2c3d\",\n  \"signature\": \"{}\",\n  \"hardware\": 1\n}}\n",
            "ab12cd34ef567890".repeat(8)
        );
        let loaded = Fixture::new("published", b"image", &written)
            .load()
            .expect("what publish-fw writes is what the backend loads");
        assert_eq!(loaded.version, "2026.12.22-a1b2c3d");
        assert_eq!(loaded.signature, "ab12cd34ef567890".repeat(8));
        assert_eq!(loaded.hardware, 1);
    }

    #[test]
    fn an_image_published_before_hardware_descriptions_is_not_served() {
        // The sidecar every image had until the key existed, and the one
        // beside every image built from a tree older than this.
        let before = Fixture::new("before", b"image", &sidecar_reading(""));
        assert!(before.load().is_none());
        let null = Fixture::new("null", b"image", &sidecar_reading(r#","hardware":null"#));
        assert!(null.load().is_none());
    }

    #[test]
    fn an_image_has_to_read_the_format_the_device_table_is_served_in() {
        let served = scoreboard_hardware::VERSION;
        for reads in 0..served {
            let old = Fixture::new(
                "old",
                b"image",
                &sidecar_reading(&format!(r#","hardware":{reads}"#)),
            );
            assert!(old.load().is_none(), "{reads}");
        }
        for reads in [served, served + 1] {
            let new = Fixture::new(
                "new",
                b"image",
                &sidecar_reading(&format!(r#","hardware":{reads}"#)),
            );
            assert_eq!(new.load().map(|image| image.hardware), Some(reads));
        }
    }

    #[test]
    fn a_hardware_marker_that_is_not_a_number_makes_the_channel_absent() {
        for wrong in [r#""1""#, "-1", "1.5", "true", "[1]"] {
            let fixture = Fixture::new(
                "wrong",
                b"image",
                &sidecar_reading(&format!(r#","hardware":{wrong}"#)),
            );
            assert!(fixture.load().is_none(), "{wrong}");
        }
    }

    #[test]
    fn a_malformed_sidecar_makes_the_channel_absent() {
        let image = b"image";
        let cases = [
            ("short", sidecar("v", &GOOD_SIG[..127])),
            ("long", sidecar("v", &format!("{GOOD_SIG}a"))),
            ("uppercase", sidecar("v", &GOOD_SIG.to_uppercase())),
            ("nonhex", sidecar("v", &"z".repeat(128))),
            ("empty version", sidecar("", GOOD_SIG)),
            ("not json", "{".to_string()),
        ];
        for (name, text) in cases {
            let fixture = Fixture::new("bad", image, &text);
            assert!(
                fixture.load().is_none(),
                "{name} should have made the channel 404, not served"
            );
        }
    }

    // ---- the manifest as it is served ----

    /// One manifest exactly as this server writes it. The firmware already in
    /// the field is tested against this file, and so is today's parser:
    /// `crates/scoreboard-ota/tests/fielded_manifest.rs`.
    const SERVED: &str =
        include_str!("../../../crates/scoreboard-ota/tests/fielded/served_manifest.json");

    #[test]
    fn the_manifest_is_written_as_the_released_firmware_was_tested_on() {
        let manifest = FwManifest {
            version: "2026.12.22-a1b2c3d".to_string(),
            sha256: "ab".repeat(32),
            size: 712_345,
            signature: "cd".repeat(64),
            channel: Channel::Stable,
            hardware: 1,
        };
        assert_eq!(
            serde_json::to_string(&manifest).unwrap(),
            SERVED.trim_end(),
            "the manifest's serialized form changed. Units in the field read it with a \
             parser nobody can change; put the new form to that parser before serving it \
             (crates/scoreboard-ota/tests/fielded_manifest.rs), and update the fixture \
             only once it passes"
        );
    }

    // ---- who is offered firmware ----

    const ROW: &str =
        r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,"controls":null,"panel_power":null}"#;
    const WITH_ROW: &str = "00000000000000aa";
    const WITHOUT_ROW: &str = "00000000000000bb";

    /// A server with one unit in its table and an image on the stable
    /// channel only.
    fn server() -> AppState {
        let (hardware, faults) =
            crate::hardware::Table::read(&format!(r#"{{"{WITH_ROW}":{ROW}}}"#));
        assert_eq!(faults, []);
        testing::state(
            hardware,
            FwImages {
                stable: Some(FwImage {
                    bytes: b"the image".to_vec(),
                    version: "2026.12.22-a1b2c3d".to_string(),
                    signature: GOOD_SIG.to_string(),
                    sha256: hex::encode(Sha256::digest(b"the image")),
                    hardware: 1,
                }),
                dev: None,
            },
        )
    }

    async fn ask(path: &str, headers: &[(&str, &str)]) -> Reply {
        testing::get(server(), path, headers).await
    }

    const BOTH: [&str; 2] = ["/fw/manifest", "/fw/image"];

    #[tokio::test]
    async fn a_unit_with_a_row_is_offered_firmware() {
        // What released firmware sends: it has never heard of the header.
        let released = [
            ("X-Fw-Version", "2026.12.21-9c34c54"),
            ("X-Device-Id", WITH_ROW),
            ("X-Ota-Context", "check"),
        ];
        let manifest = ask("/fw/manifest", &released).await;
        assert_eq!(manifest.status, StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(&manifest.body).unwrap();
        assert_eq!(body["version"], "2026.12.22-a1b2c3d");
        assert_eq!(body["hardware"], 1);
        assert_eq!(body["size"], 9);

        let image = ask("/fw/image", &released).await;
        assert_eq!(image.status, StatusCode::OK);
        assert_eq!(image.body, b"the image");
    }

    #[tokio::test]
    async fn a_unit_with_no_row_and_no_word_of_its_own_is_offered_nothing() {
        let unknown = [
            ("X-Fw-Version", "2026.12.21-9c34c54"),
            ("X-Device-Id", WITHOUT_ROW),
            ("X-Ota-Context", "check"),
        ];
        for path in BOTH {
            // An ID with no row, no ID at all, and the firmware's own
            // placeholder for an ID it could not read.
            for headers in [&unknown[..], &[], &[("X-Device-Id", "unknown")]] {
                let reply = ask(path, headers).await;
                assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path} {headers:?}");
                assert_eq!(reply.error(), "fw_withheld", "{path} {headers:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_unit_that_says_it_is_described_is_offered_firmware_without_a_row() {
        for path in BOTH {
            for headers in [
                &[("X-Device-Id", WITHOUT_ROW), ("X-Hardware", "described")][..],
                // As a proxy or another client might case it.
                &[("x-device-id", WITHOUT_ROW), ("x-hardware", "described")],
                &[("X-HARDWARE", "described")],
            ] {
                let reply = ask(path, headers).await;
                assert_eq!(reply.status, StatusCode::OK, "{path} {headers:?}");
            }
        }
    }

    #[tokio::test]
    async fn the_header_is_named_and_valued_as_the_firmware_sends_it() {
        // The firmware sends these two constants; this server must be
        // reading the same header for the same value.
        let sent = [(gate::DESCRIBED_HEADER, gate::DESCRIBED_VALUE)];
        assert_eq!(ask("/fw/manifest", &sent).await.status, StatusCode::OK);
        assert_eq!(sent, [("X-Hardware", "described")]);

        for value in ["Described", "1", "true", "none", ""] {
            let reply = ask("/fw/manifest", &[("X-Hardware", value)]).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{value:?}");
            assert_eq!(reply.error(), "fw_withheld", "{value:?}");
        }
    }

    #[tokio::test]
    async fn the_key_is_asked_for_before_anything_is_said_about_a_row() {
        // With a key configured, a request without it learns nothing about
        // the table; with it, the table decides as before.
        let keyed = || {
            let mut state = server();
            state.config.fw_api_key = Some("the key".to_string());
            state
        };
        for device_id in [WITH_ROW, WITHOUT_ROW] {
            let reply = testing::get(keyed(), "/fw/manifest", &[("X-Device-Id", device_id)]).await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{device_id}");
        }
        let with_row = [("X-Api-Key", "the key"), ("X-Device-Id", WITH_ROW)];
        let reply = testing::get(keyed(), "/fw/manifest", &with_row).await;
        assert_eq!(reply.status, StatusCode::OK);
        let without_row = [("X-Api-Key", "the key"), ("X-Device-Id", WITHOUT_ROW)];
        let reply = testing::get(keyed(), "/fw/manifest", &without_row).await;
        assert_eq!(reply.error(), "fw_withheld");
    }

    #[tokio::test]
    async fn a_unit_that_is_offered_firmware_still_hears_when_none_is_published() {
        for path in BOTH {
            let reply = ask(&format!("{path}?channel=dev"), &[("X-Device-Id", WITH_ROW)]).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
            assert_eq!(reply.error(), "fw_image_unavailable", "{path}");
        }
    }

    #[test]
    fn a_missing_image_makes_the_channel_absent() {
        let dir = std::env::temp_dir().join(format!("fw-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("image.bin"));
        assert!(FwImage::load(dir.to_str().unwrap()).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
