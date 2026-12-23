//! The list of games — a pure reader of the snapshot's slate view.
//!
//! Six rows of ten pixels. A row is a status icon, a colour chip and an
//! abbreviation for each team with its score, and at the right the period, the
//! result or the start time. Core 0 decides what is listed, which row is
//! framed and what the frame is doing; this module turns that into pixels and
//! decides nothing.
//!
//! Like the menu, the list *is* the frame while it is up, so rotation, commits
//! and toasts carry on underneath unseen.
//!
//! # The frame is the only thing that moves
//!
//! Its dwell line, its pulse, its fade between rows and the loading spinner
//! are durations measured from the phase's own stamp, so all of them ride the
//! wall rail ([`crate::time`]). The frame is drawn before the rows: a glyph
//! that reaches the frame's lines (the tail of a Q, a slash) stays whole in
//! front of them.

use crate::blit::{Canvas, FADE_TERMS};
use crate::font::{self, Align, FontFace, Style};
use crate::menu::{BAR_X, thumb::Track};
use crate::time::WallMs;
use crate::{BLACK, Rgb888, generated, inning_arrow, pulse, scale, spinner};
use scoreboard_model::snapshot::{
    InningArrow, SLATE_DWELL_MS, SLATE_FADE_MS, SLATE_ROWS, SLATE_SPINNER_DELAY_MS, SlatePhase,
    SlateState, SlateView, SlateViewRow,
};
use scoreboard_model::{Millis, ScoreboardSnapshot, UiColors};

// Geometry, inset 1 px from every panel edge as the menu's is: nothing draws
// in row 0, row 63, column 0 or column 127. A `_RIGHT` is exclusive.

const FONT: &FontFace = &generated::SPLEEN_5X8;
const GLYPH_WIDTH: i32 = 5;

/// Rows fill y 2..61.
const TOP: i32 = 2;
const ROW_HEIGHT: i32 = 10;
const LIST_HEIGHT: i32 = SLATE_ROWS as i32 * ROW_HEIGHT;
/// The text cell's top inside a row. Capitals and digits ink its rows 1..=6,
/// which are the icon's and the chips' rows.
const TEXT_DY: i32 = 1;
const MARK_DY: i32 = 2;
const MARK_HEIGHT: i32 = 6;

/// Icon x 1..3, outside the cursor frame as the menu's checkbox is outside
/// its highlight.
const ICON_X: i32 = 1;
/// The play triangle's width on each of its rows.
const PLAY: [i32; MARK_HEIGHT as usize] = [1, 2, 3, 3, 2, 1];

/// The cursor frame, x 5..123.
const FRAME_X: i32 = 5;
const FRAME_WIDTH: i32 = 119;

const CHIP_WIDTH: i32 = 3;
/// Where the away and the home side's columns are.
const SIDES: [Side; 2] = [
    Side {
        chip_x: 7,
        abbreviation_x: 12,
        score_right: 48,
    },
    Side {
        chip_x: 53,
        abbreviation_x: 58,
        score_right: 94,
    },
];
/// Status and start time end one dark column before the frame.
const STATUS_RIGHT: i32 = 122;
/// Glyphs of an abbreviation shown at most. Fewer where a score or a start
/// time begins sooner.
const ABBREVIATION_GLYPHS: i32 = 5;
/// The dark column the grey AM or PM and an inning arrow keep from the digits
/// beside them, on top of the digits' own cells.
const GAP: i32 = 1;
/// "10:00" and "PM", the widest a start time gets.
const START_WIDTH: i32 = 7 * GLYPH_WIDTH + GAP;
const _: () = {
    let [_, home] = SIDES;
    assert!(
        home.abbreviation_x + ABBREVIATION_GLYPHS * GLYPH_WIDTH < STATUS_RIGHT - START_WIDTH,
        "a five-glyph abbreviation runs into a start time"
    );
    assert!(TOP + LIST_HEIGHT < crate::geometry::HEIGHT);
};
/// The up arrow's top row. The down arrow is a row lower, which mirrors the
/// two about the middle of the digits.
const ARROW_DY: i32 = 3;

const TRACK: Track = Track {
    y: TOP,
    height: LIST_HEIGHT,
    visible_rows: SLATE_ROWS,
};

/// One cycle of the loading frame's pulse, from full to half brightness and
/// back.
const PULSE_MS: Millis = 800;

/// The skip toast's comet at one pixel a dot, on the capitals' rows: a 6 × 6
/// ring in angular order, dot 0 at three o'clock and the rest clockwise.
const RING: [(i32, i32); spinner::DOTS] = [
    (5, 3),
    (4, 4),
    (3, 5),
    (2, 5),
    (1, 4),
    (0, 3),
    (0, 2),
    (1, 1),
    (2, 0),
    (3, 0),
    (4, 1),
    (5, 2),
];
const RING_WIDTH: i32 = 6;

