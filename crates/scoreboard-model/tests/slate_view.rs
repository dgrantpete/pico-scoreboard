//! The list of games as the store publishes it: what a row's status says,
//! what closes the list, and what the view costs in RAM.

use scoreboard_model::snapshot::{
    SLATE_ROWS, SlatePhase, SlateState, SlateView, SlateViewRow, ToastKind,
};
use scoreboard_model::{LocalClock, Mode, SlateInput, SlateRowInput, StartupExit, Store};

/// Saturday 2026-02-28, 19:00 in New York.
const NOW: u32 = 1_772_323_200;
const CLOCK: LocalClock = LocalClock {
    now_epoch_s: NOW,
    utc_offset_s: Some(-18_000),
};

fn row(state: SlateState, start: u32) -> SlateRowInput<'static> {
    SlateRowInput {
        abbreviations: ["BOS", "NY"],
        scores: [78, 74],
        colors: [[1, 2, 3], [4, 5, 6]],
        start,
        status: "Q3",
        state,
    }
}

fn publish(store: &mut Store, rows: &[SlateRowInput<'_>], clock: LocalClock) {
    let input = SlateInput {
        rows,
        cursor: Some(0),
        phase: SlatePhase::Dwelling { since: 40 },
        scroll: 2,
        total: 9,
    };
    store.set_slate(input, clock);
}

/// The status a game starting at `start` is published with.
fn start_label(start: u32, clock: LocalClock) -> String {
    let mut store = Store::new();
    publish(&mut store, &[row(SlateState::Upcoming, start)], clock);
    store.snapshot().slate.rows[0].status.to_string()
}

#[test]
fn the_view_stays_inside_its_budget() {
    assert_eq!(size_of::<SlateViewRow>(), 42);
    assert_eq!(size_of::<SlateView>(), 280);
}

#[test]
fn a_published_list_is_what_it_was_given() {
    let mut store = Store::new();
    let before = store.commit_seq();
    let live = row(SlateState::Playing { arrow: None }, NOW);
    publish(&mut store, &[live; SLATE_ROWS + 1], CLOCK);

    let slate = &store.snapshot().slate;
    assert_eq!(store.commit_seq(), before + 1);
    assert!(slate.active);
    assert_eq!(slate.rows.len(), SLATE_ROWS, "only a window is published");
    assert_eq!((slate.scroll, slate.total), (2, 9));
    assert_eq!(slate.cursor, Some(0));
    assert_eq!(slate.phase, SlatePhase::Dwelling { since: 40 });
    let row = &slate.rows[0];
    assert_eq!(row.abbreviations, ["BOS", "NY"]);
    assert_eq!(row.scores, [78, 74]);
    assert_eq!(row.colors, [[1, 2, 3], [4, 5, 6]]);
    assert_eq!(row.status, "Q3", "a live game's start is not shown");
}

#[test]
fn a_game_to_come_shows_its_local_time_or_its_weekday() {
    assert_eq!(start_label(NOW, CLOCK), "7:00 PM");
    assert_eq!(start_label(NOW + 3 * 3_600 + 1_800, CLOCK), "10:30 PM");
    assert_eq!(start_label(NOW - 7 * 3_600, CLOCK), "12:00 PM");
    assert_eq!(start_label(NOW + 5 * 3_600 - 60, CLOCK), "11:59 PM");
    assert_eq!(start_label(NOW + 5 * 3_600, CLOCK), "SUN", "midnight");
    assert_eq!(start_label(NOW + 2 * 86_400, CLOCK), "MON");
}

#[test]
fn a_start_that_cannot_be_told_is_left_out() {
    assert_eq!(start_label(0, CLOCK), "");
    let unsynced = LocalClock {
        utc_offset_s: None,
        ..CLOCK
    };
    assert_eq!(start_label(NOW, unsynced), "");
}

#[test]
fn clearing_the_list_shows_the_mode_beneath_it() {
    let mut store = Store::new();
    store.finish_startup(StartupExit::Mode(Mode::Idle));
    let untouched = store.commit_seq();
    store.clear_slate();
    assert_eq!(store.commit_seq(), untouched, "nothing was open");

    publish(&mut store, &[row(SlateState::Final, NOW)], CLOCK);
    store.clear_slate();
    assert_eq!(store.commit_seq(), untouched + 2);
    assert_eq!(store.snapshot().slate, SlateView::new());
    assert_eq!(store.mode(), Mode::Idle);
}

#[test]
fn a_screen_the_board_must_show_closes_the_list() {
    type Change = fn(&mut Store);
    let closing: [(&str, Change); 4] = [
        ("error", |store| store.set_error("API ERROR", &[])),
        ("no games", |store| store.set_mode(Mode::NoGames)),
        ("download", |store| store.set_updating_progress(1, "x")),
        ("countdown", |store| store.set_updating_countdown(3)),
    ];
    let keeping: [(&str, Change); 2] = [
        ("toast", |store| store.set_toast(ToastKind::Lock, false, 1)),
        ("play", |store| {
            store.flash_play("1", "a play", 1);
        }),
    ];
    for (changes, stays_open) in [(&closing[..], false), (&keeping[..], true)] {
        for (what, change) in changes {
            let mut store = Store::new();
            publish(&mut store, &[row(SlateState::Final, NOW)], CLOCK);
            change(&mut store);
            assert_eq!(store.snapshot().slate.active, stays_open, "{what}");
        }
    }
}
