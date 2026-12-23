//! Golden frames: every committed wire fixture and every static screen, rendered
//! through the whole Rust stack and compared byte for byte against a committed
//! frame.
//!
//! ```text
//! backend/testdata/wire/**.bin
//!   └─ scoreboard-wire → scoreboard-model Store → scoreboard-render → hub75 sim
//! ```
//!
//! # Where the goldens came from
//!
//! Phase 2's acceptance test pinned these frames to the MicroPython firmware:
//! the original goldens were MicroPython's own output, and the Rust stack
//! matched all 180 byte for byte (`firmware-rs/PARITY.md` keeps that verdict).
//! The port proven, the baseline moved: since 2026-10-01 the goldens are the
//! Rust renderer's own, the MicroPython firmware is frozen on the gift fleet,
//! and a deliberate visual change is made in Rust alone and re-blessed here.
//!
//! Since 2026-11-08 the frames are RGB888, three bytes a pixel, as the drawing
//! surface is (BACKLOG 115). They were re-blessed once for that, against an
//! oracle rather than by eye: every frame, truncated back to RGB565, matched
//! its RGB565 golden exactly once the three blends that are *meant* to change
//! — `scale`, `mix` and the toast's `dim` — were swapped for RGB565-emulating
//! twins; with the real ones, the frames that differ are exactly the ones those
//! three draw into (PARITY.md has the counts). The frames stay raw: git stores
//! every blob deflated, so the repository pays the compressed size either way,
//! and a raw frame needs no decoder in the test.
//!
//! # Reading a failure, and re-blessing
//!
//! A mismatch writes `expected | actual | diff` panels to
//! `target/frame-diffs/<case>__t<ms>.png` and reports the differing-pixel
//! count and bounding box. If the change is not intended, it is a bug. If it
//! is, look at every panel, then re-bless and commit the frames with the
//! change that moved them:
//!
//! ```text
//! SCOREBOARD_BLESS_FRAMES=1 cargo test -p scoreboard-render --test golden_frames
//! ```
//!
//! The manifest beside the frames — fixtures, crest slots, time points, palette,
//! scroll speed — is hand-maintained input; the frames are the only output.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use hub75::display::{FrameBytes, Hub75Display};
use hub75::geometry::{HEIGHT, RGB888_FRAME_BYTES, WIDTH};
use hub75::sim::SimulatorSink;
use scoreboard_model::snapshot::{InningArrow, LogoRef, MenuMark, SlatePhase, SlateState};
use scoreboard_model::{
    LeagueId, LocalClock, Logos as CommitLogos, MenuRowInput, Millis, Mode, Rgb888, SetupReason,
    SlateInput, SlateRowInput, Sport, Store, ToastKind, UiColors, WireFeed,
};
use scoreboard_render::blit::Canvas;
use scoreboard_render::frame;
use scoreboard_render::game::{LOGO_BYTES, LogoSlot, Logos, Scene};
use scoreboard_render::geometry::RenderSettings;
use scoreboard_render::prepared::PreparedView;
use scoreboard_render::time::{FrameElapsed, WallMs};
use scoreboard_wire::TeamColors;

mod png;

const PIXELS: usize = WIDTH * HEIGHT;

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn repo_root() -> PathBuf {
    crate_dir().join("..").join("..")
}

// -- The manifest -------------------------------------------------------------

/// One fixture, as the manifest names it.
struct GameCase {
    name: String,
    sport: Sport,
    slug: String,
    fixture: String,
    away_slot: u8,
    home_slot: u8,
}

/// Everything both stacks were pinned to. Read rather than restated: the
/// palette and the scroll speed are the firmware's own defaults, and a change
/// to either moves both sides together.
struct Manifest {
    commit_ms: Millis,
    now_epoch_s: u32,
    utc_offset_s: i32,
    time_points: Vec<Millis>,
    colors: UiColors,
    settings: RenderSettings,
    logo_slots: usize,
    games: Vec<GameCase>,
    /// Hand-published screens: the name [`publish_screen`] dispatches on, and
    /// the fixture published underneath it (`None` for a bare screen).
    screens: Vec<(String, Option<String>)>,
}

