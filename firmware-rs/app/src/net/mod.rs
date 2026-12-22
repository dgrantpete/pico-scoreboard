//! Core 0's networking: the CYW43 radio, the embassy-net stack, and the boot
//! path that decides between joining a network and becoming one.
//!
//! The port of `main.py`'s network phase. That phase is *blocking* in the
//! MicroPython firmware — `main()` runs `start_station_mode()` to completion
//! before it starts the poller, the buttons or the watchdog — and [`bringup`]
//! keeps that shape: everything after provisioning is spawned from inside it,
//! by the arm that won.
//!
//! # Resource map
//!
//! Three PIO blocks, sixteen DMA channels, and two peripheral access crates
//! that cannot see each other's bookkeeping. Who owns what:
//!
//! | Silicon | Owner | Enforced by |
//! |---|---|---|
//! | PIO0 | `hub75`, via `rp235x-pac` | `main`'s `_owned_by_hub75` binding; the other PAC's handle goes to [`crate::hardware`] with the unit's other parts |
//! | PIO1 | [`crate::inputs`]: two buttons (15 of 32 instruction words), or a knob and its switch (25) | the handle moves into `hardware::Parts` in `main`, and from there to the controls a description names |
//! | I2C0, I2C1 | [`crate::brightness`], whichever one a description puts the light sensor on | both handles move into `hardware::Parts` in `main` |
//! | GP0–GP22, GP26–GP28 | whatever a hardware description gives each to; nothing, on a unit with none | [`crate::pins::Header`] holds all twenty-six and hands each out once, by number |
//! | **PIO2** | **cyw43's `PioSpi`, SM0, IRQ0** | [`Irqs`] and `Peripherals` below |
//! | DMA CH0 | **cyw43's `PioSpi`** | [`Peripherals::dma`] |
//! | DMA CH12–15 | `hub75` | `hub75::driver`'s public channel constants |
//! | CYW43 `WL_GPIO0` (the LED) | [`crate::led::run`], through `Control` | the handle moves there when [`bringup`] hands off |
//!
//! PIO2 exists only on the RP2350, which is one more thing the RP2040 ban in
//! SPEC §1 buys: the radio gets a whole PIO block and never has to share
//! instruction memory with the panel.
//!
//! The DMA split is the one that needs an argument, because embassy's
//! `dma::Channel::new` writes `DMA.INTE0` and enables `DMA_IRQ_0` in the NVIC —
//! a global, on hardware `hub75` also drives. It is safe because the write is
//! `write_set` against the RP2350's atomic set alias, so it touches bit 0 and
//! nothing else, and because `hub75` never enables a DMA interrupt: its four
//! channels run with `irq_quiet` set, and the one place it wants an IRQ (the
//! graceful `deinit` handshake) *polls* `DMA.INTR` instead of unmasking it.
//! Channel 0 firing `DMA_IRQ_0` therefore cannot be confused with anything the
//! panel is doing.
//!
//! # Socket budget
//!
//! [`SOCKETS`] sizes the whole stack, and station and AP mode want different
//! things, so it covers the larger of the two:
//!
//! | Socket | Station | AP | Owner |
//! |---|:-:|:-:|---|
//! | embassy-net's DNS resolver | 1 | 1 | embassy-net, always added |
//! | DHCP *client* | 1 | — | embassy-net, while `ConfigV4::Dhcp` |
//! | poller **and OTA** | 1 | — | [`api_client`] |
//! | HTTP server | 4 | 4 | task #10 (four since drill day — the iOS captive-portal storm; its module docs) |
//! | mDNS responder | 1 | 1 | [`mdns`] |
//! | captive DNS | — | 1 | [`captive_dns`] |
//! | DHCP *server* | — | 1 | [`dhcp_server`] |
//! | **total** | **8** | **8** | |
//!
//! Nine is the working ceiling; [`SOCKETS`] is 10 so that adding one consumer
//! is a budget line rather than a rewrite.
//!
//! **The OTA slot this table used to reserve is gone**, and that is worth a
//! line because it looks like an omission. An update is a *phase of the poll
//! loop* rather than a task of its own ([`crate::ota`]'s module docs argue why),
//! so the poller's connection is free for the whole download and the two can
//! never want a socket at the same time. mDNS took the slot, which is how the
//! table stayed the same size after Phase 4 added a responder.
//!
//! # Getting back on the network
//!
//! Nothing in this module reconnects, and nothing should: the failure that
//! matters (BACKLOG 69) is a radio that is off the network while the stack
//! reports no change at all, so there is no event to reconnect *on*. The way
//! back is a reset and a fresh join, decided elsewhere:
//!
//! - **A station whose link has gone quiet**: requests leave and are never
//!   answered → after three poll intervals the health gate
//!   ([`scoreboard_model::poll::gate`]) starves the watchdog → breadcrumb →
//!   reset → [`bringup`] joins again from scratch. Mandatory on every unit that
//!   updates over the air ([`crate::supervise::WATCHDOG_ALWAYS_ON`]); see
//!   [`watch_link`] for why a loop here could not have done it.
//! - **Setup mode with a network configured**: three failed attempts put the
//!   device on its own access point, and before 2026-10-14 it stayed there
//!   until somebody power-cycled it. Now, once five minutes pass with no lease
//!   granted and no request served, [`crate::supervise::setup_retry`] leaves a
//!   breadcrumb and resets, and [`bringup`] tries the network again — every
//!   five minutes or so, for as long as the network stays away and nobody is
//!   using the portal. A device with no network configured stays in setup
//!   mode; there is nothing to retry.

