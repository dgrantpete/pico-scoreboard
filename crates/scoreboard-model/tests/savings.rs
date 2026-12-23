//! What the board does not ask the backend for, and what that may not cost it.
//!
//! The real [`Course`] is driven tick by tick, league by league, by a loop that
//! makes the calls the firmware's makes and in its order, against a backend
//! whose games start and finish by the clock and whose answers are up to five
//! seconds old.

mod common;

use std::collections::VecDeque;

use common::{game, rowless};
use scoreboard_model::poll::{
    Answer, Course, LinkClock, MAX_FAILURES, PIN_ABSENCE_MS, Pace, Plan, PollError,
    SILENCE_INTERVALS, SkipKind, TURN_HOLD_MS, TURN_SETTLE_MS, Target, Tick, VANISHED_WATCH_MS,
    Verdict, Wake,
};
use scoreboard_model::slate::{START_WATCH_S, Settled};
use scoreboard_model::{
    FailureTracker, LeagueId, ListSink, LocalClock, Logos, Mode, PregameInput, PregameSideInput,
    Rgb888, Slate, Sport, Store,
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
const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
/// The wall clock at uptime 0.
const EPOCH_S: u32 = 1_772_323_200;
/// How long the backend goes on giving out what ESPN last told it.
const BACKEND_CACHE_MS: u64 = 5_000;
const NEVER: u64 = u64::MAX;

fn six_leagues() -> Vec<LeagueId> {
    ["mlb", "nba", "nhl", "nfl", "usa.1", "eng.1"]
        .map(|slug| LeagueId::from_slug(Sport::Mlb, slug))
        .to_vec()
}

/// A game, by when things happen to it, in uptime.
#[derive(Debug, Clone)]
struct Fixture {
    id: String,
    scheduled_s: u32,
    starts: u64,
    ends: u64,
    /// While its league's list and its detail leave it out.
    hidden: (u64, u64),
}

impl Fixture {
    fn state(&self, at: u64) -> GameState {
        if at >= self.ends {
            Final
        } else if at >= self.starts {
            Live
        } else {
            Pregame
        }
    }

    fn there(&self, at: u64) -> bool {
        !(self.hidden.0..self.hidden.1).contains(&at)
    }

    /// Changes every second while it is played.
    fn score(&self, at: u64) -> u16 {
        (at.clamp(self.starts, self.ends.max(self.starts)) / 1_000 % 60_000) as u16
    }
}

fn fixture(id: &str, starts: u64, ends: u64) -> Fixture {
    Fixture {
        id: id.to_string(),
        scheduled_s: EPOCH_S.saturating_add((starts.min(100 * HOUR) / 1_000) as u32),
        starts,
        ends,
        hidden: (0, 0),
    }
}

fn over(id: &str) -> Fixture {
    fixture(id, 0, 0)
}

fn playing(id: &str) -> Fixture {
    fixture(id, 0, NEVER)
}

/// Not today.
fn far_off(id: &str) -> Fixture {
    fixture(id, NEVER, NEVER)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    List(u8),
    Detail(String),
    /// The time, on a board with nothing else to ask about.
    Clock,
}

type Input = Box<dyn FnOnce(&mut Board)>;

struct Board {
    course: Course,
    store: Store,
    failures: FailureTracker,
    link: LinkClock,
    now: u64,
    poll_ms: u64,
    pace: Pace,
    latency: u64,
    clock_set: bool,
    /// The loop says when a poll worked. Without that nothing is ever saved,
    /// which is how the board was before.
    saving: bool,
    leagues: Vec<Vec<Fixture>>,
    /// How much older than a list a detail is: the backend's machines can
    /// disagree.
    details_behind: u64,
    /// While requests go unanswered.
    down: (u64, u64),
    /// Leagues whose lists fail and nothing else does.
    dead: Vec<u8>,
    inputs: VecDeque<(u64, Input)>,
    asked: Vec<(u64, Asked)>,
    /// When each pass for an open list began.
    refreshes: Vec<u64>,
    ticks: Vec<(u64, Tick, bool)>,
    cards: Vec<(u64, String, GameState)>,
    checks_owed: Vec<u64>,
    error_up: Option<u64>,
    in_play: Option<u64>,
}

impl Board {
    fn new(leagues: Vec<Vec<Fixture>>) -> Board {
        let mut course = Course::new();
        course.set_sources(&six_leagues()[..leagues.len()]);
        Board {
            course,
            store: Store::new(),
            failures: FailureTracker::new(),
            link: LinkClock::new(),
            now: 0,
            poll_ms: 0,
            pace: PACE,
            latency: 0,
            clock_set: true,
            saving: true,
            leagues,
            details_behind: 0,
            down: (NEVER, NEVER),
            dead: Vec::new(),
            inputs: VecDeque::new(),
            asked: Vec::new(),
            refreshes: Vec::new(),
            ticks: Vec::new(),
            cards: Vec::new(),
            checks_owed: Vec::new(),
            error_up: None,
            in_play: None,
        }
    }

    fn at(&mut self, ms: u64, input: impl FnOnce(&mut Board) + 'static) {
        assert!(self.inputs.back().is_none_or(|(last, _)| *last <= ms));
        self.inputs.push_back((ms, Box::new(input)));
    }

    fn turn_at(&mut self, ms: u64, clicks: i32) {
        self.at(ms, move |board| {
            board.course.turn(clicks, board.now);
            board.show();
        });
    }

    fn skip_at(&mut self, ms: u64) {
        self.at(ms, |board| {
            board.course.skip(SkipKind::Game);
            board.show();
        });
    }

    fn pin_at(&mut self, ms: u64) {
        self.at(ms, |board| assert!(board.course.toggle_pin()));
    }

    fn show(&mut self) {
        let clock = LocalClock {
            now_epoch_s: if self.clock_set {
                EPOCH_S + (self.now / 1_000) as u32
            } else {
                0
            },
            utc_offset_s: None,
        };
        self.course.show_list(&mut self.store, clock, self.now);
    }

    /// The next thing to happen before `until`, if anything does, is dealt
    /// with. Returns whether something was.
    fn hear(&mut self, until: u64) -> bool {
        let input = self.inputs.front().map(|(at, _)| *at);
        let list = self.course.list_deadline();
        let next = [input, list]
            .into_iter()
            .flatten()
            .min()
            .filter(|at| *at <= until);
        let Some(next) = next else {
            return false;
        };
        self.now = self.now.max(next);
        if input == Some(next) {
            let (_, input) = self.inputs.pop_front().unwrap();
            input(self);
        } else {
            self.show();
        }
        true
    }

    /// One request. `None` when no answer came, whether it failed or the pass
    /// it was part of had to end.
    fn request(&mut self, asked: Asked) -> Option<u64> {
        let _ = self.link.ask((self.now / 1_000) as u32);
        let sent = self.now;
        self.asked.push((sent, asked));
        let ends = sent + self.latency;
        loop {
            let until = self
                .course
                .pass_ends()
                .map_or(ends, |cut| cut.max(self.now).min(ends));
            if self.hear(until) {
                continue;
            }
            self.now = self.now.max(until);
            if until < ends {
                return None;
            }
            break;
        }
        if (self.down.0..self.down.1).contains(&sent) {
            return None;
        }
        self.link.answer((self.now / 1_000) as u32);
        Some(self.now.saturating_sub(BACKEND_CACHE_MS))
    }

    /// `Poller::refresh_lists`: whether it got anything.
    fn lists(&mut self) -> bool {
        let mut failures = 0;
        let mut had = 0;
        for source in 0..self.leagues.len() as u8 {
            if !self.course.wants_list(source, self.now) {
                continue;
            }
            let answer = self.request(Asked::List(source));
            if answer.is_none() && self.course.pass_ends().is_some_and(|at| at <= self.now) {
                break;
            }
            let answer = answer.filter(|_| !self.dead.contains(&source));
            self.course.list_answered(source, answer.is_some());
            let Some(as_of) = answer else {
                failures += 1;
                continue;
            };
            had += 1;
            let mut update = self.course.update_source(source);
            for fixture in &self.leagues[usize::from(source)] {
                if fixture.there(as_of) {
                    let mut listed: Game<'_> = game(
                        fixture.state(as_of),
                        &fixture.id,
                        (&fixture.id, "HOME"),
                        fixture.score(as_of),
                    );
                    listed.row.as_mut().unwrap().start = fixture.scheduled_s;
                    update.entry(listed);
                }
            }
        }
        if self.course.slate().in_play() && self.in_play.is_none() {
            self.in_play = Some(self.now);
        }
        had > 0 || failures == 0
    }

    fn run(&mut self, until: u64) {
        while self.now < until {
            let due = match self.course.wake(self.poll_ms) {
                Wake::Now => self.now,
                Wake::At(at) => at,
            };
            if due <= self.now {
                self.tick();
            } else if self.course.begin_refresh(self.now) {
                self.refreshes.push(self.now);
                let began = self.now;
                let fetched = self.lists();
                self.course.listed(Plan::Refresh, fetched, began);
                self.show();
            } else if !self.hear(due.min(until)) {
                self.now = due.min(until);
            }
        }
    }

    fn tick(&mut self) {
        let began = self.now;
        // Whatever it was that got no answer: a crest, the clock, an update
        // check.
        if self.link.unanswered_s((began / 1_000) as u32).is_some() {
            self.course.doubt();
        }
        let failed = self.tick_inner().is_none();
        let finished = self.course.finish();
        if failed {
            self.course.doubt();
            let failure = self.failures.record_failure(began, &PollError::Timeout);
            if failure.owes_update_check() {
                self.checks_owed.push(self.now);
            }
            if let Some(screen) = failure.screen {
                screen.commit(&mut self.store);
                self.error_up.get_or_insert(self.now);
            }
        } else if finished.tick == Tick::Polled {
            self.failures.record_success();
            if self.saving {
                self.course.poll_worked();
            }
        }
        self.ticks.push((began, finished.tick, failed));
        self.show();
        let waiting = self.link.unanswered_s((self.now / 1_000) as u32).is_some();
        if !failed && self.course.slate().current().is_none() && waiting {
            self.request(Asked::Clock);
        }
        self.poll_ms = self.now + POLL_MS;
    }

    /// `None` when it failed.
    fn tick_inner(&mut self) -> Option<()> {
        let began = self.now;
        let plan = self.course.begin(began, self.pace);
        self.show();
        if plan.lists().is_some() {
            let fetched = self.lists();
            self.course.listed(plan, fetched, began)?;
            self.show();
        }
        let (source, id) = match self.course.target() {
            Target::Game(entry) => (entry.source, entry.id.to_string()),
            Target::Turning | Target::Settled => return Some(()),
            Target::NoGames => {
                self.store.set_mode(Mode::NoGames);
                return Some(());
            }
        };
        let as_of = self.request(Asked::Detail(id.clone()))?;
        let as_of = as_of.saturating_sub(self.details_behind);
        let fixture = self
            .leagues
            .iter()
            .flatten()
            .find(|fixture| fixture.id == id && fixture.there(as_of))
            .cloned();
        let answer = match fixture {
            Some(_) => Answer::Found,
            None => Answer::Gone,
        };
        let (Verdict::Keep, Some(fixture)) = (self.course.answered(source, &id, answer), fixture)
        else {
            self.store.lift_error();
            return Some(());
        };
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
        let clock = LocalClock {
            now_epoch_s: EPOCH_S,
            utc_offset_s: None,
        };
        self.store
            .commit_pregame(&card, Logos::default(), self.now, clock);
        let state = fixture.state(as_of);
        self.course.committed(source, &id, state);
        self.cards.push((self.now, id, state));
        Some(())
    }

    fn requests(&self, from: u64, until: u64) -> (usize, usize) {
        let within = |at: &u64| (from..until).contains(at);
        let lists = self
            .asked
            .iter()
            .filter(|(at, asked)| within(at) && matches!(asked, Asked::List(_)))
            .count();
        let all = self.asked.iter().filter(|(at, _)| within(at)).count();
        (lists, all - lists)
    }

    /// When this league's list was asked for.
    fn list_times(&self, source: u8) -> Vec<u64> {
        self.asked
            .iter()
            .filter(|(_, asked)| *asked == Asked::List(source))
            .map(|(at, _)| *at)
            .collect()
    }

    fn detail_times(&self, from: u64) -> Vec<u64> {
        self.asked
            .iter()
            .filter(|(at, asked)| *at >= from && matches!(asked, Asked::Detail(_)))
            .map(|(at, _)| *at)
            .collect()
    }
}

