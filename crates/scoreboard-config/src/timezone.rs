//! The timezone offset a person set by hand: its bounds, its stored form, the
//! body that carries it, and its place above the network's answer.
//!
//! The app's `timezone` module owns the storage key and the live cell, and its
//! docs say why a unit has this at all. This is the pure half, here because
//! the app builds only for thumbv8m and has no host tests.

use serde::Deserialize;

/// The stored record's size.
pub const RECORD_BYTES: usize = 12;

/// The first byte of every record. One without it reads as no override.
const VERSION: u8 = 1;

/// Set in the flags byte when the record holds an override. A flag and not a
/// reserved offset, because every offset including zero is one a person can
/// choose.
const FLAG_MANUAL: u8 = 0b0000_0010;

const FLAGS_AT: usize = 9;
const MANUAL_AT: core::ops::Range<usize> = 10..12;

/// UTC−12:00 through UTC+14:00, which is every offset IANA uses. Checked on
/// the way in and on the way out of flash, so that neither a client's mistake
/// nor a damaged record can put a nonsense hour on the panel.
const MIN_OFFSET_MINUTES: i32 = -12 * 60;
const MAX_OFFSET_MINUTES: i32 = 14 * 60;

/// Pack the override, or its absence, into the stored record.
///
/// ```text
/// 0       version
/// 1..9    zero, and not read
/// 9       flags   bit 1: an override is set
/// 10..12  i16 LE  the override, minutes east of UTC
/// ```
///
/// The gap is where firmware up to 2026-12-21 kept an offset taken from the
/// browser that last opened the settings page, with bit 0 of the flags to say
/// so. The layout around it has not moved, because an override set by hand on
/// one of those units has to survive the update, and has to be readable again
/// if the update is rolled back.
pub fn encode(manual_minutes: Option<i16>) -> [u8; RECORD_BYTES] {
    let mut record = [0u8; RECORD_BYTES];
    record[0] = VERSION;
    if let Some(minutes) = manual_minutes {
        record[FLAGS_AT] = FLAG_MANUAL;
        record[MANUAL_AT].copy_from_slice(&minutes.to_le_bytes());
    }
    record
}

/// The override a stored record holds, or `None` if it holds none.
///
/// Only the override is looked at. What an older firmware stored beside it
/// came from a browser, and must not be used.
pub fn decode(record: &[u8]) -> Option<i16> {
    let record: &[u8; RECORD_BYTES] = record.try_into().ok()?;
    if record[0] != VERSION || record[FLAGS_AT] & FLAG_MANUAL == 0 {
        return None;
    }
    let minutes = i16::from_le_bytes([record[MANUAL_AT.start], record[MANUAL_AT.start + 1]]);
    check_offset(i32::from(minutes))
}

/// The UTC offset a unit uses, in seconds: the one set by hand if there is
/// one, otherwise the backend's lookup of the unit's network address.
///
/// `None` when there is neither. That is not `Some(0)`: UTC is a real answer,
/// and a unit without one leaves local times off the panel.
pub fn offset_in_use_s(manual_minutes: Option<i16>, network_s: Option<i32>) -> Option<i32> {
    manual_minutes
        .map(|minutes| i32::from(minutes) * 60)
        .or(network_s)
}

/// The `PUT /api/timezone` body.
///
/// The offset arrives as an `i32` so that one out of range is refused by
/// [`Document::into_manual_minutes`] and not by the JSON reader, which could
/// not say what was wrong with it.
///
/// Unknown fields are ignored, which is what lets the body of the `GET`, with
/// its derived field, be `PUT` back as it is.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub struct Document {
    pub manual_offset_minutes: Option<i32>,
}

/// An offset outside UTC−12:00..=UTC+14:00.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidOffset;

impl Document {
    /// The override this body asks for. An absent field asks for none: the
    /// body replaces what is stored, it does not patch it.
    pub fn into_manual_minutes(self) -> Result<Option<i16>, InvalidOffset> {
        match self.manual_offset_minutes {
            Some(minutes) => check_offset(minutes).map(Some).ok_or(InvalidOffset),
            None => Ok(None),
        }
    }
}

