//! The list of games, pinned to exact pixels: every column its rows are laid
//! out in, the icons, the cursor frame and what moves it, the scrollbar, and
//! the panel's dark outer ring. `golden_frames.rs` holds whole screens of it.

mod picture;

use core::ops::RangeInclusive;

use picture::assert_picture;
use scoreboard_model::snapshot::{
    InningArrow, SLATE_DWELL_MS, SLATE_FADE_MS, SLATE_SPINNER_DELAY_MS, SlatePhase, SlateState,
    SlateView, SlateViewRow,
};
use scoreboard_model::{Mode, Rgb888, ScoreboardSnapshot, Text};
use scoreboard_render::blit::Canvas;
use scoreboard_render::game::{Logos, Scene};
use scoreboard_render::geometry::{HEIGHT, RenderSettings, WIDTH};
use scoreboard_render::prepared::PreparedView;
use scoreboard_render::time::{FrameElapsed, WallMs};
use scoreboard_render::{BLACK, SkipMemo, frame, scale, slate};

// A palette in which every role is its own colour, so a pixel names what drew
// it. Even channels halve without rounding when the list dims.
const PRIMARY: Rgb888 = Rgb888::new(250, 240, 230);
const SECONDARY: Rgb888 = Rgb888::new(60, 70, 80);
const ACCENT: Rgb888 = Rgb888::new(200, 180, 0);
const GREEN: Rgb888 = Rgb888::new(0, 220, 10);
const AWAY: Rgb888 = Rgb888::new(180, 20, 40);
const HOME: Rgb888 = Rgb888::new(20, 40, 180);

/// When every phase in these tests starts.
const START: u64 = 5_000;
const PLAYING: SlateState = SlateState::Playing { arrow: None };

fn text<const N: usize>(value: &str) -> Text<N> {
    let mut out = Text::new();
    out.push_str(value).expect("test text fits");
    out
}

fn row(state: SlateState, teams: [&str; 2], scores: [u16; 2], status: &str) -> SlateViewRow {
    let bytes = |color: Rgb888| [color.red(), color.green(), color.blue()];
    SlateViewRow {
        abbreviations: teams.map(text),
        status: text(status),
        scores,
        colors: [bytes(AWAY), bytes(HOME)],
        state,
    }
}

/// `rows` as a list that fits, with no cursor.
fn listing(rows: &[SlateViewRow]) -> ScoreboardSnapshot {
    let mut snapshot = ScoreboardSnapshot::new();
    snapshot.ui_colors.primary = PRIMARY;
    snapshot.ui_colors.secondary = SECONDARY;
    snapshot.ui_colors.accent = ACCENT;
    snapshot.ui_colors.clock_normal = GREEN;
    snapshot.slate = SlateView {
        active: true,
        rows: rows.iter().cloned().collect(),
        total: rows.len() as u8,
        ..SlateView::new()
    };
    snapshot
}

/// Six rows alike, so the first one's top is y = 2.
fn six(row: SlateViewRow) -> ScoreboardSnapshot {
    listing(&core::array::from_fn::<_, 6, _>(|_| row.clone()))
}

fn in_phase(mut snapshot: ScoreboardSnapshot, cursor: u8, phase: SlatePhase) -> ScoreboardSnapshot {
    snapshot.slate.cursor = Some(cursor);
    snapshot.slate.phase = phase;
    snapshot
}

/// A drawn list, whose outer ring has been checked to be dark.
struct Drawn(Vec<u8>);

/// Draw `elapsed` ms after [`START`], over a buffer that is dirty from
/// another frame.
fn draw(snapshot: &ScoreboardSnapshot, elapsed: u64) -> Drawn {
    let mut pixels = picture::frame();
    let mut canvas = Canvas::new(&mut pixels, WIDTH, HEIGHT);
    slate::render(&mut canvas, snapshot, WallMs(START + elapsed));
    let mut drawn = Drawn(pixels);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            if x == 0 || y == 0 || x == WIDTH - 1 || y == HEIGHT - 1 {
                assert_eq!(drawn.at(x, y), BLACK, "the outer ring at ({x}, {y})");
            }
        }
    }
    drawn
}

