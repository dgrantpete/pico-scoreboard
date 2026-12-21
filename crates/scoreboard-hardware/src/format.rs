//! The description as it is written: the typed value, and its JSON.
//!
//! # One spelling
//!
//! A version-1 description has six keys and all six are written, `null`
//! included. A key left out is refused, and so is a key nobody defined, a key
//! written twice, a `"type"` this build has no driver for, and a member that
//! belongs to a different `"type"`. Key order and whitespace are free, because
//! a person writes the file these come from.
//!
//! The strictness is what "all or nothing" needs. A reader that skipped what
//! it did not recognise would run a unit with less than its description
//! said, and nothing would say so.
//!
//! # How `"type"` is read
//!
//! serde's own reading of this form, `#[serde(tag = "type")]`, keeps every key
//! it meets before `"type"` in a heap buffer until it knows the variant. It
//! does not compile with serde's `alloc` feature off, as the firmware has it,
//! and with the feature on, serde-json-core answers `AnyIsUnsupported` to
//! every document. So the derive only *writes* this form here.
//!
//! Reading goes through one flat struct per tagged item, holding `"type"` and
//! every member any of its variants has, each optional
//! ([`ControlsMembers`], [`LightSensorMembers`]). serde's derive fills it with
//! the keys in any order, and refuses unknown and repeated ones. A `TryFrom`
//! then accepts exactly the members the named type has. Nothing depends on
//! where `"type"` sits.
//!
//! The price is one rule for whoever adds a variant: within one item, a member
//! name means one thing, with one value type, in every variant that has it.
//!
//! # Two readers, one answer
//!
//! The device reads with serde-json-core. The backend can read the same types
//! with `serde_json`, which says in words what is wrong with a document, and
//! the device table is written by a person. So nothing here leans on what one
//! reader happens to refuse. serde's derive reads a struct from a JSON array
//! as readily as from an object, member by position, and `serde_json` lets
//! it; every object in the format is therefore read through [`ObjectOnly`].
//! `tests/format.rs` puts each document to both readers.

use core::fmt;

use heapless::{String, Vec};
use serde::de::{Error as _, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer, forward_to_deserialize_any};

/// Gives a struct its `Serialize` and `Deserialize` out of the functions that
/// `#[serde(remote = "Self")]` derives for it, with the reading done through
/// [`ObjectOnly`]. The attribute is what makes the derive write plain
/// functions and leave the trait impls to be written here.
macro_rules! object_only {
    ($name:ident) => {
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                $name::serialize(self, serializer)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<$name, D::Error> {
                $name::deserialize(ObjectOnly(deserializer))
            }
        }
    };
}

/// The format version this build reads and writes.
pub const VERSION: u32 = 1;

/// The RP2350 has two I2C controllers and a bus needs one to itself, so a
/// third entry could never be valid.
pub const MAX_I2C_BUSES: usize = 2;

/// The most bytes [`Description::to_json`] writes, for any description at all.
///
/// This is what a flash record has to hold. It is the length with both buses
/// declared, every item present in its longest variant, and every number at
/// three digits. No valid description reaches it: a GPIO on the headers has
/// at most two digits, so the longest valid one is 14 bytes shorter
/// (`tests/format.rs` holds both to their figures).
pub const MAX_JSON_LEN: usize = 264;

/// The longest `"type"` name that is read at all. Every name this version
/// knows fits; a longer one names nothing and is refused as it would have
/// been anyway.
const MAX_TYPE_NAME: usize = 16;

/// What is wired to one unit's Pico, as its description says it.
///
/// ```json
/// {
///   "v": 1,
///   "i2c": [{ "sda": 0, "scl": 1 }],
///   "display": { "data_base": 16, "clock_base": 26, "output_enable": 28, "address_base": 11 },
///   "light_sensor": { "type": "veml7700", "i2c": 0 },
///   "controls": { "type": "buttons", "a": 10, "b": 22 },
///   "panel_power": null
/// }
/// ```
///
/// Every number is a GPIO, except a sensor's `i2c`, which is a place in the
/// `i2c` list. Holding one of these says nothing about whether the wiring is
/// possible: [`validate`](crate::validate) decides that, and the firmware
/// acts on what it returns, never on this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Description {
    /// The format version: written as `"v": 1`, and nothing else is read.
    pub v: V1,
    /// The I2C buses on the board. A sensor names the one it is on by its
    /// place here, counted from zero.
    pub i2c: Vec<I2cPins, MAX_I2C_BUSES>,
    // `deserialize_with` on the four below is what makes the key required:
    // serde's derive reads a missing `Option` field as `None` unless the
    // field has a reader of its own, and then it is a missing field.
    #[serde(deserialize_with = "stated")]
    pub display: Option<DisplayPins>,
    #[serde(deserialize_with = "stated")]
    pub light_sensor: Option<LightSensor>,
    #[serde(deserialize_with = "stated")]
    pub controls: Option<Controls>,
    #[serde(deserialize_with = "stated")]
    pub panel_power: Option<PanelPower>,
}

