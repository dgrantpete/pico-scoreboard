//! What a unit does with the descriptions it holds and the ones it is offered.
//!
//! Four decisions, with no flash, no socket and no clock in any of them:
//!
//! * [`at_boot`]: what a unit drives as it starts;
//! * [`reconcile`]: what the backend's answer to "what am I?" changes;
//! * [`earned`]: when the description driving the pins may be stored as the
//!   proven one;
//! * [`image_trial`]: what all of that says about confirming new firmware.
//!
//! The firmware does what they return and decides nothing itself. How long it
//! waits between askings is here too ([`ask_again_seconds`]).
//!
//! # Bound once
//!
//! The firmware hands its pins to their drivers once per boot. So a unit
//! takes up a description, is *bound* to it, at most once between resets, and
//! a different description needs a reset to take its place. A unit with none
//! is unbound: it drives nothing off the module, and its network, its web
//! page and its updates run as on any other.
//!
//! # Never the only thing the next boot can reach for
//!
//! A description is pins. One that passes [`validate`] and
//! still takes the firmware down, on pins no build has driven before, would
//! take it down on every boot, before the network is up, and there would be
//! nothing left to reach the unit with but USB. So a description that has not
//! yet run on a unit is never what the next boot is bound to find. What
//! stands behind it depends on the firmware that first runs it:
//!
//! * **Confirmed firmware: the candidate record.** The description is written
//!   to flash as a [`Candidate`], counted, before a pin moves. It gets
//!   [`TRIAL_BOOTS`] boots to stay up for [`PROVING_SECONDS`]. If it does, it
//!   becomes the proven record. If it does not, it is set aside, and the next
//!   boot goes back to the proven record, or to driving nothing, with the
//!   firmware alive either way.
//! * **Firmware on trial: the trial itself.** Nothing is written. The unit is
//!   bound from memory, and any reset makes the bootloader put the previous
//!   firmware back, which finds flash as it left it. The image is confirmed
//!   only once it has driven a display from a description for
//!   [`PROVING_SECONDS`], and one that is still driving none after
//!   [`UNBOUND_DEADLINE_SECONDS`] is given up on ([`image_trial`]). Only after
//!   the image is confirmed is the description stored, and it is stored
//!   before anything else is done about descriptions: before the backend is
//!   asked again, and before any answer is weighed.
//!
//! The second is how a unit already in the field crosses over. Its old
//! firmware has its pins compiled in and knows nothing of descriptions; the
//! new firmware arrives with none. Its first description-driven run happens
//! inside the update's own trial, and every failure the firmware can detect
//! ends with the old firmware, and the panel, back.
//!
//! # The steps, and the order of their writes
//!
//! * **Boot**: give [`at_boot`] what the two records read back as. A
//!   [`Bound::Candidate`] is written back *before a pin moves*: the boot has
//!   to be counted before it can go wrong.
//! * **Bind** ([`Decision::Bind`]): the same rule, write a
//!   [`Bound::Candidate`] first; then take the [`State`] that
//!   [`State::bind`] gives, start the hardware, and note the uptime at which
//!   it started. If it does not start, nothing is undone and nothing is tried
//!   again this boot: the unit stays committed to that description with no
//!   start time, so it is never proven and a trial image is never confirmed.
//! * **Stage** ([`Decision::Stage`]): write the candidate, then reset.
//! * **Adopt** ([`Decision::Adopt`]): write the [`Bound`] over the record it
//!   replaces and take [`State::bind`]'s state. The pins do not change.
//! * **Prove**: when [`earned`] names a record, write it as the proven one,
//!   remove the candidate, and take [`State::proved`]'s state. Power lost
//!   between the two writes leaves both, and the next boot is one more trial
//!   of what is already proven. **This step comes before every other,
//!   whenever it is due**: [`earned`] is asked first each time the firmware
//!   looks at its description at all, and while a record it names has not
//!   been written, no answer is put to [`reconcile`]. A description that
//!   carried a firmware trial is in flash before a different one can be
//!   staged over it.
//! * **Forget**: when an image on trial is confirmed, remove a set-aside
//!   candidate from flash and from the [`State`]. What took the old firmware
//!   down on that description may be what the new one fixed.
//! * **Withdraw** ([`Decision::Withdraw`]): remove the candidate record and
//!   take [`State::withdrawn`]'s state. Nothing restarts.
//!
//! Pulling the plug starts a set-aside candidate's count again. That is the
//! one way a person standing at the unit can ask for another try.
//!
//! # Whose description it is
//!
//! A description reaches a unit from the backend's table, or from whoever
//! sets one through the unit's own API. The second is there so that a unit
//! can be described with no backend at all: on a network that cannot reach
//! it, or built by someone it has never heard of. The first wins wherever
//! the backend has spoken. Each record says which of the two it came from
//! ([`Source`]).
//!
//! What is *on offer* each time the backend is asked:
//!
//! | The backend answers | The unit is bound to | Set on the unit, waiting | On offer |
//! |---|---|---|---|
//! | a row the unit can run | anything | anything | the row |
//! | a row it cannot run | anything | anything | nothing |
//! | that it holds no row | anything | a description | that description |
//! | that it holds no row | anything | nothing | nothing |
//! | nothing | nothing, or a record set on the unit | a description | that description |
//! | nothing | a record from the backend | a description | nothing |
//! | nothing | anything | nothing | nothing |
//!
//! "Nothing" from the backend is silence: no connection, a timeout, or any
//! status but `200` and `404` ([`Answer`]). With nothing on offer, nothing
//! changes. Otherwise [`reconcile`] sets what is on offer against what the
//! unit is bound to.
//!
//! The sixth row is the one that is not symmetrical, and it is there for a
//! unit that has a row. One fetch that fails says nothing about the table.
//! If it were enough to move such a unit to what was set on it, the next
//! fetch, answered, would move it back: two resets and a panel on the wrong
//! pins in between, for a dropped packet. So a record that came from the
//! backend gives way only to the backend's own word, another row or a `404`,
//! and what was set on the unit goes on waiting.
//!
//! In the other direction nothing waits. A row that appears replaces a
//! record set on the unit as soon as it is heard, so a unit described on the
//! spot, and later given a row, takes the row and every correction to it.
//!
//! # What is set on the unit is held in memory
//!
//! A description set through the unit's API is not stored by being set. The
//! firmware holds it, in memory, and hands it to [`reconcile`] as `local`
//! until it is replaced or the unit resets. It reaches flash by being taken:
//! as the candidate when [`reconcile`] binds or stages it, and as the proven
//! record when it has [`earned`] that.
//!
//! So it does not outlast a reset in two cases, and the firmware has to say
//! so to whoever set it:
//!
//! * **while it waits**, for any of the reasons it can: the backend's row is
//!   the description; the backend is silent and the unit is bound to a record
//!   it gave; the unit is bound and its image is on trial; confirmed firmware
//!   has set that very description aside. After a reset it has to be set
//!   again;
//! * **while it is bound from memory by an image on trial**
//!   ([`Bound::Unstored`]): it is stored when the image is confirmed, and lost
//!   if the image is rolled back.
//!
//! Three things follow for the firmware. Ask the backend again as soon as a
//! description is set, so that one that can be taken is taken, and stored,
//! within seconds and not at the next hourly fetch. Report whether one is
//! waiting, and that a waiting one is not stored. And keep it for the rest of
//! the boot after it is taken or passed over: it is what is on offer again
//! if the backend's row goes away.
//!
//! ```
//! use scoreboard_hardware::sync::{
//!     Answer, Bound, Decision, Driving, Image, Verdict, at_boot, earned, image_trial,
//!     reconcile,
//! };
//!
//! // New firmware, swapped in a moment ago, on a unit that has never held a
//! // description: it starts unbound.
//! let state = at_boot(None, None, false);
//! assert!(state.record().is_none());
//!
//! // The backend holds a row for it. It is bound at once, from memory.
//! let row = br#"{"v":1,"i2c":[],
//!     "display":{"data_base":16,"clock_base":26,"output_enable":28,"address_base":11},
//!     "light_sensor":null,
//!     "controls":{"type":"buttons","a":10,"b":22},"panel_power":null}"#;
//! let Decision::Bind(bound @ Bound::Unstored(_)) =
//!     reconcile(&state, Image::OnTrial, Answer::Row(row), None)
//! else {
//!     panic!("an unbound unit takes its row");
//! };
//! let state = state.bind(bound);
//!
//! // Started at 12 s of uptime, and the row has a display: the image may be
//! // confirmed from 42 s on, and nothing is stored until it has been.
//! let driving = state.record().map(|record| Driving::of(record, 12));
//! assert_eq!(image_trial(Image::OnTrial, driving, 41), Verdict::Wait);
//! assert_eq!(image_trial(Image::OnTrial, driving, 42), Verdict::Clear);
//! assert!(earned(&state, Image::OnTrial, Some(12), 42).is_none());
//! assert!(earned(&state, Image::Confirmed, Some(12), 42).is_some());
//! ```

