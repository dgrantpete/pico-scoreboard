//! The games list's rows, over every event fixture: the words of the status
//! column, what the row shares with the same event's detail, and what a
//! called-off or damaged event becomes.
//!
//! The corpora hold no called-off game in any sport, no football overtime in
//! play, no baseball `Mid`, `End` or extra innings and no live playoff
//! overtime; those are fixtures edited here, and only in fields the fixtures
//! themselves carry.

use std::fs;
use std::path::PathBuf;

use scoreboard_espn::basketball::{self, Rules};
use scoreboard_espn::common::IgnoreQuirks;
use scoreboard_espn::row::{ListGame, ListRow};
use scoreboard_espn::{football, hockey, mlb, soccer, StreamMatcher};
use scoreboard_wire::games::{InningArrow, MAX_STATUS_BYTES};
use scoreboard_wire::{self as wire, GameState, TeamColors};
use serde_json::{json, Value};

const NBA: &str = "basketball/nba";
const COLLEGE: &str = "basketball/mens-college-basketball";
const NFL: &str = "football/nfl";
const NCAAF: &str = "football/college-football";
const NHL: &str = "hockey/nhl";
const MLB: &str = "mlb";
const SOCCER: &str = "soccer/fifa.world";

/// A fixture, its status word, and whether play is stopped.
type Word = (&'static str, &'static str, bool);

const WORDS: &[(&str, &[Word])] = &[
    (
        NBA,
        &[
            ("bonus", "Q4", false),
            ("bonus_both", "Q1", false),
            ("end_of_fourth", "Q4", true),
            ("end_of_period", "Q3", true),
            ("final", "FINAL", false),
            ("final_2ot", "F/2OT", false),
            ("final_ot", "F/OT", false),
            ("final_playoff", "FINAL", false),
            ("frozen_clock", "Q4", false),
            ("halftime", "HALF", true),
            ("in_progress", "Q2", false),
            ("in_progress_no_last_play", "Q1", false),
            ("in_progress_subminute", "Q4", false),
            ("ledger_glitch", "Q4", false),
            ("overtime", "OT", false),
            ("placeholder_play", "Q1", false),
            ("pregame", "", false),
            ("run", "Q2", false),
            ("timeout", "Q1", false),
            ("tip", "Q1", false),
        ],
    ),
    (
        COLLEGE,
        &[
            ("end_of_regulation", "2ND", true),
            ("final", "FINAL", false),
            ("final_ot", "F/OT", false),
            ("final_tournament", "FINAL", false),
            ("halftime", "HALF", true),
            ("in_progress", "2ND", false),
            ("placeholder_play", "2ND", false),
            ("pregame_colourless", "", false),
            ("pregame_ranked", "", false),
            ("run", "2ND", false),
            ("team_timeout", "1ST", false),
            ("tip", "1ST", false),
            ("tv_timeout", "2ND", false),
        ],
    ),
    (
        NFL,
        &[
            ("end_of_period", "Q1", true),
            ("final", "FINAL", false),
            ("final_ot", "F/OT", false),
            ("halftime", "HT", true),
            ("in_progress", "Q3", false),
            ("in_progress_empty_situation", "Q1", false),
            ("in_progress_redzone", "Q4", false),
            ("pregame", "", false),
            ("pregame_odds", "", false),
        ],
    ),
    (NCAAF, &[("pregame_ranked", "", false)]),
    (
        NHL,
        &[
            ("delayed_start", "", false),
            ("empty_net", "3RD", false),
            ("end_of_period", "2ND", true),
            ("final", "FINAL", false),
            ("final_2ot", "F/2OT", false),
            ("final_ot", "F/OT", false),
            ("final_so", "F/SO", false),
            ("final_so_no_stars", "F/SO", false),
            ("four_on_four", "1ST", false),
            ("goalie_omitted", "2ND", false),
            ("in_progress", "2ND", false),
            ("onice_glitch", "3RD", false),
            ("overtime", "OT", false),
            ("penalty_placeholder", "1ST", false),
            ("playoff_clincher", "FINAL", false),
            ("power_play", "2ND", false),
            ("pregame", "", false),
            ("puck_drop", "1ST", false),
            ("pull_pending_penalty", "1ST", false),
            ("shootout", "SO", false),
            ("shootout_failed_attempt", "SO", false),
            ("shootout_teamless_attempt", "SO", false),
            ("stale_after_tying_goal", "3RD", false),
        ],
    ),
    (
        MLB,
        &[
            ("final", "FINAL", false),
            ("live_inning", "8", false),
            ("pregame", "", false),
            ("pregame_weather_normal", "", false),
        ],
    ),
    (
        SOCCER,
        &[
            ("end_of_regulation", "2ND", true),
            ("extra_time_halftime", "ET", true),
            ("final_after_extra_time", "AET", false),
            ("final_after_penalties", "PENS", false),
            ("first_half", "1ST", false),
            ("full_time", "FT", false),
            ("full_time_home_multi_goal", "AET", false),
            ("halftime", "HT", true),
            ("live_red_card", "2ND", false),
            ("overtime", "ET", false),
            ("pregame", "", false),
            ("second_half_stoppage", "2ND", false),
            ("shootout", "PENS", false),
        ],
    ),
];

