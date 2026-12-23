//! Games lists as the backend sends them, for the tests that put them through
//! the decoder and into a slate.

// Each test binary compiles this file and uses its own half of it.
#![allow(dead_code)]

use scoreboard_model::{LeagueId, Slate, Sport, WireFeed};
use scoreboard_wire::games::{self, Game, Row};
use scoreboard_wire::{DecodeError, GameState, SliceSink, TeamColors, TeamState, list};

pub fn sources() -> Vec<LeagueId> {
    vec![
        LeagueId::from_slug(Sport::Mlb, "mlb"),
        LeagueId::from_slug(Sport::Basketball, "nba"),
        LeagueId::from_slug(Sport::Soccer, "usa.1"),
    ]
}

pub fn slate() -> Slate {
    let mut slate = Slate::new();
    slate.set_sources(&sources());
    slate
}

/// A game whose list sends no row for it.
pub fn rowless(state: GameState, id: &str) -> Game<'_> {
    Game {
        state,
        id,
        stopped: false,
        arrow: None,
        called_off: false,
        row: None,
    }
}

/// A game with a row: these teams, and this away score to tell one from
/// another by.
pub fn game<'a>(
    state: GameState,
    id: &'a str,
    (away, home): (&'a str, &'a str),
    score: u16,
) -> Game<'a> {
    let team = |abbreviation, score| TeamState {
        abbreviation,
        score,
        colors: TeamColors {
            primary: 0x00FF_8000,
            alternate: 0,
        },
    };
    Game {
        row: Some(Row {
            away: team(away, score),
            home: team(home, 0),
            start: 1_700_000_000,
            status: "Q1",
        }),
        ..rowless(state, id)
    }
}

pub fn version_3(games: &[Game<'_>]) -> Vec<u8> {
    let mut buffer = vec![0; 32 * 1024];
    let mut sink = SliceSink::new(&mut buffer);
    games::encode(games, &mut sink).unwrap();
    let written = sink.written().len();
    buffer.truncate(written);
    buffer
}

pub fn version_2(games: &[(GameState, &str)]) -> Vec<u8> {
    let entries: Vec<list::Entry<'_>> = games
        .iter()
        .map(|&(state, id)| list::Entry { state, id })
        .collect();
    let mut buffer = vec![0; 32 * 1024];
    let mut sink = SliceSink::new(&mut buffer);
    list::encode(&entries, &mut sink).unwrap();
    let written = sink.written().len();
    buffer.truncate(written);
    buffer
}

/// One league's 200, as the poll loop takes it in. Returns how many games were
/// refused.
pub fn receive(slate: &mut Slate, source: u8, body: &[u8]) -> Result<u8, DecodeError> {
    let mut update = slate.update_source(source);
    WireFeed.list(body, &mut update)?;
    Ok(update.refused())
}

pub fn refresh(slate: &mut Slate, source: u8, games: &[Game<'_>]) {
    receive(slate, source, &version_3(games)).unwrap();
}

/// Every game in the order a knob walks them.
pub fn order(slate: &Slate) -> Vec<String> {
    (0..slate.games())
        .map(|position| slate.at(position as u8).unwrap().id.to_string())
        .collect()
}

/// The away score of each game's row in the same order, `None` without one.
pub fn scores(slate: &Slate) -> Vec<Option<u16>> {
    (0..slate.games())
        .map(|position| {
            let entry = slate.at(position as u8).unwrap();
            entry.row.map(|row| row.scores[0])
        })
        .collect()
}

/// Pin the board to the game so many places on, wrapping at either end: what
/// choosing it from the list does to a slate.
pub fn pin_on(slate: &mut Slate, places: i32) {
    let place = (i32::from(slate.position()) + places).rem_euclid(slate.games() as i32);
    let game = slate.at(place as u8).unwrap();
    let (source, id) = (game.source, game.id.to_string());
    assert!(slate.pin_to(source, &id));
}