// -- What is quiet and what is settled ---------------------------------------

const NOW_S: u32 = EPOCH_S;

fn day(first: &[Game<'_>], second: &[Game<'_>]) -> Slate {
    let mut slate = Slate::new();
    slate.set_sources(&six_leagues()[..2]);
    for (source, games) in [first, second].into_iter().enumerate() {
        let mut update = slate.update_source(source as u8);
        for listed in games {
            update.entry(*listed);
        }
    }
    slate.rebuild();
    slate
}

fn starting(start: u32) -> Game<'static> {
    let mut listed = game(Pregame, "p", ("A", "B"), 0);
    listed.row.as_mut().unwrap().start = start;
    listed
}

fn called_off(listed: Game<'static>) -> Game<'static> {
    Game {
        called_off: true,
        ..listed
    }
}

#[test]
fn a_league_is_quiet_when_nothing_in_its_list_can_change_for_ten_minutes() {
    let soon = NOW_S + START_WATCH_S;
    let done = || game(Final, "f", ("C", "D"), 3);
    let cases = [
        ("no games", vec![], true),
        ("all over", vec![done()], true),
        (
            "one in play",
            vec![done(), game(Live, "l", ("E", "F"), 1)],
            false,
        ),
        (
            "a start ten minutes off",
            vec![done(), starting(soon)],
            true,
        ),
        (
            "a start a second sooner",
            vec![done(), starting(soon - 1)],
            false,
        ),
        ("a start gone by", vec![starting(NOW_S - 1)], false),
        ("a start not known", vec![starting(0)], false),
        (
            "a game to start without a row",
            vec![rowless(Pregame, "p")],
            false,
        ),
        ("one called off", vec![called_off(starting(soon - 1))], true),
        (
            "one called off with no start",
            vec![called_off(starting(0))],
            true,
        ),
    ];
    for (what, games, quiet) in cases {
        let slate = day(&games, &[game(Live, "x", ("X", "Y"), 1)]);
        assert_eq!(slate.quiet(0, NOW_S), quiet, "{what}");
        assert!(!slate.quiet(1, NOW_S), "each league answers for itself");
    }
}

#[test]
fn a_card_is_settled_when_its_list_says_there_is_nothing_new_for_it() {
    let soon = NOW_S + START_WATCH_S;
    let cases = [
        ("over", game(Final, "f", ("C", "D"), 3), true, true),
        ("over, without a row", rowless(Final, "f"), true, true),
        ("in play", game(Live, "l", ("C", "D"), 3), false, false),
        ("more than ten minutes off", starting(soon + 1), true, false),
        ("ten minutes off", starting(soon), false, false),
        ("a start not known", starting(0), false, false),
        (
            "to start, without a row",
            rowless(Pregame, "p"),
            false,
            false,
        ),
        ("called off", called_off(starting(0)), true, true),
    ];
    for (what, listed, settled, without_a_clock) in cases {
        let slate = day(&[listed], &[]);
        assert_eq!(slate.settled(Some(NOW_S)), settled, "{what}");
        assert_eq!(slate.settled(None), without_a_clock, "{what}, no clock");
    }

    // A game its pin is holding, and one that has gone from under an open
    // list, are watched whatever they last were.
    let mut slate = day(&[game(Final, "f", ("C", "D"), 3)], &[]);
    slate.toggle_lock();
    slate.freeze();
    drop(slate.update_source(0));
    assert!(!slate.settled(Some(NOW_S)));
    assert_eq!(slate.thaw(), Settled::Absent);
    assert!(!slate.settled(Some(NOW_S)));
}

// -- Quiet leagues -----------------------------------------------------------

#[test]
fn a_quiet_league_is_asked_every_five_minutes_and_the_others_at_every_rotation() {
    let mut board = Board::new(vec![
        vec![playing("a"), playing("b")],
        vec![over("x")],
        vec![],
    ]);
    board.run(HOUR + 1);
    let every = |period: u64| (0..=HOUR / period).map(|n| n * period).collect::<Vec<_>>();
    assert_eq!(board.list_times(0), every(ROTATION_MS));
    assert_eq!(board.list_times(1), every(QUIET_MS));
    assert_eq!(board.list_times(2), every(QUIET_MS));
}

#[test]
fn nothing_is_left_out_until_the_clock_is_set() {
    let mut board = Board::new(vec![vec![over("a"), over("b")], vec![over("x")]]);
    board.clock_set = false;
    board.run(30 * MINUTE);
    assert_eq!(board.list_times(0), board.list_times(1));
    assert!(board.list_times(0).len() >= 30);
    let set = board.now;
    board.clock_set = true;
    board.run(set + 30 * MINUTE);
    let since = board.list_times(0).iter().filter(|at| **at > set).count();
    assert!((6..=7).contains(&since), "{since}");
}

#[test]
fn a_league_whose_list_failed_is_asked_again_at_the_next_rotation() {
    let mut board = Board::new(vec![vec![over("a"), over("b")], vec![over("x")]]);
    board.dead = vec![1];
    board.run(30 * MINUTE);
    assert!(board.list_times(1).len() >= 30, "until it can be had");
    assert!(board.list_times(0).len() <= 7, "and that one alone");
    assert_eq!(board.failures.streak(), 0);
}

#[test]
fn a_league_that_lost_a_game_in_play_is_watched_for_three_hours() {
    // Rain stops it after ten minutes, for good.
    let gone = 10 * MINUTE;
    let mut rained_off = playing("a");
    rained_off.hidden = (gone, NEVER);
    let mut board = Board::new(vec![vec![rained_off, over("b"), over("c")]]);
    board.run(gone + 4 * HOUR);
    let times = board.list_times(0);
    let noticed = *times
        .iter()
        .find(|at| **at >= gone + BACKEND_CACHE_MS)
        .unwrap();
    let ends = noticed + VANISHED_WATCH_MS;
    let gaps = |from: u64, until: u64| {
        let within: Vec<u64> = times
            .iter()
            .copied()
            .filter(|at| (from..=until).contains(at))
            .collect();
        within
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .collect::<Vec<_>>()
    };
    // The first gap is short by the idle list, which opens now that nothing
    // is in play and makes its pass six seconds early.
    let watched = gaps(noticed, ends - 1);
    assert_eq!(watched.len(), 180);
    assert!(watched.iter().all(|gap| *gap <= ROTATION_MS));
    let after = gaps(ends, NEVER);
    assert!(after.len() > 5);
    assert!(after.iter().all(|gap| *gap == QUIET_MS));

    // Play that resumes inside them is on the board within a rotation.
    let back = 2 * HOUR + 17_000;
    let mut stopped = playing("a");
    stopped.hidden = (gone, back);
    let mut board = Board::new(vec![vec![stopped, over("b"), over("c")]]);
    board.run(back);
    board.in_play = None;
    board.run(back + 10 * MINUTE);
    assert!(board.in_play.unwrap() - back <= ROTATION_MS + BACKEND_CACHE_MS);
}

#[test]
fn a_game_that_finished_is_not_one_that_vanished() {
    let ends = 10 * MINUTE;
    let mut game = fixture("a", 0, ends);
    // The next day's list, an hour on.
    game.hidden = (ends + HOUR, NEVER);
    let mut board = Board::new(vec![vec![game, over("b"), over("c")]]);
    board.run(ends + 2 * HOUR);
    let since = board
        .list_times(0)
        .iter()
        .filter(|at| **at > ends + 2 * MINUTE)
        .count();
    assert!(since <= 24, "{since} in two hours");
}

// -- The period is a setting -------------------------------------------------

#[test]
fn every_saving_follows_the_period_it_is_given() {
    let period = 2 * MINUTE;
    let every = |period: u64| (0..=HOUR / period).map(|n| n * period).collect::<Vec<_>>();

    // Rotating: the quiet league's list, and not the other's.
    let mut board = Board::new(vec![vec![playing("a"), playing("b")], vec![over("x")]]);
    board.pace.quiet_ms = period;
    board.run(HOUR + 1);
    assert_eq!(board.list_times(0), every(ROTATION_MS));
    assert_eq!(board.list_times(1), every(period));

    // Pinned on a final: its card, and every league's list.
    let mut board = Board::new(vec![vec![over("a"), over("b")], vec![playing("x")]]);
    board.pin_at(1_000);
    board.pace.quiet_ms = period;
    board.run(HOUR + 1);
    assert_eq!(board.list_times(0), every(period));
    assert_eq!(board.list_times(1), every(period));
}

#[test]
fn a_settled_card_follows_the_period_it_is_given() {
    let mut board = Board::new(vec![vec![over("a"), over("b")]]);
    board.pin_at(1_000);
    board.pace.quiet_ms = 2 * MINUTE;
    board.run(21 * MINUTE);
    assert_eq!(
        board.detail_times(0),
        (0..=10).map(|n| n * 2 * MINUTE).collect::<Vec<_>>()
    );
}

/// The setting is read at every tick, so a change of it needs no restart, and
/// a shorter one does not wait out the longer one it replaced.
#[test]
fn a_shorter_period_counts_from_the_next_tick() {
    let changed = 11 * MINUTE;
    let mut rotating = Board::new(vec![vec![playing("a"), playing("b")], vec![over("x")]]);
    let mut pinned = Board::new(vec![vec![over("a"), over("b")], vec![over("x")]]);
    pinned.pin_at(1_000);
    for board in [&mut rotating, &mut pinned] {
        board.run(changed);
        assert_eq!(board.list_times(1), [0, 5 * MINUTE, 10 * MINUTE]);
        board.pace.quiet_ms = 2 * MINUTE;
        board.run(changed + 4 * MINUTE);
        assert_eq!(
            board.list_times(1)[3..],
            [12 * MINUTE, 14 * MINUTE],
            "the wait that had begun at ten minutes is two minutes long now"
        );
    }
    assert_eq!(pinned.detail_times(changed), [12 * MINUTE, 14 * MINUTE]);
}

/// As short as the settings allow: one poll interval. Nothing is saved, and
/// nothing is asked for more often than it was before there were savings.
#[test]
fn a_period_of_one_poll_interval_saves_nothing() {
    let mut board = Board::new(vec![vec![over("a"), over("b")]]);
    board.pin_at(1_000);
    board.pace.quiet_ms = POLL_MS;
    board.run(10 * MINUTE + 1);
    assert_eq!(board.detail_times(0).len(), board.ticks.len());
    assert_eq!(board.list_times(0).len(), board.ticks.len());
}

// -- How late a start can be noticed -----------------------------------------

/// The longest it takes for the board to know that a game is being played,
/// over starts at every second of six minutes.
fn latest(rotation_ms: u64, scheduled: impl Fn(u64) -> u32) -> u64 {
    (0..360)
        .map(|second| {
            let starts = 40 * MINUTE + second * 1_000;
            let mut surprise = fixture("a", starts, NEVER);
            surprise.scheduled_s = scheduled(starts);
            let mut board = Board::new(vec![vec![surprise, over("b"), over("c")], vec![over("x")]]);
            board.pace.rotation_ms = rotation_ms;
            board.run(starts + 10 * MINUTE);
            assert_eq!(board.course.slate().current().unwrap().id, "a");
            board.in_play.expect("noticed") - starts
        })
        .max()
        .unwrap()
}

#[test]
fn a_game_that_starts_on_time_is_noticed_within_sixty_five_seconds() {
    let on_time = |starts: u64| EPOCH_S + (starts / 1_000) as u32;
    let measured = latest(ROTATION_MS, on_time);
    assert_eq!(measured, 64_000);
    // Late is no different: the league is watched from ten minutes before.
    assert_eq!(
        latest(ROTATION_MS, |starts| on_time(starts) - 1_200),
        64_000
    );
}

#[test]
fn a_game_that_starts_unannounced_is_noticed_within_six_minutes_and_five_seconds() {
    let not_for_hours = |starts: u64| EPOCH_S + (starts / 1_000) as u32 + 7_200;
    // Five minutes are a whole number of the shipped rotations, so the pass
    // that is due comes when it is due. A second less and it is the pass after.
    assert_eq!(latest(ROTATION_MS, not_for_hours), 304_000);
    let measured = latest(59_000, not_for_hours);
    assert_eq!(measured, 358_000);
    assert!(measured <= QUIET_MS + ROTATION_MS + BACKEND_CACHE_MS);
}

#[test]
fn a_pinned_card_shows_its_games_start_within_thirty_five_seconds() {
    let worst = (0..60)
        .map(|second| {
            let starts = 40 * MINUTE + second * 1_000;
            let mut board = Board::new(vec![vec![fixture("a", starts, NEVER), over("b")]]);
            board.pin_at(1_000);
            board.run(starts + 5 * MINUTE);
            let (shown, ..) = board
                .cards
                .iter()
                .find(|(_, _, state)| *state == Live)
                .unwrap();
            shown - starts
        })
        .max()
        .unwrap();
    assert_eq!(worst, 34_000);
}

// -- Settled cards -----------------------------------------------------------

#[test]
fn a_settled_card_is_fetched_when_it_opens_and_then_every_five_minutes() {
    let mut board = Board::new(vec![vec![over("a"), over("b")]]);
    board.pin_at(1_000);
    board.run(21 * MINUTE);
    assert_eq!(
        board.detail_times(0),
        (0..5).map(|n| n * QUIET_MS).collect::<Vec<_>>()
    );
    let idle = board
        .ticks
        .iter()
        .filter(|(_, tick, _)| *tick == Tick::Idle)
        .count();
    assert_eq!(board.ticks.len(), 42, "the loop goes round as it did");
    assert_eq!(idle, 37);
}

#[test]
fn a_game_that_ends_on_the_panel_is_fetched_once_more_after_its_list_says_so() {
    // Between two polls, so that the card on the panel when the list says it
    // is over is one from before the end.
    for second in 0..60 {
        let ends = 20 * MINUTE + second * 1_000;
        let mut board = Board::new(vec![vec![fixture("a", 0, ends), over("b")]]);
        board.pin_at(1_000);
        board.run(ends + 30 * MINUTE);
        let (shown, ..) = board
            .cards
            .iter()
            .find(|(_, _, state)| *state == Final)
            .unwrap();
        assert!(shown - ends <= POLL_MS + BACKEND_CACHE_MS, "{second}");
        // And it settles once the list has said so.
        let settled = ends + BACKEND_CACHE_MS + QUIET_MS + POLL_MS;
        assert!(board.detail_times(settled).len() <= 6);
    }
}

#[test]
fn a_card_still_in_play_after_its_list_says_final_is_polled_until_it_is_over() {
    // The end at every second of the lists' five minutes, so that some pass
    // falls between the list's word and the detail's.
    for second in 0..QUIET_MS / 1_000 {
        let ends = 20 * MINUTE + second * 1_000;
        let mut board = Board::new(vec![vec![fixture("a", 0, ends), over("b")]]);
        board.details_behind = 5_000;
        board.pin_at(1_000);
        board.run(ends + 30 * MINUTE);
        let (shown, ..) = board
            .cards
            .iter()
            .find(|(_, _, state)| *state == Final)
            .unwrap();
        let turned_final = ends + BACKEND_CACHE_MS + board.details_behind;
        assert!(*shown <= turned_final + POLL_MS, "{second}: {shown}");
        // And then it settles.
        let settled = turned_final + QUIET_MS + POLL_MS;
        assert!(board.detail_times(settled).len() <= 6, "{second}");
    }
}

#[test]
fn a_card_fetched_before_the_list_said_final_does_not_stay_up_for_five_minutes() {
    // The same calls without the loop: the list has the end first.
    let mut course = Course::new();
    course.set_sources(&six_leagues()[..1]);
    let mut store = Store::new();
    store.set_mode(Mode::Pregame);
    let mut tick = |now: u64, state| {
        let plan = course.begin(now, PACE);
        if plan.lists().is_some() {
            course
                .update_source(0)
                .entry(game(state, "a", ("A", "B"), 1));
            course.list_answered(0, true);
            course.listed(plan, true, now);
        }
        let asked = matches!(course.target(), Target::Game(_));
        if asked {
            course.answered(0, "a", Answer::Found);
            course.committed(0, "a", state);
        }
        course.finish();
        course.poll_worked();
        let clock = LocalClock {
            now_epoch_s: EPOCH_S,
            utc_offset_s: None,
        };
        course.show_list(&mut store, clock, now);
        asked
    };
    assert!(tick(0, Live));
    assert!(tick(30_000, Live));
    assert!(tick(60_000, Final), "its last card is owed");
    assert!(!tick(90_000, Final));
}

#[test]
fn a_person_who_asks_for_a_settled_game_gets_a_fetch() {
    // One game, so a skip comes back to it.
    let mut board = Board::new(vec![vec![over("a")]]);
    board.skip_at(40_000);
    board.run(50_000);
    assert_eq!(board.detail_times(0), [0, 40_000]);

    // And a turn all the way round to the card that is up.
    let mut board = Board::new(vec![vec![over("a"), over("b")]]);
    board.turn_at(40_000, 2);
    board.run(50_000);
    assert_eq!(board.detail_times(0), [0, 40_000 + TURN_SETTLE_MS]);
    assert!(!board.course.list_open());
    assert!(board.course.slate().locked());
}

#[test]
fn a_settled_card_is_fetched_again_when_something_else_has_taken_the_panel() {
    let mut board = Board::new(vec![vec![over("a"), over("b")]]);
    board.pin_at(1_000);
    // An update's download that failed.
    board.at(100_000, |board| {
        board.store.set_mode(Mode::Updating);
        board.show();
    });
    board.run(4 * MINUTE);
    assert_eq!(board.detail_times(1), [120_000]);
    assert!(board.store.mode().is_game());
}

#[test]
fn a_held_game_is_asked_for_at_every_poll() {
    let gone = 10 * MINUTE;
    let mut game = over("a");
    game.hidden = (gone, NEVER);
    let mut board = Board::new(vec![vec![game, over("b")]]);
    board.pin_at(1_000);
    board.run(gone + 20 * MINUTE);
    assert!(board.course.slate().held());
    let held = gone + QUIET_MS + 2 * POLL_MS;
    let polls = board.detail_times(held).len() as u64;
    assert_eq!(polls, (gone + 20 * MINUTE - held) / POLL_MS);
}

// -- Failures ----------------------------------------------------------------

#[test]
fn five_failures_take_two_minutes_however_little_was_being_asked() {
    for pinned in [false, true] {
        // From every point of the five minutes between two requests.
        for offset in (0..300).step_by(7) {
            let mut board = Board::new(vec![vec![over("a"), over("b")], vec![far_off("x")]]);
            board.latency = 100;
            if pinned {
                board.pin_at(1_000);
            }
            let down = 20 * MINUTE + offset * 1_000;
            board.down = (down, down + 15 * MINUTE);
            board.run(down + 15 * MINUTE);

            let failed: Vec<u64> = board
                .ticks
                .iter()
                .filter(|(_, _, failed)| *failed)
                .map(|(at, ..)| *at)
                .collect();
            let fifth = failed[MAX_FAILURES as usize - 1];
            assert!(
                (120_000..=125_000).contains(&(fifth - failed[0])),
                "{pinned} {offset}: {failed:?}"
            );
            // How long until the first one is what is saved.
            let first = if pinned { QUIET_MS } else { ROTATION_MS };
            assert!(failed[0] - down <= first + POLL_MS, "{pinned} {offset}");
            assert_eq!(board.error_up, Some(board.checks_owed[0]));
            assert_eq!(board.checks_owed.len(), 1, "one update check an outage");
            assert!(
                board
                    .ticks
                    .iter()
                    .all(|(at, tick, _)| *at < failed[0] || *tick != Tick::Idle),
                "nothing is saved during an outage"
            );

            // It ends, the screen comes down, and the saving starts again.
            let up = board.down.1;
            board.run(up + 20 * MINUTE);
            assert_eq!(board.failures.streak(), 0);
            assert!(board.store.mode().is_game());
            let (lists, details) = board.requests(up + 10 * MINUTE, up + 20 * MINUTE);
            assert!(lists <= 4 && details <= 10, "{lists} {details}");
        }
    }
}

#[test]
fn a_request_that_got_no_answer_is_followed_by_a_poll_before_the_watchdog_minds() {
    let mut board = Board::new(vec![vec![over("a"), over("b")]]);
    board.pin_at(1_000);
    // A crest, just after the card was fetched. The next fetch the card needs
    // is almost five minutes away.
    board.at(301_000, |board| {
        let _ = board.link.ask((board.now / 1_000) as u32);
    });
    board.run(301_000 + POLL_MS);
    let waited = board.link.unanswered_s((board.now / 1_000) as u32);
    assert_eq!(waited, None);
    assert_eq!(board.detail_times(301_000), [330_000]);
    assert!(POLL_MS < u64::from(SILENCE_INTERVALS) * POLL_MS);
    board.run(9 * MINUTE);
    assert_eq!(
        board.detail_times(330_001),
        [0; 0],
        "one poll that worked settles it"
    );
}

/// Doubt cannot help a board with no game: a tick has no detail to ask for,
/// and the lists wait for the rotation, or for five minutes if it is pinned.
#[test]
fn a_board_with_no_game_does_not_leave_a_request_waiting_either() {
    for leagues in [vec![vec![], vec![]], vec![]] {
        for pinned in [false, true] {
            let mut board = Board::new(leagues.clone());
            board.pace.rotation_ms = 10 * MINUTE;
            if pinned {
                board.pin_at(1_000);
            }
            board.run(40_000);
            board.at(61_000, |board| {
                let _ = board.link.ask((board.now / 1_000) as u32);
            });
            board.run(61_000 + POLL_MS);
            assert_eq!(board.link.unanswered_s((board.now / 1_000) as u32), None);
            let clock = |board: &Board| {
                let asked = board.asked.iter().filter(|(_, it)| *it == Asked::Clock);
                asked.map(|(at, _)| *at).collect::<Vec<_>>()
            };
            assert_eq!(clock(&board), [90_000]);
            board.run(9 * MINUTE);
            assert_eq!(clock(&board), [90_000], "asked once, and answered");
        }
    }
}

#[test]
fn a_pinned_boards_failed_pass_is_followed_by_its_games_poll_settled_or_not() {
    let mut board = Board::new(vec![vec![over("a"), over("b")], vec![over("x")]]);
    board.pin_at(1_000);
    board.run(2 * MINUTE);
    // The card is refreshed off the lists' own beat.
    board.course.doubt();
    board.run(3 * MINUTE);
    let refetched = *board.detail_times(1).last().unwrap();
    board.dead = vec![0, 1];
    board.run(6 * MINUTE);
    let pass = *board.list_times(0).last().unwrap();
    assert!(pass - refetched < QUIET_MS);
    assert!(board.detail_times(1).contains(&pass));
    assert_eq!(board.failures.streak(), 0);
}

#[test]
fn one_league_that_fails_has_the_settled_card_polled() {
    let mut board = Board::new(vec![vec![over("a"), over("b")], vec![over("x")]]);
    board.pin_at(1_000);
    board.run(2 * MINUTE);
    board.course.doubt();
    board.dead = vec![1];
    board.run(6 * MINUTE);
    let pass = *board.list_times(0).last().unwrap();
    assert_eq!(pass, QUIET_MS);
    assert!(board.detail_times(1).contains(&pass));
}

#[test]
fn after_a_failed_poll_every_league_is_asked_until_one_works() {
    let mut board = Board::new(vec![vec![over("a"), over("b")], vec![over("x")]]);
    board.course.set_idle_list(false);
    // The first step of the rotation has no list due, and its card fails.
    board.down = (50_000, 170_000);
    board.run(170_000);
    let failing = |source| {
        let times = board.list_times(source);
        times.into_iter().filter(|at| *at > 0).collect::<Vec<_>>()
    };
    assert!(!failing(0).is_empty());
    assert_eq!(failing(0), failing(1));
    assert!(board.failures.streak() >= 3);
    board.run(230_000);
    assert_eq!(board.failures.streak(), 0);
    let asked = board.list_times(0).len();
    board.run(230_000 + 4 * MINUTE);
    assert_eq!(board.list_times(0).len(), asked, "and then neither is");
}

// -- A pass with no league to ask --------------------------------------------

#[test]
fn a_pass_with_no_league_due_makes_the_rotations_step() {
    let mut board = Board::new(vec![vec![over("a"), over("b"), over("c")]]);
    board.run(3 * MINUTE);
    assert_eq!(board.list_times(0), [0], "none was due");
    let ids: Vec<&str> = board.cards.iter().map(|(_, id, _)| id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c", "a"]);
}

#[test]
fn a_pass_with_no_league_due_does_not_release_a_pin() {
    let mut course = Course::new();
    course.set_sources(&six_leagues()[..2]);
    let mut store = Store::new();
    store.set_mode(Mode::Pregame);
    // The one game there is, and then none.
    let mut tick = |course: &mut Course, listed: bool, now: u64| {
        let clock = LocalClock {
            now_epoch_s: EPOCH_S + (now / 1_000) as u32,
            utc_offset_s: None,
        };
        course.show_list(&mut store, clock, now);
        let plan = course.begin(now, PACE);
        let mut asked = 0;
        let mut settled = None;
        if plan.lists().is_some() {
            for source in 0..2 {
                if course.wants_list(source, now) {
                    asked += 1;
                    course.list_answered(source, true);
                    let mut update = course.update_source(source);
                    if listed && source == 0 {
                        update.entry(game(Final, "a", ("A", "B"), 1));
                    }
                }
            }
            settled = course.listed(plan, true, now);
        }
        course.finish();
        course.poll_worked();
        (plan, asked, settled)
    };
    tick(&mut course, true, 0);
    course.committed(0, "a", Final);
    assert!(course.toggle_pin());
    let gone = QUIET_MS;
    assert_eq!(
        tick(&mut course, false, gone),
        (Plan::Refresh, 2, Some(Settled::Absent))
    );
    // The last pass before its three hours are up, and a skip after them. It
    // has nowhere to go, and it asks nothing: every league is quiet and was
    // heard from a minute ago.
    let last = gone + PIN_ABSENCE_MS - 30_000;
    assert_eq!(
        tick(&mut course, false, last),
        (Plan::Refresh, 2, Some(Settled::Absent))
    );
    course.skip(SkipKind::Game);
    let skipped = gone + PIN_ABSENCE_MS + 30_000;
    assert_eq!(
        tick(&mut course, false, skipped),
        (Plan::Skip(SkipKind::Game), 0, Some(Settled::Absent))
    );
    assert!(course.slate().locked());
    assert!(course.slate().held());

    // The next pass that asks does release it.
    assert_eq!(
        tick(&mut course, false, last + QUIET_MS),
        (Plan::Refresh, 2, Some(Settled::Released))
    );
}

// -- Pinned boards -----------------------------------------------------------

#[test]
fn a_pinned_board_asks_for_every_list_every_five_minutes_quiet_or_not() {
    let mut board = Board::new(vec![vec![playing("a"), playing("b")], vec![over("x")]]);
    board.pin_at(1_000);
    board.run(HOUR + 1);
    let expected: Vec<u64> = (0..=12).map(|n| n * QUIET_MS).collect();
    assert_eq!(board.list_times(0), expected);
    assert_eq!(board.list_times(1), expected);
    assert_eq!(
        board.detail_times(0).len(),
        121,
        "and its game at every poll"
    );
}

// -- Opening the list --------------------------------------------------------

/// A pinned board on a busy evening, two minutes after its last lists.
fn busy_evening(latency: u64) -> (Board, u64) {
    let mut board = Board::new(vec![
        vec![playing("a"), playing("b")],
        vec![playing("x")],
        vec![over("y")],
    ]);
    board.latency = latency;
    board.pin_at(20_000);
    board.run(2 * MINUTE + 10_000);
    let now = board.now;
    (board, now)
}

fn row_scores(board: &Board) -> Vec<u16> {
    let slate = &board.store.snapshot().slate;
    assert!(slate.active);
    slate.rows.iter().map(|row| row.scores[0]).collect()
}

#[test]
fn opening_the_list_fills_its_scores_in_while_the_knob_rests() {
    let (mut board, opened) = busy_evening(100);
    let old: Vec<u16> = board
        .course
        .slate()
        .rows()
        .map(|(_, _, row)| row.scores[0])
        .collect();
    board.turn_at(opened, 1);
    board.run(opened + 500);
    let new = row_scores(&board);
    assert!(new[0] > old[0] + 100, "{old:?} {new:?}");
    assert!(new[2] > old[2] + 100);
    assert_eq!(board.refreshes, [opened]);
    // The league with nothing in play said all it had to two minutes ago.
    assert_eq!(board.requests(opened, opened + 500), (2, 0));
    assert!(board.course.list_open());
    board.run(opened + 2_000);
    assert_eq!(board.detail_times(opened), [opened + TURN_SETTLE_MS]);
    assert_eq!(board.course.slate().current().unwrap().id, "b");
}

#[test]
fn a_burst_of_clicks_is_one_pass() {
    let (mut board, opened) = busy_evening(100);
    for click in 0..12 {
        board.turn_at(opened + click * 150, 1);
    }
    board.run(opened + 10_000);
    assert_eq!(board.refreshes, [opened]);
    let (lists, _) = board.requests(opened, opened + 10_000);
    assert_eq!(lists, 2);
}

#[test]
fn a_slow_pass_neither_delays_nor_cancels_the_jump() {
    for latency in [500, 900, 15_000] {
        let (mut board, _) = busy_evening(100);
        board.latency = latency;
        let opened = board.now;
        board.turn_at(opened, 1);
        let rests = opened + TURN_SETTLE_MS;
        board.run(rests + 1);
        assert_eq!(board.refreshes, [opened]);
        assert_eq!(board.detail_times(opened), [rests], "{latency}");
        board.run(rests + latency + 100);
        assert_eq!(board.cards.last().unwrap().1, "b");
        assert!(board.course.slate().locked());
        assert_eq!(board.failures.streak(), 0);
    }
}

#[test]
fn a_press_ends_the_pass_and_jumps_there_and_then() {
    let (mut board, opened) = busy_evening(100);
    board.latency = 400;
    board.turn_at(opened, 1);
    board.at(opened + 300, |board| {
        assert!(board.course.list_pressed(true, board.now));
        board.show();
    });
    board.run(opened + 1_000);
    assert_eq!(board.detail_times(opened), [opened + 300]);
}

#[test]
fn a_pass_for_the_list_does_not_put_the_poll_off() {
    // Opened two seconds before a poll, on contacts that never rest.
    let (mut board, _) = busy_evening(100);
    let poll = board.poll_ms;
    let opened = poll - 2_000;
    for click in 0..200 {
        board.turn_at(opened + click * 100, if click % 2 == 0 { 1 } else { -1 });
    }
    board.latency = 15_000;
    board.run(opened + TURN_HOLD_MS + 1);
    assert_eq!(board.refreshes, [opened], "an opening is one, however long");
    assert_eq!(
        board.ticks.last().unwrap().0,
        opened + TURN_HOLD_MS,
        "five seconds, as before"
    );
}

#[test]
fn a_list_opened_while_a_pass_is_out_is_not_owed_another() {
    // Where the pinned board's own pass falls, and then the same board again
    // with a turn in the middle of it.
    let (mut board, _) = busy_evening(400);
    board.run(6 * MINUTE);
    let pass = *board.list_times(0).last().unwrap();
    let (mut board, _) = busy_evening(400);
    board.turn_at(pass + 500, 1);
    board.run(pass + 3_000);
    assert_eq!(*board.list_times(0).last().unwrap(), pass);
    assert_eq!(board.refreshes, [0; 0]);
}

#[test]
fn a_list_opened_just_before_a_tick_that_makes_a_pass_is_not_owed_another() {
    // The tick was on its clock sync when the knob was turned.
    for (now, owed) in [(QUIET_MS, false), (4 * MINUTE, true)] {
        let (mut board, _) = busy_evening(0);
        board.course.turn(1, now);
        let plan = board.course.begin(now, PACE);
        assert_eq!(plan == Plan::Refresh, !owed);
        if plan.lists().is_some() {
            board.course.listed(plan, true, now);
        }
        assert_eq!(board.course.target(), Target::Turning);
        board.course.finish();
        assert_eq!(board.course.begin_refresh(now + 10), owed);
    }
}

#[test]
fn a_turn_on_the_idle_list_is_not_owed_a_pass() {
    let mut board = Board::new(vec![vec![over("a"), over("b"), over("c")]]);
    board.turn_at(ROTATION_MS - 4_000, 1);
    board.run(ROTATION_MS - 3_900);
    assert!(board.course.list_open());
    board.run(2 * MINUTE);
    assert_eq!(board.refreshes, [0; 0]);
}

#[test]
fn a_list_opened_on_a_quiet_day_asks_nothing() {
    let mut board = Board::new(vec![vec![over("a"), over("b"), over("c")]]);
    board.turn_at(20_000, 1);
    board.run(20_100);
    assert!(board.course.list_open());
    assert_eq!(board.requests(1, 20_100), (0, 0));
}

#[test]
fn a_failed_pass_for_the_list_is_not_a_failed_poll_and_is_followed_by_one() {
    let (mut board, opened) = busy_evening(100);
    board.down = (opened, opened + 1_000);
    board.turn_at(opened, 1);
    // Closed without a choice.
    board.at(opened + 600, |board| {
        board.store.set_menu(&[], 0, -1, 0, board.now);
        board.show();
        board.store.clear_menu();
        board.show();
    });
    board.run(opened + 700);
    assert_eq!(board.requests(opened, opened + 700), (2, 0));
    assert!(!board.course.list_open());
    assert_eq!(board.failures.streak(), 0);
    let poll = board.poll_ms;
    board.run(poll + 200);
    assert!(board.detail_times(opened).contains(&poll));
}

/// Hours of a person doing anything at any time, on a network that comes and
/// goes. What is saved may never leave the loop waiting, a request unanswered
/// for long or the board on a card nothing is polling.
#[test]
fn whatever_is_done_to_it_the_loop_keeps_its_time_and_the_saving_comes_back() {
    for seed in 1..=60u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut below = move |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound
        };
        let mut board = Board::new(vec![
            vec![over("a"), fixture("b", 30 * MINUTE, 70 * MINUTE)],
            vec![over("x"), far_off("y")],
            vec![],
        ]);
        board.latency = 50 + below(2_000);
        let mut now = 5_000;
        let mut turns = 0;
        while now < 2 * HOUR {
            now += match below(3) {
                0 => below(400_000),
                _ => below(3_000),
            };
            match below(8) {
                0..=3 => {
                    turns += 1;
                    board.turn_at(now, below(7) as i32 - 3);
                }
                4 => board.skip_at(now),
                5 => board.at(now, |board| {
                    board.course.toggle_pin();
                }),
                6 => {
                    board.at(now, |board| {
                        board.store.set_menu(&[], 0, -1, 0, board.now);
                        board.show();
                    });
                    now += below(5_000);
                    board.at(now, |board| {
                        board.store.clear_menu();
                        board.show();
                    });
                }
                _ => {
                    board.at(now, |board| board.down = (board.now, NEVER));
                    now += below(300_000);
                    board.at(now, |board| board.down = (NEVER, NEVER));
                }
            }
        }
        // Nobody there any more. Long enough for the card to be let go of.
        board.run(now + MINUTE);
        assert!(board.inputs.is_empty());
        assert!(board.refreshes.len() <= turns, "seed {seed}");

        let longest = board
            .ticks
            .windows(2)
            .map(|pair| pair[1].0 - pair[0].0)
            .max()
            .unwrap();
        // Every league's list and a detail, the interval, and a turn.
        let bound = 4 * board.latency + POLL_MS + TURN_HOLD_MS + TURN_SETTLE_MS;
        assert!(longest <= bound, "seed {seed}: {longest} ms with no tick");
        assert!(
            board
                .ticks
                .windows(2)
                .all(|pair| !(pair[0].2 && pair[1].1 == Tick::Idle)),
            "seed {seed}: nothing is saved straight after a failure"
        );

        // Everything is over by now, so the board is at its quietest.
        let from = board.now + 6 * MINUTE;
        board.run(from + HOUR);
        assert_eq!(board.failures.streak(), 0);
        assert!(board.store.mode().is_game(), "seed {seed}");
        let (lists, details) = board.requests(from, from + HOUR);
        assert!((33..=39).contains(&lists), "seed {seed}: {lists}");
        assert!((11..=61).contains(&details), "seed {seed}: {details}");
    }
}

