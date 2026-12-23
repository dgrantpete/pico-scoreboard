//! Wire-format corpus harness (tests only).
//!
//! Every fixture in `testdata/` is run through the REAL serving path — the
//! shared `scoreboard-espn` streaming extraction plus each sport's adapter —
//! encoded, and pinned byte-for-byte to a committed golden under
//! `testdata/wire/`. The goldens are the format's identity contract: they were
//! captured from the encoder that shipped to the deployed firmware, so any diff
//! here is a wire break, not a refactor artifact. They are also the input the
//! future Rust firmware's render-parity harness replays, which is why they are
//! committed as bytes rather than recomputed.
//!
//! Regenerate deliberately (and only alongside a version bump, `WIRE_VERSION`
//! for the details or `games::LIST_VERSION` for the lists):
//! `UPDATE_WIRE_GOLDENS=1 cargo test -p backend`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::basketball::BasketballGame;
use crate::error::AppError;
use crate::espn::league::BasketballLeague;
use crate::football::FootballGame;
use crate::hockey::HockeyGame;
use crate::mlb::MlbGame;
use crate::shared::game::GameListEntry;
use crate::soccer::SoccerGame;

/// One corpus entry: the fixture's path relative to its sport directory
/// (without `.json`) and the bytes its game encodes to.
pub(crate) struct Encoded {
    pub(crate) name: String,
    pub(crate) bytes: Vec<u8>,
}

fn testdata() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata")
}

/// The second half of a corpus pair: `<name>.summary.json` is the per-event
/// summary body captured at the same moment as the event `<name>.json` (the
/// `PROVENANCE.md` beside each pairs corpus: hockey's, the NBA's). It ends in
/// `.json` like an event, so the walk has to know it is never a fixture of its
/// own, for any sport.
const SUMMARY_STEM: &str = ".summary";

/// Golden-name suffix for a payload served from the scoreboard alone — what
/// the handler sends when the summary fetch or parse failed (NHL.md D3,
/// NBA.md D3).
const NO_SUMMARY_SUFFIX: &str = ".no_summary";

/// Fixture stems under `testdata/{sport}`, recursing into the per-league
/// subdirectories football and soccer use and skipping every pair's summary
/// half. Sorted, so goldens and failures come out in a stable order.
fn fixture_names(sport: &str) -> Vec<String> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
        let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {dir:?}: {e}"));
        for entry in entries {
            let entry = entry.expect("readable dir entry");
            let name = entry.file_name().into_string().expect("utf-8 filename");
            if entry.file_type().expect("file type").is_dir() {
                walk(&entry.path(), &format!("{prefix}{name}/"), out);
            } else if let Some(stem) = name.strip_suffix(".json")
                && !stem.ends_with(SUMMARY_STEM)
            {
                out.push(format!("{prefix}{stem}"));
            }
        }
    }
    let mut names = Vec::new();
    walk(&testdata().join(sport), "", &mut names);
    names.sort();
    names
}

/// One fixture as the extractors consume it: the event's id and a synthetic
/// one-event scoreboard body built from the RAW fixture text (key order
/// preserved — a serde_json round trip would launder exactly the property
/// the streaming tables must not depend on, ruling 4).
fn fixture_body(sport: &str, name: &str) -> (String, String) {
    let path = testdata().join(sport).join(format!("{name}.json"));
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    let value: serde_json::Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("parse {path:?}: {e}"));
    let id = value["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{path:?}: event has a string id"))
        .to_string();
    (id, format!("{{\"events\":[{raw}]}}"))
}

/// MLB: one entry per fixture, except the rain-delay fixture — a live game in a
/// non-inning state has no displayable payload (today's 404, the veto now
/// pinned inside `scoreboard-espn::mlb`) and never reaches the encoder.
pub(crate) fn mlb_games() -> Vec<(String, MlbGame)> {
    fixture_names("mlb")
        .into_iter()
        .filter_map(|name| {
            let (id, body) = fixture_body("mlb", &name);
            match crate::mlb::adapter::detail_game(body.as_bytes(), &id, "test://corpus/mlb") {
                Ok(game) => Some((name, game)),
                Err(AppError::GameNotFound(_)) => None,
                Err(e) => panic!("mlb/{name}: {e:?}"),
            }
        })
        .collect()
}