use core::fmt;

use crate::check::{Hardware, Invalid, validate};
use crate::format::{BufferTooSmall, Description, MAX_JSON_LEN, ReadError};

/// How many boots a candidate is given to stay up.
///
/// Two, not one: a reset in a trial's first seconds is not always the
/// description's doing. The cost of the second is one more crash on a
/// description that really is bad.
pub const TRIAL_BOOTS: u8 = 2;

/// How long a description has to drive a unit before it is proven, and before
/// a firmware image on trial may be confirmed on the strength of it.
///
/// A margin, not a measurement. It has to outlast the firmware's start, where
/// every pin is handed to the task that drives it, and it should not keep a
/// unit that has just restarted from settling for long.
pub const PROVING_SECONDS: u32 = 30;

/// How much uptime a firmware image on trial is given to get bound, and to
/// start a display from what it is bound to.
///
/// Five minutes: room to join a network that is slow to come up and to ask
/// the backend more than once. An image still driving no display then has no
/// description within reach that gives it one, and the firmware it replaced,
/// which is one reset away, drove the panel without needing one.
pub const UNBOUND_DEADLINE_SECONDS: u32 = 300;

/// How long an unbound unit waits between asking the backend what it is,
/// while it is young.
///
/// Young is the [`UNBOUND_DEADLINE_SECONDS`] a firmware image on trial is
/// given to get bound: fifteen askings in that time, so that a backend
/// mid-deploy or a network slow to route costs the image a few of its tries
/// and not its trial.
pub const ASK_UNBOUND_YOUNG_SECONDS: u32 = 20;

