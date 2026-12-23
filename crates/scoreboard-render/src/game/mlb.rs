//! Live baseball: the field and count ledger.
//!
//! The identity column carries stacked logos and scores with the inning ordinal
//! below; the data column the diamond, its base markers, and the B/S/O count
//! block; the bottom strip the pitcher and batter, in their teams' colors, when
//! nothing outranks them.

use super::{Scene, Strip};
use crate::blit::{Canvas, Slice};
use crate::font::{self, Align, Style};
use crate::generated::art;
use crate::geometry::{MLB_LIVE, PLAY_SCROLL_PAUSE_MS};
use crate::widgets::count_dots;
use crate::{BLACK, DIM_GRAY, generated, inning_arrow, screens, toast};
use scoreboard_model::Rgb888;
use scoreboard_model::snapshot::InningHalf;
use scoreboard_model::snapshot::MlbLiveView;

/// Brightness and saturation sweep for the critical-count pulse. The dots warm
/// from white toward a pale red at the peak, both channels driven off the same
/// triangle so they move in lockstep.
const PULSE_VALUE_BASE: u32 = 191;
const PULSE_VALUE_RANGE: u32 = 64;
const PULSE_SATURATION_MAX: u32 = 80;

pub fn render(canvas: &mut Canvas<'_>, scene: &Scene<'_>) {
    canvas.fill(BLACK);
    let snapshot = scene.snapshot;
    if snapshot.game_id.is_empty() {
        // No game latched yet: the idle card, still carrying toasts so button
        // feedback is not swallowed by the gap.
        screens::idle(canvas, snapshot);
        toast::overlay(canvas, snapshot, scene.now);
        return;
    }

    let view = &snapshot.mlb_live;
    let table = MLB_LIVE;
    let colors = &snapshot.ui_colors;
    let primary = colors.primary;

    super::column_dividers(canvas, scene, table.divider_x, table.separator_y);

    canvas.blit(&art::field::SPRITE.source(), table.field.x, table.field.y);
    base_markers(canvas, view);

    super::both_logos(canvas, scene, table.logo_away, table.logo_home);

    // The inning arrow: up while the away side bats, down while the home side
    // does, nothing between halves.
    match view.half {
        InningHalf::Top => inning_arrow::draw(
            canvas,
            inning_arrow::X,
            inning_arrow::UP_Y,
            true,
            inning_arrow::COLOR,
        ),
        InningHalf::Bottom => inning_arrow::draw(
            canvas,
            inning_arrow::X,
            inning_arrow::DOWN_Y,
            false,
            inning_arrow::COLOR,
        ),
        InningHalf::Middle | InningHalf::End => {}
    }

    count_block(canvas, scene, view);

    super::big_score(canvas, table.score_away, view.away_score, primary);
    super::big_score(canvas, table.score_home, view.home_score, primary);
    super::chip(canvas, table.inning, &view.inning_text, primary);

    for (slot, label) in [
        (table.ball_label, "B"),
        (table.strike_label, "S"),
        (table.out_label, "O"),
    ] {
        let mut region = canvas.slice(slot);
        font::draw_unscrolled(
            &mut region,
            label,
            Align::Left,
            Style::new(&generated::UNSCII_8, colors.secondary),
        );
    }

    // Between halves there is no batting side, so both slots go gray.
    let pitch_color = view.pitch_color.unwrap_or(DIM_GRAY);
    let bat_color = view.bat_color.unwrap_or(DIM_GRAY);

    if super::bottom_strip(canvas, scene) == Strip::Free {
        if view.has_at_bat {
            let scroll = scene.game_scroll(PLAY_SCROLL_PAUSE_MS);
            for (slot, name, color) in [
                (table.pitcher_name, &view.pitcher, pitch_color),
                (table.batter_name, &view.batter, bat_color),
            ] {
                let mut region = canvas.slice(slot);
                font::draw(
                    &mut region,
                    name,
                    Align::Center,
                    scene.view.motion(),
                    Style::new(&generated::SPLEEN_5X8, color),
                    scroll,
                );
            }
        }
        for (slot, label, color) in [
            (table.pitcher_label, "PIT", pitch_color),
            (table.batter_label, "BAT", bat_color),
        ] {
            let mut region = canvas.slice(slot);
            font::draw_unscrolled(
                &mut region,
                label,
                Align::Left,
                Style::new(&generated::UNSCII_8, color),
            );
        }
    }

    toast::overlay(canvas, snapshot, scene.now);
}

