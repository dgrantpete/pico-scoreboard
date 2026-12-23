use axum::{
    Router,
    extract::{Path, State},
    http::HeaderMap,
    response::Response,
    routing::get,
};
use std::sync::Arc;
use tower_http::cors::{Any, CorsLayer};
use tracing_subscriber::{EnvFilter, fmt, prelude::*};
use utoipa::OpenApi;
use utoipa_scalar::{Scalar, Servable};

pub mod app_update;
pub mod auth;
pub mod basketball;
pub mod clock;
pub mod config;
pub mod error;
pub mod espn;
pub mod football;
pub mod fw_update;
pub mod hardware;
pub mod hockey;
pub mod logo;
pub mod mlb;
pub mod shared;
pub mod soccer;
pub mod team;
#[cfg(test)]
mod wire_corpus;

use config::AppConfig;
use error::AppError;
use espn::EspnClient;
use espn::league::AnyLeague;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Pico Scoreboard API",
        description = "API for the Pi Pico scoreboard display",
        version = "2.0.0",
        contact(name = "Pico Scoreboard"),
    ),
    paths(
        clock::time,
        team::get_team_logo,
        mlb::handler::list_games,
        mlb::handler::get_game,
        basketball::handler::list_games,
        basketball::handler::get_game,
        hockey::handler::list_games,
        hockey::handler::get_game,
        football::handler::list_games,
        football::handler::get_game,
        soccer::handler::list_games,
        soccer::handler::get_game,
        app_update::handler::get_app_manifest,
        app_update::handler::get_app_image,
        fw_update::handler::get_fw_manifest,
        fw_update::handler::get_fw_image,
        hardware::handler::get_hardware,
    ),
    components(schemas(
        clock::TimeResponse,
        app_update::AppManifest,
        fw_update::FwManifest,
        fw_update::handler::Channel,
        error::ErrorResponse,
        logo::LogoQuery,
        logo::OutputFormat,
        shared::game::GameListEntry,
        shared::game::GameState,
        shared::game::GameRow,
        shared::game::InningArrow,
        shared::game::Record,
        shared::game::LivePhase,
        shared::game::Side,
        shared::game::LastPlay,
        shared::team::TeamColors,
        shared::team::TeamState,
        mlb::MlbGame,
        mlb::MlbLiveGame,
        mlb::MlbPregameGame,
        mlb::MlbFinalGame,
        mlb::MlbPregameTeam,
        mlb::MlbFinalTeam,
        mlb::MlbWeather,
        mlb::MlbCount,
        mlb::MlbBases,
        mlb::MlbAtBat,
        mlb::MlbInning,
        mlb::InningHalf,
        basketball::BasketballGame,
        basketball::BasketballLiveGame,
        basketball::BasketballPregameGame,
        basketball::BasketballFinalGame,
        basketball::BasketballPregameTeam,
        basketball::BasketballFinalTeam,
        basketball::BasketballLedger,
        basketball::BasketballTeamLedger,
        basketball::BasketballRun,
        basketball::BasketballNewestScore,
        basketball::BasketballMake,
        basketball::BasketballLeaders,
        basketball::BasketballLeader,
        basketball::BasketballRecords,
        hockey::HockeyGame,
        hockey::HockeyLiveGame,
        hockey::HockeyPregameGame,
        hockey::HockeyFinalGame,
        hockey::HockeyPregameTeam,
        hockey::HockeyFinalTeam,
        hockey::HockeyRecord,
        hockey::HockeyShots,
        hockey::HockeyStrength,
        hockey::StrengthSituation,
        hockey::HockeyGoal,
        hockey::HockeyCoordinate,
        hockey::GoalTag,
        hockey::HockeyShootout,
        hockey::ShootoutAttempt,
        hockey::HockeyStars,
        hockey::HockeyStar,
        football::FootballGame,
        football::FootballLiveGame,
        football::FootballPregameGame,
        football::FootballFinalGame,
        football::FootballPregameTeam,
        football::FootballFinalTeam,
        football::FootballSituation,
        football::Timeouts,
        soccer::SoccerGame,
        soccer::SoccerLiveGame,
        soccer::SoccerPregameGame,
        soccer::SoccerFinalGame,
        soccer::SoccerPregameTeam,
        soccer::SoccerFinalTeam,
        soccer::SoccerFinalFlavor,
        soccer::LastEvent,
        soccer::EventKind,
        soccer::Commentary,
    )),
    modifiers(&SecurityAddon),
    tags(
        (name = "clock", description = "Time and timezone endpoint"),
        (name = "team", description = "Team logo endpoint"),
        (name = "mlb", description = "MLB live game data (ESPN-backed)"),
        (name = "basketball", description = "Basketball live game data (ESPN-backed)"),
        (name = "hockey", description = "NHL live game data (ESPN-backed)"),
        (name = "football", description = "Football live game data — NFL + NCAAF (ESPN-backed)"),
        (name = "soccer", description = "Soccer live game data (ESPN-backed)"),
        (name = "app", description = "The retired MicroPython firmware's OTA image + manifest; no unit uses it"),
        (name = "fw", description = "Rust firmware OTA image + manifest"),
        (name = "hw", description = "Hardware descriptions: what is wired to each unit"),
    )
)]
struct ApiDoc;