/// How long an unbound unit waits between askings from then on.
///
/// It is confirmed firmware by now, with a dark panel and nothing else to
/// wait for, so it goes on asking: a row added to the table for it is taken
/// up within the minute.
pub const ASK_UNBOUND_SECONDS: u32 = 60;

/// How long a bound unit waits between askings: an hour.
///
/// It asks once as it starts, and then this often. A change to a row is a
/// correction to a unit that is already running, and waits for the next
/// asking as a firmware update waits for the next check.
pub const ASK_BOUND_SECONDS: u32 = 60 * 60;

/// How many seconds to let pass before asking the backend again.
///
/// `bound` is whether the unit is bound to a description as the answer to the
/// last asking left it, and `uptime_s` the uptime now. A unit asks once as it
/// starts whatever it is bound to, and at once when a description is set on
/// it or its firmware image is confirmed; this is the wait between the
/// askings nothing prompted.
pub const fn ask_again_seconds(bound: bool, uptime_s: u32) -> u32 {
    if bound {
        ASK_BOUND_SECONDS
    } else if uptime_s < UNBOUND_DEADLINE_SECONDS {
        ASK_UNBOUND_YOUNG_SECONDS
    } else {
        ASK_UNBOUND_SECONDS
    }
}

/// Where a description came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The backend's table, under this unit's chip ID.
    Backend,
    /// Set on the unit itself, through its own API.
    Local,
}

impl Source {
    /// The name a unit reports this source by.
    pub const fn as_str(self) -> &'static str {
        match self {
            Source::Backend => "backend",
            Source::Local => "local",
        }
    }

    /// The byte a stored record starts with. Letters, so that a record reads
    /// as text in a flash dump, and neither is what erased or zeroed flash
    /// holds.
    const fn tag(self) -> u8 {
        match self {
            Source::Backend => b'B',
            Source::Local => b'L',
        }
    }

    const fn from_tag(tag: u8) -> Option<Source> {
        match tag {
            b'B' => Some(Source::Backend),
            b'L' => Some(Source::Local),
            _ => None,
        }
    }
}

/// A description a unit may keep: one that can be wired, with what it
/// resolves to and where it came from.
///
/// There is no way to make one that skips [`validate`], so
/// what comes out of flash, or out of [`reconcile`], needs no second check
/// before its pins are driven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    source: Source,
    description: Description,
    hardware: Hardware,
}

impl Record {
    /// The most bytes [`Record::to_bytes`] writes: the source, then the
    /// description's stored form.
    pub const MAX_BYTES: usize = 1 + MAX_JSON_LEN;

