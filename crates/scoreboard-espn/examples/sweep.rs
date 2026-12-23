//! Mass-validation sweep over collector-captured ESPN bodies (host tool).
//!
//! Reads NDJSON on stdin: {"sport","league","endpoint","body"} — raw bodies
//! exported from the NUC store, `sport`/`league` as the store keys them
//! ("basketball"/"mens-college-basketball") — and runs each through the real
//! extractors: a list pass on every scoreboard body (full rejection-parity
//! validation of every event), plus detail extraction + wire encode for every
//! event of a sampled subset and of every anomalous body. Soccer summaries go
//! through the commentary extractor. Panics are caught per body. Emits a JSON
//! stats report on stdout; progress on stderr.
//!
//! Basketball runs under its league's `Rules` (the NBA, NCAA men's). Its
//! detail pass also round-trips every view through the wire at every level
//! and names why each rejected event was rejected. Its live summaries go
//! through the summary extractor under a live context of the same league —
//! the pass depends on nothing else the scoreboard knows — and report the
//! quirks, the flash-eligible play by type, the boxscore's longest listing
//! (the athlete cap's high-water mark), the newest scoring play's shape and
//! the wire round trip of the combined view.
//!
//! Usage: sweep [detail-sample-every-N] < bodies.ndjson

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};

use scoreboard_espn::basketball::{Extract, Rules};
use scoreboard_espn::common::{Quirk, Quirks};
use scoreboard_espn::row::ListGame;
use scoreboard_espn::{basketball, football, mlb, soccer};

#[derive(Default)]
struct QuirkCount(BTreeMap<String, u64>);

impl Quirks for QuirkCount {
    fn quirk(&mut self, quirk: Quirk) {
        *self.0.entry(format!("{quirk:?}")).or_insert(0) += 1;
    }
}

#[derive(Default)]
struct Stats {
    bodies: u64,
    events_ok: u64,
    events_failed: u64,
    list_errors: BTreeMap<String, u64>,
    detail_runs: u64,
    detail_found: u64,
    detail_outcomes: BTreeMap<String, u64>,
    encoded: u64,
    encode_max: usize,
    summaries: u64,
    summary_some: u64,
    summary_none: u64,
    quirks: BTreeMap<String, u64>,
    panics: Vec<String>,
    basketball: Hoops,
}

/// What the basketball passes add to a league's stats.
#[derive(Default)]
struct Hoops {
    /// Why each rejected event was rejected (the first failing rule).
    rejected: BTreeMap<String, u64>,
    /// A view whose wire bytes did not decode back to it, at any level.
    round_trip_failures: u64,
    pregame_rank_lines: u64,
    pregame_betting_lines: u64,
    /// A team with no colour at all (both slots read black).
    colourless_teams: u64,
    /// The scoreboard's own flash (`lastPlay` eligible), by type.
    scoreboard_flash: BTreeMap<String, u64>,
    summary_states: BTreeMap<String, u64>,
    /// The live summary's newest eligible play, by type ("none" without).
    summary_flash: BTreeMap<String, u64>,
    /// The longest boxscore listing of any team block.
    athletes_max: usize,
    makes_max: usize,
    ledger_some: u64,
    /// The newest scoring play's type when it is a placeholder (91, 61).
    newest_placeholder: BTreeMap<String, u64>,
    newest_scorer_empty: u64,
    newest_scorer_team: u64,
    unknown_league: u64,
}

impl Hoops {
    fn report(&self) -> serde_json::Value {
        serde_json::json!({
            "rejected": self.rejected,
            "round_trip_failures": self.round_trip_failures,
            "pregame_rank_lines": self.pregame_rank_lines,
            "pregame_betting_lines": self.pregame_betting_lines,
            "colourless_teams": self.colourless_teams,
            "scoreboard_flash": self.scoreboard_flash,
            "summary_states": self.summary_states,
            "summary_flash": self.summary_flash,
            "athletes_max": self.athletes_max,
            "makes_max": self.makes_max,
            "ledger_some": self.ledger_some,
            "newest_placeholder": self.newest_placeholder,
            "newest_scorer_empty": self.newest_scorer_empty,
            "newest_scorer_team": self.newest_scorer_team,
            "unknown_league": self.unknown_league,
        })
    }
}