struct SecurityAddon;

impl utoipa::Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        if let Some(components) = openapi.components.as_mut() {
            components.add_security_scheme(
                "api_key",
                utoipa::openapi::security::SecurityScheme::ApiKey(
                    utoipa::openapi::security::ApiKey::Header(
                        utoipa::openapi::security::ApiKeyValue::with_description(
                            "X-Api-Key",
                            "API key for the OTA endpoints only — game data, logos, and /time are unauthenticated (the scoreboard polls them over plain HTTP). /fw/* (Rust firmware, fetched over plain HTTP) and /app/* (the retired MicroPython firmware, which no unit runs) use SEPARATE keys — APP_FW_API_KEY and APP_API_KEY — so that the Rust firmware's cleartext key opens nothing else. When a key is not configured on the server, authentication is disabled for its endpoints and this header is ignored.",
                        ),
                    ),
                ),
            );
        }
    }
}

/// Shared application state
pub struct AppState {
    pub espn_client: EspnClient,
    pub config: AppConfig,
    pub geoip_reader: Option<maxminddb::Reader<memmap2::Mmap>>,
    /// Current device app image for OTA (None when not published)
    pub app_image: Option<app_update::AppImage>,
    /// Rust firmware images, per channel (None per channel when not published)
    pub fw_images: fw_update::FwImages,
    /// Each unit's hardware description, by chip ID
    pub hardware: hardware::Table,
}

