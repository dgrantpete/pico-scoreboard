//! The slate's rows and its in-place refresh, from the bytes of a games list.

mod common;

use common::{
    game, order, pin_on, receive, refresh, rowless, scores, slate, sources, version_2, version_3,
};
use scoreboard_model::color::Rgb888;
use scoreboard_model::poll::{Course, Plan, Turned};
use scoreboard_model::slate::{LISTED_ID, MAX_ROWS, MAX_SLATE, Settled};
use scoreboard_model::{Slate, SlateRow};
use scoreboard_wire::GameState::{Final, Live, Pregame};
use scoreboard_wire::games::{Game, InningArrow};
use scoreboard_wire::{GameState, TeamColors};

const TEAMS: (&str, &str) = ("NYY", "BOS");

#[test]
fn a_row_keeps_everything_the_list_says_of_its_game() {
    let mut sent = game(Live, "401815678", ("NYY", "MNUFC"), 7);
    sent.stopped = true;
    sent.called_off = true;
    sent.arrow = Some(InningArrow::Down);
    let away = TeamColors {
        primary: 0x0012_1212,
        alternate: 0x00C4_CED4,
    };
    let home = TeamColors {
        primary: 0x0000_0040,
        alternate: 0,
    };
    let row = sent.row.as_mut().unwrap();
    row.away.colors = away;
    row.home.colors = home;
    row.home.score = 12;
    row.start = 1_766_400_000;
    row.status = "F/2OT";

    let mut slate = slate();
    refresh(&mut slate, 0, &[sent]);
    let entry = slate.at(0).unwrap();
    assert_eq!(entry.id, "401815678");
    let row = entry.row.expect("its row");
    assert_eq!(row.away.as_str(), "NYY");
    assert_eq!(row.home.as_str(), "MNUFC");
    assert_eq!(row.status.as_str(), "F/2OT");
    assert_eq!(row.start, 1_766_400_000);
    assert_eq!(row.scores, [7, 12]);
    assert_eq!(row.colors(), [Rgb888::from(away), Rgb888::from(home)]);
    assert!(row.stopped());
    assert!(row.called_off());
    assert_eq!(row.arrow(), Some(InningArrow::Down));

    sent.stopped = false;
    sent.called_off = false;
    sent.arrow = Some(InningArrow::Up);
    refresh(&mut slate, 0, &[sent]);
    let row = slate.at(0).unwrap().row.unwrap();
    assert!(!row.stopped());
    assert!(!row.called_off());
    assert_eq!(row.arrow(), Some(InningArrow::Up));

    sent.arrow = None;
    refresh(&mut slate, 0, &[sent]);
    assert_eq!(slate.at(0).unwrap().row.unwrap().arrow(), None);
}

#[test]
fn a_row_costs_what_the_budget_says() {
    assert_eq!(core::mem::size_of::<SlateRow>(), 44);
}

#[test]
fn both_list_versions_are_read_and_the_older_one_has_no_rows() {
    let mut slate = slate();
    let old = version_2(&[(Final, "1"), (Live, "2")]);
    assert_eq!(receive(&mut slate, 0, &old), Ok(0));
    assert_eq!(order(&slate), ["2", "1"]);
    assert_eq!(scores(&slate), [None, None]);
    assert!(!slate.short_of_rows(0), "none was sent, so none is owed");

    // The backend moves to version 3 under a running unit, and back.
    let new = version_3(&[game(Final, "1", TEAMS, 4), game(Live, "2", TEAMS, 5)]);
    assert_eq!(receive(&mut slate, 0, &new), Ok(0));
    assert_eq!(scores(&slate), [Some(5), Some(4)]);
    assert_eq!(receive(&mut slate, 0, &old), Ok(0));
    assert_eq!(scores(&slate), [None, None]);
}

#[test]
fn a_body_that_is_neither_version_is_an_error_and_names_no_game() {
    let mut slate = slate();
    refresh(&mut slate, 0, &[game(Final, "1", TEAMS, 0)]);
    for body in [&b""[..], b"{\"games\":[]}", &[4, 0]] {
        assert!(receive(&mut slate, 0, body).is_err());
        assert!(slate.is_empty());
    }
}

