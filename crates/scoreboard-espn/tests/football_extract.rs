//! Football lane acceptance: byte parity against the committed wire
//! goldens over every fixture, chunk-split invariance, the Unicode
//! uppercase property (ruling 10), and rejection/leniency parity with the
//! backend's lenient event parse (ruling 1).

use std::fs;
use std::path::PathBuf;

use scoreboard_espn::common::{IgnoreQuirks, Quirk, Quirks};
use scoreboard_espn::football::{
    Counts, DetailExtractor, DetailOutcome, ExtractError, FootballError, GameExtract, ListEntries,
    ListExtractor,
};
use scoreboard_espn::row::ListGame;
use scoreboard_wire::{GameState, SliceSink, football as wire};

// ---------------------------------------------------------------- helpers

fn testdata() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../backend/testdata"))
}

/// Fixture stems under `backend/testdata/football`, league subdirs
/// included (`nfl/pregame`, `college-football/pregame_ranked`), sorted.
/// A `<name>.summary.json` is a pair's summary half, never an event fixture
/// (the rule every corpus walk shares), so it is skipped here too.
fn fixture_names() -> Vec<String> {
    fn walk(dir: &PathBuf, prefix: &str, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("read {dir:?}: {e}")) {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), &format!("{prefix}{name}/"), out);
            } else if let Some(stem) = name.strip_suffix(".json") {
                if !stem.ends_with(".summary") {
                    out.push(format!("{prefix}{stem}"));
                }
            }
        }
    }
    let mut names = Vec::new();
    walk(&testdata().join("football"), "", &mut names);
    names.sort();
    assert!(names.len() >= 9, "football corpus missing? found {names:?}");
    names
}

fn fixture_json(name: &str) -> String {
    let path = testdata().join("football").join(format!("{name}.json"));
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"))
}

fn golden(name: &str) -> Vec<u8> {
    let path = testdata().join("wire/football").join(format!("{name}.bin"));
    fs::read(&path).unwrap_or_else(|e| panic!("read golden {path:?}: {e}"))
}

