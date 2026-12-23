//! The on-screen list, driven through the real [`Course`] by a loop that keeps
//! the firmware's order of calls and takes time over its requests.
//!
//! What is checked is what a person sees: [`Panel`] is read back from the
//! store at each publish, menu over list over mode, as the renderer reads it.

mod common;

use std::collections::VecDeque;

use common::{game, rowless, sources};
use scoreboard_model::browse::{
    IDLE_LIST_MS, IDLE_MIN_ROTATION_MS, IDLE_PATIENCE_MS, IDLE_REST_MS, LIST_PATIENCE_MS,
};
use scoreboard_model::poll::{
    Answer, Course, Due, PIN_ABSENCE_MS, Pace, PollError, SkipKind, SkipVerdict, TURN_HOLD_MS,
    TURN_SETTLE_MS, Target, Tick, Turned, Verdict, Wake,
};
use scoreboard_model::slate::Settled;
use scoreboard_model::snapshot::{
    InningArrow, MenuMark, SLATE_DWELL_MS, SLATE_FADE_MS, SLATE_ROWS, SlatePhase, SlateState,
};
use scoreboard_model::{
    FailureTracker, ListSink, LocalClock, Logos, MenuRowInput, Mode, PregameInput,
    PregameSideInput, Rgb888, Sport, Store,
};
use scoreboard_wire::GameState::{self, Final, Live, Pregame};
use scoreboard_wire::games::Game;

const POLL_MS: u64 = 30_000;
const ROTATION_MS: u64 = 60_000;
/// The quiet period a unit ships with (`quiet_refresh_seconds`).
const QUIET_MS: u64 = 5 * 60 * 1_000;
const PACE: Pace = Pace {
    rotation_ms: ROTATION_MS,
    quiet_ms: QUIET_MS,
};
const CLOCK: LocalClock = LocalClock {
    now_epoch_s: 1_772_323_200,
    utc_offset_s: Some(-18_000),
};

/// What is on the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Panel {
    Card(String),
    List(View),
    Menu,
    Error,
    NoGames,
    Other,
}

/// The list as it was published. Games are told apart by the away team, which
/// these tests name after them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct View {
    rows: Vec<String>,
    scores: Vec<u16>,
    framed: Option<String>,
    phase: SlatePhase,
    scroll: u8,
    total: u8,
}

type Input = Box<dyn FnOnce(&mut Board)>;