impl Drawn {
    fn canvas(&mut self) -> Canvas<'_> {
        Canvas::new(&mut self.0, WIDTH, HEIGHT)
    }

    fn at(&mut self, x: i32, y: i32) -> Rgb888 {
        self.canvas().pixel_at(x, y).expect("on the panel")
    }

    /// The first and last column inked in `color` among `columns` of the row
    /// of the list whose top is `top`.
    fn extent(
        &mut self,
        columns: RangeInclusive<i32>,
        top: i32,
        color: Rgb888,
    ) -> Option<(i32, i32)> {
        let inked: Vec<i32> = columns
            .filter(|&x| (top..top + 10).any(|y| self.at(x, y) == color))
            .collect();
        Some((*inked.first()?, *inked.last()?))
    }

    fn assert_filled(
        &mut self,
        columns: RangeInclusive<i32>,
        rows: RangeInclusive<i32>,
        color: Rgb888,
    ) {
        for y in rows {
            for x in columns.clone() {
                assert_eq!(self.at(x, y), color, "({x}, {y})");
            }
        }
    }

    /// How far along row `y` the frame's line reaches from its left end, and
    /// that nothing of it lies further right.
    fn line(&mut self, y: i32, color: Rgb888) -> i32 {
        let lit = (5..=123).take_while(|&x| self.at(x, y) == color).count() as i32;
        for x in 5 + lit..=123 {
            assert_ne!(self.at(x, y), color, "a second piece of line at ({x}, {y})");
        }
        lit
    }
}

// -- Columns ------------------------------------------------------------------

/// The widest row there is. Every glyph's ink is the first four columns of
/// its five, so a cell that starts at x inks x..x+3.
#[test]
fn a_full_row_fills_its_columns() {
    let mut drawn = draw(&six(row(PLAYING, ["MNHB", "HNMB"], [888, 808], "80880")), 0);
    for top in [2, 12, 22, 32, 42, 52] {
        drawn.assert_filled(7..=9, top + 2..=top + 7, AWAY);
        drawn.assert_filled(53..=55, top + 2..=top + 7, HOME);
        assert_eq!(drawn.extent(1..=126, top, AWAY), Some((7, 9)));
        assert_eq!(drawn.extent(1..=126, top, HOME), Some((53, 55)));
        assert_eq!(drawn.extent(1..=6, top, GREEN), Some((1, 3)), "icon");

        assert_eq!(drawn.extent(10..=32, top, PRIMARY), Some((12, 30)));
        assert_eq!(drawn.extent(32..=52, top, PRIMARY), Some((33, 46)));
        assert_eq!(drawn.extent(56..=78, top, PRIMARY), Some((58, 76)));
        assert_eq!(drawn.extent(78..=96, top, PRIMARY), Some((79, 92)));
        assert_eq!(drawn.extent(94..=126, top, GREEN), Some((97, 120)));

        // Capitals and digits sit on the marks' six rows.
        for y in [top, top + 1, top + 8, top + 9] {
            drawn.assert_filled(1..=126, y..=y, BLACK);
        }
    }
}

#[test]
fn scores_and_statuses_are_right_aligned() {
    for (score, away, home) in [(8, 43, 89), (88, 38, 84), (888, 33, 79)] {
        let mut drawn = draw(&six(row(PLAYING, ["", ""], [score; 2], "")), 0);
        assert_eq!(drawn.extent(1..=52, 2, PRIMARY), Some((away, 46)));
        assert_eq!(drawn.extent(53..=126, 2, PRIMARY), Some((home, 92)));
    }
    for (status, left) in [("8", 117), ("HB", 112), ("HALF", 102)] {
        let mut drawn = draw(&six(row(PLAYING, ["", ""], [0, 0], status)), 0);
        assert_eq!(drawn.extent(94..=126, 2, GREEN).unwrap().0, left);
    }
}

/// Five glyphs at most, and four beside a three-digit score. The posts of an H
/// are the only ink here that is six rows tall.
#[test]
fn an_abbreviation_ends_where_its_score_begins() {
    for (state, score, status, glyphs) in [
        (PLAYING, 8, "", 5),
        (PLAYING, 88, "", 5),
        (PLAYING, 888, "", 4),
        (SlateState::Upcoming, 0, "10:00 PM", 5),
    ] {
        let long = ["HHHHHHHH", "HHHHHHHH"];
        let mut drawn = draw(&six(row(state, long, [score; 2], status)), 0);
        for x in [12, 58] {
            let posts: Vec<i32> = (x..x + 28)
                .filter(|&x| (4..=9).all(|y| drawn.at(x, y) == PRIMARY))
                .collect();
            let want: Vec<i32> = (0..glyphs)
                .flat_map(|glyph| [x + glyph * 5, x + glyph * 5 + 3])
                .collect();
            assert_eq!(posts, want, "{score} {status:?} from x {x}");
        }
    }
}

