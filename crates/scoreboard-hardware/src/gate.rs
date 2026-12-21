//! Who is offered firmware.
//!
//! Firmware that takes its wiring from a description drives nothing on a
//! unit that has none. A unit already in the field would install it, sit
//! dark for the five minutes a trial image is given to find a description
//! ([`image_trial`](crate::sync::image_trial)), go back to its old firmware,
//! and refuse that version from then on. So the backend offers an image only
//! where a description is sure to be found: to a unit whose chip ID has a
//! row in the table, or to a unit that says it is already running from a
//! description of its own.
//!
//! The unit says so with one header on its `/fw/*` requests. Firmware from
//! before descriptions sends no such header, which is the point: a unit
//! running it, with no row, is offered nothing and keeps the firmware that
//! knows its pins.
//!
//! The header's name and value are written here and nowhere else. The
//! firmware sends these constants and the backend calls [`offers_firmware`].

/// The request header a described unit sends on `/fw/manifest` and
/// `/fw/image`.
pub const DESCRIBED_HEADER: &str = "X-Hardware";

/// Its one value. Sent by a unit whose pins are being driven from a proven
/// description in its own flash
/// ([`State::proven`](crate::sync::State::proven)), and by no other.
pub const DESCRIBED_VALUE: &str = "described";

/// Whether a firmware request is answered with firmware.
///
/// `has_row` is whether the table holds a usable row for the chip ID the
/// request carries, and `described` is the value of [`DESCRIBED_HEADER`] on
/// it, if the header is there. Any other value than [`DESCRIBED_VALUE`] is
/// the header not being there.
pub fn offers_firmware(has_row: bool, described: Option<&[u8]>) -> bool {
    has_row || described == Some(DESCRIBED_VALUE.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmware_is_offered_on_a_row_or_on_the_units_word_and_on_nothing_else() {
        let described = Some(DESCRIBED_VALUE.as_bytes());
        assert!(offers_firmware(true, None));
        assert!(offers_firmware(true, described));
        assert!(offers_firmware(false, described));
        assert!(!offers_firmware(false, None));
    }

    #[test]
    fn only_the_one_value_is_the_units_word() {
        for other in [
            &b""[..],
            b"Described",
            b"described ",
            b" described",
            b"1",
            b"true",
            b"none",
            b"undescribed",
        ] {
            assert!(!offers_firmware(false, Some(other)), "{other:?}");
            // A row is enough, whatever the header says.
            assert!(offers_firmware(true, Some(other)), "{other:?}");
        }
    }
}
