//! Host tests. Split into the semantics ports (the rules this crate exists to
//! preserve) and the corpus sweep (every committed wire golden, decoded and
//! built, with the bounds checked against what the fixtures actually contain).

use std::collections::BTreeMap;
use std::path::Path;
use std::string::{String, ToString};
use std::vec::Vec;
use std::{format, vec};

use scoreboard_wire::{GameState, basketball, football, mlb, soccer};

use crate::color::Rgb888;
use crate::feed::{GameDetail, LeagueId, ListSink, Sport, WireFeed};
use crate::prefetch::{Step, WarmIndex};
use crate::slate::{Settled, Slate};
use crate::snapshot::{self, MenuMark, Mode, ScoreboardSnapshot, SetupReason, ToastKind};
use crate::sports::{LinescoreFinal, LocalClock, PregameInput};
use crate::store::{Logos, MenuRowInput, StartupExit, Store};
use crate::text::{self, Text};

// =========================================================================
// Corpus fixtures
// =========================================================================

/// The committed wire goldens: `backend/testdata/wire/**.bin`, keyed by the
/// `{sport}[/{league}]/{fixture}` name the backend's harness uses.
fn corpus() -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("read {dir:?}: {e}"))
            .map(|entry| entry.expect("readable dir entry").path())
            .collect();
        entries.sort();
        for path in entries {
            let name = path.file_name().unwrap().to_str().unwrap().to_string();
            if path.is_dir() {
                walk(&path, &format!("{prefix}{name}/"), out);
            } else if let Some(stem) = name.strip_suffix(".bin") {
                let bytes = std::fs::read(&path).expect("read golden");
                out.push((format!("{prefix}{stem}"), bytes));
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../backend/testdata/wire")
        .canonicalize()
        .expect("the backend's wire goldens are the corpus");
    let mut out = Vec::new();
    walk(&root, "", &mut out);
    assert!(!out.is_empty(), "corpus must not be empty");
    out
}

/// The league a fixture's path names. Football and soccer goldens nest under
/// their ESPN slug, which is exactly what `LeagueId::from_slug` consumes.
fn league_of(name: &str) -> LeagueId {
    let mut parts = name.split('/');
    match parts.next().expect("sport-prefixed fixture name") {
        "mlb" => LeagueId::from_slug(Sport::Mlb, "mlb"),
        "basketball" => LeagueId::from_slug(Sport::Basketball, parts.next().expect("league slug")),
        "hockey" => LeagueId::from_slug(Sport::Hockey, "nhl"),
        "football" => LeagueId::from_slug(Sport::Football, parts.next().expect("league slug")),
        "soccer" => LeagueId::from_slug(Sport::Soccer, parts.next().expect("league slug")),
        other => panic!("unknown sport {other}"),
    }
}

fn fixture(name: &str) -> (LeagueId, Vec<u8>) {
    let bytes = corpus()
        .into_iter()
        .find(|(fixture, _)| fixture == name)
        .unwrap_or_else(|| panic!("no fixture {name}"))
        .1;
    (league_of(name), bytes)
}

/// Decode and commit one fixture into a fresh store.
fn committed(name: &str) -> Store {
    let (league, bytes) = fixture(name);
    let detail = WireFeed
        .detail(league.sport, &bytes)
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut store = Store::new();
    store.commit_detail(&league, &detail, Logos::default(), 1_000, clock());
    store
}

/// A device that has synced: 2024-07-17 18:30 UTC, US Mountain (-6).
fn clock() -> LocalClock {
    LocalClock {
        now_epoch_s: 1_721_240_000,
        utc_offset_s: Some(-6 * 3_600),
    }
}

// =========================================================================
// textfold
// =========================================================================

fn folded(source: &str) -> String {
    let mut out = Text::<256>::new();
    text::set_folded(&mut out, source);
    out.as_str().to_string()
}

#[test]
fn fold_maps_the_names_that_prompted_it() {
    assert_eq!(folded("Jokić"), "Jokic");
    // ü is Latin-1 and renders natively; only Ş folds.
    assert_eq!(folded("Şengün"), "Sengün");
    assert_eq!(folded("Suárez"), "Suárez");
}

#[test]
fn fold_widens_the_ligatures() {
    assert_eq!(folded("Ĳssel"), "IJssel");
    assert_eq!(folded("ĳ"), "ij");
    assert_eq!(folded("ŉ"), "'n");
    assert_eq!(folded("Œuvre"), "OEuvre");
    assert_eq!(folded("œ"), "oe");
    assert_eq!(folded("wait…"), "wait...");
}

#[test]
fn fold_covers_the_punctuation_and_romanian_strays() {
    assert_eq!(folded("Șerban Țopa"), "Serban Topa");
    assert_eq!(folded("‘quoted’ “too”"), "'quoted' \"too\"");
    assert_eq!(folded("6‐0 – 2"), "6-0 - 2");
    assert_eq!(folded("•′″⁄"), "\u{b7}'\"/");
}

#[test]
fn fold_passes_unmapped_codepoints_through_to_the_glyph_fallback() {
    // Beyond the table: kept as-is, and the font draws '?'.
    assert_eq!(folded("日本"), "日本");
}

/// The property the play-text bound rests on: 255 wire bytes can never become
/// more than 255 glyphs, so the renderer's strip pool cannot overflow.
#[test]
fn fold_never_lengthens_a_string() {
    let mut sources: Vec<String> = vec![
        "Ĳ".to_string(),
        "ĳ".to_string(),
        "ŉ".to_string(),
        "Œ".to_string(),
        "œ".to_string(),
        "…".to_string(),
        "•".to_string(),
    ];
    for c in ('\u{100}'..='\u{17f}').chain('\u{218}'..='\u{21b}') {
        sources.push(c.to_string());
    }
    for source in sources {
        let out = folded(&source);
        assert!(
            out.len() <= source.len(),
            "{source:?} -> {out:?} grew from {} to {} bytes",
            source.len(),
            out.len()
        );
        assert!(out.chars().count() <= source.len());
    }
}

#[test]
fn fold_truncates_at_a_char_boundary_rather_than_overflowing() {
    let mut out = Text::<5>::new();
    text::set_folded(&mut out, "ünïcödé");
    assert!(out.len() <= 5);
    assert!(out.as_str().chars().all(|c| "ünïcödé".contains(c)));

    let mut ascii = Text::<4>::new();
    text::set_folded(&mut ascii, "abcdefgh");
    assert_eq!(ascii.as_str(), "abcd");
}

#[test]
fn a_line_caps_at_25_glyphs_with_a_truncation_dot() {
    let mut out = Text::<{ snapshot::LINE }>::new();
    text::set_line(&mut out, "0123456789012345678901234");
    assert_eq!(out.as_str(), "0123456789012345678901234");
    text::set_line(&mut out, "01234567890123456789012345");
    assert_eq!(out.as_str(), "012345678901234567890123.");
    assert_eq!(out.as_str().chars().count(), 25);
}

// =========================================================================
// Team color brightening
// =========================================================================

use crate::color::{TEAM_COLOR_MIN_CHANNEL, TEAM_COLOR_MIN_LUMA};

fn brightest(color: Rgb888) -> u8 {
    color.red().max(color.green()).max(color.blue())
}

/// Both floors hold for every color, and neither one ever lands a unit
/// short — the weighted-sum arithmetic in `brightened` exists to make this
/// exact. A stride of 3 per channel walks 614,125 colors, every channel's
/// extremes included.
#[test]
fn every_brightened_color_reaches_both_floors() {
    for red in (0..=255u32).step_by(3) {
        for green in (0..=255u32).step_by(3) {
            for blue in (0..=255u32).step_by(3) {
                let input = Rgb888(red << 16 | green << 8 | blue);
                let out = input.brightened();
                assert!(out.luma() >= TEAM_COLOR_MIN_LUMA, "{input:?} -> {out:?}");
                assert!(brightest(out) as u32 >= TEAM_COLOR_MIN_CHANNEL, "{input:?} -> {out:?}");
                // Never darker, channel by channel.
                assert!(out.red() >= input.red(), "{input:?} -> {out:?}");
                assert!(out.green() >= input.green(), "{input:?} -> {out:?}");
                assert!(out.blue() >= input.blue(), "{input:?} -> {out:?}");
                // A legible color is a fixed point.
                assert_eq!(out.brightened(), out, "{input:?}");
            }
        }
    }
}

#[test]
fn colors_above_both_floors_are_untouched() {
    // Cardinals red: luma 91.
    let red = Rgb888(0xBD_3039);
    assert_eq!(red.brightened(), red);
    // Exactly at the luma floor counts as bright enough; one step under does
    // not.
    let edge = Rgb888::new(128, 70, 0);
    assert_eq!(edge.luma(), TEAM_COLOR_MIN_LUMA);
    assert_eq!(edge.brightened(), edge);
    assert_ne!(Rgb888::new(128, 69, 0).brightened(), Rgb888::new(128, 69, 0));
}

/// Real primaries, pinned, one per path through the two steps.
#[test]
fn real_team_colors_lift_to_readable_shades() {
    let cases = [
        // Yankees navy: the max-channel step leaves it at luma 63, hue intact.
        (0x0C_2340, (31, 89, 163)),
        // Oilers navy: blue saturates at the floor's edge but stays short of 255.
        (0x00_205B, (0, 88, 250)),
        // Ipswich blue, already at full blue: the luma floor blends it toward
        // white, the only way left to brighten it.
        (0x00_00FA, (58, 58, 255)),
        // Liverpool red sits just under the floor and is lifted only slightly.
        (0xD1_1317, (217, 20, 24)),
    ];
    for (input, (red, green, blue)) in cases {
        let out = Rgb888(input).brightened();
        assert_eq!((out.red(), out.green(), out.blue()), (red, green, blue), "{input:06x}");
    }
}

#[test]
fn brightening_keeps_the_hue_until_a_channel_saturates() {
    // Yankees navy (0x0C, 0x23, 0x40): channel ratios survive both steps.
    let out = Rgb888(0x0C_2340).brightened();
    let ratio = |a: u8, b: u8| a as f32 / b as f32;
    assert!((ratio(out.green(), out.blue()) - ratio(0x23, 0x40)).abs() < 0.02);
    assert!((ratio(out.red(), out.blue()) - ratio(0x0C, 0x40)).abs() < 0.02);
}

#[test]
fn brightening_turns_pure_black_into_gray() {
    assert_eq!(Rgb888(0).brightened(), Rgb888::new(128, 128, 128));
}

/// The floor's gray is also the loser's gray on every final screen, so a
/// black primary yields to the alternate (owner, 2026-11-08).
#[test]
fn a_dark_gray_primary_yields_to_the_alternate() {
    let colors = |primary, alternate| scoreboard_wire::TeamColors { primary, alternate };
    // San Antonio: black over silver.
    assert_eq!(Rgb888::from(colors(0x00_0000, 0xC4_CED4)), Rgb888(0xC4_CED4).brightened());
    // Brooklyn: black over white.
    assert_eq!(Rgb888::from(colors(0x00_0000, 0xFF_FFFF)), Rgb888(0xFF_FFFF));
    // The Kings' near-black counts as gray too.
    assert_eq!(Rgb888::from(colors(0x12_1212, 0xA2_AAAD)), Rgb888(0xA2_AAAD).brightened());
    // Two dark grays, or no alternate at all: the floor's gray stands.
    assert_eq!(Rgb888::from(colors(0x00_0000, 0x00_0000)), Rgb888::new(128, 128, 128));
    assert_eq!(Rgb888::from(colors(0x00_0000, 0x10_1010)), Rgb888::new(128, 128, 128));
    // A navy keeps its own lift however bright the alternate.
    assert_eq!(Rgb888::from(colors(0x0C_2340, 0xFF_FFFF)), Rgb888(0x0C_2340).brightened());
    // Vegas steel has a hue and keeps it.
    assert_eq!(Rgb888::from(colors(0x34_4043, 0xB4_975A)), Rgb888(0x34_4043).brightened());
    assert!(!Rgb888(0x34_4043).is_dark_gray());
}

#[test]
fn a_team_color_reaches_the_view_already_brightened() {
    let store = committed("mlb/live_inning");
    let view = &store.snapshot().mlb_live;
    for color in [view.bat_color, view.pitch_color].into_iter().flatten() {
        assert!(brightest(color) >= 128, "{color:?} is too dark to read");
        assert!(color.luma() >= TEAM_COLOR_MIN_LUMA, "{color:?} is too dark to read");
    }
}

// =========================================================================
// The view-identity rule
// =========================================================================

#[test]
fn a_standing_repoll_of_the_same_game_keeps_the_animation_clock() {
    let (league, bytes) = fixture("mlb/live_inning");
    let detail = WireFeed.detail(league.sport, &bytes).unwrap();
    let mut store = Store::new();

    store.commit_detail(&league, &detail, Logos::default(), 1_000, clock());
    assert_eq!(store.snapshot().animation_start_ms, 1_000);

    let seq = store.commit_seq();
    store.commit_detail(&league, &detail, Logos::default(), 9_000, clock());
    assert_eq!(
        store.snapshot().animation_start_ms,
        1_000,
        "an unchanged re-poll must not restart the scroll"
    );
    assert!(store.commit_seq() > seq, "but it is still a commit");
}

#[test]
fn a_different_game_restarts_the_animation_clock() {
    let (league, bytes) = fixture("basketball/nba/in_progress");
    let detail = WireFeed.detail(league.sport, &bytes).unwrap();
    let mut store = Store::new();
    store.commit_detail(&league, &detail, Logos::default(), 1_000, clock());

    let (other_league, other_bytes) = fixture("basketball/nba/halftime");
    let other = WireFeed.detail(other_league.sport, &other_bytes).unwrap();
    assert_ne!(detail.game_id(), other.game_id());
    store.commit_detail(&other_league, &other, Logos::default(), 9_000, clock());
    assert_eq!(store.snapshot().animation_start_ms, 9_000);
}

#[test]
fn the_same_game_in_a_new_mode_restarts_the_animation_clock() {
    // A pregame card that flips live mid-view is a mode change on one id.
    let mut store = Store::new();
    let league = LeagueId::from_slug(Sport::Basketball, "nba");
    let pregame = mlb_free_pregame("401", 1_721_260_000);
    store.commit_pregame(&pregame, Logos::default(), 1_000, clock());
    assert_eq!(store.snapshot().mode, Mode::Pregame);
    assert_eq!(store.snapshot().animation_start_ms, 1_000);

    let (_, bytes) = fixture("basketball/nba/in_progress");
    let detail = WireFeed.detail(league.sport, &bytes).unwrap();
    store.commit_detail(&league, &detail, Logos::default(), 5_000, clock());
    assert_eq!(store.snapshot().animation_start_ms, 5_000);
}

/// A hand-built pregame with a chosen id, for the identity tests.
fn mlb_free_pregame<'a>(game_id: &'a str, start_time: u32) -> PregameInput<'a> {
    use crate::sports::PregameSideInput;
    let side = PregameSideInput {
        abbreviation: "AAA",
        record: None,
        line: "",
        color: Rgb888::WHITE,
    };
    PregameInput {
        sport: Sport::Mlb,
        game_id,
        start_time,
        info_primary: "SOME PARK",
        info_secondary: "",
        temperature: None,
        away: side,
        home: side,
    }
}

// =========================================================================
// The play flash
// =========================================================================

/// The audit's reproduction: an NBA play still scrolling on the soccer game the
/// rotation moved to.
#[test]
fn rotating_to_another_game_drops_the_last_games_play() {
    let mut store = committed("basketball/nba/in_progress");
    assert!(!store.snapshot().play.text.is_empty(), "the NBA play is up");

    let (league, bytes) = fixture("soccer/fifa.world/pregame");
    let detail = WireFeed.detail(league.sport, &bytes).unwrap();
    store.commit_detail(&league, &detail, Logos::default(), 2_000, clock());
    assert!(store.snapshot().play.text.is_empty());
    assert!(store.snapshot().play.id.is_empty());

    // Rotating back is a fresh view: its latest play flashes again, the
    // catch-up `flash_play` documents.
    let (league, bytes) = fixture("basketball/nba/in_progress");
    let detail = WireFeed.detail(league.sport, &bytes).unwrap();
    store.commit_detail(&league, &detail, Logos::default(), 3_000, clock());
    assert!(!store.snapshot().play.text.is_empty());
    assert_eq!(store.snapshot().play.updated_ms, 3_000);
}

#[test]
fn the_play_flash_fires_once_per_new_id() {
    let mut store = Store::new();
    assert!(store.flash_play("p1", "Judge homers", 100));
    assert_eq!(store.snapshot().play.text.as_str(), "Judge homers");
    assert_eq!(store.snapshot().play.updated_ms, 100);

    assert!(!store.flash_play("p1", "Judge homers", 200));
    assert_eq!(store.snapshot().play.updated_ms, 100);

    assert!(store.flash_play("p2", "Soto walks", 300));
    assert_eq!(store.snapshot().play.updated_ms, 300);

    // An absent play (NBA before the tip) leaves the slot alone, so a play
    // that reappears unchanged cannot re-flash.
    assert!(!store.flash_play("", "", 400));
    assert_eq!(store.snapshot().play.id.as_str(), "p2");
}

// =========================================================================
// Line scores
// =========================================================================

#[test]
fn linescore_rows_are_equal_width_three_char_columns() {
    let store = committed("mlb/final");
    let view = &store.snapshot().linescore_final;
    assert_eq!(view.header_row.len(), view.away_row.len());
    assert_eq!(view.header_row.len(), view.home_row.len());
    assert_eq!(view.header_row.len() % 3, 0);
    assert!(view.header_row.as_str().starts_with(" 1  2  3 "));
}

#[test]
fn a_walk_off_pads_the_missing_home_column_with_x() {
    // The home side bats last and stops when it wins, so its line is short.
    let mut store = Store::new();
    let away = scoreboard_wire::FinalTeam {
        abbreviation: "AWY",
        score: 3,
        colors: scoreboard_wire::TeamColors {
            primary: 0x00_FF_00_00,
            alternate: 0,
        },
        line_score: &[1, 0, 2],
    };
    let home = scoreboard_wire::FinalTeam {
        line_score: &[0, 4],
        score: 4,
        ..away
    };
    store.commit_linescore_final(
        &LinescoreFinal {
            sport: Sport::Mlb,
            game_id: "g1",
            periods: 3,
            regulation: 9,
            away,
            home,
        },
        Logos::default(),
        0,
    );
    let view = &store.snapshot().linescore_final;
    assert_eq!(view.header_row.as_str(), " 1  2  3 ");
    assert_eq!(view.away_row.as_str(), " 1  0  2 ");
    assert_eq!(view.home_row.as_str(), " 0  4  X ");
    assert!(view.home_won);
}

#[test]
fn extra_innings_and_overtime_get_their_own_final_text() {
    let store = committed("mlb/final");
    assert_eq!(
        store.snapshot().linescore_final.final_text.as_str(),
        "FINAL"
    );

    let store = committed("football/nfl/final_ot");
    let view = &store.snapshot().linescore_final;
    assert_eq!(view.final_text.as_str(), "F/OT");
    assert_eq!(view.sport, Sport::Football);

    // The NBA spells its one overtime out and counts the rest (NBA.md §3.1).
    let store = committed("basketball/nba/final_ot");
    assert_eq!(
        store.snapshot().linescore_final.final_text.as_str(),
        "FINAL/OT"
    );
    let store = committed("basketball/nba/final_2ot");
    assert_eq!(store.snapshot().linescore_final.final_text.as_str(), "F/2OT");
}

// =========================================================================
// Soccer clock
// =========================================================================

#[test]
fn the_soccer_clock_anchors_and_runs_in_the_first_half() {
    let store = committed("soccer/fifa.world/first_half");
    let view = &store.snapshot().soccer_live;
    assert!(view.clock_running);
    assert_eq!(view.clock_anchor_ms, 1_000);
    assert_eq!(view.base_min, 45);
    assert_eq!(view.phase_text.as_str(), "1ST");
    assert!(!view.on_break);
}

#[test]
fn a_break_stops_the_clock_and_leaves_the_phase_to_the_clock_slot() {
    let view = committed("soccer/fifa.world/halftime").snapshot().clone();
    let view = view.soccer_live;
    assert!(view.on_break);
    assert!(!view.clock_running);
    assert_eq!(view.phase_text.as_str(), "");
}

#[test]
fn a_shootout_freezes_the_match_clock() {
    let store = committed("soccer/fifa.world/shootout");
    let view = &store.snapshot().soccer_live;
    assert!(!view.clock_running);
    assert_eq!(view.phase_text.as_str(), "PENS");
    assert_eq!(view.base_min, 120);
}

#[test]
fn extra_time_keeps_its_stoppage_threshold() {
    let store = committed("soccer/fifa.world/overtime");
    let view = &store.snapshot().soccer_live;
    assert_eq!(view.phase_text.as_str(), "ET");
    assert!(matches!(view.base_min, 105 | 120));
}

#[test]
fn a_clock_that_stops_advancing_stops_ticking_locally() {
    let (league, bytes) = fixture("soccer/fifa.world/second_half_stoppage");
    let detail = WireFeed.detail(league.sport, &bytes).unwrap();
    let mut store = Store::new();

    store.commit_detail(&league, &detail, Logos::default(), 1_000, clock());
    assert!(
        store.snapshot().soccer_live.clock_running,
        "the first poll of a game has nothing to compare against"
    );

    // Same game, same upstream clock: the feed has stalled.
    store.commit_detail(&league, &detail, Logos::default(), 6_000, clock());
    assert!(!store.snapshot().soccer_live.clock_running);
}

#[test]
fn the_stale_guard_only_compares_a_game_against_itself() {
    let mut store = Store::new();
    let league = LeagueId::from_slug(Sport::Soccer, "fifa.world");
    let (_, first) = fixture("soccer/fifa.world/first_half");
    let (_, second) = fixture("soccer/fifa.world/second_half_stoppage");
    let first = WireFeed.detail(Sport::Soccer, &first).unwrap();
    let second = WireFeed.detail(Sport::Soccer, &second).unwrap();

    store.commit_detail(&league, &first, Logos::default(), 1_000, clock());
    store.commit_detail(&league, &second, Logos::default(), 2_000, clock());
    store.commit_detail(&league, &second, Logos::default(), 3_000, clock());
    assert!(!store.snapshot().soccer_live.clock_running);

    // Rotating back re-anchors: the previous clock belongs to another game.
    store.commit_detail(&league, &first, Logos::default(), 4_000, clock());
    assert!(store.snapshot().soccer_live.clock_running);
}

#[test]
fn a_goal_event_reads_as_a_label_over_the_scorer_in_the_scoring_color() {
    let store = committed("soccer/fifa.world/overtime");
    let view = &store.snapshot().soccer_live;
    assert!(view.has_event);
    assert_eq!(view.event_top.as_str(), "GOAL 120'+1'");
    // The name folds on the way in: Martínez keeps its Latin-1 í.
    assert_eq!(view.event_name.as_str(), "L. Martínez");
    assert_eq!(view.event_color, Rgb888(0x74_ACDF));
}

#[test]
fn a_red_card_reads_as_its_own_label_over_the_carded_player() {
    // The real ARG-SUI fixture, which stops just after the 72' card so the
    // card is the latest event rather than a later goal.
    let store = committed("soccer/fifa.world/live_red_card");
    let view = &store.snapshot().soccer_live;
    assert!(view.has_event);
    assert_eq!(view.event_top.as_str(), "RED CARD 72'");
    assert_eq!(view.event_name.as_str(), "B. Embolo");
    // The carded side's colour, not the scoring one: SUI, who went down to ten.
    assert_eq!(view.event_color, Rgb888(0xFF_0000).brightened());
}

/// The corpus covers an *attributed* red card (above); what it cannot reach is
/// an event ESPN gives no team id for, which renders white rather than in a
/// side's colour. Synthetic because no fixture carries one and inventing one
/// would be inventing ESPN behaviour.
#[test]
fn a_red_card_labels_itself_and_an_unattributed_event_stays_white() {
    let mut store = Store::new();
    let colors = scoreboard_wire::TeamColors {
        primary: 0x00_FF_00_00,
        alternate: 0,
    };
    let team = |abbr| scoreboard_wire::TeamState {
        abbreviation: abbr,
        score: 0,
        colors,
    };
    let mut live = soccer::Live {
        game_id: "g",
        half: 2,
        clock_seconds: 3_000,
        on_break: false,
        away: team("AWY"),
        home: team("HOM"),
        last_event: Some(soccer::Event {
            kind: soccer::EventKind::RedCard,
            side: None,
            clock: "58'",
            athlete: "N. Otamendi",
        }),
        commentary: None,
    };
    store.commit_soccer_live(&live, Logos::default(), 0);
    let view = &store.snapshot().soccer_live;
    assert_eq!(view.event_top.as_str(), "RED CARD 58'");
    assert_eq!(view.event_color, Rgb888::WHITE);

    // An event with no clock string is just the label.
    live.last_event = Some(soccer::Event {
        kind: soccer::EventKind::RedCard,
        side: None,
        clock: "",
        athlete: "",
    });
    store.commit_soccer_live(&live, Logos::default(), 0);
    assert_eq!(store.snapshot().soccer_live.event_top.as_str(), "RED CARD");

    // The longest label a match can produce keeps its stoppage minutes.
    live.last_event = Some(soccer::Event {
        kind: soccer::EventKind::RedCard,
        side: None,
        clock: "120'+12'",
        athlete: "",
    });
    store.commit_soccer_live(&live, Logos::default(), 0);
    assert_eq!(
        store.snapshot().soccer_live.event_top.as_str(),
        "RED CARD 120'+12'"
    );
}

// =========================================================================
// Break clocks (NBA + football share the rule)
// =========================================================================

/// Football blanks the chip and reads "HT"; the NBA keeps the period that
/// ended and reads "HALF" (NBA.md §3.2). Both in the accent, neither low.
#[test]
fn halftime_reads_each_sports_word_in_the_accent() {
    let store = committed("football/nfl/halftime");
    let view = &store.snapshot().football_live;
    assert_eq!(view.phase_text.as_str(), "");
    assert_eq!(view.clock_text.as_str(), "HT");
    assert!(view.clock_accent);
    assert!(!view.clock_low);

    // BKN at ATL, 70-66 at the half, ESPN's clock reading "0.1".
    let store = committed("basketball/nba/halftime");
    let view = &store.snapshot().basketball_live;
    assert_eq!(view.phase_text.as_str(), "Q2");
    assert_eq!(view.clock_text.as_str(), "HALF");
    assert!(view.clock_accent);
    assert!(!view.clock_low);
}

#[test]
fn end_of_period_keeps_the_period_and_shows_end() {
    let store = committed("basketball/nba/end_of_period");
    let view = &store.snapshot().basketball_live;
    assert_eq!(view.clock_text.as_str(), "END");
    assert!(view.clock_accent);
    assert!(view.phase_text.as_str().starts_with('Q'));
}

#[test]
fn a_colonless_basketball_clock_is_crunch_time() {
    let store = committed("basketball/nba/in_progress_subminute");
    let view = &store.snapshot().basketball_live;
    assert!(!view.clock_text.contains(':'));
    assert!(view.clock_low);
    assert!(!view.clock_accent);
}

// =========================================================================
// Basketball (NBA.md §3)
// =========================================================================
//
// Hand-built wire games — the corpus's level-0 goldens carry no `ext=2`
// groups — each naming the ESPN moment it stands for.

use crate::snapshot::{BasketballLiveView, CourtMark, Record};

fn nba_league() -> LeagueId {
    LeagueId::from_slug(Sport::Basketball, "nba")
}

fn basketball_team(abbreviation: &str, score: u16) -> scoreboard_wire::TeamState<'_> {
    scoreboard_wire::TeamState {
        abbreviation,
        score,
        colors: scoreboard_wire::TeamColors {
            primary: 0x1D_428A,
            alternate: 0xF5_8426,
        },
    }
}

/// NY at CLE, second quarter, the tip-off ledger a few fouls and a timeout
/// each in; no run, nothing new.
fn basketball_live<'a>(makes: &'a [basketball::Make]) -> basketball::Live<'a> {
    basketball::Live {
        game_id: "401909940",
        period: 2,
        phase: LivePhase::InProgress,
        clock: "11:32",
        away: basketball_team("NY", 26),
        home: basketball_team("CLE", 30),
        last_play: None,
        ledger: Some(basketball::Ledger {
            away: basketball::TeamLedger {
                fouls: 2,
                in_bonus: false,
                timeouts: 6,
            },
            home: basketball::TeamLedger {
                fouls: 4,
                in_bonus: true,
                timeouts: 5,
            },
        }),
        run: None,
        newest_score: None,
        makes: basketball::Makes::new(makes),
    }
}

/// A layup at the rim and a corner three.
const LAYUP: basketball::Make = basketball::Make {
    side: Side::Home,
    three: false,
    x: 0,
    y: 1,
};
const CORNER: basketball::Make = basketball::Make {
    side: Side::Away,
    three: true,
    x: -22,
    y: 10,
};