#[test]
fn a_game_to_come_has_a_time_and_no_scores() {
    let mut drawn = draw(
        &six(row(SlateState::Upcoming, ["", ""], [7, 7], "10:00 PM")),
        0,
    );
    // "PM" ends the column; the digits end one more dark column before it.
    assert_eq!(drawn.extent(1..=126, 2, SECONDARY), Some((112, 120)));
    // The 1 is a narrow glyph, with its first column dark.
    assert_eq!(drawn.extent(1..=126, 2, PRIMARY), Some((87, 109)));
    assert_eq!(drawn.extent(1..=126, 2, GREEN), None, "no icon");

    let mut weekday = draw(&six(row(SlateState::Upcoming, ["", ""], [7, 7], "SUN")), 0);
    assert_eq!(weekday.extent(1..=126, 2, PRIMARY), Some((107, 120)));
    let mut unknown = draw(&six(row(SlateState::Upcoming, ["", ""], [7, 7], "")), 0);
    assert_eq!(unknown.extent(1..=126, 2, PRIMARY), None);
}

#[test]
fn only_a_loser_is_grey() {
    for (scores, [away, home]) in [
        ([3, 2], [PRIMARY, SECONDARY]),
        ([2, 3], [SECONDARY, PRIMARY]),
        ([2, 2], [PRIMARY, PRIMARY]),
    ] {
        let mut drawn = draw(&six(row(SlateState::Final, ["HH", "HH"], scores, "FT")), 0);
        for (columns, ink) in [(10..=52, away), (56..=95, home)] {
            for color in [PRIMARY, SECONDARY] {
                assert_eq!(
                    drawn.extent(columns.clone(), 2, color).is_some(),
                    color == ink,
                    "{scores:?}, {columns:?}, {color:?}"
                );
            }
        }
        assert!(drawn.extent(96..=126, 2, SECONDARY).is_some(), "status");
        assert_eq!(drawn.extent(1..=126, 2, GREEN), None, "no icon");
    }
    // Behind in a game that is still on is not lost.
    let mut live = draw(&six(row(PLAYING, ["HH", "HH"], [2, 3], "")), 0);
    assert_eq!(live.extent(1..=126, 2, SECONDARY), None);
}

#[test]
fn a_called_off_game_has_a_grey_word_and_no_scores() {
    let mut drawn = draw(
        &six(row(SlateState::CalledOff, ["HH", "HH"], [7, 7], "PPD")),
        0,
    );
    assert_eq!(drawn.extent(1..=126, 2, SECONDARY), Some((107, 120)));
    assert_eq!(drawn.extent(1..=52, 2, PRIMARY), Some((12, 20)));
    assert_eq!(drawn.extent(56..=126, 2, PRIMARY), Some((58, 66)));
    assert_eq!(drawn.extent(1..=126, 2, GREEN), None);
}

// -- Marks --------------------------------------------------------------------

#[test]
fn the_icons_are_their_pictures() {
    #[rustfmt::skip]
    const PLAY: [&str; 10] = [
        "      ",
        "      ",
        " g    ",
        " gg   ",
        " ggg  ",
        " ggg  ",
        " gg   ",
        " g    ",
        "      ",
        "      ",
    ];
    #[rustfmt::skip]
    const PAUSE: [&str; 10] = [
        "      ",
        "      ",
        " g g  ",
        " g g  ",
        " g g  ",
        " g g  ",
        " g g  ",
        " g g  ",
        "      ",
        "      ",
    ];
    let legend = [('g', Some(GREEN)), (' ', Some(BLACK))];
    for (state, picture) in [(PLAYING, PLAY), (SlateState::Stopped, PAUSE)] {
        let mut drawn = draw(&six(row(state, ["", ""], [0, 0], "")), 0);
        assert_picture(&drawn.canvas(), (0, 2), &picture, &legend, "icon");
    }
}

