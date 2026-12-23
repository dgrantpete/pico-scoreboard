//! The poll loop: core 0's one owner of the display state.
//!
//! Port of `poller.py`'s `GamePoller.run` / `_tick`. What the rotation *is* —
//! live-first ordering, the stale-clock guard, the view-identity rule —
//! belongs to `scoreboard-model` and is host-tested there, and so is every
//! decision a tick makes between two requests
//! ([`Course`](scoreboard_model::poll::Course)): what it is for, whether the
//! board steps, which game it fetches, whether an answer is still wanted.
//! What is here is the requests themselves, the toasts, and the order the
//! course is asked its questions in.
//!
//! # Who owns the display state, and why it is a task rather than a lock
//!
//! [`Store`], the slate (inside its [`Course`]) and the [`Publisher`] are
//! **owned by this task**, as locals. Everything else that wants to change
//! what is on the panel sends a [`Command`]. There is no mutex, and that is a
//! decision worth its paragraph, because the obvious alternative —
//! `Mutex<StoreCtx>` behind `embassy_sync` — would have worked too.
//!
//! Three things decided it:
//!
//! - **`poller.py`'s skip machine is only correct because nothing else can be
//!   running.** Its own docstring says so: the flags are plain booleans because
//!   the poll loop and both button hooks share one asyncio loop and can only
//!   interleave at `await` points. That argument survives the port — every task
//!   that would touch the store runs on core 0's single executor — but it is an
//!   argument about *where tasks were spawned*, and it fails silently the day
//!   one moves to core 1 or to an interrupt executor. Single ownership makes
//!   the same guarantee structurally: the skip machine is inside a value
//!   this task owns, and a second writer does not compile.
//! - **A mutex would have to be held across the commit, and the commit sits
//!   between two awaits.** `_poll_current` fetches a detail, then fetches
//!   crests, then commits — the decoded game borrows the receive buffer for
//!   that whole span. Holding a lock across it is exactly the "no borrows
//!   across `.await`" rule this codebase keeps elsewhere
//!   ([`crate::config`]'s docs); not holding it means the commit and the
//!   publish are separately locked, and a button press landing between them
//!   sees a state no tick ever produced.
//! - **Task #12 joins by adding a variant, not by re-architecting.** A button
//!   press becomes `COMMANDS.send(...)`; the arm/reject decision stays here,
//!   with the state it is about, which is also where `poller.py` had it.
//!
//! # A command is heard while a request is in flight
//!
//! Single ownership used to cost latency: a command was applied *between*
//! ticks, so a press that landed during a request waited for it — 60–300 ms on
//! the bench, the 15 s request timeout at worst. A knob cannot live with that.
//! A click that shows nothing for a third of a second reads as a click that
//! was missed, and the hand turns again.
//!
//! So every wait on the network also listens ([`Board::hear`]), and the task's
//! state is split in two by what a request needs while it is out. The client,
//! the receive buffer, the crest directory and the ETags are the request's.
//! Everything a command can change — the store, the publisher, the menu, and
//! the course with its slate and its skip and turn machines — is the
//! [`Board`], which no request future borrows, so a command that arrives
//! mid-request is applied to it at once while the request carries on. There
//! is still one owner and still no lock; the split is the borrow checker's
//! proof that the two halves do not overlap.
//!
//! **Almost nothing is cancelled.** A request whose answer stopped mattering —
//! a turn took back the choice of the game being fetched — is let finish and
//! its answer dropped ([`Course::answered`]). That costs at most the one
//! request, and in exchange no response is abandoned half read. The one
//! exception is the next section's.
//!
//! # The list of games
//!
//! What the on-screen list does is the course's, and this loop's part is five
//! calls, named in [`Course`]'s docs. Two of them shape the code here. The
//! list changes by itself, with nobody touching anything, so a wait of either
//! kind, for the next tick or for an answer, also ends at the list's own
//! deadline ([`Board::list_timeout`]). And [`Board::publish`] puts the list in
//! the store before every publish, so that no path to the panel can leave it
//! behind.
//!
//! Opening the list by hand asks for its scores ([`Poller::refresh_open_list`]).
//! That pass is made between two ticks, in the second or so the knob is left
//! at rest, and the game chosen at the end of it must not wait for it: so a
//! list request that is still out then **is** dropped, connection and all, as
//! one that times out is ([`Board::hear_in_pass`]).
//!
//! Two things a command can ask for cannot be done under a request, so they
//! wait for the tick in flight to end. Installing a changed league list is
//! noted on the board and done between ticks, because a refresh pass in
//! flight is indexed by the old one. Ticking again is not noted anywhere: the
//! loop asks what is owed when it gets there ([`Course::due`]), so a press
//! that a tick has already acted on cannot ask for another.
//!
//! What is not heard is the update check and the download behind it. They
//! borrow the store and the publisher to draw the progress bar, so the board
//! is not free while they run and a press waits, as every press used to. That
//! is one small request an hour, and an install, which ends in a reset.
//!
//! # What is not here
//!
//! No exponential backoff, and none in `poller.py` either: the sleep is always
//! `poll_interval_seconds`. Nothing else in the firmware retries at all, so a
//! backend that comes back is on the panel within one interval.
//!
//! # The crest warmer is a phase of this loop too
//!
//! After a tick commits, and before the sleep it has earned, the loop spends up
//! to [`WARM_FETCHES`] requests filling crest slots for games the rotation has
//! not reached yet ([`Poller::warm_crests`]). It is here, rather than in a task
//! of its own, for the reason every other phase is: **there is one API client
//! and it takes `&mut self`**, so a second fetcher would need a second
//! connection, and a second connection would need its own socket, its own
//! buffer and a rule for which of the two a button press interrupts. Inside the
//! loop it inherits the answers — one request in flight, the store untouched,
//! and a board that hears a press while that request is out.
//!
//! What it buys is the burst: a board that has been idle has its crests in the
//! pool, so a skip, a league-skip or a mashed button paints the next game
//! immediately instead of waiting out two logo fetches. A press that arrives
//! mid-warm is applied at once, as one that arrives mid-tick is, and when it
//! wants the tick loop — a skip, a turn of the knob — the warming stops behind
//! the one logo in flight. **That wait does not scale with [`WARM_FETCHES`]**,
//! because the board is asked between every fetch rather than after the batch;
//! the constant's own docs say what it does decide, which is how fast a cold
//! board converges.
//!
//! It also stops at the window's deadline, so however many fetches it is
//! allowed and however short `poll_interval_seconds` is set, the next tick is
//! never late because of it.
//!
//! It cannot affect anything else in this file. A warm fetch happens outside
//! [`Poller::tick`], so it cannot reach [`FailureTracker`]; a failed one is a
//! debug line and a retry on a later window, and the failure streak never
//! hears about it. That is structural rather than careful: `record_failure` is
//! only called on `tick`'s return value, and the warmer has none. The *link*
//! clock does hear about it, as it hears about every request the client sends —
//! and should: a warm fetch that leaves and is answered proves the network as
//! well as a poll does, and one sent into a dead link is the same evidence.
//!
//! # So is asking what this unit is
//!
//! A unit's wiring is a description the backend keeps under its chip ID
//! ([`crate::hardware`]), and asking for it is one more request on the one
//! client: at the top of the loop when an asking is due, and in the middle of
//! the sleep when one falls due there, so that a unit with no description and
//! a dark panel is not kept waiting out a poll interval for each try. The
//! request listens like any other. What the answer changes is not decided
//! here, and what it can do is everything from nothing to starting the panel
//! and the controls this loop has been running without.
//!
//! This loop owns the [`hardware::Sync`](crate::hardware::Sync) for the same
//! reason it owns the update schedule: it is the task that asks. Nothing in a
//! tick depends on it.
//!
//! # The OTA check is a phase of this loop, not a task of its own
//!
//! [`crate::ota`]'s module docs carry the argument; the consequence here is one
//! branch at the top of the loop, and a second in the failure arm for the check
//! a new error screen owes. While an update runs, this loop is not
//! polling — which is what stops a game commit painting over the progress bar,
//! and is the same arrangement `main.py` got for free from a synchronous
//! download freezing its event loop.

