//! Should this device install that image?
//!
//! Six answers, five of them "no". Each `no` is a failure that happened to a
//! real device, or was found waiting to, and the arm that prevents it says
//! which.
//!
//! # What is *not* a reason to refuse: the transport
//!
//! `firmware/src/ota.py` fetches its manifest and its image over TLS, and
//! treats having done so as part of the trust story. Nothing here does.
//! SPEC §8 moved authenticity from the transport to the artifact: the backend
//! signs the image with ed25519 and the device verifies it against a public key
//! compiled into itself, so a hostile network can substitute bytes all it likes
//! and `verify_and_mark_updated` will refuse to mark them. That is what buys
//! the removal of device-side TLS — 21 KB of standing record buffers and a
//! certificate store this firmware has nowhere to put.
//!
//! The consequence worth stating plainly: **the API key the device sends to
//! `/fw/*` travels in cleartext.** That is why `/fw/*` has a key of its own and
//! does not share the one the MicroPython firmware used for `/app/*` — see `backend/src/auth.rs`.

use crate::attempt::Attempt;
use crate::is_dev_build;
use crate::manifest::Manifest;

/// What this device knows about itself when it reads a manifest.
#[derive(Debug, Clone, Copy)]
pub struct Local<'a> {
    /// The version stamped into this image at build time.
    pub running: &'a str,
    /// `ota.enabled` from the device configuration.
    pub enabled: bool,
    /// The stored [`Attempt`], if there is one.
    pub record: Option<&'a Attempt>,
    /// Whether the running image still owes the bootloader its confirmation:
    /// it was swapped in or rolled back to, and has not yet been marked
    /// booted.
    pub unconfirmed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// `ota.enabled` is off.
    Disabled,
    /// This image was never published, and installing the manifest's image
    /// would be a **rollback**.
    ///
    /// `ota.py` solved this with the `/ota_dev` marker file, written by
    /// `build.py flash --release` whenever the flashed image's sha was not the
    /// published one — after the 2026-07-11 incident where a locally-built
    /// device "updated" itself backwards to the older published app and the
    /// littlefs and ROMFS halves ended up from different builds.
    ///
    /// The Rust firmware needs no marker file and no comparison against the
    /// manifest, because the image knows what it is: `publish-fw` is the only
    /// thing that stamps a real version, so anything else carries
    /// [`DEV_VERSION`](crate::DEV_VERSION) and says so about itself forever.
    /// A marker that had to be *written* could be missed; a prefix compiled
    /// into the image cannot.
    DevBuild,
    /// The manifest offers what is already running.
    Current,
    /// The stored [`Attempt`] refuses this version. See [`crate::attempt`].
    Blocked { reverted: bool, attempts: u8 },
    /// There is an image to install, and the running one has not yet been
    /// confirmed: nothing is installed, **and nothing is written**, until it
    /// has been.
    ///
    /// The bootloader takes no new image while it is still waiting to hear
    /// whether the last one is kept, so an install begun now fails at its
    /// first write to the staging partition. By then the attempt record has
    /// been rewritten to name the new version, which costs twice. The version
    /// is charged a failed attempt for an install that was never possible.
    /// And if the image on trial is then rolled back, the firmware that comes
    /// back reads the record to learn what failed, finds the new version's
    /// name where the trial image's should be, and blocks a version that was
    /// never run while leaving the one that failed free to be installed
    /// again.
    ///
    /// A trial can be long: an image that takes its wiring from a hardware
    /// description may spend five minutes looking for one, and the first
    /// check comes two minutes after boot. The check that finds this is not
    /// wasted. It reports what is on offer, and the next one, after the
    /// image is confirmed, installs it.
    Unconfirmed,
    /// Download it.
    Install,
}

