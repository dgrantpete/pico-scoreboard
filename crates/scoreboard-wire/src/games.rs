//! The games list (`GET /{sport}/{league}/games`): each game with what one row
//! of an on-screen list shows. Identical for every sport.
//!
//! `u8 version = 3` ([`LIST_VERSION`]), `u8 count`, then per game, in backend
//! (feed) order:
//!
//! | type      | field                                                    |
//! |-----------|----------------------------------------------------------|
//! | u8        | state ([`GameState`]: 0=pregame, 1=live, 2=final)        |
//! | u8        | flags (see below)                                        |
//! | string    | id                                                       |
//! | 24 bytes  | the row's fixed section, **iff** flags bit1              |
//! | string    | away abbreviation, 0..=8 bytes, **iff** flags bit1       |
//! | string    | home abbreviation, 0..=8 bytes, **iff** flags bit1       |
//! | string    | status, 0..=5 bytes, **iff** flags bit1                  |
//!
//! The row's fixed section (`<HHIIIII`), offsets from its own start:
//!
//! | off | type | field                                            |
//! |-----|------|--------------------------------------------------|
//! | 0   | u16  | away_score                                       |
//! | 2   | u16  | home_score                                       |
//! | 4   | u32  | start, Unix epoch seconds UTC (0 = unknown)      |
//! | 8   | u32  | away_colors.primary (0x00RRGGBB)                 |
//! | 12  | u32  | away_colors.alternate                            |
//! | 16  | u32  | home_colors.primary                              |
//! | 20  | u32  | home_colors.alternate                            |
//!
//! Flags: bit0 = play stopped, bit1 = row follows, bit2 = inning arrow up,
//! bit3 = inning arrow down, bit4 = called off. Bits 5..=7 must be zero, and
//! bits 2 and 3 are never both set.
//!
//! With today's 9-digit ids a game is 12 bytes without a row and at most 60
//! with one.
//!
//! Firmware released before this version reads a list of ids and states behind
//! version byte 2, and refuses this one at that byte
//! (`tests/fielded_list.rs`).

use crate::codec::{Reader, Sink, SinkExt, color_pairs, le_u16, le_u32, truncate_utf8};
use crate::common::{check_flags, invalid_code, out_of_range, read_version};
use crate::error::{BufferFull, DecodeError, DecodeErrorKind};
use crate::{GameState, MAX_GAMES, TeamState};

/// The games list is versioned apart from the game details, which stay at
/// [`crate::WIRE_VERSION`].
pub const LIST_VERSION: u8 = 3;

/// The longest abbreviation a row carries, in bytes.
pub const MAX_ABBREVIATION_BYTES: usize = 8;

/// The longest status a row carries, in bytes ("FINAL", "F/2OT").
pub const MAX_STATUS_BYTES: usize = 5;

const ROW_LEN: usize = 24;

const FLAG_STOPPED: u8 = 0x01;
const FLAG_ROW: u8 = 0x02;
const FLAG_ARROW_UP: u8 = 0x04;
const FLAG_ARROW_DOWN: u8 = 0x08;
const FLAG_CALLED_OFF: u8 = 0x10;
const FLAGS_DEFINED: u8 =
    FLAG_STOPPED | FLAG_ROW | FLAG_ARROW_UP | FLAG_ARROW_DOWN | FLAG_CALLED_OFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Game<'a> {
    pub state: GameState,
    pub id: &'a str,
    /// Play is stopped: halftime, or the end of a period.
    pub stopped: bool,
    /// Which half of the inning is being played. Absent between halves and in
    /// every sport but baseball.
    pub arrow: Option<InningArrow>,
    /// Postponed or cancelled.
    pub called_off: bool,
    /// Absent when the backend could not build one, or had no room for it: the
    /// game is still in the league's list, it only cannot be drawn there.
    pub row: Option<Row<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InningArrow {
    /// Top of the inning.
    Up,
    /// Bottom of the inning.
    Down,
}

/// What one line of the on-screen list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row<'a> {
    pub away: TeamState<'a>,
    pub home: TeamState<'a>,
    /// Unix epoch seconds, UTC; 0 is unknown.
    pub start: u32,
    /// The period or result in at most [`MAX_STATUS_BYTES`], ready to draw.
    pub status: &'a str,
}