fn sport_from(name: &str) -> Sport {
    match name {
        "mlb" => Sport::Mlb,
        "basketball" => Sport::Basketball,
        "hockey" => Sport::Hockey,
        "football" => Sport::Football,
        "soccer" => Sport::Soccer,
        other => panic!("manifest names an unknown sport: {other}"),
    }
}

fn parse_manifest(text: &str) -> Manifest {
    let mut commit_ms = None;
    let mut now_epoch_s = None;
    let mut utc_offset_s = None;
    let mut time_points = Vec::new();
    let mut colors = UiColors::new();
    let mut settings = RenderSettings::new();
    let mut logo_slots = 0usize;
    let mut games = Vec::new();
    let mut screens = Vec::new();

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut field = line.split_whitespace();
        let key = field.next().expect("non-empty line has a key");
        let mut next = || {
            field
                .next()
                .unwrap_or_else(|| panic!("short record: {line}"))
        };
        match key {
            "version" => assert_eq!(next(), "1", "unsupported manifest version"),
            "commit_ms" => commit_ms = Some(next().parse().expect("commit_ms")),
            "now_epoch_s" => now_epoch_s = Some(next().parse().expect("now_epoch_s")),
            "utc_offset_s" => utc_offset_s = Some(next().parse().expect("utc_offset_s")),
            "time_points" => {
                time_points = field.map(|t| t.parse().expect("time point")).collect();
            }
            "color" => {
                let which = next().to_string();
                let red = next().parse().expect("red");
                let green = next().parse().expect("green");
                let blue = next().parse().expect("blue");
                let value = Rgb888::new(red, green, blue);
                match which.as_str() {
                    "primary" => colors.primary = value,
                    "secondary" => colors.secondary = value,
                    "accent" => colors.accent = value,
                    "clock_normal" => colors.clock_normal = value,
                    "clock_warning" => colors.clock_warning = value,
                    other => panic!("manifest names an unknown color: {other}"),
                }
            }
            "scroll_px_per_sec" => {
                let requested: i32 = next().parse().expect("scroll speed");
                assert_eq!(
                    settings.set_scroll_speed(requested),
                    requested,
                    "the Rust scroll ladder rejected the speed screen_geometry runs at"
                );
            }
            "logo_slots" => logo_slots = next().parse().expect("logo_slots"),
            "game" => games.push(GameCase {
                name: next().to_string(),
                sport: sport_from(next()),
                slug: next().to_string(),
                fixture: next().to_string(),
                away_slot: next().parse().expect("away slot"),
                home_slot: next().parse().expect("home slot"),
            }),
            "screen" => {
                let name = next().to_string();
                let base = next();
                screens.push((name, (base != "-").then(|| base.to_string())));
            }
            other => panic!("unknown manifest record: {other}"),
        }
    }

    assert!(!games.is_empty(), "the manifest lists no fixtures");
    assert!(!time_points.is_empty(), "the manifest lists no time points");
    Manifest {
        commit_ms: commit_ms.expect("manifest carries commit_ms"),
        now_epoch_s: now_epoch_s.expect("manifest carries now_epoch_s"),
        utc_offset_s: utc_offset_s.expect("manifest carries utc_offset_s"),
        time_points,
        colors,
        settings,
        logo_slots,
        games,
        screens,
    }
}

// -- Rendering ----------------------------------------------------------------

/// The crest pool, split back out of the flat blob the generator dumped.
fn load_logo_pool(path: &Path, expected: usize) -> Vec<LogoSlot> {
    let blob = std::fs::read(path).expect("the crest pool is committed beside the manifest");
    assert_eq!(
        blob.len(),
        expected * LOGO_BYTES,
        "crest pool is {} bytes, expected {expected} slots of {LOGO_BYTES}",
        blob.len()
    );
    blob.as_chunks::<LOGO_BYTES>().0.to_vec()
}