#[test]
fn an_id_too_long_to_keep_is_skipped_and_counted_and_never_cut() {
    let longest = "1234567890";
    assert_eq!(longest.len(), LISTED_ID);
    let mut slate = slate();
    let body = version_3(&[
        game(Final, "12345678901", TEAMS, 1),
        game(Final, longest, TEAMS, 2),
        rowless(Final, "123456789012"),
        game(Final, "3", TEAMS, 3),
    ]);
    assert_eq!(receive(&mut slate, 0, &body), Ok(2));
    assert_eq!(order(&slate), [longest, "3"]);
    assert_eq!(scores(&slate), [Some(2), Some(3)]);

    assert!(!slate.pin_to(0, "12345678901"));
    assert_eq!(slate.current().unwrap().id, longest);
    assert!(!slate.locked());
}

#[test]
fn a_refresh_follows_the_feeds_order_whatever_changed_in_it() {
    let mut slate = slate();
    let list = |ids: &[&'static str]| -> Vec<Game<'static>> {
        ids.iter().map(|id| game(Final, id, TEAMS, 0)).collect()
    };
    refresh(&mut slate, 0, &list(&["a", "b", "c"]));
    refresh(&mut slate, 1, &list(&["x", "y"]));
    // One added in the middle, one gone.
    refresh(&mut slate, 0, &list(&["a", "n", "c"]));
    assert_eq!(order(&slate), ["a", "n", "c", "x", "y"]);
    // Turned round, with one added at each end.
    refresh(&mut slate, 0, &list(&["p", "c", "n", "a", "q"]));
    assert_eq!(order(&slate), ["p", "c", "n", "a", "q", "x", "y"]);
    // The same id in another league is another game.
    refresh(&mut slate, 1, &list(&["a", "x"]));
    assert_eq!(order(&slate), ["p", "c", "n", "a", "q", "a", "x"]);
    // A list that names a game twice has it once.
    refresh(&mut slate, 1, &list(&["x", "a", "x"]));
    assert_eq!(order(&slate), ["p", "c", "n", "a", "q", "x", "a"]);
}

fn numbered(count: usize) -> Vec<String> {
    (0..count).map(|game| format!("g{game}")).collect()
}

fn games<'a>(state: GameState, ids: &'a [String]) -> Vec<Game<'a>> {
    ids.iter()
        .enumerate()
        .map(|(score, id)| game(state, id, TEAMS, score as u16))
        .collect()
}

fn with_rows(slate: &Slate) -> usize {
    scores(slate).iter().flatten().count()
}

#[test]
fn a_league_can_change_every_game_in_a_full_slate() {
    let mut slate = slate();
    let old = numbered(MAX_SLATE);
    refresh(&mut slate, 0, &games(Final, &old));
    assert_eq!(slate.games(), MAX_SLATE);
    let new: Vec<String> = old.iter().map(|id| format!("n{id}")).collect();
    refresh(&mut slate, 0, &games(Final, &new));
    assert_eq!(order(&slate), new);
    assert_eq!(with_rows(&slate), MAX_ROWS);
}

#[test]
fn when_the_pool_is_full_finished_games_go_without_first_then_games_to_start() {
    let mut slate = slate();
    let ids = numbered(MAX_ROWS);
    refresh(&mut slate, 1, &games(Final, &ids));
    assert_eq!(with_rows(&slate), MAX_ROWS);

    // One more finished game outranks none of them.
    refresh(&mut slate, 0, &[game(Final, "f", TEAMS, 1)]);
    assert_eq!(slate.at(0).unwrap().id, "f");
    assert!(slate.at(0).unwrap().row.is_none());

    // A game to start takes the row of the last finished one, and a game in
    // play that of the next last.
    refresh(
        &mut slate,
        0,
        &[game(Pregame, "p", TEAMS, 1), game(Live, "l", TEAMS, 2)],
    );
    assert_eq!(&order(&slate)[..2], ["l", "p"]);
    let mut expected: Vec<Option<u16>> = vec![Some(2), Some(1)];
    expected.extend((0..MAX_ROWS as u16 - 2).map(Some));
    expected.extend([None, None]);
    assert_eq!(scores(&slate), expected);

    // With nothing but games in play, no more get one.
    let mut slate = common::slate();
    refresh(&mut slate, 0, &games(Live, &ids));
    refresh(&mut slate, 1, &[game(Live, "l", TEAMS, 1)]);
    assert!(slate.at(MAX_ROWS as u8).unwrap().row.is_none());
}

