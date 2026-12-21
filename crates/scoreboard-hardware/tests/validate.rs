//! What can be wired and what cannot: each rule, and the error that names
//! the field and the GPIO at fault.

mod common;

use common::{
    AN_ENCODER_AND_NO_SENSOR, TWO_BUTTONS_AND_A_LIGHT_SENSOR, an_encoder_and_no_sensor,
    nothing_wired, two_buttons_and_a_light_sensor,
};
use heapless::Vec as Bounded;
use scoreboard_hardware::{
    Controls, Description, DisplayPins, Field, I2cBus, I2cController, I2cPins, Invalid,
    LightSensor, MAX_I2C_BUSES, ResolvedLightSensor, validate,
};

/// The GPIOs that come out to a pin on the Pico 2 W, written out and not
/// computed, so that this file does not share its idea of them with the code
/// it tests.
const HEADER: [u8; 26] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 26, 27, 28,
];

/// The I2C controller each of those belongs to, from the RP2350's function
/// table: pairs, alternating.
const I2C0: [u8; 13] = [0, 1, 4, 5, 8, 9, 12, 13, 16, 17, 20, 21, 28];
const I2C1: [u8; 13] = [2, 3, 6, 7, 10, 11, 14, 15, 18, 19, 22, 26, 27];

/// The header GPIOs that table lets be a data line, and a clock line.
const SDA: [u8; 14] = [0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 26, 28];
const SCL: [u8; 12] = [1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 27];

fn on_header(pin: u8) -> bool {
    HEADER.contains(&pin)
}

fn buses(pins: &[(u8, u8)]) -> Bounded<I2cPins, MAX_I2C_BUSES> {
    pins.iter()
        .map(|&(sda, scl)| I2cPins { sda, scl })
        .collect()
}

fn with_buses(pins: &[(u8, u8)]) -> Description {
    Description {
        i2c: buses(pins),
        ..nothing_wired()
    }
}

fn with_controls(controls: Controls) -> Description {
    Description {
        controls: Some(controls),
        ..nothing_wired()
    }
}

fn with_display(display: DisplayPins) -> Description {
    Description {
        display: Some(display),
        ..nothing_wired()
    }
}

/// The first GPIO of the run `base..base + count` that is not on the headers.
fn first_off_header(base: u8, count: u8) -> Option<u8> {
    (u16::from(base)..u16::from(base) + u16::from(count))
        .find(|&pin| u8::try_from(pin).map_or(true, |pin| !on_header(pin)))
        .map(|pin| u8::try_from(pin).expect("a base of 250 or less fails at the base"))
}

/// A display whose `field` is at `base`, with its other three fields put
/// wherever they fit beside it.
fn display_with(field: Field, base: u8) -> DisplayPins {
    let runs = [
        (Field::DisplayDataBase, DisplayPins::DATA_PINS),
        (Field::DisplayClockBase, DisplayPins::CLOCK_PINS),
        (Field::DisplayOutputEnable, 1),
        (Field::DisplayAddressBase, DisplayPins::ADDRESS_PINS),
    ];
    let count_of = |wanted: Field| {
        runs.iter()
            .find(|(field, _)| *field == wanted)
            .map(|(_, count)| *count)
            .unwrap()
    };
    let mut taken: Vec<u16> =
        (u16::from(base)..u16::from(base) + u16::from(count_of(field))).collect();
    let mut place = |wanted: Field| -> u8 {
        if wanted == field {
            return base;
        }
        let count = count_of(wanted);
        let fits = |start: &u8| {
            (*start..*start + count).all(|pin| on_header(pin) && !taken.contains(&u16::from(pin)))
        };
        let start = HEADER
            .iter()
            .copied()
            .find(fits)
            .expect("the headers have room beside any one run");
        taken.extend((start..start + count).map(u16::from));
        start
    };
    DisplayPins {
        data_base: place(Field::DisplayDataBase),
        clock_base: place(Field::DisplayClockBase),
        output_enable: place(Field::DisplayOutputEnable),
        address_base: place(Field::DisplayAddressBase),
    }
}

// ---- the two wirings that exist ----

