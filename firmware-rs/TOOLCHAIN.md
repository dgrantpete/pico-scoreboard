# Firmware Toolchain

How to build, flash, and read logs from the Rust firmware. The design rationale
lives in SPEC.md §2; this is the operator's copy. RAM/flash numbers and how to
reproduce them are in BUDGET.md.

## The pin

`rust-toolchain.toml` at the repo root pins the **stable** channel and declares
`thumbv8m.main-none-eabihf` plus `clippy`/`rustfmt`. rustup materializes all of
it on the first `cargo` invocation, so a fresh clone needs no `rustup target
add`. CI adds the same target and component explicitly anyway — idempotent, and
it keeps the job working if the file is ever moved.

Stable floats deliberately. The cost is that a compiler bump can shift the size
numbers CI reports and can introduce clippy lints that fail an unrelated PR.

**Both costs came due in Phase 3, task #10, and floating was the right call.**
picoserve `0.19.0` declares `rust-version = "1.93"`, so `cargo` refused to build
it against the 1.92.0 that happened to be installed locally — while CI, which
materializes whatever `stable` currently is, had already moved to 1.97.1. The
pin was not wrong; the local toolchain had simply gone stale, and `rustup update
stable` was the whole fix. Two things then surfaced, both of which CI would have
caught first:

- `clippy::manual_checked_division` is new since 1.92 and failed `-D warnings`
  on `probe.rs`'s frame-time mean. Fixed, not allowed.
- The size numbers moved, which is why BUDGET.md is re-measured in the same
  commit.

The lesson for the next stale checkout: if `cargo` reports `rustc X is not
supported by the following package`, the answer is almost always `rustup update
stable` rather than pinning the dependency back.

If floating does become a nuisance, freeze it:

```toml
channel = "1.97.1"   # instead of "stable"
```

and re-measure BUDGET.md in the same PR, since the numbers are only comparable
across commits when the compiler is fixed.

**Divergence worth knowing:** `backend/Dockerfile` builds the deployed backend
on `rust:1.91-bookworm`, so the shipped service is not built with the toolchain
CI validates. That is pre-existing and harmless today (edition 2024 has been
stable since 1.85), and `rust-toolchain.toml` does not reach the image — the
build context is the repo root but `Dockerfile.dockerignore` is an allowlist
(`*` then `!Cargo.toml`, `!crates/**`, …) that never lets the file in. Worth
revisiting if the backend ever starts depending on a newer language feature.

## What builds where

| Command | From | Builds |
|---|---|---|
| `cargo test --workspace` | repo root | backend + `crates/*` on the host |
| `cargo build -p scoreboard-wire -p hub75 --target thumbv8m.main-none-eabihf` | repo root | the `no_std` crates, cross-compiled |
| `cargo build --release` | `firmware-rs/app` | **the firmware** |
| `HUB75_DIAG_PINS=16,26,28,11 cargo build --release` | `firmware-rs/hub75-diag` | the panel bench binary, for the board whose panel is on those four base pins (data, clock, OE, address). It has no default and will not build without them |

`firmware-rs/app`, `firmware-rs/boot` and `firmware-rs/hub75-diag` are
**standalone workspaces** (an empty `[workspace]` table in each `Cargo.toml`)
with their own `Cargo.lock`. They have to be: they depend on embassy-rp, which
only builds for the device, so they cannot be members of a root workspace that
also builds on the host. Their `.cargo/config.toml` sets `build.target`, so
`--target` is optional there — CI passes it anyway to keep the artifact path
unambiguous.

`firmware-rs/layout` (`scoreboard-layout`) holds the flash/RAM constants and
generates each binary's `memory.x` from them. It is shared by the app and the
bootloader, so it belongs to neither of their workspaces; it is a **root**
workspace member instead, which is also what puts its host tests in the
ordinary run:

```sh
cargo test -p scoreboard-layout --features std
```