/// A fixture file is a single scoreboard EVENT; the extractor consumes the
/// scoreboard body shape.
fn wrap(event_json: &str) -> String {
    format!(r#"{{"events":[{event_json}]}}"#)
}

fn event_id(event_json: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(event_json).expect("fixture parses");
    value["id"].as_str().expect("fixture has a string id").to_string()
}

/// `wire_corpus.rs:174`: the `college-football/` path prefix is what
/// drives `is_college`.
fn is_college(name: &str) -> bool {
    name.starts_with("college-football/")
}

fn run_detail(
    body: &str,
    target: &str,
    college: bool,
    chunk: usize,
) -> (DetailOutcome, Counts) {
    let mut scratch = vec![0u8; 16 * 1024];
    let mut extractor =
        DetailExtractor::new(target, college, IgnoreQuirks, &mut scratch).expect("table valid");
    for piece in body.as_bytes().chunks(chunk.max(1)) {
        extractor.write(piece).expect("clean parse");
    }
    let report = extractor.finish().expect("no transform error");
    (report.outcome, report.counts)
}

fn found(body: &str, target: &str, college: bool, chunk: usize) -> GameExtract {
    match run_detail(body, target, college, chunk) {
        (DetailOutcome::Found(game), _) => game,
        (other, counts) => panic!("expected Found, got {other:?} with {counts:?}"),
    }
}

fn encode(game: &wire::Game<'_>) -> Vec<u8> {
    let mut buf = [0u8; 4096];
    let mut sink = SliceSink::new(&mut buf);
    wire::encode(game, &mut sink).expect("payload fits");
    sink.written().to_vec()
}

fn extract_bytes(name: &str, college: bool, chunk: usize) -> Vec<u8> {
    let event = fixture_json(name);
    let extract = found(&wrap(&event), &event_id(&event), college, chunk);
    encode(&extract.as_game())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
struct Collect(Vec<(String, GameState)>);

impl ListEntries for Collect {
    fn entry(&mut self, game: &ListGame) {
        self.0.push((game.id.to_string(), game.state));
    }
}

fn run_list(body: &str, chunk: usize) -> (Vec<(String, GameState)>, Counts) {
    let mut scratch = vec![0u8; 16 * 1024];
    let mut extractor =
        ListExtractor::new(Collect::default(), IgnoreQuirks, &mut scratch).expect("table valid");
    for piece in body.as_bytes().chunks(chunk.max(1)) {
        extractor.write(piece).expect("clean parse");
    }
    let report = extractor.finish().expect("list never transforms");
    (report.entries.0, report.counts)
}

// ---------------------------------------------------------- byte parity

/// The parity gate (ruling 9): every fixture through extract → `as_game`
/// → wire encode must be byte-identical to its committed golden.
#[test]
fn corpus_byte_parity_against_goldens() {
    for name in fixture_names() {
        let bytes = extract_bytes(&name, is_college(&name), usize::MAX);
        assert_eq!(
            hex(&bytes),
            hex(&golden(&name)),
            "{name} diverges from its golden"
        );
    }
}

/// Flag-byte canaries: live `0x17` (last play | situation | possession
/// home | timeouts) and pregame_ranked `0x0f` (both records | both lines:
/// the home rank and the unranked away side's name).
#[test]
fn flag_byte_canaries() {
    let live = extract_bytes("nfl/in_progress", false, usize::MAX);
    assert_eq!(live[2], 0x17, "live flags: {}", hex(&live));

    let ranked = extract_bytes("college-football/pregame_ranked", true, usize::MAX);
    assert_eq!(ranked[2], 0x0f, "pregame flags: {}", hex(&ranked));
}

/// Whole-buffer vs 1-byte-at-a-time (and a mid-size chunking) must produce
/// identical bytes — the extract-level chunk-split invariance.
#[test]
fn chunk_split_invariance() {
    for name in ["nfl/in_progress", "college-football/pregame_ranked"] {
        let college = is_college(name);
        let whole = extract_bytes(name, college, usize::MAX);
        assert_eq!(whole, golden(name), "{name} whole-buffer");
        assert_eq!(
            extract_bytes(name, college, 1),
            whole,
            "{name}: 1-byte feed diverged"
        );
        assert_eq!(
            extract_bytes(name, college, 7),
            whole,
            "{name}: 7-byte feed diverged"
        );
    }
}

// ------------------------------------------------------- rank line rules

/// Ruling 10: the crate's `core`-based per-char uppercasing must be
/// byte-identical to `str::to_uppercase` — including `ß` → `SS`, which
/// grows the byte length.
#[test]
fn rank_line_uppercase_matches_std() {
    let event = fixture_json("college-football/pregame_ranked");
    for name in [
        "Ohio State",
        "École Polytechnique",
        "Piñata Tech",
        "Großglockner Straße",
        "ǆungla ǅombe",
    ] {
        let mut value: serde_json::Value = serde_json::from_str(&event).unwrap();
        value["competitions"][0]["competitors"][0]["team"]["shortDisplayName"] =
            serde_json::Value::String(name.to_string());
        let body = wrap(&serde_json::to_string(&value).unwrap());
        let extract = found(&body, &event_id(&event), true, usize::MAX);
        let wire::Game::Pregame(pregame) = extract.as_game() else {
            panic!("ranked fixture is pregame");
        };
        // Home (#3) carries the rank; away is ESPN's 99 unranked sentinel,
        // so it carries its name.
        assert_eq!(
            pregame.home.line,
            Some(format!("#3 {}", name.to_uppercase()).as_str()),
            "uppercase diverged for {name:?}"
        );
        assert_eq!(pregame.away.line, Some("MICHIGAN"));
    }
}

/// Pinned upstream as `pregame_ncaaf_rank_absent_when_polled_as_nfl`: the
/// `is_college` call parameter gates the rank line, so the same college
/// fixture polled as NFL emits none — and the flag byte drops to just the
/// two record bits.
#[test]
fn college_fixture_polled_as_nfl_has_no_rank_line() {
    let event = fixture_json("college-football/pregame_ranked");
    let extract = found(&wrap(&event), &event_id(&event), false, usize::MAX);
    let bytes = encode(&extract.as_game());
    assert_eq!(bytes[2], 0x03, "flags: {}", hex(&bytes));
    let wire::Game::Pregame(pregame) = wire::decode(&bytes).unwrap() else {
        panic!("pregame payload");
    };
    assert_eq!(pregame.home.line, None);
    assert_eq!(pregame.away.line, None);
    assert!(pregame.home.record.is_some());
}

// ------------------------------------------------------ rejection parity

/// `status.displayClock` is required in every state; an event without it
/// fails the deserialize tier and is counted failed — so the absent target
/// reports `failed > 0` (the caller's 502, never a 404).
#[test]
fn missing_display_clock_rejects_and_counts_failed() {
    let event = fixture_json("nfl/in_progress");
    let mut value: serde_json::Value = serde_json::from_str(&event).unwrap();
    value["competitions"][0]["status"]
        .as_object_mut()
        .unwrap()
        .remove("displayClock");
    let body = wrap(&serde_json::to_string(&value).unwrap());
    let (outcome, counts) = run_detail(&body, &event_id(&event), false, usize::MAX);
    assert!(matches!(outcome, DetailOutcome::Absent), "{outcome:?}");
    assert_eq!(counts, Counts { ok: 0, failed: 1 });
}

/// `status.period` is likewise required even where its value is unread —
/// a pregame without it must be rejected (inventory §5.12).
#[test]
fn missing_period_rejects_even_pregame() {
    let event = fixture_json("nfl/pregame");
    let mut value: serde_json::Value = serde_json::from_str(&event).unwrap();
    value["competitions"][0]["status"]
        .as_object_mut()
        .unwrap()
        .remove("period");
    let body = wrap(&serde_json::to_string(&value).unwrap());
    let (outcome, counts) = run_detail(&body, &event_id(&event), false, usize::MAX);
    assert!(matches!(outcome, DetailOutcome::Absent), "{outcome:?}");
    assert_eq!(counts, Counts { ok: 0, failed: 1 });
}

/// The venue is demanded only by the pregame arm: removing it fails a
/// pregame event but leaves a live one extractable.
#[test]
fn venue_required_only_pregame() {
    for (name, expect_found) in [("nfl/pregame", false), ("nfl/in_progress", true)] {
        let event = fixture_json(name);
        let mut value: serde_json::Value = serde_json::from_str(&event).unwrap();
        value["competitions"][0].as_object_mut().unwrap().remove("venue");
        let body = wrap(&serde_json::to_string(&value).unwrap());
        let (outcome, counts) = run_detail(&body, &event_id(&event), false, usize::MAX);
        if expect_found {
            assert!(matches!(outcome, DetailOutcome::Found(_)), "{name}: {outcome:?}");
        } else {
            assert!(matches!(outcome, DetailOutcome::Absent), "{name}: {outcome:?}");
            assert_eq!(counts.failed, 1, "{name}");
        }
    }
}

/// NCAAB.md D13 (C3): a team without colours keeps its game — 1 of 56
/// college games on 2026-11-07/08 (Merrimack) was being dropped. Absent and
/// null read as black (0), each slot on its own, in the list and the detail
/// alike; a string that is not six hex digits still rejects the target.
#[test]
fn a_colourless_team_keeps_its_game_and_reads_black() {
    let event = fixture_json("college-football/pregame_ranked");
    let id = event_id(&event);
    let base: serde_json::Value = serde_json::from_str(&event).unwrap();
    let away_index = usize::from(base["competitions"][0]["competitors"][0]["homeAway"] != "away");
    let with_team = |edit: &dyn Fn(&mut serde_json::Map<String, serde_json::Value>)| {
        let mut value = base.clone();
        let team = &mut value["competitions"][0]["competitors"][away_index]["team"];
        edit(team.as_object_mut().unwrap());
        wrap(&serde_json::to_string(&value).unwrap())
    };
    let away_colors = |body: &str| {
        let extract = found(body, &id, true, usize::MAX);
        let wire::Game::Pregame(pregame) = extract.as_game() else {
            panic!("pregame fixture");
        };
        let home = pregame.home.colors;
        assert!(
            home.primary != 0 && home.alternate != 0,
            "home keeps its own"
        );
        (pregame.away.colors.primary, pregame.away.colors.alternate)
    };

    let absent = with_team(&|team| {
        team.remove("color");
        team.remove("alternateColor");
    });
    let null = with_team(&|team| {
        team.insert("color".into(), serde_json::Value::Null);
        team.insert("alternateColor".into(), serde_json::Value::Null);
    });
    for body in [&absent, &null] {
        let (entries, counts) = run_list(body, usize::MAX);
        assert_eq!(counts, Counts { ok: 1, failed: 0 });
        assert_eq!(entries, [(id.clone(), GameState::Pregame)]);
        assert_eq!(away_colors(body), (0, 0));
    }

    let primary_only = with_team(&|team| {
        team.remove("alternateColor");
    });
    let (primary, alternate) = away_colors(&primary_only);
    assert!(primary != 0);
    assert_eq!(alternate, 0);

    let bad = with_team(&|team| {
        team.insert("color".into(), "not-hex".into());
    });
    let mut scratch = vec![0u8; 16 * 1024];
    let mut extractor =
        DetailExtractor::new(&id, true, IgnoreQuirks, &mut scratch).expect("table valid");
    extractor.write(bad.as_bytes()).expect("clean parse");
    assert!(matches!(
        extractor.finish(),
        Err(FootballError::Extract(ExtractError::BadColor))
    ));
}

/// A scoreboard shell whose `events` is a scalar or null fails the
/// backend's whole-body deserialize — a 502 before any event. Neither
/// extractor may launder it into a clean 404 / empty list (ruling 13's
/// glitch-vs-ended rule at body scope).
#[test]
fn scalar_events_shell_is_malformed_for_detail_and_list() {
    for body in [r#"{"events":42}"#, r#"{"events":null}"#, r#"{"events":"x"}"#] {
        let mut scratch = vec![0u8; 1024];
        let mut detail =
            DetailExtractor::new("77", false, IgnoreQuirks, &mut scratch).expect("table valid");
        detail.write(body.as_bytes()).expect("clean parse");
        assert!(
            matches!(detail.finish(), Err(FootballError::MalformedEvents)),
            "detail must reject {body}"
        );

        let mut scratch = vec![0u8; 1024];
        let mut list = ListExtractor::new(Collect::default(), IgnoreQuirks, &mut scratch)
            .expect("table valid");
        list.write(body.as_bytes()).expect("clean parse");
        assert!(
            matches!(list.finish(), Err(FootballError::MalformedEvents)),
            "list must reject {body}"
        );
    }
}

/// KNOWN RESIDUE, pinned so it flips loudly if the engine ever reports
/// container kinds: an `events` OBJECT is invisible at the sink API —
/// its members arrive as keys, which match no pattern — so
/// `{"events":{…}}` scans exactly like the LEGAL empty scoreboard
/// `{"events":[]}` and parses clean (backend: whole-body 502). Flagging
/// "no event elements seen" instead would 502 every real no-games day.
/// Identical residue in all four sport lanes.
#[test]
fn object_events_shell_is_malformed_now_that_enter_reports_kind() {
    // Formerly the documented residue: the engine's ContainerKind addition
    // makes `{"events":{…}}` detectable, closing the last 404-masquerade.
    for body in [r#"{"events":{"x":1}}"#, r#"{"events":{}}"#] {
        let mut scratch = vec![0u8; 1024];
        let mut detail =
            DetailExtractor::new("77", false, IgnoreQuirks, &mut scratch).expect("table valid");
        detail.write(body.as_bytes()).expect("clean parse");
        assert!(
            matches!(detail.finish(), Err(FootballError::MalformedEvents)),
            "detail must reject {body}"
        );

        let mut scratch = vec![0u8; 1024];
        let mut list = ListExtractor::new(Collect::default(), IgnoreQuirks, &mut scratch)
            .expect("table valid");
        list.write(body.as_bytes()).expect("clean parse");
        assert!(
            matches!(list.finish(), Err(FootballError::MalformedEvents)),
            "list must reject {body}"
        );
    }
    // The legal empty scoreboard stays clean.
    let (outcome, counts) = run_detail(r#"{"events":[]}"#, "77", false, usize::MAX);
    assert!(matches!(outcome, DetailOutcome::Absent));
    assert_eq!(counts, Counts { ok: 0, failed: 0 });
}

/// A found id with an empty competitions array is the backend's direct
/// `GameNotFound`, distinct from the absent-id path.
#[test]
fn empty_competitions_is_no_competitions() {
    let body = r#"{"events":[{"id":"77","date":"2026-01-12T21:30Z","competitions":[]}]}"#;
    let (outcome, counts) = run_detail(body, "77", false, usize::MAX);
    assert!(matches!(outcome, DetailOutcome::NoCompetitions), "{outcome:?}");
    assert_eq!(counts, Counts { ok: 1, failed: 0 });
}

/// Absent target over a glitched board: the ok/failed tally is exact so
/// the caller can distinguish "ended" (404) from "glitched" (502).
#[test]
fn absent_target_reports_exact_counts() {
    let event = fixture_json("nfl/pregame");
    let body = format!(r#"{{"events":[{event},{{}}]}}"#);
    let (outcome, counts) = run_detail(&body, "does-not-exist", false, usize::MAX);
    assert!(matches!(outcome, DetailOutcome::Absent), "{outcome:?}");
    assert_eq!(counts, Counts { ok: 1, failed: 1 });
}

/// Once the target is found the remaining events are fast-forwarded with
/// `SkipElement` (and deliberately left out of the counts — they are only
/// consumed when the target is absent, in which case nothing was skipped).
/// Events *before* the target are fully validated.
#[test]
fn events_after_found_target_are_skipped() {
    let event = fixture_json("nfl/in_progress");
    let id = event_id(&event);
    let garbage = r#"{"id":42,"date":false,"competitions":"nope"}"#;

    let after = format!(r#"{{"events":[{event},{garbage}]}}"#);
    let (outcome, counts) = run_detail(&after, &id, false, usize::MAX);
    assert!(matches!(outcome, DetailOutcome::Found(_)), "{outcome:?}");
    assert_eq!(counts, Counts { ok: 1, failed: 0 }, "post-target skipped");

    let before = format!(r#"{{"events":[{garbage},{event}]}}"#);
    let (outcome, counts) = run_detail(&before, &id, false, usize::MAX);
    assert!(matches!(outcome, DetailOutcome::Found(_)), "{outcome:?}");
    assert_eq!(counts, Counts { ok: 1, failed: 1 }, "pre-target validated");
}

// ------------------------------------------------------------- list mode

/// The games list is the same parse: per-event state + the lenient
/// ok/failed tally, with ESPN's observed all-`{}` glitch event counted
/// failed and excluded.
#[test]
fn list_mode_over_multi_event_body() {
    let body = format!(
        r#"{{"events":[{pre},{live},{fin},{{}}]}}"#,
        pre = fixture_json("nfl/pregame"),
        live = fixture_json("nfl/in_progress"),
        fin = fixture_json("nfl/final"),
    );
    let (entries, counts) = run_list(&body, usize::MAX);
    assert_eq!(
        entries,
        vec![
            ("401772512".to_string(), GameState::Pregame),
            ("401772510".to_string(), GameState::Live),
            ("401772514".to_string(), GameState::Final),
        ]
    );
    assert_eq!(counts, Counts { ok: 3, failed: 1 });

    let (one_byte, counts_1) = run_list(&body, 1);
    assert_eq!(one_byte, entries, "1-byte list feed diverged");
    assert_eq!(counts_1, counts);
}

// ------------------------------------------------- situation edge parity

/// A synthetic live competition around one situation block, KC (id 12)
/// home vs BUF (id 2) away — the backend transform tests' shape.
fn live_body(situation: &str) -> String {
    format!(
        r#"{{"events":[{{"id":"401772599","date":"2026-01-12T21:30Z","competitions":[{{
            "competitors":[
                {{"homeAway":"away","score":"10","team":{{"id":"2","abbreviation":"BUF","color":"00338d","alternateColor":"c60c30"}}}},
                {{"homeAway":"home","score":"10","team":{{"id":"12","abbreviation":"KC","color":"e31837","alternateColor":"ffb81c"}}}}
            ],
            "status":{{"type":{{"state":"in","description":"In Progress"}},"period":1,"displayClock":"10:00"}},
            "situation":{situation}
        }}]}}]}}"#
    )
}