/// Read one fixture's payload off disk.
fn payload_of(case: &GameCase) -> Vec<u8> {
    std::fs::read(repo_root().join(&case.fixture))
        .unwrap_or_else(|error| panic!("{}: {error}", case.fixture))
}

/// Publish one fixture into `store`, through the same two calls the poller
/// makes: decode, then commit.
fn commit_case(store: &mut Store, manifest: &Manifest, case: &GameCase) {
    let payload = payload_of(case);
    let league = LeagueId::from_slug(case.sport, &case.slug);
    let detail = WireFeed
        .detail(case.sport, &payload)
        .unwrap_or_else(|error| panic!("{}: wire decode failed: {error:?}", case.name));

    store.commit_detail(
        &league,
        &detail,
        CommitLogos {
            away: Some(LogoRef(case.away_slot)),
            home: Some(LogoRef(case.home_slot)),
        },
        manifest.commit_ms,
        LocalClock {
            now_epoch_s: manifest.now_epoch_s,
            utc_offset_s: Some(manifest.utc_offset_s),
        },
    );
}

/// The league menu's published window, including the over-long highlighted
/// label that forces the marquee to move.
const MENU_LABELS: [&str; 5] = ["MLB", "NBA", "NFL", "ENG.CHAMPIONSHIP", "LIGA MX"];
const MENU_CHECKED: [bool; 5] = [true, true, false, true, false];
const MENU_HIGHLIGHT: i8 = 3;
const MENU_THUMB_Y: i8 = 1;
const MENU_THUMB_H: u8 = 25;

/// Publish the screen `name` stands for.
///
/// These are the cases no wire payload reaches. The manifest names every one,
/// and this panics on a name it does not know rather than skip it, so a case
/// cannot silently drop out of the run.
fn publish_screen(store: &mut Store, name: &str, now_ms: Millis, clock: LocalClock) {
    if name.starts_with("slate_") {
        publish_slate(store, name, now_ms, clock);
        return;
    }
    match name {
        "idle" => store.set_mode(Mode::Idle),
        "no_games" => store.set_mode(Mode::NoGames),
        "startup" => store.set_startup_step(2, 5, "Connecting WiFi", "HOME-NET-5G", 2, 4),
        "error" => store.set_error("NO WIFI", &["Check credentials", "in the web UI"]),
        "updating_progress" => store.set_updating_progress(42, "1.4.2"),
        "updating_countdown" => store.set_updating_countdown(3),
        "setup_no_config" => store.set_setup_mode(SetupReason::NoConfig, "", "", ""),
        "setup_bad_auth" => store.set_setup_mode(SetupReason::BadAuth, "", "", "HOME-NET-5G"),
        // The overlays draw over whatever the manifest names as their base,
        // which the caller has already committed.
        "toast_lock" => store.set_toast(ToastKind::Lock, true, now_ms),
        "toast_spinner" => store.set_toast(ToastKind::Spinner, true, now_ms),
        "menu" => {
            store.set_mode(Mode::Idle);
            let rows: Vec<MenuRowInput<'_>> = MENU_LABELS
                .iter()
                .zip(MENU_CHECKED)
                .enumerate()
                .map(|(index, (label, checked))| MenuRowInput {
                    label,
                    mark: MenuMark::Checkbox(checked),
                    source: index as u8,
                })
                .collect();
            store.set_menu(&rows, MENU_HIGHLIGHT, MENU_THUMB_Y, MENU_THUMB_H, now_ms);
        }
        // The menu as a knob opens it: a brightness row, which has a number
        // and no checkbox, above the first four leagues, with the cursor on
        // the row under it so both a highlighted and a plain label are in the
        // frame.
        "menu_knob" => publish_knob_menu(store, 75, false, 1, now_ms),
        // The same menu with the knob handed to the brightness row: the
        // cursor is on it, and its bar has moved onto the number, which is
        // the default 100 and so the widest it gets.
        "menu_knob_adjusting" => publish_knob_menu(store, 100, true, 0, now_ms),
        other => panic!(
            "the manifest names the static screen {other:?}, which this test \
             does not know how to publish — add it here"
        ),
    }
}