object_only!(Description);

impl Description {
    /// Read a description, whole or not at all.
    ///
    /// The document is read twice. The first pass looks only for `"v"`, so
    /// that a description from a newer backend is reported as that
    /// ([`ReadError::Version`]) whatever else it holds; a version-2 document
    /// is not a malformed version-1 document, and the log line should not
    /// call it one. The second pass is the strict one.
    pub fn from_json(document: &[u8]) -> Result<Description, ReadError> {
        #[derive(Deserialize)]
        struct Versioned {
            v: u32,
        }

        let (Versioned { v: found }, _) =
            serde_json_core::from_slice(document).map_err(|_| ReadError::Malformed)?;
        if found != VERSION {
            return Err(ReadError::Version { found });
        }
        let (description, _) =
            serde_json_core::from_slice(document).map_err(|_| ReadError::Malformed)?;
        Ok(description)
    }

    /// Write the stored form into `out`, returning its length.
    ///
    /// One description has one stored form: no whitespace, keys in the order
    /// the struct declares them. It is what the backend serves and what the
    /// device keeps in flash, and [`MAX_JSON_LEN`] bytes always hold it.
    pub fn to_json(&self, out: &mut [u8]) -> Result<usize, BufferTooSmall> {
        serde_json_core::to_slice(self, out).map_err(|_| BufferTooSmall)
    }
}

/// Why a document is not a description.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// Not JSON, or not shaped as version 1 is: a key missing, unknown or
    /// repeated, a `"type"` with no driver in this build, a member its type
    /// does not have, a value of the wrong kind.
    ///
    /// Which of those it was is not kept: serde-json-core, built as the
    /// firmware builds it, drops the message. The backend reads the same
    /// types with `serde_json`, which keeps it, and that is where a person
    /// editing the device table is told what they got wrong.
    Malformed,
    /// The document's `"v"` is not [`VERSION`].
    Version { found: u32 },
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            ReadError::Malformed => {
                write!(f, "not a version {VERSION} hardware description")
            }
            ReadError::Version { found } => write!(
                f,
                "hardware description is version {found}; this firmware reads version {VERSION}"
            ),
        }
    }
}

impl core::error::Error for ReadError {}

/// [`Description::to_json`] was given fewer than [`MAX_JSON_LEN`] bytes and
/// needed more than it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferTooSmall;

/// The version, as a type with one value.
///
/// A description in memory is a version-1 description, so there is no number
/// to hold a wrong value: this writes [`VERSION`] and reads nothing else. A
/// second version would be a second type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V1;

impl Serialize for V1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(VERSION)
    }
}

impl<'de> Deserialize<'de> for V1 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<V1, D::Error> {
        let found = u32::deserialize(deserializer)?;
        if found != VERSION {
            return Err(D::Error::custom(format_args!(
                "hardware description version {found}; this build reads version {VERSION}"
            )));
        }
        Ok(V1)
    }
}

/// One I2C bus: the two GPIOs it is wired to.
///
/// Both are written, because the chip does not tie them together: any even
/// GPIO can be a data line and any odd one a clock line, provided the two
/// belong to the same controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct I2cPins {
    pub sda: u8,
    pub scl: u8,
}

object_only!(I2cPins);

/// The HUB75 panel's wiring: four GPIOs standing for fourteen.
///
/// The PIO addresses each group as a run of adjacent pins, so only the first
/// of a run can be chosen, and only the first is written. That it is HUB75,
/// and 128 by 64, is not written either: the firmware drives nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct DisplayPins {
    /// R1, with G1, B1, R2, G2 and B2 on the five GPIOs after it.
    pub data_base: u8,
    /// The clock, with the latch on the GPIO after it.
    pub clock_base: u8,
    pub output_enable: u8,
    /// Address line A, with B to E on the four GPIOs after it.
    pub address_base: u8,
}

object_only!(DisplayPins);

impl DisplayPins {
    /// How many adjacent GPIOs [`data_base`](DisplayPins::data_base) stands for.
    pub const DATA_PINS: u8 = 6;
    /// How many adjacent GPIOs [`clock_base`](DisplayPins::clock_base) stands for.
    pub const CLOCK_PINS: u8 = 2;
    /// How many adjacent GPIOs [`address_base`](DisplayPins::address_base)
    /// stands for.
    pub const ADDRESS_PINS: u8 = 5;
}