fn live_of(body: &str) -> Vec<u8> {
    let extract = found(body, "401772599", false, usize::MAX);
    encode(&extract.as_game())
}

fn decode_live(bytes: &[u8]) -> (Option<wire::Situation>, Option<wire::Timeouts>) {
    let wire::Game::Live(live) = wire::decode(bytes).unwrap() else {
        panic!("live payload");
    };
    (live.situation, live.timeouts)
}

/// The backend's all-or-nothing situation validation, in its order: a bad
/// down, a bad yardLine, or an unresolvable possession each drop the whole
/// situation — while `distance` alone is clamped, never validated.
#[test]
fn situation_validation_is_all_or_nothing() {
    for bad in [
        r#"{"down":0,"distance":10,"yardLine":50,"possession":"12"}"#,
        r#"{"down":1,"distance":10,"yardLine":101,"possession":"12"}"#,
        r#"{"down":1,"distance":10,"yardLine":50,"possession":"999"}"#,
        r#"{"down":1,"distance":10,"yardLine":50}"#,
    ] {
        let (situation, _) = decode_live(&live_of(&live_body(bad)));
        assert!(situation.is_none(), "situation should drop for {bad}");
    }

    // distance: -1 beside a valid snap silently clamps to 0 (§2.3a).
    let (situation, _) = decode_live(&live_of(&live_body(
        r#"{"down":2,"distance":-1,"yardLine":45,"possession":"12"}"#,
    )));
    let s = situation.expect("valid snap");
    assert_eq!((s.down, s.distance, s.yard_line), (2, 0, 45));
    assert_eq!(s.possession, scoreboard_wire::Side::Home);
}

