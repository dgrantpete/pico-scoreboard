//! The games list as the backend builds it: what the packed version-2 list
//! must not notice, what the version-3 list drops when a slate is too long,
//! and what changes each representation's ETag.

use axum::body::to_bytes;
use axum::http::{StatusCode, header};
use scoreboard_wire::{self as wire, games};

use crate::shared::etag::{games_response, list_body_etag};
use crate::shared::game::{GameListEntry, GameRow, GameState, InningArrow};
use crate::shared::team::{TeamColors, TeamState};
use crate::shared::wire::{
    MAX_LIST_BODY_BYTES, MAX_LIST_ROWS, encode_game_list, encode_game_list_v3,
};
use crate::wire_corpus::game_lists;

fn team(abbreviation: &str, score: u32) -> TeamState {
    TeamState {
        abbreviation: abbreviation.to_owned(),
        score,
        colors: TeamColors {
            primary: 0x0011_2233,
            alternate: 0x0044_5566,
        },
    }
}

fn game(id: usize, state: GameState) -> GameListEntry {
    GameListEntry {
        id: format!("{id:09}"),
        state,
        stopped: false,
        arrow: None,
        called_off: false,
        row: Some(GameRow {
            away: team("DEN", 108),
            home: team("IND", 99),
            start_time: 1_783_463_700,
            status: "Q4".to_owned(),
        }),
    }
}

/// `count` games in feed order, their states cycling so that no state's games
/// are together.
fn slate(count: usize) -> Vec<GameListEntry> {
    (0..count)
        .map(|id| {
            let state = [GameState::Final, GameState::Pregame, GameState::Live][id % 3];
            game(id, state)
        })
        .collect()
}

fn decoded(bytes: &[u8]) -> Vec<games::Game<'_>> {
    games::decode(bytes)
        .and_then(Iterator::collect)
        .expect("a valid version-3 list")
}

fn with_state(games: &[games::Game<'_>], state: GameState) -> (usize, usize) {
    let state = wire::GameState::from(state);
    let of_state = games.iter().filter(|game| game.state == state);
    let rows = of_state.clone().filter(|game| game.row.is_some()).count();
    (of_state.count(), rows)
}

fn assert_feed_order(games: &[games::Game<'_>]) {
    assert!(
        games.windows(2).all(|pair| pair[0].id < pair[1].id),
        "feed order kept"
    );
}

// ------------------------------------------------- version 2 is untouched

/// The list a fielded unit reads holds ids and states and nothing of the row.
#[tokio::test]
async fn the_packed_list_and_its_tag_ignore_the_row() {
    for (league, entries) in game_lists() {
        let bare: Vec<GameListEntry> = entries
            .iter()
            .map(|entry| GameListEntry {
                id: entry.id.clone(),
                state: entry.state,
                stopped: false,
                arrow: None,
                called_off: false,
                row: None,
            })
            .collect();
        let body = encode_game_list(&entries);
        assert_eq!(body, encode_game_list(&bare), "{league}");
        assert_eq!(body[0], wire::WIRE_VERSION, "{league}");

        let full = games_response(entries, None, true);
        let bare = games_response(bare, None, true);
        assert_eq!(full.headers(), bare.headers(), "{league}");
        let sent = to_bytes(full.into_body(), usize::MAX).await.unwrap();
        assert_eq!(sent, body, "{league}");
    }
}

// ------------------------------------------------------------ the JSON form

#[tokio::test]
async fn the_json_list_carries_the_row_under_a_tag_of_its_own() {
    let mut live = game(1, GameState::Live);
    live.arrow = Some(InningArrow::Up);
    let mut bare = game(2, GameState::Final);
    bare.row = None;
    let list = vec![live, bare];

    let response = games_response(list.clone(), None, false);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/json",
        "the media type"
    );
    let tag = response.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let colors = serde_json::json!({"primary": 0x0011_2233, "alternate": 0x0044_5566});
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        serde_json::json!([
            {
                "id": "000000001",
                "state": "live",
                "stopped": false,
                "arrow": "up",
                "called_off": false,
                "row": {
                    "away": {"abbreviation": "DEN", "score": 108, "colors": colors},
                    "home": {"abbreviation": "IND", "score": 99, "colors": colors},
                    "start_time": 1_783_463_700,
                    "status": "Q4",
                },
            },
            {
                "id": "000000002",
                "state": "final",
                "stopped": false,
                "arrow": null,
                "called_off": false,
                "row": null,
            },
        ])
    );

    let again = games_response(list.clone(), Some(&tag), false);
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
    // The packed list does not change with a score; the JSON one does.
    let mut scored = list.clone();
    scored[0].row.as_mut().unwrap().home.score += 2;
    let packed = games_response(list, None, true);
    let packed_tag = packed.headers()[header::ETAG].to_str().unwrap();
    assert_eq!(
        games_response(scored.clone(), Some(packed_tag), true).status(),
        StatusCode::NOT_MODIFIED
    );
    assert_eq!(
        games_response(scored, Some(&tag), false).status(),
        StatusCode::OK
    );
}

