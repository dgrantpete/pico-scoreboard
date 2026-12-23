//! The bridge from the owned domain model (which also serializes to JSON) to
//! the borrowed views [`scoreboard_wire`] encodes. Each sport's half lives in
//! its own module; this is what they share, plus the games list, whose payload
//! is sport-agnostic.

use scoreboard_wire as wire;

use crate::shared::game::{
    GameListEntry, GameState, InningArrow, LastPlay, LivePhase, Record, Side,
};
use crate::shared::team::{TeamColors, TeamState};

/// Encode into a fresh `Vec`, which cannot fill — the encoder's buffer-full
/// error only exists for the firmware's fixed-size sinks.
pub(crate) fn encoded(
    capacity: usize,
    write: impl FnOnce(&mut Vec<u8>) -> Result<(), wire::BufferFull>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(capacity);
    write(&mut out).expect("a Vec sink never fills");
    out
}

/// Clip a line score to what the wire's `u8` length prefix can describe. The
/// cap is unreachable for a real game, so crossing it is worth a log line.
pub(crate) fn line_score(line: &[u8]) -> &[u8] {
    if line.len() > wire::MAX_LINE_SCORE {
        tracing::warn!(len = line.len(), "line score exceeds wire cap; truncating");
        &line[..wire::MAX_LINE_SCORE]
    } else {
        line
    }
}

impl From<&TeamColors> for wire::TeamColors {
    fn from(colors: &TeamColors) -> Self {
        Self {
            primary: colors.primary,
            alternate: colors.alternate,
        }
    }
}

impl<'a> From<&'a TeamState> for wire::TeamState<'a> {
    fn from(team: &'a TeamState) -> Self {
        Self {
            abbreviation: &team.abbreviation,
            score: wire::saturate_score(team.score),
            colors: (&team.colors).into(),
        }
    }
}

impl From<&Record> for wire::Record {
    fn from(record: &Record) -> Self {
        Self {
            wins: record.wins,
            losses: record.losses,
        }
    }
}

impl<'a> From<&'a LastPlay> for wire::LastPlay<'a> {
    fn from(play: &'a LastPlay) -> Self {
        Self {
            id: &play.id,
            text: &play.text,
        }
    }
}

impl From<LivePhase> for wire::LivePhase {
    fn from(phase: LivePhase) -> Self {
        match phase {
            LivePhase::InProgress => wire::LivePhase::InProgress,
            LivePhase::Halftime => wire::LivePhase::Halftime,
            LivePhase::EndOfPeriod => wire::LivePhase::EndOfPeriod,
        }
    }
}

impl From<Side> for wire::Side {
    fn from(side: Side) -> Self {
        match side {
            Side::Away => wire::Side::Away,
            Side::Home => wire::Side::Home,
        }
    }
}

impl From<GameState> for wire::GameState {
    fn from(state: GameState) -> Self {
        match state {
            GameState::Pregame => wire::GameState::Pregame,
            GameState::Live => wire::GameState::Live,
            GameState::Final => wire::GameState::Final,
        }
    }
}

/// Encode the games list, version 2: what every fielded unit reads, an id and
/// a state a game. Entries past the wire's `u8` count are dropped by the
/// encoder — unreachable for any real slate, but never silently.
pub(crate) fn encode_game_list(entries: &[GameListEntry]) -> Vec<u8> {
    if entries.len() > wire::MAX_GAMES {
        tracing::warn!(
            count = entries.len(),
            "game list exceeds wire cap; truncating to {}",
            wire::MAX_GAMES
        );
    }
    let entries: Vec<wire::list::Entry<'_>> = entries
        .iter()
        .map(|entry| wire::list::Entry {
            state: entry.state.into(),
            id: &entry.id,
        })
        .collect();
    encoded(2 + entries.len() * 13, |out| {
        wire::list::encode(&entries, out)
    })
}

/// The most games of one league that are sent with a row.
pub const MAX_LIST_ROWS: usize = 48;

