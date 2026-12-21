//! The two wirings that exist, each as its stored form and as the value that
//! form stands for.

use heapless::Vec;
use scoreboard_hardware::{Controls, Description, DisplayPins, I2cPins, LightSensor, V1};

/// Every unit in the field: two buttons, and a VEML7700 on I2C0.
pub const TWO_BUTTONS_AND_A_LIGHT_SENSOR: &str = concat!(
    r#"{"v":1,"i2c":[{"sda":0,"scl":1}],"#,
    r#""display":{"data_base":16,"clock_base":26,"output_enable":28,"address_base":11},"#,
    r#""light_sensor":{"type":"veml7700","i2c":0},"#,
    r#""controls":{"type":"buttons","a":10,"b":22},"#,
    r#""panel_power":null}"#,
);

pub fn two_buttons_and_a_light_sensor() -> Description {
    Description {
        v: V1,
        i2c: Vec::from_slice(&[I2cPins { sda: 0, scl: 1 }]).unwrap(),
        display: Some(DisplayPins {
            data_base: 16,
            clock_base: 26,
            output_enable: 28,
            address_base: 11,
        }),
        light_sensor: Some(LightSensor::Veml7700 { i2c: 0 }),
        controls: Some(Controls::Buttons { a: 10, b: 22 }),
        panel_power: None,
    }
}

/// The one unit with a knob: a rotary encoder, no light sensor, no bus.
pub const AN_ENCODER_AND_NO_SENSOR: &str = concat!(
    r#"{"v":1,"i2c":[],"#,
    r#""display":{"data_base":0,"clock_base":6,"output_enable":8,"address_base":9},"#,
    r#""light_sensor":null,"#,
    r#""controls":{"type":"encoder","a":18,"b":19,"push":20},"#,
    r#""panel_power":null}"#,
);

pub fn an_encoder_and_no_sensor() -> Description {
    Description {
        v: V1,
        i2c: Vec::new(),
        display: Some(DisplayPins {
            data_base: 0,
            clock_base: 6,
            output_enable: 8,
            address_base: 9,
        }),
        light_sensor: None,
        controls: Some(Controls::Encoder {
            a: 18,
            b: 19,
            push: 20,
        }),
        panel_power: None,
    }
}

/// A Pico with nothing wired to it, which is a description like any other.
pub fn nothing_wired() -> Description {
    Description {
        v: V1,
        i2c: Vec::new(),
        display: None,
        light_sensor: None,
        controls: None,
        panel_power: None,
    }
}