/// Timeouts ride a separate flag: a dropped situation must not drop them
/// (the backend's `timeouts_present_independently_of_situation`).
#[test]
fn timeouts_survive_a_dropped_situation() {
    let bytes = live_of(&live_body(
        r#"{"down":-1,"distance":-1,"yardLine":-1,"homeTimeouts":1,"awayTimeouts":0}"#,
    ));
    let (situation, timeouts) = decode_live(&bytes);
    assert!(situation.is_none());
    let t = timeouts.expect("timeouts populated with no snap");
    assert_eq!((t.away, t.home), (0, 1));
    assert_eq!(bytes[2], 0x10, "flags: timeouts only");
}

#[derive(Default)]
struct QuirkLog(Vec<Quirk>);

impl Quirks for QuirkLog {
    fn quirk(&mut self, quirk: Quirk) {
        self.0.push(quirk);
    }
}

fn quirks_of(body: &str, target: &str) -> Vec<Quirk> {
    let mut scratch = vec![0u8; 16 * 1024];
    let mut extractor =
        DetailExtractor::new(target, false, QuirkLog::default(), &mut scratch).expect("table valid");
    extractor.write(body.as_bytes()).expect("clean parse");
    extractor.finish().expect("no transform error").quirks.0
}

/// `Quirk::SituationDropped` fires exactly where the backend warns: a
/// glitched down (anything but the `-1` sentinel), an out-of-range
/// yardLine, or an unresolvable possession — while the ordinary
/// between-plays situation stays silent.
#[test]
fn situation_dropped_quirk_fires_where_the_backend_warns() {
    let silent = live_body(r#"{"down":-1,"distance":-1,"yardLine":-1}"#);
    assert_eq!(quirks_of(&silent, "401772599"), vec![]);

    for glitch in [
        r#"{"down":0,"distance":10,"yardLine":50,"possession":"12"}"#,
        r#"{"down":1,"distance":10,"yardLine":101,"possession":"12"}"#,
        r#"{"down":1,"distance":10,"yardLine":50,"possession":"999"}"#,
        r#"{"down":1,"distance":10,"yardLine":50}"#,
    ] {
        assert_eq!(
            quirks_of(&live_body(glitch), "401772599"),
            vec![Quirk::SituationDropped],
            "one warn expected for {glitch}"
        );
    }
}

/// Ruling 16: compare keys refuse to truncate. A team id + possession
/// pair beyond the compare-key bound would string-match in the backend's
/// unbounded compare; here both keys invalidate and the situation drops
/// (the safe direction) with the same warn-quirk — never a prefix match.
/// An over-bound detail target likewise matches nothing: Absent over a
/// clean board, not the wrong game.
#[test]
fn oversized_compare_keys_refuse_instead_of_prefix_matching() {
    let long = "9".repeat(30);
    let body = format!(
        r#"{{"events":[{{"id":"401772599","date":"2026-01-12T21:30Z","competitions":[{{
            "competitors":[
                {{"homeAway":"away","score":"10","team":{{"id":"2","abbreviation":"BUF","color":"00338d","alternateColor":"c60c30"}}}},
                {{"homeAway":"home","score":"10","team":{{"id":"{long}","abbreviation":"KC","color":"e31837","alternateColor":"ffb81c"}}}}
            ],
            "status":{{"type":{{"state":"in","description":"In Progress"}},"period":1,"displayClock":"10:00"}},
            "situation":{{"down":1,"distance":10,"yardLine":50,"possession":"{long}"}}
        }}]}}]}}"#
    );
    assert_eq!(quirks_of(&body, "401772599"), vec![Quirk::SituationDropped]);
    let (situation, _) = decode_live(&live_of(&body));
    assert!(situation.is_none(), "over-bound keys must not resolve a side");

    let clean = live_body(r#"{}"#);
    let (outcome, counts) = run_detail(&clean, &"4".repeat(30), false, usize::MAX);
    assert!(matches!(outcome, DetailOutcome::Absent), "{outcome:?}");
    assert_eq!(counts, Counts { ok: 1, failed: 0 });
}

