//! The poller's pure half: what a failure means, when a skip is accepted, and
//! how big a receive buffer has to be.
//!
//! [`Slate`](crate::Slate) already owns the rotation and [`Store`] owns the
//! commits, so what is left of `poller.py` splits cleanly in two. The sockets,
//! the ETags and the sleep are the app's — they are I/O. Everything here is a
//! decision the app *makes* about that I/O, and every one of them is a decision
//! a firmware bug hides in, so they live where a desktop can run them (SPEC §2's
//! crate-boundary rule).
//!
//! Six things, then:
//!
//! - [`PollError`] and [`friendly`] — `_friendly_error`'s mapping onto the four
//!   lines the panel has room for.
//! - [`FailureTracker`] — `MAX_FAILURES`, the streak, and the "failing for N m"
//!   line. **There is no exponential backoff**, here or in `poller.py`: the
//!   sleep is always `poll_interval_seconds`. A scoreboard that has been failing
//!   for an hour should recover within one interval of the backend returning,
//!   not within an hour.
//! - [`SkipMachine`] — the arm/reject/in-flight rules a button press meets,
//!   and [`TurnSettle`], a knob's counterpart: when a turn has stopped and is
//!   owed a fetch.
//! - [`Pacer`] — what a tick does to the slate before it polls: refresh the
//!   lists, move the board, both, or neither; and which leagues' lists can be
//!   left for longer.
//! - [`Course`] — those three and the [`Slate`](crate::Slate) put together:
//!   every decision the poll loop makes between two requests, so that the
//!   loop itself is requests and nothing else.
//! - [`gate`] and [`setup_retry`] — when the device may conclude its network
//!   is gone and reset itself to rejoin: the watchdog's verdict in station
//!   mode, over [`LinkClock`]'s evidence, and setup mode's retry of a
//!   configured network nobody is fixing.
//!
//! plus [`RESPONSE_BYTES`] and its split, which is a decision about the *wire*
//! and belongs next to the code that reads it.

use scoreboard_wire::{DecodeError, GameState};

use crate::browse::{
    self, Browse, IDLE_LIST_MS, IDLE_MIN_ROTATION_MS, Idle, LIST_PATIENCE_MS, Rest,
};
use crate::feed::LeagueId;
use crate::slate::{Entry, ListedId, MAX_SOURCES, Settled, Slate, SourceUpdate, listed_id};
use crate::snapshot::{ERROR_LINES, LINE, Millis, SLATE_DWELL_MS, SetupReason};
use crate::sports::LocalClock;
use crate::store::Store;
use crate::text::{Text, set_capped, set_line, set_plain, write_args};

// ---------------------------------------------------------------------------
// Receive buffer sizing
// ---------------------------------------------------------------------------

/// The one receive buffer every backend response lands in.
///
/// `api_client.py:22-27` picked 4 KB and justified it as "~3.5× the largest
/// body (24×24 RGB565 logo = 1,152 B)". The constant is right and the
/// derivation is not: **the games list is the largest body, not the logo**, and
/// it is the only one that scales with anything.
///
/// The format alone does not bound it to this buffer: 255 games with a row
/// each ([`games`](scoreboard_wire::games)) would be nearly four times its size. The
/// backend does, by leaving rows out until the body is no larger than this
/// buffer less [`MAX_HEADER_BLOCK`] (its own tests hold the two sides' numbers
/// equal). It never has to leave out a game: ESPN game ids are nine digits
/// across every league the corpus covers ([`MAX_GAME_ID_BYTES`], asserted
/// against it), so:
///
/// | | bytes |
/// |---|---:|
/// | list body with no rows at the format's ceiling: `2 + 255 × (3 + 9)` | 3,062 |
/// | list body as the backend caps it | 3,584 |
/// | HTTP response header block, measured against the deployed backend | 386 |
/// | **worst case** | **3,970** |
/// | [`RESPONSE_BYTES`] | 4,096 |
/// | spare | 126 |
///
/// The header block counts because reqwless reads headers and body into the
/// same caller-owned buffer — it parses the headers in place, then moves the
/// body down to the front — so the peak is their sum, not the larger of the
/// two. 386 B is what `pico-scoreboard-api-dgrantpete.fly.dev` sends today
/// (status line, content-type, ETag, two `vary`s, CORS, content-length, date,
/// server, two `via`s and a Fly request id); [`MAX_HEADER_BLOCK`] is the
/// allowance.
///
/// Overflow is loud, not silent: reqwless answers `BufferTooSmall`, which
/// reaches the panel as an error screen. `api_client.py` promised the same
/// ("readinto will fail loudly") for the same reason.
pub const RESPONSE_BYTES: usize = 4096;

/// The receive buffer's front half, during a game-detail poll.
///
/// A detail and a crest are live *at the same time* — the commit needs the
/// decoded game and both crest handles — so the buffer is split for that phase
/// rather than used whole. A list refresh and a detail poll never overlap
/// (`_refresh_lists` completes before `_poll_current`), so the list gets all of
/// it and this split costs nothing.
///
/// 2,048 B against a corpus maximum of 221 B (hockey's `empty_net`) and a
/// computed worst case near 800 B (a soccer live game carrying a 255-byte
/// commentary line; a hockey live game with 16 goals and a 255-byte play line
/// is ≈ 460 B), plus the header block.
pub const DETAIL_BYTES: usize = 2048;

/// The receive buffer's back half: one 24×24 RGB565 crest, 1,152 B, plus the
/// header block. 510 B spare.
pub const LOGO_BYTES: usize = RESPONSE_BYTES - DETAIL_BYTES;

/// Allowance for an HTTP response's status line and headers. Measured at 386 B
/// against the deployed backend; this is 1.3× that, and an intermediary that
/// exceeds it fails the request loudly rather than truncating a body.
pub const MAX_HEADER_BLOCK: usize = 512;

/// The longest game id the corpus carries. Asserted, not assumed — see
/// [`RESPONSE_BYTES`], which is derived from it.
pub const MAX_GAME_ID_BYTES: usize = 9;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// An error code from a backend error body — `{"error": "not_found"}`.
pub const ERROR_CODE: usize = 32;

/// The kind line, the first of the four the error screen shows.
pub const ERROR_KIND: usize = 16;

/// Both detail lines' worth of text, before it is split.
pub const ERROR_DETAIL: usize = 64;

/// Characters per error-screen line — one line of `spleen_5x8` across the
/// panel, which is what `poller.py` sliced at.
pub const DETAIL_LINE_CHARS: usize = 25;

/// The title `set_error` is always called with. The *kind* is a line, not the
/// title: the title says which subsystem failed and the kind says how.
pub const ERROR_TITLE: &str = "API ERROR";

/// Polls that must fail in a row before the panel says so.
///
/// `poller.py:243`. Five polls is 2.5 minutes at the default 30 s interval —
/// long enough that a backend restart or a Wi-Fi hiccup passes unremarked, short
/// enough that a genuinely dead feed does not leave a stale score on the wall.
pub const MAX_FAILURES: u32 = 5;

/// Why a request did not produce a payload.
///
/// The transport half of `_friendly_error`'s `isinstance` chain, as a type.
/// MicroPython matched on `asyncio.TimeoutError`, `ApiError`, `DeserializeError`
/// and `OSError` in that order and fell through to the exception's class name;
/// the fall-through arm has no counterpart here because this enumerates every
/// case, which is the point of doing it with an enum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollError {
    /// The 15 s request timeout expired. `asyncio.TimeoutError`.
    Timeout,
    /// A 4xx or 5xx. `code` is the error body's `error` field — error bodies are
    /// always JSON, whatever the `Accept` header asked for — or
    /// `unknown_error` when the body was not a JSON object.
    Http { status: u16, code: Text<ERROR_CODE> },
    /// The payload was not the wire format. `DeserializeError`.
    Decode(DecodeError),
    /// Everything `OSError` covered: DNS, connect, the socket, and the framing
    /// of the response around the body.
    Transport(Transport),
}

/// The transport failures, named rather than left as an errno.
///
/// `str(OSError)` gave `[Errno 113] EHOSTUNREACH`, which is 24 characters of
/// which four are useful on a 25-character line. These say the same thing in
/// the words the owner of a scoreboard could act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// The backend's name did not resolve.
    Dns,
    /// No TCP connection.
    Connect,
    /// The connection dropped mid-request.
    Io,
    /// A response that is not HTTP, or headers that did not fit
    /// [`MAX_HEADER_BLOCK`].
    Framing,
    /// The body did not fit the receive buffer. See [`RESPONSE_BYTES`].
    TooLarge,
    /// `api.url` is not a URL. Reachable only from a hand-written config.
    BadUrl,
}

impl Transport {
    pub const fn detail(self) -> &'static str {
        match self {
            Transport::Dns => "cannot resolve backend",
            Transport::Connect => "cannot reach backend",
            Transport::Io => "connection lost",
            Transport::Framing => "bad http response",
            Transport::TooLarge => "response too large",
            Transport::BadUrl => "api url is not valid",
        }
    }
}

impl PollError {
    /// A 4xx/5xx whose body named no error code.
    pub fn http(status: u16, code: &str) -> PollError {
        let mut text = Text::new();
        set_plain(
            &mut text,
            if code.is_empty() {
                "unknown_error"
            } else {
                code
            },
        );
        PollError::Http { status, code: text }
    }
}

// ---------------------------------------------------------------------------
// Supervision: what the watchdog is allowed to conclude
// ---------------------------------------------------------------------------

/// Poll intervals a request may wait for an answer before the link is presumed
/// dead.
///
/// Three, so a single failed poll and its retry both pass unremarked. At the
/// default 30 s interval that is 90 s — long enough that a Wi-Fi hiccup or a
/// backend restart never reaches it, short enough that a scoreboard which has
/// genuinely fallen off the network is back within two minutes of trying to use
/// it.
pub const SILENCE_INTERVALS: u32 = 3;

/// The link's evidence, as the API client observes it: when something last
/// answered, and since when the oldest request still without an answer has been
/// waiting. Uptime seconds throughout.
///
/// # Waiting, not silence
///
/// The gate's first two versions measured *silence* — seconds since anything
/// answered. That reads a poller that did not **ask** exactly like a link that
/// did not **answer**, and the poller has three legitimate reasons to ask
/// nothing for longer than the gate's patience:
///
/// - **An empty slate.** With no game in any enabled league the tick makes no
///   request, and the lists refresh only once per `game_rotation_seconds` — so
///   any rotation more than twice the poll interval read as a dead link on
///   every day without a game, and all winter on an MLB-only unit.
/// - **No sports enabled.** The only requests left are the daily clock sync and
///   the hourly update check.
/// - **No usable `api.url`.** [`Transport::BadUrl`] is decided before anything
///   touches the network.
///
/// None of the three could bite while the gate was opt-in. Making it
/// unconditional on fleet builds (2026-10-14, BACKLOG 69) would have turned each
/// into a reboot loop, so the clock now starts when a request **leaves** and
/// stops when anything **answers**: a poller that is quiet by design is never
/// waiting, and a link that has died is caught by the first request sent into
/// it.
///
/// # Leaving, answering, and keeping the earliest
///
/// A request leaves when the client hands a parsed URL to DNS and TCP — which is
/// why [`withdraw`](LinkClock::withdraw) exists: the client cannot tell a URL
/// that will not parse from one that will until it has already announced the
/// request, and a request that never left is not evidence of anything.
///
/// A request is answered when a status line and headers arrive, whatever the
/// status: a 404 and a 500 prove the link as well as a 200 does (BACKLOG 70).
/// A streamed body is one request per read, so a transfer that stalls part-way
/// waits like any other request and a slow one that keeps moving never does.
///
/// A request that fails leaves the clock running, and the next one does **not**
/// restart it. The gate measures the *oldest* unanswered request, so a dead
/// link's patience runs from the first request sent into it rather than being
/// reset by every retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LinkClock {
    last_answer_s: Option<u32>,
    waiting_since_s: Option<u32>,
}

impl LinkClock {
    /// Nothing asked, nothing answered.
    pub const fn new() -> LinkClock {
        LinkClock {
            last_answer_s: None,
            waiting_since_s: None,
        }
    }

