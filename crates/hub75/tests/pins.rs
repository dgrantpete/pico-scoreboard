//! `Pins::from_list`: the text form bench builds take a board's wiring in.

use hub75::driver::Pins;

fn fields(pins: Pins) -> [u8; 4] {
    [
        pins.data_base,
        pins.clock_base,
        pins.output_enable,
        pins.address_base,
    ]
}

#[test]
fn a_list_reads_as_data_clock_oe_address() {
    assert_eq!(
        fields(Pins::from_list("16,26,28,11")),
        fields(Pins::SCOREBOARD)
    );
    assert_eq!(fields(Pins::from_list("0,6,8,9")), [0, 6, 8, 9]);
}

#[test]
fn anything_but_four_plain_numbers_is_refused() {
    for bad in [
        "",
        "0,6,8",
        "0,6,8,9,10",
        "0,6,,9",
        "0,6,8,",
        "0, 6, 8, 9",
        "a,b,c,d",
        "0,6,8,256",
        "0,6,8,0009",
    ] {
        let outcome = std::panic::catch_unwind(|| Pins::from_list(bad));
        assert!(outcome.is_err(), "{bad:?} should not have parsed");
    }
}