/// Mobley's layup for his 18th point, as play `seq`.
fn newest(seq: u32, scorer: &'static str, points: u8) -> Option<basketball::NewestScore<'static>> {
    Some(basketball::NewestScore {
        side: Side::Home,
        scorer_points: points,
        seq,
        marked: true,
        scorer,
    })
}

fn commit_basketball(store: &mut Store, game: basketball::Live<'_>, now_ms: Millis) {
    let detail = GameDetail::Basketball(basketball::Game::Live(game));
    store.commit_detail(&nba_league(), &detail, Logos::default(), now_ms, clock());
}

/// One poll of the game with the newest scoring play `seq`.
fn poll_news(store: &mut Store, seq: u32, now_ms: Millis) {
    let live = basketball::Live {
        newest_score: newest(seq, "MOBLEY", 18),
        ..basketball_live(&[LAYUP])
    };
    commit_basketball(store, live, now_ms);
}

fn basketball_view(store: &Store) -> &BasketballLiveView {
    &store.snapshot().basketball_live
}

#[test]
fn a_basketball_payload_decodes_through_the_wire_feed_at_level_two() {
    let makes = [CORNER, LAYUP];
    let live = basketball::Live {
        run: Some(basketball::Run {
            side: Side::Home,
            points: 8,
        }),
        newest_score: newest(501, "MOBLEY", 18),
        ..basketball_live(&makes)
    };
    let mut bytes = [0u8; 512];
    let mut sink = scoreboard_wire::SliceSink::new(&mut bytes);
    basketball::encode_at(&basketball::Game::Live(live), 2, &mut sink).unwrap();
    let len = sink.len();
    let detail = WireFeed.detail(Sport::Basketball, &bytes[..len]).unwrap();

    let mut store = Store::new();
    store.commit_detail(&nba_league(), &detail, Logos::default(), 1_000, clock());
    let view = basketball_view(&store);
    assert_eq!(store.snapshot().mode, Mode::BasketballLive);
    assert_eq!(view.ledger.unwrap().home.timeouts, 5);
    assert_eq!(view.run.unwrap().points, 8);
    assert_eq!(view.caption.as_str(), "MOBLEY 18");
    assert_eq!(view.last_score, Some(Side::Home));
    assert!(view.newest_marked);
    assert_eq!(
        view.marks.as_slice(),
        &[
            CourtMark {
                side: Side::Away,
                x: -22,
                y: 10
            },
            CourtMark {
                side: Side::Home,
                x: 0,
                y: 1
            },
        ]
    );
    // The team colours reach the view brightened, as every live view's do.
    assert_eq!(view.away_color, Rgb888(0x1D_428A).brightened());
}

/// A payload from an older backend: the band and a bare court.
#[test]
fn a_level_zero_basketball_payload_draws_the_band_and_a_bare_court() {
    let store = committed("basketball/nba/in_progress");
    let view = basketball_view(&store);
    assert_eq!(view.ledger, None);
    assert_eq!(view.run, None);
    assert_eq!(view.last_score, None);
    assert!(view.caption.is_empty());
    assert!(view.marks.is_empty());
    assert_eq!(view.score_ms, 0);
}

#[test]
fn the_first_look_at_a_game_stamps_no_news() {
    let mut store = Store::new();
    poll_news(&mut store, 500, 1_000);
    let view = basketball_view(&store);
    assert_eq!(
        view.score_ms, 0,
        "a basket already on the board is old news"
    );
    assert_eq!(view.score_seq, 500);
    assert_eq!(view.last_score, Some(Side::Home));
    assert_eq!(view.caption.as_str(), "MOBLEY 18");
    assert!(view.newest_marked);
}

#[test]
fn a_new_scoring_play_stamps_the_news_and_a_repeat_does_not() {
    let mut store = Store::new();
    poll_news(&mut store, 500, 1_000);
    poll_news(&mut store, 501, 6_000);
    assert_eq!(basketball_view(&store).score_ms, 6_000);
    poll_news(&mut store, 501, 11_000);
    assert_eq!(
        basketball_view(&store).score_ms,
        6_000,
        "the same play, polled again"
    );
    poll_news(&mut store, 502, 16_000);
    assert_eq!(basketball_view(&store).score_ms, 16_000);
}

/// §3.6's key is kept through a poll whose summary was missing, so the group
/// coming back unchanged is not news; and the first key a look learns is
/// adopted, not stamped, whenever it arrives.
#[test]
fn the_news_key_survives_a_poll_without_its_summary() {
    let mut store = Store::new();
    poll_news(&mut store, 500, 1_000);
    poll_news(&mut store, 501, 6_000);
    commit_basketball(&mut store, basketball_live(&[LAYUP]), 11_000);
    let view = basketball_view(&store);
    assert_eq!(view.last_score, None, "nothing to say without the summary");
    assert!(view.caption.is_empty());
    assert!(!view.newest_marked);
    assert_eq!(view.score_seq, 501, "the key is kept");
    poll_news(&mut store, 501, 16_000);
    assert_eq!(
        basketball_view(&store).score_ms,
        6_000,
        "the same play is not news again"
    );
    poll_news(&mut store, 502, 21_000);
    assert_eq!(basketball_view(&store).score_ms, 21_000);

    // A game rotated in without its summary, which arrives a poll later.
    let mut store = Store::new();
    commit_basketball(&mut store, basketball_live(&[]), 1_000);
    poll_news(&mut store, 500, 6_000);
    assert_eq!(
        basketball_view(&store).score_ms,
        0,
        "the first key is adopted"
    );
    poll_news(&mut store, 501, 11_000);
    assert_eq!(basketball_view(&store).score_ms, 11_000);
}

#[test]
fn rotating_away_and_back_is_a_first_look_for_the_news_too() {
    let mut store = Store::new();
    poll_news(&mut store, 500, 1_000);
    poll_news(&mut store, 501, 6_000);
    assert_eq!(basketball_view(&store).score_ms, 6_000);

    // Another game on screen, and two baskets here meanwhile.
    let (league, bytes) = fixture("basketball/nba/halftime");
    let other = WireFeed.detail(league.sport, &bytes).unwrap();
    store.commit_detail(&league, &other, Logos::default(), 11_000, clock());
    poll_news(&mut store, 503, 16_000);
    assert_eq!(basketball_view(&store).score_ms, 0, "old news");
    poll_news(&mut store, 504, 21_000);
    assert_eq!(basketball_view(&store).score_ms, 21_000);
}

/// §3.3: a poll without a ledger keeps the previous one — the glitch body
/// lasts one poll and the hold outlives it — and a new game starts bare.
#[test]
fn the_ledger_holds_through_a_missing_group_and_resets_on_a_new_game() {
    let mut store = Store::new();
    commit_basketball(&mut store, basketball_live(&[]), 1_000);
    let held = basketball_view(&store).ledger;
    assert!(held.is_some());
    commit_basketball(
        &mut store,
        basketball::Live {
            ledger: None,
            ..basketball_live(&[])
        },
        6_000,
    );
    assert_eq!(basketball_view(&store).ledger, held, "held through the gap");

    commit_basketball(
        &mut store,
        basketball::Live {
            game_id: "401909941",
            ledger: None,
            ..basketball_live(&[])
        },
        11_000,
    );
    assert_eq!(
        basketball_view(&store).ledger,
        None,
        "another game's first look"
    );
}

#[test]
fn the_caption_takes_its_three_forms() {
    let mut store = Store::new();
    for (scorer, points, caption) in [
        ("MOBLEY", 18, "MOBLEY 18"),
        ("MOBLEY", 0, "MOBLEY"),
        ("", 18, ""),
    ] {
        let live = basketball::Live {
            newest_score: newest(500, scorer, points),
            ..basketball_live(&[LAYUP])
        };
        commit_basketball(&mut store, live, 1_000);
        let view = basketball_view(&store);
        assert_eq!(view.caption.as_str(), caption);
        // A nameless play still has a side and a mark to blink.
        assert_eq!(view.last_score, Some(Side::Home));
        assert!(view.newest_marked);
    }
}

/// §3.2: the warning colour in the fourth quarter and overtime, under a
/// minute, and never for the frozen "0.0"; a break keeps the period and
/// reads END.
#[test]
fn the_basketball_clock_warns_only_late_and_never_for_the_frozen_zero() {
    let cases = [
        (4, LivePhase::InProgress, "39.0", true),
        (5, LivePhase::InProgress, "12.5", true),
        (4, LivePhase::InProgress, "0.0", false),
        (4, LivePhase::InProgress, "1:05", false),
        (1, LivePhase::InProgress, "39.0", false),
        (4, LivePhase::EndOfPeriod, "0.0", false),
    ];
    for (period, phase, clock, low) in cases {
        let mut store = Store::new();
        commit_basketball(
            &mut store,
            basketball::Live {
                period,
                phase,
                clock,
                ..basketball_live(&[])
            },
            1_000,
        );
        let view = basketball_view(&store);
        assert_eq!(view.clock_low, low, "period {period}, {phase:?}, {clock}");
    }
    let store = store_after(4, LivePhase::EndOfPeriod, "0.0");
    let view = &store.snapshot().basketball_live;
    assert_eq!(view.clock_text.as_str(), "END");
    assert_eq!(view.phase_text.as_str(), "Q4");
    assert!(view.clock_accent);

    // The corpus: DEN at IND's frozen fourth-quarter clock, and the real
    // 39.0 twenty-six minutes later.
    assert!(
        !committed("basketball/nba/frozen_clock")
            .snapshot()
            .basketball_live
            .clock_low
    );
    assert!(
        committed("basketball/nba/in_progress_subminute")
            .snapshot()
            .basketball_live
            .clock_low
    );
    // ORL at GS: period 5 is OT.
    assert_eq!(
        committed("basketball/nba/overtime")
            .snapshot()
            .basketball_live
            .phase_text
            .as_str(),
        "OT"
    );
}

fn store_after(period: u8, phase: LivePhase, clock: &str) -> Store {
    let mut store = Store::new();
    commit_basketball(
        &mut store,
        basketball::Live {
            period,
            phase,
            clock,
            ..basketball_live(&[])
        },
        1_000,
    );
    store
}

/// SA at NY, Finals Game 4 (the corpus's `final_playoff` moment, by hand at
/// level 2): Brunson's 36, Wembanyama's 14 boards, the series and both
/// records.
fn basketball_final(leaders: bool, series: bool, records: bool) -> basketball::Final<'static> {
    basketball::Final {
        game_id: "401859966",
        periods_played: 4,
        away: scoreboard_wire::FinalTeam {
            abbreviation: "SA",
            score: 106,
            colors: scoreboard_wire::TeamColors {
                primary: 0xC4_CED4,
                alternate: 0,
            },
            line_score: &[28, 25, 27, 26],
        },
        home: scoreboard_wire::FinalTeam {
            abbreviation: "NY",
            score: 107,
            colors: scoreboard_wire::TeamColors {
                primary: 0x1D_428A,
                alternate: 0,
            },
            line_score: &[30, 24, 26, 27],
        },
        leaders: leaders.then_some(basketball::Leaders {
            points: basketball::Leader {
                side: Side::Home,
                value: 36,
                name: "J. Brunson",
            },
            rebounds: basketball::Leader {
                side: Side::Away,
                value: 14,
                name: "V. Wembanyama",
            },
            assists: basketball::Leader {
                side: Side::Home,
                value: 9,
                name: "J. Brunson",
            },
        }),
        series: series.then_some("NY leads series 3-1"),
        records: records.then_some(basketball::Records {
            away: scoreboard_wire::Record { wins: 1, losses: 3 },
            home: scoreboard_wire::Record { wins: 3, losses: 1 },
        }),
    }
}

#[test]
fn a_basketball_final_commits_the_shared_rows_and_the_leaders() {
    let mut store = Store::new();
    let detail =
        GameDetail::Basketball(basketball::Game::Final(basketball_final(true, true, true)));
    store.commit_detail(&nba_league(), &detail, Logos::default(), 1_000, clock());
    let snapshot = store.snapshot();
    assert_eq!(snapshot.mode, Mode::BasketballFinal);
    let shared = &snapshot.linescore_final;
    assert_eq!(shared.sport, Sport::Basketball);
    assert_eq!(shared.final_text.as_str(), "FINAL");
    assert_eq!(shared.header_row.as_str(), " 1  2  3  4 ");
    assert_eq!(shared.home_row.as_str(), "30 24 26 27 ");
    assert!(shared.home_won);

    let view = &snapshot.basketball_final;
    let leaders = view.leaders.as_ref().unwrap();
    let lines: Vec<(&str, Side)> = leaders
        .iter()
        .map(|line| (line.text.as_str(), line.side))
        .collect();
    assert_eq!(
        lines,
        [
            ("J. Brunson 36", Side::Home),
            ("V. Wembanyama 14", Side::Away),
            ("J. Brunson 9", Side::Home),
        ]
    );
    assert_eq!(view.series.as_str(), "NY LEADS SERIES 3-1");
    assert_eq!(
        view.records,
        Some([
            Record {
                wins: 1,
                losses: 3,
                ot_losses: None
            },
            Record {
                wins: 3,
                losses: 1,
                ot_losses: None
            },
        ])
    );
}

/// The handful of final bodies without leaders, and every final below
/// `ext=2`: the shared rows stand in and the NBA view is empty.
#[test]
fn a_basketball_final_without_its_groups_leaves_the_leaders_view_empty() {
    let mut store = Store::new();
    let detail = GameDetail::Basketball(basketball::Game::Final(basketball_final(
        false, false, false,
    )));
    store.commit_detail(&nba_league(), &detail, Logos::default(), 1_000, clock());
    let view = &store.snapshot().basketball_final;
    assert_eq!(view.leaders, None);
    assert!(view.series.is_empty());
    assert_eq!(view.records, None);

    // DEN at IND in Mexico City, and ORL at GS's double overtime, from the
    // corpus at level 0.
    let store = committed("basketball/nba/final");
    assert_eq!(store.snapshot().mode, Mode::BasketballFinal);
    assert_eq!(
        store.snapshot().linescore_final.final_text.as_str(),
        "FINAL"
    );
    assert_eq!(store.snapshot().basketball_final.leaders, None);
    let store = committed("basketball/nba/final_2ot");
    assert_eq!(
        store.snapshot().linescore_final.final_text.as_str(),
        "F/2OT"
    );
}

// =========================================================================
// Football situation
// =========================================================================

#[test]
fn a_drive_situation_becomes_a_down_and_distance_line() {
    let store = committed("football/nfl/in_progress");
    let view = &store.snapshot().football_live;
    assert!(view.situation.is_some(), "the fixture has a situation");
    let (league, bytes) = fixture("football/nfl/in_progress");
    let GameDetail::Football(football::Game::Live(game)) =
        WireFeed.detail(league.sport, &bytes).unwrap()
    else {
        panic!("the fixture is a live football game");
    };
    let down = game.situation.expect("on the wire too").down;
    assert!((1..=4).contains(&down));
    assert!(view.situation_text.contains(" & "));
    assert!(
        view.situation_text
            .as_str()
            .starts_with(["", "1ST", "2ND", "3RD", "4TH"][down as usize])
    );
}

#[test]
fn an_absent_situation_leaves_the_field_markers_undrawn() {
    let store = committed("football/nfl/in_progress_empty_situation");
    let view = &store.snapshot().football_live;
    assert!(view.situation.is_none());
    assert_eq!(view.situation_text.as_str(), "");
}

#[test]
fn goal_to_go_replaces_the_distance() {
    let mut store = Store::new();
    let colors = scoreboard_wire::TeamColors {
        primary: 0x00_FF_00_00,
        alternate: 0,
    };
    let team = |abbr| scoreboard_wire::TeamState {
        abbreviation: abbr,
        score: 0,
        colors,
    };
    let live = football::Live {
        game_id: "g",
        period: 1,
        phase: scoreboard_wire::LivePhase::InProgress,
        clock: "10:00",
        away: team("AWY"),
        home: team("HOM"),
        situation: Some(football::Situation {
            down: 1,
            distance: 7,
            yard_line: 95,
            possession: scoreboard_wire::Side::Away,
            red_zone: true,
        }),
        timeouts: None,
        last_play: None,
    };
    store.commit_football_live(&live, Logos::default(), 0);
    assert_eq!(
        store.snapshot().football_live.situation_text.as_str(),
        "1ST & GOAL"
    );

    let short = football::Live {
        situation: Some(football::Situation {
            yard_line: 40,
            ..live.situation.unwrap()
        }),
        ..live
    };
    store.commit_football_live(&short, Logos::default(), 0);
    assert_eq!(
        store.snapshot().football_live.situation_text.as_str(),
        "1ST & 7"
    );
}

#[test]
fn absent_timeouts_stay_absent_rather_than_reading_zero() {
    let store = committed("football/nfl/in_progress_empty_situation");
    let view = &store.snapshot().football_live;
    // The fixture advertises timeouts; what matters is that the model keeps
    // the presence flag rather than flattening it to a count.
    assert_eq!(
        view.away_timeouts.is_some(),
        view.home_timeouts.is_some(),
        "the wire flag covers both counts"
    );
}

// =========================================================================
// Pregame
// =========================================================================

#[test]
fn a_local_start_time_needs_a_utc_offset() {
    let mut store = Store::new();
    let pregame = mlb_free_pregame("g", 1_721_260_000);
    store.commit_pregame(
        &pregame,
        Logos::default(),
        0,
        LocalClock {
            now_epoch_s: 1_721_240_000,
            utc_offset_s: None,
        },
    );
    assert_eq!(store.snapshot().pregame.time_text.as_str(), "");
    assert_eq!(store.snapshot().pregame.date_text.as_str(), "");

    // Zero is a legitimate offset, not "unknown".
    store.commit_pregame(
        &pregame,
        Logos::default(),
        0,
        LocalClock {
            now_epoch_s: 1_721_240_000,
            utc_offset_s: Some(0),
        },
    );
    assert_eq!(store.snapshot().pregame.time_text.as_str(), "11:46 PM");
}

#[test]
fn the_date_shows_only_when_the_game_is_not_today() {
    let mut store = Store::new();
    // 2024-07-17 18:30 UTC is 12:30 local at -6.
    let today = LocalClock {
        now_epoch_s: 1_721_240_000,
        utc_offset_s: Some(-6 * 3_600),
    };
    // 2024-07-17 21:00 UTC is 15:00 the same local day.
    let same_day = mlb_free_pregame("g", 1_721_250_000);
    store.commit_pregame(&same_day, Logos::default(), 0, today);
    assert_eq!(store.snapshot().pregame.time_text.as_str(), "3:00 PM");
    assert_eq!(store.snapshot().pregame.date_text.as_str(), "");

    let tomorrow = mlb_free_pregame("g", 1_721_250_000 + 86_400);
    store.commit_pregame(&tomorrow, Logos::default(), 0, today);
    assert_eq!(store.snapshot().pregame.date_text.as_str(), "THU JUL 18");
}

#[test]
fn midnight_and_noon_read_as_twelve() {
    let mut store = Store::new();
    let utc = LocalClock {
        now_epoch_s: 0,
        utc_offset_s: Some(0),
    };
    for (epoch, expected) in [
        (0u32, "12:00 AM"),
        (43_200, "12:00 PM"),
        (46_800, "1:00 PM"),
    ] {
        let game = mlb_free_pregame("g", epoch);
        store.commit_pregame(&game, Logos::default(), 0, utc);
        assert_eq!(store.snapshot().pregame.time_text.as_str(), expected);
    }
}

#[test]
fn mlb_weather_carries_a_temperature_and_the_others_do_not() {
    let store = committed("mlb/pregame_weather_normal");
    let view = &store.snapshot().pregame;
    assert_eq!(view.sport, Sport::Mlb);
    assert!(
        view.info_secondary.as_str().contains('F'),
        "weather reads \"72F PARTLY CLOUDY\", got {:?}",
        view.info_secondary
    );
    assert_eq!(
        view.info_secondary.as_str(),
        view.info_secondary.as_str().to_uppercase()
    );
}

/// The duck-typing the MicroPython models needed, stated as data instead.
#[test]
fn each_sport_fills_the_pregame_slots_with_what_it_has() {
    let store = committed("basketball/nba/pregame");
    let view = &store.snapshot().pregame;
    assert!(!view.info_primary.is_empty(), "NBA leads with the arena");
    assert_eq!(
        view.info_secondary.as_str(),
        "",
        "a plain v2 pregame carries no second line"
    );
    assert_eq!(view.away.line.as_str(), "", "nor a betting line");
    assert!(view.away.record.is_some());

    // No game screen names its league (NCAAB.md D9): the stadium leads, and
    // football's wire carries no note to follow it.
    let store = committed("football/college-football/pregame_ranked");
    let view = &store.snapshot().pregame;
    assert!(!view.info_primary.is_empty(), "the stadium leads");
    assert_ne!(view.info_primary.as_str(), "NCAA FOOTBALL");
    assert_eq!(view.info_secondary.as_str(), "");
    assert!(
        view.away.line.as_str().starts_with('#') || view.home.line.as_str().starts_with('#'),
        "a ranked matchup puts the rank on the team line"
    );

    let store = committed("soccer/fifa.world/pregame");
    let view = &store.snapshot().pregame;
    assert!(!view.info_primary.is_empty(), "the stadium leads");
    assert_ne!(view.info_primary.as_str(), "WORLD CUP");
    assert_eq!(view.info_secondary.as_str(), "");
    let (league, bytes) = fixture("soccer/fifa.world/pregame");
    let detail = WireFeed.detail(league.sport, &bytes).unwrap();
    assert_eq!(view.away.line.as_str(), detail.abbreviations().0);
    assert!(view.away.record.is_none(), "soccer carries no record");
}

#[test]
fn an_unadvertised_record_stays_absent() {
    let store = committed("mlb/pregame");
    let view = &store.snapshot().pregame;
    // Whatever the fixture carries, both sides agree: the wire flags them
    // together only when ESPN supplied them.
    for side in [&view.away, &view.home] {
        if let Some(record) = side.record {
            assert!(record.wins > 0 || record.losses > 0);
        }
    }
}

// =========================================================================
// Non-game screens
// =========================================================================

#[test]
fn the_startup_step_never_walks_backwards() {
    let mut store = Store::new();
    store.set_startup_step(3, 5, "Joining WiFi", "attempt 1", 1, 3);
    store.set_startup_step(2, 5, "Retrying", "attempt 2", 2, 3);
    assert_eq!(store.startup_step(), (3, 5));
    assert_eq!(store.snapshot().startup.operation.as_str(), "Retrying");
    assert_eq!(store.snapshot().startup.attempt, 2);
}

#[test]
fn startup_updates_stop_after_the_handoff() {
    let mut store = Store::new();
    store.set_startup_step(2, 5, "Joining WiFi", "", 0, 0);
    store.finish_startup(StartupExit::Mode(Mode::Idle));
    assert_eq!(store.mode(), Mode::Idle);
    assert_eq!(store.snapshot().startup.operation.as_str(), "");

    store.set_startup_step(4, 5, "Too late", "", 0, 0);
    assert_eq!(store.mode(), Mode::Idle);
    assert_eq!(store.snapshot().startup.operation.as_str(), "");
}

#[test]
fn the_setup_screen_words_itself_from_the_failure() {
    let mut store = Store::new();
    store.set_setup_mode(SetupReason::BadAuth, "scoreboard-ab", "192.168.4.1", "home");
    let setup = &store.snapshot().setup;
    assert_eq!(setup.title.as_str(), "WRONG PASS");
    assert_eq!(setup.line_18.as_str(), "for \"home\"");
    assert_eq!(setup.line_54.as_str(), "to fix password");

    store.set_setup_mode(SetupReason::NoConfig, "", "", "");
    let setup = &store.snapshot().setup;
    assert_eq!(setup.title.as_str(), "SETUP");
    assert_eq!(setup.line_28.as_str(), "\"scoreboard\" WiFi");
    assert_eq!(setup.line_54.as_str(), "192.168.4.1");
}

#[test]
fn the_error_screen_caps_its_title_and_lines() {
    let mut store = Store::new();
    store.set_error(
        "A VERY LONG ERROR TITLE",
        &[
            "this line is quite a lot longer than the panel",
            "two",
            "three",
            "four",
            "five",
        ],
    );
    let error = &store.snapshot().error;
    assert_eq!(error.title.as_str().chars().count(), 12);
    assert_eq!(error.lines.len(), 4);
    assert_eq!(error.lines[0].as_str().chars().count(), 25);
    assert!(error.lines[0].as_str().ends_with('.'));

    store.set_error("", &[]);
    assert_eq!(store.snapshot().error.title.as_str(), "ERROR");
}

#[test]
fn a_sticky_toast_is_torn_down_to_just_expired() {
    let mut store = Store::new();
    store.set_toast(ToastKind::Spinner, true, 5_000);
    assert!(store.snapshot().toast.sticky);

    store.clear_toast_if_sticky(6_000);
    let toast = &store.snapshot().toast;
    assert!(!toast.sticky);
    assert_eq!(
        toast.kind,
        ToastKind::Spinner,
        "the fade-out needs the kind"
    );
    assert_eq!(toast.updated_ms, 6_000 - snapshot::TOAST_DISPLAY_MS);

    // A lock toast fired mid-skip must survive the teardown.
    store.set_toast(ToastKind::Lock, false, 7_000);
    store.clear_toast_if_sticky(7_100);
    assert_eq!(store.snapshot().toast.kind, ToastKind::Lock);
    assert_eq!(store.snapshot().toast.updated_ms, 7_000);
}

#[test]
fn a_rejected_press_pulses_without_replacing_the_toast() {
    let mut store = Store::new();
    store.set_toast(ToastKind::Spinner, true, 1_000);
    store.pulse_toast(1_400);
    assert_eq!(store.snapshot().toast.pulse_ms, 1_400);
    assert!(store.snapshot().toast.sticky);
    store.pulse_toast(1_800);
    assert_eq!(store.snapshot().toast.pulse_ms, 1_800);
}

#[test]
fn the_menu_marquee_restamps_on_the_item_not_the_checkbox() {
    let mut store = Store::new();
    let rows = |checked: bool| {
        vec![
            MenuRowInput {
                label: "MLB",
                mark: MenuMark::Checkbox(true),
                source: 0,
            },
            MenuRowInput {
                label: "PREMIER LEAGUE",
                mark: MenuMark::Checkbox(checked),
                source: 1,
            },
        ]
    };

    store.set_menu(&rows(true), 0, -1, 0, 1_000);
    assert_eq!(store.snapshot().menu.updated_ms, 1_000);

    // Toggling the checkbox under the cursor keeps the scroll going.
    store.set_menu(&rows(false), 0, -1, 0, 2_000);
    assert_eq!(store.snapshot().menu.updated_ms, 1_000);

    // Moving the cursor is a new item.
    store.set_menu(&rows(false), 1, -1, 0, 3_000);
    assert_eq!(store.snapshot().menu.updated_ms, 3_000);

    store.clear_menu();
    assert!(!store.snapshot().menu.active);
    assert!(store.snapshot().menu.rows.is_empty());
}

#[test]
fn the_menu_restamps_when_the_window_scrolls_under_the_cursor() {
    let mut store = Store::new();
    let first = vec![MenuRowInput {
        label: "MLB",
        mark: MenuMark::Checkbox(true),
        source: 0,
    }];
    let scrolled = vec![MenuRowInput {
        label: "NBA",
        mark: MenuMark::Checkbox(true),
        source: 1,
    }];
    store.set_menu(&first, 0, 1, 8, 1_000);
    store.set_menu(&scrolled, 0, 9, 8, 2_000);
    assert_eq!(store.snapshot().menu.updated_ms, 2_000);
}

// =========================================================================
// Slate and rotation
// =========================================================================

fn sources() -> Vec<LeagueId> {
    vec![
        LeagueId::from_slug(Sport::Mlb, "mlb"),
        LeagueId::from_slug(Sport::Basketball, "nba"),
        LeagueId::from_slug(Sport::Soccer, "usa.1"),
    ]
}

fn list(slate: &mut Slate, source: u8, games: &[(GameState, &str)]) {
    let mut update = slate.update_source(source);
    for (state, id) in games {
        update.entry(*state, id);
    }
}

#[test]
fn a_live_game_anywhere_makes_the_rotation_live_only() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(
        &mut slate,
        0,
        &[(GameState::Final, "m1"), (GameState::Pregame, "m2")],
    );
    list(&mut slate, 1, &[(GameState::Live, "n1")]);
    slate.rebuild();
    assert_eq!(slate.rotating(), 1);
    assert_eq!(slate.games(), 3, "the other two are still on the day");
    assert_eq!(slate.current().unwrap().id, "n1");
    slate.advance();
    assert_eq!(slate.current().unwrap().id, "n1", "and it rotates alone");
}

#[test]
fn with_nothing_in_play_games_to_start_rotate_before_finished_ones_in_league_order() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(
        &mut slate,
        0,
        &[(GameState::Final, "m1"), (GameState::Pregame, "m2")],
    );
    list(
        &mut slate,
        1,
        &[(GameState::Final, "n1"), (GameState::Pregame, "n2")],
    );
    slate.rebuild();

    let mut order = Vec::new();
    for _ in 0..slate.rotating() {
        order.push(slate.current().unwrap().id.to_string());
        slate.advance();
    }
    assert_eq!(order, vec!["m2", "n2", "m1", "n1"]);
    assert_eq!(slate.current().unwrap().id, "m2", "and wraps");
}

#[test]
fn an_empty_merged_slate_is_the_only_thing_that_shows_no_games() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    slate.rebuild();
    assert!(slate.is_empty());
    assert!(slate.current().is_none());

    list(&mut slate, 2, &[(GameState::Pregame, "s1")]);
    slate.rebuild();
    assert!(!slate.is_empty());
}

#[test]
fn a_failing_source_keeps_its_cached_slate() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(&mut slate, 0, &[(GameState::Final, "m1")]);
    list(&mut slate, 1, &[(GameState::Final, "n1")]);
    slate.rebuild();
    assert_eq!(slate.rotating(), 2);

    // Source 1's refresh failed, so it never opened an update.
    list(&mut slate, 0, &[(GameState::Final, "m1")]);
    slate.rebuild();
    assert_eq!(slate.rotating(), 2, "the dead league keeps its games");
}

#[test]
fn the_shown_game_keeps_its_place_across_a_rebuild() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(
        &mut slate,
        0,
        &[
            (GameState::Final, "a"),
            (GameState::Final, "b"),
            (GameState::Final, "c"),
        ],
    );
    slate.rebuild();
    slate.advance();
    assert_eq!(slate.current().unwrap().id, "b");

    // "a" finishes and drops off; "b" must not jump.
    list(
        &mut slate,
        0,
        &[(GameState::Final, "b"), (GameState::Final, "c")],
    );
    slate.rebuild();
    assert_eq!(slate.current().unwrap().id, "b");

    // ...and a game that vanishes resets to the top.
    list(&mut slate, 0, &[(GameState::Final, "c")]);
    slate.rebuild();
    assert_eq!(slate.current().unwrap().id, "c");
}

#[test]
fn a_league_skip_lands_on_the_next_distinct_league() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(
        &mut slate,
        0,
        &[(GameState::Final, "m1"), (GameState::Final, "m2")],
    );
    list(&mut slate, 1, &[(GameState::Final, "n1")]);
    list(&mut slate, 2, &[(GameState::Final, "s1")]);
    slate.rebuild();

    assert_eq!(slate.current().unwrap().id, "m1");
    slate.advance_league();
    assert_eq!(slate.current().unwrap().id, "n1");
    slate.advance_league();
    assert_eq!(slate.current().unwrap().id, "s1");
    slate.advance_league();
    assert_eq!(slate.current().unwrap().id, "m1", "and wraps");
}

#[test]
fn a_single_league_slate_degrades_a_league_skip_to_a_plain_skip() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(
        &mut slate,
        0,
        &[(GameState::Final, "m1"), (GameState::Final, "m2")],
    );
    slate.rebuild();
    slate.advance_league();
    assert_eq!(slate.current().unwrap().id, "m2");
}

#[test]
fn every_registered_league_rotates_at_once() {
    // Every registered league at once is ten sources, past a byte; the last
    // one's games have to be reachable under their own league.
    let every: Vec<LeagueId> = crate::feed::LEAGUES
        .iter()
        .map(|league| LeagueId::from_slug(league.sport, league.slug))
        .collect();
    assert_eq!(every.len(), crate::slate::MAX_SOURCES);
    let mut slate = Slate::new();
    slate.set_sources(&every);
    assert_eq!(slate.sources().len(), every.len(), "nothing truncated");
    list(&mut slate, 0, &[(GameState::Final, "m1")]);
    let last = (every.len() - 1) as u8;
    list(&mut slate, last, &[(GameState::Final, "w1")]);
    slate.rebuild();

    assert_eq!(slate.rotating(), 2);
    slate.advance_league();
    let entry = slate.current().unwrap();
    assert_eq!(entry.id, "w1");
    assert_eq!(entry.source, last);
    assert_eq!(entry.league.key.as_str(), "soccer/fifa.world");
}

#[test]
fn the_rotation_lock_toggles_and_survives_a_source_change() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    assert!(slate.toggle_lock());
    assert!(slate.locked());
    // A new league list drops the games, not the lock: the lock is about
    // whatever is on screen, and the next refresh decides what that is.
    slate.set_sources(&sources()[..1]);
    assert!(slate.locked());
    // ...and the refresh that follows finds no game under it to have lost.
    list(&mut slate, 0, &[(GameState::Final, "m1")]);
    assert_eq!(slate.rebuild(), Settled::AtTop);
    assert!(slate.locked());
    assert!(!slate.toggle_lock());
}

/// A day with every kind of game in two leagues: two in play, two still to
/// start, two finished.
fn a_full_day() -> Slate {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(
        &mut slate,
        0,
        &[
            (GameState::Final, "m-final"),
            (GameState::Live, "m-live"),
            (GameState::Pregame, "m-pre"),
        ],
    );
    list(
        &mut slate,
        1,
        &[
            (GameState::Pregame, "n-pre"),
            (GameState::Final, "n-final"),
            (GameState::Live, "n-live"),
        ],
    );
    slate.rebuild();
    slate
}

fn shown(slate: &Slate) -> &str {
    slate.current().expect("a game on the board").id
}

#[test]
fn a_turn_walks_the_whole_day_in_play_then_to_start_then_finished() {
    let mut slate = a_full_day();
    assert_eq!(slate.rotating(), 2, "the rotation is the two games in play");
    assert_eq!(slate.games(), 6);

    let mut walked = vec![shown(&slate).to_string()];
    for _ in 1..slate.games() {
        assert!(slate.turn(1));
        walked.push(shown(&slate).to_string());
    }
    assert_eq!(
        walked,
        vec!["m-live", "n-live", "m-pre", "n-pre", "m-final", "n-final"],
        "a knob reaches the games the rotation is not showing"
    );
    slate.turn(1);
    assert_eq!(shown(&slate), "m-live", "and wraps forward");
    slate.turn(-1);
    assert_eq!(shown(&slate), "n-final", "and back");
}

#[test]
fn a_turn_takes_a_whole_count_at_once_in_either_direction() {
    let mut slate = a_full_day();
    slate.turn(4);
    assert_eq!(shown(&slate), "m-final");
    slate.turn(-3);
    assert_eq!(shown(&slate), "n-live");
    // More clicks than there are games is a lap and the remainder.
    slate.turn(6 * 3 + 1);
    assert_eq!(shown(&slate), "m-pre");
    slate.turn(-(6 * 2 + 2));
    assert_eq!(shown(&slate), "m-live");
}

#[test]
fn every_turn_ends_pinned() {
    let mut slate = a_full_day();
    assert!(!slate.locked());
    slate.turn(1);
    assert!(slate.locked());
    // Releasing the pin and turning again pins again.
    assert!(!slate.toggle_lock());
    slate.turn(-1);
    assert!(slate.locked());
}

#[test]
fn a_turn_on_a_day_with_one_game_pins_it_where_it_is() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(&mut slate, 0, &[(GameState::Pregame, "only")]);
    slate.rebuild();
    assert!(slate.turn(1));
    assert_eq!(shown(&slate), "only");
    assert!(slate.locked());
    assert!(slate.turn(-3));
    assert_eq!(shown(&slate), "only");
}

#[test]
fn a_turn_on_an_empty_board_does_nothing_and_pins_nothing() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    slate.rebuild();
    assert!(!slate.turn(1));
    assert!(!slate.locked());
    assert!(slate.current().is_none());
}

#[test]
fn a_pinned_game_holds_when_another_game_starts() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(
        &mut slate,
        0,
        &[(GameState::Pregame, "m1"), (GameState::Pregame, "m2")],
    );
    list(&mut slate, 1, &[(GameState::Pregame, "n1")]);
    slate.rebuild();
    slate.turn(2);
    assert_eq!(shown(&slate), "n1");

    // m2 starts: the rotation is m2 alone now, and n1 is not in it.
    list(
        &mut slate,
        0,
        &[(GameState::Pregame, "m1"), (GameState::Live, "m2")],
    );
    assert_eq!(slate.rebuild(), Settled::Stayed);
    assert_eq!(slate.rotating(), 1);
    assert_eq!(shown(&slate), "n1", "the pin held its game");
    assert!(slate.locked());
    assert!(
        slate.position() as usize >= slate.rotating(),
        "from a place the rotation does not visit"
    );
}

#[test]
fn an_unpinned_board_whose_game_drops_out_of_the_rotation_steps_to_the_top_of_it() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(
        &mut slate,
        0,
        &[(GameState::Pregame, "m1"), (GameState::Pregame, "m2")],
    );
    list(
        &mut slate,
        1,
        &[(GameState::Pregame, "n1"), (GameState::Pregame, "n2")],
    );
    slate.rebuild();
    slate.advance();
    slate.advance();
    slate.advance();
    assert_eq!(shown(&slate), "n2");

    // Two games start. The rotation is those two now, and n2 is not in it.
    list(
        &mut slate,
        0,
        &[(GameState::Live, "m1"), (GameState::Live, "m2")],
    );
    assert_eq!(
        slate.rebuild(),
        Settled::Stayed,
        "the day still lists n2, so settling leaves the board on it"
    );
    assert_eq!(shown(&slate), "n2");
    assert!(!slate.locked());

    // The step that follows is what moves it, and it lands on the first game
    // in play: not on the second, which is where a board put at the top and
    // then stepped would be.
    slate.advance();
    assert_eq!(shown(&slate), "m1");
    slate.advance();
    assert_eq!(shown(&slate), "m2");
}

#[test]
fn a_board_whose_game_left_the_day_is_put_at_the_top_and_told_so() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(
        &mut slate,
        0,
        &[
            (GameState::Final, "a"),
            (GameState::Final, "b"),
            (GameState::Final, "c"),
        ],
    );
    assert_eq!(slate.rebuild(), Settled::AtTop, "there was no game before");
    slate.advance();
    slate.advance();
    assert_eq!(shown(&slate), "c");

    list(
        &mut slate,
        0,
        &[(GameState::Final, "a"), (GameState::Final, "b")],
    );
    assert_eq!(
        slate.rebuild(),
        Settled::AtTop,
        "so that the caller does not step again from a move already made"
    );
    assert_eq!(shown(&slate), "a");
    assert!(!slate.locked());
}