use core::future::Future;
use core::pin::{Pin, pin};

use embassy_futures::select::{Either4, select4};
use embassy_net::Stack;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use scoreboard_config::{DeviceConfig, LeagueSources};
use scoreboard_input::button::Press;
use scoreboard_input::menu::{
    Action, Button as MenuButton, Changes, Knob, MenuController, Position, Settings,
};
use scoreboard_model::poll::{
    self, Answer, Course, Due, FailureTracker, Health, Lists, Pace, Plan, PollError, SkipKind,
    SkipVerdict, Target, Tick, Verdict, Wake,
};
use scoreboard_model::prefetch::Warmer;
use scoreboard_model::slate::{LISTED_ID, MAX_SOURCES, Settled};
use scoreboard_model::snapshot::{GAME_ID, Millis};
use scoreboard_model::store::Logos;
use scoreboard_model::text::{Text, set_plain};
use scoreboard_model::{LeagueId, Mode, Publisher, Store, WireFeed};

use crate::logos::{CrestDirectory, Warm};
use crate::net::api_client::{ApiClient, Etag, ResponseBuffer, base_url, url};
use crate::net::timesync;
use crate::settings;

/// What the poller can be asked to do from outside.
///
/// Deliberately small. Everything the running configuration already answers —
/// the poll interval, the rotation period, the backend URL — is read from
/// [`crate::config`] each tick rather than pushed, so a `PUT /api/config`
/// changing them needs no message at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// New UI colours are waiting in [`settings::take_ui_colors`].
    ///
    /// They reach the panel *in the snapshot*, so they only move when something
    /// commits — and on an idle scoreboard the next commit is up to
    /// `poll_interval_seconds` away, on a screen the render loop is skipping.
    /// `api_routes.py` wrote them into a module the renderers read directly and
    /// they appeared on the next frame; this is what keeps that promise.
    ColorsChanged,
    /// The `sports` section was written — by `PUT /api/config`, after its
    /// flash write. The one piece of configuration this loop cannot simply
    /// re-read every tick like the cadence: installing a league list drops
    /// every cached game and ETag, so the loop is told when to look, and it
    /// compares before it acts ([`Board::sources_edited`]). The device's own
    /// menu takes the same path without the message, since it already lives
    /// here.
    SourcesChanged,
    /// A button press, already debounced and folded into short or long by
    /// [`crate::inputs`]. Where it goes is [`MenuController`]'s decision, not
    /// the input task's — see its module docs.
    Press(MenuButton, Press),
    /// The knob's push switch, folded into short or long exactly as a button
    /// is, and routed by the same controller. Its turns do not come this way:
    /// see [`KNOB`].
    KnobPress(Press),
}

/// Presses land here, and so does `PUT /api/config`.
///
/// Four deep, and it is rarely more than one: the loop takes a command the
/// moment it arrives, whether it is asleep or waiting on a request
/// ([`Board::hear`]). The queue only fills while the loop is somewhere it
/// cannot listen — an update check, a flash write — and then `try_send`'s
/// failure is the right answer: four presses are already waiting, and a fifth
/// has nothing left to ask for.
///
/// A **burst** of presses advances the rotation exactly once, and that is the
/// skip machine's doing rather than the queue's: the first press arms a skip,
/// and every press that lands before that skip's tick is over is *rejected*
/// rather than queued ([`Course::skip`]), which it can be because it is heard
/// while that tick's requests are in flight.
static COMMANDS: Channel<CriticalSectionRawMutex, Command, 4> = Channel::new();

/// Where the knob is: whole clicks since its driver started, wrapping.
///
/// Not a [`Command`], because turns have to add up and a queue cannot promise
/// that — it is four deep, a turn is a click or two every 50 ms, and what did
/// not fit was dropped. A signal holds one value and a newer one replaces it,
/// so what is sent is the knob's *position* and not how far it last moved:
/// whichever position the loop reads next, its distance from the last one read
/// is every click in between, however many reports were written over on the
/// way.
static KNOB: Signal<CriticalSectionRawMutex, i32> = Signal::new();

/// Requests the crest warmer may make in one idle window.
///
/// **This number is not the latency bound, and reading it as one is the mistake
/// to avoid.** The warmer checks the command channel between every fetch, so a
/// button press waits for whatever single request is in flight — one 1.1 KB
/// logo — and it waits exactly that long whether this is 2 or 60. The bound is
/// the check, not the count.
///
/// What the number actually decides is how fast a cold board converges, and it
/// is set against that. A 15-game MLB slate is 30 crests; at six per 30 s
/// window that is warm in two to three minutes from boot, which is inside the
/// first sitting. At two it would take three times as long.
///
/// Six rather than more is politeness to a backend that is ours and small:
/// roughly 7 KB and a few seconds of a window that is otherwise idle. The
/// warmer also stops at the window's deadline, so this can never push the next
/// poll late however short `poll_interval_seconds` is configured.
const WARM_FETCHES: usize = 6;

/// Send a command, dropping it if the queue is full. Never blocks, so an HTTP
/// handler can call it.
pub fn command(command: Command) {
    if COMMANDS.try_send(command).is_err() {
        defmt::warn!("poller: command queue full, dropped one");
    }
}

/// Report where the knob is now. Never blocks and never drops: see [`KNOB`].
pub fn knob_at(position: i32) {
    KNOB.signal(position);
}

// ---------------------------------------------------------------------------
// Liveness, for the watchdog's health gate
// ---------------------------------------------------------------------------

use core::sync::atomic::{AtomicU32, Ordering};

/// Consecutive failed ticks. Zero means the last tick succeeded.
static FAILURE_STREAK: AtomicU32 = AtomicU32::new(0);
/// Uptime seconds at the last successful tick; [`NEVER`] until the first one.
static LAST_SUCCESS_S: AtomicU32 = AtomicU32::new(NEVER);

/// `LAST_SUCCESS_S` before any poll has succeeded. Not zero: zero is a real
/// uptime, and "succeeded at boot" is the opposite of what this means.
pub const NEVER: u32 = u32::MAX;

/// Assemble what the poller knows about the network.
///
/// Clocks from two places, and the split is the point: [`LAST_SUCCESS_S`] is
/// the *backend's* — a tick that fetched, decoded and committed — and belongs
/// to this loop, while the *link's* is kept by
/// [`api_client`](crate::net::api_client), which sees every request leave and
/// every answer arrive. What each is allowed to conclude is [`Health`]'s
/// documentation, and the gate that reads them is [`poll::gate`].
pub fn health() -> Health {
    let now = Instant::now().as_secs() as u32;
    let last_success = LAST_SUCCESS_S.load(Ordering::Relaxed);
    let link = crate::net::api_client::link();
    Health {
        streak: FAILURE_STREAK.load(Ordering::Relaxed),
        since_success_s: (last_success != NEVER).then(|| now.saturating_sub(last_success)),
        since_answer_s: link.since_answer_s(now),
        unanswered_s: link.unanswered_s(now),
    }
}

/// The cadence, re-read every tick so a `PUT /api/config` takes effect without
/// a reboot — which is what `poller.py` got for free by holding the `Config`
/// object the API route mutated.
struct Cadence {
    poll_interval: Duration,
    pace: Pace,
    base_url: heapless::String<{ crate::net::api_client::URL_BYTES }>,
}

fn cadence() -> Cadence {
    crate::config::with(|config| Cadence {
        poll_interval: Duration::from_secs(config.display.poll_interval_seconds as u64),
        pace: Pace {
            rotation_ms: config.display.game_rotation_seconds as Millis * 1_000,
            quiet_ms: config.display.quiet_refresh_seconds as Millis * 1_000,
        },
        base_url: base_url(&config.api.url),
    })
}