    /// Keep a description, if it can be wired.
    pub fn new(source: Source, description: Description) -> Result<Record, Invalid> {
        let hardware = validate(&description)?;
        Ok(Record {
            source,
            description,
            hardware,
        })
    }

    /// Read a document as it arrives, from the backend or through the unit's
    /// API, into a record from `source`.
    pub fn read(source: Source, document: &[u8]) -> Result<Record, Unusable> {
        let description = Description::from_json(document).map_err(Unusable::Unreadable)?;
        Record::new(source, description).map_err(Unusable::Invalid)
    }

    pub fn source(&self) -> Source {
        self.source
    }

    pub fn description(&self) -> &Description {
        &self.description
    }

    /// What the firmware drives.
    pub fn hardware(&self) -> Hardware {
        self.hardware
    }

    /// The same wiring, vouched for by `source`.
    fn vouched_by(self, source: Source) -> Record {
        Record { source, ..self }
    }

    /// Write the stored form into `out`, returning its length:
    /// `B` or `L` for the source, then the description as
    /// [`Description::to_json`] writes it.
    ///
    /// [`Record::MAX_BYTES`] bytes always hold it.
    pub fn to_bytes(&self, out: &mut [u8]) -> Result<usize, BufferTooSmall> {
        let (tag, json) = out.split_first_mut().ok_or(BufferTooSmall)?;
        *tag = self.source.tag();
        Ok(1 + self.description.to_json(json)?)
    }

    /// Read a stored record back, checking it as if it had never been
    /// checked: the firmware reading it may not be the firmware that wrote
    /// it.
    pub fn from_bytes(stored: &[u8]) -> Result<Record, StoredError> {
        let (&tag, json) = stored.split_first().ok_or(StoredError::Empty)?;
        let source = Source::from_tag(tag).ok_or(StoredError::Source { tag })?;
        Record::read(source, json).map_err(StoredError::Description)
    }
}

/// A record that has not yet been proven on this unit, as it is kept in
/// flash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// How many boots have run this candidate. Zero as staged for the next
    /// boot; [`at_boot`] counts, and a candidate bound without a reset is
    /// written with the boot it is bound in already counted.
    pub boots: u8,
    pub record: Record,
}

impl Candidate {
    /// The most bytes [`Candidate::to_bytes`] writes: the count, then the
    /// record.
    pub const MAX_BYTES: usize = 1 + Record::MAX_BYTES;

    /// Write the stored form into `out`, returning its length: one byte of
    /// [`boots`](Candidate::boots), then the record as [`Record::to_bytes`]
    /// writes it.
    ///
    /// [`Candidate::MAX_BYTES`] bytes always hold it.
    pub fn to_bytes(&self, out: &mut [u8]) -> Result<usize, BufferTooSmall> {
        let (boots, record) = out.split_first_mut().ok_or(BufferTooSmall)?;
        *boots = self.boots;
        Ok(1 + self.record.to_bytes(record)?)
    }

    /// Read a stored candidate back. See [`Record::from_bytes`].
    pub fn from_bytes(stored: &[u8]) -> Result<Candidate, StoredError> {
        let (&boots, record) = stored.split_first().ok_or(StoredError::Empty)?;
        Ok(Candidate {
            boots,
            record: Record::from_bytes(record)?,
        })
    }
}

/// Why a document is not a description this unit can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unusable {
    /// Not a description this build reads: malformed, or a newer version.
    Unreadable(ReadError),
    /// A description, and one that cannot be wired.
    Invalid(Invalid),
}

impl fmt::Display for Unusable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unusable::Unreadable(error) => error.fmt(f),
            Unusable::Invalid(error) => error.fmt(f),
        }
    }
}

impl core::error::Error for Unusable {}

/// Why a stored record cannot be used. The unit goes on as if the record were
/// not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredError {
    /// No bytes where the record's first byte should be.
    Empty,
    /// The byte that says where the description came from is neither `B` nor
    /// `L`.
    Source { tag: u8 },
    /// What follows it is not a description this build can run. A firmware
    /// that was rolled back finds this where a newer one stored a version it
    /// does not read.
    Description(Unusable),
}

impl fmt::Display for StoredError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoredError::Empty => f.write_str("stored hardware record is empty"),
            StoredError::Source { tag } => {
                write!(f, "stored hardware record has source byte {tag:#04x}")
            }
            StoredError::Description(error) => {
                write!(
                    f,
                    "stored hardware record does not hold a usable description: {error}"
                )
            }
        }
    }
}

