//! What a unit is bound to as it starts, what it does with the backend's
//! answer, when a description is proven, what that says about a firmware
//! image on trial, and the bytes the two records are stored as.
//!
//! The decisions are truth tables, and are tested as tables: each rule is put
//! to every state it should hold in, not to one that shows it off. The
//! stories at the end walk the same functions through what a real unit does.

mod common;

use common::{
    AN_ENCODER_AND_NO_SENSOR, TWO_BUTTONS_AND_A_LIGHT_SENSOR, an_encoder_and_no_sensor,
    nothing_wired, two_buttons_and_a_light_sensor,
};
use scoreboard_hardware::sync::{
    ASK_BOUND_SECONDS, ASK_UNBOUND_SECONDS, ASK_UNBOUND_YOUNG_SECONDS, Answer, Bound, Candidate,
    Decision, Driving, Image, Keep, PROVING_SECONDS, Record, Source, State, StoredError,
    TRIAL_BOOTS, UNBOUND_DEADLINE_SECONDS, Unusable, Verdict, ask_again_seconds, at_boot, earned,
    image_trial, reconcile,
};
use scoreboard_hardware::{
    BufferTooSmall, Controls, Description, Field, Invalid, MAX_JSON_LEN, ReadError, validate,
};

use Source::{Backend, Local};

/// The fielded wiring, as a record from `source`.
fn buttons(source: Source) -> Record {
    Record::new(source, two_buttons_and_a_light_sensor()).unwrap()
}

/// The knob unit's wiring, as a record from `source`.
fn knob(source: Source) -> Record {
    Record::new(source, an_encoder_and_no_sensor()).unwrap()
}

/// A third wiring, for where two are not enough to tell things apart.
fn bare(source: Source) -> Record {
    Record::new(source, nothing_wired()).unwrap()
}

const BARE: &str =
    r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,"controls":null,"panel_power":null}"#;

fn candidate(boots: u8, record: Record) -> Candidate {
    Candidate { boots, record }
}

fn unbound(set_aside: Option<Record>) -> State {
    State {
        bound: None,
        set_aside,
    }
}

fn bound(bound: Bound, set_aside: Option<Record>) -> State {
    State {
        bound: Some(bound),
        set_aside,
    }
}

fn proven(record: Record) -> Bound {
    Bound::Proven(record)
}

fn on_trial(boots: u8, record: Record) -> Bound {
    Bound::Candidate(candidate(boots, record))
}

fn unstored(record: Record) -> Bound {
    Bound::Unstored(record)
}

fn row(text: &str) -> Answer<'_> {
    Answer::Row(text.as_bytes())
}

/// Every way a unit can be bound to `record`: proven, a candidate in either
/// of its two boots, and held in memory by an image on trial.
fn every_standing(record: Record) -> [Bound; 4] {
    [
        proven(record.clone()),
        on_trial(1, record.clone()),
        on_trial(2, record.clone()),
        unstored(record),
    ]
}

/// One of each kind of state a unit can be in, and more than one where the
/// source or what is set aside could matter.
fn every_state() -> Vec<State> {
    vec![
        unbound(None),
        unbound(Some(knob(Backend))),
        unbound(Some(buttons(Local))),
        bound(proven(buttons(Backend)), None),
        bound(proven(buttons(Local)), None),
        bound(proven(knob(Backend)), None),
        bound(proven(buttons(Backend)), Some(knob(Local))),
        bound(proven(knob(Local)), Some(buttons(Backend))),
        bound(on_trial(1, buttons(Backend)), None),
        bound(on_trial(2, knob(Local)), None),
        bound(unstored(buttons(Backend)), None),
        bound(unstored(knob(Local)), None),
        bound(unstored(bare(Backend)), Some(knob(Backend))),
    ]
}

const IMAGES: [Image; 2] = [Image::Confirmed, Image::OnTrial];

/// Every local description that could be waiting, none included.
fn every_local() -> Vec<Option<Record>> {
    vec![
        None,
        Some(buttons(Local)),
        Some(knob(Local)),
        Some(bare(Local)),
    ]
}

fn stored(record: &Record) -> Vec<u8> {
    let mut out = [0u8; Record::MAX_BYTES];
    let len = record.to_bytes(&mut out).unwrap();
    out[..len].to_vec()
}

fn stored_candidate(candidate: &Candidate) -> Vec<u8> {
    let mut out = [0u8; Candidate::MAX_BYTES];
    let len = candidate.to_bytes(&mut out).unwrap();
    out[..len].to_vec()
}

// ---- a record ----

#[test]
fn a_record_is_a_description_that_can_be_wired_and_what_it_resolves_to() {
    for description in [
        two_buttons_and_a_light_sensor(),
        an_encoder_and_no_sensor(),
        nothing_wired(),
    ] {
        for source in [Backend, Local] {
            let record = Record::new(source, description.clone()).unwrap();
            assert_eq!(record.source(), source);
            assert_eq!(record.description(), &description);
            assert_eq!(record.hardware(), validate(&description).unwrap());
        }
    }
}

#[test]
fn a_description_that_cannot_be_wired_is_never_a_record() {
    let both_on_one_pin = Description {
        controls: Some(Controls::Buttons { a: 10, b: 10 }),
        ..nothing_wired()
    };
    let refusal = Invalid::ClaimedTwice {
        pin: 10,
        first: Field::ControlsA,
        second: Field::ControlsB,
    };
    assert_eq!(validate(&both_on_one_pin), Err(refusal));

    assert_eq!(Record::new(Backend, both_on_one_pin), Err(refusal));
    let document = r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,
        "controls":{"type":"buttons","a":10,"b":10},"panel_power":null}"#;
    assert_eq!(
        Record::read(Local, document.as_bytes()),
        Err(Unusable::Invalid(refusal))
    );
}