#[test]
fn a_league_is_short_of_rows_once_there_is_a_place_for_the_ones_it_lost() {
    let mut slate = slate();
    let ids = numbered(MAX_ROWS);
    refresh(&mut slate, 0, &games(Final, &ids));
    refresh(&mut slate, 1, &[game(Final, "late", TEAMS, 1)]);
    assert!(
        !slate.short_of_rows(1),
        "there is no place, and asking again would not make one"
    );

    // The first league's day shrinks. The second league's list has not
    // changed, so nothing but a full answer can bring its row.
    refresh(&mut slate, 0, &games(Final, &ids[1..]));
    assert!(slate.short_of_rows(1));
    assert!(!slate.short_of_rows(0));
    refresh(&mut slate, 1, &[game(Final, "late", TEAMS, 1)]);
    assert!(!slate.short_of_rows(1));
    assert_eq!(with_rows(&slate), MAX_ROWS);
}

#[test]
fn a_league_whose_row_was_taken_is_short_of_it_too() {
    let mut slate = slate();
    let ids = numbered(MAX_ROWS);
    refresh(&mut slate, 0, &games(Final, &ids));
    refresh(&mut slate, 1, &[game(Live, "l", TEAMS, 1)]);
    assert!(!slate.short_of_rows(0));
    refresh(&mut slate, 1, &[]);
    assert!(slate.short_of_rows(0));
}

#[test]
fn a_row_left_out_is_owed_when_a_kept_one_no_longer_outranks_it() {
    let mut slate = slate();
    let ids = numbered(MAX_ROWS);
    refresh(&mut slate, 0, &games(Live, &ids));
    refresh(&mut slate, 1, &[game(Pregame, "tonight", TEAMS, 1)]);
    assert!(!slate.short_of_rows(1));

    // The pool is as full as it was, but of finished games.
    refresh(&mut slate, 0, &games(Final, &ids));
    assert!(slate.short_of_rows(1));
}

#[test]
fn a_change_of_leagues_forgets_the_rows() {
    let mut slate = slate();
    let ids = numbered(MAX_ROWS);
    refresh(&mut slate, 0, &games(Live, &ids));
    slate.freeze();
    slate.set_sources(&sources());
    refresh(&mut slate, 0, &[game(Final, "1", TEAMS, 9)]);
    assert_eq!(slate.rebuild(), Settled::AtTop, "and it is not frozen");
    assert_eq!(scores(&slate), [Some(9)]);
}

#[test]
fn a_game_only_a_pin_is_holding_has_no_row() {
    let mut slate = slate();
    refresh(&mut slate, 0, &[game(Live, "1", TEAMS, 1)]);
    slate.rebuild();
    pin_on(&mut slate, 1);
    refresh(&mut slate, 0, &[game(Live, "2", TEAMS, 2)]);
    assert_eq!(slate.rebuild(), Settled::Absent);
    assert_eq!(slate.current().unwrap().id, "1");
    assert!(slate.current().unwrap().row.is_none());
}

/// Four games in two leagues, the board on `a`.
fn on_the_panel() -> Slate {
    let mut slate = slate();
    refresh(
        &mut slate,
        0,
        &[game(Live, "a", TEAMS, 1), game(Live, "b", TEAMS, 2)],
    );
    refresh(
        &mut slate,
        1,
        &[game(Live, "x", TEAMS, 3), game(Pregame, "y", TEAMS, 0)],
    );
    slate.rebuild();
    slate.freeze();
    slate
}