    /// A request is about to leave. Starts the clock unless an older request
    /// is still waiting, and returns whether this call started it — the one
    /// fact [`withdraw`](LinkClock::withdraw) needs.
    #[must_use = "a request that turns out never to have left must withdraw what it started"]
    pub fn ask(&mut self, now_s: u32) -> bool {
        if self.waiting_since_s.is_some() {
            return false;
        }
        self.waiting_since_s = Some(now_s);
        true
    }

    /// The request [`ask`](LinkClock::ask) announced never left — its URL did
    /// not parse, which reqwless decides before it touches the network. Takes
    /// the stamp back only if that `ask` made it: an older request that is still
    /// waiting keeps its claim.
    pub fn withdraw(&mut self, started: bool) {
        if started {
            self.waiting_since_s = None;
        }
    }

    /// Something answered at the HTTP layer. Every waiting request has its
    /// answer, because the only question any of them was evidence for — is the
    /// link alive — just got one.
    pub fn answer(&mut self, now_s: u32) {
        self.last_answer_s = Some(now_s);
        self.waiting_since_s = None;
    }

    /// Seconds since anything answered, or `None` if nothing ever has.
    pub fn since_answer_s(&self, now_s: u32) -> Option<u32> {
        self.last_answer_s.map(|at| now_s.saturating_sub(at))
    }

    /// How long the oldest unanswered request has been waiting, or `None` when
    /// nothing is.
    pub fn unanswered_s(&self, now_s: u32) -> Option<u32> {
        self.waiting_since_s.map(|at| now_s.saturating_sub(at))
    }
}

/// What the poller knows about the network, for the watchdog's health gate.
///
/// # The failure this exists for
///
/// BACKLOG 69: the bench unit fell off the Wi-Fi overnight and **kept rendering
/// at a perfect 20 FPS**. No link-down event fired — embassy-net still believed
/// its IPv4 configuration was up — so a frame counter, which is the obvious
/// thing for a render-loop watchdog to read, proved nothing at all. The poller
/// is the only part of the firmware that finds out, because it is the only part
/// that talks to anything. The same failure took a friend's unit off the air
/// three times on 2026-10-12/13, each time until somebody pulled the plug.
///
/// # Three clocks, and only one of them may starve a watchdog
///
/// [`unanswered_s`](Health::unanswered_s) is the *link's* clock,
/// [`since_success_s`](Health::since_success_s) is the *backend's*, and
/// [`since_answer_s`](Health::since_answer_s) is a record of the last time the
/// link was proved. Conflating the link with the backend was the gate's first
/// version, and it was wrong in a way that took a live outage to see clearly: a
/// backend that is up and returning 500s, or a path that 404s, is a **working
/// network**, and rebooting the device over it gives a reboot loop for as long
/// as the outage lasts. MicroPython showed the error screen and sat there,
/// which is the better behaviour. Keying on time since the last answer was the
/// second version, and it was wrong the other way — see [`LinkClock`].
///
/// So the gate keys on `unanswered_s` alone. The streak still exists, still
/// counts, and still puts [`ERROR_TITLE`] on the panel at [`MAX_FAILURES`] —
/// it just never starves anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Health {
    /// Consecutive failed ticks. Zero means the last tick succeeded. Drives the
    /// error screen; deliberately **not** an input to [`gate`].
    pub streak: u32,
    /// Seconds since a poll last completed end to end — fetched, decoded and
    /// committed. `None` if that has never happened.
    pub since_success_s: Option<u32>,
    /// Seconds since the backend last **answered at the HTTP layer**, whatever
    /// it said. `None` if it never has.
    ///
    /// Not a gate input any more — a quiet poller lets it grow without bound,
    /// which is [`LinkClock`]'s whole argument. What still reads it is the OTA
    /// confirm, whose question really is "has the backend answered at all this
    /// boot".
    pub since_answer_s: Option<u32>,
    /// How long the oldest request still without an answer has been waiting.
    /// `None` when nothing is — including a poller with nothing to ask.
    ///
    /// "Answered" means a response reached the client: a status line and
    /// headers, any status, including a 404 or a 500 and including a body that
    /// then fails to decode. All of them prove DNS resolved, TCP connected and
    /// bytes crossed in both directions — which is the whole question the
    /// watchdog is asking.
    ///
    /// **Why the HTTP layer and not TCP.** A connection *refused* is, in
    /// principle, equally good evidence: a RST came back, so something is alive
    /// out there. It is not usable evidence here, for two measured reasons.
    /// embassy-net answers `ConnectionReset` for a refused connect and for an
    /// exhausted socket pool alike, so the firmware's `Transport::Connect`
    /// already cannot tell them apart. And on the bench, pointing `api.url` at a
    /// closed port produced a *timeout*, not a connect error at all — so a gate
    /// keyed on "refused" would have starved in exactly the case it was written
    /// to exempt. The discrimination is not there to key on.
    ///
    /// Against the deployed backend the distinction is nearly vacuous anyway: a
    /// dead app behind Fly's edge answers 502, which is an HTTP answer. The
    /// residual is a hand-typed `api.url` that parses and points at a
    /// reachable-but-refusing address, which reads as link death and resets the
    /// device every couple of minutes — a misconfiguration, explained at
    /// `/api/logs/previous` and fixable from the settings page between resets.
    /// An `api.url` that does not parse at all never sends anything, never
    /// waits, and shows its error screen instead.
    pub unanswered_s: Option<u32>,
}

impl Health {
    /// Nothing has happened yet.
    pub const fn new() -> Health {
        Health {
            streak: 0,
            since_success_s: None,
            since_answer_s: None,
            unanswered_s: None,
        }
    }
}

impl Default for Health {
    fn default() -> Health {
        Health::new()
    }
}

/// Why the health gate refused to feed the watchdog. `None` is a healthy
/// device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unhealthy {
    /// Core 1's frame counter did not move across a whole feed interval. A
    /// *quiet* render loop is not a stalled one — an idle screen skips every
    /// frame and still counts ticks — so this really is "the loop stopped".
    RenderLoopStalled,
    /// A request has waited [`SILENCE_INTERVALS`] poll intervals for an answer
    /// and nothing at all has answered meanwhile. The BACKLOG 69 failure;
    /// `seconds` is how long the oldest request had waited.
    LinkSilent { seconds: u32 },
}

impl Unhealthy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Unhealthy::RenderLoopStalled => "render loop stalled",
            Unhealthy::LinkSilent { .. } => "link silent",
        }
    }
}

/// Decide whether the watchdog has earned a feed.
///
/// `ticked` is whether core 1's frame counter moved since the last check.
/// `poll_interval_s` is `None` in **setup mode**, where there is no poller by
/// design — gating on its health there would reset the device every few seconds
/// while somebody was typing a Wi-Fi password into the settings page, so only
/// the render loop counts.
///
/// There is no fallback for a clock that has never started. A device that has
/// sent nothing has proved nothing either way, and the first request it sends
/// starts the count — so a unit that joins a network and finds it already dead
/// starves [`SILENCE_INTERVALS`] intervals after its first poll, which is the
/// same patience a running one gets.
///
/// # What this no longer catches, and why that is acceptable
///
/// Silence also caught a poller that had *stopped*: a task wedged somewhere
/// stopped being answered because it stopped asking. Keyed on waiting
/// requests, a poller wedged outside a request is never waiting and is fed.
/// The loss is bounded by the shape of the poll loop rather than by anything
/// here: every `await` in it is a request (under the client's 15 s timeout, and
/// under this clock), a streamed download (read by read under this clock, and
/// under its own ceiling), a timer, or a command channel raced against a timer.
/// There is nothing left for it to wedge on that this clock does not see. A
/// hang of the whole executor stops the feeder task with it, and the hardware
/// watchdog needs no gate for that.
pub fn gate(ticked: bool, poll_interval_s: Option<u32>, health: &Health) -> Option<Unhealthy> {
    if !ticked {
        return Some(Unhealthy::RenderLoopStalled);
    }
    let poll_interval_s = poll_interval_s?;
    let waiting = health.unanswered_s?;
    if waiting > SILENCE_INTERVALS.saturating_mul(poll_interval_s) {
        return Some(Unhealthy::LinkSilent { seconds: waiting });
    }
    None
}

// ---------------------------------------------------------------------------
// An image that has not been confirmed: when to keep it, when to give it up
// ---------------------------------------------------------------------------

/// How long core 1 must have been ticking, without a gap, before an
/// unconfirmed image is confirmed.
///
/// 30 s, and it is a floor rather than the binding constraint. On a healthy
/// station-mode device the rest of [`confirm`] is satisfied by the *first
/// poll answer*, which lands after provisioning (a join is <= 20 s by
/// default) plus a tick — so this number really decides the AP-mode case,
/// where there is no poller and no answer to wait for.
///
/// Three things set it:
///
/// * It is more than three times the bootloader's 8 s watchdog, so an image
///   that feeds the watchdog for a while and *then* wedges still has to
///   survive three full watchdog windows before it is called good.
/// * It comfortably covers a normal join, so a healthy update is confirmed
///   because it worked rather than because a timer expired.
/// * It is short enough that the trial window does not straddle an ordinary
///   evening's worth of opportunities to unplug the thing.
pub const CONFIRM_MIN_UPTIME_S: u32 = 30;

/// When to confirm on the weaker evidence, and why there is a deadline at all.
///
/// The strong evidence is a poll answer, and that is right — the failure worth
/// catching is an image whose networking is broken. But "the backend is
/// unreachable" and "this image is broken" look identical from the device, and
/// one that never confirms is not neutral: it is **armed**. The next power
/// cut, days later, silently reverts a perfectly good image, and the owner sees
/// an unexplained downgrade with nothing in any log tying it to the outage.
///
/// So after ten minutes of an image that boots, renders and has brought its
/// network up, [`confirm`] says yes on that evidence alone
/// ([`Evidence::Deadline`]). Reverting would not have fixed an unreachable
/// backend, and an update that quietly un-installs itself a week later is
/// worse than one that is kept.
///
/// **Since the health gate became mandatory on every unit that can be in a
/// trial at all (2026-10-14), this deadline is reachable only by a trial that
/// has not sent a request** — the quiet pollers [`gate`] deliberately leaves
/// alone: no sports enabled, or an `api.url` that does not parse. A trial
/// whose requests go unanswered starves at about three poll intervals, long
/// before ten minutes, and the bootloader reverts it.
///
/// That is a choice, not an oversight, and it is the opposite of the argument
/// above for this one case. The two ways to be wrong are not symmetric on a
/// fleet nobody can touch: an image with broken networking that confirms here
/// can never take another update, and gets fixed with a USB cable in a friend's
/// living room; a good image reverted over an outage in its first minute leaves
/// the unit on its old, working image, visible in the backend's request log,
/// and gets fixed by publishing a new version string. The window is also
/// narrow — a trial boots seconds after a download that worked, and needs only
/// one answer.
///
/// **And since units take their wiring from a description (2026-12-21), it is
/// reachable only by an image that is driving a display from one.** An image
/// that boots, renders and has a network, and drives no panel, is not one to
/// keep in place of firmware that did: [`Wiring::Revert`] comes at five
/// minutes, before this.
pub const CONFIRM_DEADLINE_S: u32 = 600;

/// What the unit's hardware description says about the image running it.
///
/// This crate knows nothing of descriptions. The firmware asks
/// `scoreboard_hardware::sync::image_trial`, which is where the rule and its
/// two durations live, and hands the answer over as one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wiring {
    /// The image has driven a display from the unit's description for long
    /// enough, or is not one a description is asked about: it is not on
    /// trial.
    Clear,
    /// Not yet: no display driven so far and time still to start one, or one
    /// that has not been driven for long enough.
    Wait,
    /// A trial image that has had its time and drives no display: it found
    /// no description, or its hardware did not start, or what it was
    /// described as has no panel. The firmware it replaced drove the panel,
    /// and is one reset away.
    Revert,
}

/// What the watchdog's feeder knows, at one feed, about an image the
/// bootloader has not yet been told to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unconfirmed {
    /// Core 1's frame counter has failed to move across a feed interval at
    /// some point this boot. Not "is ticking now" but "has never stopped":
    /// an image that stuttered once and recovered is not one to make
    /// permanent.
    pub ever_stalled: bool,
    pub uptime_s: u32,
    /// The network phase resolved: the unit joined its network, or fell back
    /// to its access point.
    pub provisioned: bool,
    /// Whether the backend has answered at the HTTP layer at all this boot
    /// ([`Health::since_answer_s`]). `None` in setup mode, where there is no
    /// poller and so no answer to wait for.
    pub answered: Option<bool>,
    pub wiring: Wiring,
}

