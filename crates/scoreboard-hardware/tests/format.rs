//! What reads as a description, what does not, and what one is stored as.
//!
//! A description has two readers. The device's is serde-json-core, through
//! [`Description::from_json`]. The backend's is `serde_json` over the same
//! types, because that is where a person who got the device table wrong is
//! told so in words. Almost every test here puts a document to both
//! ([`accepted`], [`refused`]), so that neither can take what the other
//! refuses; the one place they differ has a test of its own.

mod common;

use common::{
    AN_ENCODER_AND_NO_SENSOR, TWO_BUTTONS_AND_A_LIGHT_SENSOR, an_encoder_and_no_sensor,
    nothing_wired, two_buttons_and_a_light_sensor,
};
use heapless::Vec as Bounded;
use scoreboard_hardware::{
    BufferTooSmall, Controls, Description, DisplayPins, I2cPins, LightSensor, MAX_I2C_BUSES,
    MAX_JSON_LEN, ReadError, V1, VERSION, validate,
};

/// The device's reader.
fn read(text: &str) -> Result<Description, ReadError> {
    Description::from_json(text.as_bytes())
}

/// The backend's.
fn backend_read(text: &str) -> Result<Description, serde_json::Error> {
    serde_json::from_str(text)
}

/// Both readers take the document, and take it for the same description.
fn accepted(text: &str) -> Description {
    let device = read(text).unwrap_or_else(|error| panic!("the device refused {text}: {error}"));
    let backend =
        backend_read(text).unwrap_or_else(|error| panic!("the backend refused {text}: {error}"));
    assert_eq!(device, backend, "{text}");
    device
}

/// Both readers refuse the document. Returns what the backend said about it.
fn refused(text: &str) -> String {
    assert_eq!(read(text), Err(ReadError::Malformed), "{text}");
    match backend_read(text) {
        Ok(description) => panic!("the backend read {text} as {description:?}"),
        Err(error) => error.to_string(),
    }
}

/// The stored form, as text.
fn stored(description: &Description) -> String {
    let mut out = [0u8; MAX_JSON_LEN];
    let len = description.to_json(&mut out).unwrap();
    String::from_utf8(out[..len].to_vec()).unwrap()
}

const KEYS: [(&str, &str); 6] = [
    ("v", "1"),
    ("i2c", "[]"),
    ("display", "null"),
    ("light_sensor", "null"),
    ("controls", "null"),
    ("panel_power", "null"),
];

/// The document for a Pico with nothing wired, with the given keys changed.
fn document(changes: &[(&str, &str)]) -> String {
    for (key, _) in changes {
        assert!(KEYS.iter().any(|(known, _)| known == key), "no key {key}");
    }
    let members: Vec<String> = KEYS
        .iter()
        .map(|(key, unchanged)| {
            let value = changes
                .iter()
                .find(|(changed, _)| changed == key)
                .map_or(*unchanged, |(_, value)| *value);
            format!(r#""{key}":{value}"#)
        })
        .collect();
    format!("{{{}}}", members.join(","))
}

/// Every order `items` can be written in.
fn orders(items: &[&str]) -> Vec<Vec<String>> {
    if items.is_empty() {
        return vec![Vec::new()];
    }
    let mut all = Vec::new();
    for first in 0..items.len() {
        let mut rest = items.to_vec();
        let head = rest.remove(first);
        for mut order in orders(&rest) {
            order.insert(0, head.to_string());
            all.push(order);
        }
    }
    all
}

/// The description that takes the most bytes to store: both buses, every
/// item in its longest variant, every number at three digits. It cannot be
/// wired; the bound does not ask it to be.
fn longest() -> Description {
    Description {
        v: V1,
        i2c: Bounded::from_slice(&[I2cPins { sda: 255, scl: 255 }; MAX_I2C_BUSES]).unwrap(),
        display: Some(DisplayPins {
            data_base: 255,
            clock_base: 255,
            output_enable: 255,
            address_base: 255,
        }),
        light_sensor: Some(LightSensor::Veml7700 { i2c: 255 }),
        controls: Some(Controls::Encoder {
            a: 255,
            b: 255,
            push: 255,
        }),
        panel_power: None,
    }
}

// ---- the two wirings that exist ----

#[test]
fn both_real_wirings_read_as_what_they_describe_and_are_stored_byte_for_byte() {
    for (text, description) in [
        (
            TWO_BUTTONS_AND_A_LIGHT_SENSOR,
            two_buttons_and_a_light_sensor(),
        ),
        (AN_ENCODER_AND_NO_SENSOR, an_encoder_and_no_sensor()),
    ] {
        assert_eq!(accepted(text), description);
        assert_eq!(stored(&description), text);
    }
}

#[test]
fn the_backends_writer_produces_the_stored_form() {
    // The backend may serialise with `serde_json` instead of `to_json`. Either
    // way a device gets the same bytes.
    for description in [
        two_buttons_and_a_light_sensor(),
        an_encoder_and_no_sensor(),
        nothing_wired(),
        longest(),
    ] {
        assert_eq!(
            serde_json::to_string(&description).unwrap(),
            stored(&description)
        );
    }
}

#[test]
fn nothing_wired_is_a_description() {
    let text =
        r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,"controls":null,"panel_power":null}"#;
    assert_eq!(document(&[]), text);
    assert_eq!(accepted(text), nothing_wired());
    assert_eq!(stored(&nothing_wired()), text);
}