/// Publish the menu a knob opens, scrolled to the top: the brightness row at
/// `brightness`, being adjusted or not, and the first four leagues.
fn publish_knob_menu(
    store: &mut Store,
    brightness: u8,
    adjusting: bool,
    highlight: i8,
    now_ms: Millis,
) {
    store.set_mode(Mode::Idle);
    let mut rows = vec![MenuRowInput {
        label: "BRIGHTNESS",
        mark: MenuMark::Value {
            value: brightness,
            adjusting,
        },
        source: 10,
    }];
    rows.extend(
        ["MLB", "NBA", "NCAA BASKETBALL", "NHL"]
            .iter()
            .zip([true, false, true, true])
            .enumerate()
            .map(|(index, (label, checked))| MenuRowInput {
                label,
                mark: MenuMark::Checkbox(checked),
                source: index as u8,
            }),
    );
    // Eleven rows scrolled to the top: `thumb::compute(11, 0)`.
    store.set_menu(&rows, highlight, 1, 22, now_ms);
}

// -- The list of games --------------------------------------------------------

/// Invented games. The team colours are near ESPN's, the primary and the
/// alternate each, and go through the board's own colour rule.
type Team = (&'static str, u32, u32);

const BOS: Team = ("BOS", 0x007A33, 0xFFFFFF);
const NY: Team = ("NY", 0x006BB6, 0xF58426);
const LAL: Team = ("LAL", 0x552583, 0xFDB927);
const DEN: Team = ("DEN", 0x0E2240, 0xFEC524);
const SA: Team = ("SA", 0x000000, 0xC4CED4);
const OKC: Team = ("OKC", 0x007AC1, 0xEF3B24);
const MIL: Team = ("MIL", 0x00471B, 0xEEE1C6);
const CHI: Team = ("CHI", 0xCE1141, 0x000000);
const UTAH: Team = ("UTAH", 0x4E008E, 0x79A3DC);
const SAC: Team = ("SAC", 0x5A2D81, 0x6A7A82);
const NYR: Team = ("NYR", 0x0038A8, 0xCE1126);
const TOR: Team = ("TOR", 0x003E7F, 0xFFFFFF);
const MTL: Team = ("MTL", 0xAF1E2D, 0x192168);
const WPG: Team = ("WPG", 0x004C97, 0xAC162C);
const GB: Team = ("GB", 0x204E32, 0xFFB612);
const PHI: Team = ("PHI", 0x06424D, 0x000000);
const MARQ: Team = ("MARQ", 0x003366, 0xFFCC00);
const CONN: Team = ("CONN", 0x0C2340, 0xF1F2F3);
const MNUFC: Team = ("MNUFC", 0x8CD2F4, 0x231F20);
const RSL: Team = ("RSL", 0xA32035, 0xDAA900);

fn slate_row(
    away: Team,
    home: Team,
    scores: [u16; 2],
    state: SlateState,
    status: &'static str,
) -> SlateRowInput<'static> {
    let colors = |(_, primary, alternate): Team| {
        let color = Rgb888::from(TeamColors { primary, alternate });
        [color.red(), color.green(), color.blue()]
    };
    SlateRowInput {
        abbreviations: [away.0, home.0],
        scores,
        colors: [colors(away), colors(home)],
        start: 0,
        status,
        state,
    }
}

fn playing(
    away: Team,
    home: Team,
    scores: [u16; 2],
    status: &'static str,
) -> SlateRowInput<'static> {
    slate_row(
        away,
        home,
        scores,
        SlateState::Playing { arrow: None },
        status,
    )
}