#[test]
fn a_document_is_read_as_the_device_reads_any_description() {
    assert_eq!(
        Record::read(Backend, TWO_BUTTONS_AND_A_LIGHT_SENSOR.as_bytes()),
        Ok(buttons(Backend))
    );
    assert_eq!(
        Record::read(Local, AN_ENCODER_AND_NO_SENSOR.as_bytes()),
        Ok(knob(Local))
    );
    assert_eq!(
        Record::read(Backend, b"<html>captive portal</html>"),
        Err(Unusable::Unreadable(ReadError::Malformed))
    );
    assert_eq!(
        Record::read(Backend, br#"{"v":2,"anything":"at all"}"#),
        Err(Unusable::Unreadable(ReadError::Version { found: 2 }))
    );
}

#[test]
fn the_two_sources_have_the_names_a_unit_reports() {
    assert_eq!(Backend.as_str(), "backend");
    assert_eq!(Local.as_str(), "local");
}

// ---- the stored forms ----

#[test]
fn a_record_is_stored_as_its_source_letter_and_the_descriptions_stored_form() {
    assert_eq!(
        stored(&buttons(Backend)),
        format!("B{TWO_BUTTONS_AND_A_LIGHT_SENSOR}").into_bytes()
    );
    assert_eq!(
        stored(&buttons(Local)),
        format!("L{TWO_BUTTONS_AND_A_LIGHT_SENSOR}").into_bytes()
    );
    assert_eq!(
        stored(&knob(Local)),
        format!("L{AN_ENCODER_AND_NO_SENSOR}").into_bytes()
    );
}

#[test]
fn a_candidate_is_stored_as_its_boot_count_and_then_its_record() {
    for boots in [0, 1, 2, 3, 200, u8::MAX] {
        let mut expected = vec![boots];
        expected.extend_from_slice(format!("L{AN_ENCODER_AND_NO_SENSOR}").as_bytes());
        assert_eq!(stored_candidate(&candidate(boots, knob(Local))), expected);
    }
}

#[test]
fn every_record_and_candidate_reads_back_as_what_was_stored() {
    for record in [
        buttons(Backend),
        buttons(Local),
        knob(Backend),
        knob(Local),
        bare(Backend),
        bare(Local),
    ] {
        assert_eq!(Record::from_bytes(&stored(&record)), Ok(record.clone()));
        for boots in [0, 1, 2, u8::MAX] {
            let candidate = candidate(boots, record.clone());
            assert_eq!(
                Candidate::from_bytes(&stored_candidate(&candidate)),
                Ok(candidate)
            );
        }
    }
}

#[test]
fn the_size_bounds_are_the_descriptions_bound_and_the_bytes_in_front_of_it() {
    assert_eq!(Record::MAX_BYTES, MAX_JSON_LEN + 1);
    assert_eq!(Candidate::MAX_BYTES, MAX_JSON_LEN + 2);
    // What a flash item has to hold, as figures: a change to either is a
    // change to what is already in the field's flash.
    assert_eq!(Record::MAX_BYTES, 265);
    assert_eq!(Candidate::MAX_BYTES, 266);

    for record in [buttons(Backend), knob(Local), bare(Backend)] {
        let mut json = [0u8; MAX_JSON_LEN];
        let json_len = record.description().to_json(&mut json).unwrap();
        assert_eq!(stored(&record).len(), json_len + 1);
        assert_eq!(
            stored_candidate(&candidate(0, record.clone())).len(),
            json_len + 2
        );
    }
}

#[test]
fn a_buffer_too_small_for_the_stored_form_is_refused_and_one_exactly_its_size_is_not() {
    let record = knob(Local);
    let exact = stored(&record).len();
    for len in 0..exact {
        assert_eq!(
            record.to_bytes(&mut vec![0u8; len]),
            Err(BufferTooSmall),
            "{len}"
        );
    }
    assert_eq!(record.to_bytes(&mut vec![0u8; exact]), Ok(exact));

    let candidate = candidate(1, record);
    for len in 0..=exact {
        assert_eq!(
            candidate.to_bytes(&mut vec![0u8; len]),
            Err(BufferTooSmall),
            "{len}"
        );
    }
    assert_eq!(candidate.to_bytes(&mut vec![0u8; exact + 1]), Ok(exact + 1));
}

#[test]
fn a_stored_record_with_no_bytes_or_an_unknown_source_is_unusable() {
    assert_eq!(Record::from_bytes(b""), Err(StoredError::Empty));
    assert_eq!(Candidate::from_bytes(b""), Err(StoredError::Empty));
    // A count and nothing after it.
    assert_eq!(Candidate::from_bytes(&[0]), Err(StoredError::Empty));

    // Erased flash, zeroed flash, the other case of each letter, and the
    // brace a record would start with if its source byte were lost.
    for tag in [0x00, 0xFF, b'b', b'l', b'{', b' '] {
        let mut bytes = vec![tag];
        bytes.extend_from_slice(AN_ENCODER_AND_NO_SENSOR.as_bytes());
        assert_eq!(
            Record::from_bytes(&bytes),
            Err(StoredError::Source { tag }),
            "{tag:#04x}"
        );
        bytes.insert(0, 1);
        assert_eq!(
            Candidate::from_bytes(&bytes),
            Err(StoredError::Source { tag }),
            "{tag:#04x}"
        );
    }
    // Every byte but the two letters, so that no third source can be read by
    // accident.
    for tag in 0..=u8::MAX {
        let readable = Record::from_bytes(&[&[tag][..], BARE.as_bytes()].concat()).is_ok();
        assert_eq!(readable, tag == b'B' || tag == b'L', "{tag:#04x}");
    }
}

#[test]
fn a_stored_record_is_checked_again_as_it_is_read() {
    // Written by a newer firmware, read by this one after a rollback.
    assert_eq!(
        Record::from_bytes(br#"B{"v":2,"i2c":[]}"#),
        Err(StoredError::Description(Unusable::Unreadable(
            ReadError::Version { found: 2 }
        )))
    );
    // Cut short, or followed by something.
    let whole = stored(&knob(Backend));
    for len in 1..whole.len() {
        assert_eq!(
            Record::from_bytes(&whole[..len]),
            Err(StoredError::Description(Unusable::Unreadable(
                ReadError::Malformed
            ))),
            "{len}"
        );
    }
    assert_eq!(
        Record::from_bytes(&[&whole[..], b"B"].concat()),
        Err(StoredError::Description(Unusable::Unreadable(
            ReadError::Malformed
        )))
    );
    // A description a firmware with other rules stored, which this one
    // cannot wire: GP23 is the radio's.
    let off_header = br#"L{"v":1,"i2c":[],"display":null,"light_sensor":null,"controls":{"type":"buttons","a":23,"b":22},"panel_power":null}"#;
    assert_eq!(
        Record::from_bytes(off_header),
        Err(StoredError::Description(Unusable::Invalid(
            Invalid::NotOnHeader {
                field: Field::ControlsA,
                pin: 23
            }
        )))
    );
}

// ---- at boot ----

#[test]
fn the_boot_table() {
    // What `at_boot` answers, written out. `Trial(n)` is bound to the
    // candidate with `n` as the count to write back; `Proven` and `Nothing`
    // are bound to the proven record and to nothing, and `set_aside` is
    // whether the candidate is handed on as set aside.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Runs {
        Trial(u8),
        Proven { set_aside: bool },
        Nothing { set_aside: bool },
    }
    use Runs::{Nothing, Proven, Trial};

    const NO: bool = false;
    const YES: bool = true;

    // proven stored, candidate's count, power-on, what runs
    #[rustfmt::skip]
    let table: [(bool, Option<u8>, bool, Runs); 24] = [
        (NO,  None,      NO,  Nothing { set_aside: NO }),
        (NO,  None,      YES, Nothing { set_aside: NO }),
        (YES, None,      NO,  Proven { set_aside: NO }),
        (YES, None,      YES, Proven { set_aside: NO }),

        // A candidate as staged, and after one boot: run, and counted.
        (NO,  Some(0),   NO,  Trial(1)),
        (YES, Some(0),   NO,  Trial(1)),
        (NO,  Some(1),   NO,  Trial(2)),
        (YES, Some(1),   NO,  Trial(2)),

        // Two boots spent: back to the proven one, or to nothing.
        (NO,  Some(2),   NO,  Nothing { set_aside: YES }),
        (YES, Some(2),   NO,  Proven { set_aside: YES }),
        (NO,  Some(3),   NO,  Nothing { set_aside: YES }),
        (YES, Some(3),   NO,  Proven { set_aside: YES }),
        (NO,  Some(255), NO,  Nothing { set_aside: YES }),
        (YES, Some(255), NO,  Proven { set_aside: YES }),

        // Power-on: any candidate gets its first boot again.
        (NO,  Some(0),   YES, Trial(1)),
        (YES, Some(0),   YES, Trial(1)),
        (NO,  Some(1),   YES, Trial(1)),
        (YES, Some(1),   YES, Trial(1)),
        (NO,  Some(2),   YES, Trial(1)),
        (YES, Some(2),   YES, Trial(1)),
        (NO,  Some(3),   YES, Trial(1)),
        (YES, Some(3),   YES, Trial(1)),
        (NO,  Some(255), YES, Trial(1)),
        (YES, Some(255), YES, Trial(1)),
    ];

    for (has_proven, boots, power_on, runs) in table {
        let stored_proven = has_proven.then(|| buttons(Backend));
        let stored_candidate = boots.map(|boots| candidate(boots, knob(Local)));
        let expected = match runs {
            Trial(count) => bound(on_trial(count, knob(Local)), None),
            Proven { set_aside } => bound(proven(buttons(Backend)), set_aside.then(|| knob(Local))),
            Nothing { set_aside } => unbound(set_aside.then(|| knob(Local))),
        };
        assert_eq!(
            at_boot(stored_proven, stored_candidate, power_on),
            expected,
            "proven {has_proven}, candidate {boots:?}, power-on {power_on}"
        );
    }
}

#[test]
fn a_candidate_that_keeps_crashing_gets_two_boots_and_then_the_proven_one_runs() {
    assert_eq!(TRIAL_BOOTS, 2);

    let proven_record = buttons(Backend);
    let mut in_flash = candidate(0, knob(Backend));
    let mut trials = 0;
    // Each pass is a boot that crashes before the trial is over: nothing is
    // proven, and what was written back is what the next boot reads.
    let settled = loop {
        let state = at_boot(Some(proven_record.clone()), Some(in_flash.clone()), false);
        match state.bound {
            Some(Bound::Candidate(written_back)) => {
                assert_eq!(written_back.record, knob(Backend));
                assert_eq!(written_back.boots, in_flash.boots + 1);
                in_flash = written_back;
                trials += 1;
            }
            _ => break state,
        }
        assert!(trials <= 2, "a third trial");
    };
    assert_eq!(trials, 2);
    assert_eq!(settled, bound(proven(proven_record), Some(knob(Backend))));

    // Pulling the plug is the way to ask for another two.
    let Some(Bound::Candidate(retry)) = at_boot(None, Some(in_flash), true).bound else {
        panic!("a power-on tries a set-aside candidate again");
    };
    assert_eq!(retry.boots, 1);
    let Some(Bound::Candidate(second)) = at_boot(None, Some(retry), false).bound else {
        panic!("and it has a second boot after that");
    };
    assert_eq!(second.boots, 2);
    assert_eq!(
        at_boot(None, Some(second), false),
        unbound(Some(knob(Backend)))
    );
}

#[test]
fn what_a_unit_is_bound_to_and_what_of_that_is_proven() {
    for standing in every_standing(knob(Local)) {
        let state = bound(standing.clone(), Some(buttons(Backend)));
        assert_eq!(state.record(), Some(&knob(Local)), "{standing:?}");
        assert_eq!(standing.record(), &knob(Local));
        // Only the proven record is one the next firmware is sure to find.
        let is_proven = matches!(standing, Bound::Proven(_));
        assert_eq!(state.proven().is_some(), is_proven, "{standing:?}");
    }
    assert_eq!(
        bound(proven(knob(Local)), None).proven(),
        Some(&knob(Local))
    );

    let dark = unbound(Some(knob(Local)));
    assert_eq!(dark.record(), None);
    assert_eq!(dark.proven(), None);
}

#[test]
fn the_candidate_record_holds_what_the_unit_is_trying_or_what_it_set_aside() {
    // Neither: nothing was ever written under the candidate's key, or what
    // was there was proven and removed.
    assert!(!unbound(None).candidate_stored());
    for standing in [proven(knob(Local)), unstored(knob(Local))] {
        assert!(
            !bound(standing.clone(), None).candidate_stored(),
            "{standing:?}"
        );
    }
    // The one the unit is bound to.
    for boots in 1..=TRIAL_BOOTS {
        assert!(bound(on_trial(boots, knob(Local)), None).candidate_stored());
    }
    // One that used up its boots, whatever the unit runs in its place.
    assert!(unbound(Some(knob(Local))).candidate_stored());
    for standing in [proven(buttons(Backend)), unstored(buttons(Backend))] {
        assert!(
            bound(standing.clone(), Some(knob(Local))).candidate_stored(),
            "{standing:?}"
        );
    }
    // And once a description is proven, the record is empty again.
    for state in every_state() {
        assert!(!state.clone().proved().candidate_stored(), "{state:?}");
    }
}

// ---- the backend's answer ----

#[test]
fn a_response_is_a_row_on_200_no_row_on_404_and_silence_on_anything_else() {
    let body = TWO_BUTTONS_AND_A_LIGHT_SENSOR.as_bytes();
    assert_eq!(Answer::from_response(200, body), Answer::Row(body));
    assert_eq!(Answer::from_response(404, body), Answer::NoRow);
    for status in 0..=999 {
        if status != 200 && status != 404 {
            assert_eq!(
                Answer::from_response(status, body),
                Answer::Unanswered,
                "{status}"
            );
        }
    }
}

// ---- reconcile: answers that change nothing ----

#[test]
fn silence_from_the_backend_and_nothing_set_on_the_unit_keeps_everything() {
    for state in every_state() {
        for image in IMAGES {
            assert_eq!(
                reconcile(&state, image, Answer::Unanswered, None),
                Decision::Keep(Keep::Unanswered),
                "{state:?} {image:?}"
            );
        }
    }
}

#[test]
fn no_row_and_nothing_set_on_the_unit_keeps_everything() {
    // Which is how a description set on the unit stays in use: the backend
    // goes on answering that it holds none.
    for state in every_state() {
        for image in IMAGES {
            assert_eq!(
                reconcile(&state, image, Answer::NoRow, None),
                Decision::Keep(Keep::NoRow),
                "{state:?} {image:?}"
            );
        }
    }
}

#[test]
fn a_row_this_unit_cannot_run_keeps_everything_and_says_why() {
    let off_header = r#"{"v":1,"i2c":[],"display":null,"light_sensor":null,
        "controls":{"type":"buttons","a":23,"b":22},"panel_power":null}"#;
    let cases = [
        ("<html>", Unusable::Unreadable(ReadError::Malformed)),
        ("", Unusable::Unreadable(ReadError::Malformed)),
        (
            r#"{"v":1,"i2c":[]}"#,
            Unusable::Unreadable(ReadError::Malformed),
        ),
        (
            r#"{"v":2,"boards":[]}"#,
            Unusable::Unreadable(ReadError::Version { found: 2 }),
        ),
        (
            off_header,
            Unusable::Invalid(Invalid::NotOnHeader {
                field: Field::ControlsA,
                pin: 23,
            }),
        ),
    ];
    for (document, why) in cases {
        for state in every_state() {
            for image in IMAGES {
                // A row that is there and wrong is not the backend's word
                // that there is none: nothing set on the unit is used, not
                // even by a unit with nothing else to drive from.
                for local in every_local() {
                    assert_eq!(
                        reconcile(&state, image, row(document), local.as_ref()),
                        Decision::Keep(Keep::Unusable(why)),
                        "{document} {state:?} {image:?} {local:?}"
                    );
                }
            }
        }
    }
}