/// An error, in the words the panel would use. For log lines, which want the
/// same vocabulary the error screen shows so the two can be compared.
pub fn describe(error: &PollError) -> DescribedError {
    DescribedError(poll::friendly(error))
}

pub struct DescribedError(poll::Friendly);

impl defmt::Format for DescribedError {
    fn format(&self, formatter: defmt::Formatter<'_>) {
        defmt::write!(
            formatter,
            "{=str}: {=str}",
            self.0.kind.as_str(),
            self.0.detail.as_str()
        )
    }
}

impl core::fmt::Display for DescribedError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{}: {}", self.0.kind, self.0.detail)
    }
}

// ---------------------------------------------------------------------------
// The task
// ---------------------------------------------------------------------------

/// Everything the loop carries between ticks.
///
/// A struct rather than a pile of locals so the phases below can take exactly
/// the pieces they touch — which is also what keeps the receive buffer's
/// borrows disjoint from the board's.
struct Poller {
    board: Board,
    client: ApiClient,
    crests: CrestDirectory,
    /// Which crest to fetch ahead of the rotation, and the ones that have
    /// failed too often to go on asking for.
    warm: Warmer,
    failures: FailureTracker,
    /// Per-source, parallel to the slate's sources. `None` until a list
    /// refresh has returned one.
    etags: [Option<Etag>; MAX_SOURCES],
    /// When to fetch the backend clock again. Starts in the past, so the first
    /// tick syncs before it commits anything — `main.py` ran the sync in the
    /// boot sequence, ahead of the poller, for the same reason.
    next_time_sync: Instant,
    /// The UTC offset the last tick had. A card that says when its game
    /// starts was written with it.
    utc_offset_s: Option<i32>,
    /// When the next update check is due. A local for the same reason
    /// everything else here is one: the check borrows this task's client,
    /// buffer, store and publisher, so its schedule belongs to the task that
    /// runs it.
    ota: crate::ota::Schedule,
    /// The unit's standing with its hardware description, and when to ask
    /// the backend about it next. Here for the reason the line above is.
    hardware: crate::hardware::Sync,
    buffer: ResponseBuffer,
}

/// Everything a command can change, kept apart from everything a request
/// borrows while it is in flight. The module docs say why the line is there.
struct Board {
    store: &'static mut Store,
    publisher: Publisher<'static>,
    /// Which game the board is on, which one a person has sent it to, and
    /// what each tick does about it: the slate, the skip and turn machines
    /// and the loop's two clocks, with every rule that joins them.
    course: Course,
    /// The menu session. Lives here because it stages into the `Store`, and
    /// because what it chooses ends in a configuration write and a change of
    /// sources ([`Board::save`]), which only the owner of the slate can
    /// finish.
    menu: MenuController,
    /// The knob's position as last read from [`KNOB`]; the next one read is
    /// measured against it.
    knob: Position,
    /// The configured leagues are no longer the slate's, and the loop should
    /// tick as soon as it can to install them. Installed between ticks
    /// ([`Poller::install_sources`]): a refresh pass in flight walks the
    /// sources by index, and would file one league's games under another if
    /// the list changed beneath it.
    sources_changed: bool,
}

/// The poll loop. Station mode only, as `main.py`'s task table has it.
#[embassy_executor::task]
pub async fn run(
    store: &'static mut Store,
    publisher: Publisher<'static>,
    stack: Stack<'static>,
    hardware: crate::hardware::Sync,
) -> ! {
    // The first read of the league list. It is read again when
    // `Board::sources_changed` says so — a settings save, or the device's own
    // menu — so a change lands within a tick rather than at the next reboot.
    // What keeps it from being re-read every tick like the cadence is that
    // installing it drops every cached game (`Poller::install_sources`).
    let LeagueSources { sources, dropped } = crate::config::with(DeviceConfig::league_sources);
    let mut poller = Poller {
        board: Board {
            store,
            publisher,
            course: Course::new(),
            menu: MenuController::new(),
            knob: Position::new(),
            sources_changed: false,
        },
        client: ApiClient::new(stack),
        crests: CrestDirectory::new(),
        warm: Warmer::new(),
        failures: FailureTracker::new(),
        etags: [const { None }; MAX_SOURCES],
        next_time_sync: Instant::now(),
        utc_offset_s: None,
        ota: crate::ota::Schedule::new(),
        hardware,
        buffer: [0; poll::RESPONSE_BYTES],
    };
    poller.board.course.set_sources(&sources);
    log_sources(&sources, dropped);

    loop {
        let cadence = cadence();

        // First of all, and on the first pass most of all: a unit with no
        // description has a dark panel, and firmware on trial that stays
        // unbound is firmware the bootloader takes back.
        poller.attend_hardware(&cadence).await;

        // Before the tick, not after: an update that installs never returns
        // from here, and doing it first means the panel goes from a live game
        // to the progress bar rather than showing one more stale score first.
        if poller.ota.due(Instant::now()) {
            poller.check_for_update(&cadence).await;
        }

        poller.install_sources();

        let now = Instant::now().as_millis();
        let outcome = poller.tick(&cadence).await;
        // Fixed here, before the warmer runs: the poll interval has always been
        // measured from the end of the tick, and warming spends the front of
        // that window rather than adding to it. A board that warms therefore
        // polls at exactly the cadence a board that does not warm polls at.
        let deadline = Instant::now() + cadence.poll_interval;
        match outcome {
            // No poll, so neither kind of poll: the failure count, the last
            // good poll's time and the screen are all as they were. Nor is
            // there anything to warm for, with a turn waiting on the loop.
            Ok(Tick::HeldBack) => {}
            // No poll either, and nothing else is recorded for it. But nobody
            // is waiting, and the window is as idle as after a poll.
            Ok(Tick::Idle) => poller.warm_crests(&cadence, deadline).await,
            Ok(Tick::Polled) => {
                poller.board.course.poll_worked();
                if let Some(streak) = poller.failures.record_success() {
                    // ERROR level, as `poller.py:362-365` had it: a recovery is
                    // the line you go looking for after the fact, so it has to
                    // survive the same filter the failures did.
                    crate::error!("poll: recovered after {} failed polls", streak);
                }
                FAILURE_STREAK.store(0, Ordering::Relaxed);
                LAST_SUCCESS_S.store(Instant::now().as_secs() as u32, Ordering::Relaxed);
                // Only after a tick that worked. Warming through an outage
                // would spend the crests' give-up counts on the outage, and
                // leave them marked as not to be had once it ended.
                poller.warm_crests(&cadence, deadline).await;
            }
            Err(error) => {
                poller.board.course.doubt();
                let failure = poller.failures.record_failure(now, &error);
                crate::error!(
                    "poll: poll failed ({}/{}): {}",
                    failure.streak,
                    poll::MAX_FAILURES,
                    describe(&error)
                );
                FAILURE_STREAK.store(failure.streak, Ordering::Relaxed);
                // Run here rather than left to the schedule, which is not
                // consulted again until the sleep below has run its interval.
                // And ahead of the screen that prompts it, for the reason the
                // scheduled check goes ahead of the tick: an update that
                // installs takes the panel from the last score to the progress
                // bar, and one whose download fails hands it to the error
                // screen rather than leaving a stalled bar up until the next
                // poll.
                if failure.owes_update_check() {
                    poller.check_for_update(&cadence).await;
                }
                if let Some(screen) = failure.screen {
                    screen.commit(poller.board.store);
                    poller.board.publish();
                }
            }
        }

        // The sleep, broken off for the hardware description or for the
        // scores of a list just opened, and taken up again where it was:
        // neither is a tick, and neither brings the next one forward.
        loop {
            match poller
                .board
                .sleep_until(deadline, &mut poller.hardware)
                .await
            {
                Slept::Tick => break,
                Slept::Hardware => poller.attend_hardware(&cadence).await,
                Slept::Lists { began_ms } => poller.refresh_open_list(&cadence, began_ms).await,
            }
        }
    }
}

