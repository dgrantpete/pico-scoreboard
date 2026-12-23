use std::collections::HashMap;
use std::fmt;

use scoreboard_hardware::sync::{Record, Source};
use scoreboard_hardware::{Description, MAX_JSON_LEN, validate};
use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

/// The committed table. See the module docs.
const DEVICES: &str = include_str!("devices.json");

/// Every unit's description, each in the form a unit is served and stores.
pub struct Table {
    /// Chip ID to the description's stored form
    /// ([`Description::to_json`]).
    rows: HashMap<String, String>,
}

/// Something in the table that is not served, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// The file is not an object of rows at all. Nothing in it is served.
    Table { problem: String },
    /// One row. The rows beside it are served as if it were not there.
    Row { device_id: String, problem: String },
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::Table { problem } => write!(f, "the device table does not read: {problem}"),
            Fault::Row { device_id, problem } => write!(f, "row {device_id:?}: {problem}"),
        }
    }
}

impl Table {
    /// Read the committed table.
    ///
    /// Never fails: a row that is wrong is logged and left out, and a unit
    /// asking for it is answered as a unit with no row is. One mistyped row
    /// must not take every other unit's description down with it, nor the
    /// scores this server exists to serve.
    pub fn load() -> Table {
        let (table, faults) = Table::read(DEVICES);
        for fault in &faults {
            match fault {
                Fault::Table { problem } => tracing::error!(
                    problem,
                    "hardware description table does not read: no unit will be served a description"
                ),
                Fault::Row { device_id, problem } => {
                    tracing::error!(device_id, problem, "hardware description row is not served")
                }
            }
        }
        tracing::info!(rows = table.rows.len(), "hardware description table loaded");
        table
    }

    /// Read a table, returning what can be served and everything that
    /// cannot.
    ///
    /// Each row is taken through what will happen to it. It is read as a
    /// description, with the reader that says in words what is wrong with
    /// one. It is checked as the firmware checks it. It is written in the
    /// stored form, which is what is served. And that form is read back
    /// with the device's own reader, so that nothing is served that a unit
    /// would refuse.
    pub fn read(text: &str) -> (Table, Vec<Fault>) {
        let mut table = Table {
            rows: HashMap::new(),
        };
        let mut faults = Vec::new();

        let written = match serde_json::from_str::<Written<'_>>(text) {
            Ok(Written(rows)) => rows,
            Err(error) => {
                faults.push(Fault::Table {
                    problem: error.to_string(),
                });
                return (table, faults);
            }
        };

        let mut times_written: HashMap<&str, usize> = HashMap::new();
        for (device_id, _) in &written {
            *times_written.entry(device_id).or_default() += 1;
        }

        for (device_id, row) in &written {
            let times = times_written[device_id.as_str()];
            let served = if !is_chip_id(device_id) {
                Err("not a chip ID: sixteen hex digits, lowercase, as a unit sends it".to_string())
            } else if times > 1 {
                // Reported once for each time it is written, and none of
                // them served: there is no telling which was meant.
                Err(format!(
                    "written {times} times, so which row is meant cannot be told"
                ))
            } else {
                stored_form(row.get())
            };
            match served {
                Ok(stored) => {
                    table.rows.insert(device_id.clone(), stored);
                }
                Err(problem) => faults.push(Fault::Row {
                    device_id: device_id.clone(),
                    problem,
                }),
            }
        }

        (table, faults)
    }

    /// The description served to `device_id`, if the table holds a usable
    /// row for it.
    pub fn get(&self, device_id: &str) -> Option<&str> {
        self.rows.get(device_id).map(String::as_str)
    }
}