/// A basketball league's rules, by the store's league slug.
fn hoops_rules(league: &str) -> Option<Rules> {
    match league {
        "nba" => Some(Rules::NBA),
        "mens-college-basketball" => Some(Rules::MENS_COLLEGE),
        _ => None,
    }
}

/// A live extract of the league, from its corpus `in_progress` fixture: the
/// summary pass's context (state and rules) and the scoreboard half of the
/// combined view the sweep round-trips.
fn hoops_template(league: &str) -> Option<Extract> {
    let rules = hoops_rules(league)?;
    let path = format!(
        "{}/../../backend/testdata/basketball/{league}/in_progress.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let event = std::fs::read_to_string(&path).expect("corpus fixture");
    let id = serde_json::from_str::<serde_json::Value>(&event).expect("fixture")["id"]
        .as_str()
        .expect("id")
        .to_string();
    let body = format!("{{\"events\":[{event}]}}");
    let mut quirks = scoreboard_espn::common::IgnoreQuirks;
    let mut scratch = vec![0u8; SCRATCH];
    let extractor = basketball::Extractor::game_detail(&id, rules, &mut quirks);
    let mut matcher =
        scoreboard_espn::StreamMatcher::new(basketball::PATHS, extractor, &mut scratch).ok()?;
    matcher.write(body.as_bytes()).ok()?;
    match matcher.finish().ok()?.into_detail() {
        Some(basketball::DetailOutcome::Found(extract)) => Some(extract),
        _ => None,
    }
}

fn merge_quirks(stats: &mut Stats, q: QuirkCount) {
    for (k, v) in q.0 {
        *stats.quirks.entry(k).or_insert(0) += v;
    }
}

const SCRATCH: usize = 64 * 1024;

fn main() {
    let sample_every: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(25);
    let stdin = std::io::stdin();
    let mut per_league: BTreeMap<String, Stats> = BTreeMap::new();
    let mut templates: BTreeMap<String, Option<Extract>> = BTreeMap::new();
    let mut n = 0u64;

    for line in stdin.lock().lines() {
        let line = line.expect("stdin read");
        if line.trim().is_empty() {
            continue;
        }
        let rec: serde_json::Value = serde_json::from_str(&line).expect("NDJSON record");
        let sport = rec["sport"].as_str().expect("sport").to_string();
        let league = rec["league"].as_str().expect("league").to_string();
        let endpoint = rec["endpoint"].as_str().expect("endpoint").to_string();
        let body = rec["body"].as_str().expect("body").as_bytes().to_vec();
        let key = format!("{sport}/{league}/{endpoint}");
        let stats = per_league.entry(key.clone()).or_default();
        stats.bodies += 1;
        n += 1;
        let template = templates.entry(league.clone()).or_insert_with(|| {
            (sport == "basketball")
                .then(|| hoops_template(&league))
                .flatten()
        });

        let result = catch_unwind(AssertUnwindSafe(|| {
            process(
                &sport,
                &league,
                &endpoint,
                &body,
                stats,
                sample_every,
                template.as_ref(),
            )
        }));
        if result.is_err() {
            stats.panics.push(format!("body #{n} in {key}"));
        }
        if n.is_multiple_of(2000) {
            eprintln!("[sweep] {n} bodies…");
            std::io::stderr().flush().ok();
        }
    }

    let mut out = serde_json::Map::new();
    for (k, s) in &per_league {
        out.insert(
            k.clone(),
            serde_json::json!({
                "bodies": s.bodies,
                "events_ok": s.events_ok,
                "events_failed": s.events_failed,
                "list_errors": s.list_errors,
                "detail_runs": s.detail_runs,
                "detail_found": s.detail_found,
                "detail_outcomes": s.detail_outcomes,
                "encoded_payloads": s.encoded,
                "encode_max_bytes": s.encode_max,
                "summaries": s.summaries,
                "summary_some": s.summary_some,
                "summary_none": s.summary_none,
                "quirks": s.quirks,
                "panics": s.panics,
                "basketball": s.basketball.report(),
            }),
        );
    }
    println!("{}", serde_json::Value::Object(out));
}

fn event_ids(body: &[u8]) -> Vec<String> {
    // Id discovery via serde_json keeps the harness independent of the four
    // list-API shapes; the extractors still do all the validation.
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    v["events"]
        .as_array()
        .map(|events| {
            events
                .iter()
                .filter_map(|e| e["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn process(
    sport: &str,
    league: &str,
    endpoint: &str,
    body: &[u8],
    stats: &mut Stats,
    sample_every: u64,
    template: Option<&Extract>,
) {
    if sport == "basketball" && hoops_rules(league).is_none() {
        stats.basketball.unknown_league += 1;
        return;
    }
    if endpoint == "summary" && sport == "basketball" {
        if let Some(template) = template {
            hoops_summary(body, template, stats);
        }
        return;
    }
    if endpoint == "summary" {
        let mut scratch = vec![0u8; SCRATCH];
        let mut ex = soccer::SummaryExtractor::new(&mut scratch).expect("table");
        stats.summaries += 1;
        if ex.write(body).is_ok() {
            match ex.finish() {
                Ok(outcome) => {
                    if outcome.commentary.is_some() {
                        stats.summary_some += 1;
                    } else {
                        stats.summary_none += 1;
                    }
                }
                Err(_) => {
                    *stats.list_errors.entry("summary_error".into()).or_insert(0) += 1;
                }
            }
        } else {
            *stats
                .list_errors
                .entry("summary_stream".into())
                .or_insert(0) += 1;
        }
        return;
    }

    // List pass: full per-event validation, exact ok/failed counts.
    let (ok, failed) = list_pass(sport, league, body, stats);
    stats.events_ok += ok;
    stats.events_failed += failed;

    // Detail + encode: sampled, plus every anomalous body.
    let anomalous = failed > 0;
    if anomalous || stats.bodies.is_multiple_of(sample_every) {
        for id in event_ids(body) {
            stats.detail_runs += 1;
            detail_pass(sport, league, body, &id, stats);
        }
    }
}

fn list_pass(sport: &str, league: &str, body: &[u8], stats: &mut Stats) -> (u64, u64) {
    let mut quirks = QuirkCount::default();
    let mut scratch = vec![0u8; SCRATCH];
    let counts = match sport {
        "mlb" => {
            struct NoopSink;
            impl mlb::ListSink for NoopSink {
                fn entry(&mut self, _game: &ListGame) {}
            }
            let mut sink = NoopSink;
            let mut ex =
                mlb::ListExtractor::new(&mut sink, &mut quirks, &mut scratch).expect("table");
            match ex.write(body).and(Ok(())) {
                Ok(()) => match ex.finish() {
                    Ok(c) => Some((u64::from(c.ok), u64::from(c.failed))),
                    Err(e) => {
                        *stats.list_errors.entry(format!("mlb:{e:?}")).or_insert(0) += 1;
                        None
                    }
                },
                Err(e) => {
                    *stats
                        .list_errors
                        .entry(format!("mlb-stream:{e:?}"))
                        .or_insert(0) += 1;
                    None
                }
            }
        }
        "basketball" => {
            let rules = hoops_rules(league).expect("process screens the league");
            let mut on_game = |_game: &ListGame| {};
            let extractor = basketball::Extractor::games_list(rules, &mut on_game, &mut quirks);
            let mut matcher =
                scoreboard_espn::StreamMatcher::new(basketball::PATHS, extractor, &mut scratch)
                    .expect("table");
            match matcher.write(body) {
                Ok(()) => match matcher.finish() {
                    Ok(ex) => {
                        let s = ex.stats();
                        if s.events_malformed {
                            *stats
                                .list_errors
                                .entry("basketball:events_malformed".into())
                                .or_insert(0) += 1;
                        }
                        Some((u64::from(s.ok), u64::from(s.failed)))
                    }
                    Err(e) => {
                        *stats
                            .list_errors
                            .entry(format!("basketball-stream:{e:?}"))
                            .or_insert(0) += 1;
                        None
                    }
                },
                Err(e) => {
                    *stats
                        .list_errors
                        .entry(format!("basketball-stream:{e:?}"))
                        .or_insert(0) += 1;
                    None
                }
            }
        }
        "football" => {
            struct NoopEntries;
            impl football::ListEntries for NoopEntries {
                fn entry(&mut self, _game: &ListGame) {}
            }
            let mut ex =
                football::ListExtractor::new(NoopEntries, quirks, &mut scratch).expect("table");
            quirks = QuirkCount::default();
            match ex.write(body) {
                Ok(()) => match ex.finish() {
                    Ok(report) => {
                        merge_quirks(
                            stats,
                            report.quirks.0.into_iter().fold(
                                QuirkCount::default(),
                                |mut acc, (k, v)| {
                                    acc.0.insert(k, v);
                                    acc
                                },
                            ),
                        );
                        Some((report.counts.ok as u64, report.counts.failed as u64))
                    }
                    Err(e) => {
                        *stats
                            .list_errors
                            .entry(format!("football:{e:?}"))
                            .or_insert(0) += 1;
                        None
                    }
                },
                Err(e) => {
                    *stats
                        .list_errors
                        .entry(format!("football-stream:{e:?}"))
                        .or_insert(0) += 1;
                    None
                }
            }
        }
        "soccer" => {
            let mut ex = soccer::ListExtractor::new(&mut scratch).expect("table");
            match ex.write(body) {
                Ok(()) => match ex.finish() {
                    Ok(list) => Some((u64::from(list.ok), u64::from(list.failed))),
                    Err(e) => {
                        *stats
                            .list_errors
                            .entry(format!("soccer:{e:?}"))
                            .or_insert(0) += 1;
                        None
                    }
                },
                Err(e) => {
                    *stats
                        .list_errors
                        .entry(format!("soccer-stream:{e:?}"))
                        .or_insert(0) += 1;
                    None
                }
            }
        }
        other => panic!("unknown sport {other}"),
    };
    merge_quirks(stats, quirks);
    counts.unwrap_or((0, 0))
}

fn detail_pass(sport: &str, league: &str, body: &[u8], id: &str, stats: &mut Stats) {
    let mut quirks = QuirkCount::default();
    let mut scratch = vec![0u8; SCRATCH];
    let mut wire_buf = [0u8; 4096];
    let mut wire = scoreboard_wire::SliceSink::new(&mut wire_buf);
    let outcome_key: String = match sport {
        "mlb" => {
            let mut ex = mlb::DetailExtractor::new(id, &mut quirks, &mut scratch).expect("table");
            match ex
                .write(body)
                .map_err(|e| format!("{e:?}"))
                .and_then(|()| ex.finish().map_err(|e| format!("{e:?}")))
            {
                Ok((extract, _counts)) => {
                    scoreboard_wire::mlb::encode(&extract.as_game(), &mut wire).expect("encode");
                    "Found".into()
                }
                Err(e) => e,
            }
        }
        "basketball" => {
            let rules = hoops_rules(league).expect("process screens the league");
            let extractor = basketball::Extractor::game_detail(id, rules, &mut quirks);
            let mut matcher =
                scoreboard_espn::StreamMatcher::new(basketball::PATHS, extractor, &mut scratch)
                    .expect("table");
            match matcher
                .write(body)
                .map_err(|e| format!("{e:?}"))
                .and_then(|()| matcher.finish().map_err(|e| format!("{e:?}")))
            {
                Ok(ex) => match ex.into_detail() {
                    Some(basketball::DetailOutcome::Found(extract)) => {
                        let game = extract.as_game(None);
                        scoreboard_wire::basketball::encode(&game, &mut wire).expect("encode");
                        hoops_scoreboard_event(&game, body, id, stats);
                        "Found".into()
                    }
                    Some(basketball::DetailOutcome::NotFound) => {
                        let reason = event_of(body, id)
                            .map_or_else(|| "no such event".to_string(), |e| rejection(&e));
                        *stats.basketball.rejected.entry(reason).or_insert(0) += 1;
                        "NotFound".into()
                    }
                    Some(other) => format!("{other:?}").split('(').next().unwrap().to_string(),
                    None => "NoOutcome".into(),
                },
                Err(e) => e,
            }
        }
        "football" => {
            let is_college = league == "college-football";
            let mut ex =
                football::DetailExtractor::new(id, is_college, QuirkCount::default(), &mut scratch)
                    .expect("table");
            match ex
                .write(body)
                .map_err(|e| format!("{e:?}"))
                .and_then(|()| ex.finish().map_err(|e| format!("{e:?}")))
            {
                Ok(report) => {
                    merge_quirks(stats, report.quirks);
                    match report.outcome {
                        football::DetailOutcome::Found(extract) => {
                            scoreboard_wire::football::encode(&extract.as_game(), &mut wire)
                                .expect("encode");
                            "Found".into()
                        }
                        other => format!("{other:?}").split('(').next().unwrap().to_string(),
                    }
                }
                Err(e) => e,
            }
        }
        "soccer" => {
            let mut ex =
                soccer::GameExtractor::new(id, QuirkCount::default(), &mut scratch).expect("table");
            match ex
                .write(body)
                .map_err(|e| format!("{e:?}"))
                .and_then(|()| ex.finish().map_err(|e| format!("{e:?}")))
            {
                Ok(report) => {
                    merge_quirks(stats, report.quirks);
                    match report.outcome {
                        soccer::GameOutcome::Found(extract) => {
                            scoreboard_wire::soccer::encode(&extract.as_game(), &mut wire)
                                .expect("encode");
                            "Found".into()
                        }
                        other => format!("{other:?}").split('(').next().unwrap().to_string(),
                    }
                }
                Err(e) => e,
            }
        }
        other => panic!("unknown sport {other}"),
    };
    merge_quirks(stats, quirks);
    if !wire.is_empty() {
        stats.encoded += 1;
        stats.encode_max = stats.encode_max.max(wire.len());
        stats.detail_found += 1;
    }
    let _ = &wire;
    let short = outcome_key.chars().take(60).collect::<String>();
    *stats.detail_outcomes.entry(short).or_insert(0) += 1;
    stats.detail_runs += 0;
}

/// The bytes decode back to the view exactly.
fn round_trips(game: &scoreboard_wire::basketball::Game<'_>) -> bool {
    let mut buf = [0u8; 4096];
    let mut sink = scoreboard_wire::SliceSink::new(&mut buf);
    if scoreboard_wire::basketball::encode(game, &mut sink).is_err() {
        return false;
    }
    matches!(scoreboard_wire::basketball::decode(sink.written()), Ok(decoded) if &decoded == game)
}

/// One found scoreboard event: the wire round trip, the pregame's team
/// lines, colourless teams, the scoreboard's own flash by type.
fn hoops_scoreboard_event(
    game: &scoreboard_wire::basketball::Game<'_>,
    body: &[u8],
    id: &str,
    stats: &mut Stats,
) {
    use scoreboard_wire::basketball::Game;
    let hoops = &mut stats.basketball;
    if !round_trips(game) {
        hoops.round_trip_failures += 1;
    }
    let colourless = |c: scoreboard_wire::TeamColors| c.primary == 0 && c.alternate == 0;
    let teams = match game {
        Game::Pregame(p) => {
            for line in [p.away.line, p.home.line].into_iter().flatten() {
                if line.starts_with('#') || !line.starts_with(['+', '-']) {
                    hoops.pregame_rank_lines += 1;
                } else {
                    hoops.pregame_betting_lines += 1;
                }
            }
            [p.away.colors, p.home.colors]
        }
        Game::Live(l) => {
            if l.last_play.is_some() {
                let kind = event_of(body, id)
                    .and_then(|e| {
                        e["competitions"][0]["situation"]["lastPlay"]["type"]["id"]
                            .as_str()
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "?".into());
                *hoops.scoreboard_flash.entry(kind).or_insert(0) += 1;
            }
            [l.away.colors, l.home.colors]
        }
        Game::Final(f) => [f.away.colors, f.home.colors],
    };
    hoops.colourless_teams += teams.into_iter().filter(|c| colourless(*c)).count() as u64;
}

fn event_of(body: &[u8], id: &str) -> Option<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    v["events"]
        .as_array()?
        .iter()
        .find(|e| e["id"].as_str() == Some(id))
        .cloned()
}

/// The first rule of the deserialize tier (`basketball::deserializes`) an
/// event breaks, named for the report.
fn rejection(e: &serde_json::Value) -> String {
    let is_str = |v: &serde_json::Value| v.is_string();
    let str_or_null = |v: &serde_json::Value| v.is_string() || v.is_null();
    if !is_str(&e["id"]) {
        return "id".into();
    }
    if !is_str(&e["date"]) {
        return "date".into();
    }
    let Some(competitions) = e["competitions"].as_array() else {
        return "competitions".into();
    };
    let Some(c) = competitions.first() else {
        return "unknown (no competition)".into();
    };
    let state = c["status"]["type"]["state"].as_str();
    if !matches!(state, Some("pre" | "in" | "post")) {
        return format!("status.type.state {:?}", c["status"]["type"]["state"]);
    }
    if !c["status"]["period"].is_u64() {
        return "status.period".into();
    }
    if !is_str(&c["status"]["displayClock"]) {
        return "status.displayClock".into();
    }
    let venue = &c["venue"];
    if !venue.is_null() && !is_str(&venue["fullName"]) {
        return "venue.fullName".into();
    }
    if state == Some("pre") && venue.is_null() {
        return "pregame without venue".into();
    }
    if state == Some("in") && c["situation"].is_null() {
        return "live without situation".into();
    }
    let last_play = &c["situation"]["lastPlay"];
    if !last_play.is_null() && !(is_str(&last_play["id"]) && is_str(&last_play["text"])) {
        return "lastPlay without id/text".into();
    }
    let Some(competitors) = c["competitors"].as_array() else {
        return "competitors".into();
    };
    if competitors.len() != 2 {
        return format!("{} competitors", competitors.len());
    }
    for k in competitors {
        let team = &k["team"];
        if !matches!(k["homeAway"].as_str(), Some("home" | "away")) {
            return "homeAway".into();
        }
        if !is_str(&k["score"]) {
            return "score".into();
        }
        if !is_str(&team["id"]) {
            return "team.id".into();
        }
        if !is_str(&team["abbreviation"]) {
            return "team.abbreviation".into();
        }
        for key in ["color", "alternateColor", "shortDisplayName"] {
            if !str_or_null(&team[key]) {
                return format!("team.{key} type");
            }
        }
        if let Some(records) = k["records"].as_array() {
            if records
                .iter()
                .any(|r| !is_str(&r["type"]) || !is_str(&r["summary"]))
            {
                return "records entry".into();
            }
        } else if !k["records"].is_null() {
            return "records".into();
        }
        if let Some(lines) = k["linescores"].as_array() {
            if lines
                .iter()
                .any(|l| !l["value"].is_number() || !l["period"].is_u64())
            {
                return "linescores entry".into();
            }
        } else if !k["linescores"].is_null() {
            return "linescores".into();
        }
    }
    "unknown".into()
}

/// One summary body: live ones through the summary extractor under the
/// league's live context, the rest only counted.
fn hoops_summary(body: &[u8], template: &Extract, stats: &mut Stats) {
    let parsed: Option<serde_json::Value> = serde_json::from_slice(body).ok();
    let state = parsed
        .as_ref()
        .and_then(|v| v["header"]["competitions"][0]["status"]["type"]["state"].as_str())
        .unwrap_or("?")
        .to_string();
    *stats
        .basketball
        .summary_states
        .entry(state.clone())
        .or_insert(0) += 1;
    stats.summaries += 1;
    let Some(parsed) = parsed else {
        *stats.list_errors.entry("summary_json".into()).or_insert(0) += 1;
        return;
    };
    if state != "in" {
        return;
    }

    let mut scratch = vec![0u8; SCRATCH];
    let report = basketball::SummaryExtractor::new(
        template.summary_context(),
        QuirkCount::default(),
        &mut scratch,
    )
    .expect("table")
    .write_all_then_finish(body);
    let Ok(report) = report else {
        *stats
            .list_errors
            .entry("summary_stream".into())
            .or_insert(0) += 1;
        return;
    };
    merge_quirks(stats, report.quirks);
    let summary = report.summary;
    stats.summary_some += 1;

    let plays = parsed["plays"].as_array().cloned().unwrap_or_default();
    let type_of = |id: &str| {
        plays
            .iter()
            .find(|p| p["id"].as_str() == Some(id))
            .and_then(|p| p["type"]["id"].as_str())
            .unwrap_or("?")
            .to_string()
    };
    let hoops = &mut stats.basketball;
    let flash = summary
        .last_play
        .as_ref()
        .map_or_else(|| "none".to_string(), |p| type_of(p.id.as_str()));
    *hoops.summary_flash.entry(flash).or_insert(0) += 1;
    hoops.makes_max = hoops.makes_max.max(summary.makes.len());
    if summary.ledger.is_some() {
        hoops.ledger_some += 1;
    }
    for block in parsed["boxscore"]["players"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let rows = block["statistics"][0]["athletes"]
            .as_array()
            .map_or(0, Vec::len);
        hoops.athletes_max = hoops.athletes_max.max(rows);
    }
    if let Some(score) = &summary.newest_score {
        match score.scorer.as_str() {
            "" => hoops.newest_scorer_empty += 1,
            "TEAM" => hoops.newest_scorer_team += 1,
            _ => {}
        }
        let newest = plays
            .iter()
            .rev()
            .find(|p| p["scoringPlay"] == true && p["team"]["id"].is_string());
        if let Some(kind) = newest.and_then(|p| p["type"]["id"].as_str()) {
            if matches!(kind, "91" | "61") {
                *hoops
                    .newest_placeholder
                    .entry(kind.to_string())
                    .or_insert(0) += 1;
            }
        }
    }
    if !round_trips(&template.as_game(Some(&summary))) {
        hoops.round_trip_failures += 1;
    }
}

/// Feed a whole body and finish, the two fallible steps as one.
trait FeedAll<Q> {
    fn write_all_then_finish(
        self,
        body: &[u8],
    ) -> Result<basketball::SummaryReport<Q>, scoreboard_espn::Error>;
}

impl<Q: Quirks> FeedAll<Q> for basketball::SummaryExtractor<'_, Q> {
    fn write_all_then_finish(
        mut self,
        body: &[u8],
    ) -> Result<basketball::SummaryReport<Q>, scoreboard_espn::Error> {
        self.write(body)?;
        self.finish()
    }
}