/// Why [`Board::sleep_until`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slept {
    /// The loop should go round: the poll is due, or something a person
    /// asked for is.
    Tick,
    /// The hardware description wants looking at
    /// ([`Poller::attend_hardware`]), and the sleep is not over.
    Hardware,
    /// The list was opened by hand and the course has begun a pass over the
    /// lists for it ([`Poller::refresh_open_list`]). The sleep is not over.
    Lists { began_ms: Millis },
}

/// Say what is being polled — at start, and again whenever the configuration
/// changes it.
fn log_sources(sources: &[LeagueId], dropped: usize) {
    if sources.is_empty() {
        // Not an error: `league_sources` returns nothing when every sport is
        // switched off, and the panel's answer to that is the same as its
        // answer to a day with no games.
        crate::error!("poll: no sports enabled, nothing to poll");
    }
    if dropped > 0 {
        // Only a hand-written config gets here — every league the settings
        // page offers fits at once — so say which limit it hit.
        crate::error!(
            "poll: {} configured leagues past the first {} are not polled",
            dropped,
            MAX_SOURCES
        );
    }
    for source in sources {
        crate::debug!("poll: source {}", source.key.as_str());
    }
}

/// The configuration as a menu session a knob opens reads it.
fn menu_settings() -> Settings {
    crate::config::with(|config| Settings {
        leagues: config.enabled_leagues(),
        brightness: config.display.brightness,
    })
}

impl Poller {
    /// Ask the backend what this unit is, if an asking is due, and let the
    /// description's owner act on the answer and on the time.
    ///
    /// The request listens, as every request in this loop does. What comes
    /// before and after it does not:
    /// [`hardware::Sync::settle`](crate::hardware::Sync::settle) and
    /// [`answered`](crate::hardware::Sync::answered) may write flash, and the
    /// second may start the unit's panel, sensor and controls, all of it
    /// between two awaits.
    async fn attend_hardware(&mut self, cadence: &Cadence) {
        use scoreboard_hardware::sync::Answer;

        let Poller {
            board,
            client,
            buffer,
            hardware,
            ..
        } = self;
        // First, and before anything is asked: a description that has earned
        // its place goes to flash now. After a firmware image is confirmed
        // that is the one the trial ran on, held in memory until this line,
        // and it must not wait out a request that can take fifteen seconds
        // to fail.
        hardware.settle();
        if !hardware.asks() {
            return;
        }
        let asked = match url(
            &cadence.base_url,
            format_args!("/hw/{}", crate::storage::device_id()),
        ) {
            Ok(url) => {
                board
                    .hear(pin!(client.hardware(&url, &mut buffer[..])))
                    .await
            }
            Err(error) => Err(error),
        };
        match asked {
            Ok(fetched) => hardware.answered(Answer::from_response(fetched.status, fetched.body)),
            Err(error) => {
                // Not a failed poll, and not counted as one: the scores do
                // not depend on this request. Silence is an answer `sync`
                // has a rule for.
                crate::debug!(
                    "hardware: the backend was not asked or did not answer: {}",
                    describe(&error)
                );
                hardware.answered(Answer::Unanswered);
            }
        }
    }

    /// Run one OTA check, lending it everything it needs.
    ///
    /// The borrows are split out of `self` by hand because the check needs four
    /// disjoint fields at once and `&mut self` would lend all of them together.
    /// The board is among them, which is why a check is the one wait in this
    /// loop that does not listen.
    async fn check_for_update(&mut self, cadence: &Cadence) {
        let Poller {
            board,
            client,
            buffer,
            ota,
            ..
        } = self;
        crate::ota::check(
            crate::ota::Context {
                client,
                buffer,
                base_url: cadence.base_url.as_str(),
                store: &mut *board.store,
                publisher: &mut board.publisher,
            },
            ota,
        )
        .await;
        // The check publishes past the board, so this is where the course
        // learns what became of the panel: a list that was up has been taken
        // down by a progress bar, or has outlived its time unattended.
        self.board.publish();
    }

    /// Install the configured leagues if a command said they changed, and
    /// start over on them.
    ///
    /// Compared before anything moves, here as well as where the command was
    /// heard: two saves can land inside one tick and the second can undo the
    /// first. When the list did change, everything kept per source goes with
    /// it — the ETags are indexed by source and the indices just moved — and
    /// the course starts over, which is what makes the next tick fetch every
    /// list unconditionally, exactly as the first tick after boot does. The
    /// crest pool stays: its keys are league and team, not source index.
    fn install_sources(&mut self) {
        if !core::mem::take(&mut self.board.sources_changed) {
            return;
        }
        let LeagueSources { sources, dropped } = crate::config::with(DeviceConfig::league_sources);
        if sources.as_slice() == self.board.course.slate().sources() {
            return;
        }
        self.board.course.set_sources(&sources);
        self.etags = [const { None }; MAX_SOURCES];
        // Every failure on record is keyed to a source index that no longer
        // names the same league; the slate is empty now, so this drops them
        // all.
        self.warm.prune(self.board.course.slate());
        crate::debug!("poll: sources changed");
        log_sources(&sources, dropped);
    }

    /// One tick. `poller.py:394-437`, including the `finally`.
    async fn tick(&mut self, cadence: &Cadence) -> Result<Tick, PollError> {
        // Before anything commits: a pregame card built without the offset
        // shows no start time, and the first tick is the one most likely to
        // build one.
        if Instant::now() >= self.next_time_sync {
            self.sync_clock(cadence).await;
        }
        // After the sync, so the first tick after boot already knows the date.
        let clock = timesync::local_clock();
        crate::event::refresh(clock);

        // After the last request that is not the tick's own, and before the
        // course decides what this tick can leave out. A request nothing has
        // answered since, whichever it was, has to be followed by one that
        // can be: the watchdog resets a unit left waiting for three poll
        // intervals, and a board with a settled card and quiet leagues asks
        // nothing for longer than that. And a card fetched under another UTC
        // offset, set by hand or looked up, shows a start time that is wrong
        // now.
        let offset_moved = clock.utc_offset_s != self.utc_offset_s;
        self.utc_offset_s = clock.utc_offset_s;
        if link_is_waiting() || offset_moved {
            self.board.course.doubt();
        }

        let result = self.tick_inner(cadence).await;
        // Every exit path — success, empty slate, 404, or a failed request —
        // releases the spinner the skip this tick took was holding, so the
        // toast's lifetime is exactly the work it announced.
        let finished = self.board.course.finish();
        if finished.spinner_down {
            self.board
                .store
                .clear_toast_if_sticky(Instant::now().as_millis());
        }
        // Whether or not there was a spinner: a game chosen from the list
        // that could not be had gives the list back here.
        self.board.publish();

        // Doubt makes a tick ask for its game and its lists, but with no game
        // there may be neither: for the quiet period on a pinned board, for good
        // with no sport enabled. The clock is the one question every unit
        // has, so it is asked instead, and a healthy link gets to answer for
        // the request that is still waiting.
        if result.is_ok() && self.board.course.slate().current().is_none() && link_is_waiting() {
            self.sync_clock(cadence).await;
        }
        // Whether a tick that did not fail was a poll at all is the course's
        // to say: it knows if the fetch was held back for a knob.
        result.map(|()| finished.tick)
    }

    /// Ask the backend for the time and this unit's offset, and set when to
    /// ask again.
    async fn sync_clock(&mut self, cadence: &Cadence) {
        let delay = self
            .board
            .hear(pin!(timesync::sync(
                &mut self.client,
                &mut self.buffer,
                &cadence.base_url
            )))
            .await;
        self.next_time_sync = Instant::now() + delay;
    }

