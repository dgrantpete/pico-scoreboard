# pico-scoreboard Firmware Rewrite — Rust/Embassy Specification

**Status:** Shipped, in soak. Phases 0–4 are complete and this firmware is *the*
firmware on the seated production unit as of 2026-08-16 — a Pico 2 W behind
embassy-boot, running published version `2026.08.16-108bc85` off the `stable`
channel, with a two-week soak started that day. `main` is the branch of record.
The document stays living: each section carries the corrections that contact
with hardware forced, and those corrections are the point.
**Scope:** `firmware/` only — the backend stays as-is
**Target:** Raspberry Pi Pico 2 W (RP2350A + CYW43439), Cortex-M33, `thumbv8m.main-none-eabihf`
**Prime directive:** feature parity with the MicroPython firmware, then the stretch goals — never both at once.

---

## 1. Goals and non-goals

### Goals

1. Full feature parity with the current MicroPython firmware: Wi-Fi provisioning with AP fallback and captive portal, SPA web UI with the existing REST surface, backend polling over the packed wire format, per-sport rendering at 20 FPS on core 1, OTA with staged/trial/rollback semantics, watchdog + thread-health supervision, auto-brightness, the two buttons, QR setup flow. **Not the rotary encoder** — it is wired on the board and `main.py` never touches it; its only consumer is `hardware_diagnostic.py`, which §12 turns into a `--features diag` build. Porting it would be adding a feature under cover of a parity release.
2. **Single source of truth for the wire format**: one `no_std` crate consumed by both the backend and the firmware. `tools/wire_format_check.py` is retired.
3. **No-alloc policy**: no `#[global_allocator]` is installed. Total RAM usage = statics + stacks, verifiable at compile time. The escape hatch (allocator that forbids post-init allocation) exists as policy but is not used unless a dependency forces it — see §10.
4. A written, maintained **RAM budget** (§11) from day one.
5. Host-testable logic: everything that isn't touching a peripheral compiles and tests on the desktop.

### Non-goals (for the parity release)

- Direct-to-ESPN standalone mode and the streaming PNG decoder. These were Phase S (§13), which was dropped and deleted from `main`; the backend is the only data path.
- Matter/HomeKit integration (bridged via Home Assistant per existing plan; no device-side work).
- Backend changes beyond: (a) consuming the shared wire crate, (b) serving signed whole-image OTA artifacts (§8).
- Supporting the original RP2040 Pico W. RP2350-only simplifies flash/boot decisions.

---

## 2. Toolchain and workspace

### Toolchain

Install/flash/logging instructions are `firmware-rs/TOOLCHAIN.md`; what follows
is the rationale.

- Stable Rust, `thumbv8m.main-none-eabihf` target — pinned in `rust-toolchain.toml`.
- `probe-rs` + Raspberry Pi Debug Probe for flash/debug; `defmt` + `defmt-rtt` for logging; `panic-probe` for panics; `flip-link` for stack-overflow protection (stack placed below `.bss`/`.data` so overflow faults instead of corrupting statics).
- `picotool`/UF2 remains available as the probe-less fallback and is the format OTA images are built from (bin, not UF2, for the OTA path).
- CI: `cargo build` for the firmware target, `cargo test` on host for all logic crates, `cargo size` output tracked per commit (budget regression check).

### Workspace layout

```
pico-scoreboard/
├── backend/                  # unchanged, now depends on crates/scoreboard-wire
├── crates/
│   ├── scoreboard-wire/      # no_std, no-alloc. THE wire format. Shared.
│   ├── scoreboard-model/     # no_std. Sport state models + display-facing view logic
│   ├── scoreboard-render/    # no_std. Layout, textfold, geometry, menu, glyph blitting
│   ├── scoreboard-input/     # no_std. Button PIO program + fold, league menu, brightness curve
│   ├── scoreboard-config/    # no_std. The config document, its merge and its invariant
│   ├── scoreboard-hardware/  # no_std. What is wired to a unit: the description's format
│   │                         # and checks, and which description a unit runs (§4.1)
│   ├── scoreboard-log/       # no_std. The RAM ring, and the crash breadcrumb's encoding
│   ├── scoreboard-portal/    # no_std. Captive-portal DNS answers + the Host check
│   └── hub75/                # no_std. The driver: PIO programs, BCM, DMA chaining
├── firmware-rs/
│   ├── boot/                 # embassy-boot bootloader binary
│   ├── layout/               # scoreboard-layout: flash/RAM constants, THE source.
│   │                         # Moved up out of app/ in Phase 4, when the
│   │                         # bootloader started needing the same table
│   └── app/                  # the application binary
│       ├── build.rs          # font + SPA asset embedding, memory.x generation
│       └── src/
│           ├── main.rs           # init, task spawning, core-1 launch
│           ├── net/              # wifi.rs (provisioning), captive_dns.rs,
│           │                     # api_client.rs (reqwless), server.rs (picoserve)
│           ├── ota.rs            # FirmwareUpdater glue, manifest client (Phase 4)
│           ├── storage.rs        # the flash map: config document + breadcrumb
│           ├── config.rs         # the running configuration, behind one lock
│           ├── supervise.rs      # watchdog + health gate, panic handler, reset
│           ├── hardware.rs       # the unit's hardware description: flash, pins, order (§4.1)
│           ├── pins.rs           # a header pin from its number; the pin report
│           ├── inputs.rs         # PIO1 and the 50 ms button drain
│           ├── brightness.rs     # the 5 Hz loop; veml7700.rs is its I2C half
│           └── display_core1.rs  # core-1 executor: render loop @ 60 FPS
└── firmware/                 # MicroPython tree. No unit runs it; it is the
                              # parity reference (INVENTORY.md) and holds the
                              # font sources
```

**Crate boundary rule:** `crates/*` never import embassy or touch hardware; they are pure `core` (+`heapless`) and fully host-testable. `firmware-rs/app` owns all peripherals and I/O and stays thin. This is the same discipline as the current `scoreboard/` package vs `main.py` split, made compile-enforced.

---

## 3. `scoreboard-wire` — the shared crate (Phase 0, ships before any firmware exists)

- Extract the normative definitions from `backend/src/wire.rs` into `crates/scoreboard-wire`: header layout (version byte, state byte), game-state codes, length-prefixed strings, game-list entries, `TeamColors`, `TeamState`, `PregameTeam`, `LastPlay`, per-sport payload layouts (MLB / NBA / soccer).
- `#![no_std]`, no `alloc`. Strings are represented as offsets/lengths into the caller's receive buffer (`&str` borrows) or bounded `heapless::String<N>` where ownership is required — decide per field from actual max lengths observed in `backend/testdata/` (add a host test that asserts the corpus fits the bounds).
- Two API surfaces: `encode` (used by backend; std-compatible because no_std code runs fine under std) and `decode` (used by firmware, and by backend tests for round-tripping).
- Error type mirrors today's `DeserializeError` including byte-offset context (`@29`-style) — this diagnostic has already earned its keep.
- Backend migrates to this crate immediately. **This step has standalone value even if the rewrite stalls**: wire drift becomes a compile error, and `wire_format_check.py` (≈1.4 k lines) is deleted.
- `WIRE_VERSION`, the version of every game detail, stays 2; the rewrite must not require a wire bump. Since 2026-10-14 it has carried five sports: MLB, NBA, NHL, football (NFL and college) and soccer. Hockey arrived as new payloads on new endpoints, and that needed no bump either, because the version byte gates a layout per endpoint (NHL.md §4). The NBA's court screens (2026-11-08) grew an existing endpoint's payloads through an extension level the device asked for in its `Accept` (`ext=2`). **Since 2026-12-22 there is one layout per payload and state and nothing to negotiate:** basketball's is byte for byte what level 2 was, every block required, and the backend ignores the parameter released firmware still sends (NBA.md §4).
- **The games list has a version of its own, 3** (`games::LIST_VERSION`, 2026-12-22, built and unreleased; the layout is `crates/scoreboard-wire/src/games.rs`'s). After the version byte and a `u8` count, each game is a state, a flags byte and its id, and, if the flags say so, one row of an on-screen list: scores, start time, both teams' primary and alternate colours, both abbreviations (at most 8 bytes) and a status word (at most 5) ready to draw. The flags are play stopped, row follows, inning arrow up or down, and called off; the other bits must be zero. A game is 12 bytes without a row and at most 60 with one, at nine-digit ids. Decoding is strict: an unknown version, a reserved flag, both arrows, a string over its bound, a truncated body and trailing bytes are each their own error. Version 2, ids and states only, is deleted at both ends, so **this change needs the backend and the firmware released together**; what released firmware does with a version-3 body is pinned by `tests/fielded_list.rs`.
- **What the backend sends of a list** (`backend/src/shared/wire.rs`): rows for at most 48 games a league and a body of at most 3,584 bytes, which is the device's 4,096-byte receive buffer less the 512 it allows for headers. The least urgent go first, finished before to-start before in-play, rows before games, and what is dropped is logged. Games stay in the feed's order. The ETag is a hash of the body, version byte included, so it changes with every field a row shows; the JSON list has its own, over its own body.

---

## 4. Concurrency architecture

- **Core 0:** embassy executor. Tasks: net supervisor (wifi state machine), poller, HTTP server (picoserve, one task per connection — **four**, see §7.3), mDNS responder, storage/log flush, brightness loop, input loop, watchdog feeder. The OTA client and the time sync are *phases of the poll loop* rather than tasks of their own, which is what returned the socket §7.1 had reserved for OTA.
- **Core 1:** second embassy executor (embassy-rp multicore), running exactly one task: the render loop. Core 1 never touches the network, storage, or the allocator-that-doesn't-exist. Its stack lives in SRAM allocated at spawn (embassy-rp `spawn_core1` takes an explicit static stack — size it in the budget, §11).
- **Core 0 → Core 1 handoff** replaces today's "immutable after construction, read by the display thread" convention with a compile-checked equivalent: a double-buffered snapshot —
  - `scoreboard-model`'s `SnapshotChannel`: **three** `ScoreboardSnapshot` slots in a `static`, one atomic index cell, ownership moving by atomic swap. Core 0 publishes; core 1 latches at the top of each frame and renders from that reference for the whole frame. The seed read "`[ScoreboardSnapshot; 2]`" — a double buffer races, because a latched frame outlives the publish that supersedes it and two commits can land inside one frame. Rationale and the measured cost: BUDGET.md, "Correction to SPEC §4". A snapshot is 4,056 B today (pinned in `scoreboard-model`'s tests; +280 B on 2026-12-22 for the visible rows of the list of games, 3,776 B before it): it holds all five sports' views side by side, the NBA's court view the largest at 496 B (NBA.md §5; 3,848 B until five fields nothing drew went on 2026-11-09, 3,224 B before the court screens). The channel is 12,176 B.
  - `ScoreboardSnapshot` lives in `scoreboard-model`, contains no borrows into network buffers (bounded owned fields), and is `Copy`-free but `Sync`.
  - Anything higher-rate (brightness value) is a plain `AtomicU8`.
- MicroPython idiom → embassy mapping (for the mechanical port): `create_task` → `#[embassy_executor::task]` + `spawner.spawn`; `asyncio.Event` → `embassy_sync::signal::Signal`; `wait_for(x, t)` → `embassy_time::with_timeout`; `sleep_ms` → `Timer::after_millis`; `ticks_ms` arithmetic → `Instant`/`Duration`.