impl Decision {
    /// The `status` field `POST /api/check-update` answers with.
    ///
    /// These strings are the SPA's contract (`frontend/src/lib/api/types.ts`'s
    /// `CheckUpdateResponse`), and they are `api_routes.py`'s before that —
    /// `dev_deploy` is named for the marker file that no longer exists,
    /// because renaming it would mean shipping a settings page that cannot
    /// read an older device. The sixth status, `no_network`, is not decided
    /// here: it is the answer when there is no poller to ask, which is a fact
    /// about the device's mode rather than about the manifest.
    pub const fn status(self) -> &'static str {
        match self {
            Decision::Disabled => "disabled",
            Decision::DevBuild => "dev_deploy",
            Decision::Current => "current",
            // Not `updating`, which the settings page reads as "about to
            // restart": nothing is. The message says what is being waited for.
            Decision::Blocked { .. } | Decision::Unconfirmed => "error",
            Decision::Install => "updating",
        }
    }

    /// Whether the caller should go on to download.
    pub const fn installs(self) -> bool {
        matches!(self, Decision::Install)
    }
}

/// What can be answered before the backend is asked anything: `Some` is a
/// refusal that needs no manifest, `None` means go and fetch one.
///
/// The app consults this before it opens a socket, so a device with updates
/// switched off, or a locally-built image, puts nothing on the wire however
/// the check was started — by the schedule, from the settings page, or by the
/// poll loop when its error screen first goes up
/// (`scoreboard_model::poll::Failure::owes_update_check`). The last is why it
/// lives here, where a desktop tests it, rather than as two `if`s beside the
/// socket: a bench unit on a dev build meets failing polls as a matter of
/// routine, and "a failed poll made it ask" must not be able to regress
/// unseen.
///
/// [`decide`] starts from the same two answers, so no manifest can turn a
/// refusal made here into anything else.
pub fn before_asking(enabled: bool, running: &str) -> Option<Decision> {
    if !enabled {
        return Some(Decision::Disabled);
    }
    if is_dev_build(running) {
        return Some(Decision::DevBuild);
    }
    None
}

/// The whole decision, in the order the reasons stop mattering.
///
/// `enabled` first because a device with updates switched off should not even
/// be described as "current" — the manifest is none of its business. The dev
/// guard before the version compare because a dev build is *always* a different
/// version from the published one, so the compare would always say "install"
/// and always be wrong.
///
/// Whether the running image is confirmed comes last, and stands only
/// between a version and its install: an unconfirmed image that is offered
/// what it already runs is current, and one offered a version its record
/// refuses is told so, because neither answer needs anything written.
pub fn decide(manifest: &Manifest, local: &Local<'_>) -> Decision {
    if let Some(refusal) = before_asking(local.enabled, local.running) {
        return refusal;
    }
    if manifest.version == local.running {
        return Decision::Current;
    }
    if let Some(record) = local.record
        && !record.permits(&manifest.version)
    {
        return Decision::Blocked {
            reverted: record.reverted,
            attempts: record.attempts,
        };
    }
    if local.unconfirmed {
        return Decision::Unconfirmed;
    }
    Decision::Install
}

/// What a [`Decision::Unconfirmed`] says, in the words the log line and the
/// settings page both use.
pub const UNCONFIRMED_MESSAGE: &str =
    "an update is available; it waits until the running image has been confirmed";