It moved out of `firmware-rs/app/layout` in Phase 4, when the bootloader
started needing the same table.

## Building the three binaries

```sh
cd firmware-rs/boot && cargo run --release                   # the bootloader
cd firmware-rs/app  && cargo run --release                   # standalone, the bench image
cd firmware-rs/app  && cargo build --release \
    --no-default-features --features link-boot-integrated    # what OTA ships
```

The link profile is a build choice and stays one. `link-standalone` is the
default and must never gain a bootloader dependency — it is what keeps
`cargo run` a seconds-long loop over a probe with nothing staged or swapped.
`link-boot-integrated` is the only profile that can install an update, and
`tools/build.py publish-fw` is the only thing that should build it for release:
it stamps the version, checks the reset vector really points into the active
partition, signs the image and stages it. See `firmware-rs/DRILL.md`.

All three lockfiles are committed and CI builds `--locked`. A stale lockfile is
a CI failure, not a silent update.

### The app's two link profiles

The same binary links at one of two flash addresses, selected by a feature and
turned into a `memory.x` by `build.rs`:

```sh
cargo build --release                                                  # standalone: 0x1000_0000
cargo build --release --no-default-features --features link-boot-integrated  # active partition: 0x1000_A000
```

Standalone is the bench profile: probe-flashed, no bootloader, `cargo run`
works. Boot-integrated additionally emits the `__bootloader_*` symbols
embassy-boot's `FirmwareUpdater` reads, and it is **what the production unit
runs** — every published image is this profile. Both stop below the storage
region, so config written under one profile survives the switch to the other.
CI builds both.

> **They build to the same ELF path**, and drill day was where that bit
> (2026-08-16). A plain `cargo build --release` after a boot-integrated build
> silently replaces the artifact, and probe-flashing it writes a standalone
> image over the bootloader. Check the entry point before any probe flash of
> the app — `0x1000Axxx` is boot-integrated, `0x10000xxx` is standalone — or
> check for the symbols directly:
>
> ```sh
> arm-none-eabi-nm target/thumbv8m.main-none-eabihf/release/scoreboard-app | grep __bootloader_active_start
> ```

### Bench credentials — `dev.toml`

Device config storage landed with task #12 and is where a provisioned device
reads its network from. `firmware-rs/app/dev.toml` is the bench seam beside it:
`build.rs` reads it into compile-time env vars, and the stored document wins —
the seed applies **only when no document exists at all**, document-level rather
than field-level, so it cannot undo a `POST /api/reset-network` at the next
boot. **The file is gitignored and must stay that way** — it holds a real
passphrase. `dev.example.toml` is the tracked template:

```sh
cd firmware-rs/app
cp dev.example.toml dev.toml    # then fill in ssid / password
cargo run --release
```

**With no `dev.toml` the image builds fine** and boots straight into AP setup
mode, which is also the path a device out of the box takes — so its absence is
a supported configuration and CI needs no file. An unknown key in the file is a
build failure rather than a silently-ignored line, because a typo'd key and a
missing file produce the same symptom (a device in setup mode) and only one of
them is intentional.

The one function this replaces is `net::wifi::Credentials::from_dev_build`.

### `--features net-probe`

A bench instrument, never in a shipped build. Once station mode is up it fetches
`{DEV_API_URL}/time` over plain HTTP and logs the response, which is how the
network stack was shown to move bytes end-to-end against the real backend
before task #11's client existed.

```sh
cargo run --release --features net-probe
```

It is still not the time sync — parsing the timestamp, setting the clock offset,
and keeping `utc_offset: 0` distinct from "sync failed" are `net::timesync`'s,
and it runs as the poll loop's first phase. The probe is kept for the case it
was written for: proving the radio moves bytes when the poller is the thing
under suspicion.

## probe-rs — flash and debug

The primary loop. Install the CLI:

```sh
cargo install probe-rs-tools --locked
```