#[test]
fn both_real_wirings_resolve_from_their_stored_form() {
    let description = Description::from_json(TWO_BUTTONS_AND_A_LIGHT_SENSOR.as_bytes()).unwrap();
    assert_eq!(description, two_buttons_and_a_light_sensor());
    let hardware = validate(&description).unwrap();
    assert_eq!(
        hardware.display(),
        Some(DisplayPins {
            data_base: 16,
            clock_base: 26,
            output_enable: 28,
            address_base: 11,
        })
    );
    assert_eq!(
        hardware.controls(),
        Some(Controls::Buttons { a: 10, b: 22 })
    );
    assert_eq!(
        hardware.light_sensor(),
        Some(ResolvedLightSensor::Veml7700 {
            bus: I2cBus {
                controller: I2cController::I2c0,
                sda: 0,
                scl: 1,
            }
        })
    );

    let description = Description::from_json(AN_ENCODER_AND_NO_SENSOR.as_bytes()).unwrap();
    assert_eq!(description, an_encoder_and_no_sensor());
    let hardware = validate(&description).unwrap();
    assert_eq!(
        hardware.display(),
        Some(DisplayPins {
            data_base: 0,
            clock_base: 6,
            output_enable: 8,
            address_base: 9,
        })
    );
    assert_eq!(
        hardware.controls(),
        Some(Controls::Encoder {
            a: 18,
            b: 19,
            push: 20,
        })
    );
    assert_eq!(hardware.light_sensor(), None);
}

#[test]
fn a_pico_with_nothing_wired_is_valid_and_drives_nothing() {
    let hardware = validate(&nothing_wired()).unwrap();
    assert_eq!(hardware.display(), None);
    assert_eq!(hardware.light_sensor(), None);
    assert_eq!(hardware.controls(), None);
}

// ---- only GPIOs on the headers ----

#[test]
fn a_single_pin_is_accepted_on_the_26_header_gpios_and_nowhere_else() {
    // Every value a field can hold, in every field that holds one GPIO.
    for pin in 0..=u8::MAX {
        let elsewhere = if pin == 0 { 1 } else { 0 };
        let cases = [
            (
                Field::ControlsA,
                with_controls(Controls::Buttons {
                    a: pin,
                    b: elsewhere,
                }),
            ),
            (
                Field::ControlsB,
                with_controls(Controls::Buttons {
                    a: elsewhere,
                    b: pin,
                }),
            ),
            (
                Field::ControlsPush,
                with_controls(Controls::Encoder {
                    a: elsewhere,
                    b: if pin == 2 { 3 } else { 2 },
                    push: pin,
                }),
            ),
            (
                Field::DisplayOutputEnable,
                with_display(display_with(Field::DisplayOutputEnable, pin)),
            ),
        ];
        for (field, description) in cases {
            let expected = if on_header(pin) {
                Ok(())
            } else {
                Err(Invalid::NotOnHeader { field, pin })
            };
            assert_eq!(
                validate(&description).map(|_| ()),
                expected,
                "{field} at GP{pin}"
            );
        }
    }
}

#[test]
fn an_i2c_pin_off_the_headers_is_refused_as_that_before_anything_else_about_it() {
    for pin in (0..=u8::MAX).filter(|&pin| !on_header(pin)) {
        assert_eq!(
            validate(&with_buses(&[(pin, 1)])),
            Err(Invalid::NotOnHeader {
                field: Field::I2cSda { bus: 0 },
                pin
            })
        );
        assert_eq!(
            validate(&with_buses(&[(0, pin)])),
            Err(Invalid::NotOnHeader {
                field: Field::I2cScl { bus: 0 },
                pin
            })
        );
        assert_eq!(
            validate(&with_buses(&[(0, 1), (2, pin)])),
            Err(Invalid::NotOnHeader {
                field: Field::I2cScl { bus: 1 },
                pin
            })
        );
    }
}

#[test]
fn a_run_is_accepted_only_where_every_pin_of_it_is_on_the_headers() {
    // Every value a base can hold, for each of the three runs. The error
    // names the pin of the run that is off the headers, which is not always
    // the base.
    for (field, count) in [
        (Field::DisplayDataBase, DisplayPins::DATA_PINS),
        (Field::DisplayClockBase, DisplayPins::CLOCK_PINS),
        (Field::DisplayAddressBase, DisplayPins::ADDRESS_PINS),
    ] {
        let mut accepted = Vec::new();
        for base in 0..=u8::MAX {
            let expected = match first_off_header(base, count) {
                None => Ok(()),
                Some(pin) => Err(Invalid::NotOnHeader { field, pin }),
            };
            let display = display_with(field, base);
            assert_eq!(
                validate(&with_display(display)).map(|_| ()),
                expected,
                "{field} at GP{base}: {display:?}"
            );
            if expected.is_ok() {
                accepted.push(base);
            }
        }
        // The places a run can start, spelled out.
        let places: Vec<u8> = match field {
            Field::DisplayDataBase => (0..=17).collect(),
            Field::DisplayClockBase => (0..=21).chain([26, 27]).collect(),
            Field::DisplayAddressBase => (0..=18).collect(),
            _ => unreachable!(),
        };
        assert_eq!(accepted, places, "{field}");
    }
}