// ---- reconcile: an unbound unit ----

#[test]
fn an_unbound_unit_on_a_trial_image_is_bound_from_memory_and_nothing_is_written() {
    // Whatever was set aside, the row's own description included: see
    // `an_image_on_trial_tries_what_older_firmware_set_aside`.
    for set_aside in [None, Some(knob(Local)), Some(bare(Backend))] {
        for local in every_local() {
            assert_eq!(
                reconcile(
                    &unbound(set_aside.clone()),
                    Image::OnTrial,
                    row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
                    local.as_ref()
                ),
                Decision::Bind(unstored(buttons(Backend))),
                "{set_aside:?} {local:?}"
            );
        }
    }
}

#[test]
fn an_unbound_unit_on_confirmed_firmware_is_bound_as_a_candidate_already_counted() {
    for set_aside in [None, Some(knob(Local)), Some(bare(Backend))] {
        for local in every_local() {
            assert_eq!(
                reconcile(
                    &unbound(set_aside.clone()),
                    Image::Confirmed,
                    row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
                    local.as_ref()
                ),
                // One, not nought: the boot it is bound in is its first.
                Decision::Bind(on_trial(1, buttons(Backend))),
                "{set_aside:?} {local:?}"
            );
        }
    }
}

#[test]
fn a_candidate_bound_without_a_reset_gets_two_boots_like_any_other() {
    let Decision::Bind(Bound::Candidate(written)) = reconcile(
        &unbound(None),
        Image::Confirmed,
        row(AN_ENCODER_AND_NO_SENSOR),
        None,
    ) else {
        panic!("an unbound unit takes its row");
    };
    // It takes the firmware down in the boot it was bound in. One more boot
    // runs it, and the one after that sets it aside.
    let Some(Bound::Candidate(second)) = at_boot(None, Some(written), false).bound else {
        panic!("the second of its two boots");
    };
    assert_eq!(second.boots, 2);
    assert_eq!(
        at_boot(None, Some(second), false),
        unbound(Some(knob(Backend)))
    );
}

#[test]
fn confirmed_firmware_does_not_bind_to_what_it_set_aside() {
    for set_aside_from in [Backend, Local] {
        let state = unbound(Some(buttons(set_aside_from)));
        assert_eq!(
            reconcile(
                &state,
                Image::Confirmed,
                row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
                None
            ),
            Decision::Keep(Keep::SetAside)
        );
        assert_eq!(
            reconcile(
                &state,
                Image::Confirmed,
                Answer::NoRow,
                Some(&buttons(Local))
            ),
            Decision::Keep(Keep::SetAside)
        );
    }
}

#[test]
fn an_image_on_trial_tries_what_older_firmware_set_aside() {
    // An unbound trial image is never confirmed, so "a new firmware retries
    // it once it is confirmed" would never come true for a unit with nothing
    // else to drive from. The image's own trial is the guard instead.
    for set_aside_from in [Backend, Local] {
        let state = unbound(Some(buttons(set_aside_from)));
        assert_eq!(
            reconcile(
                &state,
                Image::OnTrial,
                row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
                None
            ),
            Decision::Bind(unstored(buttons(Backend)))
        );
        assert_eq!(
            reconcile(&state, Image::OnTrial, Answer::NoRow, Some(&buttons(Local))),
            Decision::Bind(unstored(buttons(Local)))
        );
    }
}

#[test]
fn a_row_is_read_as_a_description_and_not_as_bytes() {
    // The same wiring as the fielded fixture, with its keys in another order
    // and a person's whitespace.
    let rewritten = r#"{
        "panel_power": null,
        "controls": { "b": 22, "type": "buttons", "a": 10 },
        "light_sensor": { "i2c": 0, "type": "veml7700" },
        "display": { "address_base": 11, "output_enable": 28, "clock_base": 26, "data_base": 16 },
        "i2c": [ { "scl": 1, "sda": 0 } ],
        "v": 1
    }"#;
    assert_eq!(
        reconcile(
            &bound(proven(buttons(Backend)), None),
            Image::Confirmed,
            row(rewritten),
            None
        ),
        Decision::Keep(Keep::Unchanged)
    );
    // And what a unit is bound to from it is the description, to be stored in
    // its one stored form.
    assert_eq!(
        reconcile(&unbound(None), Image::OnTrial, row(rewritten), None),
        Decision::Bind(unstored(buttons(Backend)))
    );
}

// ---- reconcile: a unit bound to the wiring on offer ----

#[test]
fn the_wiring_a_unit_is_bound_to_from_the_same_source_is_unchanged() {
    for standing in every_standing(buttons(Backend)) {
        for set_aside in [None, Some(knob(Local))] {
            let state = bound(standing.clone(), set_aside.clone());
            for image in IMAGES {
                // The one case that is not nothing: see the tests of
                // `Decision::Withdraw` below.
                if image == Image::Confirmed
                    && matches!(standing, Bound::Proven(_))
                    && set_aside.is_some()
                {
                    continue;
                }
                for local in every_local() {
                    assert_eq!(
                        reconcile(
                            &state,
                            image,
                            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
                            local.as_ref()
                        ),
                        Decision::Keep(Keep::Unchanged),
                        "{state:?} {image:?} {local:?}"
                    );
                }
            }
        }
    }
    for standing in every_standing(buttons(Local)) {
        for image in IMAGES {
            assert_eq!(
                reconcile(
                    &bound(standing.clone(), None),
                    image,
                    Answer::NoRow,
                    Some(&buttons(Local))
                ),
                Decision::Keep(Keep::Unchanged),
                "{standing:?} {image:?}"
            );
        }
    }
}

#[test]
fn a_row_for_the_wiring_set_on_the_unit_is_adopted_where_that_wiring_is_kept() {
    // The pins do not change, so nothing restarts: the record is rewritten to
    // say it is the backend's, in whichever place holds it.
    let cases = [
        (proven(buttons(Local)), proven(buttons(Backend))),
        (on_trial(1, buttons(Local)), on_trial(1, buttons(Backend))),
        (on_trial(2, buttons(Local)), on_trial(2, buttons(Backend))),
        (unstored(buttons(Local)), unstored(buttons(Backend))),
    ];
    for (was, becomes) in cases {
        assert_eq!(
            reconcile(
                &bound(was.clone(), None),
                Image::Confirmed,
                row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
                None
            ),
            Decision::Adopt(becomes),
            "{was:?}"
        );
    }
}

#[test]
fn the_wiring_set_again_on_the_unit_after_its_row_is_gone_becomes_the_units_own() {
    for (was, becomes) in [
        (proven(buttons(Backend)), proven(buttons(Local))),
        (on_trial(1, buttons(Backend)), on_trial(1, buttons(Local))),
        (unstored(buttons(Backend)), unstored(buttons(Local))),
    ] {
        assert_eq!(
            reconcile(
                &bound(was.clone(), None),
                Image::Confirmed,
                Answer::NoRow,
                Some(&buttons(Local))
            ),
            Decision::Adopt(becomes),
            "{was:?}"
        );
    }
}