/// Balls, strikes and outs, with the critical counts pulsing.
///
/// A 3-ball, 2-strike or 2-out count warms the whole row — outline included, so
/// the ring on an unfilled dot pulses too and the row reads as one color.
fn count_block(canvas: &mut Canvas<'_>, scene: &Scene<'_>, view: &MlbLiveView) {
    let table = MLB_LIVE;
    let critical = [view.balls == 3, view.strikes == 2, view.outs == 2];
    let pulsed = critical.iter().any(|hot| *hot).then(|| {
        let triangle = crate::pulse(scene.view.0, 1000);
        let value = PULSE_VALUE_BASE + ((triangle * PULSE_VALUE_RANGE) >> 8);
        let saturation = (triangle * PULSE_SATURATION_MAX) >> 8;
        warm_red(saturation, value)
    });

    let rows: [(Slice, u8); 3] = [
        (table.ball_dots, view.balls),
        (table.strike_dots, view.strikes),
        (table.out_dots, view.outs),
    ];
    for (index, (slot, filled)) in rows.into_iter().enumerate() {
        let tint = if critical[index] { pulsed } else { None };
        count_dots(canvas, slot, filled, tint);
    }
}

/// Hue 0 at the given saturation and value.
///
/// The port of `hub75.native.pack_hsv_to_rgb565(0, s, v)`, which ships as an
/// opaque `.mpy`, without its final RGB565 packing, which the eight-bit
/// surface does not need (BACKLOG 115). At hue 0 the general conversion
/// collapses: red keeps the full value and the other two channels drop to
/// `v * (255 - s) / 255`, rounded. The rounding has no ties to break — the
/// divisor is odd, so `2 * remainder` can never equal it — which is why plain
/// round-half-up is exact here rather than merely close.
fn warm_red(saturation: u32, value: u32) -> Rgb888 {
    let dim = (value * (255 - saturation) + 127) / 255;
    Rgb888::new(value as u8, dim as u8, dim as u8)
}

/// Occupied-base markers, tinted to the batting side.
///
/// MicroPython wrote three entries into the sprite's shared palette and
/// restored them in a `finally` so a throwing blit could not leave later frames
/// tinted. The palette is copied into a local here, so there is nothing to
/// restore and nothing to leak.
///
/// The PNG's palette numbers its colours in row-major first-seen order, and
/// the marker's top-left lit pixel is body, then the highlight under it, then
/// the shade at the lower right: entries 1, 2 and 3.
fn base_markers(canvas: &mut Canvas<'_>, view: &MlbLiveView) {
    let sprite = art::base_marker::SPRITE;
    let mut palette = art::base_marker::PALETTE;
    if let Some(color) = view.bat_color {
        let (body, highlight, shade) = marker_shades(color);
        palette[1] = Some(body);
        palette[2] = Some(highlight);
        palette[3] = Some(shade);
    }
    let source = sprite.tinted(&palette);

    let bases = view.bases;
    for (occupied, at) in [bases.first, bases.second, bases.third]
        .into_iter()
        .zip(MLB_LIVE.bases)
    {
        if occupied {
            canvas.blit(&source, at.x, at.y);
        }
    }
}

/// The table's rectangles are the art's sizes: a PNG edit that resizes a
/// sprite fails the build until the table follows.
const _: () = {
    let field = art::field::SPRITE;
    assert!(MLB_LIVE.field.width == field.width && MLB_LIVE.field.height == field.height);
    let marker = art::base_marker::SPRITE;
    let mut base = 0;
    while base < MLB_LIVE.bases.len() {
        let at = MLB_LIVE.bases[base];
        assert!(at.width == marker.width && at.height == marker.height);
        base += 1;
    }
    assert!(art::base_marker::PALETTE.len() == 4);
};

/// Ball body, highlight and edge shade from the batting side's color, in the
/// relationships the original gold sprite had: the highlight is 7/8 of the way
/// to white, the shade 7/8 of the way to black.
///
/// `display._base_marker_colors` re-applied the team-color brightening here,
/// because `state.py` kept a second unbrightened copy for exactly this. The
/// model brightens once and stores the result, so this starts from the color
/// the panel will actually show.
fn marker_shades(color: Rgb888) -> (Rgb888, Rgb888, Rgb888) {
    let (red, green, blue) = (
        color.red() as u16,
        color.green() as u16,
        color.blue() as u16,
    );
    let toward_white = |channel: u16| (channel + (((255 - channel) * 7) >> 3)) as u8;
    let toward_black = |channel: u16| ((channel * 7) >> 3) as u8;
    (
        color,
        Rgb888::new(toward_white(red), toward_white(green), toward_white(blue)),
        Rgb888::new(toward_black(red), toward_black(green), toward_black(blue)),
    )
}