/// What an image was confirmed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Evidence {
    /// Everything asked of it: the backend answered, or the unit is in setup
    /// mode and nothing was asked of the backend.
    Whole,
    /// No backend answer by [`CONFIRM_DEADLINE_S`], and everything else.
    Deadline,
}

/// What to do about an unconfirmed image at this feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    /// Not yet. Go on feeding, as far as this decision goes; [`gate`] has its
    /// own say.
    Wait,
    /// Tell the bootloader to keep it.
    Now(Evidence),
    /// Stop feeding the watchdog for good: the reset puts the previous image
    /// back.
    GiveUp,
}

/// Decide whether an unconfirmed image is kept.
///
/// It is confirmed when all of these hold: core 1 has never missed a feed
/// interval, for at least [`CONFIRM_MIN_UPTIME_S`]; the network phase has
/// resolved; a display is being driven from the unit's description
/// ([`Wiring::Clear`]); and the backend has answered, or the unit is in setup
/// mode, or [`CONFIRM_DEADLINE_S`] has come without an answer.
///
/// The description's say comes first in both directions. Nothing else
/// confirms an image that is driving nothing, however healthy the rest of it
/// is: once confirmed it could not be taken back, and the firmware it
/// replaced drove the panel. And [`Wiring::Revert`] gives the image up
/// whatever else is true of it.
pub fn confirm(image: &Unconfirmed) -> Confirm {
    match image.wiring {
        Wiring::Revert => return Confirm::GiveUp,
        Wiring::Wait => return Confirm::Wait,
        Wiring::Clear => {}
    }
    if image.ever_stalled || image.uptime_s < CONFIRM_MIN_UPTIME_S || !image.provisioned {
        return Confirm::Wait;
    }
    match image.answered {
        None | Some(true) => Confirm::Now(Evidence::Whole),
        Some(false) if image.uptime_s >= CONFIRM_DEADLINE_S => Confirm::Now(Evidence::Deadline),
        Some(false) => Confirm::Wait,
    }
}

// ---------------------------------------------------------------------------
// Setup mode: when to give the configured network another chance
// ---------------------------------------------------------------------------

/// How long setup mode waits with nobody using the portal before it reboots to
/// try the configured network again.
///
/// Five minutes, set from both ends. Long enough for somebody who has just
/// noticed the setup screen to join the access point from a phone, find the
/// page and type a password — and every lease the portal grants and every
/// request it serves restarts the count, so this only has to cover the pauses
/// between a person's actions, not the whole session. Short enough that the
/// case it exists for costs minutes rather than days: a power cut takes the
/// router and the scoreboard down together, the scoreboard boots faster,
/// spends its three join attempts against a router that is not up yet, and
/// before this sat in setup mode until somebody power-cycled it.
pub const SETUP_RETRY_IDLE_S: u32 = 5 * 60;

/// Decide whether a device in setup mode should reboot and try its configured
/// network again. Returns how long the portal has been idle when it should.
///
/// `reason` is why setup mode was entered. Only the two that mean "there is a
/// network and it did not work" ever retry. [`SetupReason::NoConfig`] has
/// nothing to retry, and rebooting it would only take the access point away
/// from whoever is about to set it up. [`SetupReason::BadAuth`] retries even
/// though a wrong password does not fix itself, because the reason is sticky
/// across the three attempts: one rejection from a router that is still
/// starting up marks the whole boot `bad_auth`. Retrying a password that
/// really is wrong costs one round of attempts every five minutes, and only
/// while nobody is at the portal to fix it.
///
/// `entered_s` is when setup mode began and `last_activity_s` when the portal
/// last granted a DHCP lease or served an HTTP request, both in uptime seconds.
/// The idle time runs from whichever is later, so a person's arrival restarts
/// it and the device is never pulled out from under someone using it.
pub fn setup_retry(
    reason: SetupReason,
    entered_s: u32,
    last_activity_s: Option<u32>,
    now_s: u32,
) -> Option<u32> {
    if reason == SetupReason::NoConfig {
        return None;
    }
    let quiet_since = last_activity_s.map_or(entered_s, |at| at.max(entered_s));
    let idle = now_s.saturating_sub(quiet_since);
    (idle >= SETUP_RETRY_IDLE_S).then_some(idle)
}

/// The two strings `_friendly_error` returns: what went wrong, and the detail
/// under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Friendly {
    pub kind: Text<ERROR_KIND>,
    pub detail: Text<ERROR_DETAIL>,
}

/// Map an error onto the panel's vocabulary. `poller.py:73-83`, arm for arm.
pub fn friendly(error: &PollError) -> Friendly {
    let mut kind = Text::new();
    let mut detail = Text::new();
    match error {
        PollError::Timeout => {
            set_plain(&mut kind, "Timeout");
            set_plain(&mut detail, "backend not responding");
        }
        PollError::Http { status, code } => {
            write_args(&mut kind, format_args!("HTTP {status}"));
            set_plain(&mut detail, code.as_str());
        }
        PollError::Decode(error) => {
            set_plain(&mut kind, "Bad response");
            // `@29: truncated inside game_id: need 9 bytes, have 3` — the
            // offset is often the only clue a device can give, which is why
            // `DecodeError` carries it and why it leads the line.
            write_args(&mut detail, format_args!("{error}"));
        }
        PollError::Transport(transport) => {
            set_plain(&mut kind, "Network error");
            set_plain(&mut detail, transport.detail());
        }
    }
    Friendly { kind, detail }
}

/// The four lines a sustained failure puts on the panel.
///
/// `poller.py:377-383`: the kind, then the detail split across up to two
/// 25-character lines, then how long it has been failing. Four lines is
/// [`ERROR_LINES`] exactly, which is why the detail gets two and not three.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorScreen {
    lines: heapless::Vec<Text<LINE>, ERROR_LINES>,
}

impl ErrorScreen {
    fn build(friendly: &Friendly, failing_minutes: u32) -> ErrorScreen {
        let mut lines = heapless::Vec::new();
        let mut push = |text: &str| {
            let mut line = Text::new();
            set_line(&mut line, text);
            let _ = lines.push(line);
        };
        push(friendly.kind.as_str());

        let mut first = Text::<LINE>::new();
        set_capped(&mut first, friendly.detail.as_str(), DETAIL_LINE_CHARS);
        push(first.as_str());
        // The tail, if the detail did not fit one line. Character counts, not
        // bytes: a folded name can carry a multi-byte codepoint and the panel
        // measures glyphs.
        let mut overflow = Text::<LINE>::new();
        for character in friendly
            .detail
            .chars()
            .skip(DETAIL_LINE_CHARS)
            .take(DETAIL_LINE_CHARS)
        {
            let _ = overflow.push(character);
        }
        if !overflow.is_empty() {
            push(overflow.as_str());
        }

        let mut age = Text::<LINE>::new();
        write_args(&mut age, format_args!("failing for {failing_minutes}m"));
        push(age.as_str());
        ErrorScreen { lines }
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(Text::as_str)
    }

    /// Put this screen on the panel.
    ///
    /// A method rather than a `&[&str]` accessor because building that slice
    /// needs somewhere to put the borrows, and every caller would build the
    /// same fixed-size array. [`Store::set_error`] takes the title as an
    /// argument; [`ERROR_TITLE`] is the only one this crate ever passes.
    pub fn commit(&self, store: &mut Store) {
        let mut refs: [&str; ERROR_LINES] = [""; ERROR_LINES];
        for (slot, line) in refs.iter_mut().zip(self.lines()) {
            *slot = line;
        }
        store.set_error(ERROR_TITLE, &refs[..self.lines.len()]);
    }
}

/// The consecutive-failure count, and the screen it eventually produces.
///
/// `GamePoller._consecutive_failures` / `_first_failure_ms`, which were two
/// fields updated at three call sites. Here the update rule is the type's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FailureTracker {
    streak: u32,
    first_failure_ms: Millis,
}

/// What a failed tick did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// How many polls have now failed in a row.
    pub streak: u32,
    /// The panel's answer, once the streak reaches [`MAX_FAILURES`]. Present on
    /// *every* failure from there on, not only the fifth, so the "failing for
    /// N m" line keeps counting.
    pub screen: Option<ErrorScreen>,
}

impl Failure {
    /// Whether this failure owes an update check now, without waiting for the
    /// scheduled one.
    ///
    /// The screen going up is this image admitting it can no longer make sense
    /// of its backend, and one cause of that cures itself: the backend has
    /// moved to a route or a wire version only a newer image speaks, and that
    /// image is already published. Left to the schedule, such a unit shows its
    /// error for up to an hour with the fix one request away.
    ///
    /// Every cause counts, not only [`PollError::Decode`]. A removed route
    /// arrives as a 404, so the device cannot tell a backend that has outgrown
    /// it from one that is simply down — and asking when it is simply down
    /// costs one small request that fails or answers "current".
    ///
    /// Once per outage, by keying on the streak *reaching* [`MAX_FAILURES`]
    /// rather than on a screen being present: every later failure of the same
    /// streak carries a screen and owes nothing, and only a success, which
    /// takes the streak back to zero, lets one be owed again. What the check
    /// answered is deliberately not an input. A unit that is current, has
    /// updates switched off or could not reach the manifest either would
    /// otherwise ask again on every failed poll that followed.
    pub const fn owes_update_check(&self) -> bool {
        self.streak == MAX_FAILURES
    }
}

impl FailureTracker {
    pub const fn new() -> FailureTracker {
        FailureTracker {
            streak: 0,
            first_failure_ms: 0,
        }
    }

    pub const fn streak(&self) -> u32 {
        self.streak
    }

    /// True once the panel is showing the error screen — the point past which
    /// a success is worth an ERROR-level "recovered" line.
    pub const fn failing(&self) -> bool {
        self.streak >= MAX_FAILURES
    }

    /// A tick succeeded. Returns the streak it ended, or `None` if there was
    /// nothing to recover from.
    pub fn record_success(&mut self) -> Option<u32> {
        let streak = self.streak;
        self.streak = 0;
        (streak > 0).then_some(streak)
    }

    /// A tick failed.
    pub fn record_failure(&mut self, now_ms: Millis, error: &PollError) -> Failure {
        if self.streak == 0 {
            self.first_failure_ms = now_ms;
        }
        self.streak += 1;
        let screen = (self.streak >= MAX_FAILURES).then(|| {
            let minutes = now_ms.saturating_sub(self.first_failure_ms) / 60_000;
            ErrorScreen::build(&friendly(error), minutes as u32)
        });
        Failure {
            streak: self.streak,
            screen,
        }
    }
}

// ---------------------------------------------------------------------------
// The skip machine
// ---------------------------------------------------------------------------

/// What a button asked the rotation to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipKind {
    /// Button A, short press: the next game.
    Game,
    /// Button A, long press: the next league.
    League,
}

/// Whether a press was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipVerdict {
    /// Taken. The caller shows the sticky spinner and wakes the poll loop.
    Armed,
    /// Refused, because one is already armed or in flight. The caller dims the
    /// visible toast one cycle — the press is **rejected, not queued**, which
    /// is what stops a burst of presses from walking the rotation.
    Rejected,
}

/// `poller.py`'s skip state, which was three booleans and a comment.
///
/// # Why this is not a lock-free anything
///
/// MicroPython's argument was that the poll loop, the button hooks and this
/// machine all ran on Core 0's single asyncio loop, so the flags could be plain
/// booleans that only ever interleave at `await` points. That argument is true
/// of the Rust firmware too — every task that touches the rotation runs on core
/// 0's one executor — but it is **not** the argument being relied on, because
/// it is an argument about where tasks happen to be spawned and it fails
/// silently if one moves.
///
/// Instead this is an ordinary value owned by the poller task, mutated through
/// `&mut self`, and a press reaches it as a message. There is no shared state
/// to reason about: a second owner would not compile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SkipMachine {
    requested: Option<SkipKind>,
    in_flight: bool,
}