// -- What it comes to --------------------------------------------------------

/// Requests in an hour, lists and then details, once the day has settled in.
fn hour(leagues: Vec<Vec<Fixture>>, pinned: bool, saving: bool) -> (usize, usize) {
    let mut board = Board::new(leagues);
    board.saving = saving;
    if pinned {
        board.pin_at(1_000);
    }
    let from = 30 * MINUTE + 1;
    board.run(from + HOUR);
    assert_eq!(board.failures.streak(), 0);
    board.requests(from, from + HOUR)
}

/// Six leagues, `live` of them with a game in play.
fn six(live: usize) -> Vec<Vec<Fixture>> {
    (0..6)
        .map(|league| {
            let first = format!("{league}a");
            vec![
                if league < live {
                    playing(&first)
                } else {
                    over(&first)
                },
                over(&format!("{league}b")),
                far_off(&format!("{league}c")),
            ]
        })
        .collect()
}

#[test]
fn the_requests_of_an_hour() {
    let rows = [
        // 8 a minute, and 2.2.
        ("idle, rotating", 0, false, (360, 120), (72, 60)),
        // 3.2 and 1.4.
        ("idle, pinned on a final", 0, true, (72, 120), (72, 12)),
        // 8 and 6.4.
        ("four in play, rotating", 4, false, (360, 120), (264, 120)),
        // 8 and 8.
        ("six in play, rotating", 6, false, (360, 120), (360, 120)),
        // 3.2 and 3.2.
        ("four in play, pinned", 4, true, (72, 120), (72, 120)),
    ];
    for (what, live, pinned, before, after) in rows {
        assert_eq!(hour(six(live), pinned, false), before, "{what}, before");
        assert_eq!(hour(six(live), pinned, true), after, "{what}, after");
    }
}