#[test]
fn adopting_is_a_write_and_waits_for_the_image_to_be_confirmed() {
    for standing in every_standing(buttons(Local)) {
        assert_eq!(
            reconcile(
                &bound(standing.clone(), None),
                Image::OnTrial,
                row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
                None
            ),
            Decision::Hold,
            "{standing:?}"
        );
    }
}

// ---- reconcile: a candidate left in flash by a row that has gone back ----

/// The row was changed, the new description took the firmware down twice
/// and was set aside, and the row has been put back. The unit is running
/// what is on offer, and the candidate record still holds what failed: a
/// power-on would give it two more boots, at every power-on, for ever.
#[test]
fn a_candidate_set_aside_is_withdrawn_once_the_proven_description_is_on_offer_again() {
    let state = bound(proven(buttons(Backend)), Some(knob(Backend)));
    // While the row still offers what failed, the candidate stays: it is
    // what keeps this firmware from taking it up again.
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            row(AN_ENCODER_AND_NO_SENSOR),
            None
        ),
        Decision::Keep(Keep::SetAside)
    );
    // The row goes back. Nothing restarts; the candidate goes.
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Withdraw
    );
    let state = state.withdrawn();
    assert_eq!(state, bound(proven(buttons(Backend)), None));
    assert!(!state.candidate_stored());
    // And that is the end of it: the next asking finds nothing to do.
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Keep(Keep::Unchanged)
    );
}

#[test]
fn what_a_withdrawal_spares_the_unit_at_its_next_power_on() {
    let proven_record = buttons(Backend);
    let failed = candidate(TRIAL_BOOTS, knob(Backend));
    // Left in flash, the candidate that failed runs again whenever the unit
    // is powered up, in place of the record that works.
    assert_eq!(
        at_boot(Some(proven_record.clone()), Some(failed), true),
        bound(on_trial(1, knob(Backend)), None)
    );
    // Withdrawn, there is nothing for a power-on to run but the proven one.
    assert_eq!(
        at_boot(Some(proven_record.clone()), None, true),
        bound(proven(proven_record), None)
    );
}

#[test]
fn a_withdrawal_is_decided_wherever_the_offer_is_the_proven_record() {
    for set_aside in [knob(Backend), knob(Local), bare(Backend), buttons(Backend)] {
        // From the backend's row.
        assert_eq!(
            reconcile(
                &bound(proven(buttons(Backend)), Some(set_aside.clone())),
                Image::Confirmed,
                row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
                None
            ),
            Decision::Withdraw,
            "{set_aside:?}"
        );
        // From what was set on the unit, where the backend holds no row or
        // says nothing.
        for answer in [Answer::NoRow, Answer::Unanswered] {
            assert_eq!(
                reconcile(
                    &bound(proven(buttons(Local)), Some(set_aside.clone())),
                    Image::Confirmed,
                    answer,
                    Some(&buttons(Local))
                ),
                Decision::Withdraw,
                "{set_aside:?} {answer:?}"
            );
        }
    }
}