/// Whether `text` is a chip ID as the firmware formats one: `{:016x}`.
fn is_chip_id(text: &str) -> bool {
    text.len() == 16
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// One row as written, to the form that is served; or what is wrong with it.
fn stored_form(row: &str) -> Result<String, String> {
    let description: Description = serde_json::from_str(row).map_err(|error| error.to_string())?;
    validate(&description).map_err(|invalid| invalid.to_string())?;

    let mut stored = [0u8; MAX_JSON_LEN];
    let len = description
        .to_json(&mut stored)
        .map_err(|_| "does not fit the stored form's own size bound".to_string())?;
    let stored = &stored[..len];

    // The same call the firmware makes on the body it is served.
    match Record::read(Source::Backend, stored) {
        Ok(record) if *record.description() == description => {}
        Ok(_) => return Err("a unit would read the served form as a different description".into()),
        Err(unusable) => return Err(format!("a unit would refuse the served form: {unusable}")),
    }

    String::from_utf8(stored.to_vec()).map_err(|_| "the stored form is not text".to_string())
}

/// The table as it is written: every row in order, a chip ID written twice
/// included, each row still the text it was written as.
///
/// A map type would keep the last of two rows under one ID and say nothing,
/// and reading the rows as values would do the same to a key written twice
/// inside a row. Kept as text, each row is read on its own by
/// [`stored_form`], and one that does not read costs only itself.
struct Written<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Written<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Written<'de>, D::Error> {
        struct Rows;

        impl<'de> Visitor<'de> for Rows {
            type Value = Written<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with a hardware description under each chip ID")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Written<'de>, A::Error> {
                let mut rows = Vec::new();
                while let Some(row) = map.next_entry::<String, &'de RawValue>()? {
                    rows.push(row);
                }
                Ok(Written(rows))
            }
        }

        deserializer.deserialize_map(Rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stored form of the wiring every unit in the field has: two
    /// buttons, and a VEML7700 on I2C0. Written out here, and not taken from
    /// the crate's fixtures, so that what is served to those units is held
    /// to bytes this file states.
    const FIELDED: &str = concat!(
        r#"{"v":1,"i2c":[{"sda":0,"scl":1}],"#,
        r#""display":{"data_base":16,"clock_base":26,"output_enable":28,"address_base":11},"#,
        r#""light_sensor":{"type":"veml7700","i2c":0},"#,
        r#""controls":{"type":"buttons","a":10,"b":22},"#,
        r#""panel_power":null}"#,
    );

    const KNOB: &str = concat!(
        r#"{"v":1,"i2c":[],"#,
        r#""display":{"data_base":0,"clock_base":6,"output_enable":8,"address_base":9},"#,
        r#""light_sensor":null,"#,
        r#""controls":{"type":"encoder","a":18,"b":19,"push":20},"#,
        r#""panel_power":null}"#,
    );

    const ID_A: &str = "00000000000000aa";
    const ID_B: &str = "00000000000000bb";
    const ID_C: &str = "00000000000000cc";

    fn table(rows: &[(&str, &str)]) -> String {
        let rows: Vec<String> = rows
            .iter()
            .map(|(device_id, row)| format!(r#""{device_id}":{row}"#))
            .collect();
        format!("{{{}}}", rows.join(","))
    }

    /// The problem reported for the one faulty row of `text`.
    fn the_one_fault(text: &str, device_id: &str) -> String {
        let (_, faults) = Table::read(text);
        match faults.as_slice() {
            [
                Fault::Row {
                    device_id: found,
                    problem,
                },
            ] if found == device_id => problem.clone(),
            other => panic!("expected one fault, for {device_id}: {other:?}"),
        }
    }

    // ---- the committed table ----

    #[test]
    fn the_committed_table_has_no_row_that_is_not_served() {
        let (_, faults) = Table::read(DEVICES);
        let faults: Vec<String> = faults.iter().map(Fault::to_string).collect();
        assert!(
            faults.is_empty(),
            "backend/src/hardware/devices.json has rows no unit would be served. A unit \
             with such a row is told it has none: it keeps the description it holds, or \
             stays dark if it holds none, and is offered no firmware.\n{}",
            faults.join("\n")
        );
    }

    #[test]
    fn the_units_in_the_field_are_served_their_wiring() {
        let (table, _) = Table::read(DEVICES);
        for device_id in ["4dc48634818a753a", "4c592413ae228e74"] {
            assert_eq!(table.get(device_id), Some(FIELDED), "{device_id}");
        }
    }

    /// A bare Pico 2 W with nothing wired to it, on the firmware the fielded
    /// units run. It rehearses their crossing to firmware that takes its pins
    /// from here, so it is served exactly what they are.
    #[test]
    fn the_board_that_stands_in_for_a_fielded_unit_is_served_the_same() {
        let (table, _) = Table::read(DEVICES);
        assert_eq!(table.get("c0ede53bcd3048b7"), Some(FIELDED));
    }

    /// The knob board: the controller map, an encoder and no light sensor. Its
    /// encoder order was settled on the board itself on 2026-12-23, where
    /// A on GPIO 18 and B on GPIO 19 made clockwise move down the list; the
    /// other order would turn it backwards.
    #[test]
    fn the_knob_board_is_served_its_own_wiring() {
        let (table, _) = Table::read(DEVICES);
        assert_eq!(table.get("803bf36dfe877a65"), Some(KNOB));
    }

    #[test]
    fn every_row_served_is_one_the_firmware_takes() {
        let (table, _) = Table::read(DEVICES);
        assert!(!table.rows.is_empty());
        for (device_id, stored) in &table.rows {
            assert!(is_chip_id(device_id), "{device_id}");
            assert!(stored.len() <= MAX_JSON_LEN, "{device_id}");
            let record = Record::read(Source::Backend, stored.as_bytes())
                .unwrap_or_else(|unusable| panic!("{device_id}: {unusable}"));
            // And what is served is the stored form itself: a unit that
            // keeps it has it byte for byte.
            let mut again = [0u8; MAX_JSON_LEN];
            let len = record.description().to_json(&mut again).unwrap();
            assert_eq!(&again[..len], stored.as_bytes(), "{device_id}");
        }
    }

    #[test]
    fn loading_the_committed_table_is_reading_it() {
        let loaded = Table::load();
        let (read, _) = Table::read(DEVICES);
        assert_eq!(loaded.rows, read.rows);
    }

    // ---- what is served ----

    #[test]
    fn a_row_is_served_in_the_stored_form_however_it_was_written() {
        let as_a_person_writes_it = r#"{
            "panel_power": null,
            "controls": { "b": 22, "type": "buttons", "a": 10 },
            "light_sensor": { "i2c": 0, "type": "veml7700" },
            "display": { "address_base": 11, "output_enable": 28, "clock_base": 26, "data_base": 16 },
            "i2c": [ { "scl": 1, "sda": 0 } ],
            "v": 1
        }"#;
        let (table, faults) = Table::read(&table(&[(ID_A, as_a_person_writes_it), (ID_B, KNOB)]));
        assert_eq!(faults, []);
        assert_eq!(table.get(ID_A), Some(FIELDED));
        assert_eq!(table.get(ID_B), Some(KNOB));
    }

    #[test]
    fn an_id_with_no_row_is_served_nothing() {
        let (table, _) = Table::read(&table(&[(ID_A, FIELDED)]));
        assert_eq!(table.get(ID_B), None);
        assert_eq!(table.get(""), None);
        // An ID is matched as it is sent, not as it might have been meant.
        assert_eq!(table.get(&ID_A.to_uppercase()), None);
        assert_eq!(table.get(&format!(" {ID_A}")), None);
    }

    #[test]
    fn an_empty_table_serves_nobody_and_is_not_a_fault() {
        let (table, faults) = Table::read("{}");
        assert_eq!(faults, []);
        assert!(table.rows.is_empty());
    }

    // ---- rows that are not served ----

    #[test]
    fn a_row_that_is_not_a_description_is_left_out_and_the_others_are_served() {
        let missing_a_key =
            r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,"controls":null}"#;
        let unknown_key = r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,"controls":null,"panel_power":null,"board":"rev4"}"#;
        let unknown_type = r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,"controls":{"type":"joystick","a":1,"b":2},"panel_power":null}"#;
        let newer_version = r#"{"v":2,"i2c":[],"display":null,"light_sensor":null,"controls":null,"panel_power":null}"#;
        let key_written_twice = r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,"controls":{"type":"buttons","a":10,"b":22},"controls":null,"panel_power":null}"#;

        for (bad, says) in [
            (missing_a_key, "panel_power"),
            (unknown_key, "board"),
            (unknown_type, "no controls of that type"),
            (newer_version, "version 2"),
            (key_written_twice, "duplicate field `controls`"),
            ("null", "null"),
            ("[]", "sequence"),
            (r#""the fielded wiring""#, "string"),
        ] {
            let text = table(&[(ID_A, FIELDED), (ID_B, bad), (ID_C, KNOB)]);
            let problem = the_one_fault(&text, ID_B);
            assert!(
                problem.contains(says),
                "{bad}: {problem:?} does not say {says:?}"
            );

            let (table, _) = Table::read(&text);
            assert_eq!(table.get(ID_A), Some(FIELDED), "{bad}");
            assert_eq!(table.get(ID_B), None, "{bad}");
            assert_eq!(table.get(ID_C), Some(KNOB), "{bad}");
        }
    }

    #[test]
    fn a_row_that_cannot_be_wired_is_left_out_with_the_firmwares_own_reason() {
        let two_jobs_for_one_pin = r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,"controls":{"type":"buttons","a":10,"b":10},"panel_power":null}"#;
        let the_radios_pin = r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,"controls":{"type":"buttons","a":23,"b":22},"panel_power":null}"#;
        let a_sensor_with_no_bus = r#"{"v":1,"i2c":[],"display":null,"light_sensor":{"type":"veml7700","i2c":0},"controls":null,"panel_power":null}"#;

        for (bad, says) in [
            (
                two_jobs_for_one_pin,
                "GP10 is claimed by controls.a and by controls.b",
            ),
            (
                the_radios_pin,
                "controls.a claims GP23, which is not on the Pico 2 W's headers",
            ),
            (
                a_sensor_with_no_bus,
                "light_sensor.i2c is 0, past the end of an i2c list of 0",
            ),
        ] {
            let text = table(&[(ID_A, bad), (ID_B, FIELDED)]);
            assert_eq!(the_one_fault(&text, ID_A), says);
            let (table, _) = Table::read(&text);
            assert_eq!(table.get(ID_A), None);
            assert_eq!(table.get(ID_B), Some(FIELDED));
        }
    }

    #[test]
    fn a_chip_id_written_twice_is_served_neither_row() {
        // The same row twice is as much a fault as two different ones: the
        // person who wrote the second did not know about the first.
        for second in [KNOB, FIELDED] {
            let text = table(&[(ID_A, FIELDED), (ID_B, KNOB), (ID_A, second)]);
            let (table, faults) = Table::read(&text);
            assert_eq!(table.get(ID_A), None);
            assert_eq!(table.get(ID_B), Some(KNOB));
            assert_eq!(faults.len(), 2, "{faults:?}");
            for fault in faults {
                assert_eq!(
                    fault,
                    Fault::Row {
                        device_id: ID_A.to_string(),
                        problem: "written 2 times, so which row is meant cannot be told"
                            .to_string(),
                    }
                );
            }
        }
    }

    #[test]
    fn a_key_that_is_not_a_chip_id_is_left_out() {
        for bad in [
            "4DC48634818A753A",
            "4dc48634818a753",
            "4dc48634818a753a0",
            "4dc48634818a753g",
            "0x4dc48634818a75",
            " 4dc48634818a753",
            "unknown",
            "",
        ] {
            let text = table(&[(bad, FIELDED), (ID_B, KNOB)]);
            let problem = the_one_fault(&text, bad);
            assert!(problem.starts_with("not a chip ID"), "{bad:?}: {problem}");
            let (table, _) = Table::read(&text);
            assert_eq!(table.get(bad), None, "{bad:?}");
            assert_eq!(table.get(ID_B), Some(KNOB), "{bad:?}");
        }
    }

    #[test]
    fn a_file_that_is_not_a_table_serves_nobody_and_says_so_once() {
        for bad in [
            "",
            "[]",
            "null",
            r#""4dc48634818a753a""#,
            "{",
            // One comma short between two rows.
            &format!(r#"{{"{ID_A}":{FIELDED} "{ID_B}":{KNOB}}}"#),
            // A trailing comma, the commonest slip in a hand-edited file.
            &format!(r#"{{"{ID_A}":{FIELDED},}}"#),
        ] {
            let (table, faults) = Table::read(bad);
            assert!(table.rows.is_empty(), "{bad}");
            assert!(
                matches!(faults.as_slice(), [Fault::Table { .. }]),
                "{bad}: {faults:?}"
            );
        }
    }

    #[test]
    fn a_fault_reads_as_one_line_that_names_the_row() {
        assert_eq!(
            Fault::Row {
                device_id: ID_A.to_string(),
                problem: "GP10 is claimed by controls.a and by controls.b".to_string(),
            }
            .to_string(),
            r#"row "00000000000000aa": GP10 is claimed by controls.a and by controls.b"#
        );
        let (_, faults) = Table::read("[]");
        assert!(
            faults[0]
                .to_string()
                .starts_with("the device table does not read: "),
            "{}",
            faults[0]
        );
    }
}