/// The ambient-light sensor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    try_from = "Object<LightSensorMembers>"
)]
pub enum LightSensor {
    /// A VEML7700, at the one address that part has.
    Veml7700 {
        /// The bus it is on: a place in [`Description::i2c`].
        i2c: u8,
    },
}

/// `"type"` and every member a light sensor of any type has. See the module
/// docs.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LightSensorMembers {
    #[serde(rename = "type")]
    kind: String<MAX_TYPE_NAME>,
    #[serde(default, deserialize_with = "member")]
    i2c: Option<u8>,
}

impl TryFrom<Object<LightSensorMembers>> for LightSensor {
    type Error = &'static str;

    fn try_from(Object(members): Object<LightSensorMembers>) -> Result<LightSensor, &'static str> {
        match (members.kind.as_str(), members.i2c) {
            ("veml7700", Some(i2c)) => Ok(LightSensor::Veml7700 { i2c }),
            ("veml7700", _) => Err("a veml7700 light sensor has exactly one member, \"i2c\""),
            _ => Err("this build drives no light sensor of that type"),
        }
    }
}

/// What a person operates the unit with.
///
/// Every input is a switch to ground; the firmware supplies the pull-ups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    try_from = "Object<ControlsMembers>"
)]
pub enum Controls {
    /// A rotary encoder with a push switch. The two channels are separate
    /// GPIOs, not a base: the encoder's PIO program reads one as its input
    /// and the other as its jump pin, and those need not be adjacent.
    Encoder {
        /// The channel whose edges are counted.
        a: u8,
        /// The channel that gives the direction.
        b: u8,
        /// The switch under the knob.
        push: u8,
    },
    /// Two push buttons.
    Buttons {
        /// The button that steps: next game, or held, next league.
        a: u8,
        /// The button that holds: lock the rotation, or held, the menu.
        b: u8,
    },
}

/// `"type"` and every member controls of any type have. See the module docs.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlsMembers {
    #[serde(rename = "type")]
    kind: String<MAX_TYPE_NAME>,
    #[serde(default, deserialize_with = "member")]
    a: Option<u8>,
    #[serde(default, deserialize_with = "member")]
    b: Option<u8>,
    #[serde(default, deserialize_with = "member")]
    push: Option<u8>,
}

impl TryFrom<Object<ControlsMembers>> for Controls {
    type Error = &'static str;

    fn try_from(Object(members): Object<ControlsMembers>) -> Result<Controls, &'static str> {
        match (members.kind.as_str(), members.a, members.b, members.push) {
            ("encoder", Some(a), Some(b), Some(push)) => Ok(Controls::Encoder { a, b, push }),
            ("encoder", ..) => Err("encoder controls have exactly \"a\", \"b\" and \"push\""),
            ("buttons", Some(a), Some(b), None) => Ok(Controls::Buttons { a, b }),
            ("buttons", ..) => Err("buttons controls have exactly \"a\" and \"b\""),
            _ => Err("this build drives no controls of that type"),
        }
    }
}

/// Control over the panel's power. Nothing can be written here but `null`.
///
/// The firmware has no such control, so the type has no value. A variant is
/// added in the same change as the driver that acts on it: a description must
/// not be able to promise what no build delivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelPower {}

impl Serialize for PanelPower {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        match *self {}
    }
}

impl<'de> Deserialize<'de> for PanelPower {
    fn deserialize<D: Deserializer<'de>>(_: D) -> Result<PanelPower, D::Error> {
        Err(D::Error::custom(
            "this build has no control over panel power: \"panel_power\" can only be null",
        ))
    }
}

/// Reads a key that has to be written even when its value is `null`. See
/// [`Description`]'s fields for why that needs a function.
fn stated<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer)
}

/// Reads a member that only some types of an item have: absent is `None`
/// (through `#[serde(default)]`), and present has to be a value. `null` is
/// not a way to leave a member out.
fn member<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// A reader that takes a JSON object for whatever it is asked to read, and
/// nothing else in its place. See the module docs.
struct ObjectOnly<D>(D);

impl<'de, D: Deserializer<'de>> Deserializer<'de> for ObjectOnly<D> {
    type Error = D::Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_map(visitor)
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map struct enum identifier ignored_any
    }
}

/// A `T` read through [`ObjectOnly`], for the member structs: they are named
/// in a `try_from`, which reads them through their own `Deserialize` and
/// leaves no place to pass a reader in.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Object<T>, D::Error> {
        T::deserialize(ObjectOnly(deserializer)).map(Object)
    }
}