pub mod api_client;
pub mod captive_dns;
pub mod dhcp_server;
pub mod hosts;
pub mod mdns;
#[cfg(feature = "net-probe")]
mod probe;
pub mod status;
pub mod timesync;
pub mod wifi;

use cyw43_pio::{PioSpi, RM2_CLOCK_DIVIDER};
use embassy_executor::Spawner;
use embassy_net::{Runner as NetRunner, Stack, StackResources};
use embassy_rp::Peri;
use embassy_rp::clocks::RoscRng;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::peripherals::{DMA_CH0, PIN_23, PIN_24, PIN_25, PIN_29, PIO2};
use embassy_rp::pio::Pio;
use embassy_rp::{bind_interrupts, dma, pio};
use scoreboard_model::{Mode, Publisher, StartupExit, Store};
use static_cell::StaticCell;

use crate::net::hosts::MyHosts;
use crate::net::wifi::{Credentials, Provisioned};

bind_interrupts!(struct Irqs {
    PIO2_IRQ_0 => pio::InterruptHandler<PIO2>;
    DMA_IRQ_0 => dma::InterruptHandler<DMA_CH0>;
});

/// Socket slots in the stack's `SocketSet`. See the module docs' table.
pub const SOCKETS: usize = 10;

/// The radio's silicon, taken from `Peripherals` in `main` so the resource map
/// is decided in one place and passed here whole.
pub struct NetPeripherals {
    pub pio: Peri<'static, PIO2>,
    pub dma: Peri<'static, DMA_CH0>,
    /// WL_ON — cuts power to the radio when low.
    pub pwr: Peri<'static, PIN_23>,
    pub cs: Peri<'static, PIN_25>,
    pub dio: Peri<'static, PIN_24>,
    pub clk: Peri<'static, PIN_29>,
}