// ------------------------------------------------------- the version-3 caps

#[test]
fn a_slate_within_the_caps_keeps_every_row() {
    let slate = slate(MAX_LIST_ROWS);
    let bytes = encode_game_list_v3(&slate);
    let expected: Vec<games::Game<'_>> = slate.iter().map(Into::into).collect();
    assert_eq!(decoded(&bytes), expected);
}

/// Every game of a 70-game slate is listed, and the rows go to the games in
/// play, then to those still to start.
#[test]
fn past_the_row_cap_finished_games_lose_theirs_first() {
    let slate = slate(70);
    let bytes = encode_game_list_v3(&slate);
    let games = decoded(&bytes);
    assert!(bytes.len() <= MAX_LIST_BODY_BYTES);
    assert_eq!(games.len(), 70);
    assert_feed_order(&games);
    assert_eq!(with_state(&games, GameState::Live), (23, 23));
    assert_eq!(with_state(&games, GameState::Pregame), (23, 23));
    assert_eq!(with_state(&games, GameState::Final), (24, 2));
    // Within a group the feed's first games keep theirs.
    let finals: Vec<bool> = games
        .iter()
        .filter(|game| game.state == wire::GameState::Final)
        .map(|game| game.row.is_some())
        .collect();
    assert_eq!(finals[..3], [true, true, false]);
}

/// 255 games are 3,062 bytes before a single row, so the byte limit cuts the
/// rows well under their cap and no game is lost.
#[test]
fn past_the_byte_limit_rows_go_before_games() {
    let bytes = encode_game_list_v3(&slate(255));
    let games = decoded(&bytes);
    assert!(bytes.len() <= MAX_LIST_BODY_BYTES);
    assert_eq!(games.len(), 255);
    assert_feed_order(&games);
    let (_, live_rows) = with_state(&games, GameState::Live);
    assert!((1..MAX_LIST_ROWS).contains(&live_rows), "{live_rows}");
    assert_eq!(with_state(&games, GameState::Pregame), (85, 0));
    assert_eq!(with_state(&games, GameState::Final), (85, 0));

    // Not one row more would have fitted.
    let row_bytes = 24 + 4 + 4 + 3;
    assert!(bytes.len() + row_bytes > MAX_LIST_BODY_BYTES);
}

/// Ids long enough that the games alone overflow: finished games go first.
#[test]
fn when_no_row_fits_whole_games_go() {
    let mut slate = slate(255);
    for entry in &mut slate {
        entry.id = format!("{:0>30}", entry.id);
    }
    let bytes = encode_game_list_v3(&slate);
    let games = decoded(&bytes);
    assert!(bytes.len() <= MAX_LIST_BODY_BYTES);
    assert_feed_order(&games);
    assert!(games.iter().all(|game| game.row.is_none()));
    assert_eq!(with_state(&games, GameState::Live).0, 85);
    assert_eq!(with_state(&games, GameState::Final).0, 0);
}

#[test]
fn past_the_count_byte_the_least_urgent_games_go() {
    let mut slate = slate(300);
    // Feed order puts every game in play last, where a cut in feed order
    // would lose it.
    slate.sort_by_key(|entry| entry.state != GameState::Final);
    for (id, entry) in slate.iter_mut().enumerate() {
        entry.id = format!("{id:09}");
    }
    let bytes = encode_game_list_v3(&slate);
    let games = decoded(&bytes);
    assert_eq!(games.len(), wire::MAX_GAMES);
    assert_feed_order(&games);
    assert_eq!(with_state(&games, GameState::Live).0, 100);
    assert_eq!(with_state(&games, GameState::Pregame).0, 100);
}