fn batting(
    away: Team,
    home: Team,
    scores: [u16; 2],
    arrow: Option<InningArrow>,
    status: &'static str,
) -> SlateRowInput<'static> {
    slate_row(away, home, scores, SlateState::Playing { arrow }, status)
}

fn stopped(
    away: Team,
    home: Team,
    scores: [u16; 2],
    status: &'static str,
) -> SlateRowInput<'static> {
    slate_row(away, home, scores, SlateState::Stopped, status)
}

fn finished(
    away: Team,
    home: Team,
    scores: [u16; 2],
    status: &'static str,
) -> SlateRowInput<'static> {
    slate_row(away, home, scores, SlateState::Final, status)
}

/// A game starting `minutes` after the manifest's now, which is 7:00 PM on a
/// Saturday.
fn upcoming(clock: LocalClock, away: Team, home: Team, minutes: u32) -> SlateRowInput<'static> {
    SlateRowInput {
        start: clock.now_epoch_s + minutes * 60,
        ..slate_row(away, home, [0, 0], SlateState::Upcoming, "")
    }
}

/// Publish one of the list's cases, over a board that is otherwise idle.
fn publish_slate(store: &mut Store, name: &str, now_ms: Millis, mut clock: LocalClock) {
    let evening = [
        playing(BOS, NY, [78, 74], "Q3"),
        stopped(LAL, DEN, [51, 58], "HALF"),
        playing(NYR, TOR, [2, 2], "3RD"),
        upcoming(clock, MIL, CHI, 60),
        finished(MTL, WPG, [3, 2], "F/SO"),
        finished(GB, PHI, [17, 20], "FINAL"),
    ];
    let afternoon = [
        upcoming(clock, BOS, NY, 0),
        upcoming(clock, SA, OKC, 30),
        upcoming(clock, MIL, CHI, 60),
        upcoming(clock, UTAH, SAC, 180),
        upcoming(clock, NYR, TOR, 210),
        upcoming(clock, GB, PHI, 24 * 60),
    ];
    let resting = |rows, cursor| SlateInput {
        rows,
        cursor: Some(cursor),
        phase: SlatePhase::Resting,
        scroll: 0,
        total: 6,
    };
    let baseball;
    let widest;
    let input = match name {
        "slate_mixed" => resting(&evening, 1),
        // The frame drains through the first second, in the middle of a
        // longer list.
        "slate_dwell" => SlateInput {
            phase: SlatePhase::Dwelling {
                since: now_ms - 600,
            },
            scroll: 6,
            total: 32,
            ..resting(&evening, 4)
        },
        "slate_end" => SlateInput {
            scroll: 26,
            total: 32,
            ..resting(&evening, 5)
        },
        // Nothing in play: the frame rests on the third game, and is half way
        // to the fourth at the second time point.
        "slate_idle_move" => SlateInput {
            phase: SlatePhase::Moving {
                from: Some(2),
                at: now_ms + 1_375,
            },
            scroll: 1,
            total: 12,
            ..resting(&afternoon, 3)
        },
        "slate_no_offset" => {
            clock.utc_offset_s = None;
            resting(&afternoon, 0)
        }
        "slate_short_day" => SlateInput {
            total: 3,
            ..resting(&evening[..3], 1)
        },
        "slate_loading" => SlateInput {
            phase: SlatePhase::Loading { since: now_ms },
            scroll: 0,
            total: 32,
            ..resting(&evening, 2)
        },
        "slate_widest" => {
            widest = [
                finished(MARQ, CONN, [101, 104], "F/2OT"),
                playing(UTAH, SAC, [118, 121], "OT"),
                finished(MNUFC, MNUFC, [10, 9], "AET"),
                finished(MNUFC, MNUFC, [100, 100], "F/2OT"),
                upcoming(clock, MNUFC, MNUFC, 210),
                playing(MARQ, UTAH, [188, 188], "2OT"),
            ];
            SlateInput {
                total: 48,
                ..resting(&widest, 0)
            }
        }
        "slate_baseball" => {
            baseball = [
                batting(BOS, NY, [4, 3], Some(InningArrow::Up), "7"),
                batting(CHI, MIL, [11, 0], Some(InningArrow::Down), "10"),
                batting(DEN, SA, [2, 2], None, "5"),
                finished(TOR, PHI, [5, 6], "F/10"),
                slate_row(OKC, UTAH, [0, 0], SlateState::CalledOff, "PPD"),
                // Two soccer teams, level.
                finished(RSL, MNUFC, [1, 1], "FT"),
            ];
            resting(&baseball, 1)
        }
        other => panic!("the manifest names an unknown list case: {other:?}"),
    };
    store.set_slate(input, clock);
}