#[test]
fn every_variant_of_every_item_round_trips() {
    // One value of each variant. The matches below stop compiling when a
    // variant is added, which is the reminder to add it to its list.
    let controls = [
        Controls::Encoder {
            a: 18,
            b: 19,
            push: 20,
        },
        Controls::Buttons { a: 10, b: 22 },
    ];
    let light_sensors = [LightSensor::Veml7700 { i2c: 1 }];
    for item in controls {
        match item {
            Controls::Encoder { .. } | Controls::Buttons { .. } => {}
        }
        let description = Description {
            controls: Some(item),
            ..nothing_wired()
        };
        assert_eq!(accepted(&stored(&description)), description);
    }
    for item in light_sensors {
        match item {
            LightSensor::Veml7700 { .. } => {}
        }
        let description = Description {
            light_sensor: Some(item),
            ..nothing_wired()
        };
        assert_eq!(accepted(&stored(&description)), description);
    }
}

// ---- what is free: order and whitespace ----

#[test]
fn a_document_written_by_hand_reads_the_same() {
    let by_hand = r#"
        {
            "panel_power": null,
            "controls": { "b": 22, "type": "buttons", "a": 10 },
            "display": {
                "address_base": 11,
                "output_enable": 28,
                "clock_base": 26,
                "data_base": 16
            },
            "light_sensor": { "i2c": 0, "type": "veml7700" },
            "i2c": [ { "scl": 1, "sda": 0 } ],
            "v": 1
        }
    "#;
    assert_eq!(accepted(by_hand), two_buttons_and_a_light_sensor());
}

#[test]
fn the_keys_of_a_description_can_come_in_any_order() {
    let members = [
        r#""v":1"#,
        r#""i2c":[{"sda":0,"scl":1}]"#,
        r#""display":{"data_base":16,"clock_base":26,"output_enable":28,"address_base":11}"#,
        r#""light_sensor":{"type":"veml7700","i2c":0}"#,
        r#""controls":{"type":"buttons","a":10,"b":22}"#,
        r#""panel_power":null"#,
    ];
    let all = orders(&members);
    assert_eq!(all.len(), 720);
    for order in all {
        let text = format!("{{{}}}", order.join(","));
        assert_eq!(accepted(&text), two_buttons_and_a_light_sensor());
    }
}