#[test]
fn a_run_that_reaches_past_the_headers_names_the_pin_it_reached() {
    let fits = with_display(DisplayPins {
        data_base: 17,
        clock_base: 26,
        output_enable: 28,
        address_base: 0,
    });
    assert!(validate(&fits).is_ok());

    // One higher, and R1 to G2 are on GP18 to GP22 with B2 on GP23, which is
    // the radio's.
    let mut reaches = fits.clone();
    reaches.display.as_mut().unwrap().data_base = 18;
    assert_eq!(
        validate(&reaches),
        Err(Invalid::NotOnHeader {
            field: Field::DisplayDataBase,
            pin: 23
        })
    );

    // The latch of a clock on GP28 would be GP29.
    let mut reaches = fits.clone();
    *reaches.display.as_mut().unwrap() = DisplayPins {
        data_base: 0,
        clock_base: 28,
        output_enable: 6,
        address_base: 7,
    };
    assert_eq!(
        validate(&reaches),
        Err(Invalid::NotOnHeader {
            field: Field::DisplayClockBase,
            pin: 29
        })
    );

    // A run that does not fit is said to not fit, even where it also runs
    // into another field on the way.
    let mut both = fits.clone();
    *both.display.as_mut().unwrap() = DisplayPins {
        data_base: 0,
        clock_base: 26,
        output_enable: 20,
        address_base: 19,
    };
    assert_eq!(
        validate(&both),
        Err(Invalid::NotOnHeader {
            field: Field::DisplayAddressBase,
            pin: 23
        })
    );
}

// ---- no GPIO has two jobs ----

#[test]
fn a_pin_inside_a_run_is_taken_though_it_is_written_nowhere() {
    // GP19 does not appear in the description: `data_base` 16 claims it.
    let mut description = two_buttons_and_a_light_sensor();
    description.controls = Some(Controls::Buttons { a: 19, b: 22 });
    assert_eq!(
        validate(&description),
        Err(Invalid::ClaimedTwice {
            pin: 19,
            first: Field::DisplayDataBase,
            second: Field::ControlsA
        })
    );
}

#[test]
fn every_pin_of_every_run_is_taken() {
    let display = an_encoder_and_no_sensor().display.unwrap();
    let owners = [
        (0..=5, Field::DisplayDataBase),
        (6..=7, Field::DisplayClockBase),
        (8..=8, Field::DisplayOutputEnable),
        (9..=13, Field::DisplayAddressBase),
    ];
    for pin in HEADER {
        let description = Description {
            display: Some(display),
            controls: Some(Controls::Buttons { a: 22, b: pin }),
            ..nothing_wired()
        };
        let expected = match owners.iter().find(|(run, _)| run.contains(&pin)) {
            Some((_, first)) => Err(Invalid::ClaimedTwice {
                pin,
                first: *first,
                second: Field::ControlsB,
            }),
            None if pin == 22 => Err(Invalid::ClaimedTwice {
                pin,
                first: Field::ControlsA,
                second: Field::ControlsB,
            }),
            None => Ok(()),
        };
        assert_eq!(validate(&description).map(|_| ()), expected, "GP{pin}");
    }
}

#[test]
fn the_displays_own_runs_cannot_overlap() {
    // The clock on the last data pin.
    assert_eq!(
        validate(&with_display(DisplayPins {
            data_base: 0,
            clock_base: 5,
            output_enable: 8,
            address_base: 9,
        })),
        Err(Invalid::ClaimedTwice {
            pin: 5,
            first: Field::DisplayDataBase,
            second: Field::DisplayClockBase
        })
    );
    // The address run starting on output enable.
    assert_eq!(
        validate(&with_display(DisplayPins {
            data_base: 0,
            clock_base: 6,
            output_enable: 9,
            address_base: 9,
        })),
        Err(Invalid::ClaimedTwice {
            pin: 9,
            first: Field::DisplayOutputEnable,
            second: Field::DisplayAddressBase
        })
    );
    // The address run ending on the first data pin: the pin named is the
    // shared one, not either base.
    assert_eq!(
        validate(&with_display(DisplayPins {
            data_base: 16,
            clock_base: 26,
            output_enable: 28,
            address_base: 12,
        })),
        Err(Invalid::ClaimedTwice {
            pin: 16,
            first: Field::DisplayDataBase,
            second: Field::DisplayAddressBase
        })
    );
}