/// Initialize tracing, load config, build the router, and serve until shutdown.
pub async fn run() {
    // Initialize tracing with environment filter
    // Supports RUST_LOG patterns like:
    //   - "info" (default)
    //   - "info,espn::deserialize=debug" (show raw JSON on errors)
    //   - "debug" (verbose everything)
    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    // Use JSON format for production (Fly.io), human-readable for local dev
    let use_json = std::env::var("LOG_FORMAT")
        .map(|v| v == "json")
        .unwrap_or(false);

    if use_json {
        tracing_subscriber::registry()
            .with(env_filter)
            .with(fmt::layer().json())
            .init();
    } else {
        tracing_subscriber::registry()
            .with(env_filter)
            .with(fmt::layer())
            .init();
    }

    // Load configuration
    let config = AppConfig::load();

    if config.api_key.is_none() {
        tracing::warn!(
            "No API key configured - authentication is disabled for /app/*. \
             Set APP_API_KEY for production use."
        );
    } else {
        tracing::info!("API key authentication is enabled for /app/*");
    }

    if config.fw_api_key.is_none() {
        tracing::warn!(
            "No firmware API key configured - authentication is disabled for /fw/*. \
             Set APP_FW_API_KEY for production use."
        );
    } else {
        tracing::info!("API key authentication is enabled for /fw/*");
    }

    let bind_address = config.bind_address();

    // Create ESPN client with config
    let espn_client = EspnClient::new(&config.espn);

    // Load GeoIP database (optional — gracefully degrades if absent)
    let geoip_reader = match maxminddb::Reader::open_mmap(&config.geoip.mmdb_path) {
        Ok(reader) => {
            tracing::info!(path = %config.geoip.mmdb_path, "GeoIP database loaded");
            Some(reader)
        }
        Err(e) => {
            tracing::warn!(
                path = %config.geoip.mmdb_path,
                error = %e,
                "GeoIP database not available — /time will not include utc_offset"
            );
            None
        }
    };

    // Load the device app image for OTA (optional — endpoints 404 if absent)
    let app_image = app_update::AppImage::load(&config.app.image_path);
    // And the Rust firmware's, per channel, on the same terms.
    let fw_images = fw_update::FwImages::load(&config.fw.stable_dir, &config.fw.dev_dir);
    // The device table is compiled in; a row that is wrong is logged here and
    // left out, and never stops the server.
    let hardware = hardware::Table::load();

    // Create shared application state
    let app_state = Arc::new(AppState {
        espn_client,
        config,
        geoip_reader,
        app_image,
        fw_images,
        hardware,
    });

    // Build CORS layer
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    // Build router
    let app = routes()
        .merge(Scalar::with_url("/", ApiDoc::openapi()))
        .layer(cors)
        .with_state(app_state);

    // Run server
    let listener = tokio::net::TcpListener::bind(&bind_address).await.unwrap();
    tracing::info!("Server running on http://{}", bind_address);
    axum::serve(listener, app).await.unwrap();
}

/// Every route this server answers, on a router still waiting for its state.
///
/// Apart from [`run`] so that a test can put a request to the routes that are
/// served, and not to a copy of their paths.
fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/health", get(health))
        .route("/time", get(clock::time))
        .route(
            "/{sport}/{league}/teams/{abbrev}/logo",
            get(team::get_team_logo),
        )
        .route("/{sport}/{league}/games", get(games_list))
        .route("/{sport}/{league}/games/{game_id}", get(games_detail))
        .route("/app/manifest", get(app_update::get_app_manifest))
        .route("/app/image", get(app_update::get_app_image))
        .route("/fw/manifest", get(fw_update::get_fw_manifest))
        .route("/fw/image", get(fw_update::get_fw_image))
        .route("/hw/{device_id}", get(hardware::get_hardware))
}

async fn health() -> &'static str {
    "OK"
}