/// Basketball fixtures nest under their ESPN league slug, which resolves to
/// the league exactly as the router resolves the path segment — the only
/// per-league input to the extraction (its rules). A directory that is not a
/// league is a corpus error.
fn basketball_league(name: &str) -> BasketballLeague {
    let slug = name.split_once('/').map_or("", |(league, _)| league);
    BasketballLeague::from_path(slug)
        .unwrap_or_else(|_| panic!("basketball/{name}: {slug:?} is not a basketball league"))
}

/// One basketball fixture as the detail handler sees it: the scoreboard
/// extract under its league, then, where the handler would fetch one (a live
/// game, NBA.md D3) and `with_summary` allows, the pair's summary half
/// through the same adapter call. A final's pair exists in the corpus but the
/// handler never reads it, so a final comes out summary-less either way, as
/// a pregame does.
fn basketball_parts(
    name: &str,
    with_summary: bool,
) -> (
    scoreboard_espn::basketball::Extract,
    Option<scoreboard_espn::basketball::Summary>,
) {
    use crate::basketball::adapter;

    let league = basketball_league(name);
    let (id, body) = fixture_body("basketball", name);
    let extract = adapter::detail_extract(body.as_bytes(), &id, league, "test://corpus/basketball")
        .unwrap_or_else(|e| panic!("basketball/{name}: {e:?}"));
    let summary = (with_summary && adapter::wants_summary(&extract)).then(|| {
        let path = testdata()
            .join("basketball")
            .join(format!("{name}{SUMMARY_STEM}.json"));
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("basketball/{name}: a live fixture is a pair: {e}"));
        adapter::summary(&bytes, &extract, league, "test://corpus/basketball/summary")
            .unwrap_or_else(|| panic!("basketball/{name}: summary unreadable"))
    });
    (extract, summary)
}

/// Every basketball fixture with its summary where the handler would fetch
/// one — the canonical goldens.
pub(crate) fn basketball_games() -> Vec<(String, BasketballGame)> {
    fixture_names("basketball")
        .into_iter()
        .map(|name| {
            let (extract, summary) = basketball_parts(&name, true);
            let game = crate::basketball::adapter::game_from_extract(&extract, summary.as_ref());
            (name, game)
        })
        .collect()
}

/// Every live basketball fixture from the scoreboard alone, under
/// [`NO_SUMMARY_SUFFIX`] — what the handler sends when the summary fetch or
/// parse failed. Every live fixture rather than one: the degrade empties the
/// summary's groups and takes the flash's second source away (NBA.md §3.7), so
/// each fixture's degraded form is a payload of its own.
pub(crate) fn basketball_games_without_summary() -> Vec<(String, BasketballGame)> {
    fixture_names("basketball")
        .into_iter()
        .filter_map(|name| {
            let (extract, _) = basketball_parts(&name, false);
            crate::basketball::adapter::wants_summary(&extract).then(|| {
                (
                    format!("{name}{NO_SUMMARY_SUFFIX}"),
                    crate::basketball::adapter::game_from_extract(&extract, None),
                )
            })
        })
        .collect()
}

/// Football fixtures nest under their ESPN league slug; `college-football/`
/// drives `is_college` (the only per-league input to the extraction).
pub(crate) fn football_games() -> Vec<(String, FootballGame)> {
    fixture_names("football")
        .into_iter()
        .map(|name| {
            let is_college = name.starts_with("college-football/");
            let (id, body) = fixture_body("football", &name);
            let game = crate::football::adapter::detail_game(
                body.as_bytes(),
                &id,
                is_college,
                "test://corpus/football",
            )
            .unwrap_or_else(|e| panic!("football/{name}: {e:?}"));
            (name, game)
        })
        .collect()
}