#[test]
fn two_controls_cannot_share_a_pin() {
    for pin in HEADER {
        let other = if pin == 0 { 1 } else { 0 };
        assert_eq!(
            validate(&with_controls(Controls::Buttons { a: pin, b: pin })),
            Err(Invalid::ClaimedTwice {
                pin,
                first: Field::ControlsA,
                second: Field::ControlsB
            })
        );
        assert_eq!(
            validate(&with_controls(Controls::Encoder {
                a: pin,
                b: other,
                push: pin
            })),
            Err(Invalid::ClaimedTwice {
                pin,
                first: Field::ControlsA,
                second: Field::ControlsPush
            })
        );
        assert_eq!(
            validate(&with_controls(Controls::Encoder {
                a: other,
                b: pin,
                push: pin
            })),
            Err(Invalid::ClaimedTwice {
                pin,
                first: Field::ControlsB,
                second: Field::ControlsPush
            })
        );
    }
}

#[test]
fn a_bus_keeps_its_pins_whether_or_not_anything_is_on_it() {
    // No sensor refers to the bus. Its pins are still not free.
    let mut description = with_buses(&[(0, 1)]);
    assert!(validate(&description).is_ok());

    description.controls = Some(Controls::Buttons { a: 1, b: 22 });
    assert_eq!(
        validate(&description),
        Err(Invalid::ClaimedTwice {
            pin: 1,
            first: Field::I2cScl { bus: 0 },
            second: Field::ControlsA
        })
    );

    description.controls = None;
    description.display = Some(an_encoder_and_no_sensor().display.unwrap());
    assert_eq!(
        validate(&description),
        Err(Invalid::ClaimedTwice {
            pin: 0,
            first: Field::I2cSda { bus: 0 },
            second: Field::DisplayDataBase
        })
    );
}

#[test]
fn two_buses_cannot_share_a_pin() {
    assert_eq!(
        validate(&with_buses(&[(0, 1), (2, 1)])),
        Err(Invalid::ClaimedTwice {
            pin: 1,
            first: Field::I2cScl { bus: 0 },
            second: Field::I2cScl { bus: 1 }
        })
    );
    assert_eq!(
        validate(&with_buses(&[(0, 1), (0, 3)])),
        Err(Invalid::ClaimedTwice {
            pin: 0,
            first: Field::I2cSda { bus: 0 },
            second: Field::I2cSda { bus: 1 }
        })
    );
}

// ---- I2C: roles and controllers ----

#[test]
fn a_bus_is_an_even_data_pin_and_an_odd_clock_pin_of_one_controller() {
    // Every pair of header GPIOs, against the chip's function table.
    let mut valid = 0;
    for sda in HEADER {
        for scl in HEADER {
            let controller_of = |pin: u8| {
                if I2C0.contains(&pin) {
                    I2cController::I2c0
                } else {
                    assert!(I2C1.contains(&pin));
                    I2cController::I2c1
                }
            };
            let expected = if sda == scl {
                Err(Invalid::ClaimedTwice {
                    pin: sda,
                    first: Field::I2cSda { bus: 0 },
                    second: Field::I2cScl { bus: 0 },
                })
            } else if !SDA.contains(&sda) {
                Err(Invalid::SdaOnClockPin { bus: 0, pin: sda })
            } else if !SCL.contains(&scl) {
                Err(Invalid::SclOnDataPin { bus: 0, pin: scl })
            } else if controller_of(sda) != controller_of(scl) {
                Err(Invalid::SplitBus { bus: 0, sda, scl })
            } else {
                valid += 1;
                Ok(I2cBus {
                    controller: controller_of(sda),
                    sda,
                    scl,
                })
            };

            let description = Description {
                light_sensor: Some(LightSensor::Veml7700 { i2c: 0 }),
                ..with_buses(&[(sda, scl)])
            };
            let resolved = validate(&description).map(|hardware| {
                let Some(ResolvedLightSensor::Veml7700 { bus }) = hardware.light_sensor() else {
                    panic!("the sensor was described");
                };
                bus
            });
            assert_eq!(resolved, expected, "sda GP{sda}, scl GP{scl}");
        }
    }
    // I2C0 has seven data pins and six clock pins on the headers (its seventh
    // clock is GP29); I2C1 has seven and six too (its seventh clock is GP23).
    assert_eq!(valid, 7 * 6 + 7 * 6);
}