/// `GET /{sport}/{league}/games` — resolve the (sport, league) pair to a
/// concrete league and defer to that sport's list handler. An unknown pair is
/// the existing `InvalidLeague` 404. The concrete per-sport paths remain in the
/// OpenAPI doc (see the `#[utoipa::path]` handlers); this is only the router.
async fn games_list(
    State(state): State<Arc<AppState>>,
    Path((sport, league)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    match AnyLeague::from_path(&sport, &league)? {
        AnyLeague::Mlb => mlb::list_games(&state, &headers).await,
        AnyLeague::Basketball(league) => basketball::list_games(&state, league, &headers).await,
        AnyLeague::Nhl => hockey::list_games(&state, &headers).await,
        AnyLeague::Football(league) => football::list_games(&state, league, &headers).await,
        AnyLeague::Soccer(league) => soccer::list_games(&state, league, &headers).await,
    }
}

/// `GET /{sport}/{league}/games/{game_id}` — same dispatch as [`games_list`]
/// for the per-game detail.
async fn games_detail(
    State(state): State<Arc<AppState>>,
    Path((sport, league, game_id)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    match AnyLeague::from_path(&sport, &league)? {
        AnyLeague::Mlb => mlb::get_game(&state, &game_id, &headers).await,
        AnyLeague::Basketball(league) => {
            basketball::get_game(&state, league, &game_id, &headers).await
        }
        AnyLeague::Nhl => hockey::get_game(&state, &game_id, &headers).await,
        AnyLeague::Football(league) => football::get_game(&state, league, &game_id, &headers).await,
        AnyLeague::Soccer(league) => soccer::get_game(&state, league, &game_id, &headers).await,
    }
}

/// What a handler's test needs to ask the real routes a question.
#[cfg(test)]
pub(crate) mod testing {
    use std::sync::Arc;

    use axum::body::{Body, to_bytes};
    use axum::http::{HeaderMap, Request, StatusCode};
    use tower::ServiceExt;

    use crate::config::{
        AppConfig, AppUpdateConfig, EspnConfig, FwUpdateConfig, GeoipConfig, ServerConfig,
    };
    use crate::{AppState, EspnClient, fw_update, hardware};

    /// A server's state with nothing behind it but what the test hands in: no
    /// API keys, no GeoIP database, no MicroPython image, and an ESPN client
    /// that is never asked anything.
    pub fn state(hardware: hardware::Table, fw_images: fw_update::FwImages) -> AppState {
        let config = AppConfig {
            api_key: None,
            server: ServerConfig::default(),
            espn: EspnConfig::default(),
            geoip: GeoipConfig::default(),
            app: AppUpdateConfig::default(),
            fw_api_key: None,
            fw: FwUpdateConfig::default(),
        };
        AppState {
            espn_client: EspnClient::new(&config.espn),
            config,
            geoip_reader: None,
            app_image: None,
            fw_images,
            hardware,
        }
    }

    /// What came back from one request.
    pub struct Reply {
        pub status: StatusCode,
        pub headers: HeaderMap,
        pub body: Vec<u8>,
    }

    impl Reply {
        /// The `error` code of an error response.
        pub fn error(&self) -> String {
            let body: serde_json::Value =
                serde_json::from_slice(&self.body).expect("an error response is JSON");
            body["error"]
                .as_str()
                .expect("an error response has a code")
                .to_string()
        }
    }

    /// `GET path`, with the given headers, through the routes [`crate::run`]
    /// serves.
    pub async fn get(state: AppState, path: &str, headers: &[(&str, &str)]) -> Reply {
        let mut request = Request::get(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = crate::routes()
            .with_state(Arc::new(state))
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Reply {
            status,
            headers,
            body: body.to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R1 gate: utoipa 5 must produce a valid schema for the internally-tagged
    /// newtype-variant `MlbGame` enum. It does — as a `oneOf` whose arms
    /// `allOf`-compose each inner struct with a `state` enum discriminator
    /// (pregame/live/final). This asserts the doc serializes and the enum
    /// discriminator survives, so no soccer-style inlining fallback is needed.
    #[test]
    fn openapi_serializes_with_mlb_state_discriminator() {
        let doc = ApiDoc::openapi();
        let json = serde_json::to_string(&doc).expect("OpenAPI doc serializes");
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let mlb = &value["components"]["schemas"]["MlbGame"];
        let arms = mlb["oneOf"]
            .as_array()
            .expect("MlbGame is a oneOf over its states");
        assert_eq!(arms.len(), 3, "one arm per state");
        // Collect the `state` enum literal from each arm's allOf composition.
        let states: Vec<&str> = arms
            .iter()
            .filter_map(|arm| arm["allOf"][1]["properties"]["state"]["enum"][0].as_str())
            .collect();
        assert_eq!(states, ["pregame", "live", "final"]);
    }

    /// Football is a full sibling in the doc: `FootballGame` is the same
    /// three-state `oneOf` as the others, and its routes sit under their own
    /// tag. (The shared `LivePhase`/`Side`/`LastPlay` components are registered
    /// once from `shared::game`, so there is no per-sport enum shape to assert.)
    #[test]
    fn openapi_registers_football_as_a_sibling_sport() {
        let doc = ApiDoc::openapi();
        let json = serde_json::to_string(&doc).expect("OpenAPI doc serializes");
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();

        let arms = value["components"]["schemas"]["FootballGame"]["oneOf"]
            .as_array()
            .expect("FootballGame is a oneOf over its states");
        assert_eq!(arms.len(), 3, "one arm per state");
        let states: Vec<&str> = arms
            .iter()
            .filter_map(|arm| arm["allOf"][1]["properties"]["state"]["enum"][0].as_str())
            .collect();
        assert_eq!(states, ["pregame", "live", "final"]);

        // The football routes are present under their own tag.
        assert!(value["paths"]["/football/{league}/games"].is_object());
        assert!(value["paths"]["/football/{league}/games/{game_id}"].is_object());
    }

    /// Basketball's routes take the league like football's: one pair of
    /// `/basketball/{league}/…` paths serves the NBA and college alike.
    #[test]
    fn openapi_registers_basketball_by_league() {
        let doc = ApiDoc::openapi();
        let json = serde_json::to_string(&doc).expect("OpenAPI doc serializes");
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        for path in [
            "/basketball/{league}/games",
            "/basketball/{league}/games/{game_id}",
        ] {
            assert_eq!(
                value["paths"][path]["get"]["tags"][0], "basketball",
                "{path}"
            );
        }
        assert!(value["paths"]["/basketball/nba/games"].is_null());
    }

    /// Hockey is a full sibling in the doc too: `HockeyGame` is the same
    /// three-state `oneOf`, the internally tagged strength situation keeps its
    /// `kind` discriminator, and the routes sit under their own tag.
    #[test]
    fn openapi_registers_hockey_as_a_sibling_sport() {
        let doc = ApiDoc::openapi();
        let json = serde_json::to_string(&doc).expect("OpenAPI doc serializes");
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();

        let arms = value["components"]["schemas"]["HockeyGame"]["oneOf"]
            .as_array()
            .expect("HockeyGame is a oneOf over its states");
        let states: Vec<&str> = arms
            .iter()
            .filter_map(|arm| arm["allOf"][1]["properties"]["state"]["enum"][0].as_str())
            .collect();
        assert_eq!(states, ["pregame", "live", "final"]);

        let situations = value["components"]["schemas"]["StrengthSituation"]["oneOf"]
            .as_array()
            .expect("StrengthSituation is a oneOf over its kinds");
        let kinds: Vec<&str> = situations
            .iter()
            .filter_map(|arm| arm["properties"]["kind"]["enum"][0].as_str())
            .collect();
        assert_eq!(kinds, ["even", "power_play", "matched", "empty_net"]);

        assert_eq!(
            value["paths"]["/hockey/nhl/games"]["get"]["tags"][0],
            "hockey"
        );
        assert!(value["paths"]["/hockey/nhl/games/{game_id}"].is_object());
    }

    /// The generic games routes share the `/{sport}/{league}/...` prefix with
    /// the logo route and sit beside the static `/health`, `/time`, `/app/*`
    /// and `/fw/*` routes and the two-segment `/hw/{device_id}`. matchit
    /// conflicts panic at registration, so building the router is the proof
    /// that they coexist. It is the router `run()` serves, not a copy of its
    /// paths.
    #[test]
    fn generic_games_routes_register_without_conflict() {
        let _router: Router<Arc<AppState>> = routes();
    }

    /// `/hw/{device_id}` is in the doc under its own tag and asks for no key
    /// (`hardware`'s module docs say why), and the manifest's schema has the
    /// key that came with it.
    #[test]
    fn openapi_registers_the_hardware_route() {
        let doc = ApiDoc::openapi();
        let json = serde_json::to_string(&doc).expect("OpenAPI doc serializes");
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let route = &value["paths"]["/hw/{device_id}"]["get"];
        assert_eq!(route["tags"][0], "hw");
        assert!(route["responses"]["200"].is_object());
        assert!(route["responses"]["404"].is_object());
        assert!(route["security"].is_null(), "{route}");
        assert_eq!(
            value["components"]["schemas"]["FwManifest"]["properties"]["hardware"]["type"],
            "integer"
        );
    }
}
