//! The games list from end to end: the backend's own handler and encoder on
//! one side, the unit's own decoder, slate and on-screen list on the other,
//! and only the bytes of the response between them.
//!
//! What comes out is compared with the fixtures, not with anything either side
//! made of them: teams, scores and start times are read here from ESPN's JSON,
//! and the status words and states are written out below.
//!
//! It lives in the backend because its adapters and corpus are private to it,
//! while the device's crates are ordinary libraries.

use axum::body::to_bytes;
use axum::http::{HeaderMap, StatusCode, header};
use chrono::{DateTime, NaiveDateTime, Utc};
use scoreboard_model::poll::{MAX_HEADER_BLOCK, Pace, Plan, RESPONSE_BYTES};
use scoreboard_model::slate::{MAX_ROWS, MAX_SLATE};
use scoreboard_model::snapshot::{InningArrow, SlateState, SlateViewRow};
use scoreboard_model::{Course, LeagueId, LocalClock, Sport, Store, WireFeed};
use scoreboard_wire as wire;

use crate::espn::league::BasketballLeague;
use crate::shared::game::GameListEntry;
use crate::shared::handler::list_response;
use crate::shared::wire::{MAX_LIST_BODY_BYTES, MAX_LIST_ROWS};

const TO_COME: SlateState = SlateState::Upcoming;
const PLAYING: SlateState = SlateState::Playing { arrow: None };
const TOP: SlateState = SlateState::Playing {
    arrow: Some(InningArrow::Up),
};
const STOPPED: SlateState = SlateState::Stopped;
const OVER: SlateState = SlateState::Final;

/// A fixture, and the icon and word its line shows. A game to come has no
/// word: its line shows the start time.
type Shown = (&'static str, SlateState, &'static str);

struct League {
    sport: Sport,
    slug: &'static str,
    /// Its fixtures' directory under `testdata/`.
    dir: &'static str,
    games: &'static [Shown],
    adapt: fn(&[u8]) -> Vec<GameListEntry>,
}

const URL: &str = "test://device/list";

const NBA: League = League {
    sport: Sport::Basketball,
    slug: "nba",
    dir: "basketball/nba",
    games: &[
        ("bonus", PLAYING, "Q4"),
        ("bonus_both", PLAYING, "Q1"),
        ("end_of_fourth", STOPPED, "Q4"),
        ("end_of_period", STOPPED, "Q3"),
        ("final", OVER, "FINAL"),
        ("final_2ot", OVER, "F/2OT"),
        ("final_ot", OVER, "F/OT"),
        ("final_playoff", OVER, "FINAL"),
        ("frozen_clock", PLAYING, "Q4"),
        ("halftime", STOPPED, "HALF"),
        ("in_progress", PLAYING, "Q2"),
        ("in_progress_no_last_play", PLAYING, "Q1"),
        ("in_progress_subminute", PLAYING, "Q4"),
        ("ledger_glitch", PLAYING, "Q4"),
        ("overtime", PLAYING, "OT"),
        ("placeholder_play", PLAYING, "Q1"),
        ("pregame", TO_COME, ""),
        ("run", PLAYING, "Q2"),
        ("timeout", PLAYING, "Q1"),
        ("tip", PLAYING, "Q1"),
    ],
    adapt: |body| {
        let league = BasketballLeague::from_path("nba").unwrap();
        crate::basketball::adapter::list_entries(body, league, URL).unwrap()
    },
};