#[test]
fn seating_puts_the_board_on_a_listed_game_and_changes_nothing_else() {
    let mut slate = a_full_day();
    assert!(slate.seat(1, "n-pre"));
    assert_eq!(shown(&slate), "n-pre");
    assert!(!slate.locked(), "seating is not pinning");

    slate.turn(1);
    assert!(slate.seat(0, "m-live"));
    assert!(slate.locked(), "nor releasing");

    assert!(!slate.seat(0, "n-pre"), "the league is half of the name");
    assert!(!slate.seat(1, "gone"));
    assert_eq!(
        shown(&slate),
        "m-live",
        "a game that is not listed moves nothing"
    );
}

/// A full day with the board pinned to `m-live`, and then MLB's list without
/// that game: the rain has stopped it, and the backend leaves it out.
fn holding_m_live() -> Slate {
    let mut slate = a_full_day();
    slate.turn(6);
    assert_eq!(shown(&slate), "m-live");
    assert!(slate.locked());
    list(
        &mut slate,
        0,
        &[(GameState::Final, "m-final"), (GameState::Pregame, "m-pre")],
    );
    assert_eq!(slate.rebuild(), Settled::Absent);
    slate
}

#[test]
fn a_pin_holds_a_game_that_no_list_names() {
    let mut slate = holding_m_live();
    assert!(slate.locked(), "the pin is what holds it");
    assert!(slate.held());
    assert_eq!(shown(&slate), "m-live", "and the board is still on it");
    assert!(slate.shows(0, "m-live"));
    assert!(
        slate.lists(0, "m-live"),
        "so whatever is known about the game is kept for when it is back"
    );

    // It has a place of its own after the five games that are listed, and the
    // rotation does not come to it.
    assert_eq!(slate.games(), 6);
    assert_eq!(slate.rotating(), 1, "n-live is the one game in play now");
    assert_eq!(slate.position(), 5);

    // The lists come in again, still without it: nothing changes, and it does
    // not gain a second place.
    list(&mut slate, 1, &[(GameState::Live, "n-live")]);
    assert_eq!(slate.rebuild(), Settled::Absent);
    assert_eq!(slate.games(), 4);
    assert_eq!(shown(&slate), "m-live");

    // Play resumes and the list names it again: an ordinary pinned game, in
    // its ordinary place.
    list(
        &mut slate,
        0,
        &[
            (GameState::Final, "m-final"),
            (GameState::Live, "m-live"),
            (GameState::Pregame, "m-pre"),
        ],
    );
    assert_eq!(slate.rebuild(), Settled::Stayed);
    assert!(!slate.held());
    assert!(slate.locked());
    assert_eq!(shown(&slate), "m-live");
    assert_eq!(slate.position(), 0);
    assert_eq!(slate.games(), 4);
}

#[test]
fn a_held_game_is_after_the_last_game_and_turning_off_it_lets_it_go() {
    // One click on from it is the top of the day.
    let mut slate = holding_m_live();
    assert!(slate.turn(1));
    assert_eq!(shown(&slate), "n-live");
    assert!(!slate.held(), "the pin went with the turn");
    assert!(slate.locked());
    assert_eq!(slate.games(), 5, "and the game it held has no place left");
    assert!(!slate.lists(0, "m-live"));
    slate.turn(-1);
    assert_eq!(shown(&slate), "n-final", "it is not there to turn back to");

    // One click back from it is the day's last game.
    let mut slate = holding_m_live();
    slate.turn(-1);
    assert_eq!(shown(&slate), "n-final");
    assert!(!slate.held());

    // A whole lap comes back to it, and it is still held.
    let mut slate = holding_m_live();
    slate.turn(6);
    assert_eq!(shown(&slate), "m-live");
    assert!(slate.held());
}

#[test]
fn a_skip_from_a_held_game_goes_to_the_top_and_lets_it_go() {
    let mut slate = holding_m_live();
    slate.advance();
    assert_eq!(shown(&slate), "n-live");
    assert!(!slate.held());
    assert!(
        slate.locked(),
        "a skip moves a pinned board and leaves it pinned"
    );

    let mut slate = holding_m_live();
    slate.advance_league();
    assert_eq!(shown(&slate), "n-live");
    assert!(!slate.held());
}

#[test]
fn a_pin_released_by_hand_stops_holding_at_the_next_refresh() {
    let mut slate = holding_m_live();
    assert!(!slate.toggle_lock());
    assert_eq!(shown(&slate), "m-live", "until the lists are settled again");

    list(&mut slate, 1, &[(GameState::Live, "n-live")]);
    assert_eq!(
        slate.rebuild(),
        Settled::AtTop,
        "an unpinned board on a game no list names is a board whose game left"
    );
    assert!(!slate.held());
    assert_eq!(shown(&slate), "n-live");
    assert_eq!(slate.games(), 3);
}

#[test]
fn releasing_a_held_game_unpins_the_board_and_puts_it_at_the_top() {
    let mut slate = holding_m_live();
    slate.release();
    assert!(!slate.locked());
    assert!(!slate.held());
    assert_eq!(shown(&slate), "n-live");
    assert_eq!(slate.games(), 5);
}

#[test]
fn a_list_that_did_not_decode_holds_the_pin_as_a_missing_game_does() {
    let mut slate = a_full_day();
    slate.turn(1);
    assert_eq!(shown(&slate), "n-live");

    // The NBA's list arrived and would not decode: its games are whatever
    // came before the error, which here is nothing.
    list(&mut slate, 1, &[]);
    assert_eq!(slate.rebuild(), Settled::Absent);
    assert!(slate.locked());
    assert_eq!(shown(&slate), "n-live");

    // The next one decodes, and the game was there all along.
    list(
        &mut slate,
        1,
        &[(GameState::Live, "n-live"), (GameState::Pregame, "n-pre")],
    );
    assert_eq!(slate.rebuild(), Settled::Stayed);
    assert!(!slate.held());
}

#[test]
fn a_held_game_alone_is_still_a_game_on_the_board() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(&mut slate, 0, &[(GameState::Final, "only")]);
    slate.rebuild();
    slate.turn(1);

    // The league's day rolls over to one with no games.
    list(&mut slate, 0, &[]);
    assert_eq!(slate.rebuild(), Settled::Absent);
    assert!(!slate.is_empty(), "so it is not the `no games` screen yet");
    assert_eq!(shown(&slate), "only");
    assert_eq!(slate.rotating(), 0);
    slate.advance();
    assert_eq!(shown(&slate), "only", "with nothing to skip to");

    // A change of leagues forgets it with everything else.
    slate.set_sources(&sources()[..1]);
    assert!(!slate.held());
    assert!(slate.is_empty());
}

#[test]
fn pinning_to_a_game_puts_the_board_on_it_whether_or_not_a_list_names_it() {
    // A game the day lists: an ordinary pin.
    let mut slate = a_full_day();
    assert!(slate.pin_to(1, "n-final"));
    assert_eq!(shown(&slate), "n-final");
    assert!(slate.locked());
    assert!(!slate.held());
    assert_eq!(slate.games(), 6);

    // A game no list names: held, in a place of its own after the last.
    assert!(slate.pin_to(0, "rained-off"));
    assert_eq!(shown(&slate), "rained-off");
    assert!(slate.locked());
    assert!(slate.held());
    assert_eq!(slate.games(), 7);
    assert_eq!(slate.position(), 6);
    assert!(slate.shows(0, "rained-off"));

    // From one held game to another, there is still one such place.
    assert!(slate.pin_to(1, "snowed-off"));
    assert_eq!(shown(&slate), "snowed-off");
    assert_eq!(slate.games(), 7);

    // And back to a listed game, which lets the held one go.
    assert!(slate.pin_to(0, "m-live"));
    assert_eq!(shown(&slate), "m-live");
    assert!(!slate.held());
    assert_eq!(slate.games(), 6);
}

#[test]
fn a_pin_that_cannot_be_put_on_a_game_changes_nothing() {
    // A league that is not configured.
    let mut slate = a_full_day();
    assert!(!slate.pin_to(7, "x"));
    assert_eq!(shown(&slate), "m-live");
    assert!(!slate.locked());
    assert!(!slate.held());

    // A slate with every place taken has none for a game no list names.
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    let ids: Vec<String> = (0..crate::slate::MAX_SLATE)
        .map(|game| format!("g{game}"))
        .collect();
    let games: Vec<(GameState, &str)> = ids
        .iter()
        .map(|id| (GameState::Final, id.as_str()))
        .collect();
    list(&mut slate, 0, &games);
    slate.rebuild();
    assert!(!slate.pin_to(0, "elsewhere"));
    assert_eq!(shown(&slate), "g0");
    assert!(!slate.locked());
    assert!(!slate.held());
    assert_eq!(slate.games(), crate::slate::MAX_SLATE);
}

#[test]
fn a_pin_lets_go_when_there_is_no_room_to_hold_its_game() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    let ids: Vec<String> = (0..crate::slate::MAX_SLATE)
        .map(|game| format!("g{game}"))
        .collect();
    let games: Vec<(GameState, &str)> = ids
        .iter()
        .map(|id| (GameState::Final, id.as_str()))
        .collect();
    list(&mut slate, 0, &games[..games.len() - 1]);
    list(&mut slate, 1, &[(GameState::Final, "pinned")]);
    slate.rebuild();
    slate.turn(-1);
    assert_eq!(shown(&slate), "pinned");

    // Its league drops it as the other fills the slate to the last place.
    list(&mut slate, 1, &[]);
    list(&mut slate, 0, &games);
    assert_eq!(slate.rebuild(), Settled::Released);
    assert!(!slate.locked());
    assert!(!slate.held());
    assert_eq!(shown(&slate), "g0");
}

#[test]
fn a_pin_outlasts_a_refresh_that_failed_for_its_league() {
    let mut slate = a_full_day();
    slate.turn(1);
    assert_eq!(shown(&slate), "n-live");

    // Source 1 never opened an update; source 0 lost a game.
    list(&mut slate, 0, &[(GameState::Live, "m-live")]);
    assert_eq!(slate.rebuild(), Settled::Stayed);
    assert!(slate.locked());
    assert_eq!(shown(&slate), "n-live");
}

#[test]
fn a_skip_from_a_game_the_rotation_does_not_visit_goes_to_its_top() {
    let mut slate = a_full_day();
    slate.turn(3);
    assert_eq!(shown(&slate), "n-pre");
    slate.advance();
    assert_eq!(shown(&slate), "m-live");

    slate.turn(3);
    assert_eq!(shown(&slate), "n-pre");
    slate.advance_league();
    assert_eq!(
        shown(&slate),
        "m-live",
        "the next league among the games in play, counted from n-pre's own"
    );
}

#[test]
fn the_board_can_be_turned_between_two_leagues_of_one_refresh() {
    let mut slate = a_full_day();
    slate.turn(1);
    assert_eq!(shown(&slate), "n-live");

    // Source 0's list has landed and source 1's is still on its way. The
    // entries moved under the order; the board is still where it was, and a
    // turn in this gap lands on a real game.
    list(
        &mut slate,
        0,
        &[(GameState::Live, "m-live"), (GameState::Pregame, "m-pre")],
    );
    assert_eq!(shown(&slate), "n-live");
    assert_eq!(slate.games(), 5);
    slate.turn(1);
    assert_eq!(shown(&slate), "m-pre");

    list(
        &mut slate,
        1,
        &[(GameState::Final, "n-final"), (GameState::Live, "n-live")],
    );
    assert_eq!(slate.rebuild(), Settled::Stayed);
    assert_eq!(shown(&slate), "m-pre", "and the pass ends on what it chose");
    assert!(slate.locked());
}

#[test]
fn a_refresh_reaches_one_verdict_on_a_pin_at_its_end() {
    let mut slate = a_full_day();
    slate.turn(4);
    assert_eq!(shown(&slate), "m-final");

    // The pinned game goes in the first source's update. Nothing is decided
    // until the pass is over: the board is not yet holding it while the
    // second source is on its way, and takes hold once, at the rebuild.
    list(&mut slate, 0, &[(GameState::Live, "m-live")]);
    assert!(slate.locked());
    assert!(!slate.held());
    list(&mut slate, 1, &[(GameState::Live, "n-live")]);
    assert!(!slate.held());
    assert_eq!(slate.rebuild(), Settled::Absent);
    assert!(slate.locked());
    assert!(slate.held());
    assert_eq!(shown(&slate), "m-final");
}

#[test]
fn the_rotation_resumes_at_its_top_after_a_pin_outside_it_is_released_by_hand() {
    let mut slate = a_full_day();
    assert_eq!(
        slate.rotating(),
        2,
        "two games in play, so a top and a second"
    );
    slate.turn(4);
    assert_eq!(shown(&slate), "m-final");
    assert!(!slate.toggle_lock(), "released by hand");

    // The rotation's own tick: the lists come in unchanged, then its step.
    list(
        &mut slate,
        0,
        &[
            (GameState::Final, "m-final"),
            (GameState::Live, "m-live"),
            (GameState::Pregame, "m-pre"),
        ],
    );
    slate.rebuild();
    slate.advance();
    assert_eq!(
        shown(&slate),
        "m-live",
        "the top of the rotation, not the game after it"
    );
}

#[test]
fn shows_names_the_game_on_the_board_and_no_other() {
    let mut slate = a_full_day();
    assert!(slate.shows(0, "m-live"));
    assert!(!slate.shows(1, "m-live"), "the league is half of the name");
    slate.turn(1);
    assert!(!slate.shows(0, "m-live"));
    assert!(slate.shows(1, "n-live"));
}

// =========================================================================
// The crest warmer's selector
// =========================================================================

/// The pool, as `WarmIndex::next` sees it: a set of `(league key,
/// abbreviation)` pairs that are already cached.
#[derive(Default)]
struct Pool(Vec<(String, String)>);

impl Pool {
    fn hold(&mut self, league: &str, abbreviation: &str) {
        self.0.push((league.to_string(), abbreviation.to_string()));
    }

    fn cached(&self) -> impl Fn(&str, &str) -> bool + '_ {
        move |league, abbreviation| {
            self.0
                .iter()
                .any(|(held, abbr)| held == league && abbr == abbreviation)
        }
    }
}

/// The rotation position and abbreviation of a [`Step::Crest`], for asserting.
#[track_caller]
fn crest(step: Option<Step>) -> (u8, String) {
    match step {
        Some(Step::Crest {
            position,
            abbreviation,
        }) => (position, abbreviation.as_str().to_string()),
        other => panic!("expected a crest fetch, got {other:?}"),
    }
}

#[track_caller]
fn probe(step: Option<Step>) -> u8 {
    match step {
        Some(Step::Probe { position }) => position,
        other => panic!("expected a probe, got {other:?}"),
    }
}

/// Three MLB games, all final, so every one of them rotates.
fn three_mlb_games() -> Slate {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(
        &mut slate,
        0,
        &[
            (GameState::Final, "m1"),
            (GameState::Final, "m2"),
            (GameState::Final, "m3"),
        ],
    );
    slate.rebuild();
    slate
}

const MLB: &str = "baseball/mlb";

#[test]
fn an_empty_rotation_has_nothing_to_warm() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    slate.rebuild();
    let index = WarmIndex::<8>::new();
    assert!(index.next(&slate, Pool::default().cached()).is_none());
}

#[test]
fn a_game_with_unknown_teams_is_probed_before_any_crest_is_fetched() {
    let slate = three_mlb_games();
    let mut index = WarmIndex::<8>::new();
    index.learned(0, "m2", "NYY", "BOS");

    // m1 is on screen and nothing knows who is playing in it, so the probe
    // comes first even though m2 has two crests outstanding.
    assert_eq!(probe(index.next(&slate, Pool::default().cached())), 0);
}

#[test]
fn crests_are_warmed_in_rotation_order_starting_at_the_game_on_screen() {
    let slate = three_mlb_games();
    let mut index = WarmIndex::<8>::new();
    index.learned(0, "m1", "NYY", "BOS");
    index.learned(0, "m2", "LAD", "SFG");
    index.learned(0, "m3", "CHC", "STL");
    let mut pool = Pool::default();

    // Away before home, game before game, and the walk only moves on once the
    // one in front of it is fully warm.
    for (position, abbreviation) in [
        (0, "NYY"),
        (0, "BOS"),
        (1, "LAD"),
        (1, "SFG"),
        (2, "CHC"),
        (2, "STL"),
    ] {
        assert_eq!(
            crest(index.next(&slate, pool.cached())),
            (position, abbreviation.to_string())
        );
        pool.hold(MLB, abbreviation);
    }
    assert!(
        index.next(&slate, pool.cached()).is_none(),
        "everything is warm, so an idle board fetches nothing at all"
    );
}

#[test]
fn a_game_whose_crests_are_already_cached_is_skipped() {
    let slate = three_mlb_games();
    let mut index = WarmIndex::<8>::new();
    index.learned(0, "m1", "NYY", "BOS");
    index.learned(0, "m2", "LAD", "SFG");
    let mut pool = Pool::default();
    pool.hold(MLB, "NYY");
    pool.hold(MLB, "BOS");

    assert_eq!(
        crest(index.next(&slate, pool.cached())),
        (1, "LAD".to_string())
    );
}

#[test]
fn the_walk_wraps_past_the_end_of_the_rotation() {
    let mut slate = three_mlb_games();
    slate.advance();
    slate.advance();
    assert_eq!(slate.position(), 2);

    let mut index = WarmIndex::<8>::new();
    index.learned(0, "m1", "NYY", "BOS");
    index.learned(0, "m2", "LAD", "SFG");
    index.learned(0, "m3", "CHC", "STL");
    let mut pool = Pool::default();
    pool.hold(MLB, "CHC");
    pool.hold(MLB, "STL");

    // m3 is on screen and warm, so the next thing warmed is the game the
    // rotation reaches next — which is back at the top.
    assert_eq!(
        crest(index.next(&slate, pool.cached())),
        (0, "NYY".to_string())
    );
}

#[test]
fn a_board_pinned_outside_the_rotation_is_warmed_from_the_top_of_it() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(
        &mut slate,
        0,
        &[
            (GameState::Live, "m1"),
            (GameState::Live, "m2"),
            (GameState::Final, "m3"),
        ],
    );
    slate.rebuild();
    slate.turn(2);
    assert_eq!(slate.current().unwrap().id, "m3");

    let mut index = WarmIndex::<8>::new();
    index.learned(0, "m1", "NYY", "BOS");
    index.learned(0, "m2", "LAD", "SFG");
    let mut pool = Pool::default();

    // Only the two games in play, in order; the pinned final is not the
    // warmer's business, and neither would any other game outside the
    // rotation be.
    for (position, abbreviation) in [(0, "NYY"), (0, "BOS"), (1, "LAD"), (1, "SFG")] {
        assert_eq!(
            crest(index.next(&slate, pool.cached())),
            (position, abbreviation.to_string())
        );
        pool.hold(MLB, abbreviation);
    }
    assert!(index.next(&slate, pool.cached()).is_none());
}

#[test]
fn the_same_abbreviation_in_two_leagues_is_two_crests() {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    list(&mut slate, 0, &[(GameState::Final, "m1")]);
    list(&mut slate, 2, &[(GameState::Final, "s1")]);
    slate.rebuild();

    let mut index = WarmIndex::<8>::new();
    index.learned(0, "m1", "POR", "BOS");
    index.learned(2, "s1", "POR", "SEA");
    let mut pool = Pool::default();
    pool.hold(MLB, "POR");
    pool.hold(MLB, "BOS");

    // A soccer POR is not the MLB POR the pool is holding — the league key is
    // half of the crest's identity.
    assert_eq!(
        crest(index.next(&slate, pool.cached())),
        (1, "POR".to_string())
    );
}

#[test]
fn a_full_index_stops_probing_rather_than_forgetting_a_game() {
    let slate = three_mlb_games();
    // Room for two games, and a three-game rotation to spend it on.
    let mut index = WarmIndex::<2>::new();
    index.learned(0, "m1", "NYY", "BOS");
    index.learned(0, "m2", "LAD", "SFG");
    let mut pool = Pool::default();
    for abbreviation in ["NYY", "BOS", "LAD"] {
        pool.hold(MLB, abbreviation);
    }

    // m3 is unknown and there is no room to record it, so the index finishes
    // what it can and then goes quiet rather than churning its own records.
    assert_eq!(
        crest(index.next(&slate, pool.cached())),
        (1, "SFG".to_string())
    );
    pool.hold(MLB, "SFG");
    assert!(index.next(&slate, pool.cached()).is_none());
}

#[test]
fn a_game_that_keeps_failing_stops_blocking_the_ones_behind_it() {
    let slate = three_mlb_games();
    let mut index = WarmIndex::<8>::new();
    index.learned(0, "m2", "LAD", "SFG");
    let pool = Pool::default();

    // m1 is on screen, unknown, and its detail will not come. Three attempts
    // is all it gets, and then the warmer moves on to the game behind it.
    for _ in 0..3 {
        assert_eq!(probe(index.next(&slate, pool.cached())), 0);
        index.missed(0, "m1");
    }
    assert_eq!(
        crest(index.next(&slate, pool.cached())),
        (1, "LAD".to_string())
    );
}

#[test]
fn a_commit_teaches_the_index_and_clears_the_failures() {
    let slate = three_mlb_games();
    let mut index = WarmIndex::<8>::new();
    for _ in 0..3 {
        index.missed(0, "m1");
    }
    let pool = Pool::default();
    assert_eq!(
        probe(index.next(&slate, pool.cached())),
        1,
        "m1 is given up on, so the walk starts behind it"
    );

    // The rotation reaching m1 decodes its teams anyway; handing them over
    // costs nothing and retires the probe entirely.
    index.learned(0, "m1", "NYY", "BOS");
    assert_eq!(
        crest(index.next(&slate, pool.cached())),
        (0, "NYY".to_string())
    );
}

#[test]
fn relearning_the_same_teams_does_not_clear_the_failures() {
    let slate = three_mlb_games();
    let mut index = WarmIndex::<8>::new();
    let pool = Pool::default();

    // The game on screen is re-polled every tick, so it hands over the same two
    // teams every tick. A crest that does not exist has to be able to reach its
    // give-up count anyway, or the warmer chases it for as long as the board
    // sits on this game.
    for _ in 0..3 {
        index.learned(0, "m1", "NYY", "BOS");
        assert_eq!(crest(index.next(&slate, pool.cached())).0, 0);
        index.missed(0, "m1");
    }
    index.learned(0, "m1", "NYY", "BOS");
    assert_eq!(
        probe(index.next(&slate, pool.cached())),
        1,
        "m1 is given up on, so the walk moves to the game behind it"
    );

    // A *changed* lineup is new information, and gets a fresh three attempts.
    index.learned(0, "m1", "NYY", "TOR");
    assert_eq!(
        crest(index.next(&slate, pool.cached())),
        (0, "NYY".to_string())
    );
}

#[test]
fn pruning_keeps_games_that_only_left_the_rotation() {
    let mut slate = three_mlb_games();
    let mut index = WarmIndex::<8>::new();
    index.learned(0, "m1", "NYY", "BOS");
    index.learned(0, "m3", "CHC", "STL");

    // m3 goes live, which drops both finals out of the rotation without
    // dropping them off the day.
    list(
        &mut slate,
        0,
        &[
            (GameState::Final, "m1"),
            (GameState::Final, "m2"),
            (GameState::Live, "m3"),
        ],
    );
    slate.rebuild();
    index.prune(&slate);
    assert_eq!(slate.rotating(), 1);

    let mut pool = Pool::default();
    pool.hold(MLB, "CHC");
    pool.hold(MLB, "STL");
    assert!(index.next(&slate, pool.cached()).is_none());

    // m1 kept its record through the live window: when the finals rotate again
    // it is warmed without a second probe.
    list(
        &mut slate,
        0,
        &[
            (GameState::Final, "m1"),
            (GameState::Final, "m2"),
            (GameState::Final, "m3"),
        ],
    );
    slate.rebuild();
    index.prune(&slate);
    assert_eq!(
        crest(index.next(&slate, pool.cached())),
        (0, "NYY".to_string())
    );
}

#[test]
fn pruning_drops_games_that_left_the_slate() {
    let mut slate = three_mlb_games();
    let mut index = WarmIndex::<8>::new();
    index.learned(0, "m1", "NYY", "BOS");

    list(&mut slate, 0, &[(GameState::Final, "m2")]);
    slate.rebuild();
    index.prune(&slate);

    // m1 is gone, so its record is too; m2 is all that is left to ask about.
    assert_eq!(probe(index.next(&slate, Pool::default().cached())), 0);
    assert_eq!(slate.current().unwrap().id, "m2");
}

// =========================================================================
// Snapshot handoff
// =========================================================================

#[test]
fn a_latched_frame_survives_publishes_underneath_it() {
    let channel = crate::SnapshotChannel::new();
    let (mut publisher, mut reader) = channel.split();
    let mut store = Store::new();

    store.set_error("FIRST", &["one"]);
    publisher.publish(store.snapshot());
    let latched = reader.latch();
    assert_eq!(latched.error.title.as_str(), "FIRST");
    let seq = latched.commit_seq;

    // Two commits inside one frame — a live commit plus its play flash — is
    // exactly the case a double buffer cannot survive.
    store.set_error("SECOND", &["two"]);
    publisher.publish(store.snapshot());
    store.set_error("THIRD", &["three"]);
    publisher.publish(store.snapshot());

    let latched = reader.latch();
    assert_eq!(latched.error.title.as_str(), "THIRD");
    assert_ne!(latched.commit_seq, seq);
}

#[test]
fn latching_without_a_publish_returns_the_same_frame() {
    let channel = crate::SnapshotChannel::new();
    let (mut publisher, mut reader) = channel.split();
    let mut store = Store::new();
    store.set_mode(Mode::NoGames);
    publisher.publish(store.snapshot());

    let first = reader.latch().commit_seq;
    let second = reader.latch().commit_seq;
    assert_eq!(first, second);
}

#[test]
#[should_panic(expected = "split called twice")]
fn a_channel_hands_out_one_publisher() {
    let channel = crate::SnapshotChannel::new();
    let _halves = channel.split();
    let _second = channel.split();
}

// =========================================================================
// Hockey (NHL.md §3)
// =========================================================================
//
// Hand-built wire values until the backend produces hockey goldens: each test
// states the ESPN moment it stands for.

use scoreboard_wire::hockey;
use scoreboard_wire::{LivePhase, Side};

use crate::snapshot::{BannerKind, GoalMark, Millis, ShotMark};
use crate::sports::LAMP_SETTLE_MS;

fn nhl() -> LeagueId {
    LeagueId::from_slug(Sport::Hockey, "nhl")
}

fn nhl_team(abbreviation: &str, score: u16) -> scoreboard_wire::TeamState<'_> {
    scoreboard_wire::TeamState {
        abbreviation,
        score,
        colors: scoreboard_wire::TeamColors {
            primary: 0x00_3E_7E,
            alternate: 0x00_FF_FF_FF,
        },
    }
}

/// TB at NYR, 2nd period, even strength, no goals yet.
fn nhl_live<'a>(goals: &'a [hockey::Goal]) -> hockey::Live<'a> {
    hockey::Live {
        game_id: "401891781",
        period: 2,
        phase: LivePhase::InProgress,
        clock: "16:41",
        playoffs: false,
        away: nhl_team("TB", 0),
        home: nhl_team("NYR", 0),
        shots: Some(hockey::Shots { away: 14, home: 8 }),
        strength: Some(hockey::Strength {
            kind: hockey::StrengthKind::Even,
            away_skaters: 5,
            home_skaters: 5,
        }),
        goals: hockey::Goals::new(goals),
        last_scorer: "",
        shootout: None,
        last_play: None,
    }
}

fn goal(side: Side, tag: hockey::GoalTag, period: u8, elapsed: u16) -> hockey::Goal {
    hockey::Goal {
        side,
        tag,
        period,
        elapsed,
        coordinate: Some(hockey::Coordinate { x: 70, y: -4 }),
    }
}

fn commit_live(store: &mut Store, live: hockey::Live<'_>, now_ms: Millis) {
    let detail = GameDetail::Hockey(hockey::Game::Live(live));
    store.commit_detail(&nhl(), &detail, Logos::default(), now_ms, clock());
}

/// One poll of a game at a given score, as the lamp tests drive it.
fn poll_score(store: &mut Store, away: u16, home: u16, now_ms: Millis) {
    let live = hockey::Live {
        away: nhl_team("DET", away),
        home: nhl_team("MTL", home),
        ..nhl_live(&[])
    };
    commit_live(store, live, now_ms);
}

fn lamp(store: &Store) -> (Option<Side>, Millis) {
    let view = &store.snapshot().hockey_live;
    (view.lamp_side, view.lamp_ms)
}

#[test]
fn the_nhl_is_hockey_slash_nhl_and_another_league_is_a_table_row() {
    let league = nhl();
    assert_eq!(league.key.as_str(), "hockey/nhl");
    assert_eq!(league.display_name.as_str(), "NHL");
    assert_eq!(league.sport, Sport::Hockey);

    // An unregistered slug falls back the way football's and soccer's do.
    let other = LeagueId::from_slug(Sport::Hockey, "ahl");
    assert_eq!(other.key.as_str(), "hockey/ahl");
    assert_eq!(other.display_name.as_str(), "AHL");
}

#[test]
fn a_hockey_payload_decodes_through_the_wire_feed() {
    let goals = [goal(Side::Home, hockey::GoalTag::PowerPlay, 1, 334)];
    let live = hockey::Live {
        last_scorer: "M. Zibanejad",
        home: nhl_team("NYR", 1),
        ..nhl_live(&goals)
    };
    let mut bytes = [0u8; 512];
    let mut sink = scoreboard_wire::SliceSink::new(&mut bytes);
    hockey::encode(&hockey::Game::Live(live), &mut sink).unwrap();
    let written = sink.written();
    let len = written.len();
    let detail = WireFeed.detail(Sport::Hockey, &bytes[..len]).unwrap();
    assert_eq!(detail.sport(), Sport::Hockey);
    assert_eq!(detail.game_id(), "401891781");
    assert_eq!(detail.abbreviations(), ("TB", "NYR"));

    let mut store = Store::new();
    store.commit_detail(&nhl(), &detail, Logos::default(), 1_000, clock());
    assert_eq!(store.snapshot().mode, Mode::HockeyLive);
    assert!(
        store
            .snapshot()
            .hockey_live
            .goal_line
            .as_str()
            .ends_with(" M. Zibanejad")
    );
}

/// §3.1's period labels: the season type decides what period 5 is.
#[test]
fn the_period_chip_reads_the_season_type_at_period_five() {
    let cases = [
        (1, false, "1ST"),
        (2, false, "2ND"),
        (3, false, "3RD"),
        (4, false, "OT"),
        (5, false, "SO"),
        (4, true, "OT"),
        (5, true, "2OT"),
        (6, true, "3OT"),
        (9, true, "6OT"),
    ];
    for (period, playoffs, label) in cases {
        let mut store = Store::new();
        let live = hockey::Live {
            period,
            playoffs,
            ..nhl_live(&[])
        };
        commit_live(&mut store, live, 0);
        assert_eq!(
            store.snapshot().hockey_live.period_text.as_str(),
            label,
            "period {period}, playoffs {playoffs}"
        );
    }
}

fn nhl_final<'a>(
    periods: u8,
    playoffs: bool,
    away_line: &'a [u8],
    home_line: &'a [u8],
) -> hockey::Final<'a> {
    let team = |abbreviation, line: &'a [u8]| scoreboard_wire::FinalTeam {
        abbreviation,
        score: line.iter().map(|&goals| goals as u16).sum(),
        colors: scoreboard_wire::TeamColors {
            primary: 0x00_C8_10_2E,
            alternate: 0,
        },
        line_score: line,
    };
    hockey::Final {
        game_id: "401874173",
        periods_played: periods,
        playoffs,
        away: team("CAR", away_line),
        home: team("VGK", home_line),
        shots: Some(hockey::Shots { away: 33, home: 35 }),
        stars: None,
        series: None,
    }
}

fn committed_final(game: &hockey::Final<'_>) -> Store {
    let mut store = Store::new();
    let detail = GameDetail::Hockey(hockey::Game::Final(*game));
    store.commit_detail(&nhl(), &detail, Logos::default(), 0, clock());
    store
}

/// §3.1's final labels.
#[test]
fn the_result_label_counts_overtimes_only_in_the_playoffs() {
    let cases = [
        (3, false, "FINAL"),
        (4, false, "FINAL/OT"),
        (5, false, "FINAL/SO"),
        (4, true, "FINAL/OT"),
        (5, true, "F/2OT"),
        (7, true, "F/4OT"),
    ];
    // The label reads the period count and the season type, nothing else.
    let line = [0u8; 7];
    for (periods, playoffs, label) in cases {
        let line = &line[..periods as usize];
        let store = committed_final(&nhl_final(periods, playoffs, line, line));
        let view = &store.snapshot().linescore_final;
        assert_eq!(view.final_text.as_str(), label, "{periods} {playoffs}");
        assert_eq!(view.sport, Sport::Hockey);
        assert_eq!(store.snapshot().mode, Mode::HockeyFinal);
    }
}

/// §3.10: every overtime collapses into one OT column, and a shootout is its
/// own SO column.
#[test]
fn the_final_line_score_collapses_overtimes_and_keeps_the_shootout_apart() {
    // DAL at FLA, 2025-11-01: a regular-season shootout.
    let store = committed_final(&nhl_final(5, false, &[0, 2, 1, 0, 0], &[0, 2, 1, 0, 1]));
    let view = &store.snapshot().linescore_final;
    assert_eq!(view.header_row.as_str(), " 1  2  3 OT SO ");
    assert_eq!(view.away_row.as_str(), " 0  2  1  0  0 ");
    assert_eq!(view.home_row.as_str(), " 0  2  1  0  1 ");
    assert!(view.home_won);

    // CAR at VGK, Cup Final game 3: the second overtime is no SO.
    let store = committed_final(&nhl_final(5, true, &[0, 0, 4, 0, 0], &[0, 4, 0, 0, 1]));
    let view = &store.snapshot().linescore_final;
    assert_eq!(view.header_row.as_str(), " 1  2  3 OT ");
    assert_eq!(view.home_row.as_str(), " 0  4  0  1 ");
    assert_eq!(view.away_row.as_str(), " 0  0  4  0 ");

    // Regulation: three columns and nothing after them.
    let store = committed_final(&nhl_final(3, true, &[1, 1, 1], &[0, 0, 0]));
    let view = &store.snapshot().linescore_final;
    assert_eq!(view.header_row.as_str(), " 1  2  3 ");
    assert!(!view.home_won);
}