/// The two arrows mirror each other about the middle of the inning number.
#[test]
fn the_inning_arrow_stands_before_the_inning() {
    #[rustfmt::skip]
    const TOP: [&str; 8] = [
        "           ",
        "        gg ",
        "   g   g  g",
        "  ggg   gg ",
        " ggggg g  g",
        "       g  g",
        "        gg ",
        "           ",
    ];
    #[rustfmt::skip]
    const BOTTOM: [&str; 8] = [
        "           ",
        "        gg ",
        "       g  g",
        " ggggg  gg ",
        "  ggg  g  g",
        "   g   g  g",
        "        gg ",
        "           ",
    ];
    let legend = [('g', Some(GREEN)), (' ', Some(BLACK))];
    for (arrow, picture) in [(InningArrow::Up, TOP), (InningArrow::Down, BOTTOM)] {
        let state = SlateState::Playing { arrow: Some(arrow) };
        let mut drawn = draw(&six(row(state, ["", ""], [0, 0], "8")), 0);
        assert_picture(&drawn.canvas(), (110, 3), &picture, &legend, "arrow");
    }
}

// -- The cursor frame -----------------------------------------------------------

#[test]
fn the_frame_goes_round_the_row_and_under_its_text() {
    // The slash inks the cell's first and last rows but one, the tail of the
    // Q the row above the frame's bottom line.
    let snapshot = in_phase(
        six(row(SlateState::Final, ["QH", "HH"], [3, 2], "F/OT")),
        2,
        SlatePhase::Resting,
    );
    let mut drawn = draw(&snapshot, 0);
    drawn.assert_filled(5..=123, 22..=22, ACCENT);
    drawn.assert_filled(5..=123, 31..=31, ACCENT);
    drawn.assert_filled(5..=5, 22..=31, ACCENT);
    drawn.assert_filled(123..=123, 22..=31, ACCENT);
    drawn.assert_filled(6..=6, 23..=30, BLACK);
    drawn.assert_filled(122..=122, 23..=30, BLACK);
    for top in [2, 12, 32, 42, 52] {
        assert_eq!(drawn.extent(1..=126, top, ACCENT), None);
    }

    let mut plain = draw(
        &six(row(SlateState::Final, ["QH", "HH"], [3, 2], "F/OT")),
        0,
    );
    for y in 23..=30 {
        for x in 6..=122 {
            assert_eq!(drawn.at(x, y), plain.at(x, y), "text at ({x}, {y})");
        }
    }
}

#[test]
fn the_bottom_line_drains_from_the_right_over_the_dwell() {
    let snapshot = in_phase(
        six(row(PLAYING, ["", ""], [0, 0], "")),
        4,
        SlatePhase::Dwelling { since: START },
    );
    for (elapsed, left) in [
        (0, 119),
        // The first pixel goes at 1200 / 119 = 10.08 ms.
        (10, 119),
        (11, 118),
        (300, 119 - 29),
        (600, 119 - 59),
        (1_199, 1),
        // What is left at the end is the foot of the frame's left side.
        (SLATE_DWELL_MS, 1),
        (60_000, 1),
    ] {
        let mut drawn = draw(&snapshot, elapsed);
        assert_eq!(drawn.line(51, ACCENT), left, "at {elapsed} ms");
        assert_eq!(drawn.line(42, ACCENT), 119, "the top line stays");
        drawn.assert_filled(5..=5, 42..=51, ACCENT);
        drawn.assert_filled(123..=123, 42..=50, ACCENT);
    }
}

#[test]
fn a_move_fades_one_frame_out_as_the_other_fades_in() {
    let mut snapshot = in_phase(
        six(row(PLAYING, ["", ""], [0, 0], "")),
        3,
        SlatePhase::Moving {
            from: Some(2),
            at: START + 1_000,
        },
    );
    let levels = |snapshot: &ScoreboardSnapshot, elapsed| {
        let mut drawn = draw(snapshot, elapsed);
        (drawn.at(5, 26), drawn.at(5, 36))
    };
    let half = scale(ACCENT, 1, 2);
    assert_eq!(levels(&snapshot, 0), (ACCENT, BLACK));
    assert_eq!(levels(&snapshot, 1_000), (ACCENT, BLACK));
    assert_eq!(levels(&snapshot, 1_125), (half, half));
    assert_eq!(levels(&snapshot, 1_000 + SLATE_FADE_MS), (BLACK, ACCENT));
    assert_eq!(levels(&snapshot, 9_000), (BLACK, ACCENT));

    // Half a move: to a row in another window, and from one.
    snapshot.slate.cursor = None;
    assert_eq!(levels(&snapshot, 1_125), (half, BLACK));
    snapshot.slate.cursor = Some(3);
    snapshot.slate.phase = SlatePhase::Moving {
        from: None,
        at: START,
    };
    assert_eq!(levels(&snapshot, 125), (BLACK, half));
}