const LEAGUES: &[League] = &[
    NBA,
    League {
        sport: Sport::Basketball,
        slug: "mens-college-basketball",
        dir: "basketball/mens-college-basketball",
        games: &[
            ("end_of_regulation", STOPPED, "2ND"),
            ("final", OVER, "FINAL"),
            ("final_ot", OVER, "F/OT"),
            ("final_tournament", OVER, "FINAL"),
            ("halftime", STOPPED, "HALF"),
            ("in_progress", PLAYING, "2ND"),
            ("placeholder_play", PLAYING, "2ND"),
            ("pregame_colourless", TO_COME, ""),
            ("pregame_ranked", TO_COME, ""),
            ("run", PLAYING, "2ND"),
            ("team_timeout", PLAYING, "1ST"),
            ("tip", PLAYING, "1ST"),
            ("tv_timeout", PLAYING, "2ND"),
        ],
        adapt: |body| {
            let league = BasketballLeague::from_path("mens-college-basketball").unwrap();
            crate::basketball::adapter::list_entries(body, league, URL).unwrap()
        },
    },
    League {
        sport: Sport::Football,
        slug: "nfl",
        dir: "football/nfl",
        games: &[
            ("end_of_period", STOPPED, "Q1"),
            ("final", OVER, "FINAL"),
            ("final_ot", OVER, "F/OT"),
            ("halftime", STOPPED, "HT"),
            ("in_progress", PLAYING, "Q3"),
            ("in_progress_empty_situation", PLAYING, "Q1"),
            ("in_progress_redzone", PLAYING, "Q4"),
            ("pregame", TO_COME, ""),
            ("pregame_odds", TO_COME, ""),
        ],
        adapt: |body| crate::football::adapter::list_entries(body, URL).unwrap(),
    },
    League {
        sport: Sport::Football,
        slug: "college-football",
        dir: "football/college-football",
        games: &[("pregame_ranked", TO_COME, "")],
        adapt: |body| crate::football::adapter::list_entries(body, URL).unwrap(),
    },
    League {
        sport: Sport::Hockey,
        slug: "nhl",
        dir: "hockey/nhl",
        games: &[
            // In play to ESPN; the puck has not dropped.
            ("delayed_start", TO_COME, ""),
            ("empty_net", PLAYING, "3RD"),
            ("end_of_period", STOPPED, "2ND"),
            ("final", OVER, "FINAL"),
            ("final_2ot", OVER, "F/2OT"),
            ("final_ot", OVER, "F/OT"),
            ("final_so", OVER, "F/SO"),
            ("final_so_no_stars", OVER, "F/SO"),
            ("four_on_four", PLAYING, "1ST"),
            ("goalie_omitted", PLAYING, "2ND"),
            ("in_progress", PLAYING, "2ND"),
            ("onice_glitch", PLAYING, "3RD"),
            ("overtime", PLAYING, "OT"),
            ("penalty_placeholder", PLAYING, "1ST"),
            ("playoff_clincher", OVER, "FINAL"),
            ("power_play", PLAYING, "2ND"),
            ("pregame", TO_COME, ""),
            ("puck_drop", PLAYING, "1ST"),
            ("pull_pending_penalty", PLAYING, "1ST"),
            ("shootout", PLAYING, "SO"),
            ("shootout_failed_attempt", PLAYING, "SO"),
            ("shootout_teamless_attempt", PLAYING, "SO"),
            ("stale_after_tying_goal", PLAYING, "3RD"),
        ],
        adapt: |body| crate::hockey::adapter::list_entries(body, URL).unwrap(),
    },
    League {
        sport: Sport::Mlb,
        slug: "mlb",
        dir: "mlb",
        // Not `rain_delay`: the backend leaves such a game out of the list.
        games: &[
            ("final", OVER, "FINAL"),
            ("live_inning", TOP, "8"),
            ("pregame", TO_COME, ""),
            ("pregame_weather_normal", TO_COME, ""),
        ],
        adapt: |body| crate::mlb::adapter::list_entries(body, URL).unwrap(),
    },
    League {
        sport: Sport::Soccer,
        slug: "fifa.world",
        dir: "soccer/fifa.world",
        games: &[
            ("end_of_regulation", STOPPED, "2ND"),
            ("extra_time_halftime", STOPPED, "ET"),
            ("final_after_extra_time", OVER, "AET"),
            ("final_after_penalties", OVER, "PENS"),
            ("first_half", PLAYING, "1ST"),
            ("full_time", OVER, "FT"),
            ("full_time_home_multi_goal", OVER, "AET"),
            ("halftime", STOPPED, "HT"),
            ("live_red_card", PLAYING, "2ND"),
            ("overtime", PLAYING, "ET"),
            ("pregame", TO_COME, ""),
            ("second_half_stoppage", PLAYING, "2ND"),
            ("shootout", PLAYING, "PENS"),
        ],
        adapt: |body| crate::soccer::adapter::list_entries(body, URL).unwrap(),
    },
];