#[test]
fn the_stars_final_folds_its_names_and_uppercases_the_series() {
    let mut game = nhl_final(3, true, &[1, 1, 1], &[0, 0, 0]);
    game.stars = Some([
        hockey::Star {
            name: "B. Bussi",
            side: Some(Side::Away),
        },
        hockey::Star {
            name: "T. Hall",
            side: Some(Side::Away),
        },
        hockey::Star {
            name: "J. Blake",
            side: None,
        },
    ]);
    game.series = Some("CAR wins series 4-2");
    let store = committed_final(&game);
    let view = &store.snapshot().hockey_final;
    let stars = view.stars.as_ref().expect("all three stars");
    assert_eq!(stars[0].name.as_str(), "B. Bussi");
    assert_eq!(stars[2].side, None);
    assert_eq!(view.series.as_str(), "CAR WINS SERIES 4-2");
    assert_eq!(view.shots, Some(hockey::Shots { away: 33, home: 35 }));

    // Minutes after the horn the stars are not named yet: none, not blanks.
    let store = committed_final(&nhl_final(3, false, &[1, 1, 1], &[0, 0, 0]));
    assert!(store.snapshot().hockey_final.stars.is_none());
    assert!(store.snapshot().hockey_final.series.is_empty());
}

/// §3.2: the clock slot between periods.
#[test]
fn a_break_reads_int_while_a_period_can_follow_and_end_once_none_can() {
    let cases = [
        // (period, playoffs, away, home, clock slot)
        (1, false, 1, 3, "INT"),
        (2, true, 0, 0, "INT"),
        // A tied third goes to overtime; a tied regular-season overtime to
        // the shootout; a tied playoff overtime to another overtime.
        (3, false, 2, 2, "INT"),
        (4, false, 3, 3, "INT"),
        (5, true, 4, 4, "INT"),
        // A decided third or overtime: the half minute before FINAL.
        (3, false, 2, 1, "END"),
        (3, true, 0, 3, "END"),
        (6, true, 3, 2, "END"),
        // After the shootout, whose score the extractor keeps tied.
        (5, false, 3, 3, "END"),
    ];
    for (period, playoffs, away, home, slot) in cases {
        let mut store = Store::new();
        let live = hockey::Live {
            period,
            playoffs,
            phase: LivePhase::EndOfPeriod,
            clock: "0:00",
            away: nhl_team("BUF", away),
            home: nhl_team("CBJ", home),
            ..nhl_live(&[])
        };
        commit_live(&mut store, live, 0);
        let view = &store.snapshot().hockey_live;
        assert_eq!(
            view.clock_text.as_str(),
            slot,
            "{period} {playoffs} {away}-{home}"
        );
        assert!(view.clock_accent, "a break is always the accent color");
        assert!(!view.clock_low);
        assert!(!view.period_text.is_empty(), "the chip keeps its period");
    }
}

/// §3.2: the warning color.
#[test]
fn the_clock_warns_under_a_minute_from_the_third_period_on() {
    let cases = [
        (2, "0:42", false),
        (3, "0:42", true),
        (3, "1:00", false),
        (3, "42.5", true),
        (4, "0:09", true),
        // The shootout's clock sits at 0:00 and is not running out.
        (5, "0:00", false),
    ];
    for (period, clock_text, low) in cases {
        let mut store = Store::new();
        let live = hockey::Live {
            period,
            clock: clock_text,
            ..nhl_live(&[])
        };
        commit_live(&mut store, live, 0);
        let view = &store.snapshot().hockey_live;
        assert_eq!(view.clock_low, low, "{period} {clock_text}");
        assert_eq!(view.clock_text.as_str(), clock_text);
        assert!(!view.clock_accent);
    }
}

#[test]
fn strength_becomes_a_banner_with_the_advantaged_side_counted_first() {
    let strength = |kind, away_skaters, home_skaters| hockey::Strength {
        kind,
        away_skaters,
        home_skaters,
    };
    let cases = [
        (
            2,
            strength(hockey::StrengthKind::PowerPlay(Side::Home), 4, 5),
            Some((BannerKind::PowerPlay(Side::Home), 5, 4)),
        ),
        // A pulled goalie wins the banner over the power play underneath it.
        (
            3,
            strength(hockey::StrengthKind::EmptyNet(Side::Away), 6, 4),
            Some((BannerKind::EmptyNet(Side::Away), 6, 4)),
        ),
        (
            2,
            strength(hockey::StrengthKind::Matched, 4, 4),
            Some((BannerKind::Matched, 4, 4)),
        ),
        // The play-strength fallback cannot count skaters.
        (
            1,
            strength(hockey::StrengthKind::PowerPlay(Side::Away), 0, 0),
            Some((BannerKind::PowerPlay(Side::Away), 0, 0)),
        ),
        // 3-on-3 is how regular-season overtime is played: no banner.
        (4, strength(hockey::StrengthKind::Matched, 3, 3), None),
        (2, strength(hockey::StrengthKind::Even, 5, 5), None),
    ];
    for (period, strength, expected) in cases {
        let mut store = Store::new();
        let live = hockey::Live {
            period,
            strength: Some(strength),
            ..nhl_live(&[])
        };
        commit_live(&mut store, live, 0);
        let view = &store.snapshot().hockey_live;
        let banner = view
            .banner
            .map(|banner| (banner.kind, banner.attackers, banner.defenders));
        assert_eq!(banner, expected, "{strength:?} in period {period}");
        assert_eq!(
            (view.away_skaters, view.home_skaters),
            (strength.away_skaters, strength.home_skaters),
            "the dots always show the true counts"
        );
    }

    // A playoff overtime is 5-on-5, so a 3-on-3 there is news.
    let mut store = Store::new();
    let live = hockey::Live {
        period: 4,
        playoffs: true,
        strength: Some(strength(hockey::StrengthKind::Matched, 3, 3)),
        ..nhl_live(&[])
    };
    commit_live(&mut store, live, 0);
    assert!(store.snapshot().hockey_live.banner.is_some());
}

#[test]
fn the_newest_goal_becomes_the_line_under_the_rink() {
    let goals = [
        goal(Side::Away, hockey::GoalTag::Goal, 1, 441),
        goal(Side::Home, hockey::GoalTag::PowerPlay, 1, 1_078),
    ];
    let live = hockey::Live {
        last_scorer: "M. Knies",
        away: nhl_team("BUF", 1),
        home: nhl_team("CBJ", 1),
        ..nhl_live(&goals)
    };
    let mut store = Store::new();
    commit_live(&mut store, live, 0);
    let view = &store.snapshot().hockey_live;
    assert_eq!(view.goal_line.as_str(), "PPG 17:58 M. Knies");
    assert_eq!(view.last_goal, Some(Side::Home));
    assert_eq!(
        view.marks.as_slice(),
        &[
            GoalMark {
                side: Side::Away,
                x: 70,
                y: -4
            },
            GoalMark {
                side: Side::Home,
                x: 70,
                y: -4
            },
        ]
    );
    assert!(view.newest_marked);

    // A playoff goal in ESPN's period 5 is in the second overtime, and a goal
    // ESPN logged without a coordinate keeps its line but gets no mark.
    let goals = [
        goal(Side::Away, hockey::GoalTag::Goal, 2, 60),
        hockey::Goal {
            coordinate: None,
            ..goal(Side::Home, hockey::GoalTag::EmptyNet, 5, 192)
        },
    ];
    let live = hockey::Live {
        period: 5,
        playoffs: true,
        last_scorer: "",
        ..nhl_live(&goals)
    };
    commit_live(&mut store, live, 0);
    let view = &store.snapshot().hockey_live;
    assert_eq!(
        view.goal_line.as_str(),
        "ENG 3:12",
        "no scorer, no trailing space"
    );
    assert_eq!(view.marks.len(), 1);
    assert!(!view.newest_marked, "the newest goal has nothing to blink");
}

/// Ruling 3: the backend degrades to the scoreboard when the summary fetch
/// fails, and every summary-derived field arrives absent.
#[test]
fn a_missing_summary_leaves_every_summary_field_empty() {
    let mut store = Store::new();
    // A goal-laden live view first, so the test proves the fields clear.
    let goals = [goal(Side::Away, hockey::GoalTag::Goal, 1, 60)];
    let full = hockey::Live {
        last_scorer: "T. Hall",
        away: nhl_team("TB", 1),
        last_play: Some(scoreboard_wire::LastPlay {
            id: "p1",
            text: "GOAL! Taylor Hall (3)",
        }),
        ..nhl_live(&goals)
    };
    commit_live(&mut store, full, 0);

    let bare = hockey::Live {
        away: nhl_team("TB", 2),
        home: nhl_team("NYR", 1),
        shots: None,
        strength: None,
        ..nhl_live(&[])
    };
    commit_live(&mut store, bare, 5_000);
    let view = &store.snapshot().hockey_live;
    assert_eq!((view.away_score, view.home_score), (2, 1));
    assert!(view.shots.is_none(), "hidden, never 0-0");
    assert!(view.banner.is_none());
    assert_eq!((view.away_skaters, view.home_skaters), (0, 0));
    assert!(view.marks.is_empty());
    assert_eq!(view.last_goal, None);
    assert!(view.goal_line.is_empty());
    assert!(view.shootout.is_none());
    // The play line stays as it was: an absent play changes nothing.
    assert_eq!(store.snapshot().play.id.as_str(), "p1");
}

// -- The goal lamp (§3.7) --------------------------------------------------

#[test]
fn a_goal_between_two_polls_lights_the_scoring_side() {
    let mut store = Store::new();
    poll_score(&mut store, 0, 0, 1_000);
    assert_eq!(lamp(&store), (None, 0));
    poll_score(&mut store, 0, 1, 6_000);
    assert_eq!(lamp(&store), (Some(Side::Home), 6_000));
    // A standing re-poll keeps the anchor: the window runs from the goal.
    poll_score(&mut store, 0, 1, 11_000);
    assert_eq!(lamp(&store), (Some(Side::Home), 6_000));
    poll_score(&mut store, 1, 1, 16_000);
    assert_eq!(lamp(&store), (Some(Side::Away), 16_000));
}

/// DET at MTL in overtime, from the corpus: 0-0 → 0-1 → 0-0 → 0-1 → 0-0,
/// a CDN flicker restored inside 90 s.
#[test]
fn a_flickering_score_lights_once() {
    let mut store = Store::new();
    poll_score(&mut store, 0, 0, 0);
    poll_score(&mut store, 0, 1, 10_000);
    assert_eq!(lamp(&store), (Some(Side::Home), 10_000));
    for (at, home) in [
        (20_000, 0),
        (30_000, 1),
        (40_000, 0),
        (50_000, 0),
        (60_000, 1),
    ] {
        poll_score(&mut store, 0, home, at);
        assert_eq!(
            lamp(&store),
            (Some(Side::Home), 10_000),
            "the flicker at {at} ms relit the old goal"
        );
    }
}

#[test]
fn a_disallowed_goal_settles_and_the_next_real_goal_lights() {
    let mut store = Store::new();
    poll_score(&mut store, 2, 2, 0);
    poll_score(&mut store, 3, 2, 10_000);
    assert_eq!(lamp(&store), (Some(Side::Away), 10_000));
    // Overturned on review: the score stays down.
    let mut at = 20_000;
    while at <= 20_000 + LAMP_SETTLE_MS {
        poll_score(&mut store, 2, 2, at);
        at += 10_000;
    }
    // Past the settle window, the next goal is new.
    poll_score(&mut store, 3, 2, at);
    assert_eq!(lamp(&store), (Some(Side::Away), at));
}

#[test]
fn a_real_goal_inside_the_settle_window_does_not_light() {
    // The accepted cost of the flicker rule: indistinguishable from a
    // restore, so it stays dark.
    let mut store = Store::new();
    poll_score(&mut store, 0, 0, 0);
    poll_score(&mut store, 1, 0, 10_000);
    poll_score(&mut store, 0, 0, 20_000);
    poll_score(&mut store, 1, 0, 20_000 + LAMP_SETTLE_MS - 1);
    assert_eq!(lamp(&store), (Some(Side::Away), 10_000));
}

#[test]
fn the_first_commit_of_a_game_never_lights_its_goals() {
    let mut store = Store::new();
    poll_score(&mut store, 3, 2, 1_000);
    assert_eq!(lamp(&store), (None, 0));
}

#[test]
fn rotating_away_and_back_is_a_first_look_again() {
    let mut store = Store::new();
    poll_score(&mut store, 1, 0, 0);
    poll_score(&mut store, 2, 0, 5_000);
    assert_eq!(lamp(&store), (Some(Side::Away), 5_000));

    // Another game on screen, and a goal here meanwhile.
    let (league, bytes) = fixture("basketball/nba/in_progress");
    let other = WireFeed.detail(league.sport, &bytes).unwrap();
    store.commit_detail(&league, &other, Logos::default(), 10_000, clock());
    poll_score(&mut store, 3, 0, 15_000);
    assert_eq!(lamp(&store), (None, 0), "a goal on the board is old news");

    // And the mark was re-taken there: the next goal is measured from it.
    poll_score(&mut store, 4, 0, 20_000);
    assert_eq!(lamp(&store), (Some(Side::Away), 20_000));
}

#[test]
fn both_sides_rising_in_one_poll_light_the_newest_goal() {
    let goals = [
        goal(Side::Home, hockey::GoalTag::Goal, 2, 100),
        goal(Side::Away, hockey::GoalTag::Goal, 2, 130),
    ];
    let mut store = Store::new();
    poll_score(&mut store, 0, 0, 0);
    let live = hockey::Live {
        away: nhl_team("DET", 1),
        home: nhl_team("MTL", 1),
        ..nhl_live(&goals)
    };
    commit_live(&mut store, live, 5_000);
    assert_eq!(lamp(&store), (Some(Side::Away), 5_000));

    // No goals to ask: home.
    poll_score(&mut store, 2, 2, 10_000);
    assert_eq!(lamp(&store), (Some(Side::Home), 10_000));
}

#[test]
fn shootout_scores_never_light_the_lamp() {
    let mut store = Store::new();
    let shootout = |away, home| hockey::Live {
        period: 5,
        away: nhl_team("DAL", away),
        home: nhl_team("FLA", home),
        ..nhl_live(&[])
    };
    commit_live(&mut store, shootout(3, 3), 0);
    // ESPN's live score already carrying the winner's +1.
    commit_live(&mut store, shootout(3, 4), 5_000);
    assert_eq!(lamp(&store), (None, 0));
}

// -- The shootout (§3.8) ---------------------------------------------------

fn attempts(taken: u8, scored: u16) -> hockey::ShootoutAttempts {
    hockey::ShootoutAttempts { taken, scored }
}

/// DAL at FLA, 2025-11-01, tied 3-3 into a shootout FLA shot first in.
fn shootout_view(
    away: hockey::ShootoutAttempts,
    home: hockey::ShootoutAttempts,
    next_shooter: Option<Side>,
) -> crate::snapshot::ShootoutView {
    let mut store = Store::new();
    let live = hockey::Live {
        period: 5,
        clock: "0:00",
        away: nhl_team("DAL", 3),
        home: nhl_team("FLA", 3),
        strength: None,
        shootout: Some(hockey::Shootout {
            away,
            home,
            next_shooter,
        }),
        ..nhl_live(&[])
    };
    commit_live(&mut store, live, 0);
    let view = &store.snapshot().hockey_live;
    assert_eq!(
        (view.away_score, view.home_score),
        (3, 3),
        "the game score stays the tie"
    );
    view.shootout.clone().expect("a shootout view")
}

use ShotMark::{Missed, Next, Pending, Scored};

#[test]
fn the_shootout_rows_mark_each_attempt_and_the_next_shooter() {
    // Before the first attempt: three rounds to come, FLA up.
    let view = shootout_view(attempts(0, 0), attempts(0, 0), Some(Side::Home));
    assert_eq!(view.away.marks.as_slice(), &[Pending, Pending, Pending]);
    assert_eq!(view.home.marks.as_slice(), &[Next, Pending, Pending]);
    assert_eq!((view.away.tally, view.home.tally), (0, 0));

    // The gallery's moment: FLA scored its third, DAL shoots to stay alive.
    let view = shootout_view(attempts(2, 0), attempts(3, 0b100), Some(Side::Away));
    assert_eq!(view.away.marks.as_slice(), &[Missed, Missed, Next]);
    assert_eq!(view.home.marks.as_slice(), &[Missed, Missed, Scored]);
    assert_eq!((view.away.tally, view.home.tally), (0, 1));

    // Over: no next shooter.
    let view = shootout_view(attempts(3, 0), attempts(3, 0b100), None);
    assert_eq!(view.away.marks.as_slice(), &[Missed, Missed, Missed]);
    assert_eq!(view.home.marks.as_slice(), &[Missed, Missed, Scored]);

    // Decided after two rounds: the third is never shot, and still shown.
    let view = shootout_view(attempts(2, 0b11), attempts(2, 0), None);
    assert_eq!(view.away.marks.as_slice(), &[Scored, Scored, Pending]);
    assert_eq!(view.home.marks.as_slice(), &[Missed, Missed, Pending]);
    assert_eq!((view.away.tally, view.home.tally), (2, 0));
}

#[test]
fn sudden_death_shows_the_newest_seven_rounds_in_step() {
    // Nine rounds each, the tenth under way with DAL up. The window covers
    // rounds 4-10 on both rows, so a column stays a round.
    let view = shootout_view(
        attempts(9, 0b1_0000_0001),
        attempts(9, 0b0_0000_0001),
        Some(Side::Away),
    );
    assert_eq!(
        view.away.marks.as_slice(),
        &[Missed, Missed, Missed, Missed, Missed, Scored, Next]
    );
    assert_eq!(
        view.home.marks.as_slice(),
        &[Missed, Missed, Missed, Missed, Missed, Missed]
    );
    // The tally counts every attempt, not just the visible ones.
    assert_eq!((view.away.tally, view.home.tally), (2, 1));

    // The wire's sixteen-attempt ceiling: the markers freeze, the tally holds.
    let view = shootout_view(attempts(16, 0x8001), attempts(16, 0x0001), None);
    assert_eq!(view.away.marks.len(), crate::snapshot::SHOOTOUT_SLOTS);
    assert_eq!(view.away.marks.last(), Some(&Scored));
    assert_eq!((view.away.tally, view.home.tally), (2, 1));
}

#[test]
fn only_the_regular_season_shootout_period_draws_the_shootout() {
    // A shootout group beside a playoff period 5 — a second overtime — is a
    // backend bug, and the regular layout is what draws.
    let mut store = Store::new();
    let live = hockey::Live {
        period: 5,
        playoffs: true,
        shootout: Some(hockey::Shootout {
            away: attempts(1, 0),
            home: attempts(1, 1),
            next_shooter: Some(Side::Away),
        }),
        ..nhl_live(&[])
    };
    commit_live(&mut store, live, 0);
    assert!(store.snapshot().hockey_live.shootout.is_none());
}

// -- Pregame (§3.9) --------------------------------------------------------

#[test]
fn a_hockey_pregame_stacks_three_record_columns_and_names_the_goalies() {
    let pregame = hockey::Pregame {
        game_id: "401874176",
        start_time: 1_781_481_600,
        venue: "T-Mobile Arena",
        info_secondary: "Stanley Cup Final - Game 6 - BUF leads series 3-2",
        playoffs: true,
        away: hockey::PregameTeam {
            abbreviation: "CAR",
            colors: scoreboard_wire::TeamColors {
                primary: 0x00_C8_10_2E,
                alternate: 0,
            },
            record: Some(hockey::Record {
                wins: 53,
                losses: 22,
                ot_losses: 7,
            }),
            goalie: Some("F. Andersen"),
        },
        home: hockey::PregameTeam {
            abbreviation: "VGK",
            colors: scoreboard_wire::TeamColors {
                primary: 0x00_34_40_43,
                alternate: 0,
            },
            record: None,
            goalie: None,
        },
    };
    let mut store = Store::new();
    let detail = GameDetail::Hockey(hockey::Game::Pregame(pregame));
    store.commit_detail(&nhl(), &detail, Logos::default(), 0, clock());
    let view = &store.snapshot().pregame;
    assert_eq!(store.snapshot().mode, Mode::Pregame);
    assert_eq!(view.sport, Sport::Hockey);
    assert_eq!(
        view.away.record,
        Some(snapshot::Record {
            wins: 53,
            losses: 22,
            ot_losses: Some(7),
        })
    );
    assert_eq!(view.home.record, None);
    assert_eq!(view.away.line.as_str(), "F. Andersen");
    assert_eq!(view.home.line.as_str(), "");
    assert_eq!(view.info_primary.as_str(), "T-Mobile Arena");
    // The longest playoff line ESPN produced, whole.
    assert_eq!(
        view.info_secondary.as_str(),
        "STANLEY CUP FINAL - GAME 6 - BUF LEADS SERIES 3-2"
    );
}

/// NBA.md §3.8 (D10): the note and, in the playoffs, the series reach the
/// info cycle's second phase. Every layer upstream carried the line from the
/// first NBA release while this one dropped it, and the corpus's only NBA
/// pregame has no note, so nothing noticed.
#[test]
fn a_basketball_pregame_shows_its_note_and_series_as_the_second_line() {
    let team = |abbreviation, line| basketball::PregameTeam {
        abbreviation,
        colors: scoreboard_wire::TeamColors {
            primary: 0x00_1D_42_8A,
            alternate: 0,
        },
        record: Some(scoreboard_wire::Record { wins: 1, losses: 2 }),
        line: Some(line),
    };
    let pregame = |info_secondary| basketball::Pregame {
        game_id: "401859966",
        start_time: 1_781_481_600,
        venue: "Madison Square Garden",
        info_secondary,
        away: team("SA", "+3.5  +140"),
        home: team("NY", "-3.5  -165"),
    };
    let commit = |game| {
        let mut store = Store::new();
        let detail = GameDetail::Basketball(basketball::Game::Pregame(game));
        store.commit_detail(&nba_league(), &detail, Logos::default(), 0, clock());
        store
    };

    let store = commit(pregame("NBA FINALS - GAME 4 - NY LEADS SERIES 2-1"));
    let view = &store.snapshot().pregame;
    assert_eq!(store.snapshot().mode, Mode::Pregame);
    assert_eq!(view.info_primary.as_str(), "Madison Square Garden");
    assert_eq!(
        view.info_secondary.as_str(),
        "NBA FINALS - GAME 4 - NY LEADS SERIES 2-1"
    );
    assert_eq!(view.away.line.as_str(), "+3.5  +140");

    // A night with no note leaves the phase empty, and the cycle skips it.
    let store = commit(pregame(""));
    assert_eq!(store.snapshot().pregame.info_secondary.as_str(), "");
}

#[test]
fn a_hockey_goal_or_penalty_flashes_through_the_shared_rule() {
    let mut store = Store::new();
    let play = scoreboard_wire::LastPlay {
        id: "401891781-114",
        text: "GOAL! Mika Zibanejad (2) Wrist Shot",
    };
    let live = hockey::Live {
        last_play: Some(play),
        ..nhl_live(&[])
    };
    commit_live(&mut store, live, 1_000);
    commit_live(&mut store, live, 6_000);
    let flash = &store.snapshot().play;
    assert_eq!(flash.text.as_str(), "GOAL! Mika Zibanejad (2) Wrist Shot");
    assert_eq!(flash.updated_ms, 1_000, "one play flashes once");
}

// =========================================================================
// The corpus sweep
// =========================================================================

/// Every golden decodes, builds, and lands in the mode its state implies.
#[test]
fn every_fixture_builds_a_sane_view() {
    for (name, bytes) in corpus() {
        let league = league_of(&name);
        let detail = WireFeed
            .detail(league.sport, &bytes)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut store = Store::new();
        store.commit_detail(&league, &detail, Logos::default(), 1_000, clock());
        let snapshot = store.snapshot();

        let expected = match (detail.state(), league.sport) {
            (GameState::Pregame, _) => Mode::Pregame,
            (GameState::Final, Sport::Soccer) => Mode::SoccerFinal,
            (GameState::Final, Sport::Hockey) => Mode::HockeyFinal,
            (GameState::Final, Sport::Basketball) => Mode::BasketballFinal,
            (GameState::Final, _) => Mode::Final,
            (GameState::Live, Sport::Mlb) => Mode::MlbLive,
            (GameState::Live, Sport::Basketball) => Mode::BasketballLive,
            (GameState::Live, Sport::Hockey) => Mode::HockeyLive,
            (GameState::Live, Sport::Football) => Mode::FootballLive,
            (GameState::Live, Sport::Soccer) => Mode::SoccerLive,
        };
        assert_eq!(snapshot.mode, expected, "{name}");
        assert_eq!(snapshot.game_id.as_str(), detail.game_id(), "{name}");
        assert_eq!(snapshot.animation_start_ms, 1_000, "{name}");
        // One commit for the view, plus one more when a live game brought a
        // play line with it.
        assert!((1..=2).contains(&snapshot.commit_seq), "{name}");

        if expected == Mode::Final {
            let view = &snapshot.linescore_final;
            assert_eq!(view.header_row.len(), view.away_row.len(), "{name}");
            assert_eq!(view.header_row.len(), view.home_row.len(), "{name}");
            assert!(!view.final_text.is_empty(), "{name}");
        }
    }
}

/// Spot checks against the values the JSON fixtures carry, so a plausible-but-
/// wrong build cannot pass the shape checks above.
#[test]
fn the_spot_checked_fixtures_carry_the_values_espn_sent() {
    let store = committed("mlb/live_inning");
    let view = &store.snapshot().mlb_live;
    assert_eq!(view.inning_text.as_str(), "8th");
    assert_eq!(view.half, mlb::InningHalf::Top);
    assert_eq!((view.balls, view.strikes, view.outs), (1, 2, 2));
    assert_eq!((view.away_score, view.home_score), (5, 2));
    assert!(view.has_at_bat);
    assert_eq!(view.pitcher.as_str(), "A. Nunez");
    assert_eq!(view.batter.as_str(), "M. Amaya");
    assert!(view.bases.first && !view.bases.second && !view.bases.third);
    // Top of the inning: the away side bats, the home side pitches.
    assert_eq!(view.bat_color, Some(Rgb888(0x0E_3386).brightened()));
    assert_eq!(view.pitch_color, Some(Rgb888(0xDF_4601).brightened()));
    assert_eq!(
        store.snapshot().play.text.as_str(),
        "Pitch 3 : Strike 2 Swinging"
    );

    let store = committed("mlb/final");
    let view = &store.snapshot().linescore_final;
    assert_eq!((view.away_score, view.home_score), (4, 3));
    assert!(!view.home_won);
    assert_eq!(view.away_row.len() / 3, 9);
    assert_eq!(view.away_row.as_str(), " 0  0  2  0  0  1  1  0  0 ");
    assert_eq!(view.home_row.as_str(), " 2  0  1  0  0  0  0  0  0 ");

    let store = committed("basketball/nba/in_progress");
    let view = &store.snapshot().basketball_live;
    assert_eq!(view.phase_text.as_str(), "Q2");
    assert_eq!(view.clock_text.as_str(), "11:32");
    assert!(!view.clock_low);
    assert_eq!((view.away_score, view.home_score), (26, 30));
    // The scoreboard's own last play is a made jumper, which NBA.md §3.7
    // never flashes; the flash is the summary's newest eligible play, the
    // Knicks' timeout earlier in the quarter.
    assert_eq!(store.snapshot().play.text.as_str(), "Knicks Full timeout");

    let store = committed("football/nfl/in_progress");
    let view = &store.snapshot().football_live;
    assert_eq!(view.situation_text.as_str(), "2ND & 7");
    assert_eq!(view.away_timeouts, Some(2));
    assert_eq!(view.home_timeouts, Some(3));
    assert_eq!(
        view.situation.map(|situation| situation.possession),
        Some(scoreboard_wire::Side::Home)
    );

    let store = committed("soccer/fifa.world/full_time");
    let view = &store.snapshot().soccer_final;
    assert_eq!(view.ft_text.as_str(), "FULL TIME");
    let store = committed("soccer/fifa.world/final_after_penalties");
    assert_eq!(store.snapshot().soccer_final.ft_text.as_str(), "PENALTIES");
    let store = committed("soccer/fifa.world/final_after_extra_time");
    assert_eq!(store.snapshot().soccer_final.ft_text.as_str(), "AET");
}

/// The bound test. Measures the corpus the way `backend/src/wire_corpus.rs`
/// does — that module's `corpus_string_maxima` is the source of truth for the
/// numbers — and checks each class against the snapshot bound sized from it.
#[test]
fn every_string_bound_clears_the_corpus() {
    let mut max = Maxima(BTreeMap::new());

    for (name, bytes) in corpus() {
        let league = league_of(&name);
        let detail = WireFeed.detail(league.sport, &bytes).unwrap();
        max.note("game id", detail.game_id());
        let (away, home) = detail.abbreviations();
        max.note("abbreviation", away);
        max.note("abbreviation", home);

        match detail {
            GameDetail::Mlb(mlb::Game::Live(game)) => {
                if let Some(at_bat) = game.at_bat {
                    max.note("player name", at_bat.pitcher);
                    max.note("player name", at_bat.batter);
                }
                max.note("play id", game.last_play.id);
                max.note("play text", game.last_play.text);
            }
            GameDetail::Mlb(mlb::Game::Pregame(game)) => {
                max.note("info primary", game.venue);
                if let Some(weather) = game.weather {
                    max.note("info secondary", weather.condition);
                }
                for pitcher in [game.away.probable_pitcher, game.home.probable_pitcher]
                    .into_iter()
                    .flatten()
                {
                    max.note("team line", pitcher);
                }
            }
            GameDetail::Basketball(basketball::Game::Live(game)) => {
                max.note("clock", game.clock);
                if let Some(play) = game.last_play {
                    max.note("play id", play.id);
                    max.note("play text", play.text);
                }
                if let Some(score) = game.newest_score {
                    // The caption adds " NN" to the name; the bound has room.
                    max.note_len("player name", score.scorer.len() + 3);
                }
            }
            GameDetail::Basketball(basketball::Game::Pregame(game)) => {
                max.note("info primary", game.venue);
                for line in [game.away.line, game.home.line].into_iter().flatten() {
                    max.note("team line", line);
                }
            }
            GameDetail::Hockey(hockey::Game::Live(game)) => {
                max.note("clock", game.clock);
                max.note("player name", game.last_scorer);
                if let Some(play) = game.last_play {
                    max.note("play id", play.id);
                    max.note("play text", play.text);
                }
            }
            GameDetail::Hockey(hockey::Game::Pregame(game)) => {
                max.note("info primary", game.venue);
                max.note("info secondary", game.info_secondary);
                for goalie in [game.away.goalie, game.home.goalie].into_iter().flatten() {
                    max.note("team line", goalie);
                }
            }
            // The line score is collapsed to at most five columns (§3.10), so
            // its raw length bounds nothing here.
            GameDetail::Hockey(hockey::Game::Final(game)) => {
                for star in game.stars.iter().flatten() {
                    max.note("player name", star.name);
                }
                if let Some(series) = game.series {
                    max.note("series", series);
                }
            }
            GameDetail::Football(football::Game::Live(game)) => {
                max.note("clock", game.clock);
                if let Some(play) = game.last_play {
                    max.note("play id", play.id);
                    max.note("play text", play.text);
                }
            }
            GameDetail::Football(football::Game::Pregame(game)) => {
                max.note("info primary", league.display_name.as_str());
                max.note("info secondary", game.venue);
                for line in [game.away.line, game.home.line].into_iter().flatten() {
                    max.note("team line", line);
                }
            }
            GameDetail::Soccer(soccer::Game::Live(game)) => {
                if let Some(event) = game.last_event {
                    max.note("clock", event.clock);
                    max.note("player name", event.athlete);
                }
                if let Some(commentary) = game.commentary {
                    max.note("play id", commentary.id);
                    max.note("play text", commentary.text);
                }
            }
            GameDetail::Soccer(soccer::Game::Pregame(game)) => {
                max.note("info primary", league.display_name.as_str());
                max.note("info secondary", game.venue);
                max.note("team line", game.away.abbreviation);
            }
            GameDetail::Soccer(soccer::Game::Final(game)) => {
                max.note("scorers", game.away.scorers);
                max.note("scorers", game.home.scorers);
            }
            GameDetail::Mlb(mlb::Game::Final(game)) => {
                max.note_periods(game.away.line_score.len());
                max.note_periods(game.home.line_score.len());
            }
            GameDetail::Basketball(basketball::Game::Final(game)) => {
                max.note_periods(game.away.line_score.len());
                max.note_periods(game.home.line_score.len());
                for leader in game
                    .leaders
                    .iter()
                    .flat_map(|leaders| [leaders.points, leaders.rebounds, leaders.assists])
                {
                    // The row adds " NNN" to the name; the bound has room.
                    max.note_len("player name", leader.name.len() + 4);
                }
                if let Some(series) = game.series {
                    max.note("series", series);
                }
            }
            GameDetail::Football(football::Game::Final(game)) => {
                max.note_periods(game.away.line_score.len());
                max.note_periods(game.home.line_score.len());
            }
        }
    }

    let bounds: &[(&str, usize)] = &[
        ("abbreviation", snapshot::ABBR),
        ("clock", snapshot::CLOCK),
        ("game id", snapshot::GAME_ID),
        ("info primary", snapshot::INFO),
        // The temperature prefix ("100F ") shares this field.
        ("info secondary", snapshot::WEATHER - 5),
        ("play id", snapshot::PLAY_ID),
        ("play text", snapshot::PLAY_TEXT),
        ("player name", snapshot::PLAYER),
        ("scorers", snapshot::SCORERS),
        ("series", snapshot::SERIES),
        ("team line", snapshot::TEAM_LINE),
        // Columns, not bytes: three chars each.
        ("periods", snapshot::LINESCORE / 3),
    ];
    for (class, observed) in &max.0 {
        let (_, bound) = bounds
            .iter()
            .find(|(name, _)| name == class)
            .unwrap_or_else(|| panic!("no bound declared for {class}"));
        assert!(
            observed <= bound,
            "{class}: the corpus reaches {observed}, the bound is {bound}"
        );
    }
    let measured: Vec<&str> = max.0.keys().copied().collect();
    let mut declared: Vec<&str> = bounds.iter().map(|(class, _)| *class).collect();
    declared.sort_unstable();
    assert_eq!(
        measured, declared,
        "every bound must be exercised by the corpus"
    );
}