/// What the boot holds back until provisioning has finished.
///
/// `main.py` starts the button loop and the watchdog feeder from `main()`,
/// *after* `start_station_mode()` has returned — and both orderings are
/// load-bearing. The watchdog cannot be armed around a blocking join, because a
/// join takes longer than any timeout it could use; the buttons have nothing to
/// talk to until the poller exists. So they arrive here and are spawned by
/// whichever arm won, which is the same shape [`bringup`] already uses for the
/// poller and the captive portal.
///
/// Under `link-boot-integrated` the first half of that argument cuts the other
/// way: the bootloader's 8 s watchdog is already running *through* the join,
/// and deferring the feeder means nothing feeds it. That gap is
/// [`crate::supervise::boot_feeder`]'s to bridge — it starts with the executor
/// and retires the moment the arm that wins spawns the real task here.
pub struct Deferred {
    /// The unit's standing with its hardware description, and with it the
    /// controls, if the description in flash had any. They are held, not
    /// running, until the station arm says there is a poller
    /// ([`crate::hardware::Sync::listen`]). The arm that wins takes this over:
    /// the poller in station mode, [`crate::hardware::offline`] in setup
    /// mode.
    pub hardware: crate::hardware::Sync,
    pub watchdog: embassy_rp::watchdog::Watchdog,
}

/// The CYW43's own firmware, uploaded over SPI at every boot because the radio
/// has no flash of its own. Provenance and hashes: `cyw43-firmware/README.md`.
static FIRMWARE: &cyw43::Aligned<cyw43::A4, [u8]> =
    cyw43::aligned_bytes!("../../cyw43-firmware/43439A0.bin");
static NVRAM: &cyw43::Aligned<cyw43::A4, [u8]> =
    cyw43::aligned_bytes!("../../cyw43-firmware/nvram_rp2040.bin");
/// The Country Locale Matrix — channel and power limits per region. Handed to
/// `Control::init` rather than to `cyw43::new`, which is why it is a plain
/// slice and needs no alignment.
static CLM: &[u8] = include_bytes!("../../cyw43-firmware/43439A0_clm.bin");

static CYW43_STATE: StaticCell<cyw43::State> = StaticCell::new();
static STACK_RESOURCES: StaticCell<StackResources<SOCKETS>> = StaticCell::new();

/// Drives the radio: SPI transfers, firmware events, and the packet path in
/// both directions. Never returns; if it stops, the network stops.
#[embassy_executor::task]
async fn cyw43_runner(
    runner: cyw43::Runner<'static, cyw43::SpiBus<Output<'static>, PioSpi<'static, PIO2, 0>>>,
) -> ! {
    runner.run().await
}

/// Drives smoltcp: timers, ARP, DHCP, and every socket's state machine.
#[embassy_executor::task]
async fn net_runner(mut runner: NetRunner<'static, cyw43::NetDriver<'static>>) -> ! {
    runner.run().await
}