/// The poll loop, its backend and a person, on one clock.
struct Board {
    course: Course,
    store: Store,
    failures: FailureTracker,
    now: u64,
    poll_ms: u64,
    pace: Pace,
    /// How long each request takes. A pass over the lists is one here.
    latency: u64,
    lists: [Vec<(GameState, &'static str, u16)>; 2],
    /// Listed without a row.
    rowless: Vec<&'static str>,
    lists_up: bool,
    details_up: bool,
    gone: Vec<&'static str>,
    inputs: VecDeque<(u64, Input)>,
    asked: Vec<(u64, String)>,
    passes: Vec<u64>,
    published: Vec<(u64, Panel)>,
    ticks: Vec<(u64, Tick)>,
}

impl Board {
    fn new(first: &[(GameState, &'static str)], second: &[(GameState, &'static str)]) -> Board {
        let scored = |games: &[(GameState, &'static str)]| {
            games.iter().map(|&(state, id)| (state, id, 1)).collect()
        };
        let mut course = Course::new();
        course.set_sources(&sources()[..2]);
        Board {
            course,
            store: Store::new(),
            failures: FailureTracker::new(),
            now: 0,
            poll_ms: 0,
            pace: PACE,
            latency: 100,
            lists: [scored(first), scored(second)],
            rowless: Vec::new(),
            lists_up: true,
            details_up: true,
            gone: Vec::new(),
            inputs: VecDeque::new(),
            asked: Vec::new(),
            passes: Vec::new(),
            published: Vec::new(),
            ticks: Vec::new(),
        }
    }

    /// Something happens at this time. In order of time.
    fn at(&mut self, ms: u64, input: impl FnOnce(&mut Board) + 'static) {
        assert!(self.inputs.back().is_none_or(|(last, _)| *last <= ms));
        self.inputs.push_back((ms, Box::new(input)));
    }

    fn turn_at(&mut self, ms: u64, clicks: i32) {
        self.at(ms, move |board| {
            board.course.turn(clicks, board.now);
            board.publish();
        });
    }

    /// A short press of the knob, or of the pin button.
    fn press_at(&mut self, ms: u64) {
        self.at(ms, |board| {
            if !board.course.list_pressed(true, board.now) {
                board.course.toggle_pin();
            }
            board.publish();
        });
    }

    /// A short press of the skip button.
    fn skip_at(&mut self, ms: u64) {
        self.at(ms, |board| {
            if !board.course.list_pressed(false, board.now) {
                board.course.skip(SkipKind::Game);
            }
            board.publish();
        });
    }

    fn open_menu_at(&mut self, ms: u64) {
        self.at(ms, |board| {
            let row = MenuRowInput {
                label: "MLB",
                mark: MenuMark::Checkbox(true),
                source: 0,
            };
            board.store.set_menu(&[row], 0, -1, 0, board.now);
            board.publish();
        });
    }

    fn close_menu_at(&mut self, ms: u64) {
        self.at(ms, |board| {
            board.store.clear_menu();
            board.publish();
        });
    }

    fn publish(&mut self) {
        self.course.show_list(&mut self.store, CLOCK, self.now);
        let panel = self.panel();
        self.published.push((self.now, panel));
    }

    fn panel(&self) -> Panel {
        let snapshot = self.store.snapshot();
        if snapshot.menu.active {
            return Panel::Menu;
        }
        let slate = &snapshot.slate;
        if slate.active {
            let name = |index: usize| slate.rows[index].abbreviations[0].to_string();
            return Panel::List(View {
                rows: (0..slate.rows.len()).map(name).collect(),
                scores: slate.rows.iter().map(|row| row.scores[0]).collect(),
                framed: slate.cursor.map(|row| name(usize::from(row))),
                phase: slate.phase,
                scroll: slate.scroll,
                total: slate.total,
            });
        }
        match snapshot.mode {
            Mode::Error => Panel::Error,
            Mode::NoGames => Panel::NoGames,
            mode if mode.is_game() => Panel::Card(snapshot.game_id.to_string()),
            _ => Panel::Other,
        }
    }

    fn view(&self) -> View {
        match self.panel() {
            Panel::List(view) => view,
            panel => panic!("no list at {}: {panel:?}", self.now),
        }
    }

    fn framed(&self) -> String {
        self.view().framed.expect("a frame")
    }

    /// Time passes, asleep or with a request out: what a person does is heard
    /// and the list keeps its own time. Asleep, it stops early for a tick.
    fn pass(&mut self, until: u64, asleep: bool) {
        loop {
            let mut next = until;
            if asleep {
                match self.course.wake(self.poll_ms) {
                    Wake::Now => return,
                    Wake::At(at) => next = next.min(at),
                }
            }
            let input = self.inputs.front().map(|(at, _)| *at);
            let list = self.course.list_deadline();
            for at in [input, list].into_iter().flatten() {
                next = next.min(at);
            }
            self.now = self.now.max(next);
            if input.is_some_and(|at| at <= self.now) {
                let (_, input) = self.inputs.pop_front().unwrap();
                input(self);
            } else if list.is_some_and(|at| at <= self.now) {
                self.publish();
                assert_ne!(
                    self.course.list_deadline(),
                    list,
                    "a deadline that is met is not asked for again"
                );
            } else {
                return;
            }
        }
    }

    fn request(&mut self) {
        self.pass(self.now + self.latency, false);
    }

    /// Run the loop up to this time.
    fn run(&mut self, until: u64) {
        while self.now < until {
            self.pass(until, true);
            let due = match self.course.wake(self.poll_ms) {
                Wake::Now => true,
                Wake::At(at) => at <= self.now,
            };
            if due && self.now < until {
                let began = self.now;
                let failed = self.tick();
                let finished = self.course.finish();
                if failed {
                    self.course.doubt();
                    let failure = self.failures.record_failure(began, &PollError::Timeout);
                    if let Some(screen) = failure.screen {
                        screen.commit(&mut self.store);
                    }
                } else if finished.tick == Tick::Polled {
                    self.failures.record_success();
                    self.course.poll_worked();
                }
                self.ticks.push((began, finished.tick));
                self.publish();
                self.poll_ms = self.now + POLL_MS;
            }
        }
    }

    /// Returns whether it failed.
    fn tick(&mut self) -> bool {
        let plan = self.course.begin(self.now, self.pace);
        self.publish();
        let began = self.now;
        if plan.lists().is_some() {
            self.passes.push(self.now);
            self.request();
            if self.lists_up {
                for (source, games) in self.lists.iter().enumerate() {
                    let mut update = self.course.update_source(source as u8);
                    for &(state, id, score) in games {
                        let listed: Game<'_> = if self.rowless.contains(&id) {
                            rowless(state, id)
                        } else {
                            game(state, id, (id, "HOME"), score)
                        };
                        update.entry(listed);
                    }
                }
            }
            if self.course.listed(plan, self.lists_up, began).is_none() {
                return true;
            }
            self.publish();
        }
        let (source, id) = match self.course.target() {
            Target::Game(entry) => (entry.source, entry.id.to_string()),
            Target::Turning | Target::Settled => return false,
            Target::NoGames => {
                self.store.set_mode(Mode::NoGames);
                return false;
            }
        };
        self.asked.push((self.now, id.clone()));
        self.request();
        if !self.details_up {
            return true;
        }
        let answer = if self.gone.contains(&id.as_str()) {
            Answer::Gone
        } else {
            Answer::Found
        };
        if self.course.answered(source, &id, answer) == Verdict::Drop {
            self.store.lift_error();
            return false;
        }
        let side = PregameSideInput {
            abbreviation: "AAA",
            record: None,
            line: "",
            color: Rgb888::WHITE,
        };
        let card = PregameInput {
            sport: Sport::Mlb,
            game_id: &id,
            start_time: 0,
            info_primary: "",
            info_secondary: "",
            temperature: None,
            away: side,
            home: side,
        };
        self.store
            .commit_pregame(&card, Logos::default(), self.now, CLOCK);
        self.course.committed(source, &id, Pregame);
        false
    }

    /// The board's place, whatever is on the panel.
    fn place(&self) -> &str {
        self.course.slate().current().unwrap().id
    }

    fn pinned(&self) -> bool {
        self.course.slate().locked()
    }

    fn asked_since(&self, ms: u64) -> Vec<&str> {
        self.asked
            .iter()
            .filter(|(at, _)| *at >= ms)
            .map(|(_, id)| id.as_str())
            .collect()
    }

    /// The panels published from `ms`, one for each change.
    fn seen_since(&self, ms: u64) -> Vec<(u64, Panel)> {
        let mut seen: Vec<(u64, Panel)> = Vec::new();
        for (at, panel) in self.published.iter().filter(|(at, _)| *at >= ms) {
            if seen.last().is_none_or(|(_, last)| last != panel) {
                seen.push((*at, panel.clone()));
            }
        }
        seen
    }
}

fn card(id: &str) -> Panel {
    Panel::Card(id.to_string())
}

const NAMES: [&str; 12] = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"];

/// `count` games in one league, `a` on the panel.
fn day(state: GameState, count: usize) -> Board {
    let games: Vec<_> = NAMES[..count].iter().map(|&id| (state, id)).collect();
    let mut board = Board::new(&games, &[]);
    board.run(1_000);
    assert_eq!(board.panel(), card("a"));
    board
}

// -- Opening, and moving the frame -------------------------------------------

#[test]
fn a_click_opens_the_list_one_row_from_the_game_showing_and_fetches_nothing() {
    for (clicks, framed) in [(1, "b"), (-1, "h"), (3, "d")] {
        let mut board = day(Live, 8);
        board.turn_at(2_000, clicks);
        board.run(2_000 + SLATE_DWELL_MS - 1);
        let view = board.view();
        assert_eq!(view.framed.as_deref(), Some(framed), "{clicks}");
        assert_eq!(view.phase, SlatePhase::Dwelling { since: 2_000 });
        assert_eq!(view.total, 8);
        assert_eq!(board.asked_since(2_000), [""; 0]);
        assert_eq!(board.place(), "a", "the board has not moved");
        assert!(!board.pinned());
    }
}

#[test]
fn the_window_opens_two_rows_above_the_game_showing_and_follows_the_frame() {
    let mut board = day(Live, 12);
    let steps = [
        // Down to the fifth row, and then the list moves.
        (1, "b", 0),
        (3, "e", 0),
        (1, "f", 1),
        (1, "g", 2),
        // The end: the last row is the last game, with nothing below it.
        (4, "k", 6),
        (1, "l", 6),
        (1, "a", 0),
        (-1, "l", 6),
        // Up to the second row, and then the list moves.
        (-4, "h", 6),
        (-1, "g", 5),
        (-1, "f", 4),
    ];
    for (step, &(clicks, framed, scroll)) in steps.iter().enumerate() {
        let now = 2_000 + step as u64 * 100;
        board.turn_at(now, clicks);
        board.run(now + 50);
        let view = board.view();
        assert_eq!(
            (view.framed.as_deref(), view.scroll),
            (Some(framed), scroll)
        );
        assert_eq!(view.rows.len(), SLATE_ROWS);
        assert_eq!(view.phase, SlatePhase::Dwelling { since: now });
    }

    // From the middle of the day.
    let mut board = day(Live, 12);
    board.turn_at(2_000, 5);
    board.run(5_000);
    assert_eq!(board.panel(), card("f"));
    board.turn_at(6_000, 1);
    board.run(6_050);
    assert_eq!((board.framed().as_str(), board.view().scroll), ("g", 3));
}

#[test]
fn games_without_a_row_are_not_stopped_on_and_can_be_left() {
    let mut board = Board::new(&[(Live, "a"), (Live, "b"), (Live, "c"), (Live, "d")], &[]);
    board.rowless = vec!["a", "c"];
    board.run(1_000);
    assert_eq!(board.panel(), card("a"));
    board.turn_at(2_000, 1);
    board.run(2_100);
    assert_eq!(board.view().rows, ["b", "d"]);
    assert_eq!(board.framed(), "b");
    board.turn_at(2_200, 1);
    board.run(2_300);
    assert_eq!(board.framed(), "d");
    board.turn_at(2_400, 1);
    board.run(2_500);
    assert_eq!(board.framed(), "b", "and wraps");

    // Back from a game without a row is the row before it.
    let mut board = Board::new(&[(Live, "a"), (Live, "b"), (Live, "c")], &[]);
    board.rowless = vec!["a"];
    board.run(1_000);
    board.turn_at(2_000, -1);
    board.run(2_100);
    assert_eq!(board.framed(), "c");
}

#[test]
fn from_a_held_game_right_is_the_first_row_and_left_the_last() {
    for (clicks, framed) in [(1, "b"), (-1, "d"), (2, "c")] {
        let mut board = day(Live, 4);
        board.press_at(2_000);
        board.lists[0].remove(0);
        board.gone.push("a");
        board.run(100_000);
        assert!(board.course.slate().held());
        board.turn_at(100_100, clicks);
        board.run(100_200);
        assert_eq!(board.view().rows, ["b", "c", "d"]);
        assert_eq!(board.framed(), framed);
        assert!(board.course.slate().held(), "looking is not leaving");
    }
}

#[test]
fn a_day_without_rows_has_no_list_to_open() {
    let mut board = Board::new(&[(Live, "a"), (Live, "b")], &[]);
    board.rowless = vec!["a", "b"];
    board.run(1_000);
    assert_eq!(board.course.turn(1, 1_000), Turned::Nowhere);
    assert_eq!(board.course.due(), Due::Later);
    assert!(!board.course.list_open());
    assert!(!board.pinned());
}

#[test]
fn a_rows_states_are_told_apart_and_its_text_is_folded_for_the_font() {
    let mut course = Course::new();
    course.set_sources(&sources()[..1]);
    let plan = course.begin(0, PACE);
    let plain = |state, id| game(state, id, ("MTL", "NY"), 3);
    let mut update = course.update_source(0);
    update.entry(Game {
        arrow: Some(InningArrow::Up),
        ..game(Live, "1", ("Čelik", "NY"), 3)
    });
    update.entry(Game {
        stopped: true,
        ..plain(Live, "2")
    });
    update.entry(plain(Pregame, "3"));
    update.entry(plain(Final, "4"));
    update.entry(Game {
        called_off: true,
        ..plain(Final, "5")
    });
    drop(update);
    course.listed(plan, true, 0);
    course.committed(0, "1", Live);
    course.turn(1, 1_000);
    let mut store = Store::new();
    course.show_list(&mut store, CLOCK, 1_000);

    let rows = &store.snapshot().slate.rows;
    let states: Vec<_> = rows.iter().map(|row| row.state).collect();
    assert_eq!(
        states,
        [
            SlateState::Playing {
                arrow: Some(InningArrow::Up)
            },
            SlateState::Stopped,
            SlateState::Upcoming,
            SlateState::Final,
            SlateState::CalledOff,
        ]
    );
    assert_eq!(rows[0].abbreviations, ["Celik", "NY"]);
    assert_eq!(rows[0].scores, [3, 0]);
    let team = Rgb888::from(scoreboard_wire::TeamColors {
        primary: 0x00FF_8000,
        alternate: 0,
    });
    assert_eq!(rows[0].colors[0], [team.red(), team.green(), team.blue()]);
}

// -- Choosing ----------------------------------------------------------------

#[test]
fn a_rested_frame_jumps_at_the_dwell_and_not_before_and_ends_pinned() {
    let mut board = day(Live, 4);
    board.latency = 400;
    board.turn_at(2_000, 1);
    board.turn_at(2_900, 1);
    board.run(2_900 + SLATE_DWELL_MS - 1);
    assert_eq!(board.asked_since(2_000), [""; 0]);
    assert!(!board.pinned());

    let jumped = 2_900 + SLATE_DWELL_MS;
    board.run(jumped + 1_000);
    assert_eq!(board.asked_since(2_000), ["c"], "one fetch for the gesture");
    let seen = board.seen_since(jumped);
    assert_eq!(seen.len(), 2, "loading, then the game, and nothing between");
    let (at, Panel::List(loading)) = &seen[0] else {
        panic!("{seen:?}");
    };
    assert_eq!(*at, jumped, "at once, before the answer");
    assert_eq!(loading.phase, SlatePhase::Loading { since: jumped });
    assert_eq!(loading.framed.as_deref(), Some("c"));
    assert_eq!(seen[1], (jumped + 400, card("c")));
    assert!(board.pinned());
}

#[test]
fn a_press_jumps_without_the_rest_of_the_dwell() {
    let mut board = day(Live, 4);
    board.turn_at(2_000, 2);
    board.press_at(2_300);
    // Pressed again while it loads: it is on its way, and is not unpinned.
    board.press_at(2_350);
    board.run(3_000);
    assert_eq!(board.asked_since(2_000), ["c"]);
    assert_eq!(board.asked.last().unwrap().0, 2_300);
    assert_eq!(board.panel(), card("c"));
    assert!(board.pinned());
    // And with the list closed a press is the pin's again.
    board.press_at(4_000);
    board.run(4_100);
    assert!(!board.pinned());
}

#[test]
fn a_choice_made_while_a_request_is_out_shows_at_once_and_is_fetched_next() {
    for pressed in [false, true] {
        let mut board = day(Live, 4);
        board.latency = 3_000;
        // The poll goes out at 30.1 s, for a.
        let turned = 31_000;
        board.turn_at(turned, 1);
        let chosen = if pressed {
            board.press_at(31_200);
            31_200
        } else {
            turned + SLATE_DWELL_MS
        };
        board.run(37_000);
        let shown = board.seen_since(chosen);
        let (at, Panel::List(view)) = &shown[0] else {
            panic!("{shown:?}");
        };
        assert_eq!(*at, chosen, "a's request is out until 33.1 s");
        assert_eq!(view.phase, SlatePhase::Loading { since: chosen });
        assert_eq!(board.asked_since(30_000), ["a", "b"]);
        assert_eq!(board.panel(), card("b"));
        assert!(
            !board
                .seen_since(turned)
                .iter()
                .any(|(_, panel)| *panel == card("a")),
            "a's answer does not flash past"
        );
    }
}

#[test]
fn a_turn_while_a_game_loads_takes_it_back_to_the_list() {
    let mut board = day(Live, 4);
    board.latency = 1_000;
    board.turn_at(2_000, 1);
    let jumped = 2_000 + SLATE_DWELL_MS;
    board.turn_at(jumped + 500, 1);
    board.run(jumped + 1_100);
    assert_eq!(board.framed(), "c");
    assert_eq!(
        board.view().phase,
        SlatePhase::Dwelling {
            since: jumped + 500
        }
    );
    assert_eq!(board.place(), "a");
    board.run(jumped + 500 + SLATE_DWELL_MS + 1_100);
    assert_eq!(board.asked_since(2_000), ["b", "c"]);
    assert_eq!(board.panel(), card("c"));
    assert!(!board.seen_since(0).contains(&(jumped + 1_000, card("b"))));
}

#[test]
fn a_lone_game_can_be_chosen_and_is_fetched_again() {
    let mut board = day(Live, 1);
    board.turn_at(2_000, 1);
    board.run(4_000);
    assert_eq!(board.asked_since(2_000), ["a"]);
    assert_eq!(board.panel(), card("a"));
    assert!(board.pinned());
}

#[test]
fn a_game_chosen_from_the_list_gets_a_whole_dwell_once_released() {
    let mut board = day(Live, 3);
    board.turn_at(50_000, 1);
    let jumped = 50_000 + SLATE_DWELL_MS;
    board.press_at(jumped + 1_000);
    board.run(jumped + ROTATION_MS);
    assert_eq!(board.panel(), card("b"));
    board.run(jumped + ROTATION_MS + POLL_MS);
    assert_eq!(board.panel(), card("c"));
}

// -- A choice that cannot be had ---------------------------------------------

#[test]
fn a_jump_that_fails_gives_the_list_back_for_ten_seconds_and_does_not_try_again() {
    // By a request that fails, and by a game that is not there.
    for gone in [false, true] {
        let mut board = day(Live, 4);
        board.turn_at(2_000, 1);
        let jumped = 2_000 + SLATE_DWELL_MS;
        if gone {
            board.gone.push("b");
        } else {
            board.at(jumped, |board| board.details_up = false);
        }
        board.run(jumped + 50);
        let failed = jumped + 100;
        board.run(failed + LIST_PATIENCE_MS - 1);
        let view = board.view();
        assert_eq!(view.phase, SlatePhase::Resting, "nothing drains");
        assert_eq!(view.framed.as_deref(), Some("b"), "the frame where it was");
        assert_eq!(board.asked_since(2_000), ["b"]);
        assert_eq!(board.place(), "a");
        assert!(!board.pinned(), "rotating before, rotating after");
        assert_eq!(board.course.wake(board.poll_ms), Wake::At(board.poll_ms));

        board.run(failed + LIST_PATIENCE_MS + 10);
        assert_eq!(board.panel(), card("a"));
        assert_eq!(board.seen_since(failed + 1)[0].0, failed + LIST_PATIENCE_MS);
        // The card goes on being polled.
        board.details_up = true;
        board.run(failed + POLL_MS + 500);
        assert_eq!(board.asked_since(2_000), ["b", "a"]);
    }
}

#[test]
fn after_a_failed_jump_a_press_tries_again_and_a_turn_chooses_again() {
    let failed = 2_000 + SLATE_DWELL_MS + 100;
    let set_up = || {
        let mut board = day(Live, 4);
        board.details_up = false;
        board.turn_at(2_000, 1);
        board.at(failed + 1, |board| board.details_up = true);
        board
    };
    let mut board = set_up();
    board.press_at(failed + 9_000);
    board.run(failed + 9_500);
    assert_eq!(board.asked_since(2_000), ["b", "b"]);
    assert_eq!(board.panel(), card("b"));

    let mut board = set_up();
    board.turn_at(failed + 9_000, 1);
    board.run(failed + 9_000 + SLATE_DWELL_MS + 500);
    assert_eq!(board.asked_since(2_000), ["b", "c"]);
    assert_eq!(board.panel(), card("c"));
}

#[test]
fn a_failed_jump_off_a_held_game_goes_back_to_holding_it() {
    let mut board = day(Live, 3);
    board.press_at(2_000);
    board.lists[0].remove(0);
    board.gone = vec!["a", "b"];
    board.run(100_000);
    board.turn_at(100_100, 1);
    board.run(130_000);
    assert!(board.course.slate().held());
    assert_eq!(board.place(), "a");
    assert_eq!(board.panel(), card("a"));
    board.run(100_100 + PIN_ABSENCE_MS - 60_000);
    assert!(board.pinned());
}

/// How a jump can come to nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Undone {
    Fails,
    Gone,
    /// Taken back by a turn, and the list then closed by the menu.
    TakenBack,
    /// It fails with the menu over it.
    FailsUnderTheMenu,
    GoneUnderTheMenu,
    /// A league skip goes on from the game on the panel instead.
    Skipped,
}

const UNDONE: [Undone; 6] = [
    Undone::Fails,
    Undone::Gone,
    Undone::TakenBack,
    Undone::FailsUnderTheMenu,
    Undone::GoneUnderTheMenu,
    Undone::Skipped,
];

/// Undo the jump to `b` that a person makes at `jumped`. The list is closed
/// and the loop has ticked by twelve seconds later.
fn undo(board: &mut Board, jumped: u64, how: Undone) {
    board.latency = 1_000;
    match how {
        Undone::Fails | Undone::FailsUnderTheMenu => {
            board.at(jumped + 10, |board| board.details_up = false);
        }
        Undone::Gone | Undone::GoneUnderTheMenu => {
            board.at(jumped + 10, |board| board.gone.push("b"));
        }
        Undone::TakenBack => board.turn_at(jumped + 200, 1),
        Undone::Skipped => board.at(jumped + 200, |board| {
            assert_eq!(board.course.skip(SkipKind::League), SkipVerdict::Armed);
            board.publish();
        }),
    }
    if matches!(
        how,
        Undone::TakenBack | Undone::FailsUnderTheMenu | Undone::GoneUnderTheMenu
    ) {
        board.open_menu_at(jumped + 300);
        board.close_menu_at(jumped + 5_000);
    }
    board.at(jumped + 5_001, |board| board.details_up = true);
    board.run(jumped + 12_000);
    assert!(!board.course.list_open(), "{how:?}");
}

#[test]
fn a_jump_that_comes_to_nothing_leaves_the_pin_as_it_was() {
    for how in UNDONE {
        for pinned in [false, true] {
            let mut board = day(Live, 4);
            if pinned {
                board.press_at(1_500);
            }
            board.turn_at(2_000, 1);
            undo(&mut board, 2_000 + SLATE_DWELL_MS, how);
            assert_eq!(board.pinned(), pinned, "{how:?}");
            // The skip steps, and from the game on the panel.
            let on = if how == Undone::Skipped { "b" } else { "a" };
            assert_eq!(board.place(), on, "{how:?} {pinned}");
            assert_eq!(board.panel(), card(on), "{how:?} {pinned}");

            board.gone.clear();
            board.run(3 * ROTATION_MS);
            assert_eq!(board.panel() == card(on), pinned, "{how:?} {pinned}");
        }
    }
}

#[test]
fn a_press_on_the_idle_list_that_comes_to_nothing_leaves_the_board_rotating() {
    let pressed = ROTATION_MS - IDLE_LIST_MS + IDLE_REST_MS + 100;
    for how in UNDONE {
        let mut board = day(Final, 4);
        board.press_at(pressed);
        undo(&mut board, pressed, how);
        assert!(!board.pinned(), "{how:?}");
        board.gone.clear();
        let on = board.panel();
        board.run(pressed + 3 * ROTATION_MS);
        assert!(
            board
                .seen_since(pressed + 12_000)
                .iter()
                .any(|(_, panel)| matches!(panel, Panel::Card(_)) && *panel != on),
            "{how:?}"
        );
    }
}

#[test]
fn a_jump_off_a_held_game_that_comes_to_nothing_does_not_start_its_hours_again() {
    for how in UNDONE {
        if how == Undone::Skipped {
            continue;
        }
        let mut board = day(Live, 3);
        board.press_at(2_000);
        board.at(3_000, |board| {
            board.lists[0].remove(0);
            board.gone.push("a");
        });
        board.run(20 * 60_000);
        assert!(board.course.slate().held());
        let looked = *board
            .passes
            .iter()
            .find(|at| **at > 3_000)
            .expect("a pass that found it gone");

        // Two hours in, on to the game that is first in the list.
        let turned = 2 * 60 * 60_000;
        board.run(turned - 100);
        board.turn_at(turned, 1);
        undo(&mut board, turned + SLATE_DWELL_MS, how);
        assert!(board.course.slate().held(), "{how:?}");
        assert!(board.pinned(), "{how:?}");
        assert_eq!(board.place(), "a", "{how:?}");

        board.run(looked + PIN_ABSENCE_MS - 1_000);
        assert!(board.pinned(), "{how:?}");
        board.run(looked + PIN_ABSENCE_MS + 5 * 60_000 + 2 * POLL_MS);
        assert!(!board.pinned(), "{how:?}: counted from {looked}");
    }
}

#[test]
fn a_pin_pressed_while_a_jump_is_out_under_the_menu_is_the_persons_word() {
    let mut board = day(Live, 4);
    board.latency = 2_000;
    board.turn_at(2_000, 1);
    let jumped = 2_000 + SLATE_DWELL_MS;
    board.at(jumped + 10, |board| board.details_up = false);
    board.open_menu_at(jumped + 100);
    board.close_menu_at(jumped + 200);
    // Released, and pinned again.
    board.press_at(jumped + 300);
    board.press_at(jumped + 400);
    board.run(jumped + 3_000);
    assert_eq!(board.place(), "a");
    assert!(board.pinned());
}

// -- What takes the panel ----------------------------------------------------

#[test]
fn the_menu_closes_the_list_without_a_jump_and_without_moving_the_board() {
    let mut board = day(Live, 4);
    board.turn_at(2_000, 2);
    board.open_menu_at(2_500);
    board.close_menu_at(8_000);
    board.run(9_000);
    let seen = board.seen_since(2_400);
    assert_eq!(seen, [(2_500, Panel::Menu), (8_000, card("a"))]);
    assert_eq!(board.asked_since(2_000), [""; 0]);
    assert!(!board.pinned());
}

#[test]
fn a_game_already_loading_when_the_menu_opens_is_there_when_it_closes() {
    let mut board = day(Live, 4);
    board.latency = 500;
    board.turn_at(2_000, 1);
    board.open_menu_at(2_000 + SLATE_DWELL_MS + 100);
    board.close_menu_at(6_000);
    board.run(7_000);
    assert_eq!(board.asked_since(2_000), ["b"]);
    assert_eq!(board.panel(), card("b"));
    assert!(board.pinned());
}

#[test]
fn an_update_closes_the_list() {
    let mut board = day(Live, 4);
    board.turn_at(2_000, 1);
    board.at(2_100, |board| {
        board.store.set_updating_progress(1, "1");
        board.publish();
    });
    board.run(2_200);
    assert!(!board.course.list_open());
    assert_eq!(board.course.due(), Due::Later);
}

#[test]
fn the_error_screen_closes_the_list_and_a_turn_opens_it_over_the_error() {
    let mut board = day(Live, 4);
    board.at(20_000, |board| {
        board.lists_up = false;
        board.details_up = false;
    });
    board.run(125_000);
    assert_eq!(board.failures.streak(), 4);
    // The jump is the fifth failure: the error screen, not the list.
    board.turn_at(126_000, 1);
    board.run(126_000 + SLATE_DWELL_MS);
    assert_eq!(board.framed(), "b");
    board.run(128_000);
    assert_eq!(board.failures.streak(), 5);
    assert_eq!(board.panel(), Panel::Error);
    assert!(!board.course.list_open());

    // The network is back and nobody waits for the poll: the list opens over
    // the error, and the game that is chosen takes it down.
    board.at(129_000, |board| {
        board.lists_up = true;
        board.details_up = true;
    });
    board.turn_at(130_000, 1);
    board.run(130_100);
    assert_eq!(board.framed(), "b", "counted from the card under the error");
    board.run(132_000);
    assert_eq!(board.panel(), card("b"));
    assert_eq!(board.failures.streak(), 0);
}

#[test]
fn a_day_that_empties_closes_the_list() {
    // Under a hand, at a pinned board's own look at its lists.
    let mut board = day(Final, 3);
    board.press_at(2_000);
    let look = 300_000;
    board.at(look - 1_000, |board| {
        board.lists = [vec![], vec![]];
        board.gone = vec!["a", "b", "c"];
    });
    let mut now = look - 500;
    while now < look + 5_000 {
        board.turn_at(now, 1);
        now += 500;
    }
    board.run(look + 40_000);
    assert!(!board.course.list_open());
    // The pin holds its game, as it does with no list.
    assert_eq!(board.panel(), card("a"));

    // Unpinned, passing through.
    let mut board = day(Final, 3);
    board.at(40_000, |board| board.lists = [vec![], vec![]]);
    board.run(ROTATION_MS);
    assert_eq!(board.panel(), Panel::NoGames);
    assert!(!board.course.list_open());
}

#[test]
fn a_change_of_leagues_closes_the_list() {
    let mut board = day(Live, 3);
    board.course.turn(1, 1_000);
    board.course.set_sources(&sources()[..1]);
    assert!(!board.course.list_open());
    assert_eq!(board.course.due(), Due::Later);
    assert_eq!(board.course.list_deadline(), None);
}

// -- The board while the list is open ----------------------------------------

#[test]
fn scores_change_in_place_and_the_order_waits_for_the_list_to_close() {
    let mut board = day(Live, 3);
    // The rotation's pass goes out at 60 s and the list opens under it.
    board.latency = 500;
    board.run(59_000);
    let pass = board.poll_ms;
    board.turn_at(pass + 100, 1);
    board.lists[0] = vec![(Live, "z", 7), (Final, "a", 9), (Live, "c", 8)];
    board.run(pass + 700);
    let view = board.view();
    assert_eq!(view.rows, ["a", "b", "c"]);
    assert_eq!(view.scores, [9, 1, 8]);
    assert_eq!(view.framed.as_deref(), Some("b"));
    assert_eq!(view.phase, SlatePhase::Dwelling { since: pass + 100 });
    // Chosen, though it has left the day since. It is found, and held.
    board.run(pass + 5_000);
    assert_eq!(board.panel(), card("b"));
    assert!(board.course.slate().held());
    assert_eq!(common::order(board.course.slate()), ["c", "z", "a", "b"]);
}

#[test]
fn the_rotation_waits_for_the_hand_and_then_gives_the_card_its_dwell() {
    let mut board = day(Live, 3);
    for click in 0..80 {
        board.turn_at(40_000 + click * 500, 1);
    }
    board.open_menu_at(80_000);
    board.close_menu_at(81_000);
    board.run(80_000 + ROTATION_MS - 1_000);
    assert_eq!(board.panel(), card("a"));
    assert!(!board.pinned());
    board.run(80_000 + ROTATION_MS + POLL_MS + 1_000);
    assert_eq!(board.panel(), card("b"));
}

#[test]
fn a_knob_that_never_rests_leaves_the_card_beneath_polled() {
    let mut board = day(Live, 4);
    let began = 29_000;
    let stopped = began + 600_000;
    let mut now = began;
    while now < stopped {
        board.turn_at(now, if (now / 100).is_multiple_of(2) { 1 } else { -1 });
        now += 100;
    }
    board.run(stopped);
    let asked = board.asked_since(began);
    assert!(asked.iter().all(|id| *id == "a"), "{asked:?}");
    assert_eq!(asked.len(), 20, "ten minutes of polls");
    let first = board.asked.iter().find(|(at, _)| *at >= began).unwrap().0;
    assert_eq!(first, began + TURN_HOLD_MS);
    assert!(matches!(board.panel(), Panel::List(_)));

    board.run(stopped + 2_000);
    assert_eq!(board.asked_since(stopped).len(), 1);
    assert!(matches!(board.panel(), Panel::Card(_)));
    assert!(board.pinned());
}

#[test]
fn a_poll_that_falls_due_during_a_dwell_waits_for_it() {
    let mut board = day(Live, 4);
    let poll = board.poll_ms;
    board.turn_at(poll - 500, 1);
    board.run(poll + 2_000);
    assert_eq!(board.asked_since(2_000), ["b"]);
    assert_eq!(board.asked.last().unwrap().0, poll - 500 + TURN_SETTLE_MS);
}

// -- Nothing in play: the list between two cards -----------------------------

#[test]
fn each_step_of_an_idle_rotation_passes_through_the_list() {
    let mut board = day(Final, 8);
    let opens = ROTATION_MS - IDLE_LIST_MS;
    board.run(2 * ROTATION_MS + 1_000);

    let seen = board.seen_since(opens);
    let (at, Panel::List(first)) = &seen[0] else {
        panic!("{seen:?}");
    };
    assert_eq!(*at, opens);
    assert_eq!(first.framed.as_deref(), Some("b"));
    assert_eq!(
        first.phase,
        SlatePhase::Moving {
            from: Some(0),
            at: opens + IDLE_REST_MS
        }
    );
    // One view for the whole of it, whatever arrives beneath, and then the
    // card in one cut.
    assert_eq!(seen[1], (ROTATION_MS, card("b")));
    // The lap keeps its pace.
    assert_eq!(seen[2].0, 2 * ROTATION_MS - IDLE_LIST_MS);
    assert_eq!(seen[3], (2 * ROTATION_MS, card("c")));
    assert!(!board.pinned());

    // A rotation step's requests, and no others: one pass, one detail.
    let asked: Vec<&str> = board
        .asked
        .iter()
        .filter(|(at, _)| (opens..opens + 1_000).contains(at))
        .map(|(_, id)| id.as_str())
        .collect();
    assert_eq!(asked, ["b"]);
    assert_eq!(board.passes, [0, opens, 2 * ROTATION_MS - IDLE_LIST_MS]);
}

#[test]
fn the_wrap_fades_out_cuts_to_the_top_and_fades_in() {
    let mut board = day(Final, 8);
    // To the last game, and let go.
    board.turn_at(2_000, -1);
    board.press_at(5_000);
    let moved = 2_000 + SLATE_DWELL_MS;
    let opens = moved + ROTATION_MS - IDLE_LIST_MS;
    board.run(opens + IDLE_LIST_MS + 100);
    let seen = board.seen_since(opens);
    assert_eq!(seen.len(), 3, "{seen:?}");
    let (Panel::List(out), Panel::List(back)) = (&seen[0].1, &seen[1].1) else {
        panic!("{seen:?}");
    };
    let moves = opens + IDLE_REST_MS;
    assert_eq!((out.scroll, out.framed.as_deref()), (2, None));
    assert_eq!(
        out.phase,
        SlatePhase::Moving {
            from: Some(5),
            at: moves
        }
    );
    assert_eq!(seen[1].0, moves + SLATE_FADE_MS);
    assert_eq!((back.scroll, back.framed.as_deref()), (0, Some("a")));
    assert_eq!(
        back.phase,
        SlatePhase::Moving {
            from: None,
            at: moves + SLATE_FADE_MS
        }
    );
    assert_eq!(seen[2], (opens + IDLE_LIST_MS, card("a")));
}

#[test]
fn the_idle_list_waits_for_a_late_card() {
    let mut board = day(Final, 3);
    board.run(50_000);
    board.latency = 4_000;
    let opens = ROTATION_MS - IDLE_LIST_MS;
    board.run(opens + 1);
    let seen = board.seen_since(opens);
    assert_eq!(
        seen.len(),
        2,
        "the list, with its time long up, and the card"
    );
    assert_eq!(seen[1], (opens + 8_000, card("b")));
    // The card's time runs from when it came.
    board.latency = 100;
    board.run(opens + 7_999 + ROTATION_MS - IDLE_LIST_MS);
    assert_eq!(board.panel(), card("b"));
    board.run(opens + 8_000 + ROTATION_MS - IDLE_LIST_MS + 100);
    assert_eq!(board.framed(), "c");
}

#[test]
fn the_idle_list_gives_up_on_a_card_after_a_minute_and_does_not_cover_the_error_screen() {
    // The lists fail, or the details, or both.
    for (lists_up, details_up) in [(false, true), (true, false), (false, false)] {
        let mut board = day(Final, 4);
        board.at(50_000, move |board| {
            board.lists_up = lists_up;
            board.details_up = details_up;
        });
        let opens = ROTATION_MS - IDLE_LIST_MS;
        board.run(600_000);
        let seen = board.seen_since(opens);
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert!(matches!(seen[0], (at, Panel::List(_)) if at == opens));
        assert_eq!(seen[1], (opens + IDLE_PATIENCE_MS, card("a")));
        // Up once and it stays: with the lists out the step is owed, and tried
        // and failed, at every poll, so no poll of the old card ends the count.
        assert_eq!(seen[2].1, Panel::Error);
        assert!(board.failures.streak() > 15);
        assert!(board.ticks.len() < 25, "a tick a poll, and no more");

        board.lists_up = true;
        board.details_up = true;
        let back = board.now;
        board.run(back + 200_000);
        assert_eq!(board.failures.streak(), 0);
        let seen = board.seen_since(back + 1);
        assert_eq!(seen[0].1, Panel::Error);
        assert!(matches!(seen[1].1, Panel::Card(_)), "{seen:?}");
        assert!(
            seen.iter()
                .any(|(_, panel)| matches!(panel, Panel::List(_))),
            "and the idle list is back with the cards"
        );
    }
}

/// A board pinned to `a`, which leaves the day while the list is open and is
/// closed without a choice. Returns when.
fn vanished_under_the_list(board: &mut Board) -> u64 {
    board.press_at(2_000);
    let look = 300_000;
    board.run(look - 2_000);
    // A pinned board's own pass goes out while a hand keeps the list open.
    let mut now = look - 1_000;
    while now < look + 40_000 {
        board.turn_at(now, 1);
        now += 1_000;
    }
    board.lists[0].remove(0);
    board.gone.push("a");
    let closed = now;
    board.open_menu_at(closed);
    board.close_menu_at(closed + 1);
    board.run(closed);
    assert!(board.passes.iter().any(|at| *at > look - 1_000));
    assert!(board.course.slate().held(), "found out as the list closes");
    closed
}

#[test]
fn a_pinned_game_that_vanishes_while_the_list_is_open_is_held_for_three_hours_from_its_close() {
    let mut board = day(Live, 4);
    let closed = vanished_under_the_list(&mut board);
    board.run(closed + PIN_ABSENCE_MS - 1);
    assert_eq!(board.panel(), card("a"));
    assert!(board.pinned());

    // Let go by the first pass after the three hours, and those are five
    // minutes apart.
    board.run(closed + PIN_ABSENCE_MS + 5 * 60_000 + POLL_MS);
    assert!(!board.pinned());
    assert_ne!(board.panel(), card("a"));
}

#[test]
fn the_hours_of_a_game_that_vanished_under_the_list_count_from_the_close_and_not_the_next_pass() {
    // The same calls without the loop, so that the passes are where the test
    // puts them.
    let mut course = Course::new();
    course.set_sources(&sources()[..1]);
    let pass = |course: &mut Course, ids: &[&str], now| {
        let plan = course.begin(now, PACE);
        assert!(plan.lists().is_some(), "at {now}");
        let mut update = course.update_source(0);
        for &id in ids {
            update.entry(game(Live, id, (id, "HOME"), 0));
        }
        drop(update);
        let settled = course.listed(plan, true, now);
        course.finish();
        settled
    };
    pass(&mut course, &["a", "b"], 0);
    course.committed(0, "a", Live);
    course.toggle_pin();
    let mut store = Store::new();
    store.set_mode(Mode::Pregame);

    let looked = 300_000;
    course.turn(1, looked - 100);
    pass(&mut course, &["b"], looked);
    assert!(
        !course.slate().held(),
        "the order is the list's until it closes"
    );
    let closed = looked + 500;
    store.set_menu(&[], 0, -1, 0, closed);
    course.show_list(&mut store, CLOCK, closed);
    assert!(course.slate().held());

    // The next pass is hours later, and does not start them again.
    let settled = pass(&mut course, &["b"], closed + PIN_ABSENCE_MS - 1);
    assert_eq!(settled, Some(Settled::Absent));
    let settled = pass(&mut course, &["b"], closed + PIN_ABSENCE_MS + QUIET_MS);
    assert_eq!(settled, Some(Settled::Released));

    // And with no pass between, the first one after them lets go.
    let mut course = Course::new();
    course.set_sources(&sources()[..1]);
    pass(&mut course, &["a", "b"], 0);
    course.committed(0, "a", Live);
    course.toggle_pin();
    let mut store = Store::new();
    store.set_mode(Mode::Pregame);
    course.turn(1, looked - 100);
    pass(&mut course, &["b"], looked);
    store.set_menu(&[], 0, -1, 0, closed);
    course.show_list(&mut store, CLOCK, closed);
    let settled = pass(&mut course, &["b"], closed + PIN_ABSENCE_MS);
    assert_eq!(settled, Some(Settled::Released));
}

#[test]
fn an_idle_step_to_a_game_that_is_gone_leaves_the_old_card_up() {
    let mut board = day(Final, 3);
    board.gone.push("b");
    board.run(ROTATION_MS + 100);
    assert_eq!(board.panel(), card("a"));
    // The next step goes on past it.
    board.run(2 * ROTATION_MS + 100);
    assert_eq!(board.panel(), card("c"));
}

#[test]
fn a_game_that_starts_takes_the_rotation_at_the_refresh_that_shows_it() {
    let mut board = day(Pregame, 4);
    board.at(40_000, |board| board.lists[0][2].0 = Live);
    let opens = ROTATION_MS - IDLE_LIST_MS;
    board.run(opens + 1_000);
    assert_eq!(board.panel(), card("c"));
    assert_eq!(board.asked_since(opens), ["c"]);
    // And from there the cards cut.
    let seen = board.published.len();
    board.run(4 * ROTATION_MS);
    assert!(
        board.published[seen..]
            .iter()
            .all(|(_, panel)| *panel == card("c"))
    );
}

#[test]
fn when_the_idle_list_does_not_show() {
    type Change = fn(&mut Board);
    let cases: [(&str, Change); 5] = [
        ("a game in play", |board| board.lists[0][2].0 = Live),
        ("a pinned board", |board| board.press_at(500)),
        ("a period too short", |board| {
            board.pace.rotation_ms = IDLE_MIN_ROTATION_MS - 1;
        }),
        ("a next game without a row", |board| {
            board.rowless = vec!["b"];
        }),
        ("a unit that does not have it", |board| {
            board.course.set_idle_list(false);
        }),
    ];
    for (what, change) in cases {
        let mut board = Board::new(&[(Pregame, "a"), (Pregame, "b"), (Pregame, "c")], &[]);
        change(&mut board);
        board.run(ROTATION_MS + 1_000);
        assert!(
            board
                .published
                .iter()
                .all(|(_, panel)| !matches!(panel, Panel::List(_))),
            "{what}"
        );
    }

    // One game has nowhere to step to.
    let mut board = day(Final, 1);
    board.run(3 * ROTATION_MS);
    assert!(
        !board
            .published
            .iter()
            .any(|(_, panel)| matches!(panel, Panel::List(_)))
    );

    // And the shortest period that does.
    let mut board = day(Final, 3);
    board.pace.rotation_ms = IDLE_MIN_ROTATION_MS;
    board.run(40_000);
    assert!(
        board
            .published
            .iter()
            .any(|(_, panel)| matches!(panel, Panel::List(_)))
    );
}

#[test]
fn a_turn_takes_the_idle_list_over_from_the_row_the_frame_is_on_or_fading_to() {
    let opens = ROTATION_MS - IDLE_LIST_MS;
    for (after, lands_on) in [(IDLE_REST_MS - 1, "b"), (IDLE_REST_MS, "c")] {
        let mut board = day(Final, 5);
        board.turn_at(opens + after, 1);
        board.run(opens + after + 100);
        assert_eq!(board.framed(), lands_on);
        board.run(opens + after + SLATE_DWELL_MS + 200);
        assert_eq!(board.panel(), card(lands_on));
        assert!(board.pinned());
        board.run(3 * ROTATION_MS);
        assert_eq!(board.panel(), card(lands_on));
    }
}

#[test]
fn a_turn_before_the_next_card_has_arrived_abandons_it() {
    let mut board = day(Final, 5);
    board.run(50_000);
    board.latency = 1_000;
    let opens = ROTATION_MS - IDLE_LIST_MS;
    // While b's detail is out.
    board.turn_at(opens + 1_500, 1);
    board.open_menu_at(opens + 2_500);
    board.close_menu_at(opens + 3_000);
    board.run(opens + 3_100);
    assert_eq!(board.panel(), card("a"));
    assert_eq!(board.place(), "a");
}

#[test]
fn a_turn_while_the_idle_steps_lists_are_out_is_not_stepped_under() {
    let mut board = day(Final, 5);
    board.run(50_000);
    board.latency = 1_000;
    let opens = ROTATION_MS - IDLE_LIST_MS;
    board.turn_at(opens + 500, 1);
    board.run(opens + 1_100);
    assert_eq!(board.framed(), "b");
    assert_eq!(board.place(), "a");
}

#[test]
fn a_pin_press_on_the_idle_list_opens_the_framed_game_pinned() {
    let opens = ROTATION_MS - IDLE_LIST_MS;
    for (after, opened) in [(IDLE_REST_MS - 100, "a"), (IDLE_REST_MS, "b")] {
        let mut board = day(Final, 5);
        board.press_at(opens + after);
        board.run(opens + after + 110);
        assert_eq!(board.panel(), card(opened));
        assert!(board.pinned());
        if opened == "b" {
            assert_eq!(
                board.asked_since(opens),
                ["b"],
                "its card was under the list already"
            );
        }
        board.run(3 * ROTATION_MS);
        assert_eq!(board.panel(), card(opened));
    }
}

#[test]
fn a_skip_press_on_the_idle_list_opens_the_next_game_and_steps_once() {
    let opens = ROTATION_MS - IDLE_LIST_MS;
    // With the card under the list already, with its detail out, and with the
    // lists out before it.
    for (latency, after) in [(100, 1_000), (100, 3_000), (1_000, 1_500), (1_000, 500)] {
        let mut board = day(Final, 5);
        board.run(50_000);
        board.latency = latency;
        board.skip_at(opens + after);
        board.run(opens + after + 2 * latency + 10);
        assert_eq!(board.panel(), card("b"), "{latency} {after}");
        assert_eq!(board.asked_since(opens), ["b"], "{latency} {after}");
        assert!(!board.pinned());
        board.latency = 100;
        board.run(opens + after + 40_000);
        assert_eq!(board.panel(), card("b"), "and it has its dwell");
        board.run(opens + after + ROTATION_MS + 3_000);
        assert_eq!(board.panel(), card("c"));
    }
}

#[test]
fn a_league_skip_closes_the_idle_list_and_goes_on_from_there() {
    let mut board = Board::new(
        &[(Final, "a"), (Final, "b"), (Final, "c")],
        &[(Final, "x"), (Final, "y")],
    );
    let opens = ROTATION_MS - IDLE_LIST_MS;
    board.at(opens + 3_000, |board| {
        assert_eq!(board.course.skip(SkipKind::League), SkipVerdict::Armed);
        board.publish();
    });
    board.run(opens + 3_500);
    assert!(!board.course.list_open());
    assert_eq!(board.panel(), card("x"));
}

#[test]
fn the_menu_closes_the_idle_list_and_keeps_it_away() {
    let mut board = day(Final, 5);
    let opens = ROTATION_MS - IDLE_LIST_MS;
    board.open_menu_at(opens + 1_000);
    board.run(3 * ROTATION_MS);
    assert!(!board.course.list_open());
    assert_eq!(board.panel(), Panel::Menu);
    board.close_menu_at(3 * ROTATION_MS + 10);
    board.run(3 * ROTATION_MS + 20);
    assert!(matches!(board.panel(), Panel::Card(_) | Panel::List(_)));
}

/// Hours of a person doing anything at any time, on a network that comes and
/// goes and a day that changes. Nothing here says what should be on the panel,
/// only what must always hold.
#[test]
fn whatever_is_done_to_it_the_board_goes_on_polling_and_the_list_goes_away() {
    for seed in 1..=60u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut below = move |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound
        };
        let mut board = Board::new(
            &[(Pregame, "a"), (Pregame, "b"), (Final, "c"), (Final, "d")],
            &[(Pregame, "x"), (Final, "y"), (Final, "z")],
        );
        board.latency = 50 + below(3_000);
        let mut now = 5_000;
        let hours = 2 * 60 * 60 * 1_000;
        while now < hours {
            now += match below(4) {
                0 => below(120_000),
                1 => below(8_000),
                _ => below(1_500),
            };
            let pick = below(7) as usize;
            match below(12) {
                0..=3 => board.turn_at(now, below(9) as i32 - 4),
                4 | 5 => board.press_at(now),
                6 => board.skip_at(now),
                7 => {
                    board.open_menu_at(now);
                    now += below(10_000);
                    board.close_menu_at(now);
                }
                8 => {
                    let state = [Live, Pregame, Final][below(3) as usize];
                    board.at(now, move |board| {
                        if let Some(game) = board.lists[pick % 2].get_mut(pick / 2) {
                            game.0 = state;
                        }
                    });
                }
                9 => board.at(now, move |board| {
                    let league = &mut board.lists[pick % 2];
                    if !league.is_empty() {
                        league.rotate_left(1);
                        let (_, gone, _) = league.pop().unwrap();
                        board.gone.push(gone);
                    }
                }),
                10 => board.at(now, |board| {
                    if let Some(back) = board.gone.pop() {
                        board.lists[0].push((Final, back, 3));
                    }
                }),
                _ => {
                    board.at(now, |board| board.details_up = false);
                    now += below(200_000);
                    board.at(now, |board| board.details_up = true);
                }
            }
        }
        // With nobody there any more.
        let inputs = board.inputs.len();
        board.run(now + 3 * POLL_MS);
        assert!(board.inputs.is_empty());
        assert!(
            !matches!(
                board.panel(),
                Panel::List(View {
                    phase: SlatePhase::Dwelling { .. }
                        | SlatePhase::Loading { .. }
                        | SlatePhase::Resting,
                    ..
                })
            ),
            "seed {seed}: the list was left open"
        );