    /// The tick proper: ask the course what this tick is for, make the
    /// requests that takes, and tell it what came back.
    ///
    /// Every decision is the course's, and its docs give the order
    /// ([`Course`]); `scoreboard-model`'s tests drive it through the same
    /// calls with a stand-in for the network. What is here is the requests,
    /// and nothing between two of them that is not a question to the course.
    async fn tick_inner(&mut self, cadence: &Cadence) -> Result<(), PollError> {
        // The time as it is now, after the clock sync and not as it was when
        // the loop decided to tick: the sync is a request, and a skip can be
        // pressed or a knob can come to rest while it is out. Whatever has
        // been asked for by now is this tick's.
        let now = Instant::now().as_millis();
        let plan = self.board.course.begin(now, cadence.pace);
        // What the tick is about to fetch is on the panel while it does: the
        // chosen game loading, or the list an idle rotation passes through.
        self.board.publish();

        // Animation restamps are the store's, under the view-identity rule, so
        // moving the board needs no flag here.
        if let Some(lists) = plan.lists() {
            let passed = self.refresh_lists(cadence, lists).await;
            let Some(settled) = self.board.course.listed(plan, passed.is_ok(), now) else {
                // The plan needed the lists and every one of them failed.
                return passed;
            };
            // The rows the pass brought, or no list any more if it found a
            // game in play or a day with none.
            self.board.publish();
            match settled {
                Settled::Absent => {
                    crate::debug!("poll: the pinned game is in no list; its pin holds it");
                }
                Settled::Released => {
                    crate::debug!("poll: the pinned game has been gone too long; rotation resumes");
                }
                Settled::Stayed | Settled::AtTop => {}
            }
            let slate = self.board.course.slate();
            // A team whose crest could not be had is asked for afresh the next
            // time it plays.
            self.warm.prune(slate);
            if passed.is_ok() {
                // `poller.py:472-475` logged the merged-slate total alone.
                // Both numbers now: how many games the day lists, which is
                // what a knob walks, and how many of them the rotation visits.
                crate::debug!(
                    "poll: lists refreshed, sources {}, games {}, rotating {}",
                    slate.sources().len(),
                    slate.games(),
                    slate.rotating()
                );
            } else {
                // The pinned board's own pass, which its game's poll does not
                // wait on. Each league's failure has been logged already.
                crate::debug!("poll: no list could be had; the pinned game is polled all the same");
            }
        }

        match self.board.course.target() {
            Target::NoGames => {
                // `poller.py` committed this every tick. Committing only on
                // the transition is the same screen and one fewer redraw:
                // `no_games` is a static mode, so an unconditional commit
                // would wake core 1 out of its skip once a poll interval to
                // draw the identical frame.
                if self.board.store.mode() != Mode::NoGames {
                    self.board.store.set_mode(Mode::NoGames);
                    self.board.publish();
                }
                Ok(())
            }
            // Nothing is fetched under a knob that began to turn while this
            // tick was in flight; the tick its rest brings is moments away.
            // The course reports this one as no poll at all
            // (`Tick::HeldBack`).
            Target::Turning => Ok(()),
            // The card on the panel is new enough for a game with nothing new
            // to say, so nothing is asked for (`Tick::Idle`).
            Target::Settled => Ok(()),
            Target::Game(_) => self.poll_current(cadence).await,
        }
    }

    /// Bring the scores in a list that was just opened by hand up to date.
    ///
    /// The course has begun the pass ([`Course::begin_refresh`]), and it is a
    /// tick's in every way but one: it is not a tick. So it is no poll,
    /// whatever comes of it, and the sleep it broke off goes on to the same
    /// deadline.
    async fn refresh_open_list(&mut self, cadence: &Cadence, began_ms: Millis) {
        // A league that failed has been logged, and is the course's reason to
        // leave nothing out of the next tick.
        let fetched = self.refresh_lists(cadence, Lists::Changed).await.is_ok();
        self.board.course.listed(Plan::Refresh, fetched, began_ms);
        self.board.publish();
    }

    /// Fetch the lists the pass that is out asks for
    /// ([`Course::wants_list`]) into the slate. What the board does about the
    /// result is the course's ([`Course::listed`]).
    ///
    /// **A single source failing keeps its cached slate** — a dead league feed
    /// must not blank the others — and the pass only counts as failed when it
    /// asked for something and got nothing. One with no league to ask, or cut
    /// short before the first answer, has not failed.
    async fn refresh_lists(&mut self, cadence: &Cadence, lists: Lists) -> Result<(), PollError> {
        let Poller {
            board,
            client,
            etags,
            buffer,
            ..
        } = self;

        let mut had_any = false;
        let mut last_error = None;
        let sources = board.course.slate().sources().len();
        for (index, etag_slot) in etags.iter_mut().enumerate().take(sources) {
            let source = index as u8;
            if !board.course.wants_list(source, Instant::now().as_millis()) {
                continue;
            }
            let key = board.course.slate().sources()[index].key.clone();
            // A row this league sent and the slate had no room for has a place
            // now, and a 304 would never bring it.
            if board.course.slate().short_of_rows(source) {
                crate::debug!(
                    "poll: {} is short of rows, asking for all of it",
                    key.as_str()
                );
                *etag_slot = None;
            }
            let request = url(&cadence.base_url, format_args!("/{}/games", key.as_str()));
            let outcome = match request {
                Ok(url) => {
                    // The conditional request goes out on every refresh but the
                    // first. The stored value is the header verbatim, quotes
                    // included: the backend compares strings.
                    let conditional = match lists {
                        Lists::All => None,
                        Lists::Changed => etag_slot.as_deref(),
                    };
                    board
                        .hear_in_pass(pin!(client.game_list(&url, conditional, &mut buffer[..])))
                        .await
                }
                Err(error) => Some(Err(error)),
            };
            let Some(outcome) = outcome else {
                // Not reported to the course: it says nothing about the
                // league. The rest of the pass has no time left either.
                crate::debug!(
                    "poll: the pass for the list ended with {} out",
                    key.as_str()
                );
                break;
            };

            let had = match outcome {
                Ok(fetched) if fetched.status == 304 => {
                    // The cached slate stands. Worth a ring line of its own on
                    // top of the request log: a 304 is the ETag *working*, and
                    // the alternative reading of the same evidence — a list
                    // that never changes because the backend is stuck — looks
                    // identical from the panel.
                    crate::debug!("poll: {} list unchanged (304)", key.as_str());
                    true
                }
                Ok(fetched) => {
                    let etag = fetched.etag;
                    let mut update = board.course.update_source(source);
                    let decoded = WireFeed.list(fetched.body, &mut update);
                    let refused = update.refused();
                    drop(update);
                    if refused > 0 {
                        crate::error!(
                            "poll: {} games of {} skipped, their ids are over {} bytes",
                            refused,
                            key.as_str(),
                            LISTED_ID
                        );
                    }
                    match decoded {
                        Ok(()) => {
                            *etag_slot = etag;
                            true
                        }
                        Err(error) => {
                            // The source's entries are whatever decoded before
                            // the error; not storing the ETag is what makes the
                            // next refresh unconditional and self-healing.
                            *etag_slot = None;
                            let error = PollError::Decode(error);
                            crate::error!(
                                "poll: {} list did not decode: {}",
                                key.as_str(),
                                describe(&error)
                            );
                            last_error = Some(error);
                            false
                        }
                    }
                }
                Err(error) => {
                    crate::error!(
                        "poll: {} list refresh failed, keeping cached slate: {}",
                        key.as_str(),
                        describe(&error)
                    );
                    last_error = Some(error);
                    false
                }
            };
            board.course.list_answered(source, had);
            had_any |= had;
        }

        match last_error {
            Some(error) if !had_any => Err(error),
            _ => Ok(()),
        }
    }