struct Side {
    chip_x: i32,
    abbreviation_x: i32,
    score_right: i32,
}

/// Draw the list over the whole frame. `canvas` must be the whole frame: the
/// loading state dims it as a toast does.
pub fn render(canvas: &mut Canvas<'_>, snapshot: &ScoreboardSnapshot, now: WallMs) {
    let slate = &snapshot.slate;
    let colors = &snapshot.ui_colors;

    canvas.fill(BLACK);
    match slate.phase {
        SlatePhase::Resting => frame_at(canvas, slate, slate.cursor, 0, colors.accent),
        SlatePhase::Dwelling { since } => {
            let elapsed = now.since(since).0.min(SLATE_DWELL_MS);
            let drained = (FRAME_WIDTH as u64 * elapsed / SLATE_DWELL_MS) as i32;
            frame_at(canvas, slate, slate.cursor, drained, colors.accent);
        }
        // Its row is drawn again below, over the dimmed list.
        SlatePhase::Loading { .. } => {}
        SlatePhase::Moving { from, at } => {
            let faded = (now.since(at).0.min(SLATE_FADE_MS) * 256 / SLATE_FADE_MS) as u32;
            for (row, level) in [(from, 256 - faded), (slate.cursor, faded)] {
                if level > 0 {
                    frame_at(canvas, slate, row, 0, scale(colors.accent, level, 256));
                }
            }
        }
    }
    for (index, row) in slate.rows.iter().enumerate() {
        draw_row(canvas, row, row_y(slate, index), colors, None);
    }
    scrollbar(canvas, slate, colors);

    if let SlatePhase::Loading { since } = slate.phase {
        canvas.dim(FADE_TERMS[3]);
        loading_row(canvas, slate, colors, now.since(since).0);
    }
}

/// The top of visible row `index`. A list shorter than the panel sits in the
/// middle of it.
fn row_y(slate: &SlateView, index: usize) -> i32 {
    let spare = LIST_HEIGHT - slate.rows.len() as i32 * ROW_HEIGHT;
    TOP + spare / 2 + index as i32 * ROW_HEIGHT
}

/// The cursor frame round visible row `row`, if there is such a row, with
/// `drained` pixels gone from the right-hand end of its bottom line.
fn frame_at(
    canvas: &mut Canvas<'_>,
    slate: &SlateView,
    row: Option<u8>,
    drained: i32,
    color: Rgb888,
) {
    let Some(index) = row.map(usize::from).filter(|&row| row < slate.rows.len()) else {
        return;
    };
    let y = row_y(slate, index);
    let right = FRAME_X + FRAME_WIDTH - 1;
    canvas.hline(FRAME_X, y, FRAME_WIDTH, color);
    canvas.vline(FRAME_X, y, ROW_HEIGHT, color);
    canvas.vline(right, y, ROW_HEIGHT - 1, color);
    canvas.hline(FRAME_X, y + ROW_HEIGHT - 1, FRAME_WIDTH - drained, color);
}

/// The chosen row over the dimmed list: at full brightness inside a pulsing
/// frame, with the spinner in place of its status once the wait is long
/// enough to need one.
fn loading_row(canvas: &mut Canvas<'_>, slate: &SlateView, colors: &UiColors, elapsed: Millis) {
    let Some(index) = slate.cursor.map(usize::from) else {
        return;
    };
    let Some(row) = slate.rows.get(index) else {
        return;
    };
    let y = row_y(slate, index);
    let width = FRAME_X + FRAME_WIDTH - ICON_X;
    canvas.fill_rect(ICON_X, y, width, ROW_HEIGHT, BLACK);
    let accent = scale(colors.accent, 512 - pulse(elapsed, PULSE_MS), 512);
    frame_at(canvas, slate, slate.cursor, 0, accent);
    let spinning = elapsed.checked_sub(SLATE_SPINNER_DELAY_MS);
    draw_row(canvas, row, y, colors, spinning);
}