#[test]
fn a_withdrawal_is_a_write_and_is_never_decided_on_an_image_on_trial() {
    // Nothing is written on an image on trial. Confirming it drops a
    // set-aside candidate by a step of its own (**Forget**).
    for state in every_state() {
        for answer in [
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            row(AN_ENCODER_AND_NO_SENSOR),
            row(BARE),
            Answer::NoRow,
            Answer::Unanswered,
        ] {
            for local in every_local() {
                assert_ne!(
                    reconcile(&state, Image::OnTrial, answer, local.as_ref()),
                    Decision::Withdraw,
                    "{state:?} {answer:?} {local:?}"
                );
            }
        }
    }
    assert_eq!(
        reconcile(
            &bound(proven(buttons(Backend)), Some(knob(Backend))),
            Image::OnTrial,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Keep(Keep::Unchanged)
    );
}

#[test]
fn only_a_proven_record_with_a_candidate_set_aside_is_withdrawn_from() {
    for state in every_state() {
        for answer in [
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            row(AN_ENCODER_AND_NO_SENSOR),
            row(BARE),
            Answer::NoRow,
            Answer::Unanswered,
        ] {
            for local in every_local() {
                if reconcile(&state, Image::Confirmed, answer, local.as_ref()) == Decision::Withdraw
                {
                    assert!(state.proven().is_some(), "{state:?}");
                    assert!(state.set_aside.is_some(), "{state:?}");
                }
            }
        }
    }
    // A candidate that is running is not one that was set aside, and a unit
    // bound to nothing has no proven record for the offer to be.
    assert_eq!(
        reconcile(
            &bound(on_trial(1, buttons(Backend)), None),
            Image::Confirmed,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Keep(Keep::Unchanged)
    );
}

#[test]
fn a_withdrawal_comes_before_saying_whose_the_proven_record_is() {
    // Proven, and the candidate record not yet removed when the power went:
    // both hold the one description, and it is the one running. The stale
    // candidate goes first, and the record's new source is for the asking
    // after: of the two, only the candidate can do harm by waiting.
    let state = bound(proven(buttons(Local)), Some(buttons(Local)));
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Withdraw
    );
    assert_eq!(
        reconcile(
            &state.withdrawn(),
            Image::Confirmed,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Adopt(proven(buttons(Backend)))
    );
}

// ---- reconcile: a unit bound to something else ----

#[test]
fn a_different_description_is_staged_for_the_next_boot_with_no_boots_used() {
    // However far the one it replaces has been trusted: a candidate still in
    // its first thirty seconds does not hold up the row that corrects it.
    for standing in every_standing(knob(Backend))
        .into_iter()
        .chain(every_standing(knob(Local)))
        .chain(every_standing(bare(Backend)))
    {
        for set_aside in [None, Some(bare(Local))] {
            let state = bound(standing.clone(), set_aside);
            // Whatever is waiting on the unit: a row is the description.
            for local in every_local() {
                assert_eq!(
                    reconcile(
                        &state,
                        Image::Confirmed,
                        row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
                        local.as_ref()
                    ),
                    Decision::Stage(candidate(0, buttons(Backend))),
                    "{state:?} {local:?}"
                );
            }
        }
    }
}

#[test]
fn a_different_description_is_held_while_the_image_is_on_trial() {
    for standing in every_standing(knob(Backend)) {
        let state = bound(standing, None);
        assert_eq!(
            reconcile(
                &state,
                Image::OnTrial,
                row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
                None
            ),
            Decision::Hold,
            "{state:?}"
        );
        assert_eq!(
            reconcile(&state, Image::OnTrial, Answer::NoRow, Some(&buttons(Local))),
            Decision::Hold,
            "{state:?}"
        );
    }
}

#[test]
fn what_was_held_is_staged_once_the_image_is_confirmed() {
    let state = bound(unstored(knob(Backend)), None);
    let offered = row(TWO_BUTTONS_AND_A_LIGHT_SENSOR);
    assert_eq!(
        reconcile(&state, Image::OnTrial, offered, None),
        Decision::Hold
    );
    assert_eq!(
        reconcile(&state.proved(), Image::Confirmed, offered, None),
        Decision::Stage(candidate(0, buttons(Backend)))
    );
}

#[test]
fn a_bound_unit_is_not_moved_to_what_was_set_aside() {
    for set_aside_from in [Backend, Local] {
        for standing in every_standing(knob(Backend)) {
            let state = bound(standing, Some(buttons(set_aside_from)));
            // On neither kind of image: it is driving from something that
            // works, and a reset to try the other again would not be the
            // firmware's to undo.
            for image in IMAGES {
                assert_eq!(
                    reconcile(&state, image, row(TWO_BUTTONS_AND_A_LIGHT_SENSOR), None),
                    Decision::Keep(Keep::SetAside),
                    "{state:?} {image:?}"
                );
                assert_eq!(
                    reconcile(&state, image, Answer::NoRow, Some(&buttons(Local))),
                    Decision::Keep(Keep::SetAside),
                    "{state:?} {image:?}"
                );
            }
        }
    }
}

// ---- reconcile: whose description it is ----

#[test]
fn a_description_set_on_the_unit_is_used_when_the_backend_says_it_holds_no_row() {
    assert_eq!(
        reconcile(
            &unbound(None),
            Image::OnTrial,
            Answer::NoRow,
            Some(&buttons(Local))
        ),
        Decision::Bind(unstored(buttons(Local)))
    );
    assert_eq!(
        reconcile(
            &unbound(None),
            Image::Confirmed,
            Answer::NoRow,
            Some(&buttons(Local))
        ),
        Decision::Bind(on_trial(1, buttons(Local)))
    );
    for standing in every_standing(knob(Local))
        .into_iter()
        // The row this unit was running from is gone from the table.
        .chain(every_standing(knob(Backend)))
    {
        assert_eq!(
            reconcile(
                &bound(standing.clone(), None),
                Image::Confirmed,
                Answer::NoRow,
                Some(&buttons(Local))
            ),
            Decision::Stage(candidate(0, buttons(Local))),
            "{standing:?}"
        );
    }
}

#[test]
fn the_table_of_what_is_on_offer() {
    // The table in the module docs, a row to a line. The unit is unbound or
    // bound to `bare`, which nothing below offers, so what is on offer is
    // bound or staged and can be read off the decision; "nothing on offer"
    // is a `Keep` that says why.
    #[derive(Debug, Clone, Copy)]
    enum Says {
        Row,
        BadRow,
        NoRow,
        Nothing,
    }
    #[derive(Debug, Clone, Copy)]
    enum BoundTo {
        Unbound,
        SetOnUnit,
        FromBackend,
    }
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Offer {
        TheRow,
        WhatWasSet,
        Nothing(Keep),
    }
    use BoundTo::{FromBackend, SetOnUnit, Unbound};
    use Offer::{TheRow, WhatWasSet};

    const WAITING: bool = true;
    const NONE: bool = false;
    let unreadable = Keep::Unusable(Unusable::Unreadable(ReadError::Malformed));

    #[rustfmt::skip]
    let table: [(Says, BoundTo, bool, Offer); 24] = [
        // A row the unit can run is the description, whatever else there is.
        (Says::Row,     Unbound,     NONE,    TheRow),
        (Says::Row,     Unbound,     WAITING, TheRow),
        (Says::Row,     SetOnUnit,   NONE,    TheRow),
        (Says::Row,     SetOnUnit,   WAITING, TheRow),
        (Says::Row,     FromBackend, NONE,    TheRow),
        (Says::Row,     FromBackend, WAITING, TheRow),

        // A row it cannot run is still the backend speaking: nothing set on
        // the unit is used in its place.
        (Says::BadRow,  Unbound,     NONE,    Offer::Nothing(unreadable)),
        (Says::BadRow,  Unbound,     WAITING, Offer::Nothing(unreadable)),
        (Says::BadRow,  SetOnUnit,   NONE,    Offer::Nothing(unreadable)),
        (Says::BadRow,  SetOnUnit,   WAITING, Offer::Nothing(unreadable)),
        (Says::BadRow,  FromBackend, NONE,    Offer::Nothing(unreadable)),
        (Says::BadRow,  FromBackend, WAITING, Offer::Nothing(unreadable)),

        // The backend's word that it holds no row lets in what was set on
        // the unit, over anything.
        (Says::NoRow,   Unbound,     NONE,    Offer::Nothing(Keep::NoRow)),
        (Says::NoRow,   Unbound,     WAITING, WhatWasSet),
        (Says::NoRow,   SetOnUnit,   NONE,    Offer::Nothing(Keep::NoRow)),
        (Says::NoRow,   SetOnUnit,   WAITING, WhatWasSet),
        (Says::NoRow,   FromBackend, NONE,    Offer::Nothing(Keep::NoRow)),
        (Says::NoRow,   FromBackend, WAITING, WhatWasSet),

        // Its silence lets it in too, except over a record the backend gave.
        (Says::Nothing, Unbound,     NONE,    Offer::Nothing(Keep::Unanswered)),
        (Says::Nothing, Unbound,     WAITING, WhatWasSet),
        (Says::Nothing, SetOnUnit,   NONE,    Offer::Nothing(Keep::Unanswered)),
        (Says::Nothing, SetOnUnit,   WAITING, WhatWasSet),
        (Says::Nothing, FromBackend, NONE,    Offer::Nothing(Keep::Unanswered)),
        (Says::Nothing, FromBackend, WAITING, Offer::Nothing(Keep::Unanswered)),
    ];

    for (says, bound_to, waiting, offer) in table {
        let state = match bound_to {
            Unbound => unbound(None),
            SetOnUnit => bound(proven(bare(Local)), None),
            FromBackend => bound(proven(bare(Backend)), None),
        };
        let answer = match says {
            Says::Row => row(AN_ENCODER_AND_NO_SENSOR),
            Says::BadRow => row("<html>"),
            Says::NoRow => Answer::NoRow,
            Says::Nothing => Answer::Unanswered,
        };
        let local = waiting.then(|| buttons(Local));

        let found = match reconcile(&state, Image::Confirmed, answer, local.as_ref()) {
            Decision::Bind(taken) => taken.record().clone(),
            Decision::Stage(staged) => staged.record,
            Decision::Keep(why) => {
                assert_eq!(
                    Offer::Nothing(why),
                    offer,
                    "{says:?} {bound_to:?} {waiting}"
                );
                continue;
            }
            other => panic!("{says:?} {bound_to:?} {waiting}: {other:?}"),
        };
        let expected = match offer {
            TheRow => knob(Backend),
            WhatWasSet => buttons(Local),
            Offer::Nothing(why) => {
                panic!("{says:?} {bound_to:?} {waiting}: {found:?} is on offer, not {why:?}")
            }
        };
        assert_eq!(found, expected, "{says:?} {bound_to:?} {waiting}");
    }
}

#[test]
fn on_silence_an_unbound_unit_takes_what_was_set_on_it_exactly_as_on_a_404() {
    for set_aside in [None, Some(knob(Local)), Some(buttons(Backend))] {
        let state = unbound(set_aside.clone());
        for local in [buttons(Local), knob(Local), bare(Local)] {
            for image in IMAGES {
                assert_eq!(
                    reconcile(&state, image, Answer::Unanswered, Some(&local)),
                    reconcile(&state, image, Answer::NoRow, Some(&local)),
                    "{set_aside:?} {local:?} {image:?}"
                );
            }
            // Which is by the rules for any description an unbound unit is
            // offered: from memory under an image on trial, and as a counted
            // candidate under confirmed firmware, unless that firmware set
            // it aside.
            assert_eq!(
                reconcile(&state, Image::OnTrial, Answer::Unanswered, Some(&local)),
                Decision::Bind(unstored(local.clone())),
                "{set_aside:?} {local:?}"
            );
            let was_set_aside =
                set_aside.as_ref().map(Record::description) == Some(local.description());
            assert_eq!(
                reconcile(&state, Image::Confirmed, Answer::Unanswered, Some(&local)),
                if was_set_aside {
                    Decision::Keep(Keep::SetAside)
                } else {
                    Decision::Bind(on_trial(1, local.clone()))
                },
                "{set_aside:?} {local:?}"
            );
        }
    }
}

#[test]
fn on_silence_a_unit_bound_to_what_was_set_on_it_takes_a_newer_one_exactly_as_on_a_404() {
    // A board with no backend has to be able to have its description put
    // right, and that is a second description set where the first one was.
    for standing in every_standing(knob(Local)) {
        let state = bound(standing.clone(), None);
        for local in [buttons(Local), knob(Local), bare(Local)] {
            for image in IMAGES {
                assert_eq!(
                    reconcile(&state, image, Answer::Unanswered, Some(&local)),
                    reconcile(&state, image, Answer::NoRow, Some(&local)),
                    "{standing:?} {local:?} {image:?}"
                );
            }
        }
        assert_eq!(
            reconcile(
                &state,
                Image::Confirmed,
                Answer::Unanswered,
                Some(&buttons(Local))
            ),
            Decision::Stage(candidate(0, buttons(Local))),
            "{standing:?}"
        );
        assert_eq!(
            reconcile(
                &state,
                Image::OnTrial,
                Answer::Unanswered,
                Some(&buttons(Local))
            ),
            Decision::Hold,
            "{standing:?}"
        );
        // The one it is already bound to, still held by the firmware: no
        // change, on either kind of image.
        for image in IMAGES {
            assert_eq!(
                reconcile(&state, image, Answer::Unanswered, Some(&knob(Local))),
                Decision::Keep(Keep::Unchanged),
                "{standing:?} {image:?}"
            );
        }
    }
}

#[test]
fn on_silence_a_unit_bound_to_a_record_from_the_backend_is_not_moved() {
    // However far that record has been trusted, whatever is waiting, the
    // same wiring included: silence is not the backend saying anything.
    for standing in every_standing(buttons(Backend)) {
        for set_aside in [None, Some(knob(Local))] {
            let state = bound(standing.clone(), set_aside);
            for local in [buttons(Local), knob(Local), bare(Local)] {
                for image in IMAGES {
                    assert_eq!(
                        reconcile(&state, image, Answer::Unanswered, Some(&local)),
                        Decision::Keep(Keep::Unanswered),
                        "{state:?} {local:?} {image:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_record_from_the_backend_gives_way_to_what_was_set_on_the_unit_only_on_a_404() {
    let state = bound(proven(buttons(Backend)), None);

    // Another wiring: staged on the backend's word that the row is gone, and
    // left waiting on its silence.
    assert_eq!(
        reconcile(&state, Image::Confirmed, Answer::NoRow, Some(&knob(Local))),
        Decision::Stage(candidate(0, knob(Local)))
    );
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            Answer::Unanswered,
            Some(&knob(Local))
        ),
        Decision::Keep(Keep::Unanswered)
    );

    // The same wiring: the unit's own on a 404, and still the backend's on
    // silence.
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            Answer::NoRow,
            Some(&buttons(Local))
        ),
        Decision::Adopt(proven(buttons(Local)))
    );
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            Answer::Unanswered,
            Some(&buttons(Local))
        ),
        Decision::Keep(Keep::Unanswered)
    );
}

#[test]
fn one_failed_fetch_does_not_move_a_unit_off_its_row_and_back() {
    // The sequence that would cost two resets, and a panel on the wrong pins
    // between them, if silence let a local description in: the unit runs its
    // row, a description is set on it, one fetch fails, the next is answered
    // with the row it has had all along.
    for standing in every_standing(buttons(Backend)) {
        for image in IMAGES {
            let state = bound(standing.clone(), None);
            let set_on_the_unit = knob(Local);

            let fetches = [
                Answer::Unanswered,
                row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
                // And for as long as it goes on like that.
                Answer::Unanswered,
                Answer::Unanswered,
                row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            ];
            let decisions: Vec<Decision> = fetches
                .iter()
                .map(|answer| reconcile(&state, image, *answer, Some(&set_on_the_unit)))
                .collect();

            assert_eq!(
                decisions,
                [
                    Decision::Keep(Keep::Unanswered),
                    Decision::Keep(Keep::Unchanged),
                    Decision::Keep(Keep::Unanswered),
                    Decision::Keep(Keep::Unanswered),
                    Decision::Keep(Keep::Unchanged),
                ],
                "{standing:?} {image:?}"
            );
            // Zero resets, zero writes: every one of them changed nothing,
            // so the state the next fetch met was the same one.
        }
    }
}

#[test]
fn what_was_set_on_the_unit_reaches_flash_only_by_being_taken() {
    let set_on_the_unit = knob(Local);

    // Waiting: nothing is decided, so nothing is written. A reset here
    // leaves no trace of it, and it has to be set again.
    let on_its_row = bound(proven(buttons(Backend)), None);
    assert_eq!(
        reconcile(
            &on_its_row,
            Image::Confirmed,
            Answer::Unanswered,
            Some(&set_on_the_unit)
        ),
        Decision::Keep(Keep::Unanswered)
    );

    // Taken under confirmed firmware: it is the candidate record before a
    // pin moves, and the next boot finds it there with nothing set anew.
    let Decision::Bind(Bound::Candidate(written)) = reconcile(
        &unbound(None),
        Image::Confirmed,
        Answer::Unanswered,
        Some(&set_on_the_unit),
    ) else {
        panic!("an unbound unit takes what was set on it");
    };
    let read_back = Candidate::from_bytes(&stored_candidate(&written)).unwrap();
    assert_eq!(
        at_boot(None, Some(read_back), false),
        bound(on_trial(2, knob(Local)), None)
    );

    // Taken under an image on trial: bound from memory, and stored only once
    // that image is confirmed. If the image is rolled back first, the
    // firmware that returns finds flash as it left it, without this.
    let taken = reconcile(
        &unbound(None),
        Image::OnTrial,
        Answer::Unanswered,
        Some(&set_on_the_unit),
    );
    assert_eq!(taken, Decision::Bind(unstored(knob(Local))));
    let state = unbound(None).bind(unstored(knob(Local)));
    assert_eq!(earned(&state, Image::OnTrial, Some(5), 3_600), None);
    assert_eq!(
        earned(&state, Image::Confirmed, Some(5), 35),
        Some(&knob(Local))
    );
}

#[test]
fn a_description_set_on_the_unit_loses_to_a_row() {
    // Unbound, a local description waiting, and the backend answers with a
    // row: the row is taken and the local one is not looked at.
    assert_eq!(
        reconcile(
            &unbound(None),
            Image::Confirmed,
            row(AN_ENCODER_AND_NO_SENSOR),
            Some(&buttons(Local))
        ),
        Decision::Bind(on_trial(1, knob(Backend)))
    );
    // Bound to the row, with a different local description waiting: nothing
    // to do, and the local one stays unused.
    assert_eq!(
        reconcile(
            &bound(proven(knob(Backend)), None),
            Image::Confirmed,
            row(AN_ENCODER_AND_NO_SENSOR),
            Some(&buttons(Local))
        ),
        Decision::Keep(Keep::Unchanged)
    );
    // Bound to what was set on the unit, and a row appears: the row replaces
    // it.
    assert_eq!(
        reconcile(
            &bound(proven(buttons(Local)), None),
            Image::Confirmed,
            row(AN_ENCODER_AND_NO_SENSOR),
            None
        ),
        Decision::Stage(candidate(0, knob(Backend)))
    );
}

#[test]
fn what_is_used_in_a_rows_absence_is_the_units_own_whatever_the_record_handed_in_says() {
    // A caller that kept the document it was sent as a backend record does
    // not get it stored as the backend's.
    assert_eq!(
        reconcile(
            &unbound(None),
            Image::Confirmed,
            Answer::NoRow,
            Some(&buttons(Backend))
        ),
        Decision::Bind(on_trial(1, buttons(Local)))
    );
}

// ---- the state after a decision ----

#[test]
fn binding_as_a_candidate_takes_the_place_of_what_was_set_aside() {
    // There is one candidate record. Writing this one overwrote the other.
    assert_eq!(
        unbound(Some(knob(Local))).bind(on_trial(1, buttons(Backend))),
        bound(on_trial(1, buttons(Backend)), None)
    );
}

#[test]
fn binding_from_memory_or_adopting_a_proven_record_leaves_what_was_set_aside_in_flash() {
    assert_eq!(
        unbound(Some(knob(Local))).bind(unstored(buttons(Backend))),
        bound(unstored(buttons(Backend)), Some(knob(Local)))
    );
    assert_eq!(
        bound(proven(buttons(Local)), Some(knob(Local))).bind(proven(buttons(Backend))),
        bound(proven(buttons(Backend)), Some(knob(Local)))
    );
}

#[test]
fn proving_makes_what_a_unit_is_bound_to_the_proven_record_and_clears_the_candidate() {
    for standing in every_standing(knob(Local)) {
        for set_aside in [None, Some(buttons(Backend))] {
            assert_eq!(
                bound(standing.clone(), set_aside).proved(),
                bound(proven(knob(Local)), None),
                "{standing:?}"
            );
        }
    }
    assert_eq!(unbound(None).proved(), unbound(None));
}

// ---- when a description is proven ----

#[test]
fn the_proving_table() {
    assert_eq!(PROVING_SECONDS, 30);

    // (how the unit is bound, image, when its hardware started, uptime now)
    // -> whether what it is bound to is stored as proven now.
    #[derive(Debug, Clone, Copy)]
    enum As {
        Nothing,
        Proven,
        Candidate,
        Unstored,
    }
    use As::{Candidate, Nothing, Proven, Unstored};
    use Image::{Confirmed, OnTrial};

    const STORE: bool = true;
    const NO: bool = false;

    #[rustfmt::skip]
    let table: [(As, Image, Option<u32>, u32, bool); 30] = [
        // A candidate under confirmed firmware: thirty seconds after its
        // hardware started, and not a second before.
        (Candidate, Confirmed, Some(0),   0,   NO),
        (Candidate, Confirmed, Some(0),   29,  NO),
        (Candidate, Confirmed, Some(0),   30,  STORE),
        (Candidate, Confirmed, Some(0),   31,  STORE),
        (Candidate, Confirmed, Some(47),  76,  NO),
        (Candidate, Confirmed, Some(47),  77,  STORE),
        (Candidate, Confirmed, Some(47),  3600, STORE),
        // What a trial image was bound to, once that image is confirmed.
        (Unstored,  Confirmed, Some(12),  41,  NO),
        (Unstored,  Confirmed, Some(12),  42,  STORE),
        (Unstored,  Confirmed, Some(12),  600, STORE),

        // Nothing is stored under an image on trial, however long it runs.
        (Candidate, OnTrial,   Some(0),   30,  NO),
        (Candidate, OnTrial,   Some(0),   3600, NO),
        (Unstored,  OnTrial,   Some(12),  42,  NO),
        (Unstored,  OnTrial,   Some(12),  3600, NO),

        // Hardware that never started proves nothing.
        (Candidate, Confirmed, None,      30,  NO),
        (Candidate, Confirmed, None,      3600, NO),
        (Unstored,  Confirmed, None,      3600, NO),
        (Candidate, OnTrial,   None,      3600, NO),
        (Unstored,  OnTrial,   None,      3600, NO),

        // A clock read before the start it is compared with is no time at
        // all, not a very long one.
        (Candidate, Confirmed, Some(50),  40,  NO),
        (Unstored,  Confirmed, Some(50),  0,   NO),

        // The proven record is already stored.
        (Proven,    Confirmed, Some(0),   30,  NO),
        (Proven,    Confirmed, Some(0),   3600, NO),
        (Proven,    OnTrial,   Some(0),   3600, NO),
        (Proven,    Confirmed, None,      3600, NO),

        // An unbound unit has nothing to store.
        (Nothing,   Confirmed, None,      3600, NO),
        (Nothing,   OnTrial,   None,      3600, NO),
        (Nothing,   Confirmed, Some(0),   3600, NO),
        (Nothing,   OnTrial,   Some(0),   3600, NO),
        (Nothing,   Confirmed, Some(0),   0,   NO),
    ];

    for (bound_as, image, bound_at_s, uptime_s, store) in table {
        let state = match bound_as {
            Nothing => unbound(Some(buttons(Backend))),
            Proven => bound(proven(knob(Local)), None),
            Candidate => bound(on_trial(1, knob(Local)), None),
            Unstored => bound(unstored(knob(Local)), Some(buttons(Backend))),
        };
        let expected = if store { Some(knob(Local)) } else { None };
        assert_eq!(
            earned(&state, image, bound_at_s, uptime_s),
            expected.as_ref(),
            "{bound_as:?} {image:?} started {bound_at_s:?} now {uptime_s}"
        );
    }
}

// ---- a firmware image on trial ----

#[test]
fn the_image_trial_table() {
    assert_eq!(PROVING_SECONDS, 30);
    assert_eq!(UNBOUND_DEADLINE_SECONDS, 300);

    use Verdict::{Clear, Revert, Wait};

    // (when a display started being driven, uptime now) -> the verdict on a
    // trial image
    #[rustfmt::skip]
    let table: [(Option<u32>, u32, Verdict); 24] = [
        // No display driven: five minutes to start one, then given up on.
        (None,      0,    Wait),
        (None,      30,   Wait),
        (None,      120,  Wait),
        (None,      299,  Wait),
        (None,      300,  Revert),
        (None,      301,  Revert),
        (None,      3600, Revert),

        // Started as the unit did, from a record in flash: clear at thirty.
        (Some(0),   0,    Wait),
        (Some(0),   29,   Wait),
        (Some(0),   30,   Clear),
        (Some(0),   31,   Clear),
        (Some(0),   3600, Clear),

        // Started once the backend answered.
        (Some(12),  12,   Wait),
        (Some(12),  41,   Wait),
        (Some(12),  42,   Clear),

        // Started just inside the five minutes: its thirty seconds run on
        // past the deadline, and it is not reverted for having been late.
        (Some(299), 299,  Wait),
        (Some(299), 300,  Wait),
        (Some(299), 328,  Wait),
        (Some(299), 329,  Clear),
        (Some(270), 299,  Wait),
        (Some(270), 300,  Clear),

        // A clock read before the start it is compared with.
        (Some(50),  40,   Wait),
        (Some(400), 300,  Wait),
        (Some(400), 430,  Clear),
    ];

    for (display_since_s, uptime_s, verdict) in table {
        let driving = display_since_s.map(|since_s| Driving {
            since_s,
            display: true,
        });
        assert_eq!(
            image_trial(Image::OnTrial, driving, uptime_s),
            verdict,
            "display since {display_since_s:?} now {uptime_s}"
        );
        // Firmware the bootloader will keep is never judged: there is
        // nothing to confirm, and nothing a reset would bring back.
        assert_eq!(
            image_trial(Image::Confirmed, driving, uptime_s),
            Clear,
            "display since {display_since_s:?} now {uptime_s}"
        );
    }
}

/// What a trial is cleared by is a panel that is lit. Hardware that started
/// from a description with no display in it is, to the image's trial, a unit
/// that is driving nothing: it never clears one, however long it runs, and
/// the image is given up at the deadline as if nothing had been found.
#[test]
fn hardware_with_no_display_never_clears_a_trial() {
    for since_s in [0, 12, 270, 299, 400] {
        let driving = Some(Driving {
            since_s,
            display: false,
        });
        for uptime_s in (0..3_700).chain([86_400, u32::MAX]) {
            let expected = if uptime_s < UNBOUND_DEADLINE_SECONDS {
                Verdict::Wait
            } else {
                Verdict::Revert
            };
            assert_eq!(
                image_trial(Image::OnTrial, driving, uptime_s),
                expected,
                "started {since_s} now {uptime_s}"
            );
            // And it is judged exactly as hardware that never started.
            assert_eq!(
                image_trial(Image::OnTrial, driving, uptime_s),
                image_trial(Image::OnTrial, None, uptime_s),
            );
            // Confirmed firmware is not judged, on this unit or any other.
            assert_eq!(
                image_trial(Image::Confirmed, driving, uptime_s),
                Verdict::Clear
            );
        }
    }
}

#[test]
fn whether_a_display_is_driven_is_read_from_the_description_and_nothing_else() {
    // The two wirings that exist have one.
    for record in [buttons(Backend), knob(Local)] {
        assert_eq!(
            Driving::of(&record, 14),
            Driving {
                since_s: 14,
                display: true
            }
        );
    }
    // A description with nothing wired, and one with everything but.
    assert!(!Driving::of(&bare(Backend), 14).display);
    let no_display = Record::read(
        Backend,
        br#"{"v":1,"i2c":[{"sda":0,"scl":1}],"display":null,
            "light_sensor":{"type":"veml7700","i2c":0},
            "controls":{"type":"buttons","a":10,"b":22},"panel_power":null}"#,
    )
    .unwrap();
    assert!(!Driving::of(&no_display, 14).display);

    // Bound to it by an image on trial, started without error, and run for
    // an hour: never clear, and given up at five minutes.
    let state = unbound(None).bind(unstored(no_display.clone()));
    let driving = state.record().map(|record| Driving::of(record, 14));
    assert_eq!(image_trial(Image::OnTrial, driving, 44), Verdict::Wait);
    assert_eq!(image_trial(Image::OnTrial, driving, 299), Verdict::Wait);
    assert_eq!(image_trial(Image::OnTrial, driving, 300), Verdict::Revert);
    assert_eq!(image_trial(Image::OnTrial, driving, 3_600), Verdict::Revert);

    // Under firmware the bootloader will keep, the same description is run
    // and proven like any other: a unit may have no panel.
    let state = unbound(None).bind(on_trial(1, no_display.clone()));
    assert_eq!(
        earned(&state, Image::Confirmed, Some(14), 44),
        Some(&no_display)
    );
}