/// Why a [`Decision::Blocked`] blocked, in the words the log line and the
/// settings page both use.
///
/// The two cases are genuinely different faults — one image ran and failed, the
/// other never finished arriving — and this is the only place the difference is
/// ever reported.
pub fn blocked_message(reverted: bool) -> &'static str {
    if reverted {
        "this version was installed once and rolled back; publish a fix to retry"
    } else {
        "this version failed to install repeatedly; publish a fix to retry"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attempt::MAX_ATTEMPTS;
    use crate::manifest::{Channel, Version};

    fn offering(version: &str) -> Manifest {
        Manifest {
            version: Version::try_from(version).unwrap(),
            sha256: [0; 32],
            size: 1024,
            signature: [0; 64],
            channel: Channel::Stable,
        }
    }

    fn local<'a>(running: &'a str, record: Option<&'a Attempt>) -> Local<'a> {
        Local {
            running,
            enabled: true,
            record,
            unconfirmed: false,
        }
    }

    /// The same device, in the trial of the image it is running, or just
    /// rolled back to it.
    fn unconfirmed<'a>(running: &'a str, record: Option<&'a Attempt>) -> Local<'a> {
        Local {
            unconfirmed: true,
            ..local(running, record)
        }
    }

    #[test]
    fn a_newer_version_installs() {
        let decision = decide(&offering("v2"), &local("v1", None));
        assert_eq!(decision, Decision::Install);
        assert_eq!(decision.status(), "updating");
        assert!(decision.installs());
    }

    #[test]
    fn the_running_version_is_current() {
        let decision = decide(&offering("v1"), &local("v1", None));
        assert_eq!(decision, Decision::Current);
        assert_eq!(decision.status(), "current");
        assert!(!decision.installs());
    }

    #[test]
    fn a_disabled_device_never_looks_further() {
        let mut it = local("v1", None);
        it.enabled = false;
        assert_eq!(decide(&offering("v2"), &it), Decision::Disabled);
        // Even when it is already current: "disabled" is the honest answer.
        assert_eq!(decide(&offering("v1"), &it), Decision::Disabled);
    }

    #[test]
    fn a_dev_build_refuses_to_roll_itself_back() {
        // The 2026-07-11 incident, in one assertion. Without this arm the
        // version compare says "install" and the device downgrades itself to
        // the published image.
        assert_eq!(
            decide(&offering("2026.08.08-a1b2c3d"), &local("dev", None)),
            Decision::DevBuild
        );
        assert_eq!(
            decide(&offering("2026.08.08-a1b2c3d"), &local("dev-a1b2c3d", None)),
            Decision::DevBuild
        );
    }

    #[test]
    fn the_dev_guard_outranks_the_version_compare_but_not_the_enable_flag() {
        let mut it = local("dev", None);
        it.enabled = false;
        assert_eq!(decide(&offering("v2"), &it), Decision::Disabled);
    }

    /// The check the poll loop owes its error screen goes through the same
    /// door as every other, and this is the door: no request leaves for either.
    #[test]
    fn a_disabled_device_and_a_dev_build_are_refused_before_anything_is_asked() {
        assert_eq!(
            before_asking(false, "2026.08.08-a1b2c3d"),
            Some(Decision::Disabled)
        );
        assert_eq!(before_asking(true, "dev"), Some(Decision::DevBuild));
        assert_eq!(before_asking(true, "dev-a1b2c3d"), Some(Decision::DevBuild));
        assert_eq!(before_asking(false, "dev"), Some(Decision::Disabled));
    }

    #[test]
    fn a_published_image_with_updates_on_goes_and_asks() {
        assert_eq!(before_asking(true, "2026.08.08-a1b2c3d"), None);
    }

    #[test]
    fn no_manifest_overturns_a_refusal_made_before_asking() {
        for (enabled, running) in [(false, "v1"), (false, "dev"), (true, "dev"), (true, "v1")] {
            for offered in ["v1", "v2"] {
                let mut it = local(running, None);
                it.enabled = enabled;
                let decided = decide(&offering(offered), &it);
                match before_asking(enabled, running) {
                    Some(refusal) => assert_eq!(decided, refusal),
                    None => assert!(
                        !matches!(decided, Decision::Disabled | Decision::DevBuild),
                        "{decided:?} needed no manifest and was not refused before one"
                    ),
                }
            }
        }
    }

    #[test]
    fn a_reverted_version_is_blocked() {
        let mut record = Attempt::first("v2").unwrap();
        record.reverted = true;
        let decision = decide(&offering("v2"), &local("v1", Some(&record)));
        assert_eq!(
            decision,
            Decision::Blocked {
                reverted: true,
                attempts: 1
            }
        );
        assert_eq!(decision.status(), "error");
        assert!(!decision.installs());
    }

    #[test]
    fn a_version_that_never_finished_installing_is_blocked_after_the_last_try() {
        let mut record = Attempt::first("v2").unwrap();
        record.attempts = MAX_ATTEMPTS;
        assert_eq!(
            decide(&offering("v2"), &local("v1", Some(&record))),
            Decision::Blocked {
                reverted: false,
                attempts: MAX_ATTEMPTS
            }
        );
    }

    #[test]
    fn a_record_about_another_version_does_not_block_this_one() {
        let mut record = Attempt::first("v2").unwrap();
        record.reverted = true;
        assert_eq!(
            decide(&offering("v3"), &local("v1", Some(&record))),
            Decision::Install,
            "publishing a fix is what unblocks a stuck device"
        );
    }

    #[test]
    fn a_record_about_the_running_version_still_reads_as_current() {
        // The record left over from a successful install of v1. It names v1,
        // and v1 is what is running, so the answer is `Current` and not
        // `Blocked` — the version compare comes first for exactly this.
        let mut record = Attempt::first("v1").unwrap();
        record.attempts = MAX_ATTEMPTS;
        assert_eq!(
            decide(&offering("v1"), &local("v1", Some(&record))),
            Decision::Current
        );
    }

    #[test]
    fn the_two_blocked_messages_name_different_faults() {
        assert_ne!(blocked_message(true), blocked_message(false));
    }

    /// BACKLOG 134. v2 is on trial, installed over v1, and v3 is published
    /// before v2 has been confirmed.
    #[test]
    fn an_image_that_is_not_yet_confirmed_installs_nothing() {
        // The record is the one v2's own install left.
        let record = Attempt::first("v2").unwrap();
        let decision = decide(&offering("v3"), &unconfirmed("v2", Some(&record)));
        assert_eq!(decision, Decision::Unconfirmed);
        assert!(!decision.installs());
        // Not `updating`: the settings page would wait for a restart.
        assert_eq!(decision.status(), "error");
        // With no record at all, the same.
        assert_eq!(
            decide(&offering("v3"), &unconfirmed("v2", None)),
            Decision::Unconfirmed
        );
        // Once it is confirmed, the next check installs.
        assert_eq!(
            decide(&offering("v3"), &local("v2", Some(&record))),
            Decision::Install
        );
    }

    #[test]
    fn no_unconfirmed_image_is_ever_told_to_install() {
        let mut reverted = Attempt::first("v3").unwrap();
        reverted.reverted = true;
        let mut exhausted = Attempt::first("v3").unwrap();
        exhausted.attempts = MAX_ATTEMPTS;
        let about_another = Attempt::first("v2").unwrap();
        for record in [
            None,
            Some(&reverted),
            Some(&exhausted),
            Some(&about_another),
        ] {
            for running in ["v1", "v2", "v3", "dev"] {
                for offered in ["v1", "v2", "v3", "v4"] {
                    for enabled in [false, true] {
                        let mut it = unconfirmed(running, record);
                        it.enabled = enabled;
                        let decision = decide(&offering(offered), &it);
                        assert!(
                            !decision.installs(),
                            "{running} offered {offered} with {record:?}: {decision:?}"
                        );
                        // And it changes nothing but that: every other answer
                        // is the one a confirmed image would have been given.
                        it.unconfirmed = false;
                        let confirmed = decide(&offering(offered), &it);
                        if confirmed.installs() {
                            assert_eq!(decision, Decision::Unconfirmed);
                        } else {
                            assert_eq!(decision, confirmed);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn an_unconfirmed_image_still_hears_what_needs_nothing_written() {
        // Offered what it runs: current.
        assert_eq!(
            decide(&offering("v2"), &unconfirmed("v2", None)),
            Decision::Current
        );
        // Offered a version its record refuses: told so, in the record's
        // words, which are the ones that say what to do about it.
        let mut record = Attempt::first("v3").unwrap();
        record.reverted = true;
        assert_eq!(
            decide(&offering("v3"), &unconfirmed("v2", Some(&record))),
            Decision::Blocked {
                reverted: true,
                attempts: 1
            }
        );
    }

    #[test]
    fn the_unconfirmed_message_says_what_is_being_waited_for() {
        assert!(UNCONFIRMED_MESSAGE.contains("confirmed"));
        assert_ne!(UNCONFIRMED_MESSAGE, blocked_message(true));
        assert_ne!(UNCONFIRMED_MESSAGE, blocked_message(false));
    }
}