/// One line of the on-screen list, as a person reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    teams: [String; 2],
    scores: [u16; 2],
    state: SlateState,
    status: String,
}

impl From<&SlateViewRow> for Line {
    fn from(row: &SlateViewRow) -> Line {
        Line {
            teams: row.abbreviations.each_ref().map(|text| text.to_string()),
            scores: row.scores,
            state: row.state,
            status: row.status.to_string(),
        }
    }
}

/// A day of `count` games: the league's fixtures over and over, each under an
/// id of its own, because one corpus catches the same game at several moments.
/// Returns ESPN's body and each game's line, in feed order.
fn day(league: &League, count: usize) -> (String, Vec<Line>, LocalClock) {
    let mut events = Vec::new();
    let mut lines = Vec::new();
    let mut clock = LocalClock {
        now_epoch_s: 1_783_463_700,
        utc_offset_s: Some(0),
    };
    let mut today = None;
    for (index, &(name, state, word)) in league.games.iter().cycle().take(count).enumerate() {
        let path = format!(
            "{}/testdata/{}/{name}.json",
            env!("CARGO_MANIFEST_DIR"),
            league.dir
        );
        let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        let event: serde_json::Value = serde_json::from_str(&raw).unwrap();

        let side = |which: &str| {
            let sides = event["competitions"][0]["competitors"].as_array().unwrap();
            let side = sides.iter().find(|side| side["homeAway"] == which).unwrap();
            let score: u16 = side["score"].as_str().unwrap().parse().unwrap();
            let team = side["team"]["abbreviation"].as_str().unwrap().to_owned();
            (team, score)
        };
        let (away, home) = (side("away"), side("home"));
        let start = event["date"].as_str().unwrap();
        let start = NaiveDateTime::parse_from_str(start, "%Y-%m-%dT%H:%MZ")
            .unwrap()
            .and_utc();
        let status = if state == TO_COME {
            // The unit's day is the first such game's, so that game shows a
            // time and one on another day its weekday.
            let today: DateTime<Utc> = *today.get_or_insert(start);
            clock.now_epoch_s = today.timestamp() as u32;
            if today.date_naive() == start.date_naive() {
                start.format("%-I:%M %p").to_string()
            } else {
                start.format("%a").to_string().to_uppercase()
            }
        } else {
            word.to_owned()
        };
        lines.push(Line {
            teams: [away.0, home.0],
            scores: [away.1, home.1],
            state,
            status,
        });
        // In the text and not the parsed value, which would reorder ESPN's
        // keys and hide whatever depends on their order.
        let id = event["id"].as_str().unwrap();
        events.push(raw.replace(id, &format!("9{index:08}")));
    }
    let body = format!("{{\"events\":[{}]}}", events.join(","));
    (body, lines, clock)
}

/// The order the unit lists games in: in play, to come, over, and the feed's
/// order within each.
fn as_listed(lines: &[Line]) -> Vec<Line> {
    let mut lines = lines.to_vec();
    lines.sort_by_key(|line| match line.state {
        SlateState::Playing { .. } | SlateState::Stopped => 0,
        SlateState::Upcoming => 1,
        SlateState::Final | SlateState::CalledOff => 2,
    });
    lines
}

/// What the backend answers a unit that asks for this league's list.
async fn served(league: &League, espn: &str) -> Vec<u8> {
    let mut headers = HeaderMap::new();
    headers.insert(header::ACCEPT, wire::STRUCT_CONTENT_TYPE.parse().unwrap());
    let response = list_response((league.adapt)(espn.as_bytes()), &headers);
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        wire::STRUCT_CONTENT_TYPE
    );
    to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec()
}