#[test]
fn a_cursor_off_the_window_draws_no_frame() {
    for phase in [
        SlatePhase::Resting,
        SlatePhase::Dwelling { since: START },
        SlatePhase::Loading { since: START },
    ] {
        let snapshot = in_phase(listing(&[row(PLAYING, ["", ""], [0, 0], "")]), 1, phase);
        let mut drawn = draw(&snapshot, 0);
        for top in [2, 12, 22, 32, 42, 52] {
            assert_eq!(drawn.extent(1..=126, top, ACCENT), None);
        }
    }
}

// -- Loading --------------------------------------------------------------------

#[test]
fn loading_dims_everything_but_the_chosen_row() {
    let mut snapshot = six(row(PLAYING, ["HH", "HH"], [3, 2], "Q3"));
    snapshot.slate.total = 12;
    let mut plain = draw(&snapshot, 0);
    let mut loading = draw(
        &in_phase(snapshot, 4, SlatePhase::Loading { since: START }),
        0,
    );
    for y in 1..HEIGHT - 1 {
        for x in 1..WIDTH - 1 {
            let chosen = (42..52).contains(&y) && x <= 123;
            let framed = chosen && x >= 5 && (y == 42 || y == 51 || x == 5 || x == 123);
            let want = match plain.at(x, y) {
                _ if framed => ACCENT,
                color if chosen => color,
                color => scale(color, 1, 2),
            };
            assert_eq!(loading.at(x, y), want, "({x}, {y})");
        }
    }
}

#[test]
fn the_loading_frame_pulses_to_half_and_back() {
    let snapshot = in_phase(
        six(row(PLAYING, ["", ""], [0, 0], "")),
        0,
        SlatePhase::Loading { since: START },
    );
    for (elapsed, eighths) in [(0, 8), (200, 6), (400, 4), (600, 6), (800, 8), (1_200, 4)] {
        let mut drawn = draw(&snapshot, elapsed);
        let accent = scale(ACCENT, eighths, 8);
        assert_eq!(drawn.line(2, accent), 119, "at {elapsed} ms");
        assert_eq!(drawn.line(11, accent), 119, "at {elapsed} ms");
    }
}

/// Head at three o'clock when it appears, then clockwise. Letters are the
/// ring's dots from the head back; the two ahead of it are dark.
#[test]
fn a_spinner_takes_the_status_after_a_wait() {
    #[rustfmt::skip]
    const HEAD_AT_DOT_0: [&str; 6] = [
        "  ed  ",
        " f  c ",
        "g    b",
        "h    a",
        " i    ",
        "  j   ",
    ];
    #[rustfmt::skip]
    const HEAD_AT_DOT_9: [&str; 6] = [
        "  ba  ",
        " c    ",
        "d     ",
        "e    j",
        " f  i ",
        "  gh  ",
    ];
    let mut legend = vec![(' ', Some(BLACK))];
    for (lag, name) in ('a'..='j').enumerate() {
        let level = 255 - lag as u32 * 255 / 10;
        legend.push((name, Some(scale(PRIMARY, level, 255))));
    }

    for state in [PLAYING, SlateState::Upcoming] {
        let status = if state == PLAYING { "HALF" } else { "8:00 PM" };
        let phase = SlatePhase::Loading { since: START };
        let snapshot = in_phase(six(row(state, ["", ""], [0, 0], status)), 1, phase);

        let mut waiting = draw(&snapshot, SLATE_SPINNER_DELAY_MS - 1);
        let ink = if state == PLAYING { GREEN } else { PRIMARY };
        assert!(waiting.extent(94..=122, 12, ink).is_some(), "the status");

        for (elapsed, picture) in [(0, HEAD_AT_DOT_0), (750, HEAD_AT_DOT_9)] {
            let mut spinning = draw(&snapshot, SLATE_SPINNER_DELAY_MS + elapsed);
            assert_picture(&spinning.canvas(), (116, 14), &picture, &legend, "ring");
            spinning.assert_filled(94..=115, 13..=20, BLACK);
        }
    }
}

// -- The window -----------------------------------------------------------------