impl SkipMachine {
    pub const fn new() -> SkipMachine {
        SkipMachine {
            requested: None,
            in_flight: false,
        }
    }

    /// A press arrived.
    pub fn request(&mut self, kind: SkipKind) -> SkipVerdict {
        if self.requested.is_some() || self.in_flight {
            return SkipVerdict::Rejected;
        }
        self.requested = Some(kind);
        SkipVerdict::Armed
    }

    /// Take whatever is armed, at the top of a tick. A consumed skip owns the
    /// sticky spinner for exactly that tick.
    pub fn consume(&mut self) -> Option<SkipKind> {
        let requested = self.requested.take();
        self.in_flight = requested.is_some();
        requested
    }

    /// The tick is over, however it ended.
    ///
    /// Returns whether a skip was in flight, which is the signal to tear the
    /// spinner down. `poller.py` did this in a `finally` so that success, an
    /// empty slate, a 404 and a mid-flight exception all released the toast;
    /// here the caller runs it on every path for the same reason, and the
    /// return value is what makes forgetting visible.
    pub fn finish(&mut self) -> bool {
        core::mem::take(&mut self.in_flight)
    }

    pub const fn armed(&self) -> bool {
        self.requested.is_some()
    }
}

// ---------------------------------------------------------------------------
// The knob's turns
// ---------------------------------------------------------------------------

/// How long a knob must rest before the board goes to the game it stopped on.
///
/// Every click has already moved the list's frame, from rows the board has.
/// Fetching on each would be a request per click for games the hand is passing
/// over; waiting for the knob to stop makes it one request per gesture. It is
/// the time the frame's bottom line takes to drain, because that line is this
/// wait being shown.
pub const TURN_SETTLE_MS: Millis = SLATE_DWELL_MS;

/// How long a turn that has not stopped may hold a poll back, counted from
/// its first click.
///
/// A poll that falls due while a knob is turning waits for the knob to rest,
/// so that the board fetches the game the hand stops on and does not start on
/// another just before it. That must not be open-ended: an encoder whose
/// contacts have started to chatter never rests, and a board that waited for
/// it would stop polling and stop checking for updates, on a unit that cannot
/// be opened and has only an update to mend it. After five seconds the turn
/// holds nothing back: polls run on their own clock, through it, for the game
/// whose card is under the list, and the turn is fetched whenever it does
/// rest. A person reading down a long list gets that far, and sees nothing of
/// it.
pub const TURN_HOLD_MS: Millis = 5_000;

/// A turn that is waiting for its fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Waiting {
    /// When its first click arrived.
    began_ms: Millis,
    /// When the knob will have rested long enough after its newest, or when
    /// a press said not to wait.
    rests_ms: Millis,
}

/// A knob's turns, between the hand and the fetch.
///
/// The counterpart of [`SkipMachine`], and different in the two ways a knob is
/// different from a button. A turn is never rejected: every click has already
/// moved the list's frame, so there is nothing to refuse, only a fetch to put
/// off. And the fetch waits for the knob to stop ([`TURN_SETTLE_MS`]), unless
/// a press on the list says that it has ([`TurnSettle::pressed`]).
///
/// Like a skip, a turn owns any sticky spinner from its first click until the
/// tick that fetched the game it stopped on is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TurnSettle {
    /// The turn whose fetch is still owed.
    waiting: Option<Waiting>,
    /// A tick is fetching the game the knob stopped on.
    in_flight: bool,
    /// The tick in flight began with a turn that had outrun
    /// [`TURN_HOLD_MS`], and polls through it.
    through: bool,
}

impl TurnSettle {
    pub const fn new() -> TurnSettle {
        TurnSettle {
            waiting: None,
            in_flight: false,
            through: false,
        }
    }

    /// The knob moved. Returns whether this click begins a gesture,
    /// which is the caller's cue to show the spinner; the clicks that follow
    /// it find the spinner already up.
    pub fn turned(&mut self, now_ms: Millis) -> bool {
        let begins = self.idle();
        self.wait_until(now_ms + TURN_SETTLE_MS, now_ms);
        begins
    }

    /// The choice is made: its fetch is owed now, whether or not the knob has
    /// rested.
    pub fn pressed(&mut self, now_ms: Millis) {
        self.wait_until(now_ms, now_ms);
    }

    fn wait_until(&mut self, rests_ms: Millis, now_ms: Millis) {
        let began_ms = self.waiting.map_or(now_ms, |waiting| waiting.began_ms);
        self.waiting = Some(Waiting { began_ms, rests_ms });
    }

    /// The fetch is no longer owed: the list was closed without a choice, or
    /// the game chosen has arrived by an earlier request.
    pub fn forget(&mut self) {
        self.waiting = None;
    }

    /// Whether a turn is still waiting for its fetch.
    pub const fn pending(&self) -> bool {
        self.waiting.is_some()
    }

    /// Whether a turn is holding back the fetch of the tick in flight. While
    /// it is, nothing should fetch the game under the knob: the hand may not
    /// be done. A turn that had outrun [`TURN_HOLD_MS`] when the tick began
    /// holds nothing.
    pub const fn holding(&self) -> bool {
        self.waiting.is_some() && !self.through
    }

    /// Whether the knob is at rest with nothing owed: no turn waiting and no
    /// fetch for one in flight. The next click begins a gesture.
    pub const fn idle(&self) -> bool {
        self.waiting.is_none() && !self.in_flight
    }

    /// When the knob will have rested long enough, or `None` when no turn is
    /// waiting.
    pub const fn deadline_ms(&self) -> Option<Millis> {
        match self.waiting {
            Some(waiting) => Some(waiting.rests_ms),
            None => None,
        }
    }

    /// Until when the turn that is waiting may hold a poll back, or `None`
    /// when none is. It does not move with the turn's later clicks.
    pub const fn held_until_ms(&self) -> Option<Millis> {
        match self.waiting {
            Some(waiting) => Some(waiting.began_ms + TURN_HOLD_MS),
            None => None,
        }
    }

    /// The top of a tick. Returns whether the knob has rested and this tick is
    /// the one that fetches the game it stopped on.
    ///
    /// If it has not rested and has been turning for [`TURN_HOLD_MS`], the
    /// tick is a poll all the same and the turn stays owed its own.
    pub fn begin(&mut self, now_ms: Millis) -> bool {
        let rested = self
            .deadline_ms()
            .is_some_and(|deadline| now_ms >= deadline);
        if rested {
            self.waiting = None;
            self.in_flight = true;
        }
        self.through = self
            .held_until_ms()
            .is_some_and(|held_until| now_ms >= held_until);
        rested
    }

    /// The tick is over, however it ended. Returns whether the spinner comes
    /// down now: a fetch was in flight, and the knob has not moved again since
    /// it began. If it has, the spinner stays for the fetch that turn is owed.
    pub fn finish(&mut self) -> bool {
        self.through = false;
        core::mem::take(&mut self.in_flight) && self.waiting.is_none()
    }
}

// ---------------------------------------------------------------------------
// What a tick does before it polls
// ---------------------------------------------------------------------------

/// The two periods a tick is planned with. Both are the owner's settings, so
/// they come in with every tick ([`Course::begin`]) and a change of either
/// counts from the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    /// How long an unpinned board stays on a game: `game_rotation_seconds`.
    pub rotation_ms: Millis,
    /// How often to look at something that is not expected to change:
    /// `quiet_refresh_seconds`. Three things are:
    ///
    /// * **A pinned board's games lists.** An unpinned board refreshes them
    ///   every time it rotates, because the fresh lists decide where it
    ///   rotates to. A pinned board is not going anywhere, so it needs them
    ///   for less: to learn that its own game has left them, which is what
    ///   starts its pin counting ([`PIN_ABSENCE_MS`]), and to keep the order a
    ///   knob walks from going stale. Neither is worth a request per league
    ///   every rotation, and the first has a faster road as well
    ///   ([`Pacer::game_gone`]). The scores a person reads in the list are not
    ///   left to this: opening the list by hand brings them up to date
    ///   ([`Course::begin_refresh`]).
    /// * **On a rotating board, the list of a league in which nothing can
    ///   change yet** ([`Slate::quiet`]). The others are asked for at every
    ///   rotation.
    /// * **The card on the panel while its game is settled**
    ///   ([`Slate::settled`]). Any other is fetched at every poll.
    pub quiet_ms: Millis,
}

/// How long a league is not quiet after a game in play has gone missing from
/// its list. The backend leaves a game out while rain has stopped it, and an
/// unpinned board hears that play has resumed from the list alone. As long as
/// a pin holds such a game, for the same reason ([`PIN_ABSENCE_MS`]).
pub const VANISHED_WATCH_MS: Millis = PIN_ABSENCE_MS;

/// How long a pin holds a game that no list names before it lets go.
///
/// A game drops out of its league's list without being over: the backend
/// leaves a baseball game out for as long as rain has stopped it, and a list
/// that will not decode names no game at all. A pin that let go at the first
/// such list would not be there when play resumed, so it holds, on the last
/// screen the game had, and the game's detail is still asked for at every
/// poll. Three hours is longer than a rain delay lasts and shorter than a
/// night: a game that has really gone — yesterday's final, once its league's
/// day has rolled over — does not keep the board until somebody notices.
pub const PIN_ABSENCE_MS: Millis = 3 * 60 * 60 * 1_000;

/// What a tick does to the slate before it polls the game on the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Fetch every list from scratch: the first tick, and the first after the
    /// configured leagues change.
    Start,
    /// Refresh the lists, then move as the button asked.
    Skip(SkipKind),
    /// Fetch the game chosen from the list. The lists are left alone: the
    /// person is waiting for the game.
    Jump,
    /// Refresh the lists, then step to the next game: the rotation's own
    /// move, when the dwell is up and the board is not pinned.
    Rotate,
    /// Refresh the lists and stay: a pinned board's lists, on their own
    /// timer.
    Refresh,
    /// Leave the slate as it is.
    Poll,
}

/// How a plan wants the games lists fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lists {
    /// Every list, whatever the backend said last time.
    All,
    /// Only the lists that have changed since they were last fetched.
    Changed,
}

impl Plan {
    /// Whether this plan begins with a pass over the games lists, and which
    /// kind.
    pub const fn lists(self) -> Option<Lists> {
        match self {
            Plan::Start => Some(Lists::All),
            Plan::Skip(_) | Plan::Rotate | Plan::Refresh => Some(Lists::Changed),
            Plan::Jump | Plan::Poll => None,
        }
    }
}

/// Whether the game on the board has gone missing from the backend, and what
/// has been done about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Absence {
    /// Its detail was found the last time it was asked for.
    #[default]
    None,
    /// Its detail was not found, and the lists have not been fetched since:
    /// they still name a game the backend no longer has.
    Unchecked,
    /// Not found, and the lists have been fetched since without settling it:
    /// they name it still, or could not be had. Asking them again every tick
    /// would learn nothing new, so they go back to their own timer.
    Checked,
}

/// What is known of one league's list, in seconds of uptime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LeagueClock {
    /// When the list last had was asked for. [`LeagueClock::NEVER`] if there
    /// is none, or if the last request for it failed.
    ///
    /// The time it was asked and not the time it is good until, so that a
    /// shorter [`Pace::quiet_ms`] shortens the wait already begun.
    asked_s: u32,
    /// Until when the league is not quiet, whatever its list says
    /// ([`VANISHED_WATCH_MS`]). Already past for a league nothing is known of.
    watched_until_s: u32,
}

impl LeagueClock {
    /// Not an `Option`, which would be 40 bytes more over ten leagues. The
    /// uptime takes 136 years to come to it.
    const NEVER: u32 = u32::MAX;

    const NEW: LeagueClock = LeagueClock {
        asked_s: Self::NEVER,
        watched_until_s: 0,
    };
}

const fn seconds(ms: Millis) -> u32 {
    (ms / 1_000) as u32
}