/// One frame, `offset` ms after the commit.
///
/// Both frame rails carry `offset` and the wall clock carries
/// `commit_ms + offset` — the values `FrameRail::advance_and_latch` produces
/// under ideal pacing after a commit that changed the view identity, and
/// exactly what the generator fed `render_frame`.
fn render_frame(
    manifest: &Manifest,
    store: &Store,
    prepared: &PreparedView,
    pool: &[LogoSlot],
    offset: Millis,
) -> Vec<u8> {
    let scene = Scene {
        snapshot: store.snapshot(),
        prepared,
        settings: &manifest.settings,
        logos: Logos::new(pool),
        now: WallMs(manifest.commit_ms + offset),
        view: FrameElapsed(offset),
        play: FrameElapsed(offset),
    };
    let mut buffer: Box<FrameBytes> = Box::new([0; RGB888_FRAME_BYTES]);
    let mut display = Hub75Display::new(&mut buffer, SimulatorSink::new());
    {
        let mut canvas = Canvas::new(display.buffer_mut(), WIDTH as i32, HEIGHT as i32);
        frame::render(&mut canvas, &scene);
    }
    display.show();
    display.sink_mut().front().to_vec()
}

// -- Comparison ---------------------------------------------------------------

/// One pixel as `[r, g, b]`.
fn pixel(frame: &[u8], index: usize) -> [u8; 3] {
    [frame[index * 3], frame[index * 3 + 1], frame[index * 3 + 2]]
}

/// One pixel as `0xRRGGBB`, for reports.
fn hex(pixel: [u8; 3]) -> u32 {
    u32::from_be_bytes([0, pixel[0], pixel[1], pixel[2]])
}

/// What the two frames disagree about.
struct Diff {
    /// Indices of every differing pixel.
    indices: Vec<usize>,
    /// `(x0, y0, x1, y1)`, inclusive.
    bounds: (usize, usize, usize, usize),
    /// Each distinct `(golden, actual)` pair and how often it occurs.
    pairs: BTreeMap<(u32, u32), usize>,
}