#[test]
fn an_image_is_cleared_at_the_second_its_description_can_be_stored() {
    // The two rules are one clock. A trial image that is confirmed the
    // moment it is clear finds its description ready to store, and one that
    // is not yet clear would not have had it stored either.
    let state = bound(unstored(buttons(Backend)), None);
    for bound_at_s in [0, 12, 299] {
        let driving = state.record().map(|record| Driving::of(record, bound_at_s));
        for uptime_s in 0..400 {
            let clear = image_trial(Image::OnTrial, driving, uptime_s) == Verdict::Clear;
            let storable = earned(&state, Image::Confirmed, Some(bound_at_s), uptime_s).is_some();
            assert_eq!(clear, storable, "started {bound_at_s} now {uptime_s}");
        }
    }
}

// ---- the stories ----

#[test]
fn a_unit_in_the_field_crosses_over_inside_its_updates_trial() {
    // Old firmware, pins compiled in, installs the new image. Nothing about
    // descriptions is in its flash.
    let mut state = at_boot(None, None, false);
    assert_eq!(state, unbound(None));

    // The network is not up yet: nothing is known, nothing is done.
    assert_eq!(
        reconcile(&state, Image::OnTrial, Answer::Unanswered, None),
        Decision::Keep(Keep::Unanswered)
    );
    assert_eq!(image_trial(Image::OnTrial, None, 8), Verdict::Wait);

    // At 14 s the backend answers with the unit's row. It is bound without a
    // reset and without a write.
    let Decision::Bind(taken) = reconcile(
        &state,
        Image::OnTrial,
        row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
        None,
    ) else {
        panic!("an unbound unit takes its row");
    };
    assert_eq!(taken, unstored(buttons(Backend)));
    state = state.bind(taken);
    let bound_at_s = Some(14);
    // The row has a panel in it, and the panel is what the trial watches.
    let driving = state.record().map(|record| Driving::of(record, 14));

    // The row is asked for again while the trial runs: nothing to do.
    assert_eq!(
        reconcile(
            &state,
            Image::OnTrial,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Keep(Keep::Unchanged)
    );

    // The image may not be confirmed until 44 s, and nothing is stored
    // before it is.
    assert_eq!(image_trial(Image::OnTrial, driving, 43), Verdict::Wait);
    assert_eq!(image_trial(Image::OnTrial, driving, 44), Verdict::Clear);
    assert_eq!(earned(&state, Image::OnTrial, bound_at_s, 44), None);

    // Confirmed at 44 s. Now the description is stored, as the proven record.
    let to_store = earned(&state, Image::Confirmed, bound_at_s, 44)
        .expect("what a confirmed trial ran on is stored")
        .clone();
    assert_eq!(
        stored(&to_store),
        format!("B{TWO_BUTTONS_AND_A_LIGHT_SENSOR}").into_bytes()
    );
    state = state.proved();
    assert_eq!(state, bound(proven(buttons(Backend)), None));
    assert_eq!(earned(&state, Image::Confirmed, bound_at_s, 45), None);

    // Every boot after that starts from flash, with the panel on before the
    // network is.
    let in_flash = Record::from_bytes(&stored(&to_store)).unwrap();
    assert_eq!(
        at_boot(Some(in_flash), None, false),
        bound(proven(buttons(Backend)), None)
    );
}

#[test]
fn a_unit_in_the_field_that_finds_no_description_goes_back_to_its_old_firmware() {
    let state = at_boot(None, None, false);
    for uptime_s in (0..UNBOUND_DEADLINE_SECONDS).step_by(20) {
        // No network, the backend down, or a row this firmware refuses: in
        // every case nothing is bound and nothing is written.
        for answer in [Answer::Unanswered, Answer::NoRow, row("<html>")] {
            assert!(
                matches!(
                    reconcile(&state, Image::OnTrial, answer, None),
                    Decision::Keep(_)
                ),
                "{answer:?}"
            );
        }
        assert_eq!(
            image_trial(Image::OnTrial, None, uptime_s),
            Verdict::Wait,
            "{uptime_s}"
        );
    }
    assert_eq!(
        image_trial(Image::OnTrial, None, UNBOUND_DEADLINE_SECONDS),
        Verdict::Revert
    );
}

#[test]
fn a_new_board_on_confirmed_firmware_waits_for_its_row_and_then_proves_it() {
    // Flashed over USB: the firmware is confirmed, and there is no row yet.
    let mut state = at_boot(None, None, true);
    assert_eq!(
        reconcile(&state, Image::Confirmed, Answer::NoRow, None),
        Decision::Keep(Keep::NoRow)
    );
    // It is never reset for being unbound: it has to stay up to be given a
    // row.
    assert_eq!(image_trial(Image::Confirmed, None, 86_400), Verdict::Clear);

    // The row is added. The unit writes it as a candidate, already counted,
    // and binds.
    let Decision::Bind(taken) = reconcile(
        &state,
        Image::Confirmed,
        row(AN_ENCODER_AND_NO_SENSOR),
        None,
    ) else {
        panic!("an unbound unit takes its row");
    };
    assert_eq!(taken, on_trial(1, knob(Backend)));
    state = state.bind(taken);

    // Thirty seconds of driving from it, and it is the proven record.
    let bound_at_s = Some(1_000);
    assert_eq!(earned(&state, Image::Confirmed, bound_at_s, 1_029), None);
    assert_eq!(
        earned(&state, Image::Confirmed, bound_at_s, 1_030),
        Some(&knob(Backend))
    );
    state = state.proved();
    assert_eq!(state, bound(proven(knob(Backend)), None));

    // The row is corrected. That is a different wiring, so it is staged and
    // the unit resets into it.
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Stage(candidate(0, buttons(Backend)))
    );
}