/// The largest version-3 list body a unit can receive: its 4,096-byte response
/// buffer less the 512 bytes it allows for the header block
/// (`RESPONSE_BYTES`, `MAX_HEADER_BLOCK` in `scoreboard-model`'s `poll.rs`).
pub const MAX_LIST_BODY_BYTES: usize = 3584;

impl From<InningArrow> for wire::games::InningArrow {
    fn from(arrow: InningArrow) -> Self {
        match arrow {
            InningArrow::Up => wire::games::InningArrow::Up,
            InningArrow::Down => wire::games::InningArrow::Down,
        }
    }
}

impl<'a> From<&'a GameListEntry> for wire::games::Game<'a> {
    fn from(entry: &'a GameListEntry) -> Self {
        Self {
            state: entry.state.into(),
            id: &entry.id,
            stopped: entry.stopped,
            arrow: entry.arrow.map(Into::into),
            called_off: entry.called_off,
            row: entry.row.as_ref().map(|row| wire::games::Row {
                away: (&row.away).into(),
                home: (&row.home).into(),
                start: row.start_time,
                status: &row.status,
            }),
        }
    }
}

/// Encode the games list, version 3, cut to what a unit can take. No handler
/// serves it: fielded firmware reads version 2 and refuses this one.
///
/// Games in play matter most, then those still to start, then finished ones,
/// feed order within each. From the far end of that priority the rows past
/// [`MAX_LIST_ROWS`] go first, then rows until the body fits
/// [`MAX_LIST_BODY_BYTES`], then whole games. What is left stays in feed
/// order, and anything dropped is logged.
pub fn encode_game_list_v3(entries: &[GameListEntry]) -> Vec<u8> {
    let mut games: Vec<Option<wire::games::Game<'_>>> =
        entries.iter().map(|entry| Some(entry.into())).collect();

    // Most important first; the sort is stable, so feed order decides ties.
    let mut priority: Vec<usize> = (0..entries.len()).collect();
    priority.sort_by_key(|&index| match entries[index].state {
        GameState::Live => 0,
        GameState::Pregame => 1,
        GameState::Final => 2,
    });

    // Past the `u8` count the encoder would drop the feed's last games,
    // whatever their state.
    for &index in priority.iter().skip(wire::MAX_GAMES) {
        games[index] = None;
    }
    priority.truncate(wire::MAX_GAMES);

    let mut with_rows: Vec<usize> = priority
        .iter()
        .copied()
        .filter(|&index| entries[index].row.is_some())
        .collect();
    let drop_row = |games: &mut Vec<Option<wire::games::Game<'_>>>, index: usize| {
        if let Some(game) = &mut games[index] {
            game.row = None;
        }
    };
    for &index in with_rows.iter().skip(MAX_LIST_ROWS) {
        drop_row(&mut games, index);
    }
    with_rows.truncate(MAX_LIST_ROWS);

    // Measured by encoding, so the limit cannot disagree with the layout. The
    // loop only turns on a slate far past any real one.
    let body = loop {
        let kept: Vec<wire::games::Game<'_>> = games.iter().flatten().copied().collect();
        let body = encoded(MAX_LIST_BODY_BYTES, |out| wire::games::encode(&kept, out));
        if body.len() <= MAX_LIST_BODY_BYTES {
            break body;
        }
        if let Some(index) = with_rows.pop() {
            drop_row(&mut games, index);
        } else if let Some(index) = priority.pop() {
            games[index] = None;
        } else {
            // An empty list is two bytes, so this is never reached.
            break body;
        }
    };

    let rows_built = entries.iter().filter(|entry| entry.row.is_some()).count();
    let rows_sent = games.iter().flatten().filter(|g| g.row.is_some()).count();
    let games_sent = games.iter().flatten().count();
    if rows_sent < rows_built || games_sent < entries.len() {
        tracing::warn!(
            games = entries.len(),
            games_sent,
            rows = rows_built,
            rows_sent,
            "games list does not fit a unit; dropped from the least urgent end"
        );
    }
    body
}