// ---------------------------------------------------------------- harness

fn league_dir(league: &str) -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../backend/testdata"
    ))
    .join(league)
}

fn fixture(league: &str, name: &str) -> String {
    let path = league_dir(league).join(format!("{name}.json"));
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"))
}

fn body(event: &str) -> String {
    format!(r#"{{"events":[{event}]}}"#)
}

/// The list pass over one body, fed `chunk` bytes at a time.
fn list(league: &str, body: &str, chunk: usize) -> Vec<ListGame> {
    struct Collect(Vec<ListGame>);
    impl mlb::ListSink for Collect {
        fn entry(&mut self, game: &ListGame) {
            self.0.push(game.clone());
        }
    }
    impl football::ListEntries for Collect {
        fn entry(&mut self, game: &ListGame) {
            self.0.push(game.clone());
        }
    }

    let mut scratch = vec![0u8; 64 * 1024];
    let chunks = body.as_bytes().chunks(chunk);
    match league {
        NBA | COLLEGE => {
            let mut games = Vec::new();
            let mut on_game = |game: &ListGame| games.push(game.clone());
            let rules = basketball_rules(league);
            let mut quirks = IgnoreQuirks;
            let extractor = basketball::Extractor::games_list(rules, &mut on_game, &mut quirks);
            let mut matcher =
                StreamMatcher::new(basketball::PATHS, extractor, &mut scratch).unwrap();
            chunks.for_each(|piece| matcher.write(piece).unwrap());
            drop(matcher.finish().unwrap());
            games
        }
        NFL | NCAAF => {
            let mut extractor =
                football::ListExtractor::new(Collect(Vec::new()), IgnoreQuirks, &mut scratch)
                    .unwrap();
            chunks.for_each(|piece| extractor.write(piece).unwrap());
            extractor.finish().unwrap().entries.0
        }
        NHL => {
            let mut extractor = hockey::ListExtractor::new(&mut scratch).unwrap();
            chunks.for_each(|piece| extractor.write(piece).unwrap());
            extractor.finish().unwrap().games.to_vec()
        }
        MLB => {
            let mut games = Collect(Vec::new());
            let mut quirks = IgnoreQuirks;
            let mut extractor =
                mlb::ListExtractor::new(&mut games, &mut quirks, &mut scratch).unwrap();
            chunks.for_each(|piece| extractor.write(piece).unwrap());
            extractor.finish().unwrap();
            games.0
        }
        SOCCER => {
            let mut extractor = soccer::ListExtractor::new(&mut scratch).unwrap();
            chunks.for_each(|piece| extractor.write(piece).unwrap());
            extractor.finish().unwrap().games.to_vec()
        }
        other => panic!("unknown league {other}"),
    }
}

fn basketball_rules(league: &str) -> Rules {
    if league == NBA {
        Rules::NBA
    } else {
        Rules::MENS_COLLEGE
    }
}

fn one(league: &str, event: &str) -> ListGame {
    let mut games = list(league, &body(event), usize::MAX);
    assert_eq!(games.len(), 1, "{league}: exactly one listed game");
    games.remove(0)
}

fn row(game: &ListGame) -> &ListRow {
    game.row.as_ref().expect("a row")
}

fn edited(league: &str, name: &str, edit: impl FnOnce(&mut Value)) -> ListGame {
    let mut event: Value = serde_json::from_str(&fixture(league, name)).unwrap();
    edit(&mut event);
    one(league, &event.to_string())
}

fn status(event: &mut Value) -> &mut Value {
    &mut event["competitions"][0]["status"]
}

/// One side as a detail payload states it; a pregame states no score.
type Side = (String, u16, TeamColors);

fn scored(team: &wire::TeamState<'_>) -> Side {
    (team.abbreviation.to_string(), team.score, team.colors)
}

fn finished(team: &wire::FinalTeam<'_>) -> Side {
    (team.abbreviation.to_string(), team.score, team.colors)
}

fn unscored(abbreviation: &str, colors: TeamColors) -> Side {
    (abbreviation.to_string(), 0, colors)
}

/// The same event through the detail pass: away, home, and a pregame's start.
fn detail(league: &str, body: &str, id: &str) -> (Side, Side, Option<u32>) {
    let mut scratch = vec![0u8; 64 * 1024];
    match league {
        NBA | COLLEGE => {
            let mut quirks = IgnoreQuirks;
            let extractor =
                basketball::Extractor::game_detail(id, basketball_rules(league), &mut quirks);
            let mut matcher =
                StreamMatcher::new(basketball::PATHS, extractor, &mut scratch).unwrap();
            matcher.write(body.as_bytes()).unwrap();
            let Some(basketball::DetailOutcome::Found(extract)) =
                matcher.finish().unwrap().into_detail()
            else {
                panic!("{league} {id}: no detail");
            };
            let sides = match extract.as_game(None) {
                wire::basketball::Game::Pregame(game) => (
                    unscored(game.away.abbreviation, game.away.colors),
                    unscored(game.home.abbreviation, game.home.colors),
                    Some(game.start_time),
                ),
                wire::basketball::Game::Live(game) => {
                    (scored(&game.away), scored(&game.home), None)
                }
                wire::basketball::Game::Final(game) => {
                    (finished(&game.away), finished(&game.home), None)
                }
            };
            sides
        }
        NFL | NCAAF => {
            let mut extractor =
                football::DetailExtractor::new(id, league == NCAAF, IgnoreQuirks, &mut scratch)
                    .unwrap();
            extractor.write(body.as_bytes()).unwrap();
            let football::DetailOutcome::Found(extract) = extractor.finish().unwrap().outcome
            else {
                panic!("{league} {id}: no detail");
            };
            let sides = match extract.as_game() {
                wire::football::Game::Pregame(game) => (
                    unscored(game.away.abbreviation, game.away.colors),
                    unscored(game.home.abbreviation, game.home.colors),
                    Some(game.start_time),
                ),
                wire::football::Game::Live(game) => (scored(&game.away), scored(&game.home), None),
                wire::football::Game::Final(game) => {
                    (finished(&game.away), finished(&game.home), None)
                }
            };
            sides
        }
        NHL => {
            let mut extractor = hockey::GameExtractor::new(id, IgnoreQuirks, &mut scratch).unwrap();
            extractor.write(body.as_bytes()).unwrap();
            let hockey::GameOutcome::Found(extract) = extractor.finish().unwrap().outcome else {
                panic!("{league} {id}: no detail");
            };
            let sides = match extract.as_game(None) {
                wire::hockey::Game::Pregame(game) => (
                    unscored(game.away.abbreviation, game.away.colors),
                    unscored(game.home.abbreviation, game.home.colors),
                    Some(game.start_time),
                ),
                wire::hockey::Game::Live(game) => (scored(&game.away), scored(&game.home), None),
                wire::hockey::Game::Final(game) => {
                    (finished(&game.away), finished(&game.home), None)
                }
            };
            sides
        }
        MLB => {
            let mut quirks = IgnoreQuirks;
            let mut extractor = mlb::DetailExtractor::new(id, &mut quirks, &mut scratch).unwrap();
            extractor.write(body.as_bytes()).unwrap();
            let (extract, _) = extractor.finish().unwrap();
            let sides = match extract.as_game() {
                wire::mlb::Game::Pregame(game) => (
                    unscored(game.away.abbreviation, game.away.colors),
                    unscored(game.home.abbreviation, game.home.colors),
                    Some(game.start_time),
                ),
                wire::mlb::Game::Live(game) => (scored(&game.away), scored(&game.home), None),
                wire::mlb::Game::Final(game) => (finished(&game.away), finished(&game.home), None),
            };
            sides
        }
        SOCCER => {
            let mut extractor = soccer::GameExtractor::new(id, IgnoreQuirks, &mut scratch).unwrap();
            extractor.write(body.as_bytes()).unwrap();
            let soccer::GameOutcome::Found(extract) = extractor.finish().unwrap().outcome else {
                panic!("{league} {id}: no detail");
            };
            let sides = match extract.as_game() {
                wire::soccer::Game::Pregame(game) => (
                    unscored(game.away.abbreviation, game.away.colors),
                    unscored(game.home.abbreviation, game.home.colors),
                    Some(game.start_time),
                ),
                wire::soccer::Game::Live(game) => (scored(&game.away), scored(&game.home), None),
                wire::soccer::Game::Final(game) => (
                    (
                        game.away.abbreviation.to_string(),
                        game.away.score,
                        game.away.colors,
                    ),
                    (
                        game.home.abbreviation.to_string(),
                        game.home.score,
                        game.home.colors,
                    ),
                    None,
                ),
            };
            sides
        }
        other => panic!("unknown league {other}"),
    }
}

// ----------------------------------------------------------- the fixtures

/// The table covers the corpus: a fixture added without its word fails here.
#[test]
fn every_fixture_has_a_word() {
    for (league, words) in WORDS {
        let mut on_disk: Vec<String> = fs::read_dir(league_dir(league))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter_map(|name| name.strip_suffix(".json").map(str::to_string))
            .filter(|stem| !stem.ends_with(".summary"))
            // The veto: a rain delay is not listed, so it has no row.
            .filter(|stem| !(*league == MLB && stem == "rain_delay"))
            .collect();
        on_disk.sort();
        let mut named: Vec<&str> = words.iter().map(|(name, ..)| *name).collect();
        named.sort();
        assert_eq!(on_disk, named, "{league}");
    }
}

#[test]
fn every_fixture_reads_its_status_word() {
    for (league, words) in WORDS {
        for &(name, word, stopped) in *words {
            let game = one(league, &fixture(league, name));
            assert_eq!(row(&game).status, word, "{league}/{name}");
            assert_eq!(game.stopped, stopped, "{league}/{name}");
            assert!(!game.called_off, "{league}/{name}");
            assert!(word.len() <= MAX_STATUS_BYTES);
        }
    }
}

/// The row and the game's own screen cannot disagree: the same bytes give the
/// same teams, scores and colours through both passes.
#[test]
fn a_row_equals_the_detail_of_the_same_bytes() {
    for (league, words) in WORDS {
        for (name, ..) in *words {
            let body = body(&fixture(league, name));
            let game = list(league, &body, usize::MAX).remove(0);
            let row = row(&game);
            let (away, home, start) = detail(league, &body, &game.id);
            for (side, team) in [(away, &row.away), (home, &row.home)] {
                assert_eq!(
                    side,
                    (team.abbreviation.to_string(), team.score, team.colors),
                    "{league}/{name}"
                );
            }
            match start {
                Some(start) => assert_eq!(row.start, start, "{league}/{name}"),
                // A started game's detail carries no start; its row does.
                None => assert_ne!(row.start, 0, "{league}/{name}"),
            }
        }
    }
}

#[test]
fn rows_do_not_depend_on_where_the_body_is_split() {
    for (league, words) in WORDS {
        for (name, ..) in *words {
            let body = body(&fixture(league, name));
            assert_eq!(
                list(league, &body, 7),
                list(league, &body, usize::MAX),
                "{league}/{name}"
            );
        }
    }
}

// ------------------------------------------------ states with no fixture

#[test]
fn overtimes_are_counted_in_play_and_after() {
    let live = |league, name, period: u8| {
        let game = edited(league, name, |v| status(v)["period"] = json!(period));
        row(&game).status.to_string()
    };
    assert_eq!(live(NBA, "overtime", 6), "2OT");
    assert_eq!(live(COLLEGE, "in_progress", 3), "OT");
    assert_eq!(live(COLLEGE, "in_progress", 4), "2OT");
    assert_eq!(live(NFL, "in_progress", 5), "OT");
    assert_eq!(live(NFL, "in_progress", 6), "2OT");
    assert_eq!(live(COLLEGE, "final_ot", 4), "F/2OT");
    assert_eq!(live(NFL, "final_ot", 6), "F/2OT");
    // Ten overtimes do not fit; the count goes.
    assert_eq!(live(NBA, "final_ot", 13), "F/9OT");
    assert_eq!(live(NBA, "final_ot", 14), "F/OT");
    // A live game that has not begun its first period has nothing to name.
    assert_eq!(live(NBA, "tip", 0), "");
}

/// Hockey's period 5 depends on the season: the corpus has the shootout, and
/// this is the playoffs' second overtime in play.
#[test]
fn a_playoff_period_five_is_the_second_overtime() {
    let playoff = |name, period: u8| {
        let game = edited(NHL, name, |v| {
            v["season"]["type"] = json!(3);
            status(v)["period"] = json!(period);
        });
        row(&game).status.to_string()
    };
    assert_eq!(playoff("overtime", 4), "OT");
    assert_eq!(playoff("overtime", 5), "2OT");
    assert_eq!(playoff("overtime", 6), "3OT");
    assert_eq!(playoff("final_ot", 6), "F/3OT");
}

#[test]
fn the_inning_arrow_points_only_during_a_half() {
    for (prefix, arrow) in [
        ("Top", Some(InningArrow::Up)),
        ("Mid", None),
        ("Bot", Some(InningArrow::Down)),
        ("End", None),
    ] {
        let game = edited(MLB, "live_inning", |v| {
            status(v)["type"]["shortDetail"] = json!(format!("{prefix} 11th"));
            status(v)["period"] = json!(11);
        });
        assert_eq!(game.arrow, arrow, "{prefix}");
        assert_eq!(row(&game).status, "11", "{prefix}");
        assert!(!game.stopped, "{prefix}: baseball has no stopped state");
    }
    let innings = |played: u8| {
        let game = edited(MLB, "final", |v| status(v)["period"] = json!(played));
        assert_eq!(game.arrow, None);
        row(&game).status.to_string()
    };
    assert_eq!(innings(7), "FINAL");
    assert_eq!(innings(9), "FINAL");
    assert_eq!(innings(10), "F/10");
    assert_eq!(innings(18), "F/18");
}

#[test]
fn a_rain_delay_stays_off_the_list() {
    let body = body(&fixture(MLB, "rain_delay"));
    assert_eq!(list(MLB, &body, usize::MAX), []);
}

/// Whichever state ESPN files it under, a called-off game keeps that state —
/// the packed list serves it — and its row shows the word and no scores.
#[test]
fn a_called_off_game_reads_its_word_and_no_scores() {
    for (league, names) in [
        (NBA, ["pregame", "final"]),
        (COLLEGE, ["pregame_ranked", "final"]),
        (NFL, ["pregame", "final"]),
        (NCAAF, ["pregame_ranked", "pregame_ranked"]),
        (NHL, ["pregame", "final"]),
        (MLB, ["pregame", "final"]),
        (SOCCER, ["pregame", "full_time"]),
    ] {
        for name in names {
            let listed = one(league, &fixture(league, name));
            for (description, word) in [
                ("Postponed", "PPD"),
                ("Canceled", "CANC"),
                ("Cancelled", "CANC"),
            ] {
                let game = edited(league, name, |v| {
                    status(v)["type"]["description"] = json!(description);
                });
                let what = format!("{league}/{name} {description}");
                assert!(game.called_off, "{what}");
                assert_eq!(game.state, listed.state, "{what}");
                assert!(!game.stopped, "{what}");
                let row = row(&game);
                assert_eq!(row.status, word, "{what}");
                assert_eq!((row.away.score, row.home.score), (0, 0), "{what}");
                assert_eq!(row.start, listed.row.as_ref().unwrap().start, "{what}");
            }
        }
    }
}

// --------------------------------------------------------- damaged events

fn team(event: &mut Value, side: usize) -> &mut Value {
    &mut event["competitions"][0]["competitors"][side]
}

/// "TBD" is what the backend has met in a pregame's score.
#[test]
fn a_score_matters_only_once_the_game_has_started() {
    for (league, pregame, live) in [
        (NBA, "pregame", "in_progress"),
        (NFL, "pregame", "in_progress"),
        (NHL, "pregame", "in_progress"),
        (MLB, "pregame", "live_inning"),
        (SOCCER, "pregame", "first_half"),
    ] {
        let game = edited(league, pregame, |v| team(v, 0)["score"] = json!("TBD"));
        assert_eq!(row(&game).home.score, 0, "{league}");
        assert_eq!(game.state, GameState::Pregame, "{league}");

        let game = edited(league, live, |v| team(v, 0)["score"] = json!("TBD"));
        assert_eq!(game.row, None, "{league}: listed, without a row");
        assert_eq!(game.state, GameState::Live, "{league}");
    }
    // Hockey is the one table that lists a pregame with no score at all.
    let game = edited(NHL, "pregame", |v| {
        team(v, 0).as_object_mut().unwrap().remove("score");
    });
    assert_eq!(row(&game).home.score, 0);
}

#[test]
fn a_game_whose_teams_cannot_be_told_apart_is_listed_without_a_row() {
    for (league, name) in [
        (NBA, "pregame"),
        (NFL, "pregame"),
        (NHL, "pregame"),
        (MLB, "pregame"),
        (SOCCER, "pregame"),
    ] {
        let game = edited(league, name, |v| team(v, 1)["homeAway"] = json!("home"));
        assert_eq!(game.row, None, "{league}: two homes");
        let game = edited(league, name, |v| {
            team(v, 1)["team"]["abbreviation"] = json!("");
        });
        assert_eq!(game.row, None, "{league}: no abbreviation");
    }
}

#[test]
fn a_bad_colour_is_black_and_a_bad_date_unknown() {
    for (league, name) in [
        (NBA, "in_progress"),
        (NFL, "in_progress"),
        (NHL, "goalie_omitted"),
        (MLB, "live_inning"),
        (SOCCER, "first_half"),
    ] {
        let good = one(league, &fixture(league, name));
        let game = edited(league, name, |v| {
            v["date"] = json!("soon");
            team(v, 0)["team"]["color"] = json!("teal");
        });
        let row = row(&game);
        assert_eq!(row.start, 0, "{league}");
        let expected = TeamColors {
            primary: 0,
            ..good.row.unwrap().home.colors
        };
        assert_eq!(row.home.colors, expected, "{league}");
    }
}

/// Basketball and football list a team ESPN gives no colours; hockey needs
/// the primary and falls back to it for the alternate.
#[test]
fn an_absent_colour_follows_the_details_rule() {
    let game = one(COLLEGE, &fixture(COLLEGE, "pregame_colourless"));
    let black = TeamColors {
        primary: 0,
        alternate: 0,
    };
    assert_eq!(row(&game).away.abbreviation, "WCBC");
    assert_eq!(row(&game).away.colors, black);

    let game = edited(NFL, "pregame", |v| {
        let team = team(v, 0)["team"].as_object_mut().unwrap();
        team.remove("color");
        team.remove("alternateColor");
    });
    assert_eq!(row(&game).home.colors, black);

    let game = one(NHL, &fixture(NHL, "in_progress"));
    let colors = row(&game).home.colors;
    assert_eq!((colors.primary, colors.alternate), (0x00788a, 0x00788a));
}

#[test]
fn the_wire_view_carries_every_field() {
    let game = one(MLB, &fixture(MLB, "live_inning"));
    let view = game.as_game();
    assert_eq!((view.id, view.state), ("401816055", GameState::Live));
    assert_eq!(view.arrow, Some(InningArrow::Up));
    assert!(!view.stopped && !view.called_off);
    let row = view.row.unwrap();
    assert_eq!((row.away.abbreviation, row.away.score), ("CHC", 5));
    assert_eq!((row.home.abbreviation, row.home.score), ("BAL", 2));
    assert_eq!((row.start, row.status), (1_783_463_700, "8"));
}