/// A struct rather than closures so the per-sport arms can interleave string
/// and line-score measurements without fighting the borrow checker (the same
/// shape `wire_corpus.rs` settled on).
struct Maxima(BTreeMap<&'static str, usize>);

impl Maxima {
    fn note(&mut self, class: &'static str, text: &str) {
        self.note_len(class, text.len());
    }

    fn note_periods(&mut self, periods: usize) {
        self.note_len("periods", periods);
    }

    fn note_len(&mut self, class: &'static str, len: usize) {
        let entry = self.0.entry(class).or_default();
        *entry = (*entry).max(len);
    }
}

/// The budget lines this crate owns, asserted so a field added without thought
/// shows up as a failing test rather than as silent RAM.
#[test]
fn the_snapshot_stays_inside_its_budget_line() {
    assert_eq!(ScoreboardSnapshot::SIZE, 3_776);
    assert_eq!(crate::SnapshotChannel::SIZE, 11_336);
    assert_eq!(Slate::SIZE, 4_816);
}

// =========================================================================
// The poller's pure half (`poll`)
// =========================================================================

use crate::poll::{
    self, Answer, Course, DETAIL_LINE_CHARS, Due, ErrorScreen, FailureTracker, Friendly,
    MAX_FAILURES, PIN_ABSENCE_MS, PINNED_LIST_REFRESH_MS, Pacer, Plan, PollError, SkipKind,
    SkipMachine, SkipVerdict, TURN_HOLD_MS, TURN_SETTLE_MS, Target, Tick, Transport, TurnSettle,
    Turned, Verdict, Wake,
};

fn error_lines(screen: &ErrorScreen) -> Vec<String> {
    screen.lines().map(ToString::to_string).collect()
}

#[test]
fn every_error_maps_to_the_kind_and_detail_poller_py_showed() {
    fn shown(error: &PollError) -> (String, String) {
        let Friendly { kind, detail } = poll::friendly(error);
        (kind.as_str().to_string(), detail.as_str().to_string())
    }

    assert_eq!(
        shown(&PollError::Timeout),
        ("Timeout".to_string(), "backend not responding".to_string())
    );
    assert_eq!(
        shown(&PollError::http(503, "upstream_unavailable")),
        ("HTTP 503".to_string(), "upstream_unavailable".to_string())
    );
    assert_eq!(
        shown(&PollError::Transport(Transport::Dns)),
        (
            "Network error".to_string(),
            "cannot resolve backend".to_string()
        )
    );

    // The decode arm leads with the byte offset, which on a device is often the
    // only clue available.
    let error = mlb::decode(&[9, 1]).expect_err("version 9 is not the wire format");
    let (kind, detail) = shown(&PollError::Decode(error));
    assert_eq!(kind, "Bad response");
    assert!(
        detail.starts_with("@0: unsupported wire version 9"),
        "{detail}"
    );
}

/// `_raise_api_error` defaulted `error` to `unknown_error` when the body was
/// not a JSON object, and the panel showed that word rather than a blank line.
#[test]
fn an_error_body_with_no_code_still_names_something() {
    let Friendly { kind, detail } = poll::friendly(&PollError::http(500, ""));
    assert_eq!(kind.as_str(), "HTTP 500");
    assert_eq!(detail.as_str(), "unknown_error");
}

#[test]
fn the_error_screen_appears_on_the_fifth_failure_and_not_before() {
    let mut tracker = FailureTracker::new();
    for expected in 1..MAX_FAILURES {
        let failure = tracker.record_failure(1_000, &PollError::Timeout);
        assert_eq!(failure.streak, expected);
        assert!(failure.screen.is_none(), "streak {expected} showed a screen");
    }
    let failure = tracker.record_failure(1_000, &PollError::Timeout);
    assert_eq!(failure.streak, MAX_FAILURES);
    let screen = failure.screen.expect("the fifth failure shows the screen");
    assert_eq!(
        error_lines(&screen),
        vec!["Timeout", "backend not responding", "failing for 0m"]
    );
}

/// Every failure past the fifth rebuilds the screen, so the age line keeps
/// counting rather than freezing at the minute the streak crossed.
#[test]
fn the_age_line_counts_from_the_first_failure_of_the_streak() {
    let mut tracker = FailureTracker::new();
    for _ in 0..MAX_FAILURES {
        tracker.record_failure(60_000, &PollError::Timeout);
    }
    let failure = tracker.record_failure(60_000 + 7 * 60_000, &PollError::Timeout);
    let screen = failure.screen.expect("still failing, still showing");
    assert_eq!(error_lines(&screen).last().unwrap(), "failing for 7m");
}

#[test]
fn a_long_detail_takes_two_lines_and_the_screen_still_fits() {
    let error = soccer::decode(&[2, 1, 4]).expect_err("truncated soccer live game");
    let mut tracker = FailureTracker::new();
    let mut failure = tracker.record_failure(0, &PollError::Decode(error));
    for _ in 1..MAX_FAILURES {
        failure = tracker.record_failure(0, &PollError::Decode(error));
    }
    let screen = failure.screen.expect("the fifth failure shows the screen");
    let shown = error_lines(&screen);
    assert_eq!(shown.len(), snapshot::ERROR_LINES);
    assert_eq!(shown[0], "Bad response");
    assert!(
        shown[1].chars().count() <= DETAIL_LINE_CHARS,
        "first detail line overflows: {:?}",
        shown[1]
    );
    // The two detail lines are consecutive slices of one string, not two
    // independent renderings of it.
    let rejoined = format!("{}{}", shown[1], shown[2]);
    let Friendly { detail, .. } = poll::friendly(&PollError::Decode(error));
    assert!(detail.as_str().starts_with(&rejoined), "{rejoined:?}");
    assert_eq!(shown[3], "failing for 0m");
}

#[test]
fn a_success_reports_the_streak_it_ended_exactly_once() {
    let mut tracker = FailureTracker::new();
    assert_eq!(tracker.record_success(), None);
    tracker.record_failure(0, &PollError::Timeout);
    tracker.record_failure(0, &PollError::Timeout);
    assert_eq!(tracker.record_success(), Some(2));
    assert_eq!(tracker.record_success(), None);
    assert_eq!(tracker.streak(), 0);
}

#[test]
fn the_error_screen_reaches_the_panel_under_the_api_error_title() {
    let mut tracker = FailureTracker::new();
    let mut failure = tracker.record_failure(0, &PollError::Timeout);
    for _ in 1..MAX_FAILURES {
        failure = tracker.record_failure(0, &PollError::Timeout);
    }
    let mut store = Store::new();
    store.finish_startup(StartupExit::Mode(Mode::Idle));
    failure.screen.expect("shown by now").commit(&mut store);

    let snapshot = store.snapshot();
    assert_eq!(snapshot.mode, Mode::Error);
    assert_eq!(snapshot.error.title.as_str(), poll::ERROR_TITLE);
    assert_eq!(snapshot.error.lines[0].as_str(), "Timeout");
}

// -- The error screen coming down -------------------------------------------

/// A store with a pregame card for `game_id` on it.
fn showing_a_game(game_id: &str) -> Store {
    let mut store = Store::new();
    store.finish_startup(StartupExit::Mode(Mode::Idle));
    let pregame = mlb_free_pregame(game_id, 1_721_260_000);
    store.commit_pregame(&pregame, Logos::default(), 1_000, clock());
    store
}

/// What is on the panel, without the two things a screen going up over it
/// and coming down again is allowed to change.
fn screen(store: &Store) -> ScoreboardSnapshot {
    let mut snapshot = store.snapshot().clone();
    snapshot.commit_seq = 0;
    snapshot.error = crate::snapshot::ErrorView::new();
    snapshot
}

#[test]
fn the_error_screen_comes_down_to_the_game_screen_it_went_up_over() {
    let mut store = showing_a_game("g");
    let before = screen(&store);
    assert_eq!(before.mode, Mode::Pregame);

    // Up, and committed again at each failed poll that follows, as the
    // poller does to keep its minutes counting.
    store.set_error("API ERROR", &["Timeout", "failing for 2m"]);
    store.set_error("API ERROR", &["Timeout", "failing for 3m"]);
    store.set_error("API ERROR", &["Timeout", "failing for 3m"]);
    assert_eq!(store.mode(), Mode::Error);

    let seq = store.commit_seq();
    assert!(store.lift_error());
    assert_eq!(
        screen(&store),
        before,
        "the same screen, animation clock and all"
    );
    assert_ne!(store.commit_seq(), seq, "and a commit, so it is drawn");

    // Once. There is no error screen to take down now.
    let seq = store.commit_seq();
    assert!(!store.lift_error());
    assert_eq!(store.commit_seq(), seq);
}

#[test]
fn an_error_screen_over_anything_but_a_game_stays_up() {
    // The boot screen.
    let mut store = Store::new();
    store.set_error("API ERROR", &["Timeout"]);
    assert!(!store.lift_error());
    assert_eq!(store.mode(), Mode::Error);

    // Idle, before the first poll has put anything up.
    let mut store = Store::new();
    store.finish_startup(StartupExit::Mode(Mode::Idle));
    store.set_error("API ERROR", &["Timeout"]);
    assert!(!store.lift_error());
    assert_eq!(store.mode(), Mode::Error);

    // `No games`, though a game was on the panel before that.
    let mut store = showing_a_game("g");
    store.set_mode(Mode::NoGames);
    store.set_error("API ERROR", &["Timeout"]);
    assert!(!store.lift_error());
    assert_eq!(store.mode(), Mode::Error);

    // An update's progress bar, which the failed download left behind: not
    // the bar, and not the game from before the bar either.
    let mut store = showing_a_game("g");
    store.set_updating_progress(40, "abc1234");
    store.set_error("API ERROR", &["Timeout"]);
    assert!(!store.lift_error());
    assert_eq!(store.mode(), Mode::Error);
}

#[test]
fn a_game_committed_over_the_error_screen_leaves_nothing_to_lift() {
    let mut store = showing_a_game("g");
    store.set_error("API ERROR", &["Timeout"]);
    let next = mlb_free_pregame("h", 1_721_260_000);
    store.commit_pregame(&next, Logos::default(), 9_000, clock());
    assert_eq!(store.mode(), Mode::Pregame);
    assert!(!store.lift_error());
    assert_eq!(store.snapshot().game_id.as_str(), "h");

    // The next error goes up over that game, and comes down to it.
    store.set_error("API ERROR", &["Timeout"]);
    assert!(store.lift_error());
    assert_eq!(store.mode(), Mode::Pregame);
    assert_eq!(store.snapshot().game_id.as_str(), "h");
}

#[test]
fn every_mode_is_a_games_screen_or_the_boards_own() {
    for mode in [
        Mode::Idle,
        Mode::Startup,
        Mode::NoGames,
        Mode::Setup,
        Mode::Error,
        Mode::Updating,
    ] {
        assert!(!mode.is_game(), "{mode:?}");
    }
    for mode in [
        Mode::MlbLive,
        Mode::Pregame,
        Mode::Final,
        Mode::SoccerLive,
        Mode::SoccerFinal,
        Mode::BasketballLive,
        Mode::BasketballFinal,
        Mode::FootballLive,
        Mode::HockeyLive,
        Mode::HockeyFinal,
    ] {
        assert!(mode.is_game(), "{mode:?}");
    }
}

// -- The update check a new error screen owes -----------------------------

/// Fail `polls` times and say which of them owed an update check, by streak.
fn checks_owed(tracker: &mut FailureTracker, polls: u32, error: &PollError) -> Vec<u32> {
    (0..polls)
        .map(|_| tracker.record_failure(0, error))
        .filter(poll::Failure::owes_update_check)
        .map(|failure| failure.streak)
        .collect()
}

#[test]
fn the_failure_that_puts_the_screen_up_owes_one_update_check() {
    let mut tracker = FailureTracker::new();
    let mut screens = 0;
    for _ in 0..MAX_FAILURES {
        let failure = tracker.record_failure(0, &PollError::Timeout);
        screens += u32::from(failure.screen.is_some());
        // Not before the screen, and with its first appearance.
        assert_eq!(
            failure.owes_update_check(),
            screens == 1,
            "streak {}",
            failure.streak
        );
    }
    assert_eq!(screens, 1);
}

/// The no-loop rule. The check's answer never reaches the tracker, so whatever
/// it was — current, disabled, a dev build, an error — the polls that go on
/// failing behind it carry a screen and owe nothing.
#[test]
fn a_screen_that_stays_up_does_not_ask_again() {
    let mut tracker = FailureTracker::new();
    assert_eq!(
        checks_owed(&mut tracker, MAX_FAILURES, &PollError::Timeout),
        vec![MAX_FAILURES]
    );
    // A day of failed polls at the default interval.
    for _ in 0..2_880 {
        let failure = tracker.record_failure(0, &PollError::Timeout);
        assert!(failure.screen.is_some(), "the screen left the panel");
        assert!(
            !failure.owes_update_check(),
            "asked again at streak {}",
            failure.streak
        );
    }
}

#[test]
fn recovering_and_failing_again_asks_again() {
    let mut tracker = FailureTracker::new();
    assert_eq!(
        checks_owed(&mut tracker, MAX_FAILURES + 3, &PollError::Timeout),
        vec![MAX_FAILURES]
    );
    assert_eq!(tracker.record_success(), Some(MAX_FAILURES + 3));
    assert_eq!(
        checks_owed(&mut tracker, MAX_FAILURES + 3, &PollError::Timeout),
        vec![MAX_FAILURES],
        "a second outage is a second chance that the fix has been published"
    );
}

/// A backend restart or a Wi-Fi hiccup, however often it repeats: the screen
/// never went up, so nothing was owed.
#[test]
fn a_streak_that_recovers_before_the_screen_owes_nothing() {
    let mut tracker = FailureTracker::new();
    for _ in 0..10 {
        assert!(checks_owed(&mut tracker, MAX_FAILURES - 1, &PollError::Timeout).is_empty());
        tracker.record_success();
    }
}

/// A removed route is a 404 and an outgrown wire version is a decode error;
/// both are the backend having moved on, and the device cannot tell either
/// from an ordinary outage.
#[test]
fn every_cause_of_the_screen_owes_the_check_not_only_a_decode_error() {
    let undecodable = mlb::decode(&[9, 1]).expect_err("version 9 is not the wire format");
    for error in [
        PollError::Decode(undecodable),
        PollError::http(404, "not_found"),
        PollError::http(503, "upstream_unavailable"),
        PollError::Timeout,
        PollError::Transport(Transport::Dns),
        PollError::Transport(Transport::BadUrl),
    ] {
        let mut tracker = FailureTracker::new();
        assert_eq!(
            checks_owed(&mut tracker, MAX_FAILURES + 2, &error),
            vec![MAX_FAILURES],
            "{error:?}"
        );
    }
}

// -- The skip machine -----------------------------------------------------

#[test]
fn a_press_that_lands_on_an_armed_skip_is_rejected_not_queued() {
    let mut machine = SkipMachine::new();
    assert_eq!(machine.request(SkipKind::Game), SkipVerdict::Armed);
    assert_eq!(machine.request(SkipKind::Game), SkipVerdict::Rejected);
    assert_eq!(machine.request(SkipKind::League), SkipVerdict::Rejected);
    // One advance, however many presses landed.
    assert_eq!(machine.consume(), Some(SkipKind::Game));
    assert_eq!(machine.consume(), None);
}

#[test]
fn a_press_that_lands_during_the_tick_it_started_is_also_rejected() {
    let mut machine = SkipMachine::new();
    machine.request(SkipKind::League);
    assert_eq!(machine.consume(), Some(SkipKind::League));
    // The tick is now in flight — `_poll_current`'s awaits are where a burst
    // of presses actually lands.
    assert_eq!(machine.request(SkipKind::Game), SkipVerdict::Rejected);
    assert!(machine.finish(), "the spinner is owed a teardown");
    assert_eq!(machine.request(SkipKind::Game), SkipVerdict::Armed);
}

#[test]
fn a_tick_with_no_skip_owes_no_teardown() {
    let mut machine = SkipMachine::new();
    assert_eq!(machine.consume(), None);
    assert!(!machine.finish());
}

// -- The knob's turns -----------------------------------------------------

#[test]
fn a_turn_is_fetched_once_the_knob_has_rested() {
    let mut turns = TurnSettle::new();
    assert!(!turns.pending());
    assert_eq!(turns.deadline_ms(), None);
    assert!(!turns.begin(1_000), "nothing turned, nothing owed");

    assert!(turns.turned(1_000), "the first click puts the spinner up");
    assert!(turns.pending());
    assert_eq!(turns.deadline_ms(), Some(1_000 + TURN_SETTLE_MS));
    assert!(
        !turns.begin(1_000 + TURN_SETTLE_MS - 1),
        "a tick that comes round early does not fetch for a hand still turning"
    );
    assert!(turns.pending());

    assert!(turns.begin(1_000 + TURN_SETTLE_MS));
    assert!(!turns.pending(), "the fetch is this tick's now");
    assert!(turns.finish(), "and its end takes the spinner down");
    assert!(!turns.finish(), "once");
}

#[test]
fn a_burst_of_clicks_is_one_gesture_and_one_fetch() {
    let mut turns = TurnSettle::new();
    // Eight clicks 60 ms apart: a knob being spun.
    let mut spinners = 0;
    let mut fetches = 0;
    for click in 0..8u64 {
        let now = 1_000 + click * 60;
        // A tick that happens to come round between clicks finds nothing due.
        fetches += usize::from(turns.begin(now));
        spinners += usize::from(turns.turned(now));
    }
    let last = 1_000 + 7 * 60;
    assert_eq!(spinners, 1, "the spinner goes up on the first click only");
    assert_eq!(fetches, 0, "and nothing is fetched while the knob moves");
    assert_eq!(turns.deadline_ms(), Some(last + TURN_SETTLE_MS));
    assert!(turns.begin(last + TURN_SETTLE_MS));
    assert!(turns.finish());
}

#[test]
fn a_click_during_the_fetch_keeps_the_spinner_for_the_fetch_it_is_owed() {
    let mut turns = TurnSettle::new();
    turns.turned(1_000);
    assert!(turns.begin(1_000 + TURN_SETTLE_MS));

    // The knob moves again while the game it had stopped on is on its way.
    assert!(
        !turns.turned(1_400),
        "the spinner is already up, so this click does not ask for it again"
    );
    assert!(
        !turns.finish(),
        "the tick's end must not take down a spinner a newer turn still owns"
    );
    assert!(turns.pending());
    assert!(turns.begin(1_400 + TURN_SETTLE_MS));
    assert!(turns.finish());
}

#[test]
fn a_tick_that_fetched_for_no_turn_owes_the_spinner_nothing() {
    let mut turns = TurnSettle::new();
    assert!(!turns.begin(5_000));
    assert!(!turns.finish());
    // And a turn that arrives during such a tick is still a gesture's start.
    assert!(turns.turned(5_100));
    assert!(!turns.finish(), "that tick was not this turn's fetch");
    assert!(turns.pending());
}

#[test]
fn a_turn_holds_a_ticks_fetch_back_until_it_is_five_seconds_old_and_no_longer() {
    let mut turns = TurnSettle::new();
    assert_eq!(turns.held_until_ms(), None);
    assert!(!turns.holding());

    // A knob that does not rest: a click every 200 ms.
    let began = 1_000;
    let mut now = began;
    while now < began + TURN_HOLD_MS {
        turns.turned(now);
        assert_eq!(
            turns.held_until_ms(),
            Some(began + TURN_HOLD_MS),
            "counted from the first click, whatever follows it"
        );
        // A tick that comes round meanwhile is not this turn's fetch, and
        // fetches nothing else either.
        assert!(!turns.begin(now + 100));
        assert!(turns.holding(), "at {now} ms");
        assert!(!turns.finish());
        now += 200;
    }

    // Five seconds on it is still turning, and holds nothing back.
    turns.turned(now);
    assert!(!turns.begin(now + 100), "it has not rested");
    assert!(!turns.holding());
    assert!(turns.pending(), "and is still owed a fetch of its own");
    assert!(!turns.finish(), "so the spinner stays");

    // When it does rest, that fetch is its own.
    assert!(turns.begin(now + TURN_SETTLE_MS));
    assert!(turns.finish());

    // The next turn has five seconds of its own.
    assert!(turns.turned(20_000));
    assert_eq!(turns.held_until_ms(), Some(20_000 + TURN_HOLD_MS));
    assert!(!turns.begin(20_100));
    assert!(turns.holding());
}

// -- What a tick does before it polls -------------------------------------

/// The shipped rotation period.
const ROTATION_MS: Millis = 60_000;

/// A pacer whose first tick is behind it: lists fetched and the dwell begun
/// at `now_ms`.
fn started(now_ms: Millis) -> Pacer {
    let mut pacer = Pacer::new();
    assert_eq!(
        pacer.plan(now_ms, ROTATION_MS, None, false, false),
        Plan::Start
    );
    pacer.listed(now_ms);
    pacer.moved(now_ms);
    pacer
}

#[test]
fn the_first_tick_starts_whatever_else_is_asked() {
    let pacer = Pacer::new();
    for (skip, jump, pinned) in [
        (None, false, false),
        (Some(SkipKind::Game), false, false),
        (None, true, true),
        (None, false, true),
    ] {
        assert_eq!(
            pacer.plan(0, ROTATION_MS, skip, jump, pinned),
            Plan::Start,
            "there are no lists yet to skip, jump or rotate through"
        );
    }
}

#[test]
fn an_unpinned_board_rotates_when_its_dwell_is_up_and_only_then() {
    let mut pacer = started(1_000);
    assert_eq!(
        pacer.plan(1_000 + ROTATION_MS - 1, ROTATION_MS, None, false, false),
        Plan::Poll
    );
    assert_eq!(
        pacer.plan(1_000 + ROTATION_MS, ROTATION_MS, None, false, false),
        Plan::Rotate
    );
    // A rotation whose refresh failed never reports itself, so it is still
    // owed on the next tick.
    assert_eq!(
        pacer.plan(
            1_000 + ROTATION_MS + 30_000,
            ROTATION_MS,
            None,
            false,
            false
        ),
        Plan::Rotate
    );
    pacer.listed(100_000);
    pacer.moved(100_000);
    assert_eq!(
        pacer.plan(100_000 + ROTATION_MS - 1, ROTATION_MS, None, false, false),
        Plan::Poll
    );
}

#[test]
fn a_pinned_board_never_rotates_and_refreshes_its_lists_on_their_own_timer() {
    let mut pacer = started(0);
    // Long past its dwell, and pinned: BACKLOG 133's board. It stays, and its
    // lists are refreshed all the same.
    assert_eq!(
        pacer.plan(PINNED_LIST_REFRESH_MS - 1, ROTATION_MS, None, false, true),
        Plan::Poll
    );
    assert_eq!(
        pacer.plan(PINNED_LIST_REFRESH_MS, ROTATION_MS, None, false, true),
        Plan::Refresh
    );
    pacer.listed(PINNED_LIST_REFRESH_MS);
    assert_eq!(
        pacer.plan(
            PINNED_LIST_REFRESH_MS + 30_000,
            ROTATION_MS,
            None,
            false,
            true
        ),
        Plan::Poll,
        "one refresh, then the timer runs again"
    );
    assert_eq!(
        pacer.plan(2 * PINNED_LIST_REFRESH_MS, ROTATION_MS, None, false, true),
        Plan::Refresh
    );
}

#[test]
fn a_refresh_that_fails_is_tried_again_on_the_next_tick() {
    let pacer = started(0);
    for tick in 0..3 {
        assert_eq!(
            pacer.plan(
                PINNED_LIST_REFRESH_MS + tick * 30_000,
                ROTATION_MS,
                None,
                false,
                true
            ),
            Plan::Refresh,
            "nothing reported the lists fetched, so they are still due"
        );
    }
}

#[test]
fn a_pinned_game_that_is_gone_refreshes_the_lists_at_once() {
    let mut pacer = started(0);
    assert_eq!(
        pacer.plan(30_000, ROTATION_MS, None, false, true),
        Plan::Poll
    );
    pacer.game_gone();
    assert_eq!(
        pacer.plan(60_000, ROTATION_MS, None, false, true),
        Plan::Refresh,
        "the lists still name a game the backend no longer has"
    );
    pacer.listed(60_000);
    assert_eq!(
        pacer.plan(90_000, ROTATION_MS, None, false, true),
        Plan::Poll
    );

    // An unpinned board is left to its rotation, which refreshes anyway.
    pacer.moved(60_000);
    pacer.game_gone();
    assert_eq!(
        pacer.plan(90_000, ROTATION_MS, None, false, false),
        Plan::Poll
    );
    assert_eq!(
        pacer.plan(60_000 + ROTATION_MS, ROTATION_MS, None, false, false),
        Plan::Rotate
    );
}

#[test]
fn a_game_that_stays_missing_hurries_one_refresh_and_then_waits_for_the_timer() {
    let mut pacer = started(0);
    // Tick after tick the detail answers 404 while the list still names the
    // game. The first of them brings one refresh forward.
    pacer.game_gone();
    assert_eq!(
        pacer.plan(30_000, ROTATION_MS, None, false, true),
        Plan::Refresh
    );
    pacer.listed(30_000);
    pacer.game_gone();
    let mut refreshes = 0;
    let mut now = 60_000;
    while now < 30_000 + PINNED_LIST_REFRESH_MS {
        if pacer.plan(now, ROTATION_MS, None, false, true) == Plan::Refresh {
            refreshes += 1;
            pacer.listed(now);
        }
        pacer.game_gone();
        now += 30_000;
    }
    assert_eq!(
        refreshes, 0,
        "the lists have been checked for this absence; they go back to their timer"
    );
    assert_eq!(
        pacer.plan(now, ROTATION_MS, None, false, true),
        Plan::Refresh
    );
}

#[test]
fn a_press_or_a_turn_comes_before_anything_the_clocks_ask_for() {
    let pacer = started(0);
    let late = 10 * PINNED_LIST_REFRESH_MS;
    for pinned in [false, true] {
        assert_eq!(
            pacer.plan(late, ROTATION_MS, Some(SkipKind::League), false, pinned),
            Plan::Skip(SkipKind::League),
            "a skip moves a pinned board too"
        );
        assert_eq!(
            pacer.plan(late, ROTATION_MS, None, true, pinned),
            Plan::Jump,
            "a jump does not wait behind a list refresh"
        );
    }
}

#[test]
fn a_jump_starts_the_dwell_over() {
    let mut pacer = started(0);
    // The knob stops on a game at 50 s and the pin is released straight away.
    pacer.moved(50_000);
    assert_eq!(
        pacer.plan(ROTATION_MS, ROTATION_MS, None, false, false),
        Plan::Poll,
        "the game the knob chose gets a full dwell before the rotation moves on"
    );
    assert_eq!(
        pacer.plan(50_000 + ROTATION_MS, ROTATION_MS, None, false, false),
        Plan::Rotate
    );
}

#[test]
fn a_change_of_leagues_starts_over() {
    let mut pacer = started(0);
    pacer.game_gone();
    pacer.restart();
    assert_eq!(pacer, Pacer::new());
    assert_eq!(
        pacer.plan(5_000, ROTATION_MS, None, false, true),
        Plan::Start
    );
}

// -- The board's course: the poll loop with the network taken out ---------

/// The poll interval the shipped configuration ticks at.
const POLL_MS: Millis = 30_000;

/// The backend, as far as a [`Course`] can tell: what each league lists, which
/// games' details answer 404, and whether lists or details can be had at all.
/// It also keeps count of what it was asked.
struct Backend {
    lists: [Vec<(GameState, &'static str)>; 3],
    lists_up: bool,
    details_up: bool,
    gone: Vec<&'static str>,
    /// A league whose list arrives and will not decode: its games are gone
    /// from the slate, and the pass is not a failed one for that.
    garbled: Option<usize>,
    list_passes: usize,
    asked: Vec<String>,
}

/// What one tick did.
#[derive(Debug)]
struct Ticked {
    plan: Plan,
    /// What settling against the lists did, on a tick that fetched them.
    settled: Option<Settled>,
    /// The game whose detail was asked for.
    asked: Option<String>,
    /// The game that reached the panel.
    committed: Option<String>,
    /// The tick ended in an error: a failed poll.
    failed: bool,
    /// The spinner came down at its end.
    spinner_down: bool,
    /// What the tick amounted to, if it did not fail.
    tick: Tick,
}

impl Ticked {
    /// `Poller::tick`'s last act, on every way out.
    fn end(mut self, course: &mut Course) -> Ticked {
        let finished = course.finish();
        self.spinner_down = finished.spinner_down;
        self.tick = finished.tick;
        self
    }
}

impl Backend {
    /// Two leagues with a game in play each, one still to start and one
    /// finished. In the order a board walks them: `m-live`, `n-live`,
    /// `n-pre`, `m-final`.
    fn new() -> Backend {
        Backend {
            lists: [
                vec![(GameState::Final, "m-final"), (GameState::Live, "m-live")],
                vec![(GameState::Live, "n-live"), (GameState::Pregame, "n-pre")],
                vec![],
            ],
            lists_up: true,
            details_up: true,
            gone: Vec::new(),
            garbled: None,
            list_passes: 0,
            asked: Vec::new(),
        }
    }

    /// One tick, with nothing arriving while its requests are out.
    fn tick(&mut self, course: &mut Course, now_ms: Millis) -> Ticked {
        self.tick_hearing(course, now_ms, |_| {}, |_| {})
    }

    /// One tick, in the order `Poller::tick` in the firmware makes its calls,
    /// with this standing in for the requests between them. `during_lists`
    /// and `during_detail` are what the board hears while each is out.
    fn tick_hearing(
        &mut self,
        course: &mut Course,
        now_ms: Millis,
        during_lists: impl FnOnce(&mut Course),
        during_detail: impl FnOnce(&mut Course),
    ) -> Ticked {
        let plan = course.begin(now_ms, ROTATION_MS);
        let mut ticked = Ticked {
            plan,
            settled: None,
            asked: None,
            committed: None,
            failed: false,
            spinner_down: false,
            tick: Tick::Polled,
        };
        if plan.lists().is_some() {
            self.list_passes += 1;
            during_lists(course);
            if self.lists_up {
                for (source, games) in self.lists.iter().enumerate() {
                    let mut update = course.update_source(source as u8);
                    if self.garbled == Some(source) {
                        continue;
                    }
                    for (state, id) in games {
                        update.entry(*state, id);
                    }
                }
            }
            ticked.settled = course.listed(plan, self.lists_up, now_ms);
            if ticked.settled.is_none() {
                ticked.failed = true;
                return ticked.end(course);
            }
        }
        let Target::Game(entry) = course.target() else {
            return ticked.end(course);
        };
        let (source, id) = (entry.source, entry.id.to_string());
        self.asked.push(id.clone());
        ticked.asked = Some(id.clone());
        during_detail(course);
        if !self.details_up {
            ticked.failed = true;
            return ticked.end(course);
        }
        let answer = if self.gone.contains(&id.as_str()) {
            Answer::Gone
        } else {
            Answer::Found
        };
        if course.answered(source, &id, answer) == Verdict::Keep && course.on(source, &id) {
            course.committed(source, &id);
            ticked.committed = Some(id);
        }
        ticked.end(course)
    }
}

/// A course with its first tick behind it, at time zero: `m-live` is on the
/// panel.
fn under_way(backend: &mut Backend) -> Course {
    let mut course = Course::new();
    course.set_sources(&sources());
    let first = backend.tick(&mut course, 0);
    assert_eq!(first.plan, Plan::Start);
    assert_eq!(first.committed.as_deref(), Some("m-live"));
    course
}

/// Turn the knob and let it rest: the tick that fetches where it stopped.
fn turn_and_rest(
    course: &mut Course,
    backend: &mut Backend,
    clicks: i32,
    now_ms: Millis,
) -> (Millis, Ticked) {
    assert_eq!(course.turn(clicks, now_ms), Turned::Began);
    let Due::At(rested_ms) = course.due() else {
        panic!("a turn is owed its fetch when the knob has rested");
    };
    assert_eq!(rested_ms, now_ms + TURN_SETTLE_MS);
    (rested_ms, backend.tick(course, rested_ms))
}

fn on_board(course: &Course) -> &str {
    course.slate().current().expect("a game on the board").id
}

#[test]
fn the_rotation_resumes_at_its_top_when_a_pin_outside_it_is_released_by_hand() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    assert_eq!(course.slate().rotating(), 2, "a top and a second");

    // The knob picks the finished game, which the rotation does not visit,
    // and the pin is released straight after.
    let (jumped, ticked) = turn_and_rest(&mut course, &mut backend, 3, 1_000);
    assert_eq!(ticked.plan, Plan::Jump);
    assert_eq!(ticked.committed.as_deref(), Some("m-final"));
    assert!(!course.toggle_pin());

    // It keeps its dwell, and then the rotation takes the board back to the
    // first game in play: not to the second, which is where settling to the
    // top and then stepping used to leave it.
    let ticked = backend.tick(&mut course, jumped + POLL_MS);
    assert_eq!(ticked.plan, Plan::Poll);
    assert_eq!(ticked.committed.as_deref(), Some("m-final"));
    let ticked = backend.tick(&mut course, jumped + ROTATION_MS);
    assert_eq!(ticked.plan, Plan::Rotate);
    assert_eq!(ticked.committed.as_deref(), Some("m-live"));
    let ticked = backend.tick(&mut course, jumped + 2 * ROTATION_MS);
    assert_eq!(ticked.committed.as_deref(), Some("n-live"));
}

#[test]
fn a_rotation_whose_game_dropped_out_of_it_lands_on_the_first_game_in_play() {
    // No knob in this one: the same step, on a board nobody has touched.
    let mut backend = Backend::new();
    backend.lists = [
        vec![(GameState::Pregame, "m1"), (GameState::Pregame, "m2")],
        vec![(GameState::Pregame, "n1")],
        vec![],
    ];
    let mut course = Course::new();
    course.set_sources(&sources());
    assert_eq!(
        backend.tick(&mut course, 0).committed.as_deref(),
        Some("m1")
    );
    backend.tick(&mut course, ROTATION_MS);
    let ticked = backend.tick(&mut course, 2 * ROTATION_MS);
    assert_eq!(ticked.committed.as_deref(), Some("n1"));

    // Both MLB games start while n1 is on the panel.
    backend.lists[0] = vec![(GameState::Live, "m1"), (GameState::Live, "m2")];
    let ticked = backend.tick(&mut course, 3 * ROTATION_MS);
    assert_eq!(ticked.plan, Plan::Rotate);
    assert_eq!(ticked.committed.as_deref(), Some("m1"));
}

#[test]
fn a_rotation_whose_game_left_the_day_lands_on_the_top_and_not_one_past_it() {
    let mut backend = Backend::new();
    backend.lists = [
        vec![
            (GameState::Final, "a"),
            (GameState::Final, "b"),
            (GameState::Final, "c"),
        ],
        vec![],
        vec![],
    ];
    let mut course = Course::new();
    course.set_sources(&sources());
    backend.tick(&mut course, 0);
    backend.tick(&mut course, ROTATION_MS);
    let ticked = backend.tick(&mut course, 2 * ROTATION_MS);
    assert_eq!(ticked.committed.as_deref(), Some("c"));

    backend.lists[0] = vec![(GameState::Final, "a"), (GameState::Final, "b")];
    let ticked = backend.tick(&mut course, 3 * ROTATION_MS);
    assert_eq!(ticked.plan, Plan::Rotate);
    assert_eq!(
        ticked.committed.as_deref(),
        Some("a"),
        "settling moved the board; the rotation does not step again"
    );
    // The same for a skip, and for a board that had no game at all.
    backend.lists[0] = vec![(GameState::Final, "b"), (GameState::Final, "c")];
    assert_eq!(course.skip(SkipKind::Game), SkipVerdict::Armed);
    let ticked = backend.tick(&mut course, 3 * ROTATION_MS + 5_000);
    assert_eq!(ticked.plan, Plan::Skip(SkipKind::Game));
    assert_eq!(ticked.committed.as_deref(), Some("b"));

    backend.lists[0] = vec![];
    let ticked = backend.tick(&mut course, 5 * ROTATION_MS);
    assert_eq!(ticked.asked, None);
    assert_eq!(course.target(), Target::NoGames);
    backend.lists[0] = vec![(GameState::Final, "x"), (GameState::Final, "y")];
    let ticked = backend.tick(&mut course, 6 * ROTATION_MS);
    assert_eq!(ticked.committed.as_deref(), Some("x"));
}

#[test]
fn a_skip_steps_from_the_game_on_the_board_when_it_is_still_there() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    assert_eq!(course.skip(SkipKind::Game), SkipVerdict::Armed);
    assert_eq!(course.due(), Due::Now);
    let ticked = backend.tick(&mut course, 5_000);
    assert_eq!(ticked.plan, Plan::Skip(SkipKind::Game));
    assert_eq!(ticked.committed.as_deref(), Some("n-live"));
    assert!(ticked.spinner_down);
}

#[test]
fn a_pinned_boards_failed_list_pass_neither_stops_its_games_poll_nor_repeats_every_tick() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    let (jumped, _) = turn_and_rest(&mut course, &mut backend, 2, 1_000);
    assert_eq!(on_board(&course), "n-pre");
    assert_eq!(backend.list_passes, 1);

    // The lists' five minutes come round with every league's list failing.
    backend.lists_up = false;
    let mut now = jumped + POLL_MS;
    while now < PINNED_LIST_REFRESH_MS {
        assert_eq!(backend.tick(&mut course, now).plan, Plan::Poll);
        now += POLL_MS;
    }
    let ticked = backend.tick(&mut course, now);
    assert_eq!(ticked.plan, Plan::Refresh);
    assert!(
        !ticked.failed,
        "the lists are not what this board is showing"
    );
    assert_eq!(
        ticked.committed.as_deref(),
        Some("n-pre"),
        "the pinned game's own poll went ahead"
    );
    assert!(course.slate().locked());
    assert_eq!(backend.list_passes, 2);

    // And they are not asked for again at every poll: the next try is a full
    // period on.
    let failed_at = now;
    now += POLL_MS;
    while now < failed_at + PINNED_LIST_REFRESH_MS {
        let ticked = backend.tick(&mut course, now);
        assert_eq!(ticked.plan, Plan::Poll);
        assert_eq!(ticked.committed.as_deref(), Some("n-pre"));
        now += POLL_MS;
    }
    assert_eq!(backend.list_passes, 2);
    assert_eq!(backend.tick(&mut course, now).plan, Plan::Refresh);
    assert_eq!(backend.list_passes, 3);
}