/// When the board last moved to a game and when its lists were last fetched:
/// the clocks a tick's [`Plan`] is read from, and with them which leagues a
/// pass over the lists can leave out.
///
/// They were one clock while the lists were only ever refreshed in order to
/// rotate, and that left a pinned board holding the lists it was pinned with
/// (BACKLOG 133): games started and finished unnoticed, and a pinned game
/// that left the day kept the panel, on its last screen, for as long as
/// nobody touched the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pacer {
    /// When the board last moved to a game. `None` until the lists have been
    /// fetched for the first time.
    moved_ms: Option<Millis>,
    /// When every league's list was last asked for in one pass.
    listed_ms: Millis,
    absence: Absence,
    leagues: [LeagueClock; MAX_SOURCES],
}

impl Default for Pacer {
    fn default() -> Pacer {
        Pacer::new()
    }
}

impl Pacer {
    pub const fn new() -> Pacer {
        Pacer {
            moved_ms: None,
            listed_ms: 0,
            absence: Absence::None,
            leagues: [LeagueClock::NEW; MAX_SOURCES],
        }
    }

    /// Decide this tick's plan.
    ///
    /// `skip` and `jump` are what [`SkipMachine::consume`] and
    /// [`TurnSettle::begin`] handed this tick; `pinned` is the slate's lock.
    /// A request from a person comes before anything the clocks ask for, and
    /// a pinned board never rotates, however long it has dwelt.
    pub fn plan(
        &self,
        now_ms: Millis,
        pace: Pace,
        skip: Option<SkipKind>,
        jump: bool,
        pinned: bool,
    ) -> Plan {
        let Some(moved_ms) = self.moved_ms else {
            return Plan::Start;
        };
        if let Some(kind) = skip {
            return Plan::Skip(kind);
        }
        if jump {
            return Plan::Jump;
        }
        if !pinned {
            return if now_ms.saturating_sub(moved_ms) >= pace.rotation_ms {
                Plan::Rotate
            } else {
                Plan::Poll
            };
        }
        if self.absence == Absence::Unchecked
            || now_ms.saturating_sub(self.listed_ms) >= pace.quiet_ms
        {
            Plan::Refresh
        } else {
            Plan::Poll
        }
    }

    /// A pass over the lists is done with. Their clock starts over, and a
    /// missing game has had the one early look it is owed
    /// ([`Pacer::game_gone`]).
    ///
    /// Whether to call this for a pass that got nothing is the caller's rule:
    /// leaving it uncalled is what makes the next tick try the same plan
    /// again.
    pub fn listed(&mut self, now_ms: Millis) {
        self.listed_ms = now_ms;
        if self.absence == Absence::Unchecked {
            self.absence = Absence::Checked;
        }
    }

    /// Whether a rotating board's pass leaves this league out. `quiet` is
    /// what its list says ([`Slate::quiet`]).
    fn can_wait(&self, source: u8, quiet: bool, now_ms: Millis, quiet_ms: Millis) -> bool {
        let league = &self.leagues[usize::from(source)];
        let now_s = seconds(now_ms);
        let fresh = league.asked_s != LeagueClock::NEVER
            && now_s.saturating_sub(league.asked_s) < seconds(quiet_ms);
        quiet && now_s >= league.watched_until_s && fresh
    }

    /// The backend answered for this league's list, in a pass that began at
    /// `asked_ms`.
    fn list_answered(&mut self, source: u8, asked_ms: Millis) {
        self.leagues[usize::from(source)].asked_s = seconds(asked_ms);
    }

    /// It did not, so the next pass asks again.
    fn list_failed(&mut self, source: u8) {
        self.leagues[usize::from(source)].asked_s = LeagueClock::NEVER;
    }

    /// A game in play has gone missing from this league.
    fn vanished(&mut self, source: u8, now_ms: Millis) {
        self.leagues[usize::from(source)].watched_until_s = seconds(now_ms + VANISHED_WATCH_MS);
    }

    /// The board moved to a game, by whichever road: the dwell starts over,
    /// and whatever was known about the last game's absence goes with it.
    pub fn moved(&mut self, now_ms: Millis) {
        self.moved_ms = Some(now_ms);
        self.absence = Absence::None;
    }

    /// The game on the board gets its whole dwell again, from now: the list
    /// was up in front of it, or its card has only just come up.
    fn dwell_again(&mut self, now_ms: Millis) {
        if self.moved_ms.is_some() {
            self.moved_ms = Some(now_ms);
        }
    }

    /// When the rotation's next step falls due. `None` before the first lists.
    fn rotates_ms(&self, rotation_ms: Millis) -> Option<Millis> {
        self.moved_ms.map(|moved_ms| moved_ms + rotation_ms)
    }

    /// The detail of the game on the board was not found, so the lists that
    /// still name it are behind. A pinned board's next tick refreshes them
    /// without waiting out [`Pace::quiet_ms`], and that refresh is
    /// what finds out whether the game has left them too, which is when its
    /// pin starts counting ([`PIN_ABSENCE_MS`]). An unpinned board is left to
    /// its next rotation, which refreshes them anyway.
    ///
    /// **Once for each absence.** A game can stay listed while its detail
    /// answers 404 poll after poll, and a refresh for every one of those would
    /// be every league's list at every poll for a board that is showing
    /// nothing new. After the one early pass the lists keep their timer, until
    /// the game is found again ([`Pacer::game_found`]) or the board moves.
    pub fn game_gone(&mut self) {
        if self.absence == Absence::None {
            self.absence = Absence::Unchecked;
        }
    }

    /// The detail of the game on the board was found: whatever absence it had
    /// is over, and the next one is owed its own early look.
    pub fn game_found(&mut self) {
        self.absence = Absence::None;
    }

    /// The configured leagues changed: the next tick starts over, as the
    /// first one after boot does.
    pub fn restart(&mut self) {
        *self = Pacer::new();
    }
}

// ---------------------------------------------------------------------------
// The board's course
// ---------------------------------------------------------------------------

/// Whether a unit passes through the list on its way from one card to the next
/// while nothing is in play.
///
/// Yes, on every unit, whatever its controls. This is the one place that says
/// so: [`Course::set_idle_list`] is how the owner of a course would tie it to
/// having a knob.
const IDLE_LIST: bool = true;

/// What a turn of a knob did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turned {
    /// Nothing: no listed game has a row, so there is no list to open.
    Nowhere,
    /// The list opened, with its frame where the turn put it.
    Began,
    /// The list was open, and its frame moved.
    Continued,
}

/// What a tick fetches, once its plan has been carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    /// No league lists a game: the `no games` screen.
    NoGames,
    /// Nothing. A knob began to turn while this tick was in flight, and
    /// fetching now would fetch a game the hand is passing over; the tick its
    /// rest brings fetches the one it stops on. A tick that ends here was no
    /// poll ([`Tick::HeldBack`]).
    Turning,
    /// Nothing. The card on the panel is this game's, there is nothing new
    /// for it to say ([`Slate::settled`]), and it was fetched less than
    /// [`Pace::quiet_ms`] ago. The tick was no poll ([`Tick::Idle`]).
    Settled,
    /// This game's detail.
    Game(Entry<'a>),
}

/// What the backend said about the game a tick asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Found,
    /// A 404: the game has left the backend's scoreboard.
    Gone,
}

/// Whether an answer is still wanted by the time it arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The board is on this game and the game was found: go on to commit it.
    Keep,
    /// Do nothing with it. The board has left the game — it was listening
    /// while the request was out, and a knob moved it — or the game was not
    /// found.
    Drop,
}

/// How soon the next tick is wanted, as far as a person's input decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    /// As soon as the tick in flight is over.
    Now,
    /// When a turning knob will have rested.
    At(Millis),
    /// Nobody is waiting: the poll interval decides.
    Later,
}

/// When the loop ticks next, if it hears nothing more: [`Course::wake`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    /// As soon as it can.
    Now,
    /// At this time.
    At(Millis),
}

/// What a tick that did not fail amounted to, for the count of failed polls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
    /// A poll: the tick asked for what the board wanted. The failure streak
    /// ends here.
    Polled,
    /// No poll. A knob began to turn while the tick was in flight, and the
    /// game it was about to fetch was left for the turn's own tick
    /// ([`Target::Turning`]). It says nothing about the backend either way,
    /// so the count of failed polls stays where it was: counted as a success
    /// it would end an outage that has not ended, start the error screen's
    /// minutes again from nothing and let the same outage ask for a second
    /// update check.
    HeldBack,
    /// No poll. The board's game is settled and its card is new enough
    /// ([`Target::Settled`]). Like [`Tick::HeldBack`] it neither ends a
    /// failure streak nor adds to one; unlike it, nobody is waiting, and the
    /// idle window after it is one to warm crests in.
    Idle,
}

/// A pass over the games lists, from the call that began it to
/// [`Course::listed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pass {
    began_ms: Millis,
    /// The leagues to ask, one bit for each source.
    asking: u16,
    /// It is every league there is.
    whole: bool,
    /// Made for a list opened by hand, between two ticks
    /// ([`Course::begin_refresh`]).
    by_hand: bool,
}

/// How a tick ended, as far as the course can say: [`Course::finish`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finished {
    /// The spinner comes down: a skip or a rested turn owned it for exactly
    /// this tick.
    pub spinner_down: bool,
    /// What the tick amounted to, if nothing in it failed. A tick that
    /// failed is a failed poll whatever this says.
    pub tick: Tick,
}

/// The board's course through the day: the game it is on, the game a person
/// has sent it to, and what each tick does about the difference.
///
/// This is the poll loop with the network taken out. The loop in the firmware
/// makes the requests, draws the toasts and publishes; every decision in
/// between is one of these methods, so that the tests drive the code the
/// device runs and not a copy of it. One tick is, in order:
///
/// 1. [`begin`](Course::begin), which says what the tick is for: a [`Plan`].
/// 2. If the plan wants the lists ([`Plan::lists`]), the loop fetches those
///    that [`wants_list`](Course::wants_list) asks for into
///    [`update_source`](Course::update_source), says of each whether it was
///    had ([`list_answered`](Course::list_answered)), and reports the pass to
///    [`listed`](Course::listed), which settles the board against it.
/// 3. [`target`](Course::target) names the game to fetch, if any.
/// 4. The answer goes to [`answered`](Course::answered) before anything is
///    done with it, [`on`](Course::on) is asked again after the crests, and a
///    commit is reported to [`committed`](Course::committed).
/// 5. [`finish`](Course::finish), on every way out.
///
/// A press or a turn can arrive between any two of those, because the loop
/// listens while its requests are out. That is why each answer is judged
/// against where the board is when it arrives, and why nothing here assumes
/// the board is where the tick left it.
///
/// # What is not asked for
///
/// Two things are asked for on the owner's quiet period
/// ([`Pace::quiet_ms`], five minutes as shipped) and not at every turn of the
/// loop: the list of a league in which nothing can change yet, and the card of
/// a game that is over, called off or hours away.
///
/// **Neither is saved while there is doubt that the backend can be reached.**
/// The failures that put the error screen up are counted in polls, and polls
/// five minutes apart would take most of half an hour to count five. So the
/// loop says how each poll went ([`poll_worked`](Course::poll_worked),
/// [`doubt`](Course::doubt)), and there is doubt until the first has worked.
/// Any other request that got no answer is a reason for doubt too: the
/// watchdog resets a unit whose request has waited three poll intervals with
/// nothing answering since ([`gate`]), and a board that had stopped asking
/// would leave it waiting.
///
/// # The list
///
/// The on-screen list of games ([`crate::browse`]) is the course's too, since
/// all it does is move the board. The loop's part in it is five calls:
///
/// * every turn goes to [`turn`](Course::turn), and every short press that
///   would skip or pin goes to [`list_pressed`](Course::list_pressed) first;
/// * [`show_list`](Course::show_list) before **every** publish, which puts the
///   list in the store as it now stands, or takes it out. It is also how the
///   course learns that the menu, an error or an update has taken the panel,
///   so nothing else has to tell it;
/// * the same, and a publish, when [`list_deadline`](Course::list_deadline)
///   comes, whether the loop is asleep or waiting on a request;
/// * [`begin_refresh`](Course::begin_refresh) whenever the loop is about to
///   sleep, for the scores in a list that has just been opened;
/// * and the same again straight after [`begin`](Course::begin), so that what
///   the tick is about to fetch is on the panel while it does.
///
/// While the list is open under a hand the board stays on the game whose card
/// is beneath it, which goes on being polled. It moves when a game is chosen.
#[derive(Debug, Clone)]
pub struct Course {
    slate: Slate,
    skips: SkipMachine,
    turns: TurnSettle,
    pacer: Pacer,
    /// The game on the panel: the last one committed, for as long as the
    /// panel is still a game's. `None` until the first commit, after a change
    /// of leagues, and from the moment the panel goes to `no games`
    /// ([`Course::target`]).
    shown: Option<(u8, ListedId)>,
    /// Since when the pinned game has been absent: in no list, and its detail
    /// not found. `None` while the board is on a game that is there. The pin
    /// is released when this is [`PIN_ABSENCE_MS`] old.
    ///
    /// While a jump is out this is still the absence of the game it left,
    /// which the board goes back to if the jump comes to nothing.
    absent_since: Option<Millis>,
    /// Whether the board was pinned before the jump that is out: one made
    /// from the list, whose game has not been committed yet. `None` when none
    /// is out. It outlives a list that something else took down.
    pinned_before_jump: Option<bool>,
    /// What the tick in flight amounts to if nothing in it fails, as its
    /// [`Target`] has it.
    tick: Tick,
    /// When that tick began.
    tick_ms: Millis,
    /// A person asked for that tick, and what they asked for is fetched
    /// whether or not it is settled.
    asked_for: bool,
    /// The pass over the lists that is out.
    pass: Option<Pass>,
    /// The list was opened by hand and its scores are owed a refresh.
    refresh_owed: bool,
    /// Nothing has shown that the backend can be reached since it last could
    /// not be.
    in_doubt: bool,
    /// When the card in [`Course::shown`] was asked for, if its game was
    /// settled by then and the card does not show it in play. A card fetched
    /// before its game was over is not the game's last, and neither is one
    /// from a backend machine that had yet to hear of the end.
    settled_card_ms: Option<Millis>,
    /// What the wall clock, in unix seconds, is ahead of the uptime by.
    /// `None` until it has been set.
    epoch_at_boot_s: Option<u32>,
    browse: Browse,
    /// The list is in the store. If it is not there at the next look, another
    /// screen has taken the panel.
    list_staged: bool,
    /// What is on the panel, or under the list, is a game's card: not the
    /// error screen, and not the menu.
    card_up: bool,
    idle_list: bool,
    /// The idle list gave up waiting for a card. The rotation goes by cuts
    /// until a card arrives, or the list would be back at once.
    idle_gave_up: bool,
    /// The owner's settings, as the last tick had them. Both 0 before the
    /// first, when nothing is saved in any case.
    pace: Pace,
}

