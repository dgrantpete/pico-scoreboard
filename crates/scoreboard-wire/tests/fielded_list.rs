//! What does firmware already in the field make of the games list the backend
//! now serves?
//!
//! Released firmware reads version 2 of the list, a state and an id a game.
//! The backend serves version 3 to everyone, so until such a unit has updated
//! it cannot read any league. What keeps that safe is that it *knows* it
//! cannot: its poll fails, and a failing poll is what brings its update check
//! forward. A list misread as empty, or as other games, would count as a good
//! poll and leave the unit there.
//!
//! So the decoder those units run is kept here, as it was released, and put to
//! the bytes the backend serves:
//!
//! * `fielded/*_c9a227f.rs` are `list.rs` and the three modules it is built on
//!   (`codec.rs`, `common.rs`, `error.rs`) from `crates/scoreboard-wire/src/`
//!   at commit `c9a227f`, the source of release `2026.12.23-c9a227f`. They are
//!   copies, never edited; [`the_copies_are_the_files_that_were_released`]
//!   holds them to the digests of that commit's files. `list.rs` has had no
//!   other version since the crate was written.
//! * `backend/testdata/wire_lists/` holds each league's list as the backend
//!   encodes it, which the backend's own tests hold it to.
//!
//! What this cannot show is the released *binary*: it is the released source,
//! run on the host.

extern crate alloc;

use std::path::{Path, PathBuf};

use scoreboard_wire::games;
use sha2::{Digest, Sha256};

// The copies name each other through the crate root, as they did in the crate
// they come from, so they are modules of this file's root and the constants
// they look for there are below. The values are the released `lib.rs`'s. What
// a list does not use of them is not dead code that wants removing, and their
// formatting is the release's.
#[allow(dead_code)]
#[rustfmt::skip]
#[path = "fielded/codec_c9a227f.rs"]
mod codec;
#[allow(dead_code)]
#[rustfmt::skip]
#[path = "fielded/common_c9a227f.rs"]
mod common;
#[allow(dead_code)]
#[rustfmt::skip]
#[path = "fielded/error_c9a227f.rs"]
mod error;
#[allow(dead_code)]
#[rustfmt::skip]
#[path = "fielded/list_c9a227f.rs"]
mod list;

use common::{GameState, TeamColors};
use error::DecodeErrorKind;

const WIRE_VERSION: u8 = 2;
const HEADER_LEN: usize = 2;
const MAX_STRING_BYTES: usize = 255;
const MAX_LINE_SCORE: usize = 255;
const MAX_GAMES: usize = 255;

/// Each copy and `git show c9a227f:crates/scoreboard-wire/src/<name> | sha256sum`.
const RELEASED: [(&str, &str, &str); 4] = [
    (
        "list.rs",
        include_str!("fielded/list_c9a227f.rs"),
        "27c87c81a6259c097f90ec118863fa38d38197b50fa8df3bcd3401cbf73692bd",
    ),
    (
        "codec.rs",
        include_str!("fielded/codec_c9a227f.rs"),
        "a472c56ed19c0080329f5693542fe26615f0f0329783d3d74239853ea62daefe",
    ),
    (
        "common.rs",
        include_str!("fielded/common_c9a227f.rs"),
        "1038ec5aeb25318ec4fc6fa971dae55d23a91e3dec6153f18eef69ff0653150f",
    ),
    (
        "error.rs",
        include_str!("fielded/error_c9a227f.rs"),
        "327a7ebc7f7e52c43227f20af3a6ffb74778e040f66c3e5d98b296c3d480e0ae",
    ),
];

#[test]
fn the_copies_are_the_files_that_were_released() {
    for (name, source, digest) in RELEASED {
        // Git may check the file out with either line ending; what it stores,
        // and what was hashed, has `\n`.
        let as_stored = source.replace("\r\n", "\n");
        assert_eq!(
            hex::encode(Sha256::digest(as_stored.as_bytes())),
            digest,
            "tests/fielded's copy of {name} is no longer the file released at \
             c9a227f. It is a record of what units in the field run, not code \
             to maintain: restore it with \
             `git show c9a227f:crates/scoreboard-wire/src/{name}`."
        );
    }
}

/// What the released poll loop does with a body: hands each game to the slate
/// until the first error, which fails the league. Returns the games it took.
fn released_unit_reads(body: &[u8]) -> (Vec<(GameState, String)>, Result<(), error::DecodeError>) {
    let mut taken = Vec::new();
    let games = match list::decode(body) {
        Ok(games) => games,
        Err(error) => return (taken, Err(error)),
    };
    for game in games {
        match game {
            Ok(game) => taken.push((game.state, game.id.to_string())),
            Err(error) => return (taken, Err(error)),
        }
    }
    (taken, Ok(()))
}

fn assert_refused(body: &[u8], what: &str) {
    let (taken, result) = released_unit_reads(body);
    assert_eq!(taken, [], "{what}: no game may reach the slate");
    let error = result.expect_err(what);
    assert_eq!(error.offset, 0, "{what}");
    assert_eq!(error.kind, DecodeErrorKind::UnsupportedVersion(3), "{what}");
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {dir:?}: {e}")) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// Without this the refusals below would prove nothing: the copy reads the
/// list it was written for.
#[test]
fn the_released_decoder_reads_the_list_it_was_released_with() {
    let body = b"\x02\x02\x01\x09401570001\x02\x09401570002";
    let (taken, result) = released_unit_reads(body);
    assert_eq!(result, Ok(()));
    assert_eq!(
        taken,
        [
            (GameState::Live, "401570001".to_string()),
            (GameState::Final, "401570002".to_string()),
        ]
    );
}

#[test]
fn the_released_decoder_refuses_every_leagues_list() {
    let mut paths = Vec::new();
    collect(
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../backend/testdata/wire_lists"
        )),
        &mut paths,
    );
    assert_eq!(paths.len(), 7, "one list a league: {paths:?}");
    for path in paths {
        let what = path.display().to_string();
        let body = std::fs::read(&path).unwrap();
        assert!(games::decode(&body).unwrap().remaining() > 0, "{what}");
        assert_refused(&body, &what);
        // However much of it arrives.
        for len in 1..body.len() {
            assert_refused(&body[..len], &format!("{what}, first {len} bytes"));
        }
    }
}

/// A league with no games is the body most like the old one: the same two
/// bytes but for the version.
#[test]
fn the_released_decoder_does_not_take_an_empty_league_for_a_day_off() {
    let mut buffer = [0u8; 8];
    let mut sink = scoreboard_wire::SliceSink::new(&mut buffer);
    games::encode(&[], &mut sink).unwrap();
    assert_eq!(sink.written(), [3, 0]);
    assert_refused(sink.written(), "an empty league");
}

/// The version is looked at before anything else, so nothing a list can say
/// changes the answer: any count, and any bytes after it.
#[test]
fn the_released_decoder_refuses_on_the_version_byte_alone() {
    for count in 0..=u8::MAX {
        for fill in 0..=u8::MAX {
            let mut body = [fill; 64];
            body[0] = games::LIST_VERSION;
            body[1] = count;
            assert_refused(&body, "arbitrary bytes behind version 3");
        }
    }
}