/// Soccer live games encode with `commentary: None` — commentary comes from a
/// separate summary endpoint that the scoreboard fixtures don't carry. The
/// commentary-bearing layout is covered by the crate's own goldens.
pub(crate) fn soccer_games() -> Vec<(String, SoccerGame)> {
    fixture_names("soccer")
        .into_iter()
        .map(|name| {
            let (id, body) = fixture_body("soccer", &name);
            let extract = crate::soccer::adapter::detail_extract(
                body.as_bytes(),
                &id,
                "test://corpus/soccer",
            )
            .unwrap_or_else(|e| panic!("soccer/{name}: {e:?}"));
            (
                name,
                crate::soccer::adapter::game_from_extract(&extract, None),
            )
        })
        .collect()
}

/// The live fixture also pinned without its summary, under
/// [`NO_SUMMARY_SUFFIX`].
const HOCKEY_SCOREBOARD_ONLY: &str = "nhl/in_progress";

/// One hockey fixture as the detail handler sees it: the scoreboard extract,
/// then, where the handler would fetch one and `with_summary` allows, the
/// pair's summary half through the same adapter call.
fn hockey_parts(
    name: &str,
    with_summary: bool,
) -> (
    scoreboard_espn::hockey::Extract,
    Option<scoreboard_espn::hockey::Summary>,
) {
    use crate::hockey::adapter;

    let (id, body) = fixture_body("hockey", name);
    let extract = adapter::detail_extract(body.as_bytes(), &id, "test://corpus/hockey")
        .unwrap_or_else(|e| panic!("hockey/{name}: {e:?}"));
    let summary = (with_summary && adapter::wants_summary(&extract)).then(|| {
        let path = testdata()
            .join("hockey")
            .join(format!("{name}{SUMMARY_STEM}.json"));
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("hockey/{name}: a live or final fixture is a pair: {e}"));
        adapter::summary(&bytes, &extract, "test://corpus/hockey/summary")
            .unwrap_or_else(|| panic!("hockey/{name}: summary unreadable"))
    });
    (extract, summary)
}

/// Every hockey fixture with its summary — the canonical goldens — plus
/// [`HOCKEY_SCOREBOARD_ONLY`] without it, pinning the degrade.
pub(crate) fn hockey_games() -> Vec<(String, HockeyGame)> {
    use crate::hockey::adapter::game_from_extract;

    let mut games: Vec<(String, HockeyGame)> = fixture_names("hockey")
        .into_iter()
        .map(|name| {
            let (extract, summary) = hockey_parts(&name, true);
            let game = game_from_extract(&extract, summary.as_ref());
            (name, game)
        })
        .collect();
    let (extract, _) = hockey_parts(HOCKEY_SCOREBOARD_ONLY, false);
    games.push((
        format!("{HOCKEY_SCOREBOARD_ONLY}{NO_SUMMARY_SUFFIX}"),
        game_from_extract(&extract, None),
    ));
    games
}

/// Every corpus fixture, encoded, keyed by `{sport}/{fixture}` (plus
/// `.no_summary` where a pair's summary half is degraded away).
pub(crate) fn encoded_corpus() -> Vec<Encoded> {
    let mut out = Vec::new();
    let mut push = |sport: &str, name: String, bytes: Vec<u8>| {
        out.push(Encoded {
            name: format!("{sport}/{name}"),
            bytes,
        })
    };
    for (name, game) in mlb_games() {
        push("mlb", name, crate::mlb::wire::encode_game(&game));
    }
    for (name, game) in basketball_games()
        .into_iter()
        .chain(basketball_games_without_summary())
    {
        push(
            "basketball",
            name,
            crate::basketball::wire::encode_game(&game),
        );
    }
    for (name, game) in football_games() {
        push("football", name, crate::football::wire::encode_game(&game));
    }
    for (name, game) in soccer_games() {
        push("soccer", name, crate::soccer::wire::encode_game(&game));
    }
    for (name, game) in hockey_games() {
        push("hockey", name, crate::hockey::wire::encode_game(&game));
    }
    out
}