#[test]
fn the_scrollbar_runs_the_height_of_the_list() {
    let bar = |total, scroll| {
        let mut snapshot = six(row(PLAYING, ["", ""], [0, 0], ""));
        snapshot.slate.total = total;
        snapshot.slate.scroll = scroll;
        let mut drawn = draw(&snapshot, 0);
        drawn.assert_filled(124..=124, 1..=62, BLACK);
        let thumb: Vec<i32> = (1..63).filter(|&y| drawn.at(125, y) == PRIMARY).collect();
        for y in 1..63 {
            let want = match (thumb.contains(&y), (2..=61).contains(&y) && total > 6) {
                (true, _) => PRIMARY,
                (false, true) => SECONDARY,
                (false, false) => BLACK,
            };
            drawn.assert_filled(125..=126, y..=y, want);
        }
        Some((*thumb.first()?, *thumb.last()?))
    };
    assert_eq!(bar(6, 0), None, "a list that fits");
    // 60 * 6 / 7 = 51 rows of thumb, 9 of travel.
    assert_eq!(bar(7, 0), Some((2, 52)));
    assert_eq!(bar(7, 1), Some((11, 61)));
    // 60 * 6 / 32 = 11.
    assert_eq!(bar(32, 0), Some((2, 12)));
    assert_eq!(bar(32, 26), Some((51, 61)));
    // The thumb stops shrinking at 4 rows.
    assert_eq!(bar(255, 0), Some((2, 5)));
    assert_eq!(bar(255, 249), Some((58, 61)));
}

#[test]
fn a_short_list_sits_in_the_middle() {
    for (count, top) in [(1, 27), (2, 22), (3, 17), (4, 12), (5, 7), (6, 2)] {
        let rows = vec![row(PLAYING, ["", ""], [0, 0], ""); count];
        let mut drawn = draw(&in_phase(listing(&rows), 0, SlatePhase::Resting), 0);
        let chips: Vec<i32> = (0..HEIGHT).filter(|&y| drawn.at(7, y) == AWAY).collect();
        assert_eq!(chips.first(), Some(&(top + 2)), "{count} rows");
        assert_eq!(chips.len(), count * 6);
        assert_eq!(drawn.line(top, ACCENT), 119, "{count} rows");
    }
}

/// The outer ring stays dark whatever is framed and however far a phase has
/// run ([`draw`] looks at every pixel of it).
#[test]
fn nothing_ever_reaches_the_outer_ring() {
    let mut snapshot = six(row(PLAYING, ["QQQQQQQQ", "QQQQQQQQ"], [888; 2], "F/2OT"));
    snapshot.slate.total = 48;
    let since = START;
    for cursor in 0..6 {
        for phase in [
            SlatePhase::Resting,
            SlatePhase::Dwelling { since },
            SlatePhase::Loading { since },
            SlatePhase::Moving {
                from: Some(5 - cursor),
                at: since,
            },
        ] {
            let snapshot = in_phase(snapshot.clone(), cursor, phase);
            for elapsed in (0..1_500).step_by(50) {
                draw(&snapshot, elapsed);
            }
        }
    }
}

// -- Its place among the screens --------------------------------------------------

/// The menu over the list over the mode.
#[test]
fn the_list_covers_the_mode_and_the_menu_covers_the_list() {
    let mut snapshot = six(row(PLAYING, ["HH", "HH"], [3, 2], "Q3"));
    snapshot.mode = Mode::Idle;
    let render = |snapshot: &ScoreboardSnapshot| {
        let mut pixels = picture::frame();
        let scene = Scene {
            snapshot,
            prepared: &PreparedView::new(),
            settings: &RenderSettings::new(),
            logos: Logos::new(&[]),
            now: WallMs(START),
            view: FrameElapsed(0),
            play: FrameElapsed(0),
        };
        frame::render(&mut Canvas::new(&mut pixels, WIDTH, HEIGHT), &scene);
        pixels
    };
    assert_eq!(render(&snapshot), draw(&snapshot, 0).0);

    snapshot.menu.active = true;
    let over_the_list = render(&snapshot);
    snapshot.slate.active = false;
    assert_eq!(over_the_list, render(&snapshot));
}

#[test]
fn the_list_keeps_redrawing_whatever_is_underneath() {
    let mut snapshot = six(row(PLAYING, ["HH", "HH"], [3, 2], "Q3"));
    snapshot.mode = Mode::Idle;
    let mut memo = SkipMemo::new();
    for tick in 0..5 {
        assert!(memo.should_render(&snapshot, WallMs(tick * 50)));
    }
    snapshot.slate.active = false;
    assert!(!memo.should_render(&snapshot, WallMs(300)));
}
