//! A turn of the knob, from the driver's report to the one fetch it is owed.
//!
//! `burst.rs` is the promise for a button: a burst of presses advances the
//! rotation once. This is the knob's, and it is a different promise, because a
//! knob's clicks are all meant: **every click moves the board, none is lost,
//! and however many there were, the game the knob stops on is fetched once.**
//!
//! No one layer keeps it. [`Position`] is what makes the clicks add up when
//! reports are written over, [`MenuController`] decides whether a turn is the
//! menu's or the board's, and [`Course`] does the rest: it walks the day and
//! list and holds the fetch until the knob has rested, and says what each tick
//! does. Each is tested where it lives. This is the three together, joined as
//! the firmware's poll loop joins them — the same calls on the same types,
//! with a stand-in where the loop has a network.

use scoreboard_input::button::Press;
use scoreboard_input::menu::{Action, Changes, Knob, MenuController, Position, Settings};
use scoreboard_model::feed::LeagueId;
use scoreboard_model::poll::{
    Answer, Course, Due, PIN_ABSENCE_MS, Pace, Plan, TURN_SETTLE_MS, Target, Turned, Verdict,
};
use scoreboard_model::{ListSink, LocalClock, Mode, Sport, Store};
use scoreboard_wire::GameState;
use scoreboard_wire::games::{Game, Row};
use scoreboard_wire::{TeamColors, TeamState};

/// The shipped rotation period and poll interval.
const ROTATION_MS: u64 = 60_000;
/// The quiet period a unit ships with (`quiet_refresh_seconds`).
const QUIET_MS: u64 = 5 * 60 * 1_000;
const PACE: Pace = Pace {
    rotation_ms: ROTATION_MS,
    quiet_ms: QUIET_MS,
};
const POLL_MS: u64 = 30_000;

const SETTINGS: Settings = Settings {
    leagues: 0b11,
    brightness: 100,
};

/// A game as its league's list sends it, its away team named after it.
fn listed(state: GameState, id: &str) -> Game<'_> {
    let team = |abbreviation| TeamState {
        abbreviation,
        score: 0,
        colors: TeamColors {
            primary: 0x00FF_8000,
            alternate: 0,
        },
    };
    Game {
        state,
        id,
        stopped: false,
        arrow: None,
        called_off: false,
        row: Some(Row {
            away: team(id),
            home: team("HOME"),
            start: 0,
            status: "",
        }),
    }
}