/// Every league's games list over its whole corpus: the league's fixtures, in
/// name order, as one scoreboard body through its real adapter.
pub(crate) fn game_lists() -> Vec<(&'static str, Vec<GameListEntry>)> {
    fn board(sport: &str, league: &str) -> String {
        let events: Vec<String> = fixture_names(sport)
            .into_iter()
            .filter(|name| name.starts_with(league))
            .map(|name| {
                let path = testdata().join(sport).join(format!("{name}.json"));
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"))
            })
            .collect();
        format!("{{\"events\":[{}]}}", events.join(","))
    }
    let url = "test://corpus/list";
    let basketball = |league: &str| {
        crate::basketball::adapter::list_entries(
            board("basketball", league).as_bytes(),
            basketball_league(league),
            url,
        )
    };
    let football = |league: &str| {
        crate::football::adapter::list_entries(board("football", league).as_bytes(), url)
    };
    [
        (
            "mlb",
            crate::mlb::adapter::list_entries(board("mlb", "").as_bytes(), url),
        ),
        ("basketball/nba", basketball("nba/")),
        (
            "basketball/mens-college-basketball",
            basketball("mens-college-basketball/"),
        ),
        ("football/nfl", football("nfl/")),
        ("football/college-football", football("college-football/")),
        (
            "hockey/nhl",
            crate::hockey::adapter::list_entries(board("hockey", "nhl/").as_bytes(), url),
        ),
        (
            "soccer/fifa.world",
            crate::soccer::adapter::list_entries(board("soccer", "fifa.world/").as_bytes(), url),
        ),
    ]
    .into_iter()
    .map(|(league, entries)| {
        (
            league,
            entries.unwrap_or_else(|e| panic!("{league}: {e:?}")),
        )
    })
    .collect()
}