/// Ruling 4: possession resolves at finalize from buffered ids, so a body
/// that emits `situation` before `competitors` produces identical bytes.
#[test]
fn possession_resolves_independent_of_field_order() {
    let normal = live_body(r#"{"down":3,"distance":1,"yardLine":99,"possession":"2","isRedZone":true}"#);
    let reordered = r#"{"events":[{"date":"2026-01-12T21:30Z","competitions":[{
            "situation":{"down":3,"distance":1,"yardLine":99,"possession":"2","isRedZone":true},
            "status":{"type":{"state":"in","description":"In Progress"},"period":1,"displayClock":"10:00"},
            "competitors":[
                {"homeAway":"away","score":"10","team":{"id":"2","abbreviation":"BUF","color":"00338d","alternateColor":"c60c30"}},
                {"homeAway":"home","score":"10","team":{"id":"12","abbreviation":"KC","color":"e31837","alternateColor":"ffb81c"}}
            ]
        }],"id":"401772599"}]}"#;
    let a = live_of(&normal);
    let b = live_of(reordered);
    assert_eq!(hex(&a), hex(&b), "field order changed the bytes");
    let (situation, _) = decode_live(&a);
    let s = situation.expect("goal-to-go is a valid snap");
    assert_eq!(s.possession, scoreboard_wire::Side::Away);
    assert!(s.red_zone);
}