With a Raspberry Pi Debug Probe wired to SWD, `cargo run` flashes and attaches
in one step, because each binary's `.cargo/config.toml` sets a runner.
`firmware-rs/app`'s is the one that matters:

```toml
runner = "probe-rs run --chip RP235x --preverify"
```

`RP235x` rather than `RP2350`: probe-rs 0.32 only matches the latter through a
wildcard, with a warning. `--preverify` skips sectors that already hold the
right bytes, so re-running an unchanged image is a reset rather than a full
flash. If probe-rs rejects the chip name outright it is a version skew — older
releases spell it `RP2350A`. `probe-rs chip list | grep -i rp23` settles it.

## defmt — logging

`defmt` + `defmt-rtt` carry log output over RTT on the same SWD connection;
`probe-rs run` prints it. Level is set at **compile time** by the `DEFMT_LOG`
environment variable, already defaulted in that same config file:

```toml
[env]
DEFMT_LOG = "info"
```

Changing it forces a rebuild of the crates that log — that is expected, not a
cache bug. Formatting stays on the host: the device transmits indices into a
string table kept in the ELF's `.defmt` section — 287 B in the app, 18 B in
`hub75-diag` — which is why logging costs so little flash.

`panic-probe` with `print-defmt` routes panics through the same channel.

RTT costs 1,078 B of RAM (a 1,024 B ring in `.uninit` plus the control block in
`.data`) at `defmt-rtt`'s own default. **It is in every image, published ones
included**: the app links it unconditionally. Nobody can read it on a deployed
unit, whose log is a RAM ring buffer served over `/api/logs` (SPEC §9). The
app raises the ring to 4 KB on the bench (`DEFMT_RTT_BUFFER_SIZE` in its
`.cargo/config.toml`) because two cores log into it, and `tools/build.py`
sets it back to 1,024 B for an image it builds to publish
(`PUBLISHED_RTT_BUFFER_BYTES`, 2026-12-22). Until then every published image
carried the 4 KB. To measure what a published image costs, build with that
variable set.

### Capturing a session to a file

`probe-rs run --chip RP235x <elf> > session.log` works, redirected stdout and
all — verified on probe-rs 0.32 capturing the app's frame-time probe (2026-08-08).
It streams until interrupted, so wrap it in a `timeout` for a fixed-length
capture, and strip the ANSI colour codes if the log is going to be read as text:

```sh
timeout 80 probe-rs run --chip RP235x target/thumbv8m.main-none-eabihf/release/scoreboard-app \
  > session.log 2>&1
sed -e 's/\x1b\[[0-9;]*m//g' session.log
```

`boot-spike/demo/rtt_poll.py` exists because that session model does not survive
the *bootloader* demo: `probe-rs run` attaches to one image, and the spike needed
to attribute frames across resets, swaps and watchdog reboots. For a single
image that stays put, it is not needed.

## flip-link — enabled for the app

SPEC §2 calls for `flip-link` so a stack overflow faults instead of quietly
corrupting `.bss`. It is **on for `firmware-rs/app`** as of the Phase 3 shell:

```sh
cargo install flip-link
```

```toml
# firmware-rs/app/.cargo/config.toml
[target.thumbv8m.main-none-eabihf]
linker = "flip-link"
```

It inverts the memory layout so the stack sits *below* the statics and an
overflow runs off the bottom of RAM into a fault instead of eating the 64 KB of
hub75 framebuffers. Verify it took by checking that `_stack_start` is *below*
the top of RAM:

```sh
arm-none-eabi-nm target/thumbv8m.main-none-eabihf/release/scoreboard-app | grep _stack
```

Two things worth knowing:

- **It shells out to `rust-lld` by name.** That binary is not on `PATH` from a
  normal shell (it lives in the toolchain's `lib/rustlib/<host>/bin`), but rustc
  adds it to the environment of whatever it invokes as the linker, so nothing
  has to be configured. `flip-link --version` from a plain shell fails with
  "Could not find the default linker" — that is the tool being run outside its
  job, not a broken install.
- **The `linker` key only works on a triple-keyed table**, not on the
  `[target.'cfg(...)']` form `hub75-diag` uses. The app therefore keys
  `linker`, `runner` and `rustflags` off the triple together, so there is no
  question about which table wins.

`hub75-diag` still links plain (`--nmagic`, `-Tlink.x`, `-Tdefmt.x`). It is a
bench binary with one shallow task and 427.3 KiB of slack; the guard is worth
having where the real task stacks are. That is BACKLOG 64, deliberately open.

Core 1 does not go through flip-link at all — its stack is a static array
handed to `spawn_core1`. embassy-rp arms MSPLIM at that array's bottom, which
gives the same fault-on-overflow behaviour by a different mechanism.
`install_core0_stack_guard()` (called first thing in `main`) arms the same
register on core 0 at the bottom flip-link chose.

## picotool / UF2 — the probe-less fallback

Hold BOOTSEL while plugging the board in and the RP2350 enumerates as a USB
mass-storage device; copying a UF2 onto it flashes and reboots. `picotool`
converts a built ELF to UF2 (`picotool uf2 convert`, see `picotool help`) and
can also read back the binary-info block that `memory.x` reserves space for
(`.start_block` / `.bi_entries` / `.end_block`).

This path stays supported because it needs no hardware beyond a USB cable, and
because OTA images (§8) are built from the same ELF — as raw `bin`, not UF2.

## Size and the budget

```sh
cd firmware-rs/app
cargo build --release --locked --target thumbv8m.main-none-eabihf
arm-none-eabi-size -B -d target/thumbv8m.main-none-eabihf/release/scoreboard-app
```

`firmware-rs/app` is the binary of record for the budget; `hub75-diag` gets the
same treatment so the panel-driver numbers stay comparable across commits.
Needs `binutils-arm-none-eabi` (the Arm GNU toolchain ships it on Windows).
`cargo size` from `cargo-binutils` works equally well; CI uses the GNU tool so
its numbers and BUDGET.md's cannot drift apart. `.github/workflows/rust.yml`
runs this on every push and echoes the section table plus the largest RAM
symbols into the job summary.

The release profile keeps `debug = 2` for probe-rs, so `size -A` also lists
`.debug_*` and a `Total` that counts them — neither is on the device. Read the
`-B` output, or the filtered table CI prints.

**Any PR adding a static ≥ 1 KB updates BUDGET.md in the same PR.**

## On-silicon benchmarking — the XIP layout noise floor

Learned 2026-08-17 on direct mode's parse bench (full story in `PARSE-PERF.md`,
now history; the bench is at the tag `archive/phase-s`): code executes from flash
through a 16 KB XIP cache, so when a benchmark's hot path overflows that
cache, its speed depends on where the linker happened to place things. Two
builds of **identical** hot code — the second differed only by an unrelated
bench section — moved every parse lane by up to ±30%, in both directions.
Within one binary, reps repeat to ±0.1%; the noise lives *between* builds.

The discipline that follows:

- **A cross-build delta on one lane below the noise floor is not a result.**
  Believe a cross-build comparison only when the direction is consistent
  across many lanes/bodies, or when one of the remedies below is in play.
- **Remedies**: compile both variants into one binary and A/B within it
  (the parse bench's `RAMSRC`/`CTRL` sections were the pattern); or take the hot
  loop out of the lottery by executing it from SRAM (`.data` placement —
  picojson's `ram-exec` feature is the worked example, ~4.6 KB RAM per
  monomorphization for 1.3–2.5× and stable numbers).
- **The floor scales with overflow.** A loop that fits comfortably in 16 KB
  (the HUB75 driver) won't see this; a 30–40 KB monomorphized pipeline
  (streaming parse, TLS handshake crypto) will.
  Estimate the hot footprint (`nm --print-size --size-sort`) before trusting
  any single-digit-percent conclusion about it.