impl core::error::Error for StoredError {}

/// The description a unit is bound to, by how far it has been trusted. That
/// is also where it is kept, and so what a change to it has to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bound {
    /// The proven record, as it is in flash.
    Proven(Record),
    /// The candidate in flash, this boot counted. It is proven once
    /// [`earned`] says so.
    Candidate(Candidate),
    /// In memory only: taken up by a firmware image that is itself on trial
    /// and writes nothing. It is stored, as the proven record, once the image
    /// is confirmed.
    Unstored(Record),
}

impl Bound {
    pub fn record(&self) -> &Record {
        match self {
            Bound::Proven(record) | Bound::Unstored(record) => record,
            Bound::Candidate(candidate) => &candidate.record,
        }
    }

    /// The same standing, holding `record`.
    fn holding(&self, record: Record) -> Bound {
        match self {
            Bound::Proven(_) => Bound::Proven(record),
            Bound::Unstored(_) => Bound::Unstored(record),
            Bound::Candidate(candidate) => Bound::Candidate(Candidate {
                boots: candidate.boots,
                record,
            }),
        }
    }
}

/// Where a unit stands with its description.
///
/// [`at_boot`] works it out and the firmware keeps it, replacing it with
/// what [`State::bind`] and [`State::proved`] return at the steps the module
/// docs name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    /// The description this boot is committed to. `None` is an unbound unit.
    ///
    /// Committed, which is not quite driven: if the hardware did not start
    /// from it, it stays here all the same, because it cannot be tried twice
    /// in one boot. Whether it started is the start time the firmware keeps
    /// and hands to [`earned`] and [`image_trial`].
    pub bound: Option<Bound>,
    /// A candidate that spent its boots without being proven, still in
    /// flash. Kept so that the firmware it failed under does not try it
    /// again as it is.
    pub set_aside: Option<Record>,
}

impl State {
    /// The record this boot is committed to, however far it is trusted.
    pub fn record(&self) -> Option<&Record> {
        self.bound.as_ref().map(Bound::record)
    }

    /// The proven record, when it is the one the unit is bound to.
    ///
    /// This is what "described" means on a firmware request
    /// ([`gate`](crate::gate)): a description that the firmware about to be
    /// installed will find in flash and has no reason to doubt.
    pub fn proven(&self) -> Option<&Record> {
        match &self.bound {
            Some(Bound::Proven(record)) => Some(record),
            _ => None,
        }
    }

    /// Whether the candidate record in flash holds a description: the
    /// candidate the unit is bound to, or one that was set aside.
    ///
    /// It is what a step that ends a candidate asks before it writes the
    /// record's removal. **Prove** removes the candidate once the proven
    /// record is written, and a description bound from memory by an image on
    /// trial left no candidate to remove, unless one was set aside under it.
    pub fn candidate_stored(&self) -> bool {
        matches!(self.bound, Some(Bound::Candidate(_))) || self.set_aside.is_some()
    }

    /// The state once `bound` is what the unit is bound to: after
    /// [`Decision::Bind`] and after [`Decision::Adopt`].
    ///
    /// A candidate takes the one candidate record there is, so whatever was
    /// set aside is gone from flash, and from here.
    pub fn bind(self, bound: Bound) -> State {
        let set_aside = match bound {
            Bound::Candidate(_) => None,
            Bound::Proven(_) | Bound::Unstored(_) => self.set_aside,
        };
        State {
            bound: Some(bound),
            set_aside,
        }
    }

    /// The state once the candidate record has been removed and what the
    /// unit is bound to is as it was: after [`Decision::Withdraw`].
    pub fn withdrawn(self) -> State {
        State {
            set_aside: None,
            ..self
        }
    }

    /// The state once what the unit is bound to has been written as the
    /// proven record and the candidate record removed: after [`earned`].
    pub fn proved(self) -> State {
        State {
            bound: self.bound.map(|bound| match bound {
                Bound::Proven(record) | Bound::Unstored(record) => Bound::Proven(record),
                Bound::Candidate(candidate) => Bound::Proven(candidate.record),
            }),
            set_aside: None,
        }
    }
}

