//! Which crest the idle poller fetches next, read from the slate's rows.

mod common;

use common::{game, pin_on, refresh, rowless, slate};
use scoreboard_model::prefetch::MAX_FAILED;
use scoreboard_model::{Crest, Slate, Warmer};
use scoreboard_wire::GameState::{Final, Live};

const MLB: &str = "baseball/mlb";

/// The crest pool, as the selector sees it: the `(league key, abbreviation)`
/// pairs that are already cached.
#[derive(Default)]
struct Pool(Vec<(&'static str, String)>);

impl Pool {
    fn of(league: &'static str, crests: &[&str]) -> Pool {
        let mut pool = Pool::default();
        for crest in crests {
            pool.hold(league, crest);
        }
        pool
    }

    fn hold(&mut self, league: &'static str, abbreviation: &str) {
        self.0.push((league, abbreviation.to_string()));
    }

    fn cached(&self) -> impl Fn(&str, &str) -> bool + '_ {
        move |league, abbreviation| {
            self.0
                .iter()
                .any(|(held, crest)| *held == league && crest == abbreviation)
        }
    }
}

fn next(warmer: &Warmer, slate: &Slate, pool: &Pool) -> Option<(u8, String)> {
    warmer
        .next(slate, pool.cached())
        .map(|crest| (crest.source, crest.abbreviation.as_str().to_string()))
}

fn mlb(abbreviation: &str) -> Option<(u8, String)> {
    Some((0, abbreviation.to_string()))
}

/// Three MLB games, all final, so every one of them rotates.
fn three_games() -> Slate {
    let mut slate = slate();
    refresh(
        &mut slate,
        0,
        &[
            game(Final, "m1", ("NYY", "BOS"), 0),
            game(Final, "m2", ("LAD", "SFG"), 0),
            game(Final, "m3", ("CHC", "STL"), 0),
        ],
    );
    slate.rebuild();
    slate
}

/// Fail this crest until the selector stops asking for it.
fn give_up_on(warmer: &mut Warmer, slate: &Slate, pool: &Pool, abbreviation: &str) {
    for _ in 0..3 {
        let crest = warmer.next(slate, pool.cached()).expect("a crest to try");
        assert_eq!(crest.abbreviation.as_str(), abbreviation);
        warmer.missed(&crest);
    }
}

#[test]
fn an_empty_rotation_has_nothing_to_warm() {
    let mut slate = slate();
    slate.rebuild();
    assert_eq!(next(&Warmer::new(), &slate, &Pool::default()), None);
}

#[test]
fn crests_are_warmed_in_rotation_order_starting_at_the_game_on_screen() {
    let mut slate = three_games();
    slate.advance();
    let warmer = Warmer::new();
    let mut pool = Pool::default();
    // Away before home, game before game, round past the end to the top.
    for abbreviation in ["LAD", "SFG", "CHC", "STL", "NYY", "BOS"] {
        assert_eq!(next(&warmer, &slate, &pool), mlb(abbreviation));
        pool.hold(MLB, abbreviation);
    }
    assert_eq!(
        next(&warmer, &slate, &pool),
        None,
        "everything is warm, so an idle board fetches nothing at all"
    );
}

#[test]
fn a_game_without_a_row_is_passed_over() {
    let mut slate = slate();
    refresh(
        &mut slate,
        0,
        &[
            rowless(Final, "m1"),
            game(Final, "m2", ("", "SFG"), 0),
            rowless(Final, "m3"),
        ],
    );
    slate.rebuild();
    let warmer = Warmer::new();
    assert_eq!(
        next(&warmer, &slate, &Pool::default()),
        mlb("SFG"),
        "and an empty abbreviation is not a crest"
    );
    assert_eq!(next(&warmer, &slate, &Pool::of(MLB, &["SFG"])), None);
}

#[test]
fn a_board_pinned_outside_the_rotation_is_warmed_from_the_top_of_it() {
    let mut slate = slate();
    refresh(
        &mut slate,
        0,
        &[
            game(Live, "m1", ("NYY", "BOS"), 0),
            game(Live, "m2", ("LAD", "SFG"), 0),
            game(Final, "m3", ("CHC", "STL"), 0),
        ],
    );
    slate.rebuild();
    pin_on(&mut slate, 2);
    assert_eq!(slate.current().unwrap().id, "m3");

    // Only the two games in play; the pinned final is not the warmer's
    // business, and neither is any other game outside the rotation.
    let warmer = Warmer::new();
    let mut pool = Pool::default();
    for abbreviation in ["NYY", "BOS", "LAD", "SFG"] {
        assert_eq!(next(&warmer, &slate, &pool), mlb(abbreviation));
        pool.hold(MLB, abbreviation);
    }
    assert_eq!(next(&warmer, &slate, &pool), None);
}

#[test]
fn the_same_abbreviation_in_two_leagues_is_two_crests() {
    let mut slate = slate();
    refresh(&mut slate, 0, &[game(Final, "m1", ("POR", "BOS"), 0)]);
    refresh(&mut slate, 2, &[game(Final, "s1", ("POR", "SEA"), 0)]);
    slate.rebuild();

    let mut warmer = Warmer::new();
    let pool = Pool::of(MLB, &["BOS"]);
    give_up_on(&mut warmer, &slate, &pool, "POR");
    assert_eq!(
        next(&warmer, &slate, &pool),
        Some((2, "POR".to_string())),
        "neither cached nor given up on by way of the other league's"
    );
}

#[test]
fn a_crest_that_keeps_failing_stops_blocking_the_ones_behind_it() {
    let slate = three_games();
    let mut warmer = Warmer::new();
    let pool = Pool::default();
    give_up_on(&mut warmer, &slate, &pool, "NYY");
    assert_eq!(
        next(&warmer, &slate, &pool),
        mlb("BOS"),
        "its opponent's crest is still worth having"
    );
}

#[test]
fn a_failure_is_forgotten_when_the_team_leaves_the_day_and_not_before() {
    let mut slate = three_games();
    let mut warmer = Warmer::new();
    let pool = Pool::default();
    give_up_on(&mut warmer, &slate, &pool, "NYY");

    // Another game starts, which takes the team out of the rotation only.
    refresh(
        &mut slate,
        0,
        &[
            game(Final, "m1", ("NYY", "BOS"), 0),
            game(Live, "m2", ("LAD", "SFG"), 0),
        ],
    );
    slate.rebuild();
    warmer.prune(&slate);
    refresh(&mut slate, 0, &[game(Final, "m1", ("NYY", "BOS"), 0)]);
    slate.rebuild();
    warmer.prune(&slate);
    assert_eq!(next(&warmer, &slate, &pool), mlb("BOS"));

    refresh(&mut slate, 0, &[]);
    slate.rebuild();
    warmer.prune(&slate);
    refresh(&mut slate, 0, &[game(Final, "m9", ("NYY", "TOR"), 0)]);
    slate.rebuild();
    assert_eq!(next(&warmer, &slate, &pool), mlb("NYY"));
}

#[test]
fn a_full_record_of_dead_crests_ends_the_warming() {
    let mut slate = slate();
    let ids: Vec<String> = (0..MAX_FAILED).map(|id| format!("m{id}")).collect();
    let teams: Vec<(String, String)> = (0..MAX_FAILED)
        .map(|team| (format!("A{team}"), format!("H{team}")))
        .collect();
    let games: Vec<_> = ids
        .iter()
        .zip(&teams)
        .map(|(id, (away, home))| game(Final, id, (away, home), 0))
        .collect();
    refresh(&mut slate, 0, &games);
    slate.rebuild();

    let mut warmer = Warmer::new();
    let pool = Pool::default();
    for (dead, (away, home)) in teams[..MAX_FAILED / 2].iter().enumerate() {
        give_up_on(&mut warmer, &slate, &pool, away);
        if dead + 1 == MAX_FAILED / 2 {
            // The last record is one that is still counting. The board moves
            // on and another crest fails: it takes that place.
            let passing = Crest {
                source: 0,
                abbreviation: "H7".try_into().unwrap(),
            };
            warmer.missed(&passing);
        }
        give_up_on(&mut warmer, &slate, &pool, home);
    }
    assert_eq!(
        next(&warmer, &slate, &pool),
        None,
        "this many is the endpoint's failure and not the teams'"
    );
}