#[test]
fn a_frozen_slate_changes_its_scores_and_not_its_order() {
    let mut slate = on_the_panel();
    // `a` finishes, `b` leaves the day, `n` joins it, and `y` starts.
    refresh(
        &mut slate,
        0,
        &[game(Live, "n", TEAMS, 9), game(Final, "a", TEAMS, 5)],
    );
    refresh(
        &mut slate,
        1,
        &[game(Live, "y", TEAMS, 6), game(Live, "x", TEAMS, 7)],
    );
    assert_eq!(slate.rebuild(), Settled::Stayed);
    assert_eq!(order(&slate), ["a", "b", "x", "y"]);
    assert_eq!(scores(&slate), [Some(5), Some(2), Some(7), Some(6)]);

    // A game can still be chosen from what is on the panel.
    pin_on(&mut slate, 1);
    assert_eq!(slate.current().unwrap().id, "b");
    pin_on(&mut slate, 2);
    assert_eq!(slate.current().unwrap().id, "y");

    assert_eq!(slate.thaw(), Settled::Stayed);
    assert_eq!(order(&slate), ["n", "x", "y", "a"]);
    assert_eq!(scores(&slate), [Some(9), Some(7), Some(6), Some(5)]);
    assert_eq!(slate.current().unwrap().id, "y");

    // The league's own order is its list's again at the next refresh.
    refresh(
        &mut slate,
        1,
        &[game(Live, "y", TEAMS, 6), game(Live, "x", TEAMS, 7)],
    );
    assert_eq!(order(&slate), ["n", "y", "x", "a"]);
}

#[test]
fn a_game_that_leaves_and_returns_while_frozen_never_left() {
    let mut slate = on_the_panel();
    refresh(&mut slate, 0, &[game(Live, "b", TEAMS, 2)]);
    refresh(
        &mut slate,
        0,
        &[game(Live, "a", TEAMS, 8), game(Live, "b", TEAMS, 2)],
    );
    assert_eq!(slate.thaw(), Settled::Stayed);
    assert_eq!(order(&slate), ["a", "b", "x", "y"]);
    assert_eq!(scores(&slate)[0], Some(8));
}

#[test]
fn the_thaw_settles_the_board_as_a_refresh_would() {
    // Unpinned, on a game that left: the top of what is there.
    let mut slate = on_the_panel();
    refresh(&mut slate, 0, &[game(Live, "b", TEAMS, 2)]);
    assert_eq!(slate.rebuild(), Settled::Stayed, "not while it is up");
    assert_eq!(slate.current().unwrap().id, "a");
    assert_eq!(slate.thaw(), Settled::AtTop);
    assert_eq!(slate.current().unwrap().id, "b");

    // Pinned: held.
    let mut slate = on_the_panel();
    pin_on(&mut slate, 4);
    refresh(&mut slate, 0, &[game(Live, "b", TEAMS, 2)]);
    assert_eq!(slate.thaw(), Settled::Absent);
    assert_eq!(slate.current().unwrap().id, "a");

    // Held all along, and back on the day before the list came down.
    slate.freeze();
    assert_eq!(slate.rebuild(), Settled::Absent);
    refresh(&mut slate, 0, &[game(Live, "a", TEAMS, 3)]);
    assert_eq!(slate.thaw(), Settled::Stayed);
    assert!(!slate.held());
}

#[test]
fn no_row_on_the_panel_is_taken_for_another_game() {
    let mut slate = slate();
    let ids = numbered(MAX_ROWS);
    refresh(&mut slate, 0, &games(Final, &ids));
    slate.rebuild();
    slate.freeze();
    refresh(&mut slate, 1, &[game(Live, "l", TEAMS, 1)]);
    assert_eq!(with_rows(&slate), MAX_ROWS);
    assert!(!slate.short_of_rows(1));

    slate.thaw();
    assert!(slate.short_of_rows(1), "it is owed one from here");
}

#[test]
fn a_full_frozen_slate_leaves_new_games_out_and_updates_the_rest() {
    let mut slate = slate();
    let ids = numbered(MAX_SLATE);
    refresh(&mut slate, 0, &games(Live, &ids));
    slate.rebuild();
    slate.freeze();
    let mut news = vec![game(Live, "new", TEAMS, 1)];
    news.extend(games(Final, &ids));
    refresh(&mut slate, 0, &news);
    assert_eq!(slate.thaw(), Settled::Stayed);
    assert_eq!(order(&slate), ids, "every game was still named");
    assert_eq!(slate.rotating(), MAX_SLATE, "all finished now");
}