#[test]
fn the_two_pins_of_a_bus_need_not_be_neighbours() {
    for (sda, scl, controller) in [
        (0, 5, I2cController::I2c0),
        (28, 1, I2cController::I2c0),
        (20, 9, I2cController::I2c0),
        (26, 3, I2cController::I2c1),
        (2, 27, I2cController::I2c1),
    ] {
        let description = Description {
            light_sensor: Some(LightSensor::Veml7700 { i2c: 0 }),
            ..with_buses(&[(sda, scl)])
        };
        assert_eq!(
            validate(&description).unwrap().light_sensor(),
            Some(ResolvedLightSensor::Veml7700 {
                bus: I2cBus {
                    controller,
                    sda,
                    scl
                }
            })
        );
    }
}

#[test]
fn swapped_bus_pins_are_refused() {
    // The fielded sensor's two wires, written the wrong way round.
    assert_eq!(
        validate(&with_buses(&[(1, 0)])),
        Err(Invalid::SdaOnClockPin { bus: 0, pin: 1 })
    );
    // On the second bus, the error says which bus.
    assert_eq!(
        validate(&with_buses(&[(0, 1), (2, 6)])),
        Err(Invalid::SclOnDataPin { bus: 1, pin: 6 })
    );
    assert_eq!(
        validate(&with_buses(&[(0, 1), (2, 5)])),
        Err(Invalid::SplitBus {
            bus: 1,
            sda: 2,
            scl: 5
        })
    );
}

#[test]
fn a_controller_runs_one_bus() {
    assert_eq!(
        validate(&with_buses(&[(0, 1), (4, 5)])),
        Err(Invalid::ControllerClaimedTwice {
            controller: I2cController::I2c0,
            first: 0,
            second: 1
        })
    );
    assert_eq!(
        validate(&with_buses(&[(26, 27), (2, 3)])),
        Err(Invalid::ControllerClaimedTwice {
            controller: I2cController::I2c1,
            first: 0,
            second: 1
        })
    );
    // One on each is the most a description can declare.
    assert!(validate(&with_buses(&[(0, 1), (2, 3)])).is_ok());
    assert!(validate(&with_buses(&[(2, 3), (0, 1)])).is_ok());
}

// ---- a sensor's bus ----

#[test]
fn a_sensor_is_on_a_bus_the_description_declares() {
    let on = |index: u8, declared: &[(u8, u8)]| {
        validate(&Description {
            light_sensor: Some(LightSensor::Veml7700 { i2c: index }),
            ..with_buses(declared)
        })
    };

    assert_eq!(
        on(0, &[]),
        Err(Invalid::NoSuchBus {
            index: 0,
            declared: 0
        })
    );
    assert_eq!(
        on(1, &[(0, 1)]),
        Err(Invalid::NoSuchBus {
            index: 1,
            declared: 1
        })
    );
    for index in 2..=u8::MAX {
        assert_eq!(
            on(index, &[(0, 1), (2, 3)]),
            Err(Invalid::NoSuchBus { index, declared: 2 })
        );
    }

    // The index picks the bus: the same list, the other entry.
    let sensor_bus = |index: u8| match on(index, &[(4, 5), (26, 27)]).unwrap().light_sensor() {
        Some(ResolvedLightSensor::Veml7700 { bus }) => bus,
        None => panic!("the sensor was described"),
    };
    assert_eq!(
        sensor_bus(0),
        I2cBus {
            controller: I2cController::I2c0,
            sda: 4,
            scl: 5
        }
    );
    assert_eq!(
        sensor_bus(1),
        I2cBus {
            controller: I2cController::I2c1,
            sda: 26,
            scl: 27
        }
    );
}

// ---- the answer as a whole ----

#[test]
fn the_first_thing_wrong_in_the_order_written_is_the_answer() {
    // Four things wrong: the bus is backwards, the display's data run leaves
    // the headers, the sensor's bus is not declared, and the buttons share a
    // pin. Mending them in turn uncovers the next.
    let mut description = Description {
        i2c: buses(&[(1, 0)]),
        display: Some(DisplayPins {
            data_base: 20,
            clock_base: 6,
            output_enable: 8,
            address_base: 9,
        }),
        light_sensor: Some(LightSensor::Veml7700 { i2c: 1 }),
        controls: Some(Controls::Buttons { a: 15, b: 15 }),
        ..nothing_wired()
    };
    assert_eq!(
        validate(&description),
        Err(Invalid::SdaOnClockPin { bus: 0, pin: 1 })
    );

    description.i2c = buses(&[(26, 27)]);
    assert_eq!(
        validate(&description),
        Err(Invalid::NotOnHeader {
            field: Field::DisplayDataBase,
            pin: 23
        })
    );

    description.display.as_mut().unwrap().data_base = 0;
    assert_eq!(
        validate(&description),
        Err(Invalid::NoSuchBus {
            index: 1,
            declared: 1
        })
    );

    description.light_sensor = Some(LightSensor::Veml7700 { i2c: 0 });
    assert_eq!(
        validate(&description),
        Err(Invalid::ClaimedTwice {
            pin: 15,
            first: Field::ControlsA,
            second: Field::ControlsB
        })
    );

    description.controls = Some(Controls::Buttons { a: 15, b: 16 });
    assert!(validate(&description).is_ok());
}