// ---------------------------------------------------------- betting lines

/// ESPN's `odds[0]` shape, trimmed to what the table reads, plus an `open`
/// line that must be ignored.
fn odds_block(
    away_spread: &str,
    home_spread: &str,
    away_ml: &str,
    home_ml: &str,
) -> serde_json::Value {
    serde_json::json!([{
        "provider": {"id": "100", "name": "Draft Kings"},
        "details": "KC -7",
        "overUnder": 50.5,
        "pointSpread": {
            "away": {"open": {"line": "+6.5"}, "close": {"line": away_spread}},
            "home": {"open": {"line": "-6.5"}, "close": {"line": home_spread}}
        },
        "moneyline": {
            "away": {"open": {"odds": "+230"}, "close": {"odds": away_ml}},
            "home": {"open": {"odds": "-280"}, "close": {"odds": home_ml}}
        }
    }])
}

fn with_odds(name: &str, odds: serde_json::Value) -> String {
    let mut value: serde_json::Value = serde_json::from_str(&fixture_json(name)).unwrap();
    value["competitions"][0]["odds"] = odds;
    serde_json::to_string(&value).unwrap()
}

fn pregame_lines(event: &str, college: bool, chunk: usize) -> (Option<String>, Option<String>) {
    let extract = found(&wrap(event), &event_id(event), college, chunk);
    let bytes = encode(&extract.as_game());
    let wire::Game::Pregame(pregame) = wire::decode(&bytes).unwrap() else {
        panic!("pregame payload");
    };
    (
        pregame.away.line.map(str::to_string),
        pregame.home.line.map(str::to_string),
    )
}