#[test]
fn a_rotation_whose_lists_all_fail_is_a_failed_poll_and_is_owed_again() {
    // Unchanged, and the contrast to the pinned board above: an unpinned
    // board rotates *by* its lists, so it cannot go on without them.
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    backend.lists_up = false;
    for tick in 0..3 {
        let ticked = backend.tick(&mut course, ROTATION_MS + tick * POLL_MS);
        assert_eq!(ticked.plan, Plan::Rotate);
        assert!(ticked.failed);
        assert_eq!(ticked.asked, None);
    }
    assert_eq!(on_board(&course), "m-live", "and the board has not moved");
}

#[test]
fn a_pinned_game_that_stays_missing_costs_one_early_list_pass_and_no_more() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    let (jumped, ticked) = turn_and_rest(&mut course, &mut backend, 2, 1_000);
    assert_eq!(ticked.committed.as_deref(), Some("n-pre"));
    assert_eq!(backend.list_passes, 1);

    // Its detail starts answering 404 while its league's list still names it.
    backend.gone.push("n-pre");
    let mut now = jumped + POLL_MS;
    let ticked = backend.tick(&mut course, now);
    assert_eq!(ticked.plan, Plan::Poll);
    assert_eq!(ticked.committed, None);
    assert_eq!(course.due(), Due::Later, "nobody is waiting on a spinner");

    // The next tick checks the lists, once.
    now += POLL_MS;
    let checked_at = now;
    let ticked = backend.tick(&mut course, now);
    assert_eq!(ticked.plan, Plan::Refresh);
    assert_eq!(backend.list_passes, 2);
    assert!(
        course.slate().locked(),
        "the list still names it, so the pin holds"
    );

    // From then on each poll is the one detail request, 404 or not, until the
    // lists' own timer.
    let asked_before = backend.asked.len();
    let mut polls = 0;
    now += POLL_MS;
    while now < checked_at + PINNED_LIST_REFRESH_MS {
        assert_eq!(backend.tick(&mut course, now).plan, Plan::Poll);
        polls += 1;
        now += POLL_MS;
    }
    assert_eq!(backend.list_passes, 2);
    assert_eq!(backend.asked.len(), asked_before + polls);
    assert_eq!(backend.tick(&mut course, now).plan, Plan::Refresh);
    assert_eq!(backend.list_passes, 3);
    assert_eq!(backend.tick(&mut course, now + POLL_MS).plan, Plan::Poll);

    // Found again, and gone again later: a new absence, owed its own look.
    backend.gone.clear();
    now += 2 * POLL_MS;
    assert_eq!(
        backend.tick(&mut course, now).committed.as_deref(),
        Some("n-pre")
    );
    backend.gone.push("n-pre");
    backend.tick(&mut course, now + POLL_MS);
    assert_eq!(
        backend.tick(&mut course, now + 2 * POLL_MS).plan,
        Plan::Refresh
    );
}

#[test]
fn a_click_during_a_rotations_fetch_counts_from_the_game_on_the_panel() {
    for (clicks, lands_on) in [(1, "n-live"), (-1, "m-final"), (2, "n-pre")] {
        let mut backend = Backend::new();
        let mut course = under_way(&mut backend);

        // The rotation steps to n-live and asks for it. While that is out the
        // panel still shows m-live, and that is the game the hand counts from.
        let ticked = backend.tick_hearing(
            &mut course,
            ROTATION_MS,
            |_| {},
            |course| {
                assert_eq!(on_board(course), "n-live", "the board is a game ahead");
                assert_eq!(course.turn(clicks, ROTATION_MS + 100), Turned::Began);
            },
        );
        assert_eq!(ticked.plan, Plan::Rotate);
        assert_eq!(ticked.asked.as_deref(), Some("n-live"));
        assert_eq!(on_board(&course), lands_on, "{clicks} from m-live");
        assert!(course.slate().locked());
        assert_eq!(
            ticked.committed.as_deref(),
            (lands_on == "n-live").then_some("n-live"),
            "the answer is kept only if it is for the game the knob chose"
        );
        assert!(!ticked.spinner_down, "the turn still owns the spinner");

        // The knob rests, and its own tick fetches where it stopped.
        let Due::At(rested) = course.due() else {
            panic!("the turn is owed a fetch");
        };
        let ticked = backend.tick(&mut course, rested);
        assert_eq!(ticked.plan, Plan::Jump);
        assert_eq!(ticked.committed.as_deref(), Some(lands_on));
        assert!(ticked.spinner_down);
    }
}

#[test]
fn the_clicks_after_the_first_count_from_where_the_gesture_has_got_to() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    assert_eq!(course.turn(1, 1_000), Turned::Began);
    assert_eq!(course.turn(1, 1_060), Turned::Continued);
    assert_eq!(course.turn(1, 1_120), Turned::Continued);
    assert_eq!(
        on_board(&course),
        "m-final",
        "three clicks from m-live, though the panel has shown none of them"
    );

    // And a click while the game the knob stopped on is being fetched carries
    // on from that game, which is where the person knows they are.
    let rested = 1_120 + TURN_SETTLE_MS;
    let ticked = backend.tick_hearing(
        &mut course,
        rested,
        |_| {},
        |course| assert_eq!(course.turn(-1, rested + 50), Turned::Continued),
    );
    assert_eq!(ticked.asked.as_deref(), Some("m-final"));
    assert_eq!(
        ticked.committed, None,
        "that answer is for a game left behind"
    );
    assert_eq!(on_board(&course), "n-pre");
    assert!(!ticked.spinner_down);
}

#[test]
fn a_turn_on_a_board_with_no_games_goes_nowhere() {
    let mut backend = Backend::new();
    backend.lists = [vec![], vec![], vec![]];
    let mut course = Course::new();
    course.set_sources(&sources());
    backend.tick(&mut course, 0);
    assert_eq!(course.turn(2, 1_000), Turned::Nowhere);
    assert_eq!(course.due(), Due::Later);
    assert!(!course.slate().locked());
}

#[test]
fn a_jump_that_fails_keeps_the_choice_and_asks_again_at_the_next_poll() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);

    backend.details_up = false;
    let (jumped, ticked) = turn_and_rest(&mut course, &mut backend, 2, 1_000);
    assert_eq!(ticked.plan, Plan::Jump);
    assert!(ticked.failed, "a failed poll, counted as one");
    assert!(
        ticked.spinner_down,
        "the spinner does not outlive the attempt"
    );
    assert_eq!(on_board(&course), "n-pre", "the choice stands");
    assert!(course.slate().locked());
    assert_eq!(
        course.due(),
        Due::Later,
        "the network has just said no: the next try is the next poll's"
    );

    // The next poll asks for the chosen game again, and when the network is
    // back it is on the panel.
    let ticked = backend.tick(&mut course, jumped + POLL_MS);
    assert_eq!(ticked.plan, Plan::Poll);
    assert_eq!(ticked.asked.as_deref(), Some("n-pre"));
    assert!(ticked.failed);
    backend.details_up = true;
    let ticked = backend.tick(&mut course, jumped + 2 * POLL_MS);
    assert_eq!(ticked.committed.as_deref(), Some("n-pre"));
}

#[test]
fn a_turn_after_a_jump_that_failed_counts_from_the_game_still_on_the_panel() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    backend.details_up = false;
    let (jumped, _) = turn_and_rest(&mut course, &mut backend, 2, 1_000);
    assert_eq!(on_board(&course), "n-pre");

    // The panel never left m-live, so one click on is n-live.
    assert_eq!(course.turn(1, jumped + 5_000), Turned::Began);
    assert_eq!(on_board(&course), "n-live");
}

#[test]
fn a_game_the_lists_still_name_and_the_backend_does_not_have_sends_the_pin_back_each_time() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    backend.gone.push("n-pre");
    let (jumped, ticked) = turn_and_rest(&mut course, &mut backend, 2, 1_000);
    assert_eq!(ticked.asked.as_deref(), Some("n-pre"));
    assert_eq!(ticked.committed, None);
    assert!(!ticked.failed, "a 404 is an answer, not a failed poll");
    assert!(ticked.spinner_down);
    assert_eq!(on_board(&course), "m-live", "back on the panel's game");
    assert!(course.slate().locked());
    assert_eq!(
        course.due(),
        Due::Later,
        "nothing a second tick could do would change the panel"
    );

    // One early look at the lists. They still name the game, so it keeps its
    // place in the walk, and the lists go back to their own clock.
    let ticked = backend.tick(&mut course, jumped + POLL_MS);
    assert_eq!(ticked.plan, Plan::Refresh);
    assert_eq!(ticked.settled, Some(Settled::Stayed));
    assert_eq!(ticked.committed.as_deref(), Some("m-live"));
    assert_eq!(course.slate().games(), 4);
    assert_eq!(
        backend.tick(&mut course, jumped + 2 * POLL_MS).plan,
        Plan::Poll
    );

    // Stopped on again, it answers the same and the pin goes back the same
    // way, for one more early look.
    let (again, ticked) = turn_and_rest(&mut course, &mut backend, 2, jumped + 2 * POLL_MS + 1_000);
    assert_eq!(ticked.asked.as_deref(), Some("n-pre"));
    assert_eq!(on_board(&course), "m-live");
    assert_eq!(
        backend.tick(&mut course, again + POLL_MS).plan,
        Plan::Refresh
    );
    assert_eq!(
        backend.tick(&mut course, again + 2 * POLL_MS).plan,
        Plan::Poll
    );
}

// -- A pinned game that is absent ------------------------------------------

/// A course pinned to `n-live` with that game on the panel, and then the rain:
/// the NBA's list leaves the game out and its detail answers 404. Returns the
/// course and the time of the last tick.
fn pinned_and_rained_off(backend: &mut Backend) -> (Course, Millis) {
    let mut course = under_way(backend);
    let (jumped, ticked) = turn_and_rest(&mut course, backend, 1, 1_000);
    assert_eq!(ticked.committed.as_deref(), Some("n-live"));
    backend.lists[1] = vec![(GameState::Pregame, "n-pre")];
    backend.gone.push("n-live");
    (course, jumped)
}

/// Play resumes: the list names the game and its detail is found.
fn play_resumes(backend: &mut Backend) {
    backend.lists[1] = vec![(GameState::Live, "n-live"), (GameState::Pregame, "n-pre")];
    backend.gone.clear();
}

/// Tick every poll interval from just after `from` up to `until`, with the
/// pinned game absent throughout: every tick asks for its detail and nothing
/// else, nothing reaches the panel, and the pin holds. Returns the time of
/// the last tick and the times of the passes over the lists.
fn absent_until(
    course: &mut Course,
    backend: &mut Backend,
    game: &str,
    from: Millis,
    until: Millis,
) -> (Millis, Vec<Millis>) {
    let mut passes = Vec::new();
    let mut now = from;
    while now + POLL_MS <= until {
        now += POLL_MS;
        let asked_before = backend.asked.len();
        let ticked = backend.tick(course, now);
        assert_eq!(ticked.asked.as_deref(), Some(game), "at {now} ms");
        assert_eq!(
            backend.asked.len(),
            asked_before + 1,
            "one request for the game a poll, and no other"
        );
        assert_eq!(ticked.committed, None, "the panel keeps its last screen");
        assert!(!ticked.failed);
        assert!(course.slate().locked(), "still pinned at {now} ms");
        if ticked.plan.lists().is_some() {
            passes.push(now);
        }
    }
    (now, passes)
}

#[test]
fn a_pinned_game_absent_for_less_than_the_limit_holds_its_screen_and_resumes_pinned() {
    let mut backend = Backend::new();
    let (mut course, rained) = pinned_and_rained_off(&mut backend);

    let forty_minutes = 40 * 60 * 1_000;
    let (now, passes) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        rained,
        rained + forty_minutes,
    );

    // The lists: once on the tick after the first 404, and from then on their
    // five minutes. The absent game costs no more of them than a present one.
    assert_eq!(passes[0], rained + 2 * POLL_MS);
    assert!(
        passes
            .windows(2)
            .all(|pair| pair[1] - pair[0] == PINNED_LIST_REFRESH_MS),
        "{passes:?}"
    );
    assert!(course.slate().held());
    assert_eq!(on_board(&course), "n-live");

    // Play resumes, and the poll that was standing all along picks it up.
    play_resumes(&mut backend);
    let ticked = backend.tick(&mut course, now + POLL_MS);
    assert_eq!(ticked.committed.as_deref(), Some("n-live"));
    assert!(course.slate().locked());

    // The lists catch up on their own clock, and the pin is an ordinary pin
    // again.
    let mut later = now + POLL_MS;
    loop {
        later += POLL_MS;
        let ticked = backend.tick(&mut course, later);
        assert_eq!(ticked.committed.as_deref(), Some("n-live"));
        if ticked.plan == Plan::Refresh {
            assert_eq!(ticked.settled, Some(Settled::Stayed));
            break;
        }
    }
    assert!(!course.slate().held());
    assert!(course.slate().locked());
}

#[test]
fn a_pinned_game_absent_past_the_limit_is_released() {
    let mut backend = Backend::new();
    let (mut course, rained) = pinned_and_rained_off(&mut backend);

    // The count starts at the pass that first finds the game in no list.
    let found_absent = rained + 2 * POLL_MS;
    let (now, passes) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        rained,
        found_absent + PIN_ABSENCE_MS - POLL_MS,
    );
    assert_eq!(passes[0], found_absent);
    assert!(
        course.slate().held(),
        "three hours less one poll: still held"
    );

    // The pass at three hours lets go: no toast is anyone's to raise here,
    // the board is simply unpinned, at the top of the rotation, and polling.
    let ticked = backend.tick(&mut course, now + POLL_MS);
    assert_eq!(now + POLL_MS, found_absent + PIN_ABSENCE_MS);
    assert_eq!(ticked.plan, Plan::Refresh);
    assert_eq!(ticked.settled, Some(Settled::Released));
    assert!(!course.slate().locked());
    assert!(!course.slate().held());
    assert_eq!(ticked.committed.as_deref(), Some("m-live"));

    // And the rotation is running again, from a dwell of its own.
    let released = now + POLL_MS;
    assert_eq!(
        backend.tick(&mut course, released + POLL_MS).plan,
        Plan::Poll
    );
    let ticked = backend.tick(&mut course, released + ROTATION_MS);
    assert_eq!(ticked.plan, Plan::Rotate);
    assert_eq!(
        ticked.committed.as_deref(),
        Some("m-live"),
        "the one game in play, rotating alone"
    );
}

#[test]
fn the_absence_clock_starts_over_when_the_game_comes_back_and_goes_again() {
    let mut backend = Backend::new();
    let (mut course, rained) = pinned_and_rained_off(&mut backend);
    let two_hours = 2 * 60 * 60 * 1_000;

    // Two hours gone.
    let (now, _) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        rained,
        rained + two_hours,
    );

    // Back for long enough that a pass over the lists names it.
    play_resumes(&mut backend);
    let mut back = now;
    loop {
        back += POLL_MS;
        let ticked = backend.tick(&mut course, back);
        assert_eq!(ticked.committed.as_deref(), Some("n-live"));
        if ticked.settled == Some(Settled::Stayed) {
            break;
        }
    }
    assert!(!course.slate().held());

    // Gone again, for two hours more: four in all, and neither stretch three.
    backend.lists[1] = vec![(GameState::Pregame, "n-pre")];
    backend.gone.push("n-live");
    let (now, passes) = absent_until(&mut course, &mut backend, "n-live", back, back + two_hours);
    assert!(course.slate().held());
    assert!(course.slate().locked());

    // It goes three hours after the second absence was found, not the first.
    let found_absent = passes[0];
    let (now, _) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        now,
        found_absent + PIN_ABSENCE_MS - POLL_MS,
    );
    let ticked = backend.tick(&mut course, now + POLL_MS);
    assert_eq!(ticked.settled, Some(Settled::Released));
    assert!(!course.slate().locked());
}

#[test]
fn a_list_that_names_the_game_again_ends_an_absence_whatever_its_detail_says() {
    let mut backend = Backend::new();
    let (mut course, rained) = pinned_and_rained_off(&mut backend);
    let two_hours = 2 * 60 * 60 * 1_000;
    let (now, _) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        rained,
        rained + two_hours,
    );

    // The list has the game again for one pass, though its detail has not
    // come back: it is in the day, so it is not absent.
    backend.lists[1] = vec![(GameState::Live, "n-live"), (GameState::Pregame, "n-pre")];
    let (listed_until, passes) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        now,
        now + PINNED_LIST_REFRESH_MS,
    );
    assert_eq!(passes.len(), 1);
    assert!(!course.slate().held());

    // Out of the list again. The two hours before do not count against it:
    // two hours on, at four in all, the pin is still there.
    backend.lists[1] = vec![(GameState::Pregame, "n-pre")];
    absent_until(
        &mut course,
        &mut backend,
        "n-live",
        listed_until,
        listed_until + two_hours,
    );
    assert!(course.slate().held());
    assert!(course.slate().locked());
}

#[test]
fn a_detail_that_is_found_ends_an_absence_whatever_the_lists_say() {
    let mut backend = Backend::new();
    let (mut course, rained) = pinned_and_rained_off(&mut backend);
    let found_absent = rained + 2 * POLL_MS;
    let (now, _) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        rained,
        found_absent + PIN_ABSENCE_MS - 10 * POLL_MS,
    );

    // Minutes short of the limit the detail answers again, though the list
    // still leaves the game out. The board is showing a game that is there,
    // and three hours on from the first absence must not take it away.
    backend.gone.clear();
    let mut later = now;
    while later < found_absent + PIN_ABSENCE_MS + PINNED_LIST_REFRESH_MS {
        later += POLL_MS;
        let ticked = backend.tick(&mut course, later);
        assert_eq!(ticked.committed.as_deref(), Some("n-live"), "at {later}");
        assert!(course.slate().locked());
    }
    assert!(course.slate().held(), "held by its pin, for no list has it");
}

#[test]
fn a_pinned_leagues_list_that_does_not_decode_holds_the_pin() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    let (jumped, _) = turn_and_rest(&mut course, &mut backend, 1, 1_000);
    assert_eq!(on_board(&course), "n-live");

    // From here on the NBA's list arrives and will not decode, while MLB's is
    // fine: a pass that succeeded, with one league's games gone from it.
    backend.garbled = Some(1);
    let mut now = jumped;
    let mut held_since = None;
    while now < jumped + PIN_ABSENCE_MS + 2 * PINNED_LIST_REFRESH_MS {
        now += POLL_MS;
        let ticked = backend.tick(&mut course, now);
        assert!(!ticked.failed);
        assert!(course.slate().locked(), "the pin is not released, at {now}");
        assert_eq!(
            ticked.committed.as_deref(),
            Some("n-live"),
            "and the game, whose detail is fine, is still on the panel"
        );
        if ticked.settled == Some(Settled::Absent) && held_since.is_none() {
            held_since = Some(now);
        }
    }
    assert_eq!(
        held_since,
        Some(jumped + PINNED_LIST_REFRESH_MS),
        "held from the first pass that lost the list, on the lists' own clock"
    );
    assert!(course.slate().held());

    // The list decodes again and the pin is an ordinary pin.
    backend.garbled = None;
    loop {
        now += POLL_MS;
        if backend.tick(&mut course, now).settled == Some(Settled::Stayed) {
            break;
        }
    }
    assert!(!course.slate().held());
    assert!(course.slate().locked());
}

#[test]
fn a_list_that_does_not_decode_and_a_detail_that_is_gone_run_the_same_clock() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    let (jumped, _) = turn_and_rest(&mut course, &mut backend, 1, 1_000);
    backend.garbled = Some(1);
    backend.gone.push("n-live");

    let found_absent = jumped + 2 * POLL_MS;
    let (now, passes) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        jumped,
        found_absent + PIN_ABSENCE_MS - POLL_MS,
    );
    assert_eq!(passes[0], found_absent);
    let ticked = backend.tick(&mut course, now + POLL_MS);
    assert_eq!(ticked.settled, Some(Settled::Released));
    assert_eq!(ticked.committed.as_deref(), Some("m-live"));
}

/// A pinned game that has been absent for two hours when the network goes
/// down, and stays down until well past the three. Returns the course and the
/// time of the last tick of the outage.
fn absent_and_then_an_outage(backend: &mut Backend) -> (Course, Millis) {
    let (mut course, rained) = pinned_and_rained_off(backend);
    let two_hours = 2 * 60 * 60 * 1_000;
    let (mut now, _) = absent_until(&mut course, backend, "n-live", rained, rained + two_hours);

    backend.lists_up = false;
    backend.details_up = false;
    let passes = backend.list_passes;
    while now < rained + PIN_ABSENCE_MS + two_hours {
        now += POLL_MS;
        let ticked = backend.tick(&mut course, now);
        assert!(ticked.failed, "every poll of the outage fails");
        assert!(
            course.slate().locked(),
            "a pass that fetched nothing releases nothing, at {now} ms"
        );
    }
    assert!(
        backend.list_passes > passes,
        "the lists were tried, on their own clock, and told the board nothing"
    );
    backend.lists_up = true;
    backend.details_up = true;
    (course, now)
}

#[test]
fn a_pin_is_not_released_into_an_outage_but_by_the_first_pass_that_works() {
    let mut backend = Backend::new();
    let (mut course, mut now) = absent_and_then_an_outage(&mut backend);

    // The network is back and the game is still in no list: it has been gone
    // for more than three hours, and the first pass to see that lets go.
    loop {
        now += POLL_MS;
        let ticked = backend.tick(&mut course, now);
        if ticked.plan == Plan::Refresh {
            assert_eq!(ticked.settled, Some(Settled::Released));
            assert_eq!(ticked.committed.as_deref(), Some("m-live"));
            break;
        }
        assert!(course.slate().locked());
    }
    assert!(!course.slate().locked());
}

#[test]
fn a_game_that_came_back_during_an_outage_is_still_pinned_after_it() {
    let mut backend = Backend::new();
    let (mut course, mut now) = absent_and_then_an_outage(&mut backend);

    // Play resumed while the board could not see it.
    play_resumes(&mut backend);
    for _ in 0..(2 * PINNED_LIST_REFRESH_MS / POLL_MS) {
        now += POLL_MS;
        let ticked = backend.tick(&mut course, now);
        assert_eq!(ticked.committed.as_deref(), Some("n-live"));
        assert!(course.slate().locked());
    }
    assert!(!course.slate().held());
}

#[test]
fn a_knob_turned_onto_a_game_that_proves_absent_goes_back_to_the_game_on_the_panel() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);

    // The backend has dropped n-pre since the lists were fetched; the board's
    // copy of the day still names it, so the knob can stop on it.
    backend.lists[1] = vec![(GameState::Live, "n-live")];
    backend.gone.push("n-pre");
    let (jumped, ticked) = turn_and_rest(&mut course, &mut backend, 2, 1_000);
    assert_eq!(ticked.asked.as_deref(), Some("n-pre"));
    assert_eq!(
        ticked.committed, None,
        "m-live is still what the panel shows"
    );
    assert!(ticked.spinner_down);

    // The pin does not stay on a game the panel never showed. It is on the
    // game the panel does show: every turn ends pinned, and this one ends
    // pinned to the game it left.
    assert_eq!(on_board(&course), "m-live");
    assert!(course.slate().locked());
    assert!(!course.slate().held());
    assert_eq!(course.due(), Due::Later);

    // The next poll is that game's, so its score is moving again, and it
    // looks at the lists once, early, which takes the vanished game out of
    // the walk.
    let ticked = backend.tick(&mut course, jumped + POLL_MS);
    assert_eq!(ticked.plan, Plan::Refresh);
    assert_eq!(ticked.settled, Some(Settled::Stayed));
    assert_eq!(ticked.asked.as_deref(), Some("m-live"));
    assert_eq!(ticked.committed.as_deref(), Some("m-live"));
    assert_eq!(course.slate().games(), 3);

    // From here it is an ordinary pinned board for as long as anyone likes:
    // its game on the panel at every poll, the lists on their five minutes,
    // nothing held and so nothing that three hours could release.
    let mut now = jumped + POLL_MS;
    let mut passes = Vec::new();
    while now < jumped + PIN_ABSENCE_MS + 2 * PINNED_LIST_REFRESH_MS {
        now += POLL_MS;
        let ticked = backend.tick(&mut course, now);
        assert_eq!(ticked.asked.as_deref(), Some("m-live"), "at {now} ms");
        assert_eq!(ticked.committed.as_deref(), Some("m-live"), "at {now} ms");
        assert!(course.slate().locked());
        assert!(!course.slate().held());
        if ticked.plan.lists().is_some() {
            passes.push(now);
        }
    }
    assert_eq!(passes[0], jumped + POLL_MS + PINNED_LIST_REFRESH_MS);
    assert!(
        passes
            .windows(2)
            .all(|pair| pair[1] - pair[0] == PINNED_LIST_REFRESH_MS),
        "{passes:?}"
    );

    // The same two clicks now stop on the game after the one that vanished.
    assert_eq!(course.turn(2, now + 1_000), Turned::Began);
    assert_eq!(on_board(&course), "m-final");
}

#[test]
fn a_pin_does_not_go_back_to_a_game_the_panel_stopped_showing() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);

    // The day empties. The panel goes to `no games`, and m-live, the last
    // game committed, is on it no longer.
    backend.lists = [vec![], vec![], vec![]];
    backend.gone.push("m-live");
    let ticked = backend.tick(&mut course, ROTATION_MS);
    assert_eq!(ticked.plan, Plan::Rotate);
    assert_eq!(ticked.asked, None);
    assert!(course.slate().is_empty());

    // Someone presses the pin on the empty board. Then a game is listed, and
    // the first request for its detail answers 404.
    assert!(course.toggle_pin());
    backend.lists[0] = vec![(GameState::Live, "t")];
    backend.gone.push("t");
    let mut now = ROTATION_MS;
    let ticked = loop {
        now += POLL_MS;
        let ticked = backend.tick(&mut course, now);
        if ticked.asked.is_some() {
            break ticked;
        }
    };
    assert_eq!(ticked.asked.as_deref(), Some("t"));
    assert_eq!(ticked.committed, None);

    // There is no game on the panel for the pin to go back to. It stays on
    // the game that is listed, and holds nothing.
    assert_eq!(on_board(&course), "t");
    assert!(course.slate().locked());
    assert!(!course.slate().held());

    // So the next poll, which finds the game, puts it on the panel.
    backend.gone.retain(|game| *game != "t");
    let ticked = backend.tick(&mut course, now + POLL_MS);
    assert_eq!(ticked.asked.as_deref(), Some("t"));
    assert_eq!(ticked.committed.as_deref(), Some("t"));
}

#[test]
fn a_turn_after_no_games_counts_from_the_boards_place_and_not_the_game_before_them() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    let (jumped, ticked) = turn_and_rest(&mut course, &mut backend, 3, 1_000);
    assert_eq!(ticked.committed.as_deref(), Some("m-final"));
    assert!(!course.toggle_pin());

    // `No games`, and then the same day again with nothing fetched yet: the
    // board is at the top of it, and the panel shows no game.
    let day = core::mem::take(&mut backend.lists);
    let emptied = jumped + ROTATION_MS;
    backend.tick(&mut course, emptied);
    assert!(course.slate().is_empty());
    backend.lists = day;
    backend.details_up = false;
    let ticked = backend.tick(&mut course, emptied + ROTATION_MS);
    assert!(ticked.failed);
    assert_eq!(on_board(&course), "m-live");

    // One click on is the second game of the day. Counted from m-final, the
    // last game that was on the panel, it would be the first.
    assert_eq!(course.turn(1, emptied + ROTATION_MS + 1_000), Turned::Began);
    assert_eq!(on_board(&course), "n-live");
}

#[test]
fn a_skip_that_moves_a_pinned_board_onto_a_game_that_is_gone_puts_it_back() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    assert!(
        course.toggle_pin(),
        "pinned to m-live, which is on the panel"
    );

    // The fresh lists still name n-live; the backend's scoreboard does not
    // have it.
    backend.gone.push("n-live");
    assert_eq!(course.skip(SkipKind::Game), SkipVerdict::Armed);
    let ticked = backend.tick(&mut course, POLL_MS);
    assert_eq!(ticked.plan, Plan::Skip(SkipKind::Game));
    assert_eq!(ticked.asked.as_deref(), Some("n-live"));
    assert_eq!(ticked.committed, None);
    assert!(ticked.spinner_down);
    assert_eq!(on_board(&course), "m-live");
    assert!(course.slate().locked());

    let ticked = backend.tick(&mut course, 2 * POLL_MS);
    assert_eq!(ticked.plan, Plan::Refresh, "the one early look");
    assert_eq!(ticked.committed.as_deref(), Some("m-live"));
}

#[test]
fn a_pin_pressed_while_a_rotation_is_fetching_a_game_that_is_gone_is_a_pin_on_the_panels_game() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    backend.gone.push("n-live");

    // The rotation steps to n-live, and the pin is pressed while its detail
    // is out. What the person is looking at is still m-live.
    let ticked = backend.tick_hearing(
        &mut course,
        ROTATION_MS,
        |_| {},
        |course| {
            assert!(course.toggle_pin());
        },
    );
    assert_eq!(ticked.plan, Plan::Rotate);
    assert_eq!(ticked.asked.as_deref(), Some("n-live"));
    assert_eq!(ticked.committed, None);
    assert_eq!(on_board(&course), "m-live");
    assert!(course.slate().locked());
}

#[test]
fn an_unpinned_board_that_rotates_onto_a_game_that_is_gone_is_left_where_it_is() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    backend.gone.push("n-live");

    let ticked = backend.tick(&mut course, ROTATION_MS);
    assert_eq!(ticked.plan, Plan::Rotate);
    assert_eq!(ticked.committed, None);
    assert_eq!(
        on_board(&course),
        "n-live",
        "there is no pin to send back, and the rotation's next step is its own way out"
    );
    assert!(!course.slate().locked());
}