/// Bring the radio up, provision, and hand off to whichever mode won.
///
/// Borrows the [`Store`] for the whole boot, which is what makes the startup
/// screen work without a lock: `main.py` published progress from the same
/// single-threaded context that did the joining, and so does this.
///
/// The `&'static mut` is the handover. On the station path it moves into
/// [`crate::poller::run`], which owns the display state from then on and is the
/// only thing that publishes; in setup mode nothing publishes again, because
/// the setup screen does not change. Either way there is exactly one owner at
/// every instant, and the type says so.
#[embassy_executor::task]
pub async fn bringup(
    spawner: Spawner,
    store: &'static mut Store,
    mut publisher: Publisher<'static>,
    p: NetPeripherals,
    deferred: Deferred,
) {
    let Deferred {
        mut hardware,
        watchdog,
    } = deferred;
    // Step 1 of 5. `main.py` commits this from its display-init block, before
    // core 1 starts; here core 1 is already running, so this is the first thing
    // it has to render that is not the empty snapshot.
    store.set_startup_step(1, wifi::STARTUP_STEPS, "Display", "Initialized", 0, 0);
    publisher.publish(store.snapshot());

    let pwr = Output::new(p.pwr, Level::Low);
    let cs = Output::new(p.cs, Level::High);
    let mut pio = Pio::new(p.pio, Irqs);
    let spi = PioSpi::new(
        &mut pio.common,
        pio.sm0,
        // Not `DEFAULT_CLOCK_DIVIDER`. On the RP2350 that divider lands the
        // GSPI clock at 37.5 MHz, which this silicon does not reliably survive
        // (embassy-rs/embassy#3960) — the symptom is a firmware upload that
        // completes but leaves the radio wedged. RM2_CLOCK_DIVIDER is ÷3, so
        // 150 MHz → 50 MHz PIO → 25 MHz GSPI, and it is what embassy's own
        // rp235x Wi-Fi example uses.
        RM2_CLOCK_DIVIDER,
        pio.irq0,
        cs,
        p.dio,
        p.clk,
        dma::Channel::new(p.dma, Irqs),
    );

    let state = CYW43_STATE.init(cyw43::State::new());
    let (device, mut control, runner) = cyw43::new(state, pwr, spi, FIRMWARE, NVRAM).await;
    spawner.spawn(defmt::unwrap!(cyw43_runner(runner)));
    control.init(CLM).await;
    // The first instant the LED exists, and the most it can show until
    // provisioning returns the handle: solid, "radio up, deciding".
    crate::led::show_provisioning(&mut control).await;

    let credentials = Credentials::from_config();

    // Seeds smoltcp's TCP sequence numbers and ephemeral port choice. ROSC
    // entropy rather than the TRNG peripheral: this is the only randomness the
    // firmware needs and it does not justify claiming a peripheral.
    let seed = RoscRng.next_u64();
    let resources = STACK_RESOURCES.init(StackResources::new());
    // `ConfigV4::None` to start: `wifi::provision` sets DHCP or the AP's static
    // address itself, per attempt, so a half-finished lease never survives into
    // the next one.
    let (stack, runner) = embassy_net::new(device, Default::default(), resources, seed);
    spawner.spawn(defmt::unwrap!(net_runner(runner)));

    let outcome = wifi::provision(
        &mut control,
        stack,
        &mut *store,
        &mut publisher,
        &credentials,
    )
    .await;

    let station = matches!(outcome, Provisioned::Station { .. });
    let hosts = match outcome {
        Provisioned::Station { ip } => {
            // `main.py` syncs the clock here, inside step 5, before it starts
            // any service. The sync is the poller's first phase now — see
            // `net::timesync`'s docs for why it is a step and not a task — so
            // this step covers spawning it.
            store.set_startup_step(5, wifi::STARTUP_STEPS, "Starting", "Services", 0, 0);
            publisher.publish(store.snapshot());
            store.finish_startup(StartupExit::Mode(Mode::Idle));
            publisher.publish(store.snapshot());

            defmt::info!(
                "station mode: {} as {=str}, services starting",
                ip,
                credentials.device_name.as_str()
            );
            // Station mode only, as `main.py`'s task table has it: every action
            // a press can produce belongs to the poller, and in setup mode
            // there is no poller to receive one. So this is where the
            // controls start, if the unit's description has given it any yet,
            // and where it is settled that any it is given later start at
            // once.
            hardware.listen();
            // The handover. The poller takes the store, the publisher and the
            // unit's hardware description, so nothing here can touch any of
            // them afterwards — which is the point: one owner, and the borrow
            // checker enforcing it.
            spawner.spawn(defmt::unwrap!(crate::poller::run(
                store, publisher, stack, hardware
            )));
            #[cfg(feature = "net-probe")]
            spawner.spawn(defmt::unwrap!(probe::fetch_time(stack)));
            arm_watchdog(spawner, watchdog, true);

            let address = wifi::address_text(ip);
            spawner.spawn(defmt::unwrap!(mdns::serve(
                stack,
                scoreboard_portal::mdns::Responder::new(&credentials.device_name, ip.octets()),
            )));
            status::publish(status::NetStatus::Station {
                ip: bounded(&address),
                device_name: bounded(&credentials.device_name),
                configured_ssid: bounded(&credentials.ssid),
            });
            MyHosts::station(&credentials.device_name, &address)
        }
        Provisioned::Ap { reason, ip } => {
            store.finish_startup(StartupExit::Setup {
                reason,
                ap_ssid: &credentials.device_name,
                ap_ip: wifi::AP_IP_TEXT,
                wifi_ssid: &credentials.ssid,
            });
            publisher.publish(store.snapshot());

            defmt::info!(
                "setup mode: reason {=str}, ap ssid {=str}, ap ip {}",
                reason_name(reason),
                credentials.device_name.as_str(),
                ip
            );
            spawner.spawn(defmt::unwrap!(captive_dns::serve(stack, ip)));
            spawner.spawn(defmt::unwrap!(dhcp_server::serve(stack, ip)));
            // Also in setup mode: a phone that has joined the AP can then reach
            // the page by name as well as by address, and the socket is spare
            // here.
            spawner.spawn(defmt::unwrap!(mdns::serve(
                stack,
                scoreboard_portal::mdns::Responder::new(&credentials.device_name, ip.octets()),
            )));
            arm_watchdog(spawner, watchdog, false);
            // No poller, so the hardware description has no owner unless it
            // is given one: it still has to be proven if it is on trial, and
            // one can still be set through the unit's own API.
            spawner.spawn(defmt::unwrap!(crate::hardware::offline(hardware)));
            // The way back to a configured network that failed at boot — most
            // often a router that came back from a power cut slower than this
            // device did. Whether it ever fires is its own decision.
            spawner.spawn(defmt::unwrap!(crate::supervise::setup_retry(reason)));

            status::publish(status::NetStatus::Ap {
                reason,
                ap_ip: bounded(wifi::AP_IP_TEXT),
                ap_ssid: bounded(&credentials.device_name),
                configured_ssid: bounded(&credentials.ssid),
            });
            MyHosts::ap(&credentials.device_name, wifi::AP_IP_TEXT)
        }
    };

    // Task #10's Host-header check reads this. Published rather than returned
    // because the HTTP server is a sibling task, not a child of this one.
    hosts::publish(hosts);
    hosts::with(|hosts| {
        // Worth a line: it says exactly which `Host` values will be served and
        // which will be treated as a hijacked probe, which is otherwise only
        // discoverable by pointing a phone at the device.
        defmt::info!(
            "http host check: \"{=str}\", \"{=str}.local\", \"{=str}\"{=str}",
            hosts.device_name(),
            hosts.device_name(),
            hosts.address(),
            if hosts.captive() {
                ", anything else redirects to the setup page"
            } else {
                ", anything else is served normally"
            }
        );
    });

    // Last, and only now: the server answers `Host` questions out of what was
    // just published, so starting it earlier would open a window in which a
    // request could be answered against no host set at all.
    crate::http::start(spawner, stack);

    spawner.spawn(defmt::unwrap!(watch_link(stack)));

    // The control handle's owner from here on. Nothing after provisioning
    // asks the radio anything — a lost link is recovered by a reset, not a
    // rejoin (see `watch_link`) — so the LED task takes the handle for life,
    // and anything that later needs it has to come to the task that holds it.
    spawner.spawn(defmt::unwrap!(crate::led::run(control, station)));

    // The radio outlives this function either way — the runner task owns the
    // hardware and `led::run` the handle. What ends here is the *boot*, which
    // is why this task returns instead of parking: the `Store` and the
    // `Publisher` have moved to whoever owns them next, and nothing else it
    // holds has a reader.
}