/// The widest rows the format allows, at the row cap, with room for ten more
/// games: the plan's worst case.
#[test]
fn the_row_cap_of_worst_rows_fits() {
    let mut slate: Vec<GameListEntry> = (0..58).map(|id| game(id, GameState::Live)).collect();
    for entry in &mut slate {
        let row = entry.row.as_mut().unwrap();
        row.away.abbreviation = "ABCDEFGH".to_owned();
        row.home.abbreviation = "ABCDEFGH".to_owned();
        row.status = "F/2OT".to_owned();
    }
    let bytes = encode_game_list_v3(&slate);
    let games = decoded(&bytes);
    assert_eq!(games.len(), 58);
    assert_eq!(with_state(&games, GameState::Live), (58, MAX_LIST_ROWS));
}

// ------------------------------------------------------ the version-3 ETag

#[test]
fn every_row_field_changes_the_version_3_tag() {
    type Change = fn(&mut GameListEntry);
    fn row(entry: &mut GameListEntry) -> &mut GameRow {
        entry.row.as_mut().unwrap()
    }
    let changes: &[(&str, Change)] = &[
        ("id", |e| e.id = "401000009".to_owned()),
        ("state", |e| e.state = GameState::Final),
        ("stopped", |e| e.stopped = true),
        ("arrow up", |e| e.arrow = Some(InningArrow::Up)),
        ("arrow down", |e| e.arrow = Some(InningArrow::Down)),
        ("called off", |e| e.called_off = true),
        ("no row", |e| e.row = None),
        ("away score", |e| row(e).away.score += 1),
        ("home score", |e| row(e).home.score += 1),
        ("away abbreviation", |e| {
            row(e).away.abbreviation = "NY".to_owned();
        }),
        ("home abbreviation", |e| {
            row(e).home.abbreviation = "NY".to_owned();
        }),
        ("away primary", |e| row(e).away.colors.primary = 1),
        ("away alternate", |e| row(e).away.colors.alternate = 1),
        ("home primary", |e| row(e).home.colors.primary = 1),
        ("home alternate", |e| row(e).home.colors.alternate = 1),
        ("start", |e| row(e).start_time += 60),
        ("status", |e| row(e).status = "OT".to_owned()),
    ];
    let tag =
        |entry: &GameListEntry| list_body_etag(&encode_game_list_v3(std::slice::from_ref(entry)));
    let before = game(1, GameState::Live);
    let mut seen = vec![tag(&before)];
    for (what, change) in changes {
        let mut after = before.clone();
        change(&mut after);
        let after = tag(&after);
        assert!(!seen.contains(&after), "{what} does not change the tag");
        seen.push(after);
    }
}

/// Were they equal, old firmware asking about an empty league would be told
/// nothing had changed, and never learn that it cannot read the new list.
#[tokio::test]
async fn an_empty_list_has_a_different_tag_in_each_version() {
    let v3 = list_body_etag(&encode_game_list_v3(&[]));
    assert_eq!(v3.len(), 16);
    let v2 = games_response(Vec::new(), None, true);
    assert_ne!(v2.headers()[header::ETAG], format!("\"{v3}\"").as_str());
}

// ------------------------------------------------------ the abbreviation cut

#[test]
fn an_over_long_abbreviation_is_cut_to_what_a_row_carries() {
    let event = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/football/nfl/pregame.json"
    ))
    .unwrap();
    let mut event: serde_json::Value = serde_json::from_str(&event).unwrap();
    // Eight bytes end inside the second accented letter, which goes whole.
    event["competitions"][0]["competitors"][0]["team"]["abbreviation"] = "KANSÉSÉTY".into();
    let body = serde_json::json!({ "events": [event] }).to_string();
    let entries = crate::football::adapter::list_entries(body.as_bytes(), "test://sb").unwrap();
    let row = entries[0].row.as_ref().unwrap();
    assert_eq!(row.home.abbreviation, "KANSÉS");
    assert_eq!(row.away.abbreviation, "BUF");
}