/// The poll loop's board, as far as a knob reaches into it, and a backend
/// behind it that writes down what it was asked.
struct Board {
    course: Course,
    store: Store,
    menu: MenuController,
    knob: Position,
    /// The setting the brightness loop would be reading.
    brightness: u8,
    saved: Option<Changes>,
    /// How many times the list was opened.
    opened: usize,
    /// What each league lists.
    lists: [Vec<(GameState, &'static str)>; 2],
    /// Games whose detail answers 404.
    gone: Vec<&'static str>,
    /// Every detail fetch, in order: the game it was for.
    fetched: Vec<String>,
    /// How many passes were made over the games lists.
    refreshes: usize,
}

impl Board {
    /// Two leagues, a game in play in each, one still to start and one
    /// finished, and a first tick behind it. In the order the board walks
    /// them: `m-live`, `n-live`, `n-pre`, `m-final`.
    fn new() -> Board {
        let mut board = Board {
            course: Course::new(),
            store: Store::new(),
            menu: MenuController::new(),
            knob: Position::new(),
            brightness: SETTINGS.brightness,
            saved: None,
            opened: 0,
            lists: [
                vec![(GameState::Live, "m-live"), (GameState::Final, "m-final")],
                vec![(GameState::Live, "n-live"), (GameState::Pregame, "n-pre")],
            ],
            gone: Vec::new(),
            fetched: Vec::new(),
            refreshes: 0,
        };
        board.course.set_sources(&[
            LeagueId::from_slug(Sport::Mlb, "mlb"),
            LeagueId::from_slug(Sport::Basketball, "nba"),
        ]);
        assert_eq!(board.tick(0), Plan::Start);
        assert_eq!(board.fetched, ["m-live"]);
        board
    }

    /// The driver reported the knob's position: `Board::turned` in the
    /// firmware.
    fn report(&mut self, position: i32, now_ms: u64) {
        let clicks = self.knob.follow(position);
        if clicks == 0 {
            return;
        }
        let action = self
            .menu
            .knob(Knob::Turn(clicks), SETTINGS, &mut self.store, now_ms);
        self.act(action, now_ms);
    }

    fn press(&mut self, press: Press, now_ms: u64) {
        let action = self
            .menu
            .knob(Knob::Press(press), SETTINGS, &mut self.store, now_ms);
        self.act(action, now_ms);
    }

    /// `Board::act` in the firmware, less the toasts and the flash.
    fn act(&mut self, action: Action, now_ms: u64) {
        match action {
            Action::Handled => {}
            Action::ToggleLock => {
                if !self.course.list_pressed(true, now_ms) {
                    self.course.toggle_pin();
                }
            }
            Action::Turn(clicks) => {
                if self.course.turn(clicks, now_ms) == Turned::Began {
                    self.opened += 1;
                }
            }
            Action::Brightness(level) => self.brightness = level,
            Action::Save(changes) => self.saved = Some(changes),
            Action::Skip | Action::SkipLeague => panic!("a knob does not skip"),
        }
        self.show_list(now_ms);
    }

    /// What comes before every publish.
    fn show_list(&mut self, now_ms: u64) {
        let clock = LocalClock {
            now_epoch_s: 0,
            utc_offset_s: None,
        };
        self.course.show_list(&mut self.store, clock, now_ms);
    }

    /// The game the list's frame is on, or `None` while the list is not in the
    /// store.
    fn framed(&self) -> Option<&str> {
        let slate = &self.store.snapshot().slate;
        let row = &slate.rows[usize::from(slate.cursor?)];
        Some(&row.abbreviations[0])
    }

    /// One tick with nothing arriving while its requests are out.
    fn tick(&mut self, now_ms: u64) -> Plan {
        self.tick_hearing(now_ms, |_| {})
    }

    /// One tick of the poll loop: `Poller::tick_inner` in the firmware, call
    /// for call. `during_detail` is what the board hears while the detail
    /// request is out.
    fn tick_hearing(&mut self, now_ms: u64, during_detail: impl FnOnce(&mut Board)) -> Plan {
        let plan = self.course.begin(now_ms, PACE);
        if plan.lists().is_some() {
            self.refreshes += 1;
            for (source, games) in self.lists.iter().enumerate() {
                let mut update = self.course.update_source(source as u8);
                for (state, id) in games {
                    update.entry(listed(*state, id));
                }
            }
            self.course
                .listed(plan, true, now_ms)
                .expect("the lists were fetched");
        }
        if let Target::Game(entry) = self.course.target() {
            let (source, id) = (entry.source, entry.id.to_string());
            self.fetched.push(id.clone());
            during_detail(self);
            let answer = if self.gone.contains(&id.as_str()) {
                Answer::Gone
            } else {
                Answer::Found
            };
            if self.course.answered(source, &id, answer) == Verdict::Keep
                && self.course.on(source, &id)
            {
                self.store.set_mode(Mode::Pregame);
                self.course.committed(source, &id, GameState::Pregame);
            }
        }
        self.course.finish();
        self.show_list(now_ms);
        plan
    }

    /// The game the board is on.
    fn shown(&self) -> &str {
        self.course
            .slate()
            .current()
            .expect("a game on the board")
            .id
    }

    fn pinned(&self) -> bool {
        self.course.slate().locked()
    }

    /// When the turning knob will have rested.
    fn rested(&self) -> u64 {
        match self.course.due() {
            Due::At(rested_ms) => rested_ms,
            due => panic!("no turn is waiting for its fetch: {due:?}"),
        }
    }
}

#[test]
fn a_spin_of_the_knob_is_one_fetch_of_the_game_it_stops_on() {
    let mut board = Board::new();

    // Three clicks, 60 ms apart, each one reported.
    let mut driver = Position::new();
    let mut now = 10_000;
    for _ in 0..3 {
        board.report(driver.turn(1), now);
        now += 60;
    }
    assert_eq!(
        board.framed(),
        Some("m-final"),
        "three games on from the first"
    );
    assert_eq!(board.opened, 1, "one list for the whole gesture");
    assert_eq!(board.shown(), "m-live", "and the board has not moved");
    assert_eq!(board.fetched, ["m-live"], "nothing fetched on the way past");

    // The knob rests, and the tick its rest brings is the fetch.
    let rested = board.rested();
    assert_eq!(rested, 10_000 + 2 * 60 + TURN_SETTLE_MS);
    assert_eq!(board.tick(rested), Plan::Jump);
    assert_eq!(board.fetched, ["m-live", "m-final"]);
    assert_eq!(board.shown(), "m-final");
    assert!(board.pinned(), "and pinned there");
    assert_eq!(board.framed(), None, "with the list gone");
    assert_eq!(
        board.refreshes, 1,
        "the lists were not refetched for a turn"
    );
    assert_eq!(board.course.due(), Due::Later);
}

#[test]
fn reports_written_over_on_the_way_cost_no_clicks() {
    let mut board = Board::new();
    // The driver counts five clicks one way and two back across seven reads;
    // the loop, busy elsewhere, sees only the last report.
    let mut driver = Position::new();
    let mut newest = 0;
    for clicks in [1, 1, 1, 1, 1, -1, -1] {
        newest = driver.turn(clicks);
    }
    board.report(newest, 5_000);
    assert_eq!(
        board.framed(),
        Some("m-final"),
        "three on, net, of four games"
    );
}

#[test]
fn a_knob_that_goes_out_and_comes_back_between_two_looks_changes_nothing() {
    let mut board = Board::new();
    let mut driver = Position::new();
    driver.turn(2);
    let back = driver.turn(-2);
    board.report(back, 5_000);
    assert_eq!(board.shown(), "m-live");
    assert!(!board.pinned(), "no turn reached the board, so no pin");
    assert_eq!(board.course.due(), Due::Later);
    assert_eq!(board.opened, 0);
}

#[test]
fn a_click_during_the_fetch_drops_that_answer_and_fetches_again() {
    let mut board = Board::new();
    let mut driver = Position::new();
    board.report(driver.turn(1), 10_000);
    let rested = board.rested();

    // The tick begins, and its request is out when the knob moves again.
    let plan = board.tick_hearing(rested, |board| {
        board.report(driver.turn(1), rested + 80);
    });
    assert_eq!(plan, Plan::Jump);
    assert_eq!(board.fetched.last().map(String::as_str), Some("n-live"));
    assert_eq!(board.framed(), Some("n-pre"));
    assert_eq!(
        board.shown(),
        "m-live",
        "the board has left the game whose answer was on its way"
    );
    assert_eq!(board.opened, 1, "the list stays up");

    let rested_again = board.rested();
    assert_eq!(rested_again, rested + 80 + TURN_SETTLE_MS);
    assert_eq!(board.tick(rested_again), Plan::Jump);
    assert_eq!(board.fetched, ["m-live", "n-live", "n-pre"]);
}

/// The rule every turn follows: positive is clockwise, and clockwise is the
/// next game in the day's order, the row below in the menu, and brighter.
/// Making clockwise come out positive is the driver's, which has one constant
/// for it; nothing from there to here changes a turn's sign.
#[test]
fn a_positive_turn_is_the_next_game_the_row_below_and_brighter() {
    let mut board = Board::new();
    let mut driver = Position::new();

    // The menu closed: on through the day's order, and back.
    assert_eq!(board.shown(), "m-live");
    board.report(driver.turn(1), 1_000);
    assert_eq!(board.framed(), Some("n-live"), "positive is the next game");
    board.report(driver.turn(1), 1_100);
    assert_eq!(board.framed(), Some("n-pre"));
    board.report(driver.turn(-1), 1_200);
    assert_eq!(
        board.framed(),
        Some("n-live"),
        "negative is the game before"
    );

    // The menu open: down the rows, and back up.
    board.press(Press::Long, 2_000);
    let row = |board: &Board| board.store.snapshot().menu.highlight;
    assert_eq!(row(&board), 0, "it opens on the top row");
    board.report(driver.turn(1), 2_100);
    assert_eq!(row(&board), 1, "positive is the row below");
    board.report(driver.turn(-1), 2_200);
    assert_eq!(row(&board), 0, "negative is the row above");

    // The brightness row holding the knob: dimmer, and brighter.
    board.press(Press::Short, 2_300);
    board.report(driver.turn(-4), 2_400);
    assert_eq!(board.brightness, 80, "negative is dimmer");
    board.report(driver.turn(1), 2_500);
    assert_eq!(board.brightness, 85, "positive is brighter");
}

#[test]
fn inside_the_menu_a_turn_moves_the_cursor_and_the_board_stays() {
    let mut board = Board::new();
    board.press(Press::Long, 1_000);
    assert!(board.menu.active());

    let mut driver = Position::new();
    board.report(driver.turn(2), 1_500);
    assert_eq!(board.store.snapshot().menu.highlight, 2);
    assert_eq!(board.shown(), "m-live");
    assert!(!board.pinned());
    assert_eq!(
        board.course.due(),
        Due::Later,
        "and no fetch is owed for it"
    );

    // Back to the brightness row. A press hands it the knob, and from then
    // on a turn is the panel's brightness and nothing else: the panel follows
    // at once, and the cursor and the board stay where they are.
    board.report(driver.turn(-2), 2_000);
    board.press(Press::Short, 2_500);
    assert_eq!(board.brightness, 100, "entering changes nothing");
    board.report(driver.turn(-5), 3_000);
    assert_eq!(board.brightness, 75);
    assert_eq!(board.store.snapshot().menu.highlight, 0);
    assert_eq!(board.shown(), "m-live");
    assert!(!board.pinned());
    assert_eq!(board.course.due(), Due::Later);
    assert_eq!(
        board.saved, None,
        "nothing is written while the menu is open"
    );

    // Three more clicks down, reported as one: the loop was busy for two of
    // the driver's reads.
    driver.turn(-1);
    driver.turn(-1);
    board.report(driver.turn(-1), 3_200);
    assert_eq!(board.brightness, 60);

    // The long press closes the menu from where it is, and that is the save.
    board.press(Press::Long, 4_000);
    assert!(!board.menu.active());
    assert_eq!(
        board.saved,
        Some(Changes {
            leagues: None,
            brightness: Some(60),
        })
    );

    // With the menu closed the knob is the board's again.
    board.report(driver.turn(1), 5_000);
    assert_eq!(board.framed(), Some("n-live"));
    assert_eq!(board.brightness, 60);
}

#[test]
fn a_press_releases_the_pin_and_the_rotation_resumes_at_its_top_after_a_full_dwell() {
    let mut board = Board::new();
    let mut driver = Position::new();
    board.report(driver.turn(3), 50_000);
    let jumped = board.rested();
    assert_eq!(board.tick(jumped), Plan::Jump);
    assert_eq!(
        board.shown(),
        "m-final",
        "a game the rotation does not visit"
    );

    // Pinned: the dwell runs out and the board stays.
    assert_eq!(board.tick(jumped + 2 * ROTATION_MS), Plan::Poll);
    assert_eq!(board.shown(), "m-final");

    // Turn again, and release the pin straight after the game arrives.
    board.report(driver.turn(-1), 200_000);
    let jumped = board.rested();
    assert_eq!(board.tick(jumped), Plan::Jump);
    assert_eq!(board.shown(), "n-pre");
    board.press(Press::Short, jumped + 1_000);
    assert!(!board.pinned());

    // The game the knob chose is not rotated away at the next poll: it gets
    // the dwell any game gets, counted from when the board moved to it.
    assert_eq!(board.tick(jumped + POLL_MS), Plan::Poll);
    assert_eq!(board.shown(), "n-pre");

    // Then the rotation takes the board back, to the first of its two games
    // and not the second.
    assert_eq!(board.tick(jumped + ROTATION_MS), Plan::Rotate);
    assert_eq!(board.shown(), "m-live");
    assert_eq!(board.tick(jumped + 2 * ROTATION_MS), Plan::Rotate);
    assert_eq!(board.shown(), "n-live");
}

#[test]
fn a_pinned_board_keeps_its_lists_fresh_and_holds_a_game_that_leaves_them() {
    let mut board = Board::new();
    let mut driver = Position::new();
    board.report(driver.turn(3), 1_000);
    assert_eq!(board.tick(board.rested()), Plan::Jump);
    assert_eq!(board.shown(), "m-final");
    assert_eq!(board.refreshes, 1);

    // Polls come and go; the lists are refreshed on their own timer and on
    // nothing else, and the board does not move.
    let mut now = POLL_MS;
    while now < QUIET_MS {
        assert_eq!(board.tick(now), Plan::Poll);
        now += POLL_MS;
    }
    assert_eq!(board.tick(now), Plan::Refresh);
    assert_eq!(board.refreshes, 2);
    assert_eq!(board.shown(), "m-final");
    assert!(board.pinned());

    // The league's day rolls over: last night's final is no longer listed
    // and its detail is gone. The pin holds the game all the same, and the
    // game is still what every poll asks for.
    board.lists[0] = vec![(GameState::Live, "m-live")];
    board.gone.push("m-final");
    now += POLL_MS;
    assert_eq!(board.tick(now), Plan::Poll);
    now += POLL_MS;
    let found_absent = now;
    assert_eq!(board.tick(now), Plan::Refresh, "one look, brought forward");
    assert!(board.pinned());
    assert!(board.course.slate().held());
    assert_eq!(board.shown(), "m-final");

    // It holds for three hours, one detail request a poll, the lists on
    // their five minutes.
    let (fetched, refreshes) = (board.fetched.len(), board.refreshes);
    let mut polls = 0;
    while now + POLL_MS < found_absent + PIN_ABSENCE_MS {
        now += POLL_MS;
        board.tick(now);
        polls += 1;
        assert!(board.pinned(), "at {now} ms");
        assert_eq!(board.shown(), "m-final");
    }
    assert_eq!(board.fetched.len(), fetched + polls);
    assert!(
        board.fetched[fetched..]
            .iter()
            .all(|game| game == "m-final")
    );
    assert_eq!(
        board.refreshes - refreshes,
        (PIN_ABSENCE_MS / QUIET_MS) as usize - 1
    );

    // Then it lets go, and the rotation is running again from a fresh dwell.
    now += POLL_MS;
    assert_eq!(board.tick(now), Plan::Refresh);
    assert!(
        !board.pinned(),
        "three hours gone: the pin went with its game"
    );
    assert_eq!(board.shown(), "m-live");
    assert_eq!(board.fetched.last().map(String::as_str), Some("m-live"));
    assert_eq!(board.tick(now + POLL_MS), Plan::Poll);
    assert_eq!(board.tick(now + ROTATION_MS), Plan::Rotate);
    assert_eq!(board.shown(), "n-live");
}

#[test]
fn a_pinned_game_that_answers_not_found_is_checked_against_the_lists_on_the_next_tick() {
    let mut board = Board::new();
    let mut driver = Position::new();
    board.report(driver.turn(3), 1_000);
    assert_eq!(board.tick(board.rested()), Plan::Jump);

    // Well inside the lists' five minutes the backend drops the game: its
    // detail answers 404 and its league stops listing it.
    board.gone.push("m-final");
    board.lists[0] = vec![(GameState::Live, "m-live")];
    assert_eq!(board.tick(POLL_MS), Plan::Poll);
    assert_eq!(board.tick(2 * POLL_MS), Plan::Refresh);
    assert!(
        board.pinned(),
        "the lists have lost it too, and the pin holds it"
    );
    assert!(board.course.slate().held());
    assert_eq!(board.shown(), "m-final");

    // One look, and the lists are back on their timer.
    assert_eq!(board.tick(3 * POLL_MS), Plan::Poll);
    assert_eq!(board.tick(4 * POLL_MS), Plan::Poll);

    // The game comes back, and the poll that never stopped puts it on the
    // panel without a turn or a press.
    board.gone.clear();
    board.lists[0] = vec![(GameState::Live, "m-live"), (GameState::Final, "m-final")];
    board.tick(5 * POLL_MS);
    assert_eq!(board.fetched.last().map(String::as_str), Some("m-final"));
    assert!(board.pinned());
}

#[test]
fn a_press_on_the_list_goes_to_the_framed_game_and_is_not_the_pins() {
    let mut board = Board::new();
    let mut driver = Position::new();
    board.report(driver.turn(1), 1_000);
    board.press(Press::Short, 1_200);
    assert_eq!(board.course.due(), Due::At(1_200), "now, not at the dwell");
    assert_eq!(board.tick(1_200), Plan::Jump);
    assert_eq!(board.shown(), "n-live");
    assert!(board.pinned());
    assert_eq!(board.framed(), None);

    // The list is gone, and the same press is the pin's.
    board.press(Press::Short, 5_000);
    assert!(!board.pinned());
}

#[test]
fn a_long_press_on_the_list_opens_the_menu_and_nothing_was_chosen() {
    let mut board = Board::new();
    let mut driver = Position::new();
    board.report(driver.turn(1), 1_000);
    board.press(Press::Long, 1_500);
    assert!(board.menu.active());
    assert_eq!(board.framed(), None);
    assert!(!board.course.list_open());
    assert_eq!(board.course.due(), Due::Later);

    // The knob is the menu's while it is open, and the board's after it: a
    // turn opens the list afresh, from the game on the panel.
    board.report(driver.turn(3), 2_000);
    assert_eq!(board.store.snapshot().menu.highlight, 3);
    board.press(Press::Long, 3_000);
    assert_eq!((board.shown(), board.pinned()), ("m-live", false));
    board.report(driver.turn(2), 4_000);
    assert_eq!(board.framed(), Some("n-pre"));
}