/// Running per-class maximum. A struct rather than closures so the borrow
/// checker lets the sport walks interleave string and team measurements.
struct Maxima(BTreeMap<&'static str, usize>);

impl Maxima {
    fn note(&mut self, class: &'static str, text: &str) {
        let entry = self.0.entry(class).or_default();
        *entry = (*entry).max(text.len());
    }

    fn team(&mut self, team: &scoreboard_wire::TeamState<'_>) {
        self.note("abbreviation", team.abbreviation);
    }

    fn final_team(&mut self, team: &scoreboard_wire::FinalTeam<'_>) {
        self.note("abbreviation", team.abbreviation);
        let entry = self.0.entry("line score").or_default();
        *entry = (*entry).max(team.line_score.len());
    }
}

/// The longest string of each class the corpus produces, keyed by class. The
/// firmware's bounded snapshot fields (Phase 2) size themselves from these, so
/// the harness measures rather than guesses.
fn corpus_string_maxima() -> Vec<(&'static str, usize)> {
    use scoreboard_wire as wire;

    let mut max = Maxima(BTreeMap::new());

    for (name, game) in mlb_games() {
        let bytes = crate::mlb::wire::encode_game(&game);
        match wire::mlb::decode(&bytes).unwrap_or_else(|e| panic!("mlb/{name}: {e}")) {
            wire::mlb::Game::Live(live) => {
                max.note("game id", live.game_id);
                max.team(&live.away);
                max.team(&live.home);
                if let Some(at_bat) = live.at_bat {
                    max.note("player name", at_bat.pitcher);
                    max.note("player name", at_bat.batter);
                }
                max.note("play id", live.last_play.id);
                max.note("play text", live.last_play.text);
            }
            wire::mlb::Game::Pregame(pregame) => {
                max.note("game id", pregame.game_id);
                max.note("venue", pregame.venue);
                max.note("abbreviation", pregame.away.abbreviation);
                max.note("abbreviation", pregame.home.abbreviation);
                if let Some(weather) = pregame.weather {
                    max.note("weather condition", weather.condition);
                }
                for pitcher in [pregame.away.probable_pitcher, pregame.home.probable_pitcher]
                    .into_iter()
                    .flatten()
                {
                    max.note("player name", pitcher);
                }
            }
            wire::mlb::Game::Final(game) => {
                max.note("game id", game.game_id);
                max.final_team(&game.away);
                max.final_team(&game.home);
            }
        }
    }

    for (name, game) in basketball_games() {
        let bytes = crate::basketball::wire::encode_game(&game);
        match wire::basketball::decode(&bytes).unwrap_or_else(|e| panic!("basketball/{name}: {e}"))
        {
            wire::basketball::Game::Live(live) => {
                max.note("game id", live.game_id);
                max.note("clock", live.clock);
                max.team(&live.away);
                max.team(&live.home);
                if let Some(play) = live.last_play {
                    max.note("play id", play.id);
                    max.note("play text", play.text);
                }
                if let Some(score) = live.newest_score {
                    max.note("player name", score.scorer);
                }
            }
            wire::basketball::Game::Pregame(pregame) => {
                max.note("game id", pregame.game_id);
                max.note("venue", pregame.venue);
                // Empty on this slate (no notes), measured anyway so the
                // first NBA Cup or playoff pregame meets its budget line.
                max.note("info secondary", pregame.info_secondary);
                max.note("abbreviation", pregame.away.abbreviation);
                max.note("abbreviation", pregame.home.abbreviation);
                for line in [pregame.away.line, pregame.home.line].into_iter().flatten() {
                    max.note("team line", line);
                }
            }
            wire::basketball::Game::Final(game) => {
                max.note("game id", game.game_id);
                max.final_team(&game.away);
                max.final_team(&game.home);
                if let Some(leaders) = game.leaders {
                    for leader in [leaders.points, leaders.rebounds, leaders.assists] {
                        max.note("player name", leader.name);
                    }
                }
                if let Some(series) = game.series {
                    max.note("series", series);
                }
            }
        }
    }

    for (name, game) in football_games() {
        let bytes = crate::football::wire::encode_game(&game);
        match wire::football::decode(&bytes).unwrap_or_else(|e| panic!("football/{name}: {e}")) {
            wire::football::Game::Live(live) => {
                max.note("game id", live.game_id);
                max.note("clock", live.clock);
                max.team(&live.away);
                max.team(&live.home);
                if let Some(play) = live.last_play {
                    max.note("play id", play.id);
                    max.note("play text", play.text);
                }
            }
            wire::football::Game::Pregame(pregame) => {
                max.note("game id", pregame.game_id);
                max.note("venue", pregame.venue);
                max.note("abbreviation", pregame.away.abbreviation);
                max.note("abbreviation", pregame.home.abbreviation);
                for line in [pregame.away.line, pregame.home.line].into_iter().flatten() {
                    max.note("team line", line);
                }
            }
            wire::football::Game::Final(game) => {
                max.note("game id", game.game_id);
                max.final_team(&game.away);
                max.final_team(&game.home);
            }
        }
    }

    for (name, game) in soccer_games() {
        let bytes = crate::soccer::wire::encode_game(&game);
        match wire::soccer::decode(&bytes).unwrap_or_else(|e| panic!("soccer/{name}: {e}")) {
            wire::soccer::Game::Live(live) => {
                max.note("game id", live.game_id);
                max.team(&live.away);
                max.team(&live.home);
                if let Some(event) = live.last_event {
                    max.note("clock", event.clock);
                    max.note("player name", event.athlete);
                }
                if let Some(commentary) = live.commentary {
                    max.note("play id", commentary.id);
                    max.note("play text", commentary.text);
                }
            }
            wire::soccer::Game::Pregame(pregame) => {
                max.note("game id", pregame.game_id);
                max.note("venue", pregame.venue);
                max.note("abbreviation", pregame.away.abbreviation);
                max.note("abbreviation", pregame.home.abbreviation);
            }
            wire::soccer::Game::Final(game) => {
                max.note("game id", game.game_id);
                max.note("abbreviation", game.away.abbreviation);
                max.note("abbreviation", game.home.abbreviation);
                max.note("scorers", game.away.scorers);
                max.note("scorers", game.home.scorers);
            }
        }
    }

    for (name, game) in hockey_games() {
        let bytes = crate::hockey::wire::encode_game(&game);
        match wire::hockey::decode(&bytes).unwrap_or_else(|e| panic!("hockey/{name}: {e}")) {
            wire::hockey::Game::Live(live) => {
                max.note("game id", live.game_id);
                max.note("clock", live.clock);
                max.team(&live.away);
                max.team(&live.home);
                max.note("player name", live.last_scorer);
                if let Some(play) = live.last_play {
                    max.note("play id", play.id);
                    max.note("play text", play.text);
                }
            }
            wire::hockey::Game::Pregame(pregame) => {
                max.note("game id", pregame.game_id);
                max.note("venue", pregame.venue);
                // Empty outside the playoffs, and every pregame in the corpus
                // is a regular-season game: measured anyway, so the first
                // playoff fixture meets its budget line.
                max.note("info secondary", pregame.info_secondary);
                max.note("abbreviation", pregame.away.abbreviation);
                max.note("abbreviation", pregame.home.abbreviation);
                for goalie in [pregame.away.goalie, pregame.home.goalie]
                    .into_iter()
                    .flatten()
                {
                    max.note("player name", goalie);
                }
            }
            wire::hockey::Game::Final(game) => {
                max.note("game id", game.game_id);
                max.final_team(&game.away);
                max.final_team(&game.home);
                for star in game.stars.iter().flatten() {
                    max.note("player name", star.name);
                }
                if let Some(series) = game.series {
                    max.note("series", series);
                }
            }
        }
    }

    max.0.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn golden_path(name: &str) -> PathBuf {
        testdata().join("wire").join(format!("{name}.bin"))
    }

    /// Byte-identity gate. The corpus is fixed, so a new fixture or a dropped
    /// one shows up as a missing/orphaned golden rather than passing silently.
    #[test]
    fn corpus_encodes_to_the_committed_golden_bytes() {
        let corpus = encoded_corpus();
        assert!(!corpus.is_empty(), "corpus must not be empty");
        let blessing = std::env::var_os("UPDATE_WIRE_GOLDENS").is_some();

        for entry in &corpus {
            let path = golden_path(&entry.name);
            if blessing {
                std::fs::create_dir_all(path.parent().unwrap()).expect("golden dir");
                std::fs::write(&path, &entry.bytes).expect("write golden");
                continue;
            }
            let golden = std::fs::read(&path).unwrap_or_else(|e| {
                panic!("read golden {path:?}: {e} (bless with UPDATE_WIRE_GOLDENS=1)")
            });
            assert_eq!(
                hex::encode(&entry.bytes),
                hex::encode(&golden),
                "{} encodes differently than its golden",
                entry.name
            );
        }

        let mut on_disk = Vec::new();
        fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).expect("golden dir readable") {
                let entry = entry.expect("readable dir entry");
                let name = entry.file_name().into_string().expect("utf-8 filename");
                if entry.file_type().expect("file type").is_dir() {
                    walk(&entry.path(), &format!("{prefix}{name}/"), out);
                } else if let Some(stem) = name.strip_suffix(".bin") {
                    out.push(format!("{prefix}{stem}"));
                }
            }
        }
        walk(&testdata().join("wire"), "", &mut on_disk);
        on_disk.sort();
        let mut expected: Vec<String> = corpus.iter().map(|e| e.name.clone()).collect();
        expected.sort();
        assert_eq!(
            on_disk, expected,
            "golden files and corpus entries disagree"
        );
    }

    /// The games list of every league, pinned like the details. They live
    /// beside `testdata/wire/` and not in it, because everything that walks
    /// that directory reads each file as one game's detail.
    #[test]
    fn game_lists_encode_to_the_committed_golden_bytes() {
        use scoreboard_wire::games;

        let blessing = std::env::var_os("UPDATE_WIRE_GOLDENS").is_some();
        for (league, entries) in game_lists() {
            let bytes = crate::shared::wire::encode_game_list(&entries);

            // Nothing was cut: every listed fixture is in it, with its row.
            let decoded: Vec<games::Game<'_>> = games::decode(&bytes)
                .and_then(Iterator::collect)
                .unwrap_or_else(|e| panic!("{league}: {e}"));
            let expected: Vec<games::Game<'_>> = entries.iter().map(Into::into).collect();
            assert_eq!(decoded, expected, "{league}");
            assert!(decoded.iter().all(|game| game.row.is_some()), "{league}");

            let path = testdata().join("wire_lists").join(format!("{league}.bin"));
            if blessing {
                std::fs::create_dir_all(path.parent().unwrap()).expect("golden dir");
                std::fs::write(&path, &bytes).expect("write golden");
                continue;
            }
            let golden = std::fs::read(&path).unwrap_or_else(|e| {
                panic!("read golden {path:?}: {e} (bless with UPDATE_WIRE_GOLDENS=1)")
            });
            assert_eq!(hex::encode(&bytes), hex::encode(&golden), "{league}");
        }
    }

    /// Decode is only trustworthy if it is exact, so every corpus payload is
    /// decoded and re-encoded: any field the decoder drops, mis-offsets or
    /// rounds shows up as a byte diff.
    #[test]
    fn corpus_round_trips_through_decode() {
        use scoreboard_wire as wire;

        for entry in encoded_corpus() {
            let bytes = &entry.bytes;
            let mut out = Vec::with_capacity(bytes.len());
            let sport = entry.name.split('/').next().expect("sport-prefixed name");
            let decoded = match sport {
                "mlb" => wire::mlb::decode(bytes).map(|g| wire::mlb::encode(&g, &mut out)),
                "basketball" => {
                    wire::basketball::decode(bytes).map(|g| wire::basketball::encode(&g, &mut out))
                }
                "football" => {
                    wire::football::decode(bytes).map(|g| wire::football::encode(&g, &mut out))
                }
                "soccer" => wire::soccer::decode(bytes).map(|g| wire::soccer::encode(&g, &mut out)),
                "hockey" => wire::hockey::decode(bytes).map(|g| wire::hockey::encode(&g, &mut out)),
                other => panic!("unknown sport {other}"),
            };
            decoded
                .unwrap_or_else(|e| panic!("{}: {e}", entry.name))
                .expect("a Vec sink never fills");
            assert_eq!(
                hex::encode(&out),
                hex::encode(bytes),
                "{} does not survive a decode/encode round trip",
                entry.name
            );
        }
    }

    /// Basketball's DTO is copied from the extractor's combined view, and
    /// `basketball/wire.rs` turns it back into one. The two must compose to the
    /// identity, or the JSON and the struct
    /// representation of one game could disagree: every basketball fixture,
    /// with and without its summary, encodes the same through the DTO as
    /// straight from the crate's view.
    #[test]
    fn basketball_dto_round_trips_the_combined_view() {
        use scoreboard_wire as wire;

        for name in &fixture_names("basketball") {
            for with_summary in [true, false] {
                let (extract, summary) = basketball_parts(name, with_summary);
                let view = extract.as_game(summary.as_ref());
                let game =
                    crate::basketball::adapter::game_from_extract(&extract, summary.as_ref());
                let direct =
                    crate::shared::wire::encoded(512, |out| wire::basketball::encode(&view, out));
                assert_eq!(
                    hex::encode(crate::basketball::wire::encode_game(&game)),
                    hex::encode(direct),
                    "basketball/{name} (summary: {with_summary}) changes through the DTO"
                );
            }
        }
    }

    /// The mock's loader rule (`tools/espn/mockdata.py`), pinned on the
    /// corpus itself: a pair is one moment of one game, so the summary
    /// header names the event's id and status. A pair that drifted apart
    /// would still extract — the lane reads no id from a summary — and pin a
    /// slate the data never showed.
    #[test]
    fn every_basketball_pair_names_one_moment_of_one_game() {
        let status = |holder: &serde_json::Value| {
            holder["competitions"][0]["status"]["type"]["name"]
                .as_str()
                .map(str::to_owned)
        };
        for name in fixture_names("basketball") {
            let dir = testdata().join("basketball");
            let Ok(summary) =
                std::fs::read_to_string(dir.join(format!("{name}{SUMMARY_STEM}.json")))
            else {
                // Pregame has no summary (NBA.md D3): the one unpaired state.
                let (extract, _) = basketball_parts(&name, false);
                assert_eq!(
                    extract.state(),
                    scoreboard_wire::GameState::Pregame,
                    "basketball/{name}: a live or final fixture is a pair"
                );
                continue;
            };
            let event = std::fs::read_to_string(dir.join(format!("{name}.json"))).unwrap();
            let event: serde_json::Value = serde_json::from_str(&event).unwrap();
            let summary: serde_json::Value = serde_json::from_str(&summary).unwrap();
            assert_eq!(
                summary["header"]["id"].as_str(),
                event["id"].as_str(),
                "basketball/{name}: the pair's ids"
            );
            assert_eq!(
                status(&summary["header"]),
                status(&event),
                "basketball/{name}: the pair's statuses"
            );
        }
    }

    /// Hockey's DTO is copied from the extractor's combined view, and
    /// `hockey/wire.rs` turns it back into one. The two must compose to the
    /// identity, or the JSON and the struct representation of one game could
    /// disagree: every hockey fixture, with and without its summary, encodes
    /// the same through the DTO as straight from the crate's view.
    #[test]
    fn hockey_dto_round_trips_the_combined_view() {
        use scoreboard_wire as wire;

        for name in &fixture_names("hockey") {
            for with_summary in [true, false] {
                let (extract, summary) = hockey_parts(name, with_summary);
                let view = extract.as_game(summary.as_ref());
                let direct =
                    crate::shared::wire::encoded(256, |out| wire::hockey::encode(&view, out));
                let game = crate::hockey::adapter::game_from_extract(&extract, summary.as_ref());
                assert_eq!(
                    hex::encode(crate::hockey::wire::encode_game(&game)),
                    hex::encode(direct),
                    "hockey/{name} (summary: {with_summary}) changes through the DTO"
                );
            }
        }
    }

    /// What the corpus actually produces per string class, with the headroom the
    /// firmware's bounded snapshot fields (Phase 2) will be sized from. The wire
    /// itself caps strings at 255 bytes and decode borrows rather than copies,
    /// so nothing here constrains the format — this is a budget tripwire: a
    /// fixture that outgrows a line means the snapshot bound needs revisiting,
    /// not that the payload is invalid.
    #[test]
    fn corpus_strings_fit_the_snapshot_budget() {
        const BUDGET: &[(&str, usize)] = &[
            ("abbreviation", 8),
            ("clock", 12),
            ("game id", 16),
            ("info secondary", 56),
            ("line score", 16),
            ("play id", 24),
            ("play text", 128),
            ("player name", 32),
            ("scorers", 128),
            ("series", 32),
            ("team line", 32),
            ("venue", 48),
            ("weather condition", 24),
        ];

        let observed = corpus_string_maxima();
        for (class, longest) in &observed {
            let (_, budget) = BUDGET
                .iter()
                .find(|(name, _)| name == class)
                .unwrap_or_else(|| panic!("no budget line for {class}"));
            assert!(
                longest <= budget,
                "{class}: corpus reaches {longest} bytes, budget is {budget}"
            );
        }
        let measured: Vec<&str> = observed.iter().map(|(class, _)| *class).collect();
        let budgeted: Vec<&str> = BUDGET.iter().map(|(class, _)| *class).collect();
        assert_eq!(
            measured, budgeted,
            "every budget line must be exercised by the corpus"
        );
    }
}