/// Start the watchdog task, unless this is a bench build whose configuration
/// says not to.
///
/// Under `link-standalone` this is opt-in and off by default, which is
/// `main.py`'s arrangement and the reason a bench session can halt the core at
/// a breakpoint without the device rebooting under the debugger a few seconds
/// later.
///
/// Under `link-boot-integrated` there is no choice to make, twice over. The
/// bootloader armed an 8 s watchdog before this program's first instruction
/// and it cannot be disarmed, so the feeder is mandatory — the first
/// boot-integrated boot on hardware (2026-08-16) starved eight seconds after
/// every boot, at the splash, without this arm. And the health gate is
/// mandatory too, because that is every unit that updates over the air and
/// none of them has a developer at a debugger;
/// [`crate::supervise::WATCHDOG_ALWAYS_ON`] carries the argument and the field
/// outages that made it. `watchdog.enabled` is not read there at all, and the
/// timeout still is.
///
/// `station` decides whether the poller's health counts. It must not in setup
/// mode: there is no poller there by design, so nothing would ever be asked or
/// answered, and only the render loop counts. Setup mode's own way back to the
/// network is [`crate::supervise::setup_retry`], which is not a watchdog
/// matter and runs whatever this decides.
fn arm_watchdog(spawner: Spawner, watchdog: embassy_rp::watchdog::Watchdog, station: bool) {
    let (enabled, timeout_ms, poll_interval_s) = crate::config::with(|config| {
        (
            config.watchdog.enabled,
            config.watchdog_timeout_ms(),
            config.display.poll_interval_seconds,
        )
    });
    if !enabled && !crate::supervise::WATCHDOG_ALWAYS_ON {
        defmt::info!("watchdog: disabled by configuration");
        return;
    }
    if !enabled {
        // Worth a line: it is the one place the stored setting and the
        // device's behaviour disagree, and somebody reading the log with the
        // settings document open deserves to be told which one won.
        defmt::info!(
            "watchdog: always on in a boot-integrated build; watchdog.enabled = false is a \
             bench setting and is not consulted"
        );
    }
    spawner.spawn(defmt::unwrap!(crate::supervise::watchdog(
        watchdog,
        timeout_ms,
        station.then_some(poll_interval_s),
    )));
}