    /// Re-fetch the game on screen and commit it.
    ///
    /// Every tick, **including static pre- and post-game screens**: that
    /// standing re-poll is what lets a pregame card notice its own pre→live
    /// flip mid-view rather than waiting for the next rotation. It does not
    /// flicker, because the store restamps the animation clock only when the
    /// displayed `(mode, game id)` changes.
    ///
    /// The board listens through all three of its requests, so a person can
    /// move it off this game while they are out. Each answer is therefore put to
    /// the course before anything is done with it, and one that arrives for a
    /// game the board has left is dropped: committing it would paint the game
    /// the person just turned away from.
    async fn poll_current(&mut self, cadence: &Cadence) -> Result<(), PollError> {
        let Poller {
            board,
            client,
            crests,
            buffer,
            ..
        } = self;
        let Target::Game(entry) = board.course.target() else {
            return Ok(());
        };
        // Copied out so the slate is free for the rest of the tick; the commit
        // needs the league's display name, and the answer is judged by the
        // other two.
        let source = entry.source;
        let league = entry.league.clone();
        let mut game_id = Text::<GAME_ID>::new();
        set_plain(&mut game_id, entry.id);
        let detail_url = url(
            &cadence.base_url,
            format_args!("/{}/games/{}", league.key.as_str(), game_id.as_str()),
        )?;

        // A decoded game and a crest are live at the same time, so the one
        // receive buffer is split for this phase. `split_at_mut` is what proves
        // the crest fetch cannot overwrite the game being committed — the rule
        // `api_client.py` stated in a docstring ("the parse must not await").
        let (detail_buffer, logo_buffer) = buffer.split_at_mut(poll::DETAIL_BYTES);

        // A request that fails leaves here by the `?`, and what that means for
        // a game chosen from the list is `Course::finish`'s to say.
        let fetched = board
            .hear(pin!(client.game_detail(&detail_url, detail_buffer)))
            .await?;
        let answer = match fetched {
            Some(_) => Answer::Found,
            // A 404 means the backend's scoreboard does not have the game:
            // it has left the day, or it is one the backend leaves out for a
            // while, as it does a baseball game that rain has stopped.
            None => Answer::Gone,
        };
        let (Verdict::Keep, Some(payload)) = (
            board.course.answered(source, game_id.as_str(), answer),
            fetched,
        ) else {
            defmt::debug!(
                "poll: {=str} dropped: {=str}",
                detail_url.as_str(),
                match answer {
                    Answer::Found => "the board moved on while it was out",
                    Answer::Gone => "gone (404)",
                }
            );
            board.answered_with_nothing_to_show();
            return Ok(());
        };
        let detail = WireFeed
            .detail(league.sport, payload)
            .map_err(PollError::Decode)?;

        // Abbreviations are present on every state of every sport, which is
        // what lets crests be fetched without knowing which kind of game this
        // is.
        let (away, home) = detail.abbreviations();
        let base = cadence.base_url.as_str();
        let key = league.key.as_str();
        // One statement each: a pinned request lives to the end of the
        // statement that made it, and the second fetch needs back what the
        // first one borrowed.
        let away = board
            .hear(pin!(crests.get(base, key, away, client, &mut *logo_buffer)))
            .await;
        let home = board
            .hear(pin!(crests.get(base, key, home, client, &mut *logo_buffer)))
            .await;
        let logos = Logos { away, home };
        if !board.course.on(source, game_id.as_str()) {
            // Nothing is wasted: both crests are in the pool for the next time
            // the board is on this game.
            defmt::debug!(
                "poll: the board moved on while {=str}'s crests were fetched",
                game_id.as_str()
            );
            board.answered_with_nothing_to_show();
            return Ok(());
        }

        // The config→snapshot seam: UI colours are model state, so whoever owns
        // the snapshot applies them, before its next commit.
        if let Some(colors) = settings::take_ui_colors() {
            board.store.set_ui_colors(colors);
        }
        board.store.commit_detail(
            &league,
            &detail,
            logos,
            Instant::now().as_millis(),
            timesync::local_clock(),
        );
        // Before the publish, which takes down the list this game was chosen
        // from: the one frame shows the game in its place.
        board
            .course
            .committed(source, game_id.as_str(), detail.state());
        board.publish();
        // After the publish: these two slots are now the ones core 1 draws
        // from, and must not be evicted until a later commit replaces them.
        crests.hold(logos);
        Ok(())
    }

    /// Spend the front of the idle window filling crest slots the rotation has
    /// not needed yet.
    ///
    /// Two decisions carry this, and both are about not being able to do harm:
    ///
    /// * **It never evicts** ([`CrestDirectory::prefetch`]). A warmed crest is
    ///   a guess, and a guess that displaced a crest the rotation was about to
    ///   draw would make the board slower in exactly the case the pool
    ///   expansion exists to fix. So a full pool ends the warming, for good —
    ///   which is also the right answer for a slate with more teams than the
    ///   pool holds.
    /// * **It gives up on what it cannot have.** A crest that keeps failing is
    ///   tried three times and then left alone
    ///   ([`scoreboard_model::prefetch`]), so one dead team never becomes the
    ///   thing the warmer proposes forever while the rest of the slate stays
    ///   cold.
    ///
    /// It learns who is playing from the rows of the games lists. A game listed
    /// without a row gives it nothing to do, and its crests are fetched when
    /// the board first reaches it.
    ///
    /// What it is *not* is a second poller. It commits nothing, publishes
    /// nothing and touches neither the store nor the failure tracker; the only
    /// state it changes is the crest pool and its own record of failures.
    ///
    /// `deadline` is the moment the next tick is due. Stopping there is what
    /// keeps the poll cadence exactly what it would be on a board that does no
    /// warming at all.
    async fn warm_crests(&mut self, cadence: &Cadence, deadline: Instant) {
        for _ in 0..WARM_FETCHES {
            // Both checks between fetches, not only before the first. The
            // board's is the latency bound — a press or a turn that wants the
            // tick loop gets it when the logo in flight lands, not when the
            // batch ends — and the next tick's time is what makes "the warmer
            // spends the front of the window" true rather than approximately
            // true. Nothing stops `poll_interval_seconds` being configured at
            // 1 s, and six fetches would not fit in that. That time is the
            // course's to say, because the idle list opens on a tick of its
            // own, ahead of the poll.
            let due = match self.board.course.wake(deadline.as_millis()) {
                Wake::Now => true,
                Wake::At(due_ms) => Instant::now().as_millis() >= due_ms,
            };
            if due || self.board.wants_tick() {
                return;
            }
            let Poller {
                board,
                client,
                crests,
                warm,
                buffer,
                ..
            } = self;
            let slate = board.course.slate();
            let Some(crest) = warm.next(slate, |league, abbreviation| {
                crests.holds(league, abbreviation)
            }) else {
                return;
            };
            let league_key = slate.sources()[usize::from(crest.source)].key.clone();
            let outcome = board
                .hear(pin!(crests.prefetch(
                    cadence.base_url.as_str(),
                    league_key.as_str(),
                    crest.abbreviation.as_str(),
                    client,
                    &mut buffer[..],
                )))
                .await;
            match outcome {
                Warm::Cached => {}
                // Nothing later in this window, or any window, can find room
                // either.
                Warm::Full => return,
                Warm::Failed => warm.missed(&crest),
            }
        }
    }
}

/// Whether a request has gone out that nothing has answered, that one or any
/// since: what the watchdog's gate counts from ([`poll::gate`]).
fn link_is_waiting() -> bool {
    let now_s = Instant::now().as_secs() as u32;
    crate::net::api_client::link().unanswered_s(now_s).is_some()
}

/// A timer for a time there may not be.
async fn alarm(at_ms: Option<Millis>) {
    match at_ms {
        Some(at_ms) => Timer::at(Instant::from_millis(at_ms)).await,
        None => core::future::pending().await,
    }
}

impl Board {
    /// Wait for a request, applying every command and every turn of the knob
    /// that arrives while it is out, and keeping the list's time.
    ///
    /// The request is borrowed pinned, not taken by value: a future passed
    /// into an `async fn` by value is stored in that function's state as well
    /// as its caller's, and the requests are the largest things in this task's
    /// arena (BUDGET.md, the 2026-08-17 addendum, measured the same shape in
    /// the HTTP server).
    async fn hear<T>(&mut self, mut request: Pin<&mut impl Future<Output = T>>) -> T {
        loop {
            if let Some(answer) = self.listen(request.as_mut(), None).await {
                return answer;
            }
        }
    }