fn compare(expected: &[u8], actual: &[u8]) -> Option<Diff> {
    let mut indices = Vec::new();
    let mut pairs: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    for index in 0..PIXELS {
        let (want, got) = (pixel(expected, index), pixel(actual, index));
        if want != got {
            indices.push(index);
            *pairs.entry((hex(want), hex(got))).or_default() += 1;
        }
    }
    if indices.is_empty() {
        return None;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (WIDTH, HEIGHT, 0, 0);
    for &index in &indices {
        let (x, y) = (index % WIDTH, index / WIDTH);
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    Some(Diff {
        indices,
        bounds: (x0, y0, x1, y1),
        pairs,
    })
}

// -- Diff artifacts -----------------------------------------------------------

const DIFF_SCALE: usize = 4;
const GUTTER: usize = 4;

/// `expected | actual | diff` panels, upscaled, into one PNG.
///
/// The diff panel paints matching pixels dark and differing ones red, so where
/// the disagreement is reads at a glance before any pixel values are inspected.
fn write_panels(path: &Path, expected: &[u8], actual: &[u8], diff: &Diff) {
    let panel = WIDTH * DIFF_SCALE;
    let width = panel * 3 + GUTTER * 2;
    let height = HEIGHT * DIFF_SCALE;
    let mut rgb = vec![0u8; width * height * 3];

    let mut differing = vec![false; PIXELS];
    for &index in &diff.indices {
        differing[index] = true;
    }

    for y in 0..height {
        let source_y = y / DIFF_SCALE;
        for x in 0..width {
            let (panel_index, panel_x) = if x < panel {
                (0, x)
            } else if x < panel + GUTTER {
                (usize::MAX, 0)
            } else if x < panel * 2 + GUTTER {
                (1, x - panel - GUTTER)
            } else if x < panel * 2 + GUTTER * 2 {
                (usize::MAX, 0)
            } else {
                (2, x - panel * 2 - GUTTER * 2)
            };
            let out = (y * width + x) * 3;
            if panel_index == usize::MAX {
                rgb[out..out + 3].copy_from_slice(&[0x40, 0x40, 0x40]);
                continue;
            }
            let index = source_y * WIDTH + panel_x / DIFF_SCALE;
            let color = match panel_index {
                0 => pixel(expected, index),
                1 => pixel(actual, index),
                _ if differing[index] => [0xFF, 0x30, 0x30],
                _ => [0x10, 0x10, 0x10],
            };
            rgb[out..out + 3].copy_from_slice(&color);
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    png::write_rgb(path, width, height, &rgb).expect("diff PNG written");
}

// -- The tests ----------------------------------------------------------------

/// Pixels lit on the panel's outer ring — row 0, row 63, column 0, column 127.
///
/// The owner's edge rule (BACKLOG 56): those LEDs are unreliable, so nothing
/// draws there. Checked on every frame of the corpus, so a new screen cannot
/// quietly put a crest, a rule or a scrolling line on the ring.
fn border_lit(frame: &[u8]) -> Vec<(usize, usize)> {
    (0..PIXELS)
        .map(|index| (index % WIDTH, index / WIDTH))
        .filter(|&(x, y)| x == 0 || y == 0 || x == WIDTH - 1 || y == HEIGHT - 1)
        .filter(|&(x, y)| pixel(frame, y * WIDTH + x) != [0, 0, 0])
        .collect()
}

// -- The test -----------------------------------------------------------------

/// Set to re-bless: every frame is written instead of compared.
const BLESS_VAR: &str = "SCOREBOARD_BLESS_FRAMES";

#[test]
fn every_case_renders_its_golden_frame() {
    let goldens = crate_dir().join("tests").join("golden_frames");
    let manifest_path = goldens.join("manifest.txt");
    let text = std::fs::read_to_string(&manifest_path)
        .unwrap_or_else(|error| panic!("{}: {error}", manifest_path.display()));
    let manifest = parse_manifest(&text);
    let pool = load_logo_pool(&goldens.join("logos.rgb565"), manifest.logo_slots);
    let diff_dir = repo_root().join("target").join("frame-diffs");
    let bless = std::env::var_os(BLESS_VAR).is_some();

    let mut report = String::new();
    let mut failures = Vec::new();
    let mut border = Vec::new();
    let (mut matched, mut blessed) = (0usize, 0usize);

    // Every case as `(name, published state)`: the wire fixtures first, then
    // the hand-published screens, so both walk the same comparison.
    let mut published: Vec<(&str, Store)> = Vec::new();
    for case in &manifest.games {
        let mut store = Store::new();
        store.set_ui_colors(manifest.colors);
        commit_case(&mut store, &manifest, case);
        published.push((&case.name, store));
    }
    for (name, base) in &manifest.screens {
        let mut store = Store::new();
        store.set_ui_colors(manifest.colors);
        if let Some(base) = base {
            let case = manifest
                .games
                .iter()
                .find(|case| &case.name == base)
                .unwrap_or_else(|| panic!("{name}: base fixture {base:?} is not in the corpus"));
            commit_case(&mut store, &manifest, case);
        }
        let clock = LocalClock {
            now_epoch_s: manifest.now_epoch_s,
            utc_offset_s: Some(manifest.utc_offset_s),
        };
        publish_screen(&mut store, name, manifest.commit_ms, clock);
        published.push((name, store));
    }

    // How many cases actually look different at different time points. Printed
    // rather than asserted case by case, because which screens animate is a
    // property of the fixtures; a corpus where *nothing* moved would mean the
    // time pinning had collapsed, and every scroll, cycle and pulse was going
    // unchecked while the run still read as green.
    let mut animated = 0usize;

    for (name, store) in &published {
        let mut prepared = PreparedView::new();
        prepared.sync(store.snapshot(), &manifest.settings);
        let mut rendered_first: Option<Vec<u8>> = None;
        let mut varies = false;

        for &offset in &manifest.time_points {
            let label = format!("{name}__t{offset}");
            let golden = goldens.join("frames").join(format!("{label}.bin"));
            let actual = render_frame(&manifest, store, &prepared, &pool, offset);
            let lit = border_lit(&actual);
            if !lit.is_empty() {
                border.push(format!(
                    "{label}: {} px, e.g. {:?}",
                    lit.len(),
                    &lit[..lit.len().min(4)]
                ));
            }
            match &rendered_first {
                None => rendered_first = Some(actual.clone()),
                Some(first) => varies |= *first != actual,
            }

            if bless {
                std::fs::write(&golden, &actual)
                    .unwrap_or_else(|error| panic!("{}: {error}", golden.display()));
                blessed += 1;
                continue;
            }

            let expected = std::fs::read(&golden).unwrap_or_else(|error| {
                panic!(
                    "{}: {error}\nA new case needs its frames blessed: {BLESS_VAR}=1",
                    golden.display()
                )
            });
            assert_eq!(
                expected.len(),
                RGB888_FRAME_BYTES,
                "{label}: golden is not a frame"
            );
            let Some(diff) = compare(&expected, &actual) else {
                matched += 1;
                let _ = writeln!(report, "  {label:<52} MATCH");
                continue;
            };

            let (x0, y0, x1, y1) = diff.bounds;
            let artifact = diff_dir.join(format!("{label}.png"));
            write_panels(&artifact, &expected, &actual, &diff);
            let _ = writeln!(
                report,
                "  {:<52} FAIL  {} px, box ({x0},{y0})-({x1},{y1}), {} value pair(s)",
                label,
                diff.indices.len(),
                diff.pairs.len()
            );
            let pairs = diff
                .pairs
                .iter()
                .take(8)
                .map(|(&(want, got), n)| format!("{want:#08x}->{got:#08x} x{n}"))
                .collect::<Vec<_>>()
                .join(", ");
            failures.push(format!(
                "{label}: {} px differ, box ({x0},{y0})-({x1},{y1})\n    \
                 golden->actual: {pairs}\n    artifact: {}",
                diff.indices.len(),
                artifact.display()
            ));
        }
        animated += usize::from(varies);
    }

    println!(
        "\n{} wire fixtures + {} static screens x {} time points\n{report}\n\
         {matched} MATCH, {} FAIL, {blessed} BLESSED \
         ({animated} of {} cases move between time points)\n",
        manifest.games.len(),
        manifest.screens.len(),
        manifest.time_points.len(),
        failures.len(),
        published.len(),
    );
    assert!(
        animated > 0,
        "no case looked different at any two time points — the time pinning has \
         collapsed and every scroll, cycle and pulse is going unchecked"
    );
    assert!(
        border.is_empty(),
        "
{} frame(s) light the panel's 1 px border (BACKLOG 56):
  {}
",
        border.len(),
        border.join(
            "
  "
        )
    );
    assert!(
        failures.is_empty(),
        "\n{} frame(s) differ from their goldens:\n\n{}\n\n\
         If the change is unintended, it is a bug. If it is intended, review \
         every panel above, then re-bless with {BLESS_VAR}=1 and commit the \
         frames with the change.\n",
        failures.len(),
        failures.join("\n\n")
    );
}