/// Encode a games list. Games past [`MAX_GAMES`] don't fit the `u8` count and
/// are dropped, and a string past its bound is cut at a char boundary — callers
/// that can plausibly exceed either should say so upstream.
pub fn encode<S: Sink + ?Sized>(games: &[Game<'_>], out: &mut S) -> Result<(), BufferFull> {
    let games = &games[..games.len().min(MAX_GAMES)];
    out.u8(LIST_VERSION)?;
    out.u8(games.len() as u8)?;
    for game in games {
        out.u8(game.state.code())?;
        out.u8(flags(game))?;
        out.string(game.id)?;
        if let Some(row) = &game.row {
            write_row(out, row)?;
        }
    }
    Ok(())
}

fn flags(game: &Game<'_>) -> u8 {
    let mut flags = match game.arrow {
        None => 0,
        Some(InningArrow::Up) => FLAG_ARROW_UP,
        Some(InningArrow::Down) => FLAG_ARROW_DOWN,
    };
    if game.stopped {
        flags |= FLAG_STOPPED;
    }
    if game.row.is_some() {
        flags |= FLAG_ROW;
    }
    if game.called_off {
        flags |= FLAG_CALLED_OFF;
    }
    flags
}

fn write_row<S: Sink + ?Sized>(out: &mut S, row: &Row<'_>) -> Result<(), BufferFull> {
    out.u16(row.away.score)?;
    out.u16(row.home.score)?;
    out.u32(row.start)?;
    out.color_pairs(row.away.colors, row.home.colors)?;

    out.string(truncate_utf8(row.away.abbreviation, MAX_ABBREVIATION_BYTES))?;
    out.string(truncate_utf8(row.home.abbreviation, MAX_ABBREVIATION_BYTES))?;
    out.string(truncate_utf8(row.status, MAX_STATUS_BYTES))
}

/// Decode a games list into a lazy iterator of borrowed games.
///
/// Nothing is buffered, so the crate imposes no cap on list length: a consumer
/// that needs to own the games picks its own bounded storage and can size it
/// from [`Iter::remaining`] before the first `next()`.
pub fn decode(buf: &[u8]) -> Result<Iter<'_>, DecodeError> {
    read_version(buf, LIST_VERSION)?;
    let count = *buf
        .get(1)
        .ok_or_else(|| DecodeError::at(1, DecodeErrorKind::Truncated("game count")))?;
    let mut reader = Reader::new(buf);
    reader.skip_header();
    Ok(Iter {
        reader,
        remaining: count as usize,
        stopped: false,
    })
}

/// Yields one `Result` per declared game, then — once they are all read — a
/// final `Err` if the payload carries bytes nothing claimed. The first error
/// ends iteration.
pub struct Iter<'a> {
    reader: Reader<'a>,
    remaining: usize,
    stopped: bool,
}

impl Iter<'_> {
    /// Games not yet yielded; equals the payload's declared count before the
    /// first `next()`.
    pub fn remaining(&self) -> usize {
        self.remaining
    }
}

impl<'a> Iterator for Iter<'a> {
    type Item = Result<Game<'a>, DecodeError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.stopped {
            return None;
        }
        if self.remaining == 0 {
            self.stopped = true;
            return self.reader.check_end().err().map(Err);
        }
        match read_game(&mut self.reader) {
            Ok(game) => {
                self.remaining -= 1;
                Some(Ok(game))
            }
            Err(error) => {
                self.stopped = true;
                Some(Err(error))
            }
        }
    }
}

fn read_game<'a>(reader: &mut Reader<'a>) -> Result<Game<'a>, DecodeError> {
    let state_at = reader.offset();
    let code = reader.u8("game state")?;
    let state =
        GameState::from_code(code).ok_or_else(|| invalid_code(state_at, "game state", code))?;

    let flags_at = reader.offset();
    let flags = reader.u8("game flags")?;
    check_flags(flags_at, flags, FLAGS_DEFINED, "game flags")?;
    let arrow = match (flags & FLAG_ARROW_UP != 0, flags & FLAG_ARROW_DOWN != 0) {
        (false, false) => None,
        (true, false) => Some(InningArrow::Up),
        (false, true) => Some(InningArrow::Down),
        (true, true) => return Err(invalid_code(flags_at, "game flags", flags)),
    };

    let id = reader.string("game id")?;
    let row = if flags & FLAG_ROW != 0 {
        Some(read_row(reader)?)
    } else {
        None
    };
    Ok(Game {
        state,
        id,
        stopped: flags & FLAG_STOPPED != 0,
        arrow,
        called_off: flags & FLAG_CALLED_OFF != 0,
        row,
    })
}

fn read_row<'a>(reader: &mut Reader<'a>) -> Result<Row<'a>, DecodeError> {
    let fixed = reader.fixed::<ROW_LEN>()?;
    let (away_colors, home_colors) = color_pairs(fixed, 8);

    let away_at = reader.offset();
    let away_abbreviation = reader.string("away abbreviation")?;
    check_length(
        away_at,
        "away abbreviation length",
        away_abbreviation,
        MAX_ABBREVIATION_BYTES,
    )?;
    let home_at = reader.offset();
    let home_abbreviation = reader.string("home abbreviation")?;
    check_length(
        home_at,
        "home abbreviation length",
        home_abbreviation,
        MAX_ABBREVIATION_BYTES,
    )?;
    let status_at = reader.offset();
    let status = reader.string("status")?;
    check_length(status_at, "status length", status, MAX_STATUS_BYTES)?;

    Ok(Row {
        away: TeamState {
            abbreviation: away_abbreviation,
            score: le_u16(fixed, 0),
            colors: away_colors,
        },
        home: TeamState {
            abbreviation: home_abbreviation,
            score: le_u16(fixed, 2),
            colors: home_colors,
        },
        start: le_u32(fixed, 4),
        status,
    })
}

/// `encode` never writes a string past its bound, so a longer one means the
/// two sides disagree about the layout: refused, not cut to fit. `at` is the
/// length byte's offset.
fn check_length(at: usize, field: &'static str, text: &str, max: usize) -> Result<(), DecodeError> {
    if text.len() > max {
        // The length came from a `u8` prefix, so the cast cannot lose any of it.
        Err(out_of_range(at, field, text.len() as u8))
    } else {
        Ok(())
    }
}