/// What a unit is bound to as it starts.
///
/// `proven` and `candidate` are the two stored records, each `None` when it
/// is absent or did not read back. `power_on` is whether this boot followed
/// the unit being powered up, as opposed to a reset of any other kind.
///
/// A candidate with boots left is run, with this boot counted. A power-on
/// counts as its first, whatever it had used. Otherwise the candidate is set
/// aside, and the proven record runs, or nothing does.
///
/// A [`Bound::Candidate`] must be written back to flash before any pin is
/// driven. That holds on a firmware image on trial too, where it is the one
/// write made: only firmware that knows these records can have left a
/// candidate, so the firmware a rollback lands on finds nothing it cannot
/// read.
pub fn at_boot(proven: Option<Record>, candidate: Option<Candidate>, power_on: bool) -> State {
    match candidate {
        Some(candidate) if power_on || candidate.boots < TRIAL_BOOTS => State {
            bound: Some(Bound::Candidate(Candidate {
                boots: if power_on { 1 } else { candidate.boots + 1 },
                record: candidate.record,
            })),
            set_aside: None,
        },
        spent => State {
            bound: proven.map(Bound::Proven),
            set_aside: spent.map(|candidate| candidate.record),
        },
    }
}

/// What the backend said when the unit asked for its description.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer<'a> {
    /// A row: the body, which should be a description.
    Row(&'a [u8]),
    /// The backend holds no row for this unit.
    NoRow,
    /// Nothing that can be read as either: no connection, a timeout, a
    /// status that is neither of the two.
    Unanswered,
}

impl<'a> Answer<'a> {
    /// What a response to `GET /hw/<chip id>` means.
    ///
    /// `200` is a row and `404` is the backend's word that there is none.
    /// Every other status is silence: a `500` or a `503` from a backend in
    /// trouble says nothing about what its table holds.
    pub fn from_response(status: u16, body: &'a [u8]) -> Answer<'a> {
        match status {
            200 => Answer::Row(body),
            404 => Answer::NoRow,
            _ => Answer::Unanswered,
        }
    }
}

/// Whether the running firmware image is one the bootloader will keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Image {
    /// Kept across a reset. That includes an image the bootloader has rolled
    /// back *to* and that has not yet marked itself booted: there is nothing
    /// left to put in its place.
    Confirmed,
    /// Swapped in by an update, and swapped back out at the next reset
    /// unless it is confirmed first.
    OnTrial,
}

/// What to do with what the backend answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Nothing changes.
    Keep(Keep),
    /// The unit is unbound and this is its description: bind to it now.
    ///
    /// A [`Bound::Candidate`] is written to flash first. A
    /// [`Bound::Unstored`] is not written anywhere.
    Bind(Bound),
    /// A bound unit would be staged or adopted, and the firmware image is on
    /// trial, where nothing is written. Ask again once it is confirmed.
    Hold,
    /// A different description is on offer: write this as the candidate,
    /// then reset.
    Stage(Candidate),
    /// The wiring the unit is bound to, from the other source. Write this
    /// over the record it replaces; nothing restarts.
    Adopt(Bound),
    /// The unit is running its proven record, that wiring is what is on
    /// offer, and a candidate that failed its trial here is still in flash:
    /// remove the candidate record. Nothing restarts.
    ///
    /// A candidate is set aside and kept so that the firmware it took down
    /// does not take it up again while it is still what is on offer. Once
    /// the offer is back to what the unit runs, the candidate is nobody's
    /// description, and all it can still do is run again: a power-on gives
    /// any candidate in flash its boots back ([`at_boot`]), so a unit left
    /// holding one would crash twice at every power-on from then on.
    ///
    /// Whose the proven record is, if that too has changed, is for the next
    /// asking: the state this leaves gets [`Decision::Adopt`] then.
    Withdraw,
}

/// Why nothing changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    /// The description offered is the one the unit is bound to, from the
    /// same source.
    Unchanged,
    /// The backend holds no row, and nothing was set on the unit.
    NoRow,
    /// The backend did not answer.
    Unanswered,
    /// The backend's row is not one this unit can run.
    Unusable(Unusable),
    /// The description offered is the candidate that was set aside.
    SetAside,
}

impl fmt::Display for Keep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Keep::Unchanged => f.write_str("hardware description unchanged"),
            Keep::NoRow => f.write_str("the backend holds no hardware description for this unit"),
            Keep::Unanswered => {
                f.write_str("the backend did not answer with a hardware description")
            }
            Keep::Unusable(error) => {
                write!(f, "the backend's hardware description is refused: {error}")
            }
            Keep::SetAside => f.write_str(
                "the hardware description offered was set aside after failing its trial here",
            ),
        }
    }
}