/// One game with its row's top at `y`. `spinning` is how long the spinner has
/// been standing in for the status.
fn draw_row(
    canvas: &mut Canvas<'_>,
    row: &SlateViewRow,
    y: i32,
    colors: &UiColors,
    spinning: Option<Millis>,
) {
    icon(canvas, row.state, y + MARK_DY, colors.clock_normal);

    let has_scores = match row.state {
        SlateState::Playing { .. } | SlateState::Stopped | SlateState::Final => true,
        SlateState::Upcoming | SlateState::CalledOff => false,
    };
    // Only a loser is grey. A game that ended level has none.
    let [away, home] = row.scores;
    let lost = match row.state {
        SlateState::Final => [away < home, home < away],
        _ => [false, false],
    };

    for (index, side) in SIDES.iter().enumerate() {
        let [red, green, blue] = row.colors[index];
        canvas.fill_rect(
            side.chip_x,
            y + MARK_DY,
            CHIP_WIDTH,
            MARK_HEIGHT,
            Rgb888::new(red, green, blue),
        );

        let ink = Style::new(
            FONT,
            if lost[index] {
                colors.secondary
            } else {
                colors.primary
            },
        );
        // The abbreviation ends where its score begins. Without scores there
        // is always room for five glyphs, even beside the widest start time.
        let limit = if has_scores {
            let score = row.scores[index];
            let left = side.score_right - font::digits_width(score, FONT);
            font::integer(canvas, score, left, y + TEXT_DY, 0, Align::Left, ink);
            left
        } else {
            side.score_right
        };
        let glyphs = ((limit - side.abbreviation_x) / GLYPH_WIDTH).clamp(0, ABBREVIATION_GLYPHS);
        let text = &row.abbreviations[index];
        let end = text
            .char_indices()
            .nth(glyphs as usize)
            .map_or(text.len(), |(end, _)| end);
        font::text_into(canvas, &text[..end], side.abbreviation_x, y + TEXT_DY, ink);
    }

    match spinning {
        Some(elapsed) => ring(canvas, y + MARK_DY, elapsed, colors.primary),
        None => status(canvas, row, y, colors),
    }
}

/// The mark at the row's left edge: a play triangle while play runs, a pause
/// mark while a live game is stopped, nothing for the rest.
fn icon(canvas: &mut Canvas<'_>, state: SlateState, y: i32, color: Rgb888) {
    match state {
        SlateState::Playing { .. } => {
            for (row, width) in PLAY.into_iter().enumerate() {
                canvas.hline(ICON_X, y + row as i32, width, color);
            }
        }
        SlateState::Stopped => {
            canvas.vline(ICON_X, y, MARK_HEIGHT, color);
            canvas.vline(ICON_X + 2, y, MARK_HEIGHT, color);
        }
        SlateState::Upcoming | SlateState::Final | SlateState::CalledOff => {}
    }
}

/// The right-hand end of the row whose top is `y`.
fn status(canvas: &mut Canvas<'_>, row: &SlateViewRow, y: i32, colors: &UiColors) {
    let text_y = y + TEXT_DY;
    let mut right_aligned = |text: &str, right: i32, color: Rgb888| {
        let left = right - font::measure(text, FONT);
        font::text_into(canvas, text, left, text_y, Style::new(FONT, color));
        left
    };
    match row.state {
        // "8:00 PM": the digits carry the weight and the marker steps back.
        // A weekday has no marker.
        SlateState::Upcoming => match row.status.split_once(' ') {
            Some((time, meridiem)) => {
                let left = right_aligned(meridiem, STATUS_RIGHT, colors.secondary);
                right_aligned(time, left - GAP, colors.primary);
            }
            None => {
                right_aligned(&row.status, STATUS_RIGHT, colors.primary);
            }
        },
        SlateState::Playing { arrow } => {
            let left = right_aligned(&row.status, STATUS_RIGHT, colors.clock_normal);
            if let Some(arrow) = arrow {
                let up = arrow == InningArrow::Up;
                inning_arrow::draw(
                    canvas,
                    left - GAP - inning_arrow::WIDTH,
                    y + ARROW_DY + i32::from(!up),
                    up,
                    colors.clock_normal,
                );
            }
        }
        SlateState::Stopped => {
            right_aligned(&row.status, STATUS_RIGHT, colors.clock_normal);
        }
        SlateState::Final | SlateState::CalledOff => {
            right_aligned(&row.status, STATUS_RIGHT, colors.secondary);
        }
    }
}

/// The loading spinner at the right end of the status column.
fn ring(canvas: &mut Canvas<'_>, y: i32, elapsed: Millis, color: Rgb888) {
    for (dot, (dx, dy)) in RING.into_iter().enumerate() {
        if let Some(level) = spinner::comet(dot, elapsed) {
            let x = STATUS_RIGHT - RING_WIDTH + dx;
            canvas.pixel(x, y + dy, scale(color, level, 255));
        }
    }
}

/// The menu's scrollbar on a six-row track, when not every game fits.
fn scrollbar(canvas: &mut Canvas<'_>, slate: &SlateView, colors: &UiColors) {
    let (y, height) = TRACK.thumb(slate.total.into(), slate.scroll.into());
    if y < 0 {
        return;
    }
    canvas.fill_rect(BAR_X, TRACK.y, 2, TRACK.height, colors.secondary);
    canvas.fill_rect(BAR_X, y.into(), 2, height.into(), colors.primary);
}