/// What a description claims, worked out with none of `validate`'s
/// machinery: every GPIO it uses, listed, and whether the list and the buses
/// break any rule at all.
fn can_be_wired(description: &Description) -> bool {
    let mut pins: Vec<u16> = Vec::new();
    let mut run = |base: u8, count: u8| {
        pins.extend(u16::from(base)..u16::from(base) + u16::from(count));
    };
    for bus in &description.i2c {
        run(bus.sda, 1);
        run(bus.scl, 1);
    }
    if let Some(display) = description.display {
        run(display.data_base, 6);
        run(display.clock_base, 2);
        run(display.output_enable, 1);
        run(display.address_base, 5);
    }
    match description.controls {
        Some(Controls::Encoder { a, b, push }) => {
            run(a, 1);
            run(b, 1);
            run(push, 1);
        }
        Some(Controls::Buttons { a, b }) => {
            run(a, 1);
            run(b, 1);
        }
        None => {}
    }

    let all_on_header = pins
        .iter()
        .all(|&pin| u8::try_from(pin).is_ok_and(on_header));
    let mut distinct = pins.clone();
    distinct.sort_unstable();
    distinct.dedup();
    let none_shared = distinct.len() == pins.len();

    let on_one = |controller: &[u8], bus: &I2cPins| {
        controller.contains(&bus.sda)
            && controller.contains(&bus.scl)
            && SDA.contains(&bus.sda)
            && SCL.contains(&bus.scl)
    };
    let on_i2c0 = description
        .i2c
        .iter()
        .filter(|bus| on_one(&I2C0, bus))
        .count();
    let on_i2c1 = description
        .i2c
        .iter()
        .filter(|bus| on_one(&I2C1, bus))
        .count();
    let buses_legal = on_i2c0 + on_i2c1 == description.i2c.len() && on_i2c0 <= 1 && on_i2c1 <= 1;

    let sensor_bus_declared = match description.light_sensor {
        Some(LightSensor::Veml7700 { i2c }) => usize::from(i2c) < description.i2c.len(),
        None => true,
    };

    all_on_header && none_shared && buses_legal && sensor_bus_declared
}

/// A fixed sequence of draws (xorshift64*), so that a failure is the same
/// failure on every run.
struct Draws(u64);

impl Draws {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let drawn = self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33;
        usize::try_from(drawn).unwrap() % limit
    }

    fn one_of(&mut self, choices: &[u8]) -> Option<u8> {
        (!choices.is_empty()).then(|| choices[self.below(choices.len())])
    }
}

/// The header GPIOs nothing has been given yet.
struct Free(Vec<u8>);

impl Free {
    /// Take `count` adjacent free GPIOs starting on one that `suits`, and
    /// return the first.
    fn take(&mut self, draws: &mut Draws, count: u8, suits: impl Fn(u8) -> bool) -> Option<u8> {
        let starts: Vec<u8> = self
            .0
            .iter()
            .copied()
            .filter(|&start| suits(start))
            .filter(|&start| (start..start + count).all(|pin| self.0.contains(&pin)))
            .collect();
        let start = draws.one_of(&starts)?;
        self.0.retain(|pin| !(start..start + count).contains(pin));
        Some(start)
    }

    fn any(&mut self, draws: &mut Draws) -> Option<u8> {
        self.take(draws, 1, |_| true)
    }

    fn display(&mut self, draws: &mut Draws) -> Option<DisplayPins> {
        Some(DisplayPins {
            data_base: self.take(draws, DisplayPins::DATA_PINS, |_| true)?,
            clock_base: self.take(draws, DisplayPins::CLOCK_PINS, |_| true)?,
            output_enable: self.any(draws)?,
            address_base: self.take(draws, DisplayPins::ADDRESS_PINS, |_| true)?,
        })
    }

    fn bus(&mut self, draws: &mut Draws, controller: &[u8]) -> Option<I2cPins> {
        Some(I2cPins {
            sda: self.take(draws, 1, |pin| {
                controller.contains(&pin) && SDA.contains(&pin)
            })?,
            scl: self.take(draws, 1, |pin| {
                controller.contains(&pin) && SCL.contains(&pin)
            })?,
        })
    }