#[test]
fn a_day_of_version_2_lists_polls_and_has_no_list_to_open() {
    let mut course = Course::new();
    course.set_sources(&sources());
    let plan = course.begin(0, 60_000);
    assert_eq!(plan, Plan::Start);
    let body = version_2(&[(Final, "401000001"), (Live, "401000002")]);
    scoreboard_model::WireFeed
        .list(&body, &mut course.update_source(0))
        .unwrap();
    course.listed(plan, true, 0).unwrap();
    assert_eq!(course.slate().current().unwrap().id, "401000002");
    course.committed(0, "401000002");
    assert_eq!(course.turn(1, 1_000), Turned::Nowhere);
    assert!(!course.list_open());
    assert!(!course.slate().locked());
    assert_eq!(course.slate().current().unwrap().id, "401000002");
}

/// A small generator, so that a failure is the same failure every run.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % bound
    }
}

/// The in-place slate against the plain idea of one: after any run of
/// refreshes its order is that of the newest lists, every row is its own
/// game's, and, once each league that is short of rows has been asked again,
/// the pool holds as many rows as it can, of the games that should have them.
#[test]
fn any_run_of_refreshes_ends_where_fresh_lists_would() {
    let claim = |state| match state {
        Live => 2,
        Pregame => 1,
        Final => 0,
    };
    let ids: Vec<String> = (0..70).map(|id| format!("{}", 401_000_000 + id)).collect();
    let mut random = Random(7);
    for _ in 0..40 {
        let mut slate = slate();
        // Per league: the game's number, its state, its score and whether it
        // is sent with a row.
        let mut lists: [Vec<(usize, GameState, u16, bool)>; 3] = Default::default();
        let send = |slate: &mut Slate, source: usize, list: &[(usize, GameState, u16, bool)]| {
            let games: Vec<Game<'_>> = list
                .iter()
                .map(|&(id, state, score, row)| {
                    if row {
                        game(state, &ids[id], TEAMS, score)
                    } else {
                        rowless(state, &ids[id])
                    }
                })
                .collect();
            refresh(slate, source as u8, &games);
        };
        for _ in 0..30 {
            let source = random.below(3);
            let mut numbers: Vec<usize> = (0..ids.len()).collect();
            for place in (1..numbers.len()).rev() {
                numbers.swap(place, random.below(place + 1));
            }
            numbers.truncate(random.below(54));
            lists[source] = numbers
                .into_iter()
                .map(|id| {
                    let state = [Live, Pregame, Final][random.below(3)];
                    (id, state, random.below(1_000) as u16, random.below(8) > 0)
                })
                .collect();
            send(&mut slate, source, &lists[source]);
            slate.rebuild();

            let mut expected = Vec::new();
            for state in [Live, Pregame, Final] {
                for list in &lists {
                    expected.extend(list.iter().filter(|game| game.1 == state).copied());
                }
            }
            let names: Vec<&str> = expected.iter().map(|game| ids[game.0].as_str()).collect();
            assert_eq!(order(&slate), names);

            for (source, list) in lists.iter().enumerate() {
                if slate.short_of_rows(source as u8) {
                    send(&mut slate, source, list);
                    assert!(!slate.short_of_rows(source as u8));
                }
            }
            slate.rebuild();
            let kept = scores(&slate);
            let sent = expected.iter().filter(|game| game.3).count();
            assert_eq!(with_rows(&slate), sent.min(MAX_ROWS));
            let mut weakest_kept = u8::MAX;
            let mut strongest_left_out = 0;
            for (&(_, state, score, row), kept) in expected.iter().zip(&kept) {
                match kept {
                    Some(kept) => {
                        assert!(row);
                        assert_eq!(*kept, score);
                        weakest_kept = weakest_kept.min(claim(state));
                    }
                    None if row => strongest_left_out = strongest_left_out.max(claim(state)),
                    None => {}
                }
            }
            assert!(weakest_kept >= strongest_left_out);
        }
    }
}