/// A unit that has been sent this body and nothing else: how many games it
/// holds, and every line of its on-screen list, read off the view that core 1
/// draws while a knob walks from one end to the other.
fn on_the_panel(league: &League, body: &[u8], clock: LocalClock) -> (usize, Vec<Line>) {
    let mut course = Course::new();
    let mut store = Store::new();
    course.set_sources(&[LeagueId::from_slug(league.sport, league.slug)]);
    let plan = course.begin(
        0,
        Pace {
            rotation_ms: 60_000,
            quiet_ms: 300_000,
        },
    );
    assert_eq!(plan, Plan::Start);
    WireFeed
        .list(body, &mut course.update_source(0))
        .unwrap_or_else(|e| panic!("{}: the unit refuses its list: {e}", league.dir));
    course.listed(plan, true, 0).unwrap();
    let first = course.slate().current().unwrap();
    let (source, id) = (first.source, first.id.to_string());
    course.committed(source, &id, wire::GameState::Live);

    let mut lines: Vec<Option<Line>> = Vec::new();
    let mut now_ms = 1_000;
    loop {
        course.turn(1, now_ms);
        course.show_list(&mut store, clock, now_ms);
        let list = &store.snapshot().slate;
        assert!(list.active, "{}: the list is up", league.dir);
        lines.resize(usize::from(list.total), None);
        for (row, line) in list.rows.iter().zip(&mut lines[list.scroll.into()..]) {
            *line = Some(row.into());
        }
        if lines.iter().all(Option::is_some) {
            break;
        }
        now_ms += 100;
        assert!(now_ms < 100_000, "{}: a line never came up", league.dir);
    }
    (
        course.slate().games(),
        lines.into_iter().flatten().collect(),
    )
}

#[tokio::test]
async fn every_leagues_corpus_reaches_the_panel_as_espn_has_it() {
    for league in LEAGUES {
        // The table above is the whole corpus, less what is never listed.
        let mut fixtures: Vec<String> = std::fs::read_dir(format!(
            "{}/testdata/{}",
            env!("CARGO_MANIFEST_DIR"),
            league.dir
        ))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter_map(|name| name.strip_suffix(".json").map(str::to_owned))
        .filter(|name| !name.ends_with(".summary") && name != "rain_delay")
        .collect();
        fixtures.sort();
        let named: Vec<&str> = league.games.iter().map(|&(name, ..)| name).collect();
        assert_eq!(named, fixtures, "{}", league.dir);

        let (espn, lines, clock) = day(league, league.games.len());
        let body = served(league, &espn).await;
        let (games, shown) = on_the_panel(league, &body, clock);
        assert_eq!(games, lines.len(), "{}", league.dir);
        assert_eq!(shown, as_listed(&lines), "{}", league.dir);
    }
}

/// More games than a list may carry rows for. The unit holds every one, and
/// its list shows the 48 that come first: every game in play and to come, and
/// the finished ones there was still room for.
#[tokio::test]
async fn a_league_of_seventy_games_shows_the_first_forty_eight() {
    let (espn, lines, clock) = day(&NBA, 70);
    let body = served(&NBA, &espn).await;
    assert!(body.len() <= MAX_LIST_BODY_BYTES);
    let (games, shown) = on_the_panel(&NBA, &body, clock);
    assert_eq!(games, 70);
    assert_eq!(shown.len(), MAX_LIST_ROWS);
    assert_eq!(shown, as_listed(&lines)[..MAX_LIST_ROWS]);
}

/// As many games as a unit can hold, which with 48 rows would not fit its
/// buffer: a few more rows go, from the same end, and no game does.
#[tokio::test]
async fn a_body_cut_to_the_byte_cap_loses_rows_and_no_games() {
    let (espn, lines, clock) = day(&NBA, MAX_SLATE);
    let body = served(&NBA, &espn).await;
    assert!(body.len() <= MAX_LIST_BODY_BYTES);
    // No row is over 60 bytes, so one more would have fitted if there were
    // that much room left: the cap is what cut this list.
    assert!(body.len() + 60 > MAX_LIST_BODY_BYTES, "{}", body.len());

    let (games, shown) = on_the_panel(&NBA, &body, clock);
    assert_eq!(games, MAX_SLATE);
    assert!(
        (30..MAX_LIST_ROWS).contains(&shown.len()),
        "{}",
        shown.len()
    );
    assert_eq!(shown, as_listed(&lines)[..shown.len()]);
}

/// The caps are the backend's to apply and the unit's to need, so nothing but
/// this holds the two together.
#[test]
fn the_caps_are_what_a_unit_has_room_for() {
    assert_eq!(MAX_LIST_BODY_BYTES, RESPONSE_BYTES - MAX_HEADER_BLOCK);
    const { assert!(MAX_LIST_ROWS <= MAX_ROWS) };
}