/// Decide what the backend's answer changes.
///
/// `local` is the description set on the unit, if one has been set since it
/// last reset. The module docs have the table of what is on offer: the
/// backend's row; or, when the backend says it holds none, `local`; or, when
/// the backend says nothing and the unit is not bound to a record that came
/// from it, `local` again.
///
/// What happens to the description on offer turns on whether the unit is
/// bound.
///
/// **Unbound**, it is bound at once, with no reset: from memory if the image
/// is on trial, as a counted candidate if it is confirmed.
///
/// **Bound** to that same wiring, nothing restarts. If it is now on offer
/// from the other source it is adopted, so that the record says whose it is.
/// And if it is the proven record, and a candidate that failed here is still
/// in flash, confirmed firmware withdraws the candidate first
/// ([`Decision::Withdraw`]).
///
/// **Bound** to another, the offer is staged for the next boot; or held, on
/// an image on trial.
///
/// A candidate that was set aside is not tried again by confirmed firmware:
/// it failed under that firmware twice. An image on trial does bind an
/// unbound unit to it. That image is newer than whatever set it aside, it
/// cannot be confirmed without a description, and its own trial is the guard
/// that the candidate count was: if the description takes it down, the
/// bootloader puts the old firmware back, with the candidate still set aside.
pub fn reconcile(
    state: &State,
    image: Image,
    answer: Answer<'_>,
    local: Option<&Record>,
) -> Decision {
    let from_the_backend = state
        .record()
        .is_some_and(|bound| bound.source == Source::Backend);
    // Whatever the caller's record says of itself, what is set on the unit
    // is the unit's own.
    let local = local.map(|local| local.clone().vouched_by(Source::Local));
    let offered = match (answer, local) {
        (Answer::Row(document), _) => match Record::read(Source::Backend, document) {
            Ok(record) => record,
            Err(unusable) => return Decision::Keep(Keep::Unusable(unusable)),
        },
        (Answer::NoRow, Some(local)) => local,
        (Answer::NoRow, None) => return Decision::Keep(Keep::NoRow),
        // Silence does not displace a record the backend gave: one failed
        // fetch would move a unit off its row, and the next one back.
        (Answer::Unanswered, Some(local)) if !from_the_backend => local,
        (Answer::Unanswered, _) => return Decision::Keep(Keep::Unanswered),
    };
    let set_aside = state
        .set_aside
        .as_ref()
        .is_some_and(|set_aside| set_aside.description == offered.description);

    let Some(bound) = &state.bound else {
        return match image {
            Image::OnTrial => Decision::Bind(Bound::Unstored(offered)),
            Image::Confirmed if set_aside => Decision::Keep(Keep::SetAside),
            // Bound in this boot, so this boot is its first.
            Image::Confirmed => Decision::Bind(Bound::Candidate(Candidate {
                boots: 1,
                record: offered,
            })),
        };
    };

    if bound.record().description == offered.description {
        // The offer is the proven record again, whatever was tried in
        // between. An image on trial writes nothing, and has its own step
        // for this when it is confirmed.
        if image == Image::Confirmed
            && matches!(bound, Bound::Proven(_))
            && state.set_aside.is_some()
        {
            return Decision::Withdraw;
        }
        if bound.record().source == offered.source {
            return Decision::Keep(Keep::Unchanged);
        }
        return match image {
            Image::OnTrial => Decision::Hold,
            Image::Confirmed => Decision::Adopt(bound.holding(offered)),
        };
    }
    if set_aside {
        return Decision::Keep(Keep::SetAside);
    }
    match image {
        Image::OnTrial => Decision::Hold,
        Image::Confirmed => Decision::Stage(Candidate {
            boots: 0,
            record: offered,
        }),
    }
}

/// Whether the hardware has been running from its description for
/// [`PROVING_SECONDS`]. `bound_at_s` is the uptime at which it started, and
/// `None` if it has not.
fn driven_long_enough(bound_at_s: Option<u32>, uptime_s: u32) -> bool {
    bound_at_s.is_some_and(|bound_at_s| uptime_s.saturating_sub(bound_at_s) >= PROVING_SECONDS)
}