#[test]
fn a_description_that_takes_the_firmware_down_is_set_aside_until_something_changes() {
    // Bound without a reset, on confirmed firmware, and it crashes.
    let Decision::Bind(Bound::Candidate(first)) = reconcile(
        &unbound(None),
        Image::Confirmed,
        row(AN_ENCODER_AND_NO_SENSOR),
        None,
    ) else {
        panic!("an unbound unit takes its row");
    };
    let Some(Bound::Candidate(second)) = at_boot(None, Some(first), false).bound else {
        panic!("one more boot");
    };
    // And again. The third boot leaves it alone: unbound, and alive.
    let state = at_boot(None, Some(second.clone()), false);
    assert_eq!(state, unbound(Some(knob(Backend))));

    // The backend still offers it. The firmware that it took down twice does
    // not take it up again, however often it asks.
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            row(AN_ENCODER_AND_NO_SENSOR),
            None
        ),
        Decision::Keep(Keep::SetAside)
    );

    // Three things do. A changed row:
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Bind(on_trial(1, buttons(Backend)))
    );
    // Pulling the plug:
    assert_eq!(
        at_boot(None, Some(second.clone()), true),
        bound(on_trial(1, knob(Backend)), None)
    );
    // And new firmware, which is bound to it from memory inside its own
    // trial. If it holds, the image is confirmed, the description is stored
    // as proven, and the candidate that was set aside is gone.
    let on_new_firmware = at_boot(None, Some(second), false);
    let Decision::Bind(taken) = reconcile(
        &on_new_firmware,
        Image::OnTrial,
        row(AN_ENCODER_AND_NO_SENSOR),
        None,
    ) else {
        panic!("an image on trial tries what older firmware set aside");
    };
    let on_new_firmware = on_new_firmware.bind(taken);
    assert_eq!(
        on_new_firmware,
        bound(unstored(knob(Backend)), Some(knob(Backend)))
    );
    assert_eq!(
        earned(&on_new_firmware, Image::Confirmed, Some(9), 39),
        Some(&knob(Backend))
    );
    assert_eq!(on_new_firmware.proved(), bound(proven(knob(Backend)), None));
}