    /// The same for a request in a pass over the lists, which gives up on it,
    /// with `None`, when the pass has to be over ([`Course::pass_ends`]).
    ///
    /// The course is asked again after everything that happens: a click puts
    /// the end off and a press brings it to now. The caller drops the
    /// request. The link clock keeps waiting on it, as on one that timed out,
    /// until something else is answered.
    async fn hear_in_pass<T>(
        &mut self,
        mut request: Pin<&mut impl Future<Output = T>>,
    ) -> Option<T> {
        loop {
            let ends_ms = self.course.pass_ends();
            if ends_ms.is_some_and(|ends_ms| Instant::now().as_millis() >= ends_ms) {
                return None;
            }
            if let Some(answer) = self.listen(request.as_mut(), ends_ms).await {
                return Some(answer);
            }
        }
    }

    /// Wait for the first thing to happen while a request is out, and deal
    /// with it unless it is the answer. `until_ms` is a time to look up at
    /// whatever else happens.
    ///
    /// Polled in this order on purpose. The request first, so an answer that
    /// is ready is taken before more input is applied to a board it may be
    /// about to repaint. Then the knob before the queue, because the driver
    /// reads the encoder before the switch: a turn and a press from the same
    /// 50 ms read reach the menu in the order the driver saw them. The clock
    /// last, so that a click that beat the end of the dwell counts.
    async fn listen<T>(
        &mut self,
        request: Pin<&mut impl Future<Output = T>>,
        until_ms: Option<Millis>,
    ) -> Option<T> {
        let wake_ms = [self.course.list_deadline(), until_ms]
            .into_iter()
            .flatten()
            .min();
        match select4(request, KNOB.wait(), COMMANDS.receive(), alarm(wake_ms)).await {
            Either4::First(answer) => return Some(answer),
            Either4::Second(position) => self.turned(position),
            Either4::Third(command) => self.apply(command),
            Either4::Fourth(()) => self.list_timeout(Instant::now().as_millis()),
        }
        None
    }

    /// The interruptible sleep between ticks.
    ///
    /// `asyncio.wait_for(self._wake.wait(), poll_interval_seconds)`, plus two
    /// things MicroPython did not need. Four rules:
    ///
    /// * **Only some commands wake the loop.** `skip()` and `skip_league()` set
    ///   `self._wake` because the whole point is to advance *now*;
    ///   `toggle_lock()` deliberately did not, because a lock changes nothing
    ///   that a tick would show. A menu keystroke is the same — it repaints
    ///   through the store and needs no poll — so applying it and going back to
    ///   sleep is both cheaper and closer to the original.
    /// * **An open menu caps the sleep.** `menu.py` checked its 10 s inactivity
    ///   timeout from the 50 ms button loop, a task that ran regardless. Here
    ///   the controller lives with its state's owner, and this task sleeps for a
    ///   poll interval — 30 s by default, three times the timeout. Without the
    ///   cap a user who walked away would leave the menu on the panel until the
    ///   next poll.
    /// * **A turning knob sets the next tick, and the poll interval waits for
    ///   it, for five seconds.** The tick is due when the knob has rested, not
    ///   before: a poll that came round mid-turn would fetch a game the hand
    ///   is passing over. A knob that does not rest holds the poll back only
    ///   until its turn is [`poll::TURN_HOLD_MS`] old; then the loop goes
    ///   round on its poll interval regardless, which is the update check at
    ///   its top as well as the poll. When to wake is the course's whole
    ///   decision ([`Course::wake`]), so that it is tested.
    /// * **An open list caps the sleep as an open menu does**, at its own
    ///   deadline, and one just opened by hand has its scores asked for.
    ///
    /// The deadline is passed in rather than derived here because the warmer
    /// runs between the tick and this, and spends part of the same window.
    ///
    /// Two things end the wait without ending the sleep: that pass for the
    /// list ([`Slept::Lists`]), and the unit's hardware description wanting
    /// attention, by its own clock or because it was nudged
    /// ([`Slept::Hardware`]). The caller comes back here with the same
    /// deadline when it has seen to either. A tick that is due is reported
    /// first, so neither can hold one back, and the list before the
    /// description, because somebody is reading it.
    async fn sleep_until(
        &mut self,
        deadline: Instant,
        hardware: &mut crate::hardware::Sync,
    ) -> Slept {
        loop {
            // Asked on every pass and not only when a timer fires: whatever
            // ended the last wait, a tick or a request before it may have
            // outlasted the menu's patience.
            let now = Instant::now();
            self.menu_timeout(now.as_millis());
            self.list_timeout(now.as_millis());
            if self.sources_changed {
                return Slept::Tick;
            }
            let due = match self.course.wake(deadline.as_millis()) {
                Wake::Now => return Slept::Tick,
                Wake::At(wake_ms) => Instant::from_millis(wake_ms),
            };
            if now >= due {
                return Slept::Tick;
            }
            let began_ms = now.as_millis();
            if self.course.begin_refresh(began_ms) {
                return Slept::Lists { began_ms };
            }
            let attend = hardware.wake_at();
            if attend.is_some_and(|attend| now >= attend) {
                return Slept::Hardware;
            }
            let until = [
                self.menu.deadline_ms().map(Instant::from_millis),
                self.course.list_deadline().map(Instant::from_millis),
                attend,
            ]
            .into_iter()
            .flatten()
            .fold(due, Instant::min);
            // One input at most, then round again: what it changed — a skip
            // armed, the knob's rest, the menu's deadline or the list's — is
            // what the top of this loop reads.
            match select4(
                Timer::at(until),
                KNOB.wait(),
                COMMANDS.receive(),
                crate::hardware::nudge(),
            )
            .await
            {
                Either4::First(()) => {}
                Either4::Second(position) => self.turned(position),
                Either4::Third(command) => self.apply(command),
                Either4::Fourth(()) => {
                    hardware.nudged();
                    return Slept::Hardware;
                }
            }
        }
    }

    /// Whether something is waiting on the tick loop: a skip is armed, a knob
    /// is turning and will want its game fetched the moment it stops, or the
    /// leagues changed and are waiting to be installed.
    fn wants_tick(&self) -> bool {
        self.sources_changed || self.course.due() != Due::Later
    }

    /// Let the list make the change its deadline is for, if that has come: the
    /// dwell is over, the idle list's page turns, or the list goes away.
    /// Publishing is what makes it ([`Course::show_list`]), and moves the
    /// deadline.
    fn list_timeout(&mut self, now_ms: Millis) {
        if self
            .course
            .list_deadline()
            .is_some_and(|deadline_ms| now_ms >= deadline_ms)
        {
            self.publish();
        }
    }

    /// Apply the menu's inactivity timeout.
    fn menu_timeout(&mut self, now_ms: Millis) {
        if !self.menu.active() {
            return;
        }
        let action = self.menu.check_timeout(self.store, now_ms);
        if self.menu.active() {
            return;
        }
        // Closed, and what a close leaves to do is the same whoever closed it:
        // publish, so the menu leaves the panel — an exit that changed nothing
        // used to skip that and stay drawn until the next tick — and save
        // whatever was chosen.
        crate::debug!("menu: input timeout, applying");
        self.act(action);
    }

    fn apply(&mut self, command: Command) {
        let now = Instant::now().as_millis();
        let action = match command {
            Command::ColorsChanged => {
                if let Some(colors) = settings::take_ui_colors() {
                    self.store.set_ui_colors(colors);
                    self.publish();
                    crate::debug!("poll: ui colours applied");
                }
                return;
            }
            Command::SourcesChanged => {
                self.sources_edited();
                return;
            }
            // The controller is the single dispatch point for the controls
            // whether or not the menu is open — `menu.py`'s arrangement, and
            // the reason the open/closed question is asked in exactly one
            // place.
            Command::Press(button, press) => {
                let enabled = crate::config::with(DeviceConfig::enabled_leagues);
                self.menu.press(button, press, enabled, self.store, now)
            }
            Command::KnobPress(press) => {
                self.menu
                    .knob(Knob::Press(press), menu_settings(), self.store, now)
            }
        };
        self.act(action);
    }