    fn buttons(&mut self, draws: &mut Draws) -> Option<Controls> {
        Some(Controls::Buttons {
            a: self.any(draws)?,
            b: self.any(draws)?,
        })
    }

    fn encoder(&mut self, draws: &mut Draws) -> Option<Controls> {
        Some(Controls::Encoder {
            a: self.any(draws)?,
            b: self.any(draws)?,
            push: self.any(draws)?,
        })
    }
}

/// A description that can be wired, made by giving each item GPIOs that
/// nothing before it took. Which items it has, and where, is drawn.
fn wirable(draws: &mut Draws) -> Description {
    let mut free = Free(HEADER.to_vec());
    let wants_display = draws.below(4) != 0;
    // The display first in half of them: it is the item that needs room, and
    // put last it would mostly be squeezed into the same few places.
    let display_first = draws.below(2) == 0;

    let mut display = None;
    if wants_display && display_first {
        display = free.display(draws);
    }

    let mut i2c = Bounded::new();
    let mut controllers = [I2C0, I2C1];
    if draws.below(2) == 0 {
        controllers.swap(0, 1);
    }
    for controller in controllers.iter().take(draws.below(3)) {
        if let Some(bus) = free.bus(draws, controller) {
            i2c.push(bus).unwrap();
        }
    }

    if wants_display && !display_first {
        display = free.display(draws);
    }

    let controls = match draws.below(3) {
        0 => None,
        1 => free.buttons(draws),
        _ => free.encoder(draws),
    };

    let light_sensor = (!i2c.is_empty() && draws.below(2) == 0).then(|| LightSensor::Veml7700 {
        i2c: u8::try_from(draws.below(i2c.len())).unwrap(),
    });

    Description {
        i2c,
        display,
        light_sensor,
        controls,
        ..nothing_wired()
    }
}

/// Change one number of a description, if it has any, to a drawn one: mostly
/// a GPIO number near the headers, now and then any value a field can hold.
fn disturb(draws: &mut Draws, description: &mut Description) {
    let mut numbers: Vec<&mut u8> = Vec::new();
    for bus in description.i2c.iter_mut() {
        numbers.extend([&mut bus.sda, &mut bus.scl]);
    }
    if let Some(display) = description.display.as_mut() {
        numbers.extend([
            &mut display.data_base,
            &mut display.clock_base,
            &mut display.output_enable,
            &mut display.address_base,
        ]);
    }
    match description.light_sensor.as_mut() {
        Some(LightSensor::Veml7700 { i2c }) => numbers.push(i2c),
        None => {}
    }
    match description.controls.as_mut() {
        Some(Controls::Encoder { a, b, push }) => numbers.extend([a, b, push]),
        Some(Controls::Buttons { a, b }) => numbers.extend([a, b]),
        None => {}
    }
    if numbers.is_empty() {
        return;
    }
    let which = draws.below(numbers.len());
    let limit = if draws.below(20) == 0 { 256 } else { 31 };
    *numbers[which] = u8::try_from(draws.below(limit)).unwrap();
}

#[test]
fn a_description_validates_exactly_when_it_breaks_no_rule() {
    // `validate` against the plain restatement of the rules above, on a
    // hundred thousand descriptions that can be wired and on what each
    // becomes when one or two of its numbers are changed. Neither may pass
    // what the other fails.
    let mut draws = Draws(0x9E37_79B9_7F4A_7C15);
    let (mut with_everything, mut still_wirable, mut broken) = (0, 0, 0);

    for _ in 0..100_000 {
        let mut description = wirable(&mut draws);
        assert!(can_be_wired(&description), "{description:?}");
        let hardware = validate(&description)
            .unwrap_or_else(|invalid| panic!("{description:?} was refused: {invalid}"));

        // What comes out is what went in, with the sensor's bus looked up.
        assert_eq!(hardware.display(), description.display);
        assert_eq!(hardware.controls(), description.controls);
        let sensor_bus = description
            .light_sensor
            .map(|LightSensor::Veml7700 { i2c }| description.i2c[usize::from(i2c)])
            .map(|pins| ResolvedLightSensor::Veml7700 {
                bus: I2cBus {
                    controller: if I2C0.contains(&pins.sda) {
                        I2cController::I2c0
                    } else {
                        I2cController::I2c1
                    },
                    sda: pins.sda,
                    scl: pins.scl,
                },
            });
        assert_eq!(hardware.light_sensor(), sensor_bus);
        if description.display.is_some()
            && description.controls.is_some()
            && description.light_sensor.is_some()
        {
            with_everything += 1;
        }

        for _ in 0..1 + draws.below(2) {
            disturb(&mut draws, &mut description);
        }
        let outcome = validate(&description);
        assert_eq!(
            outcome.is_ok(),
            can_be_wired(&description),
            "{description:?} -> {outcome:?}"
        );
        match outcome {
            Ok(_) => still_wirable += 1,
            Err(_) => broken += 1,
        }
    }

    // The comparison means something only if the sample holds full
    // descriptions, and changed ones of both kinds.
    assert!(with_everything > 10_000, "{with_everything}");
    assert!(still_wirable > 10_000, "{still_wirable}");
    assert!(broken > 10_000, "{broken}");
}

