//! Wire errors. Decode failures carry the byte offset they were detected at and
//! render as `@29: truncated inside game_id: need 9 bytes, have 3` — the same
//! diagnostic shape the MicroPython parsers have used since v1, which is worth
//! keeping: on a device the offset is often the only clue available.

use core::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeError {
    /// Byte offset into the payload where the mismatch was detected.
    pub offset: usize,
    pub kind: DecodeErrorKind,
}

impl DecodeError {
    pub(crate) fn at(offset: usize, kind: DecodeErrorKind) -> Self {
        Self { offset, kind }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeErrorKind {
    /// Zero-length payload — not even a version byte.
    Empty,
    /// A stray JSON body (`{`, `[`) trips this on its first byte.
    UnsupportedVersion {
        found: u8,
        /// The games list and the game details are versioned apart.
        expected: u8,
    },
    /// A tagged byte the payload ended before ("state byte", "game state").
    Truncated(&'static str),
    UnknownState(u8),
    /// The fixed numeric section runs past the end of the payload.
    TruncatedFixed {
        need: usize,
        have: usize,
    },
    /// No room left for a string's length byte.
    TruncatedLength(&'static str),
    TruncatedString {
        field: &'static str,
        need: usize,
        have: usize,
    },
    InvalidUtf8(&'static str),
    TruncatedLineScores {
        need: usize,
        have: usize,
    },
    /// A run of fixed-size records (hockey's goals) ends past the payload.
    TruncatedRecords {
        field: &'static str,
        need: usize,
        have: usize,
    },
    /// An enum-valued byte outside its known set (inning half, live phase,
    /// soccer period, full-time flavor, game state, hockey's strength and side
    /// codes), or a flags byte with a bit, or a pair of bits, its layout does
    /// not define.
    InvalidCode {
        field: &'static str,
        code: u8,
    },
    /// A count or magnitude past what the format allows — a hockey goal count
    /// over 16, a shootout goal bit past its attempt count, a coordinate
    /// beyond the boards, a list row's string past its bound. Signed and wide
    /// enough for every field it reports.
    OutOfRange {
        field: &'static str,
        value: i32,
    },
    /// A well-formed payload followed by bytes nothing claims.
    Trailing(usize),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "@{}: ", self.offset)?;
        match self.kind {
            DecodeErrorKind::Empty => write!(f, "empty payload"),
            DecodeErrorKind::UnsupportedVersion { found, expected } => {
                write!(f, "unsupported wire version {found} (expected {expected})")
            }
            DecodeErrorKind::Truncated(field) => write!(f, "truncated before {field}"),
            DecodeErrorKind::UnknownState(state) => write!(f, "unknown game state {state}"),
            DecodeErrorKind::TruncatedFixed { need, have } => {
                write!(f, "truncated fixed section: {have} < {need}")
            }
            DecodeErrorKind::TruncatedLength(field) => {
                write!(f, "truncated before {field} length")
            }
            DecodeErrorKind::TruncatedString { field, need, have } => {
                write!(
                    f,
                    "truncated inside {field}: need {need} bytes, have {have}"
                )
            }
            DecodeErrorKind::InvalidUtf8(field) => write!(f, "invalid UTF-8 in {field}"),
            DecodeErrorKind::TruncatedLineScores { need, have } => {
                write!(f, "truncated linescores: need {need} bytes, have {have}")
            }
            DecodeErrorKind::TruncatedRecords { field, need, have } => {
                write!(f, "truncated {field}: need {need} bytes, have {have}")
            }
            DecodeErrorKind::InvalidCode { field, code } => {
                write!(f, "invalid {field} code: {code}")
            }
            DecodeErrorKind::OutOfRange { field, value } => {
                write!(f, "{field} out of range: {value}")
            }
            DecodeErrorKind::Trailing(extra) => write!(f, "{extra} unexpected trailing bytes"),
        }
    }
}

impl core::error::Error for DecodeError {}

/// The only way encoding fails: the caller's buffer ran out. Field-level
/// overflow is not an error — the format truncates (see [`crate::MAX_STRING_BYTES`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferFull;

impl fmt::Display for BufferFull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("encode buffer full")
    }
}

impl core::error::Error for BufferFull {}