#[test]
fn a_board_with_no_backend_at_all_is_described_on_the_spot_and_put_right_the_same_way() {
    // Built by somebody else, on a network that never reaches the backend:
    // every fetch goes unanswered, from the first to the last.
    let silence = Answer::Unanswered;
    let mut state = at_boot(None, None, true);
    assert_eq!(
        reconcile(&state, Image::Confirmed, silence, None),
        Decision::Keep(Keep::Unanswered)
    );

    // A description is set through the unit's own API. It is written as a
    // candidate, already counted, and the unit binds to it without a reset.
    let set_on_the_unit = knob(Local);
    let Decision::Bind(taken) =
        reconcile(&state, Image::Confirmed, silence, Some(&set_on_the_unit))
    else {
        panic!("an unbound unit takes what was set on it");
    };
    assert_eq!(taken, on_trial(1, knob(Local)));
    state = state.bind(taken);

    // Thirty seconds of driving from it, and it is the proven record, stored
    // as the unit's own.
    let to_store = earned(&state, Image::Confirmed, Some(200), 230)
        .expect("thirty seconds on confirmed firmware")
        .clone();
    assert_eq!(
        stored(&to_store),
        format!("L{AN_ENCODER_AND_NO_SENSOR}").into_bytes()
    );
    state = state.proved();

    // The firmware still holds what was set, and the backend is still
    // silent: nothing more to do.
    assert_eq!(
        reconcile(&state, Image::Confirmed, silence, Some(&set_on_the_unit)),
        Decision::Keep(Keep::Unchanged)
    );

    // It was wrong. A second description is set, and replaces the first: a
    // candidate for the next boot, and a reset.
    let put_right = buttons(Local);
    let Decision::Stage(staged) = reconcile(&state, Image::Confirmed, silence, Some(&put_right))
    else {
        panic!("a second description set on the unit replaces the first");
    };
    assert_eq!(staged, candidate(0, buttons(Local)));

    // After the reset nothing is held in memory any more, and nothing needs
    // to be: the candidate is in flash, and is proven like the first.
    state = at_boot(Some(to_store), Some(staged), false);
    assert_eq!(state, bound(on_trial(1, buttons(Local)), None));
    assert_eq!(
        reconcile(&state, Image::Confirmed, silence, None),
        Decision::Keep(Keep::Unanswered)
    );
    assert_eq!(
        earned(&state, Image::Confirmed, Some(1), 31),
        Some(&buttons(Local))
    );
    state = state.proved();

    // One day the backend is within reach, and holds a row for the unit.
    // The row is its description from then on: adopted if it is the wiring
    // the unit already runs, staged if it is another.
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Adopt(proven(buttons(Backend)))
    );
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            row(AN_ENCODER_AND_NO_SENSOR),
            None
        ),
        Decision::Stage(candidate(0, knob(Backend)))
    );
}

#[test]
fn hardware_that_does_not_start_is_not_tried_again_and_is_never_proven() {
    // The firmware took the description up and could not hand over a pin.
    // The unit stays committed to it for this boot, with no start time.
    let state = unbound(None).bind(unstored(buttons(Backend)));
    // The backend's row is what it is already committed to: nothing to do,
    // and so no second attempt.
    assert_eq!(
        reconcile(
            &state,
            Image::OnTrial,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Keep(Keep::Unchanged)
    );
    // With no start time the image is never cleared, and is reverted at five
    // minutes like any other that is driving nothing.
    assert_eq!(image_trial(Image::OnTrial, None, 299), Verdict::Wait);
    assert_eq!(image_trial(Image::OnTrial, None, 300), Verdict::Revert);

    // On confirmed firmware the candidate was written and counted, is never
    // proven, and uses its second boot the next time the unit starts.
    let state = unbound(None).bind(on_trial(1, buttons(Backend)));
    assert_eq!(earned(&state, Image::Confirmed, None, 86_400), None);
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            row(TWO_BUTTONS_AND_A_LIGHT_SENSOR),
            None
        ),
        Decision::Keep(Keep::Unchanged)
    );
    // A corrected row is still a different description, and gets its reset.
    assert_eq!(
        reconcile(
            &state,
            Image::Confirmed,
            row(AN_ENCODER_AND_NO_SENSOR),
            None
        ),
        Decision::Stage(candidate(0, knob(Backend)))
    );
}

// ---- how often to ask ----

#[test]
fn an_unbound_unit_asks_every_twenty_seconds_while_a_trial_could_still_be_running() {
    for uptime_s in [0, 1, 19, 20, 150, UNBOUND_DEADLINE_SECONDS - 1] {
        assert_eq!(ask_again_seconds(false, uptime_s), 20, "{uptime_s} s");
    }
    // Enough askings inside the time a trial image is given that losing a
    // few of them to a backend mid-deploy does not lose the trial.
    const { assert!(UNBOUND_DEADLINE_SECONDS / ASK_UNBOUND_YOUNG_SECONDS >= 10) };
}

#[test]
fn an_unbound_unit_goes_on_asking_every_minute_for_as_long_as_it_is_up() {
    for uptime_s in [
        UNBOUND_DEADLINE_SECONDS,
        UNBOUND_DEADLINE_SECONDS + 1,
        3_600,
        u32::MAX,
    ] {
        assert_eq!(ask_again_seconds(false, uptime_s), 60, "{uptime_s} s");
    }
    assert_eq!(ASK_UNBOUND_SECONDS, 60);
}

#[test]
fn a_bound_unit_asks_hourly_however_long_it_has_been_up() {
    for uptime_s in [0, 5, UNBOUND_DEADLINE_SECONDS, 86_400, u32::MAX] {
        assert_eq!(ask_again_seconds(true, uptime_s), 3_600, "{uptime_s} s");
    }
    assert_eq!(ASK_BOUND_SECONDS, 3_600);
}

// ---- the words in a log ----

#[test]
fn every_outcome_that_is_logged_says_what_happened() {
    assert_eq!(
        Keep::NoRow.to_string(),
        "the backend holds no hardware description for this unit"
    );
    assert_eq!(
        Keep::Unusable(Unusable::Unreadable(ReadError::Version { found: 2 })).to_string(),
        "the backend's hardware description is refused: hardware description is version 2; \
         this firmware reads version 1"
    );
    assert_eq!(
        Keep::Unusable(Unusable::Invalid(Invalid::NotOnHeader {
            field: Field::ControlsA,
            pin: 23
        }))
        .to_string(),
        "the backend's hardware description is refused: controls.a claims GP23, which is not \
         on the Pico 2 W's headers"
    );
    assert_eq!(
        StoredError::Source { tag: 0xFF }.to_string(),
        "stored hardware record has source byte 0xff"
    );
    assert_eq!(
        StoredError::Description(Unusable::Unreadable(ReadError::Malformed)).to_string(),
        "stored hardware record does not hold a usable description: not a version 1 hardware \
         description"
    );
    for (text, said) in [
        (Keep::Unchanged.to_string(), "unchanged"),
        (Keep::Unanswered.to_string(), "did not answer"),
        (Keep::SetAside.to_string(), "set aside"),
        (StoredError::Empty.to_string(), "empty"),
    ] {
        assert!(text.contains(said), "{text:?} does not say {said:?}");
    }
}