// ---- what an error says ----

#[test]
fn an_error_says_which_field_and_which_pin_in_the_descriptions_own_words() {
    let said = |invalid: Invalid| invalid.to_string();

    assert_eq!(
        said(Invalid::NotOnHeader {
            field: Field::DisplayDataBase,
            pin: 23
        }),
        "display.data_base claims GP23, which is not on the Pico 2 W's headers"
    );
    assert_eq!(
        said(Invalid::ClaimedTwice {
            pin: 19,
            first: Field::DisplayDataBase,
            second: Field::ControlsA
        }),
        "GP19 is claimed by display.data_base and by controls.a"
    );
    assert_eq!(
        said(Invalid::SdaOnClockPin { bus: 0, pin: 1 }),
        "i2c[0].sda is GP1, an odd GPIO: only even ones can be SDA"
    );
    assert_eq!(
        said(Invalid::SclOnDataPin { bus: 1, pin: 6 }),
        "i2c[1].scl is GP6, an even GPIO: only odd ones can be SCL"
    );
    assert_eq!(
        said(Invalid::SplitBus {
            bus: 0,
            sda: 0,
            scl: 3
        }),
        "i2c[0] has SDA on GP0 (I2C0) and SCL on GP3 (I2C1): one bus, one controller"
    );
    assert_eq!(
        said(Invalid::ControllerClaimedTwice {
            controller: I2cController::I2c0,
            first: 0,
            second: 1
        }),
        "i2c[0] and i2c[1] are both on I2C0"
    );
    assert_eq!(
        said(Invalid::NoSuchBus {
            index: 1,
            declared: 1
        }),
        "light_sensor.i2c is 1, past the end of an i2c list of 1"
    );

    // Every field, as it is written in a description.
    let names: Vec<String> = [
        Field::I2cSda { bus: 0 },
        Field::I2cScl { bus: 1 },
        Field::DisplayDataBase,
        Field::DisplayClockBase,
        Field::DisplayOutputEnable,
        Field::DisplayAddressBase,
        Field::ControlsA,
        Field::ControlsB,
        Field::ControlsPush,
    ]
    .iter()
    .map(Field::to_string)
    .collect();
    assert_eq!(
        names,
        [
            "i2c[0].sda",
            "i2c[1].scl",
            "display.data_base",
            "display.clock_base",
            "display.output_enable",
            "display.address_base",
            "controls.a",
            "controls.b",
            "controls.push",
        ]
    );
}

#[test]
fn every_error_fits_a_line_of_the_devices_log() {
    // The ring log keeps 128 bytes of a message (`scoreboard_log::MAX_MESSAGE`),
    // and an error is logged with a few words in front of it. Every error
    // there is, at the longest its numbers can make it.
    let fields = [
        Field::I2cSda { bus: 1 },
        Field::I2cScl { bus: 1 },
        Field::DisplayDataBase,
        Field::DisplayClockBase,
        Field::DisplayOutputEnable,
        Field::DisplayAddressBase,
        Field::ControlsA,
        Field::ControlsB,
        Field::ControlsPush,
    ];
    let mut every = vec![
        Invalid::SdaOnClockPin { bus: 1, pin: 27 },
        Invalid::SclOnDataPin { bus: 1, pin: 28 },
        Invalid::SplitBus {
            bus: 1,
            sda: 28,
            scl: 27,
        },
        Invalid::ControllerClaimedTwice {
            controller: I2cController::I2c1,
            first: 0,
            second: 1,
        },
        Invalid::NoSuchBus {
            index: 255,
            declared: MAX_I2C_BUSES,
        },
    ];
    for field in fields {
        every.push(Invalid::NotOnHeader { field, pin: 255 });
        for second in fields {
            every.push(Invalid::ClaimedTwice {
                pin: 28,
                first: field,
                second,
            });
        }
    }
    let longest = every
        .iter()
        .map(|invalid| invalid.to_string().len())
        .max()
        .unwrap();
    assert!(longest <= 96, "{longest} bytes");
}