### 4.1 What is wired to a unit (2026-12-21)

**The firmware has no pin map.** Until this section, `main` gave `PIN_10` to
a button and `PIN_0` to the light sensor, and the panel's pins were a constant
in `hub75`. Units are no longer all built alike (two buttons or a knob, a
light sensor or none, the panel on different GPIOs), so what a unit drives is
in its **hardware description**: a small JSON document, kept by the backend
under the chip's ID and in the unit's flash, whose format, checks and every
decision are `crates/scoreboard-hardware`, host-tested. The four GPIOs that
go to the radio on the module are the only ones still named in the source.

- **Nothing off the module is configured until a description is validated.**
  `pins::Header` holds the twenty-six header pins, and a pin leaves it only
  by the number a validated description gives it. A unit with no description
  runs its radio, HTTP server, poller and updates with a dark panel.
- **Boot order.** Flash is read before core 1 starts, as everything is (§9):
  the configuration, the bootloader's verdict, and now the description
  (`hardware::load`), including the one write that counts a boot of a
  description still on trial. Core 1 then starts, always, on a panel that is
  absent (`display_core1::Panel`). `hardware::start` runs on core 0 after
  that, once per boot: as the executor starts when a description was in
  flash, or from the poll loop when the first one arrives, with no reset. It
  builds the panel's driver and hands it to core 1, opens the light sensor's
  bus on whichever I2C controller the description names, starts the
  brightness loop, and gives the controls their pins.
- **Two ways in.** `GET /hw/<chip id>` on the backend, asked by the poll loop
  on its one client (at once, then every 20 s while unbound and young, every
  minute while unbound, hourly while bound), and `PUT /api/hardware` on the
  unit. The backend's row wins wherever it has spoken (`sync`'s module docs
  have the table).
- **A description that has not run on a unit is never the only thing its
  next boot can reach for.** Confirmed firmware stores it as a counted
  candidate before a pin moves and proves it after thirty seconds; two
  failed boots set it aside. Firmware on trial writes nothing and binds from
  memory. **Nothing is written to flash, and nothing resets the unit, on
  account of a description while the image is on trial.**
- **The trial depends on it** (§8, §12): an image is confirmed only after
  thirty seconds of driving a *display* from a description, and one driving
  none at 300 s of uptime is given up to the bootloader. A unit described
  with no display therefore takes no update over the air: that is the
  deliberate cost of the rule, whose other side is an update that could be
  confirmed with the panel dark. The description a trial ran on is written
  as the proven record the moment the image is confirmed, before the
  backend is asked anything more.
- **A candidate that failed does not stay to be run again.** Set aside, it
  is kept only so that the firmware it took down does not take it up while
  it is still on offer. It is removed when that firmware is replaced, or
  when the offer goes back to the proven description
  (`sync::Decision::Withdraw`): a power-on gives any candidate in flash its
  boots back.
- **The way back.** `GET /api/hardware/pins` reads every header GPIO's
  function, direction, levels and pulls out of the chip, so a description can
  be checked against what the firmware made of it without a probe.

KNOB.md section 8 has the routes, the status fields and how a unit in the
field crosses over; `hardware.rs`'s module docs have the order of the writes.

---

## 5. HUB75 driver (`crates/hub75`)

Port of `firmware/src/lib/hub75/`, same hardware strategy, new implementation:

- PIO programs re-expressed with `pio::pio_asm!` (compile-time assembly). Two state machines as today: data SM and row-address SM, latch-safe/latch-complete IRQ handshake preserved.
- **DMA:** embassy-rp's DMA API does not express the read-address-trigger chaining the current driver uses. The driver programs DMA control blocks directly against `rp235x-pac` (alias channels, `READ_ADDR_TRIG` at the documented offsets — the register constants come straight from the PAC, closing the loop with the SVD work). Wrap the unsafe PAC use inside the crate; the public API is safe.
- BCM bitplane framebuffers: `static` arrays, double-buffered, sized by `const` panel geometry (compile-time features or const generics for 64×32 / chained variants — match whatever the current build system parameterizes).
- Gamma: `const` LUT generated by a `const fn` or `build.rs` (replaces `gamma.py`).
- Public API mirrors the current `Hub75Driver`/`Hub75Display` split: driver owns PIO+DMA+timing; display exposes pixel/blit/fill on the back buffer plus `swap()`. The back buffer is RGB888, three bytes a pixel, since BACKLOG 115 (the MicroPython display's RGB565 was `framebuf`'s format, not a requirement); the driver packs it with `load_rgb888`, the render crate's `Canvas` draws and blits into it in eight bits a channel, and the display's own RGB565 sprite blit, which nothing called, is gone.
- The crate ships with a host-side "simulator" feature: same display API rendering into a plain in-memory buffer, so `scoreboard-render` tests can assert pixels on the desktop (the role the MicroPython tree's `tools/preview/` harness played for unit tests; that harness was deleted 2026-11-08 with BACKLOG 116).
- Brightness control (global dim via OE timing) preserved; hook for the auto-brightness loop is a single atomic, per §4.

**Risk note:** this is the subsystem with the most hardware-timing risk. It is deliberately scheduled first among firmware crates (Phase 1) and validated standalone with test patterns before anything else is built on it.

---

## 6. Rendering and application logic (`scoreboard-model`, `scoreboard-render`)

Mechanical port; largest volume, lowest risk:

- `state.py` → `scoreboard-model`: the sport/state machine, poller-facing update logic, snapshot construction. Plain enums + structs; the MicroPython "plain attributes, no property descriptors" performance contortion disappears.
- `display.py`, `screen_geometry.py`, `textfold.py`, `menu.py`, per-sport render modules (`mlb.py`, `nba.py`, `soccer.py`, `football.py`, `inning_half.py`) → `scoreboard-render`. Viper blit kernels become ordinary Rust.
- **Fonts:** retarget `tools/compile_fonts.py` to emit Rust (`build.rs` invokes it, or port the generator): `static GLYPHS: [Glyph; N]` with the same MONO_HLSB packing; `FontWriter` API preserved. All `&'static`, zero init cost, no import-time table building.
- **Art (since 2026-11-08, BACKLOG 116):** everything geometric is drawn in code, with the numbers beside the math that reads them — the court, the rink (whose `STRIP` and foot constants are also hockey's goal projection), the three-stars star, the count dot, the inning arrows, the toasts' padlock and spinner ring — each pinned to exact pixels by its tests. The four hand-drawn sprites (the MLB diamond and base marker, the football and its field) are 8-bit PNGs in `crates/scoreboard-render/art/`, compiled into the committed `src/generated/art.rs` by the `tests/art_compile.rs` test (4 bpp through a palette whose index 0 is see-through; `SCOREBOARD_BLESS_ART=1` regenerates, and the test fails when the module is stale); their positions are geometry-table fields. No build script, Python or Aseprite is involved. The basketball court is code run on the host instead of the device: its static pixels depend only on the camera and the rule book, so `tests/court_compile.rs` draws them into the committed `src/generated/court.rs` as runs (`SCOREBOARD_BLESS_COURT=1` regenerates, and the test fails when stale), and the device fills those runs in the frame's team colours and projects the marks through the same camera (NCAAB.md E1, 2026-11-10). Until then the art was three `.aseprite` files compiled by `tools/compile_layout.py`.
- **What takes the panel, in order** (`frame::render`): the league menu, then the list of games, then the mode (a game, `no games`, the error screen and the rest). The first two are full-screen views over the mode, which goes on committing beneath them. An error, an update's progress and `no games` close the list, so none of them comes up hidden. The list (2026-12-22, built, never on a panel) is six rows of ten pixels, drawn by `scoreboard-render`'s `slate.rs` from the snapshot's `SlateView`, whose texts core 0 has already formatted; its dwell line, pulse, fade and spinner are derived on core 1 from time stamps. It is redrawn every frame while it is up. What it looks like and does is KNOB.md section 5.
- **QR codes:** setup-flow QR (replaces `miqro`). Preferred: a no-alloc no_std QR crate; the encoder needs ~4 KB of scratch for the largest version used — provide it as a caller-owned buffer. If no suitable crate passes the no-alloc audit (§10), port the needed subset of miqro (it is small and the format is stable).
- Text scrolling, animations, brightness curves: direct port; assert frame-time headroom with a defmt timing probe around the render loop (budget: one frame period — ≤ 50 ms at the 20 FPS this was specified for, ≤ 16.7 ms since task #17 moved the loop to 60 FPS; expected: low single-digit ms). **Measured on silicon, Phase 3: worst frame 7.4 ms, worst render 2.0 ms, zero overruns** — see BUDGET.md, "Core 1: measured frame times". Dropping MicroPython's strip pre-rendering was the right call by roughly 35×, and it is what left enough headroom for 60 FPS to be a constant change rather than an optimisation project. Three quarters of that frame was never the render path but `hub75`'s repack, which task #20 then rebuilt on fused tables: `show` measured **2,241 µs** against 5,250 (BACKLOG 63, closed 2026-08-09 on device), taking core 1's duty at 60 FPS from ~44 % to ~20 %.
- Host tests: golden-image tests per sport/state using `backend/testdata/*.json` replayed through the backend encoder → wire bytes → firmware decode → render into the simulator buffer. This was the parity harness for the whole port. **Built and green — see `firmware-rs/PARITY.md`** for the verdict table, how time is pinned, and what is deliberately out of scope. Since 2026-10-01 the same corpus runs as Rust-owned golden frames (`tests/golden_frames.rs`): the MicroPython firmware is frozen, and a deliberate visual change is re-blessed rather than mirrored. Hockey, the fifth sport (`firmware-rs/NHL.md`), has no MicroPython screen at all: it was built in Rust and joined that corpus directly. The NBA's court and game-leaders screens (`firmware-rs/NBA.md`, 2026-11-08) replaced its parity screens the same way, over a corpus of real paired fixtures.

---

## 7. Networking

### 7.1 Stack

`cyw43` (with firmware blobs checked in) + `embassy-net` (smoltcp). Buffer sizes are budget lines (§11). The seed read "sockets for {poller, HTTP server ×2, DNS, OTA}"; what got built is `net::SOCKETS = 10` covering the larger of the two modes at eight — resolver, DHCP client, poller-**and**-OTA (one connection, never concurrent), HTTP server ×4, mDNS in station mode; resolver, HTTP ×4, mDNS, captive DNS, DHCP *server* in AP mode. DHCP client in station mode; static 192.168.4.1/24 + DHCP server behavior in AP mode as today.

**Built and measured on silicon, Phase 3.** The resource map, the socket table
and the reasoning behind both live in `firmware-rs/app/src/net/`'s module docs;
the sizes are BUDGET.md's. Three things this section did not anticipate:

- **The radio takes PIO2 and DMA CH0.** PIO2 exists only on the RP2350, so
  §1's RP2040 ban buys the panel an undivided PIO0 and leaves PIO1 for the
  buttons. embassy's `dma::Channel::new` writes `DMA.INTE0`, which `hub75`
  also drives through the other PAC — safe because the write goes through the
  RP2350's atomic set alias and `hub75` never unmasks a DMA interrupt at all.
- **`cyw43_pio::DEFAULT_CLOCK_DIVIDER` is wrong for this chip.** It lands the
  GSPI clock at 37.5 MHz, which the RP2350 does not reliably survive
  (embassy-rs/embassy#3960). Use `RM2_CLOCK_DIVIDER` (÷3 → 25 MHz), as
  embassy's own rp235x example does.
- **The firmware blobs are vendored, not a crate.** The one `cyw43-firmware`
  crate on crates.io is a third-party republish that predates `cyw43` 0.7.0's
  NVRAM argument and ships no NVRAM blob, so it cannot satisfy the API. The
  three files, their upstream commit and their SHA-256s are in
  `firmware-rs/app/cyw43-firmware/README.md`. They cost **232,803 B of flash**
  and no RAM, and Phase 4 should count them in every OTA transfer.

### 7.2 Provisioning / captive portal

Port of the `main.py` flow: try station with stored credentials (bounded retries, status-string mapping) → on failure, AP mode with SSID per current scheme, QR on panel, captive DNS answering all A queries with the AP IP (`captive_dns.rs`, ~100 lines on a UDP socket), HTTP catch-all redirecting hijacked Host headers to `/#/setup`, exactly mirroring today's semantics (legit Host → 404, foreign Host → 302).

**Built and bench-validated, Phase 3**, with the AP-mode DHCP server that this
section forgot MicroPython was getting free from lwIP (decision record in
Appendix A). The retry semantics are `net::wifi`'s module docs, including the
table that maps every `wlan.status()` code the state machine acted on onto a
`cyw43::JoinError`, and the three deviations the change of mechanism forced.

**A fourth deviation, and a behaviour `main.py` never had (2026-10-14): setup
mode with a configured network retries it.** Exhausting the three attempts used
to be final until somebody power-cycled the unit, and the commonest way to
exhaust them is a power cut — the router and the scoreboard go down together
and the scoreboard comes back first. Now, in setup mode for `connection_failed`
or `bad_auth` (never `no_network_configured`), five minutes with no DHCP lease
granted and no HTTP request served resets the device to run the station flow
again, leaving a `setup retry` breadcrumb at `/api/logs/previous`. Five because
it is long enough for a phone to join the access point and type a password —
and any portal activity restarts the count — and short enough that a router
outage costs minutes rather than days. The decision is
`scoreboard_model::poll::setup_retry`, host-tested; the task is
`supervise::setup_retry`.

The portal's two *decisions about bytes* — what a DNS answer looks like, and
whether a `Host` header names this device — live in `crates/scoreboard-portal`
rather than in the firmware, so they are host-tested (§2's crate-boundary rule).
The firmware keeps the sockets. Task #10 gets `MyHosts` ready-made; note the two
deviations its docs record, one of which fixes a latent `main.py` bug where a
station-mode request for an unknown path was answered with a redirect to
192.168.4.1.

**`.local` resolution: this section was wrong, and Phase 4 fixed it.** The
claim here was that DHCP option 12 is enough because MicroPython only ever
called `network.hostname()`. It is not: MicroPython's port compiles lwIP with
`LWIP_MDNS_RESPONDER`, so the panel answered multicast queries before any
Python ran, and option 12 only teaches the *router* — which most resolvers go
around. So the Phase 3 app silently lost `<device_name>.local`, and Phase 4
gave it back with a responder of its own: `scoreboard_portal::mdns` decides the
bytes, `net::mdns` owns the socket, in both station and AP mode.
embassy-net's own `mdns` feature stays off (its `multicast` feature is what is
on, so smoltcp accepts `224.0.0.251` at all); `edge-mdns` was audited and
rejected on proportion — Appendix A carries both. The device answers for its
configured `device_name`, which is plain `scoreboard` by default and therefore
`scoreboard.local`. mDNS *delivery* is not yet reliable end to end on this LAN —
BACKLOG 90 has the drill-day diagnosis, which points at the AP's multicast
distribution rather than at the responder.

### 7.3 HTTP server (picoserve)

- Routes: port of `api_routes.py` + `main.py` handlers (status, config get/set, network scan/join, OTA trigger, memory/health stats — memory stats become static-budget + stack-watermark readouts instead of GC numbers).
- SPA: `index.html.gz` embedded via `include_bytes!` in `build.rs` from `frontend/`'s build output; served with `Content-Encoding: gzip` and a build-time ETag (hash computed in `build.rs`, replacing the runtime `_compute_index_etag`). The `/rom/` fallback path disappears — there is no filesystem.
- JSON request/response bodies: `serde` with `derive` into fixed/borrowed types (serde works no-alloc when deserializing to borrowed `&str`/bounded types); responses serialized into a caller-owned buffer.

**Built, bench-validated in Phase 3, and in production since drill day**
(picoserve `=0.19.0`). Every endpoint in `api_routes.py`'s table is served with
its original status codes and body shapes; the deviations, all of them
deliberate, are PARITY.md's.

**It serves four connections, not two, and that number was bought with a
failure.** picoserve serves one connection per task, so four connections is
four tasks and four sets of buffers — 100,612 B of the budget, the largest line
in BUDGET.md after the framebuffers. Two was enough for the SPA's logs page
polling beside the settings page, and it was *not* enough for an iPhone's
captive-portal sheet during setup (drill day, 2026-08-16): iOS opens the
captive probe, the page, Safari's speculative preconnects that never send a
request, and the SPA's fetches at once, and the SWD capture showed a stalled
writer pinning one of the two slots through its full 10 s timeout while the
sheet's fetches died in the backlog — "Connection Error" on the setup page, on
the network the device itself is running. The capture never showed more than
three live connections plus one wedged, which is where four comes from.
`http`'s module docs carry the timeout table that covers the same failure in
finer grain. Four more things this section did not anticipate:

- **A buffer inside a request handler is not a buffer, it is a buffer times the
  router's depth.** picoserve's router is a *type* — each `.route()` wraps the
  previous one as its fallback — so the "handle a request" future contains
  every layer's handler future and the whole fallback chain beneath it.
  Measured: raising the JSON response buffer from 256 B to 3,072 B and the log
  chunk from 256 B to 2,048 B grew the two server tasks' arenas by
  **202,752 B**, a 22× multiplier on 4,608 B of buffer. Response buffers
  therefore live in a pool (`http::scratch`) and handler futures hold an
  8-byte lease. This is the single most important thing to know before adding
  a route or a response type.
- **`serde` deserialization is the flash cost, not the server.** One function
  — `ConfigPatch::deserialize`'s generated visitor — is 35,582 B of the image.
  Worth knowing before the config grows a section.
- **The config's live-apply crosses a core boundary.** MicroPython called
  `update_display_gamma(config)` directly because its driver was a global; here
  core 1 owns the driver by value, so a change is *sent* (`settings`'s
  `Signal`) and applied at the top of a frame. It carries the set of hooks to
  run, not just the values, so a `PUT` that changes an SSID does not rebuild
  the gamma LUT — which is visible on the panel and measurably expensive.
- **A gamma change used to cost 27.5 ms on core 1** (256 `libm::pow` calls),
  over half a 50 ms frame and more than a whole 16.7 ms one. Task #17 moved the
  expansion to core 0, where the request already is: `hub75::gamma::GammaTable`
  crosses the seam instead of a `Gamma`, and no entry point is left that makes
  the driver expand one. BUDGET.md carries the number and BACKLOG 68 the
  history.
- **Three routes for the unit's hardware description (2026-12-21, §4.1).**
  `GET` and `PUT /api/hardware`, the description itself, in the same form the
  backend serves it at `/hw/<chip id>`; and `GET /api/hardware/pins`, every
  header GPIO's state as the chip reports it. `/api/status` gained
  `device_id` and `hardware`. None has a counterpart in `api_routes.py`; the
  contract is in `http/routes.rs`'s module docs, and the field names in
  `http/status.rs` and `scoreboard_hardware::report`.

### 7.4 Backend client (reqwless)

- Port of `api_client.py` + `poller.py`: plain-HTTP as today (the https→http downgrade becomes simply configuring an http URL; keep the config-side https URL rewrite behavior so existing configs migrate), `Accept: application/x-scoreboard-struct`, ETag/backoff/jitter semantics copied from the Python, decode via `scoreboard-wire` straight out of the receive buffer, snapshot publish per §4.
- Time sync: same backend endpoint as today over plain HTTP; feeds an `embassy_time`-anchored wall-clock offset (no RTC dependency).
- **Which UTC offset a unit uses** (2026-12-22, `net::timesync::utc_offset_s`): the one a person set by hand on the settings page (`/api/timezone`), if there is one; otherwise the backend's lookup of the unit's network address, `/time`'s `utc_offset`; otherwise none, and start times are left off the panel. Never a browser's: a unit set up in one home and given to another kept the giver's timezone that way. The lookup is made hourly, which bounds how late a daylight-saving change shows, and every minute until the first one works. An answer without an offset leaves the last one in use. An override is a fixed offset and does not follow daylight saving. The request carries the unit's `X-Device-Id`, and the backend logs one `time served` line for each answer with that ID and the offset, and never the address: a unit placed wrongly is found there, and put right only by an override set at the unit.

**Built and bench-validated, Phase 3** (reqwless `=0.14.0`, on the one socket
§7.1 reserved). The endpoint-for-endpoint comparison against `api_client.py`
and `poller.py` is PARITY.md's; the module docs in `app/src/poller.rs`,
`app/src/net/api_client.rs` and `app/src/logos.rs` carry the reasoning. There is
no "backoff/jitter semantics" to copy — **`poller.py` has neither**, the sleep
is always `poll_interval_seconds`, and the port keeps it that way.

**What is asked, and how often** (2026-12-22, built, unreleased; every rule is
`scoreboard_model::poll::Course`'s and is host-tested):

| | Asked for |
|---|---|
| The game on the panel | At every poll, 30 s by default. A settled one, over, called off or more than ten minutes from its start, when it opens and then once in a quiet refresh. Not settled while its own detail, as last committed, shows it in play, whatever its list says |
| Each league's list, rotating | At every step of the rotation, 60 s by default. A quiet league, with nothing in play, nothing starting within ten minutes and no game in play gone missing in the last three hours, once in a quiet refresh |
| Each league's list, pinned | Once in a quiet refresh, and once when its game's detail first answers 404 |
| Lists, when a knob opens the list of games | Once, during the dwell; quiet leagues heard from within one quiet refresh are left out, and the pass is dropped when the jump is due |
| A person's skip or jump | Its game, at once, settled or not |
| Crests | For free slots of the pool, in the idle part of a poll interval, from the teams the rows name |
| `/time` | Hourly |

The three periods are settings, in the configuration's `display` section and on
the settings page, read at every tick so that a change needs no restart
(`poll::Pace`):

| Key | Default | Valid |
|---|---:|---|
| `poll_interval_seconds` | 30 | under `game_rotation_seconds` |
| `game_rotation_seconds` | 60 | over `poll_interval_seconds` |
| `quiet_refresh_seconds` (2026-12-23) | 300 | from `poll_interval_seconds` to 1,800 |

A `PUT /api/config` that breaks a rule is refused whole, `400
invalid_cadence`. A stored document without a key takes its default, and one
that breaks a rule loses only the periods at fault. The half-hour limit is
argued on `QUIET_REFRESH_MAX_S` in `scoreboard-config`.

The two savings are off from boot until a poll has worked and
after any failure until one works again. Otherwise five failed polls, which
put the error screen up and make the update check, would take most of half an
hour to count at the default; and a request left unanswered would have nothing after it to
prove the link before the watchdog's three poll intervals ran out (§12). For
the same reason a tick that has no game to poll and a request still
unanswered asks for `/time`. An idle board with six leagues makes 2.2 requests
a minute where it made 8; KNOB.md section 6 has the counts and what they cost
in lateness.

Four things this section did not anticipate:

- **The buffer sizing in `api_client.py` was derived against the wrong
  maximum.** Its comment sizes 4 KB as "~3.5× the largest body (a 1,152 B
  logo)". The largest body is a *games list*, and it is the only one that scales
  with anything. Since list version 3 the format alone does not bound it to
  the buffer (255 games with a row each would be nearly four times its size);
  the backend does, at 3,584 B, plus a measured 386 B of response headers. 4 KB
  is still the right number; the margin is 126 B rather than the 2.9 KB the
  comment implies. The arithmetic is on `scoreboard_model::poll::RESPONSE_BYTES`,
  and the backend's tests hold the two sides' numbers equal.
- **A decoded game and a crest are live at the same time.** `_poll_current`
  fetches a detail, then two crests, then commits — and the decoded game borrows
  the receive buffer across all of it. MicroPython's parsers produced owned
  Python objects so this never came up; here the one buffer is `split_at_mut`
  for that phase, which is what makes "the parse must not await" a thing the
  compiler checks rather than a docstring.
- **The crest pool cannot be shared between the cores.** `LogoPool` let Core 0
  fill buffers Core 1 was drawing from and accepted the tear. A `&[LogoSlot]`
  handed to a renderer asserts those bytes do not change while it lives, so the
  same arrangement is undefined behaviour here. The pixels moved to core 1 and
  the key/LRU bookkeeping stayed on core 0, with new crests crossing on a
  channel. The split costs a *constant* 2,337 B over the unsound shared-pool
  arrangement rather than a per-slot one, which is why the pool could later grow
  from `LogoPool`'s 8 slots to 32 without widening the gap — 39,201 B at 32
  slots today, against 18,432 B for the obvious alternative of putting crest
  bytes in the snapshot, which caches nothing and re-fetches on every rotation.
  BUDGET.md prices all three, and why thirty-two.
- **A `304` has no body and reqwless does not know it.** With no
  `Content-Length` and no chunked encoding the library reads to end of
  connection, which on a keep-alive socket means waiting out the full 15 s
  timeout for zero bytes. The client returns before touching the body, which is
  what `api_client.py:221-223` meant by "without reading a body".

---

## 8. OTA (the one subsystem that changes shape)

- **Model:** whole-image A/B via `embassy-boot` — bootloader partition + active + DFU + state, trial-boot with automatic rollback. This absorbs, and improves on, today's `apply_staged()` / `recover()` / boot-fail-counter logic; the counter machinery in `main.py` is retired in favor of the bootloader's revert, with one app-side duty: call `mark_booted()` only after a health gate (Wi-Fi up OR AP mode reached, render loop alive for N seconds) — this preserves today's "safe mode after repeated failures" intent. **Since 2026-12-21 the gate has one more condition, and it comes first:** a display has been driven from the unit's hardware description for thirty seconds (§4.1). An image that boots, renders and has a network, and drives no panel, is not one to keep in place of firmware that did; one driving none at 300 s is given up, and the watchdog's reset puts the old image back. **And an image that has not been confirmed installs nothing** (BACKLOG 134, `scoreboard_ota::decide`'s `Unconfirmed`): a check during a trial reports what is on offer and writes no attempt record, because the bootloader would refuse the download and a rollback would then blame the version that was never run. The whole decision is `scoreboard_model::poll::confirm`, host-tested, with the description's half from `scoreboard_hardware::sync::image_trial`.
- **Transport & trust:** plain HTTP; authenticity moves from the transport to the artifact. Backend signs images (ed25519); the device verifies with the public key baked into the app. **Device-side TLS is thereby removed from the parity scope entirely.**
  **Correction from Phase 4: the verification is ours, not `embassy-boot`'s feature.** That feature's `verify_and_mark_updated` hashes the DFU partition through a hardcoded **two-byte** buffer, in one blocking call that cannot feed the watchdog — and under the bootloader an 8 s watchdog is already running and cannot be disarmed, so an overrun is a reboot loop on every update. `BlockingFirmwareUpdater::hash` is public and takes the *caller's* buffer, so the app hashes with 4 KB — at the 1,094,232 B drill day actually measured, 268 flash reads instead of 547,116 — and `scoreboard_ota::verify` does the ed25519 check.
  **Correction from drill day: 4 KB was necessary and not sufficient.** The estimate said a single blocking `hash` call "spans both sides" of the 8 s limit; on the seated unit it resolved on the wrong side, **10,635 ms for 1,094,232 B**, and the device reset at the end of every install — three times, until the attempt record refused the version. So the chunk loop lives in `ota/install.rs` rather than inside one `updater.hash` call: it reads a 4 KB chunk, updates the digest, **feeds the watchdog and yields**, and repeats. The executor — feeder task, HTTP server, the poller's liveness clock — keeps breathing for however long the DFU walk takes, and the walk's duration stops being correctness-relevant. For scale, embassy-boot's own two-byte path at ~30× would have been five-plus minutes. BACKLOG 87 carries the open question of *why* 103 KB/s. The feature's real prize — it deletes `mark_updated`, making an unverified swap impossible rather than merely wrong — is rebuilt as a type: `Verified` has a private field, `verify` is the only constructor, and `arm_swap` takes one by value. Two incidental gains: the check is `verify_strict` (the permissive one accepts an all-zero signature under an all-zero key), and the SHA-256 from the manifest is checked against the *download stream* while the ed25519 is checked against the *flash read-back*, which tells "the network gave us bad bytes" apart from "the flash did not store them".
- **Backend work (small):** **not** `/app/*`. While units still ran MicroPython its contract could not change — `ota.py` calls it "spoken by every device FOREVER once flashed" and those units were USB-only — so the Rust firmware got its own noun, `/fw/manifest` + `/fw/image`, carrying version/size/sha256/signature/channel. A version-prefixed path was rejected: it would have invited someone to repoint `/app` at the newer thing and hand every MicroPython unit a whole-flash binary. No unit asks for `/app/*` any more (2026-12-23), and because there are two nouns it can be deleted with nothing to rename.
  **They also do not share an API key.** `ota.py` fetched over TLS; the Rust firmware has no TLS, so its key is visible on every LAN it joins. `APP_FW_API_KEY` gates `/fw/*` alone, and its exposure buys a download that is worthless without the signing key. Signing key in `backend/.fw-signing-key` (gitignored); `tools/fwsign.py` signs and `tools/build.py publish-fw` runs the pipeline.
- **Boot-fail counter, reinstated.** A/B guarantees a broken image is *reverted*, not that it is not *re-downloaded* — without a memory of what was tried, the device loops download → swap → fail → revert → same manifest, every few minutes forever. A third storage key holds the attempt record (target version, count, reverted flag); it survives the swap because the storage region is outside both partitions. §12's "safe mode after repeated failures" intent lands here rather than in the bootloader.
- **Flash layout (4 MB, RP2350):** CONFIRMED on hardware by the Phase 4 spike — see `firmware-rs/boot-spike/PARTITIONS.md`, which corrects this section's draft (embassy-boot requires DFU ≥ active + one 4 KB erase page): boot 32 KB · state 8 KB · active 1536 KB · DFU 1540 KB · storage 980 KB. Encoded in `memory.x`, generated by `build.rs` from one constants file so app, bootloader, and OTA client can't disagree.
- **Dev-loop note (accepted cost):** no more "push one .py"; every change is a full image. Mitigation is the probe (`cargo run` ≈ seconds) and the host-test-first workflow.
  **The `dev_marker` split in two.** `ota.py`'s `/ota_dev` did two jobs. The important one — do not roll a locally-built image back to the published one, the 2026-07-11 incident — is now a property of the *image*: `publish-fw` is the only thing that stamps a real version, so anything else carries `dev` and refuses to update over itself. A marker file could be missed; a constant compiled into the image cannot. The other job, pinning a bench unit to a staging artifact, is the config flag §8 promised: `ota.channel`.
- **The bootloader is never updated over the air.** Nothing in the OTA path writes the boot partition, and `publish-fw` refuses to put it in an artifact. An interrupted bootloader write is the one failure A/B cannot recover from, because the thing that would recover it is what was being written. Changing it means USB or probe.
- **The watchdog stops being optional.** `firmware-rs/boot` arms an 8 s watchdog that stays armed across the jump — that is the automatic-rollback mechanism — and an RP2350 watchdog cannot be disarmed. So under `link-boot-integrated` the app always runs a feeder, and `watchdog.enabled` changed meaning from "arm it" to "may the health gate deliberately starve it" — and, since 2026-10-14, to nothing at all: on the profile that ships, the gate always may (§12). It also puts every blocking step of the boot on a clock: the one that nearly blew it is the storage region's one-time erase, ~245 sectors at ~30 ms inside a single un-feedable call, now a loop that feeds between sectors.
- **Checks are hourly, and a new error screen asks for one (2026-12-20).** `main.py`'s cadence was ported as it stood — 120 s after boot, a day after a check that worked, an hour after one that failed — and the day was the wrong price for one case: a backend that starts serving something the running image cannot read leaves the unit on `API ERROR` until its next check, with the image that can read it already published. So the interval is an hour whatever the last check answered, and the failed poll that first puts the error screen up runs a check on the spot, ahead of painting it. That decision is `scoreboard_model::poll::Failure::owes_update_check`, host-tested: once per outage, for every cause of the screen because a removed route is a 404 rather than a decode error, and blind to what the check answered, so no answer can ask for another. The hour is also the bound on how long a published release takes to reach every powered unit, which is what a backend change old images cannot read has to wait out. A unit with `ota.enabled` off, or on a `dev` build, is refused before a socket is opened whichever way the check starts (`scoreboard_ota::decide::before_asking`). The cost is one `GET /fw/manifest` an hour, about a kilobyte in all. PARITY.md's post-parity register has the before and after.

---

## 9. Persistence (no filesystem)

`sequential-storage` (map API) over a dedicated flash region:

- Keys: **three** — two from Phase 3, plus one Phase 4 had to add. The OTA attempt record (§8) is not config: nothing outside the OTA client writes it, `GET /api/config` has no business returning it, a `PUT` that reset it would re-arm the loop it exists to break, and it changes once per update attempt rather than once per settings save — folding it into the document would rewrite the wifi password every time an update started. The Phase 3 argument for the other two stands: **two, not four** — Phase 3 built this and the list above did not survive contact. The device configuration is one JSON document (`app/src/storage.rs`'s `Key::Config`), and it *contains* the wifi credentials, because `config.json` did and `GET /api/config` returns them; a separate credentials record would be a second source of truth for the same four fields. There are no sticky user prefs: the rotation lock is deliberately session state (`menu.py` says so); the league selection is configuration — the `sports` section, which the settings page and the device's menu both edit since 2026-11-08, so it needs no key of its own (before that the menu applied a session filter, as `menu.py`'s did, and a web change took a reboot); and brightness is `display.brightness`, which is config. The OTA channel/dev flag is Phase 4's and §8 already says it becomes a *config* flag, so it needs no key of its own. The second key is the crash breadcrumb. **Three more have been added since, each argued on `storage.rs`'s `Key`:** the timezone offset a person set by hand, and (2026-12-21) the unit's hardware description in its two standings, proven and on trial (§4.1). The last two are separate keys because the candidate is rewritten on its own, once a boot, to count that boot, and the proven record under it must be untouched by a write that is cut short. A record is removed by storing no bytes under its key.
- Writes are rare (config changes); reads happen once at boot into a `static` config struct — no steady-state flash traffic. **Every write stops the panel**: a flash program runs from RAM with XIP disabled, so embassy-rp parks core 1 for the duration. **And never from inside a critical section** (2026-11-07): the park is an interrupt core 1 can only take once it is out of its own critical sections, which it cannot leave while this core holds the spinlock — `config::persist` held the config lock across the write and deadlocked both cores whenever core 1 was entering one, every time under a `power` gamma (BACKLOG 113). Serialize under the lock, write outside it. Measured at one 942 B config save: the affected frame took 14.5 ms, which was 29 % of the 50 ms budget it was measured against and is 87 % of the 16.7 ms one the loop now paces at — still fitting, and an overrun there costs one counted late frame rather than a dropped one. That 14.5 ms was measured on top of a ~7 ms frame; task #20's repack has since taken the *base* frame down by about 3 ms, so the margin is wider than 87 % implies and narrower than nothing — the figure has not been re-taken, and BUDGET.md flags it.
- **Logging changes shape:** `logger.py`'s file-flush model is replaced by defmt over RTT for development and a RAM ring buffer (fixed `heapless` deque) exposed via a `/api/logs` endpoint for deployed units — pull, not persist. Persistent crash breadcrumbs: a single small sequential-storage record carrying the panic message and a snapshot of both stacks' watermarks, read and reported at next boot through `/api/logs/previous`.
  **Correction from Phase 3: the panic handler does not write it.** It cannot. A flash write parks core 1 through the multicore FIFO and waits for an answer, so a write from core 1 is refused outright and a write from core 0 *while core 1 is the core that panicked* hangs forever — which is exactly the crash most worth recording. The handler instead writes the record to a `.uninit` RAM cell (240 B, survives both `SYSRESETREQ` and a watchdog reset) and resets; the next boot promotes it to flash **before core 1 starts**, where the write is free. Same guarantee, plus one the original shape did not have.
- Migration: first Rust boot finds no storage region → runs the normal "unprovisioned" path. No attempt to read MicroPython's littlefs; a unit that came from MicroPython was reprovisioned once. (Documented, acceptable; no unit is left to migrate.)

---

## 10. No-alloc policy and dependency audit

- No `#[global_allocator]` anywhere in the workspace. `alloc` is not linked; any dependency that requires it fails the build — that failure is the enforcement mechanism.
- Every third-party crate enters through an audit line in this spec's appendix: name, version, `no_std`? , allocates? , buffers caller-owned? Current expected set: embassy-{executor, rp, time, sync, net, boot}, cyw43, smoltcp, picoserve, reqwless, sequential-storage, heapless, static-cell, defmt, panic-probe, pio, rp235x-pac, serde(+derive), qr crate TBD. All are believed no-alloc-clean; the audit verifies at pin time.
- Bounded-capacity decisions (`heapless` `N`s, buffer sizes) cite their source: measured maxima from `backend/testdata/` corpus + margin, or protocol limits. Each lands in the RAM budget.
- Escape hatch (documented, unused): if exactly one indispensable crate demands `alloc`, install `embedded-alloc` over a small fixed arena wrapped in an allocator that panics after an `init_complete` flag — allocation becomes boot-only, fragmentation stays impossible. Adopting this requires editing this section, deliberately.

---

## 11. RAM budget (living document, seeded here)

**`firmware-rs/BUDGET.md` is the authoritative table** — it is maintained per PR
and checked against the size report in CI. What follows is the original seed;
consult BUDGET.md for what is measured and what is still a guess.

| Item | Est. | Notes |
|---|---|---|
| HUB75 BCM framebuffers (×2) | 64 KB | **Measured, Phase 1**: 2 × 32,768 B. The seed read "~48 KB, 64×32" — the shipping panel is 128×64 |
| Snapshot double buffer | ~8 KB | bounded strings dominate; measure from model. **Measured**: a triple buffer (§4) of 4,056 B snapshots, 12,176 B, plus the `Store`'s fourth copy at 4,136 B (2026-12-22; 3,768 B / 11,312 B / 3,848 B on 2026-11-10; 3,760 B / 11,288 B / 3,840 B on 2026-11-09; 3,848 B / 11,552 B / 3,928 B with the NBA court screens on 2026-11-08, 3,224 B / 9,680 B / 3,304 B on 2026-10-15) |
| embassy-net buffers + sockets | ~48 KB | poller + server×2 + DNS + OTA |
| cyw43 driver state | ~16 KB | |
| Receive/scratch buffers (wire, HTTP, OTA chunk) | ~40 KB | unioned where phases can't overlap (OTA vs. poll) |
| Glyph/font tables | 0 RAM | `&'static` in flash |
| Core-0 task arenas + stack | ~24 KB | |
| Core-1 stack | 8 KB | render loop only |
| Ring log + misc statics | ~8 KB | |
| **Total (headroom target ≥ 40 %)** | **~232 KB / 520 KB** | the seed's own arithmetic; every line above has since been measured — see BUDGET.md for where it actually landed |

Rule: any PR that adds a static ≥ 1 KB updates the table in the same PR.

**520 KB is the silicon, not the linker's map.** Two things narrow it. The
RP2350's other 8 KiB is two non-striped 4 KiB banks that `memory.x` does not
declare, so spending them takes a deliberate section placement; and since drill
day the top 256 B are withheld from *every* profile's map for the crash
breadcrumb (`scoreboard_layout::BREADCRUMB_BASE`), because the bootloader's
top-of-RAM stack shredded a cell that lived inside the app's own map. What the
linker hands out is therefore **512 KiB − 256 B = 524,032 B**. The ≥ 40 %
target is stated against 520 KB per this table; BUDGET.md reports against both.

---

## 12. Supervision and health

- Hardware watchdog fed by a core-0 task gated on a `ThreadHealth`-equivalent: core 1 publishes a frame counter (atomic); the *poller* publishes network liveness (which is the half BACKLOG 69 proved a frame counter cannot see); the feeder starves the watchdog if either stalls — port of today's semantics. **The network half counts answers, not successes** (BACKLOG 70): a 404 or a 500 proves the radio is on the network as well as a 200 does, and a backend outage shows the error screen exactly as MicroPython's did instead of rebooting the device on a cycle. **And it counts waiting, not quiet** (2026-10-14): only a request that left and has had no answer for three poll intervals starves, because a poller with an empty slate, no sports enabled or an unparseable `api.url` asks nothing for minutes at a time and silence alone cannot tell that from a dead link. The gate is `scoreboard_model::poll::gate`, host-tested; "answer" means the HTTP layer, for reasons measured on the bench and recorded on `Health::unanswered_s`, and what "leaving" and "waiting" mean is `LinkClock`'s. Armed only after the network phase, as `main.py` had it.

  **`watchdog.enabled` means something only under `link-standalone`** (2026-10-14). There it is `main.py`'s flag unchanged: opt-in, default off, because once armed a watchdog cannot be disarmed and a probe session that halts the core would reset the device seconds later. Under `link-boot-integrated` — every unit that updates over the air — **the flag is not read**: `firmware-rs/boot` armed an 8 s watchdog before the app's first instruction and nothing can turn it off, so the feeder task always runs (drill day, 2026-08-16, found that out at eight-second intervals), and the health gate is always allowed to starve it. Until 2026-10-14 the flag survived there as "may the gate starve it", which on a fleet whose stored configurations all say `false` meant the recovery path for BACKLOG 69 was off on every unit that needed it; a friend's unit fell off its network three times on 2026-10-12/13 and stayed dark until somebody pulled the plug. The toggle exists for a developer at a debugger and a fleet unit has none. No config migration: the stored value is simply not consulted, and `/api/status`'s `watchdog_always_on` tells the settings page not to offer the switch (`supervise::WATCHDOG_ALWAYS_ON`). One consequence is deliberate and recorded on `supervise::CONFIRM_DEADLINE_S` and `scoreboard_ota::attempt`: a trial image whose requests go unanswered now starves and reverts before the 600 s confirm deadline, and the revert counts as a verdict.
- **`main.py`'s boot-fail counter is deliberately not ported.** It counted resets in `/boot_fails` and called `ota.recover()` at five, which is a hand-rolled rollback; §8 replaces it with embassy-boot's trial-boot revert, whose one app-side duty is a health-gated `mark_booted()`. Under the standalone profile there is no bootloader, so a device that crash-loops simply keeps resetting — with a breadcrumb each time saying why, which the counter never gave. Phase 4 wired the revert, and the *re-download* loop A/B does not cover got the separate attempt record §8 describes.
- Panic path: defmt + panic-probe in dev; in release, the panic handler stashes the breadcrumb (§9) then resets into the watchdog/trial-boot machinery, which is what ultimately triggers rollback after a bad OTA. It deliberately does **not** log: defmt's logger takes a lock, and a panic raised from inside a log statement would deadlock on it and turn a crash that reboots into a device that hangs.
- **`SCB::sys_reset()` does not reset an RP2350** — measured 2026-08-08. `AIRCR.SYSRESETREQ` never reaches the power-on state machine; the requesting context spins in cortex-m's post-request loop and the chip carries on. Every reset in the firmware goes through the watchdog's `TRIGGER` bit instead (`supervise::force_reset`). This was a live bug in `POST /api/reboot` from Phase 3's HTTP task until the induced-panic drill found it.
- **The onboard LED is a liveness channel (2026-11-06).** The Pico 2 W's LED is `WL_GPIO0` on the CYW43, so it exists only while the radio firmware is loaded and the `cyw43` runner is alive, and every toggle is an IOCTL. That rules out the bootloader (231 KB of radio firmware against a 32 KB partition, and WL_ON drops at reset — the swap and revert windows are dark), the panic path, and any animation while `wifi::provision` holds the control handle. What is left is the thing worth having: a second liveness channel that owes nothing to the panel, core 1 or the network, read with the enclosure open. `app/src/led.rs` owns the handle for life after provisioning and derives one of five looks each 100 ms tick from facts the subsystems already publish for `/api/status` — the OTA state, `needs_confirm`, which provisioning arm won, and `poll::gate` over the same inputs the feeder gives it, so the LED and the watchdog agree by construction and the LED still shows health on a bench build with no feeder. The vocabulary and the priority are `scoreboard_model::led`, host-tested; the task is never an input to the gate, holds nothing anyone else needs, and the healthy look is mostly dark so a wedged radio (an IOCTL has no timeout) cannot freeze it on anything that reads as fine. No setting, nothing in the SPA.

  | Look | Meaning |
  |---|---|
  | off | no power, the bootloader swapping or reverting, or the app before the radio is up. Never chosen by the firmware |
  | solid | radio up, provisioning. Bounded; the only static look |
  | fast blink, 5 Hz | an update downloading, verifying or armed. Do not unplug |
  | inverted heartbeat | a trial or rolled-back boot that has not earned `mark_booted` |
  | slow blink, 1 s on 1 s off | attention: setup mode, no hardware description driving the unit (§4.1; the panel is dark, and this is what says the firmware is alive), or the gate is unhappy (a request unanswered, or core 1 stalled). Ends in a phone, a description or a reset |
  | heartbeat, two blips a second | healthy per the supervisor, station mode, nothing in flight |

  The sequences are the point: a normal update reads heartbeat, fast, dark for the swap, solid for the rejoin, inverted heartbeat, heartbeat; a rejected trial reads the same until the inverted heartbeat gives way to a longer dark for the revert; an overnight link loss differs from a power cut only by the slow blink before the dark.
- **`hardware_diagnostic.py`'s role is the app's `--features diag` build (2026-11-07).** `app/src/diag.rs` plus `tools/diag.py`: the same radio, HTTP server and panel driver as the shipping image, but the panel shows whatever core 0 was told over `/api/diag/*` — a named test card, a rectangle, or any image pushed as RGB888 in 2 KB chunks — until `POST /api/diag/exit`. Two readbacks split a panel fault three ways without a reflash per experiment: `GET /api/diag/frame` is the 24 KB frame core 1 last drew, copied at a frame boundary, and `GET /api/diag/lanes` counts the set bits per data lane over the bitplane buffer the DMA is scanning, so "the frame is wrong", "the pack is wrong" and "the wire or panel is wrong" each have a different signature. `POST /api/diag/led` puts an IOCTL storm on the LED task for correlating radio command traffic with anything the panel does. `POST /api/diag/knob` (2026-12-22) takes `{"clicks": N}`, positive clockwise and not 0, or `{"press": "short"}` or `{"press": "long"}`, and does what the knob's driver would have, through the functions the driver calls, on a board that may have no knob; anything else, both at once included, is `400 expected_clicks_or_press`. `tools/diag.py knob` sends it. It costs 48 KB of RAM for the two frames, which is why it is a feature and not a route, and it is absent from every shipped image. No input echo: the buttons' log line already says what they saw.

---

## 13. Migration plan

Parallel-track: the MicroPython firmware remains the shipping firmware until Phase 4 exit.

**Where this landed (2026-08-16).** Phases 0 through 4 are complete and the
parallel track ended: the seated production unit runs the Rust firmware behind
embassy-boot, on published `2026.08.16-108bc85` off the `stable` channel, and
the ≥ 2-week soak Phase 4's exit criterion asks for started that day. The
MicroPython firmware is no longer *a* shipping firmware on that unit, and as
of 2026-12-23 it is on no unit at all: the backend's `/app/*` surface has no
user left (§8). Phase S was
started afterwards and then dropped (the bullet below).

- **Phase 0 — Wire crate (pure win, do immediately).** Extract `scoreboard-wire`, backend consumes it, round-trip tests against `testdata/`, delete `wire_format_check.py`. *Exit: backend deployed on shared crate, zero wire diffs.*
- **Phase 1 — `hub75` crate.** PIO + PAC-level DMA + BCM on real hardware; simulator feature; test patterns, brightness, timing probes. *Exit: stable 20 FPS test animation, timings ≥ parity with MicroPython driver, budget lines measured.*
- **Phase 2 — Render stack on host.** `scoreboard-model` + `scoreboard-render` + fonts build pipeline; golden-image parity harness over the full testdata corpus. *Exit: pixel-parity (or reviewed-and-accepted diffs) across all sports/states — no hardware involved.*
- **Phase 3 — App shell on device.** Wi-Fi/provisioning/captive portal, picoserve + SPA, reqwless poller, storage, inputs, brightness, supervision. First end-to-end live game on Rust. *Exit: feature-parity checklist against the MicroPython firmware, one week of continuous soak on the dev unit.*
- **Phase 4 — Boot + OTA.** embassy-boot integration, partition layout, backend signing + endpoints, kill-and-rollback drills (pull power mid-write; ship a deliberately-broken image and watch it revert). *Exit: three consecutive successful OTA cycles + one induced rollback on the dev unit; then a ≥ 2-week soak before any gift unit is migrated.* **Met 2026-08-16** — all eight steps of DRILL.md were run on the seated unit, the measured numbers are BUDGET.md's "Drill day" section, and five firmware bugs were found and fixed in the running (the watchdog contract, the blocking DFU hash, the breadcrumb's address, the mid-trial status repaint, and the two-connection HTTP pool). The soak is running.
- **Phase S — Stretch, dropped (history).** A direct-to-ESPN mode with no backend: the firmware streaming ESPN's JSON through `scoreboard-espn` itself, a `png-stream` crate for crests, SNTP for the clock, and TLS spiked with embedded-tls. S0–S2 landed and S3 was partly integrated behind the app's `direct` feature, until the owner decided on 2026-10-01 that the backend is the only data path ("the version with the explicit backend won out"). It was deleted from `main` on 2026-11-08; the code is preserved at the git tag `archive/phase-s`, and `PHASE-S.md`, `PHASE-S-CHECKLIST.md`, `PHASE-S-KICKOFF.md`, `S3-DESIGN.md` and `PARSE-PERF.md` are its history. What outlived it: `scoreboard-espn`, which the backend uses for every sport, and a timezone the settings page took from the browser, removed on 2026-12-21: the offset comes from the backend's lookup of the unit's network address, unless one is set by hand (`app/src/timezone.rs`).

Deliberate deviation from "smallest first": Phase 1 front-loads the riskiest hardware work so any nasty surprise arrives before the mechanical bulk is invested.

---

## 14. Risks

| Risk | Exposure | Mitigation |
|---|---|---|
| DMA chaining subtleties differ under PAC-level control | P1 | standalone driver phase; logic analyzer on latch/OE; keep MicroPython driver as reference oracle |
| embassy-boot × RP2350 image-definition/partition interactions | P4 | prototype boot+swap on a bare "blinky A/B" before integrating the app |
| A required crate demands `alloc` | any | audit at pin time (§10); escape hatch documented |
| picoserve/reqwless API churn (pre-1.0 ecosystem) | P3 | pin exact versions; upgrade deliberately, never incidentally |
| Bounded-string sizes wrong for real-world data | P2–3 | bounds derived from testdata corpus + assert-on-corpus test; truncation behavior defined in `scoreboard-wire`, never a panic |
| Dev-loop regression (no REPL, whole-image updates) | ongoing | host-first testing; probe workflow; simulator feature |

---

## Appendix A — Dependency audit table

Audited 2026-08-07 against the tree as it stands after Phase 2's render foundation:
`crates/scoreboard-wire`, `crates/scoreboard-model`, `crates/scoreboard-render`,
`crates/hub75`, and `firmware-rs/hub75-diag`. Versions are read from the two committed
lockfiles (root `Cargo.lock`; `firmware-rs/hub75-diag/Cargo.lock`, a standalone workspace).
Everything embedded is exact-pinned per §14. "Buffers" answers *are the buffers
caller-owned?* — `n/a` means the crate holds no runtime buffer at all.

**Phase 4 additions (audited 2026-08-08)**

| Crate | Ver | Used by | no_std | no-alloc | Buffers | Notes |
|---|---|---|---|---|---|---|
| `ed25519-dalek` | =2.2.0 | scoreboard-ota | yes | yes | n/a | `default-features = false` drops `std` and `zeroize`. The same crate `embassy-boot/ed25519-dalek` would have pulled in, so it is not new surface — see `scoreboard_ota::verify` for why the check is ours. Verified `no_std` on `thumbv8m.main-none-eabihf` with no allocator. |
| `embassy-boot-rp` | =0.10.0 | scoreboard-app (`link-boot-integrated` only), scoreboard-boot | yes | yes | caller | A/B swap, revert, and the `BlockingFirmwareUpdater`. **Not** built with its `ed25519-dalek` feature. Optional in the app: a standalone image never links it. |
| `sha2` | =0.10.9 | scoreboard-app (`link-boot-integrated` only) | yes | yes | caller | The `Digest` impl handed to `BlockingFirmwareUpdater::hash`. `asm` off — no thumbv8m backend, and the pure-Rust one is what the ring log's measurement reports. |
| `embedded-storage` | =0.3.1 | scoreboard-app | yes | yes | caller | `NorFlash`, for the one flash handle `storage` lends to both the config map and the firmware updater. Traits only. |
| `embassy-net` `multicast` | =0.9.1 | scoreboard-app | yes | yes | — | Feature, not a crate: smoltcp group membership, so the interface accepts `224.0.0.251`. Without it `net::mdns` binds and receives nothing, which looks exactly like "no queries are arriving". |

**Phase S0 addition (audited 2026-08-16). Phase S is gone; its transform
crate, `scoreboard-espn`, is the backend's, and this row is now that
crate's**

| Crate | Ver | Used by | no_std | no-alloc | Buffers | Notes |
|---|---|---|---|---|---|---|
| `picojson` | =0.2.3 + PR #98 | scoreboard-espn (the backend's transform) | yes | yes | caller | Streaming JSON tokenizer; the `PushParser` (SAX push — the shape network chunks want). `no_std` checked from a `#![no_std]` consumer on `thumbv8m.main-none-eabihf`; the only `Vec` in the source is test code. Zero deps in the default feature set; ships a `defmt` feature. **Split-resumability proven, not claimed**: `repos/picojson-feasibility` compares whole-parse vs 1-byte-feed vs random chunkings over the full `backend/testdata/` corpus, plus every two-chunk split of escape/surrogate/UTF-8/number nasties — identical event streams; scratch overflow is a clean `Err`. **Adoption is conditional on the `'input`-lifetime fix** ([picojson-rs#97](https://github.com/kaidokert/picojson-rs/issues/97), [PR #98](https://github.com/kaidokert/picojson-rs/pull/98)): 0.2.3 rejects chunks fed from a reused receive buffer. Until the PR lands in a release, pin the fork by rev via `[patch.crates-io]` (`dgrantpete/picojson-rs`, branch `push-parser-per-call-input`), validated by `picojson-feasibility/patched-check` — full corpus through a reused 4 KB buffer at chunk sizes 1/7/1379/4096. Fuzzing upstream is thin ("experimental" label); mitigations: the crate is ~20 small readable files, our suite pins the behavior we depend on, and the write-our-own fallback stays priced in PHASE-S.md. |

**Evaluated and rejected**

| Crate | Ver | For | Verdict |
|---|---|---|---|
| `edge-mdns` | 0.8.0 | the `.local` responder | **Rejected on proportion, not on the no-alloc rule** — it passes that, building `no_std` for `thumbv8m.main-none-eabihf` with no allocator, which is the test §10 actually names. It brings **six** crates into this table (`domain`, `octseq`, `jiff`, `jiff-core`, `rand_core`, plus the `domain-macros` proc macro) to answer one question about one name, where `domain` is a general-purpose DNS library and `jiff` is a datetime library. Its responder loop is also behind the `io` feature, which pulls `edge-nal` — the same thing `edge-dhcp` was taken with `default-features = false` to avoid, so the socket loop could stay ours and keep the never-die-on-a-bad-packet rule. `scoreboard_portal::mdns` is ~120 lines against a wire format `scoreboard_portal::dns` already parses, with 18 host tests. Re-litigate only if service discovery (`_http._tcp`, SRV/TXT records) is ever wanted, which is a different job. |

**Direct dependencies, pinned today**

| Crate | Ver | Used by | no_std | no-alloc | Buffers | Notes |
|---|---|---|---|---|---|---|
| *(none)* | | scoreboard-wire | yes | yes | caller | The crate has **zero dependencies**. `#![no_std]`, decode borrows the caller's receive buffer, encode writes through a `Sink`. |
| `heapless` | =0.9.3 | scoreboard-model, scoreboard-render | yes | yes² | inline | ²Off-by-default `alloc` feature; not activated. Bounded strings and vectors, all inline in the owning struct. Strings carry a `u16` length so a snapshot has the same layout on the host and on `thumbv8m` — that is what makes the BUDGET.md figures host-measurable. |
| `scoreboard-wire` | path | scoreboard-model | yes | yes | caller | The model builds its bounded owned views straight out of the borrowed decode, with no intermediate owned copy. |
| `scoreboard-model` | path | scoreboard-render | yes | yes | inline | The renderer reads a snapshot and writes nothing back. |
| `qrcodegen-no-heap` | =1.8.1 | scoreboard-render | yes | yes | caller | Nayuki's reference QR encoder with every buffer moved to the caller — **zero dependencies**, `#![no_std]`, `#![forbid(unsafe_code)]`, no allocation of any kind. The two working buffers are stack arrays sized from `Version::buffer_len()` (211 B each at the version cap). Replaces `lib/miqro`, whose encoder shipped as opaque precompiled ARM `.mpy`; §6's "port the miqro subset" fallback was not needed. |
| `libm` | =0.2.16 | hub75 | yes | yes | n/a | `pow`/`floor`/`fmod` behind `Gamma::Power`. Pure computation, no state. |
| `pio` | =0.3.0 | hub75 | yes | yes | n/a | Compile-time only: `pio_asm!` assembles both PIO programs into a `Program<32>` (inline `ArrayVec`, no heap). Its `pio-proc` half is a proc macro — it allocates on the *host* at build time; nothing of it ships. `pio-core` pulls `arrayvec` with `default-features = false`. |
| `rp235x-pac` | =0.2.0 | hub75, hub75-diag | yes | yes | n/a | Register definitions; the driver's PAC-level DMA chaining. hub75-diag enables `critical-section`. See the two-PAC note below. |
| `embassy-executor` | =0.10.0 | hub75-diag | yes¹ | yes | n/a | Task arenas are statics (`POOL`, 768 B measured). ¹`no_std` unless `platform-std`/`platform-wasm` — host-test features, not enabled. Built with `platform-cortex-m`. |
| `embassy-rp` | =0.10.0 | hub75-diag | yes | yes | n/a | Unconditionally `#![no_std]`. Clocks, GPIO, time driver. |
| `embassy-time` | =0.5.1 | hub75-diag | yes¹ | yes | n/a | ¹`no_std` unless `std`/`wasm`. |
| `cortex-m-rt` | =0.7.6 | hub75-diag | yes | yes | n/a | Reset vector, `.bss`/`.data` init, `link.x`. |
| `static_cell` | =2.1.1 | hub75-diag | yes | yes | caller | `ConstStaticCell<FrameBytes>` backs the 24 KB frame static; adds a 1 B taken flag (BUDGET.md). |
| `defmt` | =1.1.1 | hub75-diag | yes | yes² | caller | ²**Ships an off-by-default `alloc` feature** (`Format` impls for `String`/`Vec`). Not activated anywhere — verified with `cargo tree -e features`. |
| `defmt-rtt` | =1.3.0 | hub75-diag | yes | yes | own static | 1,024 B ring in `.uninit` + 48 B control block. `scoreboard-app` links it too, in every build: 1,024 B in a published image, 4,096 B on the bench (BUDGET.md). |
| `panic-probe` | =1.0.0 | hub75-diag | yes | yes | n/a | `print-defmt`; one 1 B flag. |

**Networking, pinned in Phase 3** (`firmware-rs/app`; measured sizes in BUDGET.md)

| Crate | Ver | Used by | no_std | no-alloc | Buffers | Notes |
|---|---|---|---|---|---|---|
| `embassy-net` | =0.9.1 | scoreboard-app | yes¹ | yes | caller | ¹`no_std` unless `std`. Every buffer is caller-supplied: `StackResources<N>` is the socket table (**5,336 B at the N=10 that shipped**; it was 4,584 B at N=8 before the fourth and fifth consumers landed), and each socket's payload and metadata buffers are passed to its constructor. Features `tcp udp dns dhcpv4 dhcpv4-hostname proto-ipv4 medium-ethernet multicast` — `mdns` deliberately off (the responder is ours), see §7.2. |
| `smoltcp` | 0.13.1 | via embassy-net | yes | yes | caller | The TCP/IP stack itself. Its default feature set *is* `std`+`alloc`; embassy-net turns defaults off and selects socket types individually, so the no_std build is not accidental. `Ipv4Address` is a re-export of `core::net::Ipv4Addr`, which is what lets it, embassy-net and edge-dhcp share one address type with no conversion. |
| `cyw43` | =0.7.0 | scoreboard-app | yes | yes | inline | The radio driver. `State` is a caller-placed 12,696 B static; the packet path is an `embassy-net-driver-channel` with 4 buffers each way, inline in it. Features `defmt firmware-logs`; **`bluetooth` off**, which keeps `bt-hci` out of the tree. |
| `cyw43-pio` | =0.10.0 | scoreboard-app | yes | yes | n/a | The GSPI bit-banger. Compile-time PIO program, one state machine, one DMA channel. Use `RM2_CLOCK_DIVIDER`, not the default — see §7.1. |
| `edge-dhcp` | =0.8.0 | scoreboard-app | yes | yes | caller | The AP-mode DHCP server's packet codec and lease table. **`default-features = false`**, which drops its `io` module and with it `edge-nal`, `embassy-futures` and `embassy-time`; the socket loop is the firmware's. `Packet` borrows the decode buffer, options go into a caller-owned `[DhcpOption; 8]`, and leases live in a `heapless::LinearMap<_, _, 8>`. Audit row expanded below. |
| `edge-raw` | 0.8.0 | via edge-dhcp | yes | yes | caller | Byte cursors (`BytesIn`/`BytesOut`). With default features off it has **zero dependencies**. |
| `num_enum` | 0.7.6 | via edge-dhcp | yes | yes | n/a | Derives the DHCP option-code conversions. A proc macro plus a tiny trait crate; the macro half allocates on the *host*, nothing of it ships. |
| `rand_core` | 0.10.1 | via edge-dhcp | yes | yes | n/a | Trait definitions only, `default-features = false`. Not actually reached by the server path. |
| `scoreboard-portal` | path | scoreboard-app | yes | yes | caller | First-party. The captive portal's pure half — DNS answer construction and the `Host`-header check — so both are host-tested. `#![forbid(unsafe_code)]`, one dependency (`heapless`). |
| `embedded-io-async` | =0.7.0 | scoreboard-app | yes | yes | caller | **Optional, `net-probe` only.** The `Write` trait behind `TcpSocket::write_all` for the bench probe. Not in a shipped build; reqwless brings its own in Phase 3's client task. |
| `defmt` | 0.3.100 | via embassy-net, smoltcp, embassy-net-driver | yes | yes | caller | `cargo tree -d` reports defmt twice, and that is **expected, not drift**: 0.3.100 is upstream's compatibility shim, a crate whose only dependency is `defmt = "1"` and whose only content is re-exports of the 0.3 API. So there are two crate *versions* in the graph and one implementation, one wire format and one `.defmt` string table (147 B in the linked ELF) underneath. Re-check this on any defmt bump — two real defmts would silently split the string table and the decoder would reject the stream. |

**HTTP server and configuration, pinned in Phase 3** (`firmware-rs/app`, `crates/scoreboard-config`, `crates/scoreboard-log`)

| Crate | Ver | Used by | no_std | no-alloc | Buffers | Notes |
|---|---|---|---|---|---|---|
| `picoserve` | =0.19.0 | scoreboard-app | yes | yes¹ | caller | The HTTP server. ¹**`default-features = false` is load-bearing**: the default set includes `std`, which turns on `alloc`. Selected features are `embassy` (its embassy-time timer and embassy-net socket glue), `defmt` and `json`; `ws`, `log`, `tokio` and `std` stay off. Every buffer is the caller's — one request buffer and the two TCP buffers per connection, passed to `Server::new` and `listen_and_serve`. **MSRV 1.93**, which is what moved the toolchain (TOOLCHAIN.md). Its router is a type, not a table; see §7.3's first bullet before adding a route. |
| `serde` | 1.0 | scoreboard-config, scoreboard-app | yes¹ | yes | caller | ¹`default-features = false`, so neither `std` nor `alloc` is on; `derive` only. The one caret rather than `=` pin in the embedded graph: serde is 1.0 and its compatibility promise is the reason §14's exact-pin rule exists at all. |
| `serde-json-core` | =0.6.0 | scoreboard-config, scoreboard-app | yes | yes | caller | The JSON codec. `to_slice` writes into the caller's buffer and `from_slice` deserializes into the caller's bounded types — no intermediate document. Pulls `heapless` **0.8** and `ryu`. |
| `heapless` | 0.8.0 | via picoserve, serde-json-core | yes | yes² | inline | ²Off-by-default `alloc`, not activated. **A second major version of `heapless` in the graph**, alongside the workspace's 0.9.3. Deliberate and harmless, but it has one consequence worth knowing: `heapless 0.8::Vec` and `heapless 0.9::Vec` are unrelated types, so picoserve's `Content` impl for its own `Vec` does not apply to ours — `http::routes::JsonBody` is the four-line bridge. Serialization is unaffected: both implement the *same* `serde` traits, from the one `serde` in the graph. |
| `const-sha1` | =0.3.0 | scoreboard-app (**build-dependency**) | yes | yes | caller | Hashes the embedded SPA into its ETag at build time (`main.py:319-336`, moved from boot to build). Zero dependencies. Host-side only — nothing of it ships — and it is already in the target graph via picoserve, so it adds no new audit surface. |
| `cortex-m` | =0.7.8 | scoreboard-app | yes | yes | n/a | Promoted from transitive to direct: `msp`/`msplim` for the core-0 stack watermark and the static-RAM figure `/api/status` reports, and `SCB::sys_reset` for `/api/reboot`. |
| `picoserve_derive` / `pin-project` / `ryu` / `thiserror` | 0.1.4 / 1.1.13 / 1.0.23 / 2.0 | via picoserve | yes | yes | n/a | Proc macros and support crates. `thiserror` with default features off is `no_std`; the macro halves allocate on the *host* and nothing of them ships. |
| `scoreboard-config` | path | scoreboard-app | yes | yes | caller | First-party. The merged config shape, the deep-merge (which is serde's `default` attributes), the rules between `poll_interval_seconds`, `game_rotation_seconds` and `quiet_refresh_seconds` (§7.4), and the partial-update semantics `PUT /api/config` applies. `#![forbid(unsafe_code)]`, host-tested. |
| `scoreboard-log` | path | scoreboard-config, scoreboard-app | yes | yes | caller | First-party. The RAM ring `/api/logs` serves and its NDJSON encoding, including the JSON string escaping that one unescaped quote in a play-by-play line would otherwise turn into a blank logs page. `#![forbid(unsafe_code)]`, host-tested. |

**Backend client, pinned in Phase 3** (`firmware-rs/app`)

| Crate | Ver | Used by | no_std | no-alloc | Buffers | Notes |
|---|---|---|---|---|---|---|
| `reqwless` | =0.14.0 | scoreboard-app | yes | yes¹ | caller | The HTTP client. ¹**`default-features = false` is load-bearing and for the opposite reason picoserve's is**: reqwless's default feature is `embedded-tls`, and score polling is plain HTTP by design (`api_client.py:94`, §8), so the TLS stack never links. Only `defmt` is on; `alloc`, `rsa` and `embedded-tls` stay off. Every buffer is the caller's — one `&mut [u8]` per request holds the headers *and* the body, which is why [`poll::RESPONSE_BYTES`]'s derivation counts both. **Audit note below on the crypto crates it names unconditionally.** |
| `httparse` | 1.10.1 | via reqwless | yes | yes | caller | The response-header parser, `default-features = false`. Parses in place out of the caller's buffer into a `[Header; 64]` on the stack; no allocation, no copy. |
| `nourl` | 0.1.5 | via reqwless | yes | yes | caller | URL splitting. `Url::parse` borrows the string it is given and stores four `&str`s. Zero dependencies beyond `defmt`. |
| `buffered-io` | 0.6.0 | via reqwless | yes | yes | caller | A `BufRead` adapter over `embedded-io-async`, wrapping a caller-supplied slice. Only reached on the buffered-write path, which the client does not use. |
| `embedded-nal-async` | 0.9.0 | via reqwless, embassy-net | yes | yes | n/a | Trait definitions — `TcpConnect`, `Dns` — and nothing else. It is what lets reqwless sit on `embassy_net::tcp::client::TcpClient` with no glue: **both crates already depend on this exact version**, which was the compatibility question worth checking before pinning either. |
| `base64` / `hex` | 0.21.7 / 0.4.3 | via reqwless | yes | yes | caller | `base64` encodes HTTP basic-auth credentials, which the client never sends; `hex` writes and reads chunked transfer-encoding size lines. Both `default-features = false`, both a few hundred bytes. |
| `p256`, `rand_chacha`, `pkcs8`, and their trees | 0.13.2, 0.3.1, 0.10.2 | via reqwless | yes | yes | n/a | **Named unconditionally by reqwless's manifest but used only behind `cfg(feature = "embedded-tls")`.** So they compile — about fifteen crates of elliptic-curve and hashing code, a real build-time cost — and then **contribute zero bytes to the image**: `arm-none-eabi-nm` finds no symbol from any of them in the linked ELF, because with the feature off nothing references them and LTO drops the lot. Worth re-checking on a reqwless bump: a version that reaches one of them from a non-TLS path would link the whole tree, and the first sign would be the flash figure in BUDGET.md. |

**Transitive, load-bearing**

| Crate | Ver | Via | no_std | no-alloc | Buffers | Notes |
|---|---|---|---|---|---|---|
| `heapless` | 0.9.3 | embassy-rp | yes | yes² | caller | ²**Off-by-default `alloc` feature.** Not activated. The bounded-capacity workhorse for Phases 2–3. |
| `embassy-sync` | 0.8.0 | embassy-rp | yes¹ | yes | caller | ¹`no_std` unless `std`. |
| `critical-section` | 1.2.0 | embassy-rp, PAC | yes | yes | n/a | Impl supplied by embassy-rp's `critical-section-impl`; exactly one in the binary. |
| `cortex-m` | 0.7.8 | rp235x-pac | yes | yes | n/a | |
| `arrayvec` | 0.7.8 | pio-core | yes | yes | inline | Its default feature *is* `std`; pio-core turns defaults off, so the no_std build is not accidental. |
| `rp-pac` | 7.0.0 | embassy-rp | yes | yes | n/a | embassy-rp's own PAC, coexisting with `rp235x-pac`. See below. |

**Storage, inputs and supervision, pinned in Phase 3**

| Crate | Ver | Used by | no_std | no-alloc | Buffers | Notes |
|---|---|---|---|---|---|---|
| `sequential-storage` | =8.0.1 | scoreboard-app | yes | yes² | caller | The map over the storage region (§9). `default-features = false`: ²`alloc`, `std`, `arrayvec`, `postcard` and the `heapless` value impls all exist and every one would add a dependency for a convenience not needed — the two stored values are a JSON document and a hand-encoded breadcrumb, both `&[u8]`. Every operation takes the caller's data buffer; the map itself holds only a flash range and an `Uncached` cache marker. |
| `embassy-embedded-hal` | =0.6.0 | scoreboard-app | yes | yes | n/a | Exactly one item is linked: `adapter::BlockingAsync`, which lifts embassy-rp's blocking `NorFlash` impls to the async traits sequential-storage's map requires. Its futures never return `Pending`, which is why `storage.rs` drives them with `block_on` and exposes a blocking API — see that module. |
| `scoreboard-input` | path | scoreboard-app | yes | yes | inline | First-party. The button PIO program plus its whole consumer side, the league menu session, and the brightness curve. Depends on `scoreboard-model`, `scoreboard-render`, `heapless`, `pio`, `libm`. |
| `pio` | =0.3.0 | scoreboard-input | yes | yes | n/a | Same crate and version `hub75` uses, and the same version embassy-rp re-exports as `embassy_rp::pio::program` — so the assembled `Program<32>` the host tests interpret is the same type the device loads. |
| `libm` | =0.2.16 | scoreboard-input | yes | yes | n/a | `logf`, for the log-scale lux curve. Already in the graph under `hub75`. |
| `fixed` | =1.30.0 | scoreboard-app | yes | yes | n/a | The PIO clock divider's 16.8 fixed-point type. embassy-rp takes it by value in `pio::Config` and does not re-export the crate; already in the graph under embassy-rp and cyw43-pio. |

**Still unpinned** — nothing. Every row this table used to carry is resolved:
`embassy-boot-rp` is pinned at `=0.10.0` in the Phase 4 block above,
`flip-link` is **in use** for `firmware-rs/app` (the `_stack_start` below the
statics is the check; TOOLCHAIN.md has the command), and the `png-stream` deps
left with that crate when Phase S was deleted (2026-11-08). `hub75-diag` still
links plain, which is BACKLOG 64 and deliberate — a bench binary with one
shallow task and no real task stacks to guard.

**The AP-mode DHCP server — decision record.** embassy-net has a DHCP *client*
and no server, and MicroPython got a server for free: `network.WLAN(AP_IF)
.active(True)` starts lwIP's `shared/netutils/dhcpserver.c` inside the port. The
behaviour is not optional — the captive portal works because a joining client is
handed 192.168.4.1 as its DNS server, and a phone with an address but no DNS
pointer sits on the setup network showing "no internet" and never opens a page.
Three options were weighed against §10:

| Option | Verdict |
|---|---|
| `edge-dhcp` with its `io` feature | **No.** `io` pulls `edge-nal`, which is a socket abstraction embassy-net does not implement — it would need `edge-nal-embassy` as well, three crates and an adapter layer to run a loop that is thirty lines. |
| `edge-dhcp` protocol-only, own socket loop | **Adopted.** `default-features = false` links the packet codec and the lease table and nothing else: `no_std`, no allocation, `Packet` borrows the caller's decode buffer, options go into a caller-owned array, leases into a `heapless::LinearMap` whose capacity we choose. Owning the loop is what keeps the never-die-on-a-malformed-packet rule identical to the captive DNS responder's, and it is where RFC 2131 §4.1's reply-destination rules live. |
| Hand-rolled, no dependency | Viable — the wire format is 236 fixed bytes plus TLV options, comparable in size to the captive DNS — but it would be a second BOOTP parser to get right and to test, for no reduction in the audit surface that matters. |

The adopted split is ~120 lines in `net::dhcp_server`, matched to
`dhcpserver.c` where MicroPython made a choice (pool `.16`–`.23`, 24 h lease,
subnet, router and DNS all pointing at the AP) and to the RFC where it did not
(MicroPython always broadcasts the reply; this unicasts a renewal to a client
that already holds an address).

**Findings.** No crate in the tree requires `alloc`, and no `#[global_allocator]`
is linked — the §10 policy holds today. Two answers are not unconditionally
clean and are worth re-checking at every version bump: **`defmt` and `heapless`
both carry an off-by-default `alloc` feature**, and Cargo feature unification is
additive, so a future dependency that enables either one turns it on for the
whole binary rather than for itself. The build would still fail (nothing links
an allocator), which is the enforcement §10 relies on — but the failure would
surface as a link error far from its cause, so the audit note is the early
warning.

Separately, `hub75-diag` links **two independent PACs**: `rp235x-pac` (hub75's
DMA/PIO register access) and `rp-pac` (inside embassy-rp). Each has its own
`Peripherals::take()` singleton guard — `DEVICE_PERIPHERALS` and
`_EMBASSY_DEVICE_PERIPHERALS` are separate 1-byte statics — so taking a
peripheral from one proves nothing about the other. `Hub75Driver::new`'s
by-value PAC ownership is therefore a proof *within* `rp235x-pac` only; the
"don't reconfigure RESETS/IO_BANK0/PADS_BANK0 concurrently" contract in its
docs is what actually holds the line. Worth revisiting in Phase 3 when more of
the chip is in use.

## Appendix B — Parity checklist

Filled during Phase 3 from the MicroPython feature inventory and closed out on
drill day, 2026-08-16. Everything here is done; PARITY.md is the evidence and
the register of deliberate deviations.

| Item | State |
|---|---|
| Per-sport screens vs. golden corpus | **Done** — `firmware-rs/PARITY.md` |
| Wi-Fi join / retry / status mapping | **Done, bench-validated** — `net::wifi` docs carry the status-code table and three deviations |
| AP fallback + setup reason + QR | **Done, bench-validated** — all three reasons reachable; `no_network_configured` and `bad_auth` demonstrated on silicon |
| Captive portal — DNS half | **Done** — `crates/scoreboard-portal::dns`, host-tested |
| Captive portal — DHCP server | **Done** — new work; embassy-net has no server, `dhcpserver.c` matched (Appendix A) |
| Captive portal — HTTP `Host` check | **Done, bench-validated** — `scoreboard-portal::hosts`, wired in `http::routes` |
| SPA + every `api_routes.py` endpoint | **Done, bench-validated** — transcripts in the task #10 report; deviations in PARITY.md |
| Captive portal — HTTP catch-all wiring | **Done**; station-mode 404 bench-validated, AP-mode 302 host-tested only (reaching it needs the test host on the setup AP) |
| RAM ring log + `/api/logs` NDJSON | **Done** — `crates/scoreboard-log`, host-tested, tail-follow bench-validated |
| Poller ETag / backoff semantics | **Done, bench-validated** (task #11) — there is no backoff to port; PARITY.md's `poller.py` table is endpoint for endpoint |
| Time sync (incl. `utc_offset: 0` ≠ `None`) | **Done, bench-validated** (task #11) — and it re-runs hourly rather than once at boot, a deliberate deviation: the UTC offset comes with it, and the hour bounds how late a daylight-saving change shows |
| Menu + buttons + encoder | **Done** (task #12) — the encoder is deliberately *not* ported; see §1 and PARITY deviation 13. The button path was host- and PIO-simulator-tested before hardware |
| Auto-brightness curve | **Done** (task #12), then deliberately diverged (BACKLOG 73, task #19) — PARITY.md's "Post-parity divergences" carries the old curve as a measured baseline |
| Watchdog behaviour | **Done, bench-validated** (task #12), revised by BACKLOG 70 (answers, not successes) and again on drill day (the flag's two meanings under the two link profiles — §12) |
| OTA trigger endpoint + safe-mode semantics | **Done** (task #15), **exercised on hardware** (task #16, drill day 2026-08-16) — DRILL.md's eight steps, BUDGET.md's measured numbers |