#[test]
fn a_turn_from_a_held_game_onto_a_game_that_is_gone_goes_back_to_holding_it() {
    let mut backend = Backend::new();
    let (mut course, rained) = pinned_and_rained_off(&mut backend);
    let half_an_hour = 30 * 60 * 1_000;
    let (now, _) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        rained,
        rained + half_an_hour,
    );
    assert!(course.slate().held());

    // One click back from a held game is the day's last game, and the
    // backend has dropped that one too.
    backend.gone.push("m-final");
    let (jumped, ticked) = turn_and_rest(&mut course, &mut backend, -1, now + 1_000);
    assert_eq!(ticked.asked.as_deref(), Some("m-final"));
    assert_eq!(ticked.committed, None);

    // The panel is still on the rained-off game's last screen, and no list
    // has that game to put the board back on. The pin holds it again.
    assert_eq!(on_board(&course), "n-live");
    assert!(course.slate().locked());
    assert!(course.slate().held());

    // It is polled as it was before the turn, and the turn away cost it the
    // count it had: its three hours run from the first look after it.
    backend.lists[0] = vec![(GameState::Live, "m-live")];
    let found_absent = jumped + POLL_MS;
    let (now, passes) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        jumped,
        found_absent + PIN_ABSENCE_MS - POLL_MS,
    );
    assert_eq!(passes[0], found_absent, "the one early look");
    assert!(course.slate().held());
    let ticked = backend.tick(&mut course, now + POLL_MS);
    assert_eq!(ticked.settled, Some(Settled::Released));
}

#[test]
fn a_held_game_gone_back_to_is_picked_up_when_play_resumes() {
    let mut backend = Backend::new();
    let (mut course, rained) = pinned_and_rained_off(&mut backend);
    let (now, _) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        rained,
        rained + 600_000,
    );
    backend.gone.push("m-final");
    let (jumped, _) = turn_and_rest(&mut course, &mut backend, -1, now + 1_000);
    assert!(course.slate().held());

    play_resumes(&mut backend);
    let ticked = backend.tick(&mut course, jumped + POLL_MS);
    assert_eq!(ticked.settled, Some(Settled::Stayed));
    assert_eq!(ticked.committed.as_deref(), Some("n-live"));
    assert!(course.slate().locked());
    assert!(!course.slate().held());
}

#[test]
fn a_turn_during_a_hold_counts_from_the_held_game_and_ends_the_hold() {
    // Nothing lists the game on the panel, so the turn counts from its place
    // after the day's last game.
    let mut backend = Backend::new();
    let (mut course, rained) = pinned_and_rained_off(&mut backend);
    let (now, _) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        rained,
        rained + 600_000,
    );
    let (_, ticked) = turn_and_rest(&mut course, &mut backend, 1, now + 1_000);
    assert_eq!(
        ticked.committed.as_deref(),
        Some("m-live"),
        "one on from the end is the top"
    );
    assert!(!course.slate().held());
    assert!(course.slate().locked());

    // And it cannot be turned back to: no list has it.
    assert_eq!(course.slate().games(), 3);
}

#[test]
fn a_game_held_after_a_turn_off_another_does_not_inherit_its_hours() {
    let mut backend = Backend::new();
    let (mut course, rained) = pinned_and_rained_off(&mut backend);
    let nearly_three_hours = PIN_ABSENCE_MS - 10 * 60 * 1_000;
    let (now, _) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        rained,
        rained + nearly_three_hours,
    );

    // A turn onto m-live, whose detail cannot be had: the request fails, and
    // goes on failing. Then m-live leaves its list as well, before any look
    // at the lists has found the board on a game that is there.
    backend.details_up = false;
    backend.lists[0] = vec![(GameState::Final, "m-final")];
    let (jumped, ticked) = turn_and_rest(&mut course, &mut backend, 1, now + 1_000);
    assert_eq!(ticked.asked.as_deref(), Some("m-live"));
    assert!(ticked.failed);
    assert_eq!(
        on_board(&course),
        "m-live",
        "a failed fetch leaves the choice"
    );

    // Its pin holds it from the next look at the lists. The game before it
    // had ten minutes left; this one has three hours.
    let mut now = jumped;
    let mut held_since = None;
    while now < jumped + 30 * 60 * 1_000 {
        now += POLL_MS;
        let ticked = backend.tick(&mut course, now);
        assert!(ticked.failed);
        assert!(course.slate().locked(), "released at {now} ms");
        if ticked.settled == Some(Settled::Absent) && held_since.is_none() {
            held_since = Some(now);
        }
    }
    assert!(held_since.is_some());
    assert!(course.slate().held());
    assert_eq!(on_board(&course), "m-live");
}

#[test]
fn a_skip_off_a_held_game_goes_to_the_top_and_ends_the_hold() {
    let mut backend = Backend::new();
    let (mut course, rained) = pinned_and_rained_off(&mut backend);
    let (now, _) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        rained,
        rained + 600_000,
    );
    assert!(course.slate().held());

    assert_eq!(course.skip(SkipKind::Game), SkipVerdict::Armed);
    let ticked = backend.tick(&mut course, now + 1_000);
    assert_eq!(ticked.plan, Plan::Skip(SkipKind::Game));
    assert_eq!(ticked.committed.as_deref(), Some("m-live"));
    assert!(!course.slate().held());
    assert!(
        course.slate().locked(),
        "a skip leaves a pinned board pinned"
    );
}

#[test]
fn a_hold_whose_pin_is_released_by_hand_ends_at_the_rotations_next_step() {
    let mut backend = Backend::new();
    let (mut course, rained) = pinned_and_rained_off(&mut backend);
    let (now, _) = absent_until(
        &mut course,
        &mut backend,
        "n-live",
        rained,
        rained + 600_000,
    );
    assert!(!course.toggle_pin());

    let ticked = backend.tick(&mut course, now + POLL_MS);
    assert_eq!(ticked.plan, Plan::Rotate, "its dwell was up long ago");
    assert_eq!(ticked.settled, Some(Settled::AtTop));
    assert_eq!(ticked.committed.as_deref(), Some("m-live"));
    assert!(!course.slate().held());
}

// -- An outage that ends with nothing to show --------------------------------

/// The panel and the failure count beside a course: what the firmware's loop
/// does with a tick, in the order it does it (`poller::run`, and the two
/// returns of `Poller::poll_current` that commit nothing).
struct Panel {
    store: Store,
    failures: FailureTracker,
    /// How many failed polls owed an update check.
    checks_owed: u32,
}

impl Panel {
    fn new() -> Panel {
        let mut store = Store::new();
        store.finish_startup(StartupExit::Mode(Mode::Idle));
        Panel {
            store,
            failures: FailureTracker::new(),
            checks_owed: 0,
        }
    }

    fn tick(&mut self, backend: &mut Backend, course: &mut Course, now_ms: Millis) -> Ticked {
        self.tick_hearing(backend, course, now_ms, |_| {}, |_| {})
    }

    fn tick_hearing(
        &mut self,
        backend: &mut Backend,
        course: &mut Course,
        now_ms: Millis,
        during_lists: impl FnOnce(&mut Course),
        during_detail: impl FnOnce(&mut Course),
    ) -> Ticked {
        let ticked = backend.tick_hearing(course, now_ms, during_lists, during_detail);
        if let Some(id) = ticked.committed.as_deref() {
            let game = mlb_free_pregame(id, 1_721_260_000);
            self.store
                .commit_pregame(&game, Logos::default(), now_ms, clock());
        } else if ticked.asked.is_some() && !ticked.failed {
            // Answered, with nothing to put on the panel.
            self.store.lift_error();
        }
        if ticked.failed {
            let failure = self.failures.record_failure(now_ms, &PollError::Timeout);
            self.checks_owed += u32::from(failure.owes_update_check());
            if let Some(screen) = failure.screen {
                screen.commit(&mut self.store);
            }
        } else if ticked.tick == Tick::Polled {
            self.failures.record_success();
        }
        ticked
    }

    fn shows(&self) -> (Mode, &str) {
        let snapshot = self.store.snapshot();
        (snapshot.mode, snapshot.game_id.as_str())
    }

    /// Poll through an outage of `polls` polls, from just after `from`: the
    /// error screen goes up at the fifth, not before, and stays. Returns the
    /// time of the last.
    fn outage(
        &mut self,
        backend: &mut Backend,
        course: &mut Course,
        from: Millis,
        polls: u32,
        over: &str,
    ) -> Millis {
        backend.lists_up = false;
        backend.details_up = false;
        let mut now = from;
        for poll in 1..=polls {
            now += POLL_MS;
            let ticked = self.tick(backend, course, now);
            assert!(ticked.failed);
            assert_eq!(self.failures.streak(), poll);
            if poll < MAX_FAILURES {
                assert_eq!(self.shows(), (Mode::Pregame, over), "poll {poll}");
            } else {
                assert_eq!(self.store.mode(), Mode::Error, "poll {poll}");
            }
        }
        backend.lists_up = true;
        backend.details_up = true;
        now
    }
}

#[test]
fn an_outage_during_a_hold_ends_at_the_first_answer_with_the_held_games_screen_back() {
    let mut backend = Backend::new();
    let mut course = Course::new();
    course.set_sources(&sources());
    let mut panel = Panel::new();
    panel.tick(&mut backend, &mut course, 0);

    // Pinned to n-live, and then the rain: out of its list, and a 404.
    assert_eq!(course.turn(1, 1_000), Turned::Began);
    let pinned = 1_000 + TURN_SETTLE_MS;
    panel.tick(&mut backend, &mut course, pinned);
    assert_eq!(panel.shows(), (Mode::Pregame, "n-live"));
    let last_screen = screen(&panel.store);
    backend.lists[1] = vec![(GameState::Pregame, "n-pre")];
    backend.gone.push("n-live");

    // A 404 is an answer. Ten minutes of them are ten minutes of polls that
    // worked: the count of failures stays at nothing, and the screen stays.
    let mut now = pinned;
    while now < pinned + 600_000 {
        now += POLL_MS;
        let ticked = panel.tick(&mut backend, &mut course, now);
        assert!(!ticked.failed);
        assert_eq!(panel.failures.streak(), 0);
        assert_eq!(screen(&panel.store), last_screen);
    }
    assert!(course.slate().held());

    // The network goes. The error screen is up at the fifth failed poll, as
    // for any board, and that poll owes the outage's one update check.
    let now = panel.outage(&mut backend, &mut course, now, MAX_FAILURES + 20, "n-live");
    assert_eq!(panel.checks_owed, 1);
    assert!(course.slate().locked(), "an outage releases nothing");

    // It comes back, and the game is still rained off. The first poll to be
    // answered is answered 404: the outage is over, and the screen the pin
    // was holding is on the panel again.
    let ticked = panel.tick(&mut backend, &mut course, now + POLL_MS);
    assert_eq!(ticked.asked.as_deref(), Some("n-live"));
    assert_eq!(ticked.committed, None);
    assert!(!ticked.failed);
    assert_eq!(screen(&panel.store), last_screen);
    assert_eq!(panel.failures.streak(), 0);
    assert!(course.slate().held());
    assert!(course.slate().locked());

    // A second outage is counted from nothing, and owes a check of its own.
    let now = panel.outage(
        &mut backend,
        &mut course,
        now + POLL_MS,
        MAX_FAILURES,
        "n-live",
    );
    assert_eq!(panel.checks_owed, 2);

    // This time play has resumed by the time it ends, and the game's own
    // commit is what takes the error screen down.
    play_resumes(&mut backend);
    let ticked = panel.tick(&mut backend, &mut course, now + POLL_MS);
    assert_eq!(ticked.committed.as_deref(), Some("n-live"));
    assert_eq!(panel.shows(), (Mode::Pregame, "n-live"));
}

#[test]
fn an_outage_on_a_board_that_is_holding_nothing_ends_with_the_next_games_commit() {
    let mut backend = Backend::new();
    let mut course = Course::new();
    course.set_sources(&sources());
    let mut panel = Panel::new();
    panel.tick(&mut backend, &mut course, 0);
    assert_eq!(panel.shows(), (Mode::Pregame, "m-live"));

    let now = panel.outage(&mut backend, &mut course, 0, MAX_FAILURES + 20, "m-live");
    assert_eq!(panel.checks_owed, 1);

    let seq = panel.store.commit_seq();
    let ticked = panel.tick(&mut backend, &mut course, now + POLL_MS);
    assert!(ticked.committed.is_some(), "a game, fetched and committed");
    assert_eq!(panel.store.mode(), Mode::Pregame);
    assert_eq!(
        panel.store.commit_seq(),
        seq.wrapping_add(1),
        "one commit: the game's, with no screen put back ahead of it"
    );
    assert_eq!(panel.failures.streak(), 0);
}

#[test]
fn a_tick_whose_fetch_was_held_back_for_the_knob_leaves_the_count_of_failed_polls_alone() {
    let mut backend = Backend::new();
    let mut course = Course::new();
    course.set_sources(&sources());
    let mut panel = Panel::new();
    panel.tick(&mut backend, &mut course, 0);
    let streak = MAX_FAILURES + 2;
    let now = panel.outage(&mut backend, &mut course, 0, streak, "m-live");
    assert_eq!(panel.checks_owed, 1);
    backend.lists_up = false;
    backend.details_up = false;

    // The next poll's tick is on its clock sync when the knob is turned. By
    // the time it comes to its fetch a turn is under way, and the fetch is
    // left for the turn: the tick has asked the backend nothing.
    let poll = now + POLL_MS;
    assert_eq!(course.turn(1, poll), Turned::Began);
    let ticked = panel.tick(&mut backend, &mut course, poll + 20);
    assert_eq!(ticked.asked, None);
    assert_eq!(ticked.tick, Tick::HeldBack);
    assert!(!ticked.failed);
    assert_eq!(
        panel.failures.streak(),
        streak,
        "neither a poll that worked nor one that failed"
    );
    assert_eq!(panel.store.mode(), Mode::Error);

    // The knob rests, and its own tick fails as every poll of this outage
    // has. The outage goes on as one outage: the streak counts on, the
    // screen's minutes are still counted from its first failed poll, and it
    // owes no second update check.
    let mut now = poll + TURN_SETTLE_MS;
    let ticked = panel.tick(&mut backend, &mut course, now);
    assert_eq!(ticked.plan, Plan::Jump);
    assert!(ticked.failed);
    assert_eq!(panel.failures.streak(), streak + 1);
    for _ in 0..MAX_FAILURES {
        now += POLL_MS;
        assert!(panel.tick(&mut backend, &mut course, now).failed);
    }
    assert_eq!(panel.failures.streak(), streak + 1 + MAX_FAILURES);
    let first_failure = POLL_MS;
    let minutes = (now - first_failure) / 60_000;
    assert_eq!(
        panel
            .store
            .snapshot()
            .error
            .lines
            .last()
            .map(|line| line.as_str()),
        Some(format!("failing for {minutes}m").as_str())
    );
    assert_eq!(panel.checks_owed, 1);
}

#[test]
fn a_click_during_a_pinned_boards_failed_list_pass_does_not_end_an_outage() {
    let mut backend = Backend::new();
    let mut course = Course::new();
    course.set_sources(&sources());
    let mut panel = Panel::new();
    panel.tick(&mut backend, &mut course, 0);
    assert_eq!(course.turn(1, 1_000), Turned::Began);
    let pinned = 1_000 + TURN_SETTLE_MS;
    panel.tick(&mut backend, &mut course, pinned);
    assert_eq!(panel.shows(), (Mode::Pregame, "n-live"));

    // An outage, up to the poll before the pinned board's own look at its
    // lists.
    let polls = ((PINNED_LIST_REFRESH_MS - pinned) / POLL_MS) as u32;
    let now = panel.outage(&mut backend, &mut course, pinned, polls, "n-live");
    backend.lists_up = false;
    backend.details_up = false;

    // That look gets no list at all, which for a pinned board is not the end
    // of the tick: its game is polled all the same. But the knob is turned
    // while the lists are out, so the game is not polled either.
    let now = now + POLL_MS;
    let ticked = panel.tick_hearing(
        &mut backend,
        &mut course,
        now,
        |course| {
            assert_eq!(course.turn(1, now), Turned::Began);
        },
        |_| {},
    );
    assert_eq!(ticked.plan, Plan::Refresh);
    assert_eq!(ticked.asked, None);
    assert_eq!(ticked.tick, Tick::HeldBack);
    assert!(!ticked.failed);
    assert_eq!(panel.failures.streak(), polls);
    assert_eq!(panel.store.mode(), Mode::Error);
}

// -- A knob that does not rest -----------------------------------------------

/// The firmware's loop, as far as the course decides it: a tick whenever
/// [`Course::wake`] says so, as `Board::sleep_until` asks it, with the next
/// poll due one interval after each tick. `knob` is asked every 10 ms for the
/// clicks that arrive then. Returns each tick and when it began.
fn run_loop(
    course: &mut Course,
    backend: &mut Backend,
    poll_ms: &mut Millis,
    from: Millis,
    until: Millis,
    mut knob: impl FnMut(Millis) -> i32,
) -> Vec<(Millis, Ticked)> {
    let mut ticks = Vec::new();
    let mut now = from;
    while now < until {
        match knob(now) {
            0 => {}
            clicks => {
                course.turn(clicks, now);
            }
        }
        let due = match course.wake(*poll_ms) {
            Wake::Now => true,
            Wake::At(at_ms) => now >= at_ms,
        };
        if due {
            ticks.push((now, backend.tick(course, now)));
            *poll_ms = now + POLL_MS;
        }
        now += 10;
    }
    ticks
}

/// One click on and one click back by turns, every 100 ms: contacts that
/// have started to chatter.
fn chatter(now_ms: Millis) -> i32 {
    match now_ms % 200 {
        0 => 1,
        100 => -1,
        _ => 0,
    }
}

#[test]
fn the_loop_wakes_for_its_poll_for_a_skip_and_for_a_knob_at_rest() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    assert_eq!(course.wake(POLL_MS), Wake::At(POLL_MS), "nothing heard");

    course.turn(1, 10_000);
    assert_eq!(
        course.wake(POLL_MS),
        Wake::At(10_000 + TURN_SETTLE_MS),
        "a turn brings the tick forward to its rest"
    );
    backend.tick(&mut course, 10_000 + TURN_SETTLE_MS);

    assert_eq!(course.skip(SkipKind::Game), SkipVerdict::Armed);
    assert_eq!(course.wake(60_000), Wake::Now);
}

#[test]
fn a_hands_turn_still_puts_a_poll_off_until_the_knob_rests() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    let mut poll_ms = POLL_MS;

    // Two seconds of turning, a click every 150 ms, begun a second before
    // the poll falls due.
    let began = POLL_MS - 1_000;
    let last_click = began + 1_950;
    let ticks = run_loop(
        &mut course,
        &mut backend,
        &mut poll_ms,
        10,
        POLL_MS + 20_000,
        |now| i32::from(now >= began && now <= last_click && (now - began).is_multiple_of(150)),
    );

    // One tick: the knob's own, when it rested, and not the poll in the
    // middle of the turn, which would have fetched a game being passed over.
    assert_eq!(ticks.len(), 1);
    let (at, ticked) = &ticks[0];
    assert_eq!(*at, last_click + TURN_SETTLE_MS);
    assert_eq!(ticked.plan, Plan::Jump);
    assert!(ticked.committed.is_some());
    assert!(ticked.spinner_down);
    assert_eq!(
        poll_ms,
        at + POLL_MS,
        "and the poll interval runs from there"
    );
}

#[test]
fn a_knob_that_never_rests_does_not_stop_the_board_polling() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    let mut poll_ms = POLL_MS;

    // It starts two seconds before a poll falls due and goes on for ten
    // minutes without a third of a second's pause.
    let began = POLL_MS - 2_000;
    let stopped = began + 600_000;
    let ticks = run_loop(
        &mut course,
        &mut backend,
        &mut poll_ms,
        10,
        stopped,
        |now| if now >= began { chatter(now) } else { 0 },
    );

    // The first poll waits for the turn's five seconds to be up, which puts
    // it three seconds late. After that the turn holds nothing: a poll every
    // interval, each one asking for the game the board is on at that moment.
    let times: Vec<Millis> = ticks.iter().map(|(at, _)| *at).collect();
    assert_eq!(times[0], began + TURN_HOLD_MS);
    assert!(
        times.windows(2).all(|pair| pair[1] - pair[0] == POLL_MS),
        "{times:?}"
    );
    assert_eq!(times.len(), 20, "ten minutes of polls");
    for (at, ticked) in &ticks {
        assert!(ticked.asked.is_some(), "nothing asked at {at} ms");
        assert_eq!(ticked.tick, Tick::Polled);
        assert!(!ticked.failed);
        assert_ne!(ticked.plan, Plan::Jump, "the knob has not rested");
        assert!(!ticked.spinner_down, "and its turn is still owed a fetch");
    }
    assert!(
        ticks.iter().any(|(_, ticked)| ticked.committed.is_some()),
        "and what is found reaches the panel"
    );

    // It stops. The turn settles as any turn does: one fetch of the game it
    // stopped on, and the spinner comes down.
    let ticks = run_loop(
        &mut course,
        &mut backend,
        &mut poll_ms,
        stopped,
        stopped + 1_000,
        |_| 0,
    );
    assert_eq!(ticks.len(), 1);
    let (at, ticked) = &ticks[0];
    assert_eq!(
        *at,
        stopped - 100 + TURN_SETTLE_MS,
        "300 ms after the last click"
    );
    assert_eq!(ticked.plan, Plan::Jump);
    assert_eq!(ticked.committed.as_deref(), Some(on_board(&course)));
    assert!(ticked.spinner_down);
}

#[test]
fn a_tick_that_begins_with_a_young_turn_under_way_leaves_its_fetch_to_the_turn() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);

    // The poll's tick is on its clock sync when the knob is turned: by the
    // time it would fetch, a turn is 20 ms old.
    assert_eq!(course.turn(1, POLL_MS), Turned::Began);
    let ticked = backend.tick(&mut course, POLL_MS + 20);
    assert_eq!(ticked.plan, Plan::Poll);
    assert_eq!(ticked.asked, None, "nothing is fetched under a moving knob");
    assert_eq!(ticked.tick, Tick::HeldBack);
    assert!(!ticked.spinner_down);

    let ticked = backend.tick(&mut course, POLL_MS + TURN_SETTLE_MS);
    assert_eq!(ticked.plan, Plan::Jump);
    assert_eq!(ticked.tick, Tick::Polled);
    assert_eq!(ticked.committed.as_deref(), Some("n-live"));
}

#[test]
fn a_skip_heard_before_the_tick_takes_its_inputs_is_taken_by_that_tick_and_asks_for_no_other() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);

    // The press lands while the tick's clock sync is out: after the loop has
    // decided to tick, before the tick has asked what there is to do.
    assert_eq!(course.skip(SkipKind::Game), SkipVerdict::Armed);
    assert_eq!(course.due(), Due::Now);
    let ticked = backend.tick(&mut course, POLL_MS);
    assert_eq!(ticked.plan, Plan::Skip(SkipKind::Game));
    assert_eq!(ticked.committed.as_deref(), Some("n-live"));
    assert_eq!(
        course.due(),
        Due::Later,
        "the skip has been made; there is nothing left to wake the loop for"
    );
    assert_eq!(
        backend.asked.len(),
        2,
        "one detail for the skip, and no more"
    );
}

#[test]
fn a_skip_heard_during_a_tick_is_the_next_ticks_and_one_during_a_skip_is_rejected() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);

    // During an ordinary poll's request: armed, and wanted as soon as this
    // tick is over.
    let ticked = backend.tick_hearing(
        &mut course,
        POLL_MS,
        |_| {},
        |course| assert_eq!(course.skip(SkipKind::Game), SkipVerdict::Armed),
    );
    assert_eq!(ticked.plan, Plan::Poll);
    assert!(
        !ticked.spinner_down,
        "the spinner is the next tick's to take down"
    );
    assert_eq!(course.due(), Due::Now);

    // During the skip's own tick: rejected, and nothing more is owed.
    let ticked = backend.tick_hearing(
        &mut course,
        POLL_MS + 300,
        |course| assert_eq!(course.skip(SkipKind::Game), SkipVerdict::Rejected),
        |course| assert_eq!(course.skip(SkipKind::League), SkipVerdict::Rejected),
    );
    assert_eq!(ticked.plan, Plan::Skip(SkipKind::Game));
    assert_eq!(ticked.committed.as_deref(), Some("n-live"));
    assert!(ticked.spinner_down);
    assert_eq!(course.due(), Due::Later);
}

#[test]
fn a_rotation_does_not_step_a_board_that_was_pinned_while_its_lists_were_out() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    let ticked = backend.tick_hearing(
        &mut course,
        ROTATION_MS,
        |course| assert!(course.toggle_pin()),
        |_| {},
    );
    assert_eq!(ticked.plan, Plan::Rotate);
    assert_eq!(
        ticked.committed.as_deref(),
        Some("m-live"),
        "the press outranks the rotation it landed in"
    );
}

#[test]
fn a_tick_fetches_nothing_for_a_knob_that_turned_while_its_lists_were_out() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    let ticked = backend.tick_hearing(
        &mut course,
        ROTATION_MS,
        |course| assert_eq!(course.turn(3, ROTATION_MS + 100), Turned::Began),
        |_| {},
    );
    assert_eq!(ticked.plan, Plan::Rotate);
    assert_eq!(course.target(), Target::Turning);
    assert_eq!(ticked.asked, None, "the hand may not be done");
    assert_eq!(
        on_board(&course),
        "m-final",
        "and the rotation did not step it"
    );

    let ticked = backend.tick(&mut course, ROTATION_MS + 100 + TURN_SETTLE_MS);
    assert_eq!(ticked.plan, Plan::Jump);
    assert_eq!(ticked.committed.as_deref(), Some("m-final"));
}

#[test]
fn a_change_of_leagues_starts_the_course_over() {
    let mut backend = Backend::new();
    let mut course = under_way(&mut backend);
    turn_and_rest(&mut course, &mut backend, 1, 1_000);
    course.set_sources(&sources()[..2]);
    assert_eq!(course.target(), Target::NoGames);
    let ticked = backend.tick(&mut course, 10_000);
    assert_eq!(ticked.plan, Plan::Start);
    assert_eq!(ticked.committed.as_deref(), Some("m-live"));
}

// -- Receive buffer sizing ------------------------------------------------

/// [`poll::RESPONSE_BYTES`]'s derivation, checked against the corpus rather
/// than asserted in a comment. The binding case is a games list at the wire
/// format's own ceiling — not the logo `api_client.py` sized against.
#[test]
fn the_receive_buffer_holds_the_largest_list_the_wire_format_can_encode() {
    let longest = corpus()
        .iter()
        .map(|(name, bytes)| {
            let league = league_of(name);
            let detail = WireFeed
                .detail(league.sport, bytes)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            detail.game_id().len()
        })
        .max()
        .expect("corpus is not empty");
    assert_eq!(
        longest,
        poll::MAX_GAME_ID_BYTES,
        "game ids changed length; re-derive poll::RESPONSE_BYTES"
    );

    // `u8 version` + `u8 count`, then per entry `u8 state` + `u8 length` + id.
    let worst_list = 2 + scoreboard_wire::MAX_GAMES * (2 + poll::MAX_GAME_ID_BYTES);
    assert!(
        worst_list + poll::MAX_HEADER_BLOCK <= poll::RESPONSE_BYTES,
        "a full games list plus its headers is {} B, over the {} B buffer",
        worst_list + poll::MAX_HEADER_BLOCK,
        poll::RESPONSE_BYTES
    );
}

/// The detail half of the split, against what the corpus actually contains and
/// against the worst case the format allows for the sport with the most text.
#[test]
fn the_detail_half_holds_every_corpus_payload_with_room_for_the_wire_maximum() {
    let largest = corpus()
        .iter()
        .map(|(_, bytes)| bytes.len())
        .max()
        .expect("corpus is not empty");
    assert!(
        largest + poll::MAX_HEADER_BLOCK <= poll::DETAIL_BYTES,
        "corpus maximum {largest} B plus headers does not fit {} B",
        poll::DETAIL_BYTES
    );
    // Headroom for the text-heavy case the corpus has no fixture for: a live
    // game carrying a play line at the wire's 255-byte cap, on top of the
    // largest payload measured.
    assert!(
        largest + scoreboard_wire::MAX_STRING_BYTES + poll::MAX_HEADER_BLOCK <= poll::DETAIL_BYTES
    );
}

#[test]
fn the_logo_half_holds_a_crest_and_its_headers() {
    const CREST_BYTES: usize = 24 * 24 * 2;
    const { assert!(CREST_BYTES + poll::MAX_HEADER_BLOCK <= poll::LOGO_BYTES) };
}

// ---------------------------------------------------------------------------
// The watchdog health gate (BACKLOG 69, refined by BACKLOG 70 and again when
// it stopped being optional on fleet builds)
// ---------------------------------------------------------------------------

mod health_gate {
    use std::vec::Vec;

    use crate::poll::{Health, LinkClock, MAX_FAILURES, SILENCE_INTERVALS, Unhealthy, gate};

    /// The default cadence, so the numbers below read as the device's.
    const INTERVAL: u32 = 30;
    /// The point at which a waiting request becomes a reset: 90 s.
    const LIMIT: u32 = SILENCE_INTERVALS * INTERVAL;
    /// The feeder's check cadence at the default 8 s timeout (`timeout / 4`).
    const CHECK_EVERY: u32 = 2;

    /// A device that is polling happily.
    fn healthy() -> Health {
        Health {
            streak: 0,
            since_success_s: Some(1),
            since_answer_s: Some(1),
            unanswered_s: None,
        }
    }

    /// One request, as the link clock sees it.
    #[derive(Clone, Copy)]
    enum Request {
        /// A status line arrived `rtt` seconds later — any status at all.
        Answered { rtt: u32 },
        /// Nothing came back; the client's own timeout ends it.
        Lost,
        /// The URL did not parse, so it never left the device.
        NeverLeft,
    }

    /// What a simulated run saw.
    struct Run {
        /// The first check the gate refused, and why.
        starved: Option<(u32, Unhealthy)>,
        /// The longest "time since anything answered" any check observed —
        /// the number the *silence* gate keyed on, kept so the quiet-poller
        /// tests can show they are exactly the cases that gate got wrong.
        longest_quiet: u32,
    }

    /// Drive a [`LinkClock`] through `seconds` of a poller whose traffic is
    /// `sends(t)`, consulting the gate every [`CHECK_EVERY`] seconds as the
    /// feeder does. Answers that land in a second are applied before that
    /// second's sends, which is the order a read loop produces: bytes arrive,
    /// then the next read goes out.
    fn run(seconds: u32, poll_interval: u32, mut sends: impl FnMut(u32) -> Option<Request>) -> Run {
        let mut clock = LinkClock::new();
        let mut answers_due: Vec<u32> = Vec::new();
        let mut longest_quiet = 0;
        for now in 0..=seconds {
            if answers_due.contains(&now) {
                clock.answer(now);
                answers_due.retain(|&due| due != now);
            }
            match sends(now) {
                Some(Request::Answered { rtt }) => {
                    let _ = clock.ask(now);
                    answers_due.push(now + rtt);
                }
                Some(Request::Lost) => {
                    let _ = clock.ask(now);
                }
                Some(Request::NeverLeft) => {
                    let started = clock.ask(now);
                    clock.withdraw(started);
                }
                None => {}
            }
            if now % CHECK_EVERY == 0 {
                let health = Health {
                    streak: 0,
                    since_success_s: None,
                    since_answer_s: clock.since_answer_s(now),
                    unanswered_s: clock.unanswered_s(now),
                };
                longest_quiet = longest_quiet.max(health.since_answer_s.unwrap_or(now));
                if let Some(verdict) = gate(true, Some(poll_interval), &health) {
                    return Run {
                        starved: Some((now, verdict)),
                        longest_quiet,
                    };
                }
            }
        }
        Run {
            starved: None,
            longest_quiet,
        }
    }

    #[test]
    fn a_working_device_earns_its_feed() {
        assert_eq!(gate(true, Some(INTERVAL), &healthy()), None);
        // And over a whole day of polls that each answer within a second.
        let day = run(86_400, INTERVAL, |t| {
            (t % INTERVAL == 0).then_some(Request::Answered { rtt: 1 })
        });
        assert!(day.starved.is_none());
    }

    #[test]
    fn a_stalled_render_loop_starves_whatever_the_network_is_doing() {
        assert_eq!(
            gate(false, Some(INTERVAL), &healthy()),
            Some(Unhealthy::RenderLoopStalled)
        );
        // Including in setup mode, where the network half does not apply.
        assert_eq!(
            gate(false, None, &Health::new()),
            Some(Unhealthy::RenderLoopStalled)
        );
    }

    #[test]
    fn setup_mode_ignores_the_network_entirely() {
        // There is no poller in setup mode. Whatever the link clock says, it
        // is not about anything the device is trying to do, and gating on it
        // would reset the device while somebody typed a password into it.
        let waiting_forever = Health {
            unanswered_s: Some(100_000),
            ..Health::new()
        };
        assert_eq!(gate(true, None, &waiting_forever), None);
    }

    /// THE BACKLOG 69 DRILL: requests keep going out, nothing comes back — the
    /// overnight failure, and the 2026-10-12/13 field outages. Healthy for ten
    /// minutes, then the link dies under a poller that keeps trying.
    #[test]
    fn requests_sent_into_a_dead_link_starve() {
        const DIES_AT: u32 = 600;
        let run = run(3_600, INTERVAL, |t| {
            (t % INTERVAL == 0).then_some(if t < DIES_AT {
                Request::Answered { rtt: 1 }
            } else {
                Request::Lost
            })
        });
        // The first unanswered request left at 600, its retries at 630 and 660
        // did not restart the count, and the first check past 90 s of waiting
        // is the one at 692.
        assert_eq!(
            run.starved,
            Some((DIES_AT + 92, Unhealthy::LinkSilent { seconds: 92 }))
        );
    }

