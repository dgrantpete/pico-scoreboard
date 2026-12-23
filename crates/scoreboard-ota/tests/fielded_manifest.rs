//! Can the firmware already in the field read the manifest the backend now
//! serves?
//!
//! The manifest gained a key, `"hardware"`. Every unit in the field polls
//! `/fw/manifest` with a parser that was written before the key existed, and
//! an update is the only way any of them gets a newer one. If that parser
//! refused the new shape, each unit would answer "manifest did not parse" to
//! every check from then on and could only be recovered over USB.
//!
//! So the parser those units run is kept here, as it was released, and put to
//! the bytes the backend serves:
//!
//! * `fielded/manifest_9c34c54.rs` is `crates/scoreboard-ota/src/manifest.rs`
//!   at commit `9c34c54`, the source of release `2026.12.21-9c34c54`. It is a
//!   copy, never edited; [`the_copy_is_the_parser_that_was_released`] holds it
//!   to the digest of that commit's file. Every earlier release of the Rust
//!   firmware read the manifest through the same `Wire` struct: the file has
//!   one other commit behind it (`f10cd05`), which changed how hex digits are
//!   walked and nothing else. Its docs speak of gift units on MicroPython;
//!   that was out of date by 2026-12-23, when no unit ran it.
//! * `fielded/served_manifest.json` is one manifest exactly as the backend
//!   writes it. The backend's own tests hold its serializer to that file
//!   (`backend/src/fw_update/handler.rs`), so the shape tested here is the
//!   shape served, key order included.
//!
//! What this cannot show is the released *binary*. It runs the released source
//! on the host, against this workspace's lockfile: `serde-json-core` is the
//! same 0.6.0 the firmware pins exactly, and `serde` is whichever 1.0 patch
//! the root `Cargo.lock` holds, which need not be the one the firmware's own
//! lockfile held on release day.

use sha2::{Digest, Sha256};

// The released parser's own tests come along with it and run here too. What
// they do not use of its public surface is not dead code that wants removing,
// and its formatting is the release's, not this tree's: it is a copy.
#[allow(dead_code)]
#[rustfmt::skip]
#[path = "fielded/manifest_9c34c54.rs"]
mod fielded;

const RELEASED_SOURCE: &str = include_str!("fielded/manifest_9c34c54.rs");

/// `git show 9c34c54:crates/scoreboard-ota/src/manifest.rs | sha256sum`
const RELEASED_SOURCE_SHA256: &str =
    "6298cedf49746a7513bf451f599affa679f3184c20343b6e7cf74de7af6cdd4b";

const SERVED: &str = include_str!("fielded/served_manifest.json");

/// The active partition's size, as the firmware passes it.
const MAX: u32 = 1536 * 1024;

/// A manifest with its keys in the given order.
fn manifest(members: &[&str]) -> String {
    format!("{{{}}}", members.join(","))
}

/// The five members the released firmware knows, in the order the backend
/// writes them.
fn released_members() -> [String; 5] {
    [
        r#""version":"2026.12.22-a1b2c3d""#.to_string(),
        format!(r#""sha256":"{}""#, "ab".repeat(32)),
        r#""size":712345"#.to_string(),
        format!(r#""signature":"{}""#, "cd".repeat(64)),
        r#""channel":"stable""#.to_string(),
    ]
}

#[test]
fn the_copy_is_the_parser_that_was_released() {
    // Git may check the file out with either line ending (`core.autocrlf` is
    // on for this repository); what it stores, and what was hashed, has `\n`.
    let as_stored = RELEASED_SOURCE.replace("\r\n", "\n");
    assert_eq!(
        hex::encode(Sha256::digest(as_stored.as_bytes())),
        RELEASED_SOURCE_SHA256,
        "tests/fielded/manifest_9c34c54.rs is no longer the file released at \
         9c34c54. It is a record of what units in the field run, not code to \
         maintain: restore it with \
         `git show 9c34c54:crates/scoreboard-ota/src/manifest.rs`."
    );
}

#[test]
fn the_released_parser_reads_the_manifest_the_backend_serves() {
    let parsed = fielded::parse(SERVED.trim_end().as_bytes(), fielded::Channel::Stable, MAX)
        .unwrap_or_else(|error| {
            panic!(
                "released firmware would answer {:?} to every update check, and \
                 could not be updated out of it: {SERVED}",
                error.as_str()
            )
        });

    assert_eq!(parsed.version.as_str(), "2026.12.22-a1b2c3d");
    assert_eq!(parsed.sha256, [0xAB; 32]);
    assert_eq!(parsed.size, 712_345);
    assert_eq!(parsed.signature, [0xCD; 64]);
    assert_eq!(parsed.channel, fielded::Channel::Stable);
}

#[test]
fn todays_parser_reads_it_as_the_released_one_does() {
    // The other half: the firmware that asks for the key finds it in what the
    // backend serves, and agrees with its predecessor about the rest.
    let served = SERVED.trim_end().as_bytes();
    let now = scoreboard_ota::manifest::parse(served, scoreboard_ota::Channel::Stable, MAX)
        .unwrap_or_else(|error| panic!("{:?} for {SERVED}", error.as_str()));
    let released = fielded::parse(served, fielded::Channel::Stable, MAX).unwrap();

    assert_eq!(now.version, released.version);
    assert_eq!(now.sha256, released.sha256);
    assert_eq!(now.size, released.size);
    assert_eq!(now.signature, released.signature);
    assert_eq!(now.channel.as_str(), released.channel.as_str());
}

#[test]
fn the_served_manifest_is_the_released_shape_and_one_more_key() {
    // What the two tests around this one lean on: the file the backend is
    // held to differs from what released firmware has always been served by
    // `"hardware"` and by nothing else.
    let mut members: Vec<String> = released_members().into();
    members.push(r#""hardware":1"#.to_string());
    let members: Vec<&str> = members.iter().map(String::as_str).collect();
    assert_eq!(SERVED.trim_end(), manifest(&members));
}

#[test]
fn the_released_parser_skips_the_new_key_wherever_it_is_written() {
    // The backend writes it last. Nothing a unit in the field does may depend
    // on that staying so, so the key is tried in every position, at both ends
    // of its range, and with the whitespace a pretty-printer would add.
    let known = released_members();
    for hardware in [
        r#""hardware":1"#,
        r#""hardware":4294967295"#,
        r#""hardware": 1 "#,
    ] {
        for position in 0..=known.len() {
            let mut members: Vec<&str> = known.iter().map(String::as_str).collect();
            members.insert(position, hardware);
            let body = manifest(&members);

            let parsed = fielded::parse(body.as_bytes(), fielded::Channel::Stable, MAX)
                .unwrap_or_else(|error| panic!("{:?} for {body}", error.as_str()));
            assert_eq!(parsed.version.as_str(), "2026.12.22-a1b2c3d", "{body}");
            assert_eq!(parsed.sha256, [0xAB; 32], "{body}");
            assert_eq!(parsed.size, 712_345, "{body}");
            assert_eq!(parsed.signature, [0xCD; 64], "{body}");
        }
    }
}