#[test]
fn an_unranked_pregame_carries_the_betting_lines_at_every_chunk_size() {
    let event = with_odds("nfl/pregame", odds_block("+7", "-7", "+245", "-305"));
    for chunk in [usize::MAX, 1, 7, 64] {
        assert_eq!(
            pregame_lines(&event, false, chunk),
            (Some("+7  +245".into()), Some("-7  -305".into())),
            "chunk {chunk}"
        );
    }
    // They ride the rank-line flag bits every deployed device decodes.
    let extract = found(&wrap(&event), &event_id(&event), false, usize::MAX);
    assert_eq!(encode(&extract.as_game())[2], 0x0f);
}

#[test]
fn ranks_win_over_betting_lines() {
    let event = with_odds(
        "college-football/pregame_ranked",
        odds_block("+3.5", "-3.5", "+140", "-166"),
    );
    // A ranked home team: the rank and the other side's name, never one
    // rank and one betting line.
    assert_eq!(
        pregame_lines(&event, true, usize::MAX),
        (Some("MICHIGAN".into()), Some("#3 OHIO STATE".into()))
    );
    // The same game polled as NFL has no ranks, so the lines take over.
    assert_eq!(
        pregame_lines(&event, false, usize::MAX),
        (Some("+3.5  +140".into()), Some("-3.5  -166".into()))
    );
}