        let longest = board
            .ticks
            .windows(2)
            .map(|pair| pair[1].0 - pair[0].0)
            .max()
            .unwrap();
        // A pass over the lists and a detail, the interval, and a turn.
        let bound = 2 * board.latency + POLL_MS + TURN_HOLD_MS + SLATE_DWELL_MS;
        assert!(longest <= bound, "seed {seed}: {longest} ms with no tick");
        // And no tick after tick for nothing: every one of them is owed to the
        // clock, to the idle list or to something a person did.
        let most = (now / POLL_MS + now / (ROTATION_MS - IDLE_LIST_MS)) as usize + 2 * inputs;
        assert!(board.ticks.len() < most, "seed {seed}");
        for (at, panel) in &board.published {
            if let Panel::List(view) = panel {
                assert!(view.framed.is_some() || matches!(view.phase, SlatePhase::Moving { .. }));
                assert!(!view.rows.is_empty(), "seed {seed} at {at}");
            }
        }
    }
}

#[test]
fn the_courses_part_of_the_list_is_small() {
    // The poller's arena holds one course, and BUDGET.md counts it. It was
    // 100 B past its slate before it had a list, and 140 B before it kept a
    // clock for each league: those are 80 B of what it has gained since, and
    // the quiet period, once it became a setting, is 8.
    assert_eq!(size_of::<Course>() - scoreboard_model::Slate::SIZE, 276);
}