impl Default for Course {
    fn default() -> Course {
        Course::new()
    }
}

impl Course {
    pub const fn new() -> Course {
        Course {
            slate: Slate::new(),
            skips: SkipMachine::new(),
            turns: TurnSettle::new(),
            pacer: Pacer::new(),
            shown: None,
            absent_since: None,
            pinned_before_jump: None,
            tick: Tick::Polled,
            tick_ms: 0,
            asked_for: false,
            pass: None,
            refresh_owed: false,
            in_doubt: true,
            settled_card_ms: None,
            epoch_at_boot_s: None,
            browse: Browse::Closed,
            list_staged: false,
            card_up: false,
            idle_list: IDLE_LIST,
            idle_gave_up: false,
            pace: Pace {
                rotation_ms: 0,
                quiet_ms: 0,
            },
        }
    }

    /// Whether this unit shows the idle list, where that is not every unit's.
    pub fn set_idle_list(&mut self, shown: bool) {
        self.idle_list = shown;
    }

    /// The slate, to read: its sources, its games, its pin.
    pub fn slate(&self) -> &Slate {
        &self.slate
    }

    /// Install the configured leagues and start over on them, as the first
    /// tick after boot does. See [`Slate::set_sources`] for what is dropped.
    pub fn set_sources(&mut self, sources: &[LeagueId]) {
        self.undo_jump();
        // First: its places are places in the slate that is about to go.
        self.browse = Browse::Closed;
        self.turns.forget();
        self.slate.set_sources(sources);
        self.pacer.restart();
        self.pass = None;
        self.refresh_owed = false;
        self.shown = None;
        self.absent_since = None;
    }