    /// The knob is at `position`: hand the controller however far that is from
    /// where it was last read.
    fn turned(&mut self, position: i32) {
        let clicks = self.knob.follow(position);
        if clicks == 0 {
            return;
        }
        let now = Instant::now().as_millis();
        let action = self
            .menu
            .knob(Knob::Turn(clicks), menu_settings(), self.store, now);
        self.act(action);
    }

    /// Do what the menu controller handed back.
    fn act(&mut self, action: Action) {
        match action {
            // `Handled` means the controller staged a menu change into the
            // store — open, cursor, toggle, a timeout restamp, or a close that
            // left everything as it was. None of it reaches the panel until
            // the store crosses the channel, so publish unconditionally: the
            // one arm that didn't left the menu running invisibly while every
            // button drove it (found on the first hardware unit with buttons).
            Action::Handled => self.publish(),
            Action::Skip => self.skip(SkipKind::Game),
            Action::SkipLeague => self.skip(SkipKind::League),
            Action::ToggleLock => self.toggle_lock(),
            Action::Turn(clicks) => self.walk(clicks),
            Action::Brightness(level) => {
                // Into the running configuration and nowhere else: the
                // brightness loop reads the setting there every 200 ms and is
                // the one owner of the panel's level, so this is the whole of
                // showing it. Flash waits for the session to close.
                let Ok(()) = crate::config::with_mut(|config| {
                    config.display.brightness = level;
                    Ok::<(), core::convert::Infallible>(())
                });
                // The row's new number is staged like any other menu change.
                // Nothing is logged here: a turn across the range is twenty
                // of these, and the save at the close names where it ended.
                self.publish();
            }
            Action::Save(changes) => {
                // The close is staged like every other menu change: publish
                // first, so the menu leaves the panel before the flash write
                // and the refetch that follow it.
                self.publish();
                self.save(changes);
            }
        }
    }

    /// A settings save says the `sports` section was written. Note it for the
    /// loop if the leagues it names are not the slate's.
    ///
    /// Compared before anything is asked for: the settings page resends the
    /// whole section whenever one switch in it was touched, and a save that
    /// leaves the list as it was must not blank the slate, drop the ETags and
    /// restart the rotation for nothing.
    fn sources_edited(&mut self) {
        let LeagueSources { sources, .. } = crate::config::with(DeviceConfig::league_sources);
        if sources.as_slice() != self.course.slate().sources() {
            self.sources_changed = true;
        }
    }

    /// Write what a closed menu session chose into the configuration and keep
    /// it: the settings page's path, entered from the other end.
    ///
    /// The order is `put_config`'s. The running configuration changes under
    /// the lock; the flash write happens outside it (`config::persist` — the
    /// lock is a critical section and a flash write parks core 1, BACKLOG
    /// 113); and only then is the loop told about the sources, so the list it
    /// polls is never newer than the one a reboot would read. One write for
    /// the whole session, however many rows it touched.
    fn save(&mut self, changes: Changes) {
        let Ok(leagues_changed) = crate::config::with_mut(|config| {
            if let Some(level) = changes.brightness {
                config.display.brightness = level;
            }
            Ok::<bool, core::convert::Infallible>(
                changes
                    .leagues
                    .is_some_and(|mask| config.set_enabled_leagues(mask)),
            )
        });
        if changes.leagues.is_some() && !leagues_changed {
            // The menu compared against the mask it opened with; a settings
            // save that landed mid-session can have written the same thing
            // first, and its own command told the loop already.
            crate::debug!("menu: leagues unchanged, the configuration already agrees");
        }
        if !leagues_changed && changes.brightness.is_none() {
            return;
        }
        if !crate::config::persist() {
            crate::error!("menu: the choice was applied but not saved");
        }
        if let Some(level) = changes.brightness {
            crate::debug!("menu: brightness {} saved", level);
        }
        if let (Some(mask), true) = (changes.leagues, leagues_changed) {
            crate::debug!("menu: leagues chosen, mask {:#x}", mask);
            self.sources_edited();
        }
    }

    /// Pin the board to its game, or release it. With the list up the press
    /// means the framed game instead, and the game is the answer to it: no
    /// toast.
    fn toggle_lock(&mut self) {
        let now = Instant::now().as_millis();
        if self.course.list_pressed(true, now) {
            self.publish();
            return;
        }
        let locked = self.course.toggle_pin();
        // Non-sticky, deliberately: a lock toast fired mid-skip has to
        // survive the skip tick's `clear_toast_if_sticky` teardown.
        self.store.set_toast(
            if locked {
                scoreboard_model::ToastKind::Lock
            } else {
                scoreboard_model::ToastKind::Unlock
            },
            false,
            now,
        );
        self.publish();
        crate::debug!("poll: rotation lock {}", locked);
        // `toggle_lock` did not set `self._wake`: the current game keeps
        // polling either way and there is nothing for a tick to do.
    }

    /// A knob turned with the menu closed: open the list of games, or move the
    /// frame of the one that is open ([`Course::turn`]).
    ///
    /// The list is the hand's answer, so there is no spinner. Nothing is
    /// fetched for the games it passes over: the game it rests on is fetched
    /// by the tick that follows the rest.
    fn walk(&mut self, clicks: i32) {
        self.course.turn(clicks, Instant::now().as_millis());
        self.publish();
    }

    /// A press that asks the rotation to advance.
    ///
    /// The accept/reject decision lives here rather than in the input task
    /// because it is about the poller's state, and `poller.py`'s `skip()` made
    /// it in the same place; the machine underneath is host-tested in
    /// `scoreboard-model`. An armed skip is what wakes the loop
    /// ([`Course::due`]); a rejected press does not — there is no work to do,
    /// and waking would turn a burst of presses into a burst of polls.
    ///
    /// With the list up, asking for the next game means the framed one, and
    /// is no skip.
    fn skip(&mut self, kind: SkipKind) {
        let now = Instant::now().as_millis();
        if kind == SkipKind::Game && self.course.list_pressed(false, now) {
            self.publish();
            return;
        }
        match self.course.skip(kind) {
            // The sticky spinner is owned by the tick that consumes this, and
            // torn down on every path out of it.
            SkipVerdict::Armed => {
                self.store
                    .set_toast(scoreboard_model::ToastKind::Spinner, true, now);
            }
            // Rejected, not queued: dim the visible toast one cycle so the
            // press is acknowledged without advancing the rotation twice.
            SkipVerdict::Rejected => self.store.pulse_toast(now),
        }
        self.publish();
    }

    /// The backend answered this poll, and the answer is putting nothing on
    /// the panel: its game is not on the backend's scoreboard, or the board
    /// left that game while the request was out.
    ///
    /// If the error screen is up, this is what takes it down. The backend
    /// can be reached again, the loop is about to count this poll as the end
    /// of the outage, and no game is coming to replace the screen: a pin
    /// holding a game through a rain delay gets a 404 at every poll for as
    /// long as the delay lasts. What goes back up is the game screen the
    /// error went up over ([`Store::lift_error`]).
    fn answered_with_nothing_to_show(&mut self) {
        if self.store.lift_error() {
            self.publish();
        }
    }

    /// Put the store on the panel, with the list as it stands now.
    ///
    /// Everything this loop publishes goes through here, because the list has
    /// to be brought up to date before each one, and because this is also how
    /// the course finds out that another screen has taken the panel, and what
    /// time it is.
    fn publish(&mut self) {
        self.course.show_list(
            self.store,
            timesync::local_clock(),
            Instant::now().as_millis(),
        );
        self.publisher.publish(self.store.snapshot());
    }
}