fn check_offset(minutes: i32) -> Option<i16> {
    (MIN_OFFSET_MINUTES..=MAX_OFFSET_MINUTES)
        .contains(&minutes)
        .then_some(minutes as i16)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records as the 2026-12-21 firmware wrote them, on a unit whose page was
    /// opened in Chicago: UTC−06:00, then UTC−05:00 from 2027-03-14T08:00:00Z.
    const BROWSER_ONLY: [u8; RECORD_BYTES] = [
        1, 0x98, 0xFE, 0xD4, 0xFE, 0x80, 0x3D, 0x9A, 0x6B, 0b01, 0, 0,
    ];
    /// The same, with an override of UTC+05:30 set by hand over it.
    const BROWSER_AND_MANUAL: [u8; RECORD_BYTES] = [
        1, 0x98, 0xFE, 0xD4, 0xFE, 0x80, 0x3D, 0x9A, 0x6B, 0b11, 0x4A, 0x01,
    ];

    #[test]
    fn an_offset_an_older_firmware_took_from_a_browser_is_not_used() {
        assert_eq!(decode(&BROWSER_ONLY), None);
    }

    #[test]
    fn an_override_set_by_hand_under_an_older_firmware_is_kept() {
        assert_eq!(decode(&BROWSER_AND_MANUAL), Some(330));
    }

    #[test]
    fn an_override_and_its_absence_survive_a_round_trip() {
        for manual in [None, Some(-720), Some(0), Some(330), Some(840)] {
            assert_eq!(decode(&encode(manual)), manual, "{manual:?}");
        }
    }

    #[test]
    fn a_record_that_is_not_one_reads_as_no_override() {
        let mut other_version = encode(Some(330));
        other_version[0] = VERSION + 1;
        assert_eq!(decode(&other_version), None);
        assert_eq!(decode(&encode(Some(330))[..RECORD_BYTES - 1]), None);
        assert_eq!(decode(&[]), None);
    }

    #[test]
    fn a_damaged_offset_reads_as_no_override_and_not_as_a_wrong_hour() {
        assert_eq!(decode(&encode(Some(i16::MAX))), None);
    }

    #[test]
    fn an_offset_set_by_hand_wins_over_the_network() {
        assert_eq!(offset_in_use_s(Some(330), Some(-21_600)), Some(19_800));
        assert_eq!(offset_in_use_s(Some(0), Some(-21_600)), Some(0));
        assert_eq!(offset_in_use_s(Some(330), None), Some(19_800));
    }

    #[test]
    fn without_one_the_network_answers_and_silence_is_not_utc() {
        assert_eq!(offset_in_use_s(None, Some(-21_600)), Some(-21_600));
        assert_eq!(offset_in_use_s(None, Some(0)), Some(0));
        assert_eq!(offset_in_use_s(None, None), None);
    }

    fn put(body: &str) -> Result<Option<i16>, InvalidOffset> {
        serde_json_core::from_slice::<Document>(body.as_bytes())
            .expect("parses")
            .0
            .into_manual_minutes()
    }

    #[test]
    fn the_offset_range_is_utc_minus_twelve_to_plus_fourteen() {
        let asked = |minutes| {
            Document {
                manual_offset_minutes: Some(minutes),
            }
            .into_manual_minutes()
        };
        for minutes in [-720, 0, 330, 840] {
            assert_eq!(asked(minutes), Ok(Some(minutes as i16)), "{minutes}");
        }
        // The last would be a plausible -360 if it were cut to sixteen bits.
        for minutes in [-721, 841, 65_176] {
            assert_eq!(asked(minutes), Err(InvalidOffset), "{minutes}");
        }
    }

    #[test]
    fn a_body_without_an_override_clears_it() {
        assert_eq!(put("{}"), Ok(None));
        assert_eq!(put(r#"{"manual_offset_minutes":null}"#), Ok(None));
    }

    #[test]
    fn a_get_body_puts_back_unchanged() {
        assert_eq!(
            put(r#"{"manual_offset_minutes":330,"effective_offset_minutes":330}"#),
            Ok(Some(330))
        );
    }
}