/// The record to store as the proven one, now, if the description driving
/// the pins has earned it.
///
/// `bound_at_s` is the uptime, in seconds, at which the hardware started
/// from what the unit is bound to: `None` while it has not, and for good if
/// the start failed. `uptime_s` is the uptime now.
///
/// It has earned it after [`PROVING_SECONDS`] of driving the unit under
/// firmware the bootloader will keep. Under an image on trial nothing is
/// stored however long it runs: if the image is rolled back, flash has to be
/// as the old firmware left it. A unit in the field whose old firmware never
/// heard of these records depends on exactly that.
///
/// One rule, two occasions: a candidate under confirmed firmware, thirty
/// seconds after it was bound; and whatever a trial image was bound to, at
/// the moment that image is confirmed, which [`image_trial`] does not allow
/// before those same thirty seconds.
pub fn earned(
    state: &State,
    image: Image,
    bound_at_s: Option<u32>,
    uptime_s: u32,
) -> Option<&Record> {
    match (&state.bound, image) {
        (Some(Bound::Candidate(_) | Bound::Unstored(_)), Image::Confirmed)
            if driven_long_enough(bound_at_s, uptime_s) =>
        {
            state.record()
        }
        _ => None,
    }
}

/// What a description has been driving on a unit, and since when: the
/// hardware started from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Driving {
    /// The uptime, in seconds, at which the hardware started.
    pub since_s: u32,
    /// Whether a display is among what was started: the description has one.
    pub display: bool,
}

impl Driving {
    /// What starting `record`'s hardware at `since_s` of uptime set driving.
    pub fn of(record: &Record, since_s: u32) -> Driving {
        Driving {
            since_s,
            display: record.hardware().display().is_some(),
        }
    }

    /// The uptime at which a display started being driven, if one is.
    fn display_since_s(self) -> Option<u32> {
        self.display.then_some(self.since_s)
    }
}

/// What a unit's description says about the firmware image running it.
///
/// One input to the decision that confirms a trial image or lets it be
/// reverted. The others are not this crate's: that the render loop never
/// stalled, that the network phase resolved, that a poll was answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing here stands in the way of confirming the image, or there is
    /// nothing to confirm.
    Clear,
    /// Not yet: no display is being driven and there is time still to run,
    /// or one has been driven from the unit's description for less than
    /// [`PROVING_SECONDS`]. Do not confirm, and go on feeding the watchdog.
    Wait,
    /// The image has had [`UNBOUND_DEADLINE_SECONDS`] and is driving no
    /// display. Stop feeding the watchdog: the reset puts the previous
    /// firmware back.
    Revert,
}

/// Judge a firmware image by whether it is driving a display from the unit's
/// description.
///
/// `driving` is what the hardware has been running from the description the
/// unit is bound to: `None` while it has not started, and for good if the
/// start failed. `uptime_s` is the uptime now.
///
/// Only an image on trial is judged. Confirmed firmware that finds itself
/// unbound stays up and keeps asking: resetting it would change nothing, and
/// a unit that is up can still be given a row, a description of its own, or
/// an update.
///
/// For an image on trial, lighting the panel is what makes it worth keeping.
/// One that is confirmed while it drives none has replaced firmware that
/// drove the panel with firmware that does not, and can no longer be taken
/// back. So it is confirmed only after [`PROVING_SECONDS`] of driving a
/// display from a description, and reverted if it is driving none at
/// [`UNBOUND_DEADLINE_SECONDS`] of uptime. A display started late is not
/// reverted while its thirty seconds run.
///
/// **A description with no display never clears a trial.** Bound to one, the
/// unit's controls and sensor run and its panel pins are driven by nothing,
/// which from the bootloader's side of a reset is a unit that went dark when
/// it was updated: the image is reverted at the deadline like one that found
/// no description at all. That is the deliberate cost of describing a unit
/// with no display. Confirmed firmware runs such a description, and proves
/// it, like any other ([`earned`] asks nothing about displays); what the unit
/// cannot do is take an update over the air, because no update's trial can
/// end in a confirmation on it.
pub fn image_trial(image: Image, driving: Option<Driving>, uptime_s: u32) -> Verdict {
    let display_since_s = driving.and_then(Driving::display_since_s);
    match image {
        Image::Confirmed => Verdict::Clear,
        Image::OnTrial if driven_long_enough(display_since_s, uptime_s) => Verdict::Clear,
        Image::OnTrial if display_since_s.is_none() && uptime_s >= UNBOUND_DEADLINE_SECONDS => {
            Verdict::Revert
        }
        Image::OnTrial => Verdict::Wait,
    }
}