    /// Open one league's list for the entries a refresh pass decodes. See
    /// [`Slate::update_source`].
    pub fn update_source(&mut self, source: u8) -> SourceUpdate<'_> {
        self.slate.update_source(source)
    }

    // -- A person's input, taken whenever it arrives -----------------------

    /// A button asked the rotation to advance. Armed, it is the next tick's
    /// plan, and that tick is wanted now ([`Course::due`]).
    ///
    /// It closes the list. A short press while the list is up is not a skip:
    /// see [`Course::list_pressed`].
    pub fn skip(&mut self, kind: SkipKind) -> SkipVerdict {
        let verdict = self.skips.request(kind);
        if verdict == SkipVerdict::Armed {
            // The skip is instead of a jump that is still out.
            self.undo_jump();
            if self.list_open() {
                self.close_list();
            }
        }
        verdict
    }

    /// A knob turned `clicks` with the menu closed: open the list with its
    /// frame that many rows from the game showing, or move the frame of the
    /// list that is open. Nothing is fetched until the knob rests, and then
    /// the board goes to the framed game and is pinned to it.
    ///
    /// **The first click counts from the game on the panel**, which is the
    /// game the person is counting from. The board's place can be ahead of it
    /// — a rotation has stepped and its fetch is still out, or a fetch failed
    /// and the panel kept what it had — so the board goes back to it first,
    /// and stays on it while the list is up. The clicks that follow count from
    /// the frame.
    ///
    /// A click while a chosen game is loading takes the choice back. Its
    /// answer, when it comes, is for a game the board has left.
    pub fn turn(&mut self, clicks: i32, now_ms: Millis) -> Turned {
        if self.slate.rows().next().is_none() {
            return Turned::Nowhere;
        }
        let origin = match self.browse {
            Browse::Closed => {
                self.undo_jump();
                self.return_to_panel();
                self.slate.position()
            }
            Browse::Hand { cursor, .. } => cursor,
            Browse::Loading { cursor, .. } => {
                self.undo_jump();
                cursor
            }
            Browse::Idle(idle) => {
                self.return_to_panel();
                idle.framed(now_ms)
            }
        };
        let Some(cursor) = browse::walk(&self.slate, origin, clicks) else {
            return Turned::Nowhere;
        };
        let turned = if self.list_open() {
            Turned::Continued
        } else {
            self.slate.freeze();
            // A pass that is out already is bringing them.
            self.refresh_owed = self.pass.is_none();
            Turned::Began
        };
        self.browse = Browse::Hand {
            cursor,
            scroll: self.browse.scroll_to(&self.slate, cursor),
            rest: Rest::Dwelling { since: now_ms },
        };
        self.turns.turned(now_ms);
        turned
    }

    /// A short press, if the list is up to take it. Returns whether it was; if
    /// not, the press means what it means on a game screen, and is the
    /// caller's to pass on.
    ///
    /// It goes to the framed game now, without the rest of the dwell. `pin`
    /// tells the two buttons' presses apart: the knob's and the pin button's
    /// pin the board there, and the skip button's leaves the pin as it is.
    ///
    /// On the idle list the skip button always means the game the rotation is
    /// on its way to, though the frame has not set off yet: it asks for the
    /// next game, and the one whose card was just up is not that. And a game
    /// whose card is already under the list needs no fetching.
    pub fn list_pressed(&mut self, pin: bool, now_ms: Millis) -> bool {
        match self.browse {
            Browse::Closed => return false,
            // Already on its way.
            Browse::Loading { .. } => {}
            Browse::Hand { cursor, .. } => self.jump(cursor, pin, now_ms),
            Browse::Idle(idle) => {
                let cursor = if pin { idle.framed(now_ms) } else { idle.to };
                let beneath = self
                    .slate
                    .at(cursor)
                    .is_some_and(|entry| self.shown_is(entry.source, entry.id));
                if beneath {
                    self.put_on(cursor, pin);
                    self.dismiss(now_ms);
                } else {
                    self.jump(cursor, pin, now_ms);
                }
            }
        }
        true
    }

    /// Pin the board to its game, or release it. Returns whether it is pinned
    /// now. For a press with the list closed ([`Course::list_pressed`]).
    ///
    /// With a jump still out under a list that has closed, it is also what
    /// the board goes back to if the jump comes to nothing: the person has
    /// said since.
    pub fn toggle_pin(&mut self) -> bool {
        let pinned = self.slate.toggle_lock();
        if let Some(before) = &mut self.pinned_before_jump {
            *before = pinned;
        }
        pinned
    }

    /// How soon the next tick is wanted.
    ///
    /// Read from what is owed and not from a flag raised when it was asked
    /// for: a skip that is armed wants a tick, and stops wanting one the
    /// moment a tick takes it, whenever in that tick's life it arrived.
    pub fn due(&self) -> Due {
        if self.skips.armed() {
            Due::Now
        } else if let Some(rested_ms) = self.turns.deadline_ms() {
            Due::At(rested_ms)
        } else {
            Due::Later
        }
    }

    /// When the loop ticks next if it hears nothing more, given when its next
    /// poll falls due.
    ///
    /// A turning knob sets the tick, and the poll waits for it: the tick
    /// comes when the knob has rested, early if that is before the poll, and
    /// late if the poll falls due mid-turn, because a poll then would fetch a
    /// game the hand is passing over. Late has a limit. A turn holds a poll
    /// back until it is [`TURN_HOLD_MS`] old and no longer, so a knob that
    /// never rests cannot stop the board polling, or stop the update check
    /// that runs at the top of every pass of the loop.
    ///
    /// The idle list asks for a tick of its own, [`IDLE_LIST_MS`] before the
    /// rotation's step is due: that step's requests are made behind it.
    pub fn wake(&self, poll_ms: Millis) -> Wake {
        match self.due() {
            Due::Now => Wake::Now,
            Due::Later => {
                let opens_ms = self
                    .idle_step()
                    .and_then(|_| self.pacer.rotates_ms(self.pace.rotation_ms - IDLE_LIST_MS));
                Wake::At(opens_ms.map_or(poll_ms, |opens_ms| opens_ms.min(poll_ms)))
            }
            Due::At(rested_ms) => {
                let held_until_ms = self.turns.held_until_ms().unwrap_or(rested_ms);
                Wake::At(rested_ms.min(poll_ms.max(held_until_ms)))
            }
        }
    }

    // -- The list ------------------------------------------------------------

    pub const fn list_open(&self) -> bool {
        !matches!(self.browse, Browse::Closed)
    }

    /// When the list next changes by itself, or `None` while it is waiting for
    /// a chosen game, or is closed. [`Course::show_list`] makes the
    /// change.
    ///
    /// Not a reason to tick. A dwell that runs out wants a tick as well, which
    /// [`Course::wake`] says; it is here for the wait on a request, where no
    /// tick can start and the list can still show that the choice is made.
    pub fn list_deadline(&self) -> Option<Millis> {
        match self.browse {
            Browse::Closed | Browse::Loading { .. } => None,
            Browse::Hand {
                rest: Rest::Dwelling { .. },
                ..
            } => self.turns.deadline_ms(),
            Browse::Hand {
                rest: Rest::Halted { since },
                ..
            } => Some(since.map_or(0, |since| since + LIST_PATIENCE_MS)),
            Browse::Idle(idle) => {
                if !idle.page_turned && idle.needs_page(&self.slate) {
                    Some(idle.page_turns_ms())
                } else {
                    Some(idle.closes_ms())
                }
            }
        }
    }

    /// Bring the list up to `now_ms` and put it in the store, or take it out.
    /// The caller publishes.
    ///
    /// The menu, the error screen, `no games` and an update's progress all
    /// come before the list. The store closes it for the last three, the menu
    /// is over it, and either way it is found out here and is over: a list
    /// does not come back from under another screen.
    pub fn show_list(&mut self, store: &mut Store, clock: LocalClock, now_ms: Millis) {
        let snapshot = store.snapshot();
        let menu_up = snapshot.menu.active;
        self.card_up = snapshot.mode.is_game() && !menu_up;
        // An unset clock reads 0.
        self.epoch_at_boot_s =
            (clock.now_epoch_s != 0).then(|| clock.now_epoch_s.saturating_sub(seconds(now_ms)));
        let taken = self.list_staged && !snapshot.slate.active;
        if self.list_open() && (menu_up || taken || !self.browse.framed_has_row(&self.slate)) {
            self.dismiss(now_ms);
        }
        self.attend(now_ms);
        self.list_staged = self.list_open();
        self.browse.stage(&self.slate, store, clock);
    }

    /// Do what the time asks of the list.
    fn attend(&mut self, now_ms: Millis) {
        match &mut self.browse {
            Browse::Closed | Browse::Loading { .. } => {}
            Browse::Hand {
                cursor,
                rest: Rest::Dwelling { .. },
                ..
            } => {
                let cursor = *cursor;
                if self
                    .turns
                    .deadline_ms()
                    .is_some_and(|rests| now_ms >= rests)
                {
                    self.jump(cursor, true, now_ms);
                }
            }
            Browse::Hand {
                rest: Rest::Halted { since },
                ..
            } => {
                if now_ms >= *since.get_or_insert(now_ms) + LIST_PATIENCE_MS {
                    self.dismiss(now_ms);
                }
            }
            Browse::Idle(idle) => {
                idle.page_turned |= now_ms >= idle.page_turns_ms();
                if now_ms >= idle.closes_ms() {
                    self.idle_gave_up = !idle.answered;
                    self.dismiss(now_ms);
                }
            }
        }
    }

    /// Go to a game in the list. Its fetch is owed from now.
    fn jump(&mut self, cursor: u8, pin: bool, now_ms: Millis) {
        self.pinned_before_jump = Some(self.slate.locked());
        self.put_on(cursor, pin);
        self.browse = Browse::Loading {
            cursor,
            scroll: self.browse.scroll_to(&self.slate, cursor),
            since: now_ms,
        };
        self.refresh_owed = false;
        self.turns.pressed(now_ms);
    }

    /// Put the board on the game at this place.
    fn put_on(&mut self, place: u8, pin: bool) {
        let Some((source, id)) = self
            .slate
            .at(place)
            .and_then(|entry| Some((entry.source, listed_id(entry.id)?)))
        else {
            return;
        };
        if pin {
            self.slate.pin_to(source, &id);
        } else {
            self.slate.seat(source, &id);
        }
        if !self.slate.held() && self.pinned_before_jump.is_none() {
            // Off a game its pin was holding: that absence is no longer the
            // board's, and the next one starts its own count.
            self.absent_since = None;
        }
    }

    /// A jump that is out has come to nothing: it failed, its game is not
    /// there, or a person did something else instead. The board goes back to
    /// the game on the panel, pinned if it was pinned before and rotating if
    /// it was not. A game it was holding is held again, and its absence has
    /// lasted since it began.
    fn undo_jump(&mut self) {
        let Some(pinned) = self.pinned_before_jump.take() else {
            return;
        };
        self.return_to_panel();
        if self.slate.locked() != pinned {
            self.slate.toggle_lock();
        }
        if !self.slate.held() {
            self.absent_since = None;
        }
    }

    /// Put the board back on the game whose card is on the panel, taking its
    /// pin with it if it has one.
    ///
    /// Without such a game the board stays where it is, and so it does if the
    /// game has left the day and there is no pin to hold it by.
    fn return_to_panel(&mut self) {
        if let Some((source, id)) = self.shown.as_ref() {
            if self.slate.locked() {
                self.slate.pin_to(*source, id);
            } else {
                self.slate.seat(*source, id);
            }
        }
    }

    /// Take the list down, and settle the board against whatever the lists
    /// have said since it went up.
    ///
    /// A choice already made stands. Its fetch is still owed, or is out, and
    /// goes on under whatever took the panel.
    fn close_list(&mut self) -> Settled {
        if !matches!(self.browse, Browse::Loading { .. }) {
            self.turns.forget();
        }
        self.browse = Browse::Closed;
        self.refresh_owed = false;
        self.slate.thaw()
    }

    /// The same, for a list that ends with a card on the panel that has not
    /// had its time there: the rotation was paused, or its step has just been
    /// completed.
    ///
    /// Not so when the idle list goes before the step was made. Then the step
    /// is still owed: every tick tries it again, and fails while no list can
    /// be had, and that is what counts up to the error screen and the update
    /// check that comes with it.
    ///
    /// A pinned game can have left the day while the list was up. This is
    /// where that is found out, so its hours start here, as they do at a pass
    /// over the lists that does not find it.
    fn dismiss(&mut self, now_ms: Millis) -> Settled {
        if !matches!(self.browse, Browse::Idle(idle) if !idle.stepped) {
            self.pacer.dwell_again(now_ms);
        }
        let settled = self.close_list();
        if self.slate.held() && self.pinned_before_jump.is_none() {
            self.absent_since.get_or_insert(now_ms);
        }
        settled
    }

    /// The step the rotation would make through the list: the place of the
    /// game on the panel and the place it steps to. `None` when it would cut
    /// straight to the next card, or not step at all.
    ///
    /// Both games need a row, or there is nothing to put the frame on, and
    /// one that has none is reached by a cut.
    fn idle_step(&self) -> Option<(u8, u8)> {
        let still = self.idle_list
            && !self.idle_gave_up
            && self.card_up
            && !self.list_open()
            && !self.slate.locked()
            && !self.slate.in_play()
            && self.pace.rotation_ms >= IDLE_MIN_ROTATION_MS;
        if !still {
            return None;
        }
        let (source, id) = self.shown.as_ref()?;
        let to = self.slate.next();
        let (from, _) = (0..self.slate.games() as u8)
            .filter_map(|place| Some((place, self.slate.at(place)?)))
            .find(|(_, entry)| entry.source == *source && *id == entry.id)?;
        let has_row = |place| {
            self.slate
                .at(place)
                .is_some_and(|entry| entry.row.is_some())
        };
        (from != to && has_row(from) && has_row(to)).then_some((from, to))
    }

    // -- The lists, and what need not be asked -------------------------------

    /// A poll worked: what can be saved may be saved. For a tick that ended
    /// as [`Tick::Polled`].
    pub fn poll_worked(&mut self) {
        self.in_doubt = false;
    }

    /// Ask for everything until a poll has worked. For a failed poll, for any
    /// other request that got no answer, and for a change of settings that a
    /// card has to be fetched again to show.
    pub fn doubt(&mut self) {
        self.in_doubt = true;
    }

    /// Open a pass over the lists for a list that was opened by hand, so that
    /// the scores a person is reading are the newest there are. Returns
    /// whether there is a pass to make. Asked whenever the loop is about to
    /// sleep and no tick is due; the answer is yes at most once for each
    /// opening, however far the knob is turned.
    ///
    /// The pass is a tick's in every way ([`Course::wants_list`],
    /// [`Course::list_answered`], and [`Course::listed`] with
    /// [`Plan::Refresh`]) but it is not one: the poll that is due stays due
    /// when it was, and a pass that fails is not a failed poll.
    ///
    /// It is made while the knob rests, in the dwell, and gives way to the
    /// jump at its end ([`Course::pass_ends`]). Quiet leagues whose lists are
    /// new enough are left out, on a pinned board as well: nothing they say
    /// can have changed.
    ///
    /// The idle list is not refreshed by a turn that takes it over. It
    /// opened with a pass.
    pub fn begin_refresh(&mut self, now_ms: Millis) -> bool {
        if !core::mem::take(&mut self.refresh_owed) {
            return false;
        }
        let pass = Pass {
            began_ms: now_ms,
            asking: self.due_leagues(now_ms),
            whole: false,
            by_hand: true,
        };
        if pass.asking == 0 || self.gives_way_ms().is_none_or(|ends_ms| now_ms >= ends_ms) {
            return false;
        }
        self.pass = Some(pass);
        true
    }

    /// When the pass that is out has to be over, or `None` when it may take
    /// the time it takes. A request still out then is dropped and not
    /// reported. It moves with the knob, so it is read again after each click.
    ///
    /// Only a pass for an open list has such a time: the jump's, when the
    /// knob will have rested, and in any case when a turn stops holding polls
    /// back ([`TURN_HOLD_MS`]). It is 0, which is at once, when the list has
    /// closed or the choice is made.
    pub fn pass_ends(&self) -> Option<Millis> {
        self.pass
            .filter(|pass| pass.by_hand)
            .map(|_| self.gives_way_ms().unwrap_or(0))
    }

    fn gives_way_ms(&self) -> Option<Millis> {
        let choosing = matches!(
            self.browse,
            Browse::Hand {
                rest: Rest::Dwelling { .. },
                ..
            }
        );
        if !choosing || self.skips.armed() {
            return None;
        }
        self.turns
            .deadline_ms()
            .zip(self.turns.held_until_ms())
            .map(|(rests_ms, held_until_ms)| rests_ms.min(held_until_ms))
    }

    /// Whether the pass that is out asks for this league's list. Asked before
    /// each request, because a pass can be cut short.
    pub fn wants_list(&self, source: u8, now_ms: Millis) -> bool {
        self.pass
            .is_some_and(|pass| pass.asking & (1 << source) != 0)
            && self.pass_ends().is_none_or(|ends_ms| now_ms < ends_ms)
    }

    /// One league's request in a pass has ended. `had` is whether its list is
    /// up to date now: it arrived and decoded, or has not changed.
    pub fn list_answered(&mut self, source: u8, had: bool) {
        let Some(pass) = self.pass else {
            return;
        };
        if had {
            self.pacer.list_answered(source, pass.began_ms);
        } else {
            self.pacer.list_failed(source);
            self.doubt();
        }
    }

    fn all_leagues(&self) -> u16 {
        ((1u32 << self.slate.sources().len()) - 1) as u16
    }

    /// The leagues whose lists are worth asking for.
    fn due_leagues(&self, now_ms: Millis) -> u16 {
        let Some(now_epoch_s) = self.epoch_s(now_ms).filter(|_| !self.in_doubt) else {
            return self.all_leagues();
        };
        (0..self.slate.sources().len() as u8)
            .filter(|&source| {
                let quiet = self.slate.quiet(source, now_epoch_s);
                !self
                    .pacer
                    .can_wait(source, quiet, now_ms, self.pace.quiet_ms)
            })
            .fold(0, |leagues, source| leagues | 1 << source)
    }

    fn epoch_s(&self, now_ms: Millis) -> Option<u32> {
        self.epoch_at_boot_s
            .map(|epoch_s| epoch_s.saturating_add(seconds(now_ms)))
    }

    /// Whether this is the game whose card was last committed.
    fn shown_is(&self, source: u8, id: &str) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|(shown, shown_id)| *shown == source && *shown_id == id)
    }

    /// Whether the board's card can stay as it is for this tick.
    fn card_keeps(&self) -> bool {
        let fresh = self
            .settled_card_ms
            .is_some_and(|at| self.tick_ms.saturating_sub(at) < self.pace.quiet_ms);
        fresh
            && !self.in_doubt
            && !self.asked_for
            && !matches!(self.browse, Browse::Loading { .. })
            // Whatever has taken the panel, the next commit puts it back.
            && self.card_up
            && self
                .slate
                .current()
                .is_some_and(|entry| self.shown_is(entry.source, entry.id))
            && self.slate.settled(self.epoch_s(self.tick_ms))
    }

    // -- One tick -----------------------------------------------------------

    /// The top of a tick: take whatever a person has asked for, and say what
    /// this tick does about it.
    pub fn begin(&mut self, now_ms: Millis, pace: Pace) -> Plan {
        self.tick = Tick::Polled;
        self.tick_ms = now_ms;
        self.pace = pace;
        self.attend(now_ms);
        let skip = self.skips.consume();
        let jump = self.turns.begin(now_ms);
        self.asked_for = skip.is_some() || jump;
        let idle = self.idle_step();
        let mut dwell = pace;
        if idle.is_some() {
            dwell.rotation_ms -= IDLE_LIST_MS;
        }
        // An open list waits: for the hand, or for the step the rotation has
        // made and not yet shown.
        let waits = match self.browse {
            Browse::Idle(idle) => idle.stepped,
            _ => self.browse.in_use(),
        };
        let stays = self.slate.locked() || waits;
        let plan = self.pacer.plan(now_ms, dwell, skip, jump, stays);
        match (plan, idle) {
            (Plan::Jump, _) => self.pacer.moved(now_ms),
            (Plan::Rotate, Some((from, to))) => {
                self.slate.freeze();
                self.browse = Browse::Idle(Idle {
                    from,
                    to,
                    opened_ms: now_ms,
                    stepped: false,
                    answered: false,
                    page_turned: false,
                });
            }
            _ => {}
        }
        self.pass = plan.lists().map(|_| {
            let all = self.all_leagues();
            let asking = match plan {
                // A pinned board has the one timer, for all of them.
                Plan::Start | Plan::Refresh => all,
                _ => self.due_leagues(now_ms),
            };
            Pass {
                began_ms: now_ms,
                asking,
                whole: asking == all,
                by_hand: false,
            }
        });
        if self.pass.is_some() {
            self.refresh_owed = false;
        }
        plan
    }

    /// The pass over the lists is done: settle the board against them and
    /// make the plan's move. `fetched` is whether the pass got anything — it
    /// did not if every list it asked for failed, and it did if it had none
    /// to ask for.
    ///
    /// **A pass that had no league to ask proves nothing.** The plan's move is
    /// made, from lists that are new enough, and nothing is concluded from
    /// them that would take a new one: no pin is released. And a pass that
    /// asked only some of the leagues, and got none, is not a failed tick:
    /// that can be one league's feed and nothing else. The game's own fetch,
    /// which comes next, says whether it is more, and if it is, the next pass
    /// asks them all.
    ///
    /// Returns `None` when the tick ends here, as a failed one: the plan
    /// needed the lists and is still owed, so the next tick makes it again.
    /// **Not so for [`Plan::Refresh`]**, the pinned board's own pass. Its game
    /// is polled whether or not the lists could be had — they were only ever
    /// for the order a knob walks and for noticing the game has gone — and
    /// the next try waits out the lists' timer like any other, because lists
    /// that cannot be had this tick will not be had by asking every tick.
    ///
    /// The move itself waited for this. The pass was on the network with the
    /// board listening, so the board is read as it is now: a rotation does
    /// not step a board that was pinned or turned meanwhile, and no step is
    /// made from a game that has left the day, because settling has already
    /// put the board on another one ([`Settled::AtTop`]).
    ///
    /// **A pinned game that no list names is held, not dropped**
    /// ([`Settled::Absent`]): the board stays on it, its detail is still this
    /// tick's fetch and every tick's after, and the panel keeps its last
    /// screen until one of those is found. What ends the hold is the game
    /// coming back, the board being turned or skipped off it, the pin being
    /// released by hand, or [`PIN_ABSENCE_MS`] of unbroken absence, which is
    /// checked here: on a pass over the lists, the one place that can say the
    /// game is still not in them. A pass that fetched nothing cannot say it,
    /// so a pin is not released into an outage; it waits for the first pass
    /// that works. The release is reported as [`Settled::Released`].
    ///
    /// **An open list keeps the order it opened with**, so the board has
    /// nothing to settle until it closes. Two things a pass can find close it
    /// here: a day with no games left, and, on the idle list, a game in play.
    /// The rotation is that game's now, and goes to it without waiting.
    /// Nothing moves the board from under a hand, and a pin is not released
    /// there either: the next pass will do.
    pub fn listed(&mut self, plan: Plan, fetched: bool, now_ms: Millis) -> Option<Settled> {
        // Even after a pass that got nothing: a league whose list arrived and
        // did not decode has had its entries replaced by whatever did.
        let mut settled = self.slate.rebuild();
        let pass = self.pass.take();
        let vanished = self.slate.take_vanished();
        for source in 0..self.slate.sources().len() as u8 {
            if vanished & (1 << source) != 0 {
                self.pacer.vanished(source, now_ms);
            }
        }
        let asked = |source: u8| pass.is_none_or(|pass| pass.asking & (1 << source) != 0);
        if !fetched {
            self.doubt();
            if plan != Plan::Refresh && pass.is_none_or(|pass| pass.whole) {
                return None;
            }
        }
        // The pinned board's timer is for every league, so only a pass over
        // them all starts it again.
        if pass.is_none_or(|pass| pass.whole) {
            self.pacer.listed(now_ms);
        }
        let started = matches!(self.browse, Browse::Idle(_)) && self.slate.in_play();
        if fetched && self.list_open() && (started || self.slate.deserted()) {
            settled = self.dismiss(now_ms);
        }
        // Still on its game, listed or held: a step has somewhere to step
        // from.
        let on_its_game =
            matches!(settled, Settled::Stayed | Settled::Absent) && !self.browse.in_use();
        match plan {
            Plan::Start => self.pacer.moved(now_ms),
            Plan::Skip(kind) => {
                if on_its_game {
                    match kind {
                        SkipKind::Game => self.slate.advance(),
                        SkipKind::League => self.slate.advance_league(),
                    }
                }
                self.pacer.moved(now_ms);
            }
            Plan::Rotate => {
                if on_its_game && !self.slate.locked() {
                    self.slate.advance();
                    if let Browse::Idle(idle) = &mut self.browse {
                        idle.stepped = true;
                    }
                }
                self.pacer.moved(now_ms);
            }
            Plan::Refresh => {
                if !matches!(settled, Settled::Stayed | Settled::Absent) {
                    // The board is on another game, which gets a dwell of its
                    // own.
                    self.pacer.moved(now_ms);
                }
            }
            Plan::Jump | Plan::Poll => {}
        }

        // Read from where the board has ended up, not from what settling
        // said: a skip can have just stepped it off the game it was holding.
        // While a jump is out the count is not of the game the board is on.
        let jumping = self.pinned_before_jump.is_some();
        if !jumping && self.slate.held() {
            let since = *self.absent_since.get_or_insert(now_ms);
            let looked = fetched && self.slate.current().is_some_and(|game| asked(game.source));
            if looked && !self.list_open() && now_ms.saturating_sub(since) >= PIN_ABSENCE_MS {
                self.slate.release();
                self.absent_since = None;
                self.pacer.moved(now_ms);
                settled = Settled::Released;
            }
        } else if !jumping {
            self.absent_since = None;
        }
        Some(settled)
    }

    /// What this tick fetches.
    ///
    /// [`Target::NoGames`] is an order as well as an answer: whoever is told
    /// it puts the `no games` screen up. So this is where the course stops
    /// counting any game as the one on the panel. A game last committed
    /// before the day emptied is not a game a person is looking at, and
    /// neither a pin nor a turn may be sent back to it.
    ///
    /// [`Target::Turning`] is for a turn that began while this tick was in
    /// flight, or moments before it. A tick that began with a turn already
    /// [`TURN_HOLD_MS`] old polls the game the board is on at this moment,
    /// turn or no turn.
    ///
    /// [`Target::Settled`] is never the answer to a person, who gets a fetch
    /// for a press, nor to a game that no list names.
    pub fn target(&mut self) -> Target<'_> {
        if self.slate.current().is_none() {
            self.shown = None;
        }
        let keeps = self.card_keeps();
        self.tick = Tick::Polled;
        match self.slate.current() {
            None => Target::NoGames,
            Some(_) if self.turns.holding() => {
                self.tick = Tick::HeldBack;
                Target::Turning
            }
            Some(_) if keeps => {
                self.tick = Tick::Idle;
                Target::Settled
            }
            Some(entry) => Target::Game(entry),
        }
    }

    /// The detail request for this game has come back.
    ///
    /// A game that is not found has left the backend's scoreboard, for good
    /// or for the length of a rain delay. Nothing is committed, so the panel
    /// keeps what it has; the lists are marked behind ([`Pacer::game_gone`]),
    /// and a pinned board goes on asking at every poll, which is how play
    /// that resumes is picked up without anyone touching the board.
    ///
    /// **A pin does not stay on a game the panel has never shown.** A game can
    /// be chosen that the lists still name and the backend no longer has; a
    /// skip moves a pinned board onto one. Holding that game would leave the
    /// panel on the game before it, which nothing would be polling: a score
    /// that has stopped, with no sign that it has, for as long as the pin
    /// held. So the pin goes back to the game on the panel, which is polled
    /// again from the next tick, and what a pin holds through an absence is
    /// only ever a game whose last screen is the one that is up. A pin that
    /// only the jump to that game had set goes altogether.
    ///
    /// A game that is found is there, whatever the lists say, so a found
    /// detail ends an absence as surely as a list naming the game does.
    ///
    /// A request that *failed* does not come here. The tick fails, and what
    /// that means for a game chosen from the list is [`Course::finish`]'s to
    /// say. After a failed skip, or any other failed poll, the board stays
    /// where it is and the game is asked for again at the next poll. Asking
    /// sooner would be asking a network that has just said no.
    pub fn answered(&mut self, source: u8, id: &str, answer: Answer) -> Verdict {
        if !self.slate.shows(source, id) {
            return Verdict::Drop;
        }
        match answer {
            Answer::Found => {
                self.pacer.game_found();
                if self.pinned_before_jump.is_none() {
                    self.absent_since = None;
                }
                Verdict::Keep
            }
            Answer::Gone => {
                self.pacer.game_gone();
                self.undo_jump();
                if self.slate.locked() {
                    // Nothing changes when the game that is gone is the one
                    // on the panel: the pin is on it already. Refused only by
                    // a slate too full to hold a game no list names, and then
                    // the pin stays where it was put.
                    self.return_to_panel();
                }
                self.answer_idle_list();
                Verdict::Drop
            }
        }
    }

    /// Whether the board is still on this game: asked again once its crests
    /// are in, which is two more requests the board listened through.
    pub fn on(&self, source: u8, id: &str) -> bool {
        self.slate.shows(source, id)
    }

    /// This game is on the panel now, or under the list. It came from the
    /// slate, so its id is one the slate can keep.
    ///
    /// `state` is the committed detail's own, which can be older than the
    /// list's: two machines of the backend can disagree for a while. A card
    /// that shows its game in play is not settled, whatever the list says.
    ///
    /// The game that was chosen from the list takes the list down. So this
    /// comes before the publish, with [`Course::show_list`] between them, and
    /// the game replaces the list in one frame.
    pub fn committed(&mut self, source: u8, id: &str, state: GameState) {
        self.shown = listed_id(id).map(|id| (source, id));
        let settled = state != GameState::Live && self.slate.settled(self.epoch_s(self.tick_ms));
        self.settled_card_ms = settled.then_some(self.tick_ms);
        if self.pinned_before_jump.take().is_some() {
            // The jump is made. The absence was of the game it left.
            self.absent_since = None;
        }
        self.card_up = true;
        self.idle_gave_up = false;
        self.answer_idle_list();
        if let Browse::Loading { since, .. } = self.browse {
            self.pacer.dwell_again(since);
            // The board has been on the chosen game since it was chosen, so
            // this is that game. It may have come by a request that was out
            // before the press, and then nothing more is owed for it.
            self.turns.forget();
            self.close_list();
        }
    }

    /// The backend has answered for the game on the board. If that is the one
    /// the idle list is waiting for, the list goes when its time is up. A game
    /// that is not there is an answer too, or the list would wait for good.
    fn answer_idle_list(&mut self) {
        if let Browse::Idle(idle) = &mut self.browse {
            idle.answered |= idle.stepped;
        }
    }

    /// The tick is over, however it ended.
    ///
    /// If it was to fetch a game chosen from the list, and the list is still
    /// up waiting for it, the game could not be had: its request failed, or it
    /// is not there. The list is the person's again, with the frame where it
    /// was and the board back on the card beneath, and nothing asks again
    /// until they do. It goes away by itself after [`LIST_PATIENCE_MS`]. If
    /// something else has taken the list down meanwhile, the board goes back
    /// all the same.
    pub fn finish(&mut self) -> Finished {
        // Both are asked, never one or the other: each has an in-flight mark
        // to clear.
        let skipped = self.skips.finish();
        let jumped = self.turns.finish();
        if !self.turns.pending() {
            self.undo_jump();
            if let Browse::Loading { cursor, scroll, .. } = self.browse {
                self.browse = Browse::Hand {
                    cursor,
                    scroll,
                    rest: Rest::Halted { since: None },
                };
            }
        }
        Finished {
            spinner_down: skipped || jumped,
            tick: core::mem::replace(&mut self.tick, Tick::Polled),
        }
    }
}