/// Copy into a bounded string, truncating. Every caller passes a value already
/// bounded by the same limit — an SSID, a device name, a dotted-quad — so the
/// truncation is unreachable and exists to avoid a fallible return nobody could
/// handle.
fn bounded<const N: usize>(text: &str) -> heapless::String<N> {
    let mut out = heapless::String::new();
    for character in text.chars() {
        if out.push(character).is_err() {
            break;
        }
    }
    out
}

/// The API spelling of a setup reason, for logs and for task #10's
/// `/api/status`. `api_routes.py`'s `setup_reason` field, verbatim — note that
/// it is **not** the model's enum name: the wire says `no_network_configured`
/// where the model says `NoConfig`.
pub fn reason_name(reason: scoreboard_model::SetupReason) -> &'static str {
    use scoreboard_model::SetupReason;
    match reason {
        SetupReason::NoConfig => "no_network_configured",
        SetupReason::ConnectionFailed => "connection_failed",
        SetupReason::BadAuth => "bad_auth",
    }
}

/// Log every transition of the stack's IPv4 configuration.
///
/// Deliberately **not** a reconnect loop: `main.py` has none either, and it
/// could not be one that works. BACKLOG 69's failure — the radio off the
/// network while embassy-net still believes its configuration is up — fires no
/// transition here at all, so a loop keyed on these events would sit through
/// exactly the outage it was written for.
///
/// The recovery path is the reset. A station that loses its link surfaces as
/// requests that are never answered; after three poll intervals of that the
/// health gate starves the watchdog, the breadcrumb says why, and the next boot
/// rejoins from scratch — the one known way to clear whatever state the radio
/// was in. On every unit that updates over the air that path is mandatory
/// ([`crate::supervise::WATCHDOG_ALWAYS_ON`]). What this task buys is the
/// difference between diagnosing a drop from the log and guessing at it.
#[embassy_executor::task]
async fn watch_link(stack: Stack<'static>) -> ! {
    loop {
        stack.wait_config_up().await;
        match stack.config_v4() {
            Some(config) => defmt::info!("link: up, address {}", config.address),
            None => defmt::info!("link: up, no ipv4 configuration"),
        }
        stack.wait_config_down().await;
        defmt::warn!("link: ipv4 configuration dropped");
    }
}