#[test]
fn type_is_read_wherever_it_sits_among_an_items_members() {
    // The one thing a hand-written reader of this form tends to require is
    // `"type"` first. This one does not: every order of every item reads.
    let encoder = [
        r#""type":"encoder""#,
        r#""a":18"#,
        r#""b":19"#,
        r#""push":20"#,
    ];
    for order in orders(&encoder) {
        let text = document(&[("controls", &format!("{{{}}}", order.join(",")))]);
        assert_eq!(
            accepted(&text).controls,
            Some(Controls::Encoder {
                a: 18,
                b: 19,
                push: 20
            })
        );
    }

    let buttons = [r#""type":"buttons""#, r#""a":10"#, r#""b":22"#];
    for order in orders(&buttons) {
        let text = document(&[("controls", &format!("{{{}}}", order.join(",")))]);
        assert_eq!(
            accepted(&text).controls,
            Some(Controls::Buttons { a: 10, b: 22 })
        );
    }

    let veml7700 = [r#""type":"veml7700""#, r#""i2c":0"#];
    for order in orders(&veml7700) {
        let text = document(&[("light_sensor", &format!("{{{}}}", order.join(",")))]);
        assert_eq!(
            accepted(&text).light_sensor,
            Some(LightSensor::Veml7700 { i2c: 0 })
        );
    }
}

// ---- what is refused ----

#[test]
fn a_key_nobody_defined_is_refused_wherever_it_is() {
    // Top level, including the names a board would be given.
    for text in [
        r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,"controls":null,"panel_power":null,"board":"rev A"}"#,
        r#"{"name":"perfboard","v":1,"i2c":[],"display":null,"light_sensor":null,"controls":null,"panel_power":null}"#,
    ] {
        assert!(refused(text).contains("unknown field"), "{text}");
    }
    // Inside each item.
    for text in [
        document(&[("i2c", r#"[{"sda":0,"scl":1,"hz":100000}]"#)]),
        document(&[(
            "display",
            r#"{"data_base":0,"clock_base":6,"output_enable":8,"address_base":9,"width":128}"#,
        )]),
        document(&[(
            "display",
            r#"{"type":"hub75","data_base":0,"clock_base":6,"output_enable":8,"address_base":9}"#,
        )]),
        document(&[(
            "light_sensor",
            r#"{"type":"veml7700","i2c":0,"address":16}"#,
        )]),
        document(&[(
            "controls",
            r#"{"type":"encoder","a":18,"b":19,"push":20,"reverse":true}"#,
        )]),
        // The field the first draft of the format had, before the encoder's
        // channels stopped needing to be adjacent.
        document(&[("controls", r#"{"type":"encoder","ab_base":18,"push":20}"#)]),
    ] {
        assert!(refused(&text).contains("unknown field"), "{text}");
    }
}

#[test]
fn a_type_this_build_has_no_driver_for_is_refused() {
    let no_controls = refused(&document(&[(
        "controls",
        r#"{"type":"touch","a":18,"b":19}"#,
    )]));
    assert!(
        no_controls.contains("drives no controls of that type"),
        "{no_controls}"
    );

    let no_sensor = refused(&document(&[(
        "light_sensor",
        r#"{"type":"bh1750","i2c":0}"#,
    )]));
    assert!(
        no_sensor.contains("drives no light sensor of that type"),
        "{no_sensor}"
    );

    // Names are exact: no other case, no padding, no empty name, and nothing
    // too long to be a name at all.
    for name in [
        "Encoder",
        "ENCODER",
        " encoder",
        "encoder ",
        "",
        "encoders",
        "an-encoder-with-a-very-long-name",
    ] {
        let controls = format!(r#"{{"type":"{name}","a":18,"b":19,"push":20}}"#);
        refused(&document(&[("controls", &controls)]));
    }
}

#[test]
fn a_types_members_are_exactly_its_own() {
    for (controls, said) in [
        // A member of the other type.
        (
            r#"{"type":"buttons","a":10,"b":22,"push":20}"#,
            "buttons controls have exactly",
        ),
        // A member missing.
        (
            r#"{"type":"encoder","a":18,"b":19}"#,
            "encoder controls have exactly",
        ),
        (r#"{"type":"encoder"}"#, "encoder controls have exactly"),
        (
            r#"{"type":"buttons","a":10}"#,
            "buttons controls have exactly",
        ),
        // `null` is not a way to leave one out.
        (r#"{"type":"buttons","a":10,"b":22,"push":null}"#, "null"),
        (r#"{"type":"encoder","a":18,"b":19,"push":null}"#, "null"),
        // No `"type"`, or two, or one that is not a name.
        (r#"{"a":10,"b":22}"#, "missing field `type`"),
        (r#"{}"#, "missing field `type`"),
        (
            r#"{"type":"buttons","type":"encoder","a":10,"b":22}"#,
            "duplicate field `type`",
        ),
        (r#"{"type":null,"a":10,"b":22}"#, "null"),
        (r#"{"type":1,"a":10,"b":22}"#, "integer"),
        (r#"{"type":["buttons"],"a":10,"b":22}"#, "sequence"),
        // serde's own way of spelling a variant as a map key.
        (r#"{"type":{"buttons":null},"a":10,"b":22}"#, "map"),
        // A member twice.
        (
            r#"{"type":"buttons","a":10,"a":10,"b":22}"#,
            "duplicate field `a`",
        ),
    ] {
        let said_in_fact = refused(&document(&[("controls", controls)]));
        assert!(said_in_fact.contains(said), "{controls}: {said_in_fact}");
    }

    for (light_sensor, said) in [
        (
            r#"{"type":"veml7700"}"#,
            "veml7700 light sensor has exactly",
        ),
        (r#"{"i2c":0}"#, "missing field `type`"),
        (r#"{"type":"veml7700","i2c":null}"#, "null"),
        (
            r#"{"type":"veml7700","i2c":0,"i2c":0}"#,
            "duplicate field `i2c`",
        ),
    ] {
        let said_in_fact = refused(&document(&[("light_sensor", light_sensor)]));
        assert!(
            said_in_fact.contains(said),
            "{light_sensor}: {said_in_fact}"
        );
    }
}

#[test]
fn the_other_spelling_of_a_variant_is_not_read() {
    // `{"encoder": {...}}` is what serde writes when it is not told to use
    // `"type"`. One form is the format; the other is refused, not understood.
    refused(&document(&[(
        "controls",
        r#"{"encoder":{"a":18,"b":19,"push":20}}"#,
    )]));
    refused(&document(&[("light_sensor", r#"{"veml7700":{"i2c":0}}"#)]));
}

#[test]
fn an_object_is_never_spelled_as_a_list() {
    // serde's derive would read each of these, member by position, from any
    // reader that hands it a list. `serde_json` is such a reader.
    refused("[1,[],null,null,null,null]");
    refused(&document(&[("i2c", "[[0,1]]")]));
    refused(&document(&[("display", "[0,6,8,9]")]));
    refused(&document(&[("light_sensor", r#"["veml7700",0]"#)]));
    refused(&document(&[("controls", r#"["buttons",10,22]"#)]));
    refused(&document(&[("controls", r#"["encoder",18,19,20]"#)]));
}

#[test]
fn every_key_has_to_be_written() {
    for (missing, _) in KEYS {
        let members: Vec<String> = KEYS
            .iter()
            .filter(|(key, _)| *key != missing)
            .map(|(key, value)| format!(r#""{key}":{value}"#))
            .collect();
        let said = refused(&format!("{{{}}}", members.join(",")));
        assert!(
            said.contains(&format!("missing field `{missing}`")),
            "{said}"
        );
    }
    refused("{}");

    // And inside the items that have no `"type"`.
    refused(&document(&[("i2c", r#"[{"sda":0}]"#)]));
    refused(&document(&[("i2c", r#"[{}]"#)]));
    refused(&document(&[(
        "display",
        r#"{"data_base":0,"clock_base":6,"output_enable":8}"#,
    )]));
}

#[test]
fn a_key_written_twice_is_refused() {
    // Whichever value a lenient reader kept, somebody meant the other one.
    // The same value twice is refused too: nothing but the repeat is wrong
    // with these.
    for (key, value) in KEYS {
        let text = document(&[]).replacen('{', &format!(r#"{{"{key}":{value},"#), 1);
        let said = refused(&text);
        assert!(said.contains(&format!("duplicate field `{key}`")), "{said}");
    }
    let twice = format!(
        r#"{},"controls":{{"type":"encoder","a":18,"b":19,"push":20}}}}"#,
        TWO_BUTTONS_AND_A_LIGHT_SENSOR.trim_end_matches('}')
    );
    assert!(refused(&twice).contains("duplicate field `controls`"));
}

#[test]
fn an_item_is_null_or_its_own_shape() {
    for key in ["display", "light_sensor", "controls", "panel_power"] {
        for value in ["false", "0", r#""none""#, "[]", "{}"] {
            refused(&document(&[(key, value)]));
        }
    }
    for value in [
        "null",
        "{}",
        "0",
        r#"{"sda":0,"scl":1}"#,
        "[null]",
        "[[0,1]]",
    ] {
        refused(&document(&[("i2c", value)]));
    }
}

#[test]
fn panel_power_can_only_be_null() {
    // No build controls panel power, so nothing can be said here yet.
    for value in [
        r#"{"type":"efuse","enable":2}"#,
        r#"{"type":"always_on"}"#,
        r#"{"efuse":{"enable":2}}"#,
        "true",
    ] {
        let said = refused(&document(&[("panel_power", value)]));
        assert!(said.contains("can only be null"), "{value}: {said}");
    }
}

#[test]
fn there_is_no_third_bus() {
    let two = document(&[("i2c", r#"[{"sda":0,"scl":1},{"sda":2,"scl":3}]"#)]);
    assert_eq!(accepted(&two).i2c.len(), MAX_I2C_BUSES);

    let three = document(&[(
        "i2c",
        r#"[{"sda":0,"scl":1},{"sda":2,"scl":3},{"sda":4,"scl":5}]"#,
    )]);
    refused(&three);
}

#[test]
fn a_number_is_a_whole_number_from_0_to_255() {
    for number in ["0", "7", "28", "255"] {
        let text = document(&[(
            "controls",
            &format!(r#"{{"type":"buttons","a":{number},"b":1}}"#),
        )]);
        assert!(matches!(
            accepted(&text).controls,
            Some(Controls::Buttons { b: 1, .. })
        ));
    }
    for number in [
        "256", "1000", "-1", "-0", "1.0", "1e1", "0x12", "018", r#""18""#, "true", "[18]", "",
    ] {
        let text = document(&[(
            "controls",
            &format!(r#"{{"type":"buttons","a":{number},"b":1}}"#),
        )]);
        refused(&text);
    }
}

#[test]
fn what_is_not_one_json_document_is_refused() {
    for text in [
        "",
        " ",
        "null",
        "[]",
        "1",
        "<html><body>502 Bad Gateway</body></html>",
        "{\"v\":1",
    ] {
        refused(text);
    }
    // Anything after the document, including a second one.
    for tail in ["x", "}", ",", "null", AN_ENCODER_AND_NO_SENSOR] {
        refused(&format!("{AN_ENCODER_AND_NO_SENSOR}{tail}"));
    }
    // A trailing comma, which JSON does not have.
    refused(&document(&[]).replace("null}", "null,}"));
    refused(&document(&[("i2c", r#"[{"sda":0,"scl":1},]"#)]));
}

#[test]
fn a_document_cut_short_anywhere_is_refused() {
    // A fetch that ends early, or a flash record with a wrong length.
    for whole in [TWO_BUTTONS_AND_A_LIGHT_SENSOR, AN_ENCODER_AND_NO_SENSOR] {
        for cut in 0..whole.len() {
            refused(&whole[..cut]);
        }
    }
}

// ---- the version ----

#[test]
fn another_version_is_reported_as_that_and_not_as_a_broken_version_1() {
    // A newer description, of a shape this build has never heard of.
    let newer = r#"{"v":2,"buses":{"i2c":[{"sda":0,"scl":1,"hz":400000}]},"display":{"type":"hub75","size":[128,64],"pins":{"data":[0,1,2,3,4,5]}},"speaker":null,"flags":[true,false],"note":"a } in a string"}"#;
    assert_eq!(read(newer), Err(ReadError::Version { found: 2 }));
    assert!(
        backend_read(newer)
            .unwrap_err()
            .to_string()
            .contains("version 2; this build reads version 1")
    );

    // The same, with the version written last.
    let newer_at_the_end = r#"{"speaker":{"type":"piezo","pin":15},"v":2}"#;
    assert_eq!(read(newer_at_the_end), Err(ReadError::Version { found: 2 }));
    assert!(backend_read(newer_at_the_end).is_err());

    // A version-1 body under any other number is that number's, not ours.
    for found in [0, 2, 3, 100, u32::MAX] {
        let text = document(&[("v", &found.to_string())]);
        assert_ne!(found, VERSION);
        assert_eq!(read(&text), Err(ReadError::Version { found }));
        assert!(backend_read(&text).is_err(), "{text}");
    }
}

#[test]
fn a_version_that_is_not_a_number_is_no_version() {
    for v in [r#""1""#, "1.0", "-1", "null", "[1]", "true", "4294967296"] {
        refused(&document(&[("v", v)]));
    }
}

// ---- the size of the stored form ----

#[test]
fn no_description_is_stored_in_more_than_max_json_len_bytes() {
    assert_eq!(stored(&longest()).len(), MAX_JSON_LEN);

    // `longest` is the longest: each change to it that stays a description
    // makes it shorter.
    let mut fewer_buses = longest();
    fewer_buses.i2c.pop();
    let shorter = [
        fewer_buses,
        Description {
            display: None,
            ..longest()
        },
        Description {
            light_sensor: None,
            ..longest()
        },
        Description {
            controls: None,
            ..longest()
        },
        Description {
            controls: Some(Controls::Buttons { a: 255, b: 255 }),
            ..longest()
        },
    ];
    for description in shorter {
        assert!(stored(&description).len() < MAX_JSON_LEN);
    }
}

#[test]
fn the_longest_description_that_can_be_wired_is_14_bytes_under_the_bound() {
    // A GPIO on the headers has at most two digits and a bus number one, and
    // not every GPIO can have two: the eleven fields that hold one claim 21
    // GPIOs between them, and only 16 on the headers are GP10 or above. A
    // base pin below ten claims a run for the price of one short number, so
    // one field at one digit is enough, and this is such a description.
    let longest_valid = Description {
        v: V1,
        i2c: Bounded::from_slice(&[I2cPins { sda: 26, scl: 27 }, I2cPins { sda: 20, scl: 21 }])
            .unwrap(),
        display: Some(DisplayPins {
            data_base: 4,
            clock_base: 15,
            output_enable: 17,
            address_base: 10,
        }),
        light_sensor: Some(LightSensor::Veml7700 { i2c: 1 }),
        controls: Some(Controls::Encoder {
            a: 18,
            b: 19,
            push: 22,
        }),
        panel_power: None,
    };
    assert!(validate(&longest_valid).is_ok());
    assert_eq!(stored(&longest_valid).len(), MAX_JSON_LEN - 14);
    assert_eq!(MAX_JSON_LEN, 264);

    for real in [two_buttons_and_a_light_sensor(), an_encoder_and_no_sensor()] {
        assert!(stored(&real).len() <= MAX_JSON_LEN - 14);
    }
}

#[test]
fn a_buffer_too_small_is_an_error_and_an_exact_one_is_enough() {
    let description = two_buttons_and_a_light_sensor();
    let len = TWO_BUTTONS_AND_A_LIGHT_SENSOR.len();

    let mut exact = vec![0u8; len];
    assert_eq!(description.to_json(&mut exact), Ok(len));
    assert_eq!(exact, TWO_BUTTONS_AND_A_LIGHT_SENSOR.as_bytes());

    for short in [0, 1, len / 2, len - 1] {
        let mut out = vec![0u8; short];
        assert_eq!(description.to_json(&mut out), Err(BufferTooSmall));
    }
}

// ---- where the two readers differ ----

#[test]
fn the_device_reads_names_as_written_and_the_backend_unescapes_them() {
    // `\u0076` is `v`. serde-json-core, as the firmware calls it, compares
    // the bytes between the quotes and so finds no `"v"` here; `serde_json`
    // unescapes first and reads a description. The device is the stricter of
    // the two, and the backend never writes an escape: it serialises the
    // typed value, which has no place to keep one.
    let escaped_key = document(&[]).replace(r#""v""#, r#""\u0076""#);
    assert_eq!(read(&escaped_key), Err(ReadError::Malformed));
    let by_the_backend = backend_read(&escaped_key).unwrap();
    assert_eq!(by_the_backend, nothing_wired());
    assert_eq!(accepted(&stored(&by_the_backend)), nothing_wired());

    let escaped_type = document(&[("controls", r#"{"type":"butt\u006fns","a":10,"b":22}"#)]);
    assert_eq!(read(&escaped_type), Err(ReadError::Malformed));
    assert_eq!(
        backend_read(&escaped_type).unwrap().controls,
        Some(Controls::Buttons { a: 10, b: 22 })
    );
}

// ---- what an error says ----

#[test]
fn a_read_error_says_what_it_is() {
    assert_eq!(
        ReadError::Malformed.to_string(),
        "not a version 1 hardware description"
    );
    assert_eq!(
        ReadError::Version { found: 2 }.to_string(),
        "hardware description is version 2; this firmware reads version 1"
    );
}