/// The rank block reads as a matchup: one ranked side names the other, two
/// ranked sides both show ranks, and an unranked side with no short name
/// to show stays empty rather than inventing one.
#[test]
fn one_ranked_side_names_the_other() {
    let event = fixture_json("college-football/pregame_ranked");
    let mutate = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut value: serde_json::Value = serde_json::from_str(&event).unwrap();
        edit(&mut value["competitions"][0]["competitors"][1]);
        serde_json::to_string(&value).unwrap()
    };

    // Both ranked: both ranks, no names.
    let both = mutate(&|away| away["curatedRank"]["current"] = serde_json::json!(12));
    assert_eq!(
        pregame_lines(&both, true, usize::MAX),
        (Some("#12 MICHIGAN".into()), Some("#3 OHIO STATE".into()))
    );

    // The unranked side carries no short name: nothing to show, so its line
    // stays empty and the betting lines still do not mix in.
    let nameless = mutate(&|away| {
        away["team"]
            .as_object_mut()
            .unwrap()
            .remove("shortDisplayName");
    });
    assert_eq!(
        pregame_lines(&nameless, true, usize::MAX),
        (None, Some("#3 OHIO STATE".into()))
    );

    // The name is upper-cased like a rank line's, and fed in one byte at a
    // time it comes out the same.
    assert_eq!(
        pregame_lines(&event, true, 1),
        (Some("MICHIGAN".into()), Some("#3 OHIO STATE".into()))
    );
}

#[test]
fn football_odds_anomalies_leave_the_lines_out_and_the_event_whole() {
    for odds in [
        odds_block("+7", "", "+245", "-305"),
        odds_block("+7", "-7 points", "+245", "-305"),
        serde_json::json!([{
            "pointSpread": {"away": {"close": {"line": 7}}, "home": {"close": {"line": -7}}}
        }]),
        serde_json::json!("odds"),
        serde_json::json!({}),
    ] {
        let event = with_odds("nfl/pregame", odds.clone());
        assert_eq!(
            pregame_lines(&event, false, usize::MAX),
            (None, None),
            "{odds}"
        );
    }
    // A moneyline on one side only: spreads alone.
    let event = with_odds("nfl/pregame", odds_block("+7", "-7", "+245", ""));
    assert_eq!(
        pregame_lines(&event, false, usize::MAX),
        (Some("+7".into()), Some("-7".into()))
    );
}