    #[test]
    fn the_oldest_unanswered_request_sets_the_patience() {
        let mut clock = LinkClock::new();
        assert!(clock.ask(0), "the first request starts the clock");
        assert!(!clock.ask(45), "a retry does not restart it");
        assert_eq!(clock.unanswered_s(91), Some(91));
        let health = Health {
            unanswered_s: clock.unanswered_s(91),
            ..Health::new()
        };
        assert_eq!(
            gate(true, Some(INTERVAL), &health),
            Some(Unhealthy::LinkSilent { seconds: 91 })
        );
    }

    /// A request in flight is not silence, however long the quiet before it.
    /// This is the race a "has anything been asked since the last answer"
    /// rule would lose: the feeder checking in the few hundred milliseconds
    /// between a request leaving and its answer arriving.
    #[test]
    fn a_request_in_flight_is_not_silence() {
        let mut clock = LinkClock::new();
        clock.answer(0);
        // Five quiet minutes — an empty slate on a long rotation — then a
        // request leaves.
        assert!(clock.ask(300));
        for now in [300, 301, 314] {
            let health = Health {
                since_answer_s: clock.since_answer_s(now),
                unanswered_s: clock.unanswered_s(now),
                ..Health::new()
            };
            assert_eq!(
                gate(true, Some(INTERVAL), &health),
                None,
                "{now}: waiting {} s is a request, not a dead link",
                now - 300
            );
        }
        clock.answer(315);
        assert_eq!(clock.unanswered_s(315), None);
        assert_eq!(clock.since_answer_s(320), Some(5));
    }

    /// THE BACKLOG 70 DISTINCTION: a backend that is answering and failing
    /// must never starve the watchdog. A 404, a 500 and a body that will not
    /// decode all reach the client as a status line — an *answer*, which
    /// proves DNS resolved, TCP connected and bytes crossed both ways.
    #[test]
    fn a_backend_that_answers_and_fails_never_starves() {
        let answering_but_broken = Health {
            // Long past MAX_FAILURES, and deliberately irrelevant.
            streak: 500,
            // Nothing has *succeeded* for an hour.
            since_success_s: Some(3_600),
            // But something answered a second ago, and nothing is waiting.
            since_answer_s: Some(1),
            unanswered_s: None,
        };
        assert_eq!(gate(true, Some(INTERVAL), &answering_but_broken), None);

        // A day of 500s and 404s is, to the link clock, a day of answers.
        let outage = run(86_400, INTERVAL, |t| {
            (t % INTERVAL == 0).then_some(Request::Answered { rtt: 2 })
        });
        assert!(outage.starved.is_none());
    }

    /// The same fact stated as the regression it guards: the streak is not an
    /// input. Keying on it is what made the first version of the gate
    /// reboot-loop through a backend outage.
    #[test]
    fn the_failure_streak_is_not_an_input_to_the_gate() {
        for streak in [0, 1, MAX_FAILURES, 19, 10_000] {
            for unanswered_s in [None, Some(0), Some(LIMIT)] {
                let health = Health {
                    streak,
                    since_success_s: None,
                    since_answer_s: Some(0),
                    unanswered_s,
                };
                assert_eq!(
                    gate(true, Some(INTERVAL), &health),
                    None,
                    "streak {streak} must not starve a device whose link is answering"
                );
            }
        }
    }

    #[test]
    fn waiting_exactly_at_the_limit_is_still_fed() {
        // Strictly greater, so the boundary belongs to the healthy side — a
        // request that is answered on its deadline is not late.
        let at_limit = Health {
            unanswered_s: Some(LIMIT),
            ..Health::new()
        };
        assert_eq!(gate(true, Some(INTERVAL), &at_limit), None);
        let past_it = Health {
            unanswered_s: Some(LIMIT + 1),
            ..Health::new()
        };
        assert_eq!(
            gate(true, Some(INTERVAL), &past_it),
            Some(Unhealthy::LinkSilent { seconds: LIMIT + 1 })
        );
    }

    #[test]
    fn a_device_that_has_sent_nothing_has_proved_nothing() {
        // The silence gate counted from boot for a device that had never been
        // answered. Nothing sent is no evidence either way, so there is no
        // fallback any more: the first request that leaves starts the count.
        assert_eq!(gate(true, Some(INTERVAL), &Health::new()), None);
    }

    #[test]
    fn the_interval_scales_the_patience() {
        let health = Health {
            unanswered_s: Some(200),
            ..Health::new()
        };
        // A 30 s poller has run out of patience by 200 s...
        assert!(gate(true, Some(30), &health).is_some());
        // ...and a 120 s one has not.
        assert_eq!(gate(true, Some(120), &health), None);
    }

    // -- The three quiet pollers the silence gate would have rebooted ------

    /// QUIET CASE 1: an empty slate. With no game in any enabled league the
    /// tick makes no request, and the lists refresh once per rotation — here a
    /// 10 s poll with the default 60 s rotation, a plausible "fast scores"
    /// setting. Two hours of an off day.
    #[test]
    fn an_empty_slate_on_a_long_rotation_is_quiet_not_dead() {
        const POLL: u32 = 10;
        const ROTATION: u32 = 60;
        let run = run(7_200, POLL, |t| {
            (t % ROTATION == 0).then_some(Request::Answered { rtt: 1 })
        });
        assert!(
            run.longest_quiet > SILENCE_INTERVALS * POLL,
            "the scenario must be one the silence gate starved on"
        );
        assert!(run.starved.is_none(), "starved at {:?}", run.starved);
    }

    /// QUIET CASE 2: no sports enabled. The clock sync is daily and the update
    /// check hourly, so nothing is asked for an hour at a time.
    #[test]
    fn no_sports_enabled_is_quiet_not_dead() {
        let run = run(6 * 3_600, INTERVAL, |t| {
            (t % 3_600 == 0).then_some(Request::Answered { rtt: 1 })
        });
        assert!(run.longest_quiet > LIMIT);
        assert!(run.starved.is_none(), "starved at {:?}", run.starved);
    }

    /// QUIET CASE 3: an `api.url` that does not parse — empty, or typed
    /// without a scheme. Every tick tries, and every try is refused before it
    /// leaves the device, so the clock never starts and the error screen is
    /// what the owner sees.
    #[test]
    fn an_api_url_that_does_not_parse_never_starts_the_clock() {
        let run = run(6 * 3_600, INTERVAL, |t| {
            (t % INTERVAL == 0).then_some(Request::NeverLeft)
        });
        assert!(run.longest_quiet > LIMIT, "nothing has ever answered");
        assert!(run.starved.is_none(), "starved at {:?}", run.starved);
    }

    #[test]
    fn withdrawing_a_request_that_never_left_keeps_an_older_claim() {
        let mut clock = LinkClock::new();
        assert!(clock.ask(0), "a real request, never answered");
        // The next one's URL does not parse. It did not start the clock, so
        // withdrawing it must not stop the clock the real one started.
        let started = clock.ask(30);
        assert!(!started);
        clock.withdraw(started);
        assert_eq!(clock.unanswered_s(30), Some(30));
    }

    /// A quiet poller still catches the failure, one request late: the link
    /// dies in the middle of a five-minute rotation on an empty slate, and the
    /// next refresh is the request that finds out.
    #[test]
    fn a_link_that_dies_while_quiet_is_caught_by_the_next_request() {
        const ROTATION: u32 = 300;
        const DIES_AT: u32 = 3_000;
        let run = run(7_200, INTERVAL, |t| {
            (t % ROTATION == 0).then_some(if t < DIES_AT {
                Request::Answered { rtt: 1 }
            } else {
                Request::Lost
            })
        });
        assert_eq!(
            run.starved,
            Some((DIES_AT + 92, Unhealthy::LinkSilent { seconds: 92 }))
        );
    }

    /// A trial image whose first requests go unanswered starves well inside
    /// the OTA confirm's deadline, so the bootloader reverts it rather than
    /// the deadline confirming it. Deliberate — the firmware's
    /// `supervise::CONFIRM_DEADLINE_S` docs carry the argument — and pinned
    /// here because the gate has no notion of a trial: if it ever grows one,
    /// this is the test that has to change on purpose.
    #[test]
    fn a_trial_whose_requests_go_unanswered_starves_before_the_confirm_deadline() {
        /// `supervise::CONFIRM_DEADLINE_S` in the firmware.
        const CONFIRM_DEADLINE_S: u32 = 600;
        /// A join and a DHCP lease after the swap boot, then the first poll.
        const FIRST_POLL: u32 = 40;
        let run = run(CONFIRM_DEADLINE_S, INTERVAL, |t| {
            (t >= FIRST_POLL && (t - FIRST_POLL).is_multiple_of(45)).then_some(Request::Lost)
        });
        let (starved_at, verdict) = run.starved.expect("an unanswered trial must starve");
        assert!(starved_at < CONFIRM_DEADLINE_S);
        assert_eq!(verdict, Unhealthy::LinkSilent { seconds: 92 });
    }

    // -- The OTA download: one request per read ----------------------------

    /// A slow transfer that keeps moving never waits long: every read is a
    /// request of its own and every chunk is its answer. Twenty minutes at a
    /// chunk per five seconds is far slower than any real link.
    #[test]
    fn a_slow_download_that_keeps_moving_is_fed() {
        let run = run(1_200, INTERVAL, |t| {
            (t % 5 == 0).then_some(Request::Answered { rtt: 5 })
        });
        assert!(run.starved.is_none(), "starved at {:?}", run.starved);
    }

    /// A transfer that stalls part-way is a read that never returns, and the
    /// gate catches it inside the same bound as any other unanswered request —
    /// well before the download's own 240 s ceiling would give up on it.
    #[test]
    fn a_download_that_stalls_starves_like_any_unanswered_request() {
        const STALLS_AT: u32 = 120;
        let run = run(1_200, INTERVAL, |t| match t {
            t if t < STALLS_AT && t % 2 == 0 => Some(Request::Answered { rtt: 2 }),
            STALLS_AT => Some(Request::Lost),
            _ => None,
        });
        assert_eq!(
            run.starved,
            Some((STALLS_AT + 92, Unhealthy::LinkSilent { seconds: 92 }))
        );
    }
}

// ---------------------------------------------------------------------------
// Confirming an image the bootloader has not been told to keep
// ---------------------------------------------------------------------------

mod confirm {
    use crate::poll::{
        CONFIRM_DEADLINE_S, CONFIRM_MIN_UPTIME_S, Confirm, Evidence, Unconfirmed, Wiring, confirm,
    };

    /// A station that has been up a minute: never stalled, on its network,
    /// answered by the backend, its hardware running from a description.
    const GOOD: Unconfirmed = Unconfirmed {
        ever_stalled: false,
        uptime_s: 60,
        provisioned: true,
        answered: Some(true),
        wiring: Wiring::Clear,
    };

    /// Every image a feeder can describe, at uptimes either side of every
    /// number the decision reads.
    fn every_image() -> impl Iterator<Item = Unconfirmed> {
        let uptimes = [
            0,
            CONFIRM_MIN_UPTIME_S - 1,
            CONFIRM_MIN_UPTIME_S,
            299,
            300,
            CONFIRM_DEADLINE_S - 1,
            CONFIRM_DEADLINE_S,
            100_000,
        ];
        let answers = [None, Some(false), Some(true)];
        let wirings = [Wiring::Clear, Wiring::Wait, Wiring::Revert];
        uptimes.into_iter().flat_map(move |uptime_s| {
            answers.into_iter().flat_map(move |answered| {
                wirings.into_iter().flat_map(move |wiring| {
                    [false, true].into_iter().flat_map(move |ever_stalled| {
                        [false, true]
                            .into_iter()
                            .map(move |provisioned| Unconfirmed {
                                ever_stalled,
                                uptime_s,
                                provisioned,
                                answered,
                                wiring,
                            })
                    })
                })
            })
        })
    }

    #[test]
    fn a_healthy_described_station_is_confirmed_on_its_first_answer() {
        assert_eq!(confirm(&GOOD), Confirm::Now(Evidence::Whole));
        assert_eq!(
            confirm(&Unconfirmed {
                uptime_s: CONFIRM_MIN_UPTIME_S,
                ..GOOD
            }),
            Confirm::Now(Evidence::Whole)
        );
    }

    #[test]
    fn nothing_is_confirmed_before_the_floor() {
        assert_eq!(
            confirm(&Unconfirmed {
                uptime_s: CONFIRM_MIN_UPTIME_S - 1,
                ..GOOD
            }),
            Confirm::Wait
        );
    }

    #[test]
    fn an_image_that_ever_stalled_is_never_confirmed() {
        for uptime_s in [60, CONFIRM_DEADLINE_S, 100_000] {
            assert_eq!(
                confirm(&Unconfirmed {
                    ever_stalled: true,
                    uptime_s,
                    ..GOOD
                }),
                Confirm::Wait
            );
        }
    }

    #[test]
    fn an_unresolved_network_phase_is_never_confirmed() {
        for uptime_s in [60, CONFIRM_DEADLINE_S, 100_000] {
            assert_eq!(
                confirm(&Unconfirmed {
                    provisioned: false,
                    uptime_s,
                    ..GOOD
                }),
                Confirm::Wait
            );
        }
    }

    #[test]
    fn setup_mode_has_no_answer_to_wait_for() {
        assert_eq!(
            confirm(&Unconfirmed {
                answered: None,
                uptime_s: CONFIRM_MIN_UPTIME_S,
                ..GOOD
            }),
            Confirm::Now(Evidence::Whole)
        );
    }

    #[test]
    fn a_station_nobody_answers_is_confirmed_at_the_deadline_and_says_so() {
        let unanswered = Unconfirmed {
            answered: Some(false),
            ..GOOD
        };
        assert_eq!(
            confirm(&Unconfirmed {
                uptime_s: CONFIRM_DEADLINE_S - 1,
                ..unanswered
            }),
            Confirm::Wait
        );
        assert_eq!(
            confirm(&Unconfirmed {
                uptime_s: CONFIRM_DEADLINE_S,
                ..unanswered
            }),
            Confirm::Now(Evidence::Deadline)
        );
    }

    /// The rule the crossing of a unit in the field rests on. Its new
    /// firmware arrives with no description; confirmed like that, it could
    /// never be taken back, and the panel would stay dark.
    #[test]
    fn an_image_that_is_not_driving_from_a_description_is_never_confirmed() {
        for image in every_image() {
            if image.wiring != Wiring::Clear {
                assert!(
                    !matches!(confirm(&image), Confirm::Now(_)),
                    "confirmed {image:?}"
                );
            }
        }
        // Not even at the deadline that confirms an image nobody answers.
        assert_eq!(
            confirm(&Unconfirmed {
                wiring: Wiring::Wait,
                answered: Some(false),
                uptime_s: CONFIRM_DEADLINE_S,
                ..GOOD
            }),
            Confirm::Wait
        );
    }

    #[test]
    fn an_image_out_of_time_with_no_description_is_given_up_whatever_else_is_true() {
        for image in every_image() {
            assert_eq!(
                confirm(&image) == Confirm::GiveUp,
                image.wiring == Wiring::Revert,
                "{image:?}"
            );
        }
    }

    #[test]
    fn every_confirmation_had_all_of_its_conditions() {
        for image in every_image() {
            let Confirm::Now(evidence) = confirm(&image) else {
                continue;
            };
            assert!(!image.ever_stalled, "{image:?}");
            assert!(image.uptime_s >= CONFIRM_MIN_UPTIME_S, "{image:?}");
            assert!(image.provisioned, "{image:?}");
            assert_eq!(image.wiring, Wiring::Clear, "{image:?}");
            match evidence {
                Evidence::Whole => assert_ne!(image.answered, Some(false), "{image:?}"),
                Evidence::Deadline => {
                    assert_eq!(image.answered, Some(false), "{image:?}");
                    assert!(image.uptime_s >= CONFIRM_DEADLINE_S, "{image:?}");
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Setup mode's retry of a configured network
// ---------------------------------------------------------------------------

mod setup_retry {
    use crate::poll::{SETUP_RETRY_IDLE_S, setup_retry};
    use crate::snapshot::SetupReason;

    /// Three failed attempts take about this long; setup mode starts after.
    const ENTERED: u32 = 90;

    #[test]
    fn the_wait_is_five_minutes() {
        // The number the field case is sized by — long enough to type a
        // password, short enough that a router outage costs minutes. If this
        // changes, the docs on the constant have to change with it.
        assert_eq!(SETUP_RETRY_IDLE_S, 300);
    }

    /// THE FIELD CASE: a power cut, the router slower to come back than the
    /// scoreboard, three attempts spent against nothing, and nobody near the
    /// portal. Five quiet minutes later, try the network again.
    #[test]
    fn a_failed_connection_retries_after_five_quiet_minutes() {
        let due_at = ENTERED + SETUP_RETRY_IDLE_S;
        assert_eq!(
            setup_retry(SetupReason::ConnectionFailed, ENTERED, None, due_at - 1),
            None
        );
        assert_eq!(
            setup_retry(SetupReason::ConnectionFailed, ENTERED, None, due_at),
            Some(SETUP_RETRY_IDLE_S)
        );
    }

    /// The reason is sticky across the three attempts, so one rejection from
    /// a router that is still starting up reads as a wrong password. It gets
    /// the same retry.
    #[test]
    fn a_rejected_password_retries_too() {
        assert_eq!(
            setup_retry(SetupReason::BadAuth, ENTERED, None, ENTERED + SETUP_RETRY_IDLE_S),
            Some(SETUP_RETRY_IDLE_S)
        );
    }

    /// A device with no network configured has nothing to retry, and a reboot
    /// would only take the access point away from whoever is about to set it
    /// up — however long it has sat there.
    #[test]
    fn an_unconfigured_device_never_retries() {
        for now in [ENTERED + SETUP_RETRY_IDLE_S, 86_400, u32::MAX] {
            assert_eq!(setup_retry(SetupReason::NoConfig, ENTERED, None, now), None);
        }
    }

    /// Somebody using the portal restarts the count, so the access point is
    /// never pulled out from under them.
    #[test]
    fn portal_activity_restarts_the_count() {
        let joined = ENTERED + 200;
        assert_eq!(
            setup_retry(
                SetupReason::ConnectionFailed,
                ENTERED,
                Some(joined),
                ENTERED + SETUP_RETRY_IDLE_S
            ),
            None,
            "five minutes after entering, but only 100 s after a phone joined"
        );
        assert_eq!(
            setup_retry(
                SetupReason::ConnectionFailed,
                ENTERED,
                Some(joined),
                joined + SETUP_RETRY_IDLE_S
            ),
            Some(SETUP_RETRY_IDLE_S)
        );
    }

    #[test]
    fn a_person_working_through_the_portal_is_never_interrupted() {
        // A request every two minutes for an hour — a slow typist with the
        // page open. Never due.
        for now in ENTERED..ENTERED + 3_600 {
            let last_request = ENTERED + (now - ENTERED) / 120 * 120;
            assert_eq!(
                setup_retry(SetupReason::BadAuth, ENTERED, Some(last_request), now),
                None,
                "{now}"
            );
        }
    }

    #[test]
    fn activity_before_setup_mode_does_not_shorten_the_wait() {
        // Uptime seconds from before the access point came up cannot be
        // portal activity; the count still starts at entering setup mode.
        assert_eq!(
            setup_retry(
                SetupReason::ConnectionFailed,
                ENTERED,
                Some(10),
                ENTERED + SETUP_RETRY_IDLE_S - 1
            ),
            None
        );
    }
}

mod led {
    use std::vec::Vec;

    use crate::led::{Facts, Pattern, TICK_MS};

    /// Every look the owner can play, including the one `choose` never picks.
    const LOOKS: [Pattern; 5] = [
        Pattern::Solid,
        Pattern::FastBlink,
        Pattern::InvertedHeartbeat,
        Pattern::SlowBlink,
        Pattern::Heartbeat,
    ];

    /// Station mode, polling happily, nothing in flight, the hardware running
    /// from its description.
    const QUIET: Facts = Facts {
        ota_busy: false,
        needs_confirm: false,
        setup_mode: false,
        healthy: true,
        described: true,
    };

    /// The waveform over `ticks` ticks, from tick 0.
    fn waveform(pattern: Pattern, ticks: u32) -> Vec<bool> {
        (0..ticks).map(|tick| pattern.level(tick)).collect()
    }

    /// A common period for every look, so sequences can be compared whole.
    fn common_period() -> u32 {
        LOOKS.iter().map(|look| look.period()).fold(1, lcm)
    }

    fn lcm(a: u32, b: u32) -> u32 {
        fn gcd(a: u32, b: u32) -> u32 {
            if b == 0 { a } else { gcd(b, a % b) }
        }
        a / gcd(a, b) * b
    }

    #[test]
    fn a_quiet_station_heartbeats() {
        assert_eq!(Pattern::choose(QUIET), Pattern::Heartbeat);
    }

    #[test]
    fn an_update_outranks_everything() {
        // Even a trial image in setup mode with a stalled render loop and no
        // description: if an update is in flight, the human must not pull the
        // plug.
        let busy = Facts {
            ota_busy: true,
            needs_confirm: true,
            setup_mode: true,
            healthy: false,
            described: false,
        };
        assert_eq!(Pattern::choose(busy), Pattern::FastBlink);
        assert_eq!(
            Pattern::choose(Facts {
                ota_busy: true,
                ..QUIET
            }),
            Pattern::FastBlink
        );
    }

    #[test]
    fn an_unconfirmed_image_outranks_health() {
        let trial = Facts {
            needs_confirm: true,
            ..QUIET
        };
        assert_eq!(Pattern::choose(trial), Pattern::InvertedHeartbeat);
        // Unhealthy as well: still the trial look. The reset that follows
        // tells the rest of the story.
        assert_eq!(
            Pattern::choose(Facts {
                healthy: false,
                ..trial
            }),
            Pattern::InvertedHeartbeat
        );
        assert_eq!(
            Pattern::choose(Facts {
                setup_mode: true,
                ..trial
            }),
            Pattern::InvertedHeartbeat
        );
        // A unit in the field crosses over this way: its new firmware starts
        // with no description, on trial. The look is the trial's until the
        // image is confirmed, which it is only once a description drives it.
        assert_eq!(
            Pattern::choose(Facts {
                described: false,
                ..trial
            }),
            Pattern::InvertedHeartbeat
        );
    }

    #[test]
    fn a_unit_driving_nothing_asks_for_attention() {
        // Confirmed firmware, on its network, polling happily, and no
        // description: the panel is dark, and the LED is what says the unit
        // is alive and waiting for one.
        assert_eq!(
            Pattern::choose(Facts {
                described: false,
                ..QUIET
            }),
            Pattern::SlowBlink
        );
        // It is the same look whatever else also wants attention.
        assert_eq!(
            Pattern::choose(Facts {
                described: false,
                setup_mode: true,
                healthy: false,
                ..QUIET
            }),
            Pattern::SlowBlink
        );
    }

    #[test]
    fn setup_mode_and_an_unhappy_gate_share_the_attention_look() {
        assert_eq!(
            Pattern::choose(Facts {
                setup_mode: true,
                ..QUIET
            }),
            Pattern::SlowBlink
        );
        assert_eq!(
            Pattern::choose(Facts {
                healthy: false,
                ..QUIET
            }),
            Pattern::SlowBlink
        );
        // Setup mode's own health is only the render loop's, and it does not
        // change the look either way.
        assert_eq!(
            Pattern::choose(Facts {
                setup_mode: true,
                healthy: false,
                ..QUIET
            }),
            Pattern::SlowBlink
        );
    }

    #[test]
    fn choose_never_picks_solid() {
        // Solid means "provisioning", and provisioning is over before there
        // are facts. Exhaustive over the thirty-two fact combinations.
        for bits in 0u8..32 {
            let facts = Facts {
                ota_busy: bits & 1 != 0,
                needs_confirm: bits & 2 != 0,
                setup_mode: bits & 4 != 0,
                healthy: bits & 8 != 0,
                described: bits & 16 != 0,
            };
            assert_ne!(Pattern::choose(facts), Pattern::Solid, "{facts:?}");
        }
    }

    #[test]
    fn every_chosen_look_animates() {
        // A static LED must never read as healthy — or as anything `choose`
        // can return. Solid is the one exception and it is never chosen.
        for look in LOOKS {
            let wave = waveform(look, look.period());
            let lit = wave.iter().filter(|&&on| on).count();
            if look == Pattern::Solid {
                assert_eq!(lit, wave.len(), "solid is on throughout");
            } else {
                assert!(
                    lit > 0 && lit < wave.len(),
                    "{look:?} must change level within one period"
                );
            }
        }
    }

    #[test]
    fn the_healthy_look_is_mostly_dark() {
        // So a frozen LED most likely lands on "off", which is alarming, and
        // never on a look that could be mistaken for a live heartbeat.
        let wave = waveform(Pattern::Heartbeat, Pattern::Heartbeat.period());
        let lit = wave.iter().filter(|&&on| on).count() as u32;
        assert_eq!(lit * 100 / Pattern::Heartbeat.period(), 20, "20 % duty");
        // Two separate blips, not one long one: both edges inside the period.
        assert_eq!(
            wave,
            [
                true, false, false, true, false, false, false, false, false, false
            ]
        );
    }

    #[test]
    fn the_inverted_heartbeat_is_the_complement() {
        let period = Pattern::Heartbeat.period();
        assert_eq!(Pattern::InvertedHeartbeat.period(), period);
        for tick in 0..period * 3 {
            assert_eq!(
                Pattern::InvertedHeartbeat.level(tick),
                !Pattern::Heartbeat.level(tick),
                "tick {tick}"
            );
        }
    }

    #[test]
    fn the_blinks_are_square_and_at_their_rates() {
        // Slow: 1 s on, 1 s off. Fast: 5 Hz. Both 50 % duty.
        let slow = waveform(Pattern::SlowBlink, Pattern::SlowBlink.period());
        assert_eq!(slow.len() as u64 * TICK_MS, 2_000);
        assert!(slow[..10].iter().all(|&on| on) && slow[10..].iter().all(|&on| !on));
        let fast = waveform(Pattern::FastBlink, Pattern::FastBlink.period());
        assert_eq!(fast.len() as u64 * TICK_MS, 200);
        assert_eq!(fast, [true, false]);
    }

    #[test]
    fn every_look_repeats_at_its_period() {
        for look in LOOKS {
            let period = look.period();
            for tick in 0..period * 4 {
                assert_eq!(
                    look.level(tick),
                    look.level(tick + period),
                    "{look:?} at tick {tick}"
                );
            }
        }
    }

    #[test]
    fn no_two_looks_coincide() {
        // Shape, not rate: over a common period, every pair of looks differs
        // somewhere, so a person watching for one period can name the look.
        let period = common_period();
        for (i, a) in LOOKS.iter().enumerate() {
            for b in &LOOKS[i + 1..] {
                assert_ne!(waveform(*a, period), waveform(*b, period), "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn a_wrapping_tick_count_is_harmless() {
        // The owner's count is a wrapping u32; the waveform is a phase within
        // the period, so the only effect of a wrap is one phase jump.
        for look in LOOKS {
            let _ = look.level(u32::MAX);
            let _ = look.level(0);
        }
    }

    #[test]
    fn the_names_are_distinct() {
        let mut names: Vec<&str> = LOOKS.iter().map(|look| look.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), LOOKS.len());
    }
}

// =========================================================================
// Basketball's per-league rules (NCAAB.md D2)
// =========================================================================

use crate::basketball::{BasketballRules, CourtLines, Length};
use crate::periods::Periods;

fn period_name(periods: Periods, period: u8) -> String {
    let mut text = Text::new();
    periods.write_name(period, &mut text);
    text.as_str().to_string()
}

#[test]
fn periods_name_regulation_from_their_table_and_count_overtime_past_it() {
    let quarters: Vec<String> = (0..=7).map(|p| period_name(Periods::QUARTERS, p)).collect();
    assert_eq!(quarters, ["", "Q1", "Q2", "Q3", "Q4", "OT", "2OT", "3OT"]);
    let halves: Vec<String> = (0..=5).map(|p| period_name(Periods::HALVES, p)).collect();
    assert_eq!(halves, ["", "1ST", "2ND", "OT", "2OT", "3OT"]);
    assert_eq!(Periods::QUARTERS.regulation(), 4);
    assert_eq!(Periods::HALVES.regulation(), 2);
}

#[test]
fn a_basketball_league_resolves_its_rules_and_an_unknown_one_plays_the_nbas() {
    assert_eq!(BasketballRules::of(&nba_league()), BasketballRules::NBA);
    let unknown = LeagueId::from_slug(Sport::Basketball, "some-new-league");
    assert_eq!(unknown.key.as_str(), "basketball/some-new-league");
    assert_eq!(BasketballRules::of(&unknown), BasketballRules::NBA);
}

#[test]
fn rule_book_lengths_are_exact() {
    assert_eq!(Length::ft(23, 9, 0).feet(), 23.75);
    assert_eq!(CourtLines::NBA.corner.feet(), 22.0);
    assert_eq!(CourtLines::NBA.lane_half.feet(), 8.0);
    // 22 ft 1¾ in: an eighth-inch unit holds a rule book's fractions exactly.
    assert_eq!(Length::ft(22, 1, 6), Length::ft(22, 0, 14));
}

#[test]
fn a_final_counts_overtime_from_its_regulation() {
    let team = scoreboard_wire::FinalTeam {
        abbreviation: "AWY",
        score: 70,
        colors: scoreboard_wire::TeamColors {
            primary: 0x00_FF_00_00,
            alternate: 0,
        },
        line_score: &[30, 30, 10],
    };
    let banner = |sport, periods, regulation| {
        let mut store = Store::new();
        store.commit_linescore_final(
            &LinescoreFinal {
                sport,
                game_id: "g1",
                periods,
                regulation,
                away: team,
                home: scoreboard_wire::FinalTeam { score: 72, ..team },
            },
            Logos::default(),
            0,
        );
        store.snapshot().linescore_final.final_text.as_str().to_string()
    };
    // Halves: overtime is period 3 (NCAAB.md D6).
    assert_eq!(banner(Sport::Basketball, 2, 2), "FINAL");
    assert_eq!(banner(Sport::Basketball, 3, 2), "FINAL/OT");
    assert_eq!(banner(Sport::Basketball, 4, 2), "F/2OT");
    // Quarters, as before.
    assert_eq!(banner(Sport::Basketball, 5, 4), "FINAL/OT");
    assert_eq!(banner(Sport::Football, 5, 4), "F/OT");
    assert_eq!(banner(Sport::Football, 6, 4), "F/2OT");
}

#[test]
fn the_crunch_clock_is_under_a_minute_in_either_shape_and_never_all_zeros() {
    use crate::sports::crunch_clock;
    for clock in ["39.0", "0.4", "0:39", "0:01"] {
        assert!(crunch_clock(clock), "{clock} is crunch time");
    }
    // A minute or more, and ESPN's frozen clocks.
    for clock in ["1:00", "12:00", "20:00", "0.0", "0:00", ""] {
        assert!(!crunch_clock(clock), "{clock} is not");
    }
}

#[test]
fn a_line_score_gathers_every_overtime_into_one_column() {
    // Football's overtime: four quarters numbered, then "OT".
    let store = committed("football/nfl/final_ot");
    let header = store.snapshot().linescore_final.header_row.as_str().to_string();
    assert!(header.ends_with("OT "), "{header:?}");
    assert!(header.starts_with(" 1  2  3  4 "), "{header:?}");

    // Two overtimes on halves (NCAAB.md §3.1): "1 2 OT", the overtimes summed.
    let team = scoreboard_wire::FinalTeam {
        abbreviation: "AWY",
        score: 80,
        colors: scoreboard_wire::TeamColors {
            primary: 0x00_FF_00_00,
            alternate: 0,
        },
        line_score: &[35, 30, 8, 7],
    };
    let mut store = Store::new();
    store.commit_linescore_final(
        &LinescoreFinal {
            sport: Sport::Basketball,
            game_id: "g1",
            periods: 4,
            regulation: 2,
            away: team,
            home: scoreboard_wire::FinalTeam {
                score: 82,
                line_score: &[33, 32, 8, 9],
                ..team
            },
        },
        Logos::default(),
        0,
    );
    let view = &store.snapshot().linescore_final;
    assert_eq!(view.header_row.as_str(), " 1  2 OT ");
    assert_eq!(view.away_row.as_str(), "35 30 15 ");
    assert_eq!(view.home_row.as_str(), "33 32 17 ");
    assert_eq!(view.final_text.as_str(), "F/2OT");
}

#[test]
fn ncaa_mens_basketball_plays_halves_on_the_ncaa_court_with_no_ledger() {
    let league = LeagueId::from_slug(Sport::Basketball, "mens-college-basketball");
    assert_eq!(league.key.as_str(), "basketball/mens-college-basketball");
    let rules = BasketballRules::of(&league);
    assert_eq!(rules, BasketballRules::MENS_COLLEGE);
    assert_eq!(rules.periods, Periods::HALVES);
    assert_eq!(rules.court, CourtLines::NCAA);
    assert!(!rules.ledger);
    // The international arc and corner, a 12 ft lane.
    assert!((CourtLines::NCAA.arc.feet() - 22.146).abs() < 0.001);
    assert!((CourtLines::NCAA.corner.feet() - 21.656).abs() < 0.001);
    assert_eq!(CourtLines::NCAA.lane_half.feet(), 6.0);
}

#[test]
fn a_league_without_a_ledger_draws_none_whatever_the_payload_carries() {
    // The NBA's bonus moment, committed as if a college endpoint had served
    // it: the league's rules decide, not the poll (NCAAB.md D3).
    let (_, bytes) = fixture("basketball/nba/bonus.ext2");
    let detail = WireFeed.detail(Sport::Basketball, &bytes).unwrap();
    let college = LeagueId::from_slug(Sport::Basketball, "mens-college-basketball");
    let mut store = Store::new();
    store.commit_detail(&college, &detail, Logos::default(), 1_000, clock());
    let view = &store.snapshot().basketball_live;
    assert!(!view.ledger_tracks);
    assert_eq!(view.ledger, None);
    assert_eq!(view.court, CourtLines::NCAA);
    // Period 4 on halves is the second overtime.
    assert_eq!(view.phase_text.as_str(), "2OT");

    // The same payload under the NBA keeps its tracks and its ledger.
    let store = committed("basketball/nba/bonus.ext2");
    let view = &store.snapshot().basketball_live;
    assert!(view.ledger_tracks);
    assert!(view.ledger.is_some());
    assert_eq!(view.court, CourtLines::NBA);
}
