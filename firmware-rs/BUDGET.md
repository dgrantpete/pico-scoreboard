# RAM Budget

The living version of SPEC.md §11. Seeded from the spec's estimates; lines get
replaced by measured values as each phase lands.

**Rule: any PR that adds a static ≥ 1 KB updates this table in the same PR.**

**Target: ≥ 40 % headroom** against the RP2350's 520 KiB (532,480 B) of SRAM —
a ceiling of 319,488 B for statics + stacks combined.

Every line says whether it is **MEASURED** (read out of a real ELF, with the
command that produced it below) or **ESTIMATE** (SPEC §11's seed, unverified).
No allocator exists, so this table plus the stacks *is* the RAM story — there is
no heap to absorb a mistake.

---

## The table

| Item | Bytes | Status | Notes |
|---|---:|---|---|
| HUB75 BCM framebuffers ×2 + driver statics | 65,609 | **MEASURED** | `crates/hub75`. 2 × 32,768 B bitplane buffers + 64 B timing stream + 8 B DMA pointer words + 1 B construction guard. See the breakdown below. |
| `Hub75Display` RGB888 frame buffer | 24,576 | **MEASURED** | 128 × 64 × 3 B since BACKLOG 115 (2026-11-08); it was 16,384 B at RGB565. App-owned, not a driver static — the driver never allocates the drawing surface. Costs 24,577 B as linked (`ConstStaticCell` appends a 1 B taken flag). |
| Fused pack table | — | **MEASURED, inside the core-1 line** | The RGB888 pack's 1 KiB `FusedTables` (BACKLOG 115: one 256-entry `u32` table, the RGB565 pack's three tables' size) lives **inside `Hub75Driver`**, not in a static of its own, so it lands in whichever arena owns the driver. That is the core-1 render-loop arena below, and this row is a pointer rather than a number so it is not counted twice. The 256 B gamma LUT the driver kept beside the RGB565 tables is gone: the table is all the pack reads. |
| Snapshot handoff — `SnapshotChannel` | 12,176 | **MEASURED** | `crates/scoreboard-model`. Three `ScoreboardSnapshot` slots of 4,056 B + 2 B of index + padding. The list of games (2026-12-22) added 280 B a slot, `SlateView`: six visible rows of 42 B with their text already written, the frame and the scrollbar; 11,336 B with 3,776 B slots before that. A menu row that shows a number (the knob's brightness row, KNOB.md section 4, 2026-12-21) added 8 B a slot: the number and whether a knob is adjusting it, one more byte in each of the five visible rows; 11,312 B with 3,768 B slots before that. The basketball rules (NCAAB.md B3, 2026-11-10) added 8 B a slot: the live view's court lines, three rule-book lengths in eighths of an inch; 11,288 B with 3,760 B slots before that. 11,552 B with 3,848 B slots until 2026-11-09, when five fields nothing drew went, 88 B a slot: hockey's goal label and scorer offset (read only by the period-ledger layout deleted with the variants), the shared team abbreviations, the setup view's station SSID, and football's down (it only fed the situation text). The NBA's court screens (NBA.md phases 6.4–6.5, 2026-11-08) added 640 B a slot against §5's 650 B estimate: `BasketballLiveView` 496 B — the 128-make ring is 385 B of it, the caption 42 — and `BasketballFinalView` 182 B; 9,632 B with 3,208 B slots before that. 9,680 B with 3,224 B slots until earlier the same day, when the soccer view's spelled-out period line (16 B, read only by the deleted soccer-B layout) went with the layout variants. Hockey (NHL.md phases 6.4–6.5, 2026-10-14) added 400 B a slot against §5's 350 B estimate: `HockeyLiveView` 208 B, `HockeyFinalView` 170 B, and 12 B of pregame — the W-L-OTL record's third column and an info line widened from 48 to 56 B for the playoffs' round-and-series line. 2,824 B before that, and 2,848 B until 2026-10-01 (the text toast was deleted, the soccer event label widened). Three, not two — see the correction below. |
| `Store` (core-0 authoritative state) | 4,136 | **MEASURED** | `scoreboard-app`'s `STORE` (`arm-none-eabi-nm -S`, 2026-12-22, +280 B for the list of games; 3,856 B on 2026-12-21, +8 B for the menu's number rows; 3,848 B on 2026-11-10, +8 B for the basketball court lines; 3,840 B on 2026-11-09; 3,928 B with the 2026-11-08 snapshot, 3,304 B before the NBA court screens). One more snapshot plus the startup flag, the soccer stale-clock guard and the goal lamp's 40 B of per-side high-water marks (NHL.md §3.7), plus `StaticCell`'s 1 B taken flag and padding. 2,864 B before hockey. A `static` rather than a task local because it is *lent* to `net::bringup` for the boot screen and then moves to the poller — see the state-sharing note below. |
| Poller task arena | 18,688 | **MEASURED** | `scoreboard-app`, tasks #11 and #18 (`poller::run`'s pool, `arm-none-eabi-nm -S`). The list of games (2026-12-22) cost 1,184 B in four steps: the `Slate` went from 4,816 to 6,348 B, 864 B net of the warm index that went (64 rows of 44 B; ids of 10 bytes and not 20 pay for almost half); what the list is doing, 32 B; when each league and the card were last asked for, 128 B; and the loop that shows it, 160 B, which is a timer beside every request and one more kind of wait. 17,504 B before it, and the sizes below are of that time. The hardware description (SPEC §4.1, 2026-12-21) cost 480 B: the loop owns `hardware::Sync` in station mode — what the unit is bound to and what was set aside, a description set through the unit's own API, the unit's unspent parts until its one start, and the clocks for asking and proving — and asking the backend is one more request future, with a fourth arm on the sleep's select; 17,024 B measured before it. The knob's behaviour (KNOB.md section 4, 2026-12-20 and 21) cost 128 B: the turn machine and when its turn began (so that a turn can hold a poll back for only so long), the lists' own clock, the game on the panel (so a turn counts from it), since when a pinned game has been absent and the slate's mark that it is holding one, the knob's last position, the menu session's brightness row and whether the knob is adjusting it, and a select around each request so that it listens while it waits; the requests themselves are borrowed pinned and stored once, as before. 16,872 B before that, and the measured total below predates it. A tenth source (NCAA men's basketball, NCAAB.md B8) cost 208 B, the ninth's amount; 16,664 B before it. It grew 432 B on 2026-11-10 when `LEAGUE_KEY` went from 32 to 40 bytes for "basketball/mens-college-basketball" (NCAAB.md B6): the crest directory's 32 keys, the slate's league descriptors and the source list, 8 B each; 16,232 B before that. The `Slate` (4,816 B with ten league descriptors and the mark of a held game, 4,814 B before that mark; 4,736 B with nine of the longer keys, 4,664 B — 160 entries × (source, state, 20-byte game id), the rotation order and 9 league descriptors, sized for a college-football Saturday alongside a full MLB slate; 4,668 B until the session league filter left it on 2026-11-08, when the menu started editing the configuration instead), the 4,096 B receive buffer, nine per-source ETags, the crest directory's 32 keys and LRU, the warm index's 16 game records, and the futures of a whole tick: a detail fetch with two crest fetches nested inside it, each carrying its own 256 B URL. It grew 208 B for a ninth source on 2026-10-15 — a league descriptor, an ETag slot, a wider filter mask and the start-up source list — so that with the NHL on, every registered league still fits at once (NHL.md D5–D6); 16,024 B before that. It gave 8 B back on 2026-11-08, when the session filter left the `Slate` and the menu controller stopped carrying a source count (its rows are the registry now); 16,232 B before that. It grew 2,184 B for the 32-slot pool — 1,536 B of it is the directory's key array, which is 32 × `Option<CrestKey>` at 41 bytes plus a `usize` length. |
| Crest pool (core 1) + its channel | 39,201 | **MEASURED** | `CRESTS` 36,865 B — thirty-two 24×24 RGB565 slots, owned by core 1 — plus `logos::UPDATES` 2,336 B, the two-deep channel core 0 ships new crest pixels over. The channel does not scale with the pool: it carries one slot's pixels at a time and two of them is still enough. See the two notes below — one on why the pool is split across the cores (the alternative costs more *and* tears), one on why thirty-two is the number. |
| Poller TCP socket | 2,050 | **MEASURED** | `api_client::TCP_STATE`: one connection, 1,536 B receive + 512 B send. One, because a request is never concurrent with another — the client takes `&mut self`. |
| cyw43 driver state | 17,928 | **MEASURED** | `CYW43_STATE` 12,696 B (the driver's ioctl state and its 4 + 4 packet channel) plus the runner task's 5,232 B arena. Came in 9 % over SPEC §11's 16 KB guess. |
| embassy-net stack + captive-portal sockets | 13,892 | **MEASURED** | `StackResources<10>` **5,336 B** + the net runner's 136 B arena, plus the two AP-mode responders: 4,100 B of payload buffers, 400 B of packet metadata, and 3,920 B of task arenas (the DHCP and DNS scratch live in the arenas, not on a stack). The socket table was 4,584 B at `StackResources<8>`; 10 is the shipped size, covering an eight-socket worst case with two spare so a new consumer is a budget line and not a rewrite. **The TCP socket buffers are not in this line** — poller and HTTP ×4 bring their own, and OTA reuses the poller's. |
| mDNS responder (`net::mdns`) | 4,026 | **MEASURED** | Phase 4's `<device_name>.local` responder: a 1,776 B task arena, 1,537 B + 513 B of UDP payload buffers, and 200 B of packet metadata. It runs in both station and setup mode. Its socket cost nothing — it took the slot §7.1 had reserved for OTA. |
| Provisioning (`net::bringup` arena) | 2,144 | **MEASURED** | 448 B more since 2026-12-21 (1,696 B measured before): the unit's `hardware::Sync` rides through the network phase in `net::Deferred`, to be handed to whichever mode wins, and is in this future as the argument and as the value moved out of it. The scan's 64-entry BSSID table and the credentials. It was 4,400 B until the poller landed: the boot-time `Store` was a local of this task, and making it a `static` that bringup borrows removed 2,872 B rather than paying for a second copy in the poller's arena. Task-arena, so it is statically allocated but has no reader after the boot. |
| HTTP server — sockets, request buffers, task arenas | 100,612 | **MEASURED** | `scoreboard-app`, task #10, **re-measured at four connections (108bc85, drill day)**. 88,320 B of task arena — 22,080 each for four connections (1,536 B TCP receive + 2,920 B TCP send + 4,096 B request buffer, and picoserve's request-handling future around them) — plus 12,292 B of pooled response scratch, one 3,072 B slot per connection. It was 50,114 B at two connections. **The arena figure is dominated by the future, not the buffers** — see the multiplier note below before adding a route, and the four-connections note for why the count is what it is. |
| Receive/scratch buffers (OTA chunk) | 0 | **MEASURED** | The last of SPEC §11's 40,960 B guess, and it turned out to be nothing. An update is a *phase of the poll loop*, so the poller's 4,096 B receive buffer is idle for the whole download and splits into a 2,048 B header half and a 2,048 B chunk half; the `BlockingFirmwareUpdater`'s own aligned buffer is **one byte**, on the stack. See "The download costs zero RAM" below. |
| Glyph/font tables + compiled sprites | 0 | **MEASURED** | `crates/scoreboard-render`. **10,493 B of flash, 0 B of RAM** — read out of the crate's own object code, not asserted. 9,538 B before hockey's rink and star (2026-10-15). Breakdown and the command below. |
| Panel driver (`hardware::DRIVER`) | 1,080 | **MEASURED** | The `Hub75Driver`, its 1 KiB pack table included, in a `StaticCell` of its own since 2026-12-21. It used to travel in core 1's task arena; it is built on core 0 now, after core 1's task has started and only once the unit's hardware description says where the panel is, so it needs somewhere to live that the render loop can be lent (`display_core1::Panel`). The arena below gave back more than this row costs. |
| Core-1 render-loop task arena | 872 | **MEASURED** | 3,016 B until 2026-12-21, when the driver moved out to the row above. The arena shrank by 2,144 B, twice the driver's size, which reads as the driver having been in it both as the task's argument and inside the display. What follows describes the arena as it was. `scoreboard-app`. The loop's `LoopState` — frame rail, prepared view, skip memo, probe — plus the display and everything else held across the frame's await. It lives in the **task arena, not on the core-1 stack**: an embassy task's future is a static. See the correction below. The crest pool it now owns is a `static` it borrows, so it is the line above and not this one. It was 1,384 B until task #20's repack: the driver travels in this arena, so `hub75::packing::FusedTables` (1 KiB) and its alignment came here rather than to a `static` of their own. It read 3,528 B at 2a34275 and BACKLOG 115 took 512 B out (2026-11-08): the RGB888 table is the same 1 KiB of `u32` rather than `u64` entries, and the gamma LUT left the driver. |
| Input, brightness and watchdog task arenas | 968 | **MEASURED** | `scoreboard-app`, task #12. `supervise::watchdog` 368 B, `inputs::run` 328 B, `brightness::auto_brightness` 272 B (2026-12-21; 360, 240 and 264 before the hardware description: the controls' task now carries the header its pins are taken from, and the brightness loop's bus is one of two controllers'). All three are small because the state that could have been large is not theirs: the button fold is two 24 B structs, the brightness chain is three floats, and the watchdog holds a counter. The 3 KB storage buffer is a **stack** local of a plain `fn`, deliberately — see the note below. |
| Crash breadcrumb — served copy | 228 | **MEASURED** | `supervise::PREVIOUS`, the decoded copy `/api/logs/previous` serves so that opening the logs page does not park core 1 to read flash. **The 240 B RAM cell is no longer in this budget**: since drill day it lives at `scoreboard_layout::BREADCRUMB_BASE`, in the top 256 B that no profile's linker map contains — reserved, not allocated. See the caveat at the end of this file. |
| Storage map | ~32 | **MEASURED** | `sequential-storage`'s `MapStorage` over an `Uncached` cache: a flash range, a `PhantomData`, and embassy-rp's `Flash` (which is itself a `PhantomData` plus an optional DMA channel). Under the 512 B reporting floor. The 3 KB scratch every operation needs is a stack local. |
| Core-0 task arenas (remaining) | 1,264 | **MEASURED** | 560 B of it is `hardware::offline`, new 2026-12-21: the task that owns the unit's `hardware::Sync` in setup mode, where there is no poller to. It holds the same state the poller's arena holds in station mode, and only one of the two tasks ever runs. The rest, as before: The last estimate in this table is gone, and it was never spent: there is no OTA *task*. An update is a phase of the poll loop and lives in the poller's arena. What remains is `supervise::liveness` 104 B, `net::watch_link` 72 B, `supervise::reboot_on_request` 64 B and, since 2026-11-06, `led::run` 464 B — the onboard LED's whole RAM cost: the cyw43 `Control` handle it owns for life (which `net::bringup` used to drop) and the `gpio_set` future's IOCTL buffers. It was 240 B before the LED. |
| Core-0 stack | — | **MEASURED (not a fixed line)** | With flip-link the stack is the whole remainder below the statics: **209,248 B** in the published image of 2026-12-22 (`_stack_start = 0x2003_3160`), growing *down*, guarded by MSPLIM at the bottom of RAM. It is not a number to budget; it is what the rest of the table does not spend, which is why it shrinks every time a static grows — it read 266,536 B before drill day added 50 KB of HTTP connections. The last published high-water is **25,816 B**, taken against the 266,536 B stack (9.7 % then, 13.9 % of what is left now) over a run that included a config save, whose 3 KB buffer is a stack local. **Not re-taken since drill day**; the depth should not have moved, but the denominator did. |
| Core-1 stack | 8,192 | **MEASURED** | Sized 8 KB by `scoreboard-app`; **high-water 3,348 B (41 %)** over a run of real backend data — up from 2,480 B under the demo, because the demo never drove the pregame screen. The setup screen, which is the only QR encoder caller and therefore the deepest frame, is still not among them. Guarded by MSPLIM at its bottom. See the core-1 notes below. |
| Ring log | 28,812 | **MEASURED** | `crates/scoreboard-log`, task #10. 200 slots × 144 B — a `u32` sequence, a `u32` timestamp, a level byte and a 128-byte bounded message, padded. SPEC §11's ~8 KB guess assumed a shorter message; 128 B was chosen against the measured distribution of the 87 log call sites in `firmware/src` (median 43 B, max 116 B), where 64 B would have truncated real lines. It is `.bss`, not `.data` — see the note below. |
| Misc statics | ~2,900 | **MEASURED** | embassy-rp's GPIO/DMA/PIO wakers, the time driver, the critical-section lock, the clock cache, the PAC singleton flags, task #10's small publishers (`net::hosts`, `net::status`, the config cell, the stack-watermark atomics), the live display settings, and `hub75::packing::pack_rgb888`'s 438 B, which is code that lives in `.data` because the pack loop runs from RAM rather than XIP (task #20's RGB565 loop was 562 B until BACKLOG 115 replaced it). |
| **Measured total** | **314,736** | | **307.4 KiB** — a published image; a bench build is 3,072 B more, all of it the debug buffer. Read out of a real ELF, not summed from this table; see the breakdown below |

**Headroom: 40.9 %** (217,744 B free of 532,480 B) in a published image,
measured 2026-12-22 on the `slate-release` branch with the list of games and
the request savings wired in (`5c4c5d6`), `--locked` and boot-integrated. The
commit after it, which removed list version 2, has not been measured (BACKLOG
165). Against the
524,032 B the linker declares it is 39.9 %.

| | `.data` | `.bss` | `.uninit` | Total | Under the ceiling |
|---|---:|---:|---:|---:|---:|
| Before the list (c9a227f, bench) | 14,256 | 297,156 | 4,096 | 315,508 | 3,980 |
| The list, nothing calling it (277554e, bench) | 15,076 | 298,468 | 4,096 | 317,640 | 1,848 |
| Wired into the loop, bench | 15,076 | 298,636 | 4,096 | 317,808 | 1,680 |
| **Wired into the loop, published** | 15,076 | 298,636 | 1,024 | **314,736** | **4,752** |

"Bench" is a plain `cargo build` of the boot-integrated profile. "Published"
is the same build with what `tools/build.py publish-fw` sets: a version, and
`DEFMT_RTT_BUFFER_SIZE=1024`. Until this branch every published image carried
the bench's 4,096 B buffer, though this file said it did not. The `diag` build
is 49,232 B over the bench one, its two staged frames, and is past the ceiling
as it always has been.

Before the list, it was 40.7 % (216,972 B free), measured 2026-12-21 from a
fresh `--locked` boot-integrated build with the hardware description in:
`.data` 14,256 + `.bss` 297,156 + `.uninit` 4,096. Against the 524,032 B the
linker actually declares — see the caveat below — it is 39.8 %. Statics are
3,980 B under the 319,488 B ceiling. The same tree without the hardware
description's device side measured 314,888 B, 40.9 %, so it cost 620 B of RAM:
the rows above that say 2026-12-21, and about 150 B of small statics (what
the unit publishes about its description for `/api/status`, and the mailbox a
late panel crosses to core 1 in).

It measured 313,836 B, 41.1 %, on 2026-11-09 (`.data` 13,892 + `.bss` 295,848
+ `.uninit` 4,096; 40.1 % of what the linker declares, 5,652 B under the
ceiling). The 1,052 B between that and 314,888 came in before this
measurement and was not taken apart row by row for it.
The 2026-11-08 build with BACKLOG 115's RGB888 surface in measured 314,196 B,
41.0 %; the 360 B since are five dead snapshot fields, 88 B in each of the
channel's three slots (`.data`) and the `Store` (`.bss`, plus 8 B of padding),
measured against that build's commit with the same version string. Its
RGB565 predecessor (2a34275) measured 306,636 B, 42.4 %: the surface's
+8,192 B, less 512 B of core-1 arena and 120 B of `.data` the new pack gave
back.

That figure is higher than the 36.6 % this line read from drill day until
today, which was never re-taken after the flat-dispatch router took 44 KB out of
the HTTP arena (the breakdown below, 2026-08-17: 304,944 B, 42.7 %). The
paragraphs that follow are the drill-day reading, kept as it was written.

**On drill day it was under the ≥ 40 % target, and it was the first time this
file had to say so.** Statics alone were 18,224 B past the 319,488 B ceiling. The cause is
one line and it is not a surprise: the HTTP server went from two connections to
four on drill day and grew 50,498 B doing it, because picoserve's arena is
mostly *future* and each connection instantiates the whole router. That is
44 KB of the 53 KB the projection rose by since the last measurement.

The honest reading is that the target has been spent, not blown: nothing is
starved — core 0 still has 186,304 B of stack against a 25,816 B high-water, and
the panel, the poller and the crest pool are untouched — but the ≥ 40 % cushion
that existed to absorb the *next* thing is gone. Two levers are already written
down and priced. The cheap one is the fourth snapshot copy: folding `Store` into
the channel's back buffer recovers 2,848 B (see the §4 correction). The large
one is the crest pool, at 27,648 B for the last twenty-four slots. Neither
should be pulled on this measurement alone; what should happen first is the
decision the four-connection change deferred — whether 3,072 B of response
scratch per connection is the right slot size now that there are four of them.
Anything that wants a five-figure static before then has to say which of these
it is displacing.

The projection rose by 29,872 B for the 32-slot crest pool, and unlike every
other rise in this file it bought no new capability — the firmware fetched and
drew crests before. It bought a *property*: after one lap of a normal slate the
board fetches no logos at all. The section below argues why that was worth 5.6
points of headroom, and prices the doubling that would not fit.

The projection rose by 26,159 B when the poller landed, and 91 % of that is
three measured lines that had no estimate at all: the poller's 13,824 B task
arena, the 11,553 B crest pool and channel, and its 2,050 B socket. What it
replaced was mostly guesswork — the receive-buffer estimate lost the poller's
share (which turned out to be one 4 KB buffer, inside the arena) and the
core-0-arena estimate lost everything but tasks #12 and #15.

The projection rose by 34,014 B when the HTTP server landed, which is less than
it looks: 50,114 B of it is the server, measured, against the 40,960 B estimate
that was carrying the HTTP share all along, and the ring log's 28,812 B replaced
an 8,192 B guess that had assumed 200-character messages would cost less than
they do.

The projection *fell* by 42,520 B when Phase 3's networking landed, because two
of SPEC §11's three network guesses were high. The stack and its AP-mode
sockets measured 12,868 B against a 49,152 B estimate — the estimate was
counting TCP socket buffers for the poller, the HTTP server and OTA. Two of the
three have now landed and cost 2,050 B and 8,912 B respectively.

`SnapshotChannel`'s 8,552 B, `Store`'s 2,888 B and `Slate`'s 4,596 B are now
symbols in a real device ELF, and all three came out byte-for-byte as the host
predicted. That is the `u16` length prefix on every bounded string doing its
job: the layout is identical on the host and on `thumbv8m.main-none-eabihf`, so
`scoreboard-model`'s own budget test is a real check and not a coincidence.

**Measured on drill day: 337,712 B** (329.8 KiB, 36.6 % headroom) — the whole of
`scoreboard-app`, **`link-boot-integrated`**, which is now the binary of record
because it is the profile the production unit runs: `.data` 11,296 + `.bss`
322,320 + `.uninit` 4,096. The `.uninit` is dev-only defmt/RTT and leaves with
the probe build; the breadcrumb cell used to be in there too and is now outside
the linker map entirely.

Two things about that figure before it is compared with anything above it.
**It is a different profile** from the 284,260 B this line used to report, which
was `link-standalone` — boot-integrated links `embassy-boot-rp`, `sha2` and
`ed25519-dalek`, which is 73,744 B of *flash* and very little RAM, so the two
are close but not the same measurement, and the standalone figure has not been
re-taken. And **it is measured from the artifact left in the tree**, built
2026-08-16 at the four-connection change (108bc85), rather than from a fresh
`--locked` CI build. The symbol-by-symbol breakdown below reconciles to it, so
it is not a stray build; re-run the reproduce block at the next size-relevant PR.

The rise from 284,260 B is 53,452 B. The single largest contributor is the HTTP
server going from two connections to four — **50,498 B**, of which 44,352 B is
arena and 6,146 B is scratch — and the rest is spread across everything Phase 4
and task #20 added between the two measurements: the mDNS responder's 4,026 B,
the fused pack tables (~2,056 B in core 1's arena, 562 B in `.data`), the socket
table's 752 B for `StackResources<10>`, less the 240 B breadcrumb cell that left
the map and whatever the profile change is worth. Those do not sum to the delta
and are not meant to — the two measurements are different profiles a week apart.
The four-connection line is the one that is measured as a clean before/after,
and it is the one that matters.

**The 32-slot crest pool and its warmer are 29,832 B of that**, measured as a
clean before/after in a detached worktree so no other in-flight work was in the
tree:

| Symbol | 8 slots | 32 slots | Δ |
|---|---:|---:|---:|
| `scoreboard_app::CRESTS` | 9,217 | 36,865 | +27,648 |
| `scoreboard_app::poller::run::POOL` | 13,864 | 16,048 | +2,184 |
| `scoreboard_app::logos::UPDATES` | 2,336 | 2,336 | 0 |
| `.data` + `.bss` + `.uninit` | 254,428 | 284,260 | **+29,832** |

The two symbol deltas account for the image delta to the byte, which is the
check that nothing else moved: the pool array, the directory's keys and its LRU
all size from one `SLOTS` constant, `LogoRef` is a `u8` either way, and
`scoreboard-render` takes the pool as a slice it indexes with `get` — so no
renderer, no snapshot field and no test knew the number was eight. The channel
did not move because it carries one slot's pixels at a time.

(The 249,800 B this line read before is not a comparable baseline: it predates
work that is not this change. 254,428 B is the commit immediately before it,
measured the same way.)

**Storage, inputs, brightness and supervision added 1,588 B**, which is the
smallest any Phase 3 task has cost and worth one sentence on why: the two things
that could have been large are not statics. The map's 3 KB scratch is a stack
local of a plain `fn` — `storage`'s functions are blocking and are called from
async handlers, so the buffer lives on core 0's stack for one call instead of
inside a picoserve handler future, where the nested-router generics would
instantiate it once per layer (`http::scratch` measured that multiplier at 22×).
And the button driver's state is two 24 B folds, because the PIO holds the
timing and the CPU holds only an anchor.

**Flash: 1,170,988 B**, 74.4 % of the 1,536 KB active partition — the raw `.bin`
of the boot-integrated image at dda7ed0, measured 2026-10-15. Hockey is 30,832 B
of that, priced in the next section. It read 1,096,104 B (69.7 %) on 2026-08-16;
the 44,052 B between that and the commit before hockey (1,140,156 B) is two
months of other work and a newer toolchain, not attributed here. It read
993,760 B (63.1 %) after task #12, on the standalone profile and before the OTA
path linked; the profile change alone is 73,744 B of it, per the three-image
table below. The
bulk of task #12's own increase was `sequential-storage`'s map (its item
iteration, page-state machine, CRC and auto-repair paths all instantiate against
one concrete flash type) and `DeviceConfig::serialize`, which is the *write*
half of the serde pair whose read half was already the image's largest function.
Two single items still account for most of the total and neither costs any
RAM:
**232,803 B is the CYW43's own firmware** (`43439A0.bin` 231,077 + CLM 984 +
board NVRAM 742) and **54,528 B is the embedded settings SPA**, both
`include_bytes!` into `.rodata`. Together that is 287 KB that every OTA image
carries and every OTA transfer moves, which is worth knowing before Phase 4
sizes its download budget.

The largest single *function* in the image is 35,582 B: the visitor
`serde_derive` generates for `ConfigPatch::deserialize`. That is the price of
parsing `PUT /api/config` into bounded types with no allocator, and it scales
with the number of config keys — worth a glance whenever the configuration
grows a section.

### What the fifth sport cost in flash (NHL.md §5)

Measured 2026-10-15 as a clean before/after: `aca047f`, the commit before
hockey's model and screens (d60e4c3), against dda7ed0, built the same way with
the same `SCOREBOARD_FW_VERSION`. Nothing else between the two touches firmware
code (6fc4e08 and dda7ed0 change tests only).

| Section | Before | After | Δ |
|---|---:|---:|---:|
| `.text` | 751,856 | 780,128 | +28,272 |
| `.rodata` | 376,748 | 378,112 | +1,364 |
| `.data` | 11,244 | 12,444 | +1,200 |
| Raw image | 1,140,156 | 1,170,988 | **+30,832** |

By symbol (the per-crate sums land within 1.2 KB of the section delta):
`scoreboard-render` +14.9 KB, the hockey screens, 11.3 KB of it inlined into
`frame::render`; the decode-and-commit path, about 13 KB, split between
`scoreboard-model` (+4.7 KB, `WireFeed::detail` +3.0 KB of it) and the
poller's task body it inlines into (+6.8 KB); `heapless` +1.1 KB of new
string-capacity instantiations. `.rodata` is the rink and the star (955 B,
"The render tables are flash" below) plus constants. `.data` is `CHANNEL`'s
three slots growing 400 B each: it is initialized data, so the snapshot's
growth costs flash as well as RAM (see the `CHANNEL` note below).

§5 estimated 15–25 KB for "the extractor tables + renderer". The device
carries none of the extractor: `scoreboard-espn` runs on the backend, and the
ELF has no `scoreboard_espn` symbol. The 30.8 KB is the model, the screens and
the wire decode, which alone pass the estimate's upper bound. Phase 6.6's
config, menu and poller wiring is not in it yet; the config keys will grow
the `ConfigPatch` visitor above. **401,876 B of headroom** remain before an
image stops fitting the active partition.

Reproduce, from `firmware-rs/app` (`rust-objcopy` is the toolchain sysroot's,
as `tools/build.py` finds it):

```sh
SCOREBOARD_FW_VERSION=measure cargo build --release --locked \
  --no-default-features --features link-boot-integrated
ELF=target/thumbv8m.main-none-eabihf/release/scoreboard-app
rust-objcopy -O binary "$ELF" fw.bin && wc -c fw.bin
arm-none-eabi-size -A "$ELF"
```

### What the court screens cost in flash (NBA.md §5)

Measured 2026-11-08 between the two stable releases: `cfd4e88`
(2026.11.08-cfd4e88, the last image before the NBA work) and `10dcb11`
(2026.11.08-10dcb11, every NBA phase landed), both built by `publish-fw`
from a clean checkout with a version string of the same length.

| Section | Before | After | Δ |
|---|---:|---:|---:|
| `.text` | 771,456 | 788,624 | +17,168 |
| `.rodata` | 378,436 | 379,000 | +564 |
| `.data` | 12,356 | 14,276 | +1,920 |
| Raw image | 1,162,556 | 1,182,204 | **+19,648** |

Inside §5's 15–25 KB estimate, and 11 KB under hockey's 30.8 KB: the court
is code, not art (`.rodata` grew 564 B against the rink's 955 B of sprite),
and the wire's `ext=2` decode is one module's blocks rather than a new
sport's three layouts. `.data` is `CHANNEL`'s three slots growing 640 B
each. The image is 75 % of the active partition; **390 KB of headroom**
remain. The two ELFs are the release worktree builds; reproduce as the
hockey section above says.

### What the RGB888 surface cost in flash (BACKLOG 115)

Measured 2026-11-08 as a clean before/after: 2a34275 against the RGB888
change on top of it, both built boot-integrated with
`SCOREBOARD_FW_VERSION=measure`.

| Section | Before | After | Δ |
|---|---:|---:|---:|
| `.text` | 788,624 | 787,320 | −1,304 |
| `.rodata` | 378,376 | 378,632 | +256 |
| `.data` | 14,276 | 14,156 | −120 |
| Raw image | 1,181,580 | 1,180,404 | **−1,176** |

Smaller, not larger. The RGB565 pack and its table builder are gone, the
RGB888 pack's loop is shorter (438 B against 562, which is also the `.data`
delta), and the per-pixel 565 packing at every colour site went with
`rgb565()`. `.rodata` is the sprite palettes widening to eight-bit colours
(+318 B, "The render tables are flash" below).

### What retiring the Aseprite pipeline cost in flash (BACKLOG 116)

Measured 2026-11-08 as a clean before/after: 697485c with the procedural
modules present but unread (so linked out), against the same code drawing
every screen from them, both built boot-integrated with
`SCOREBOARD_FW_VERSION=measure`.

| Section | Before | After | Δ |
|---|---:|---:|---:|
| `.text` | 787,312 | 788,040 | +728 |
| `.rodata` | 378,628 | 377,252 | −1,376 |
| `.data` | 14,156 | 14,156 | 0 |
| `.bss` | 295,944 | 295,944 | 0 |
| Image (`size -B` text) | 1,180,392 | 1,179,744 | **−648** |

Smaller, and no RAM moved. `.rodata` lost the eight sprites that became code
(the rink alone was 994 B of pixels and palette) and kept the four hand-drawn
ones at 1,468 B ("The render tables are flash" below). `.text` gained the
drawing code net of the blit sites and palette edits it replaced: the rink is
`Rink::draw` 518 B, `draw_lines` 886 B and one out-of-line fill 20 B, the
star 996 B, the inning arrows 354 B, while `toast::overlay` shrank 938 B
without the spinner's palette inversion. The drawing keeps scalars on the
stack and no arrays; the spinner's per-dot colour is a closure over four
words, so core 1's stack (BACKLOG 109) takes nothing new that a blit's
locals did not.

The first wiring measured **+4,040 B**, the rink 5,952 B of it: LTO saw the
strip's constant size, unrolled the per-pixel row loops and inlined the
canvas's clipped fill at about a hundred sites. Restating the rink as spans
made it worse (14 KB, each span inlining a multi-row fill); spans through
a single `#[inline(never)]` fill is what brought it to 1,424 B. The star,
tried the same way, came out 48 B larger, so it inlines as before.

On the host the procedural screens render faster than the blits they
replaced: `frame::render` alone over the golden-frame corpus's fixtures,
release build on x86-64, the best of 7 runs of 4,000 frames, the better of two
interleaved before/after sessions. No device numbers yet (no board on hand);
the frame probe should take them at the next bench session.

| Screen | Blit (µs) | Code (µs) |
|---|---:|---:|
| Hockey live, even strength | 9.42 | 8.23 |
| Hockey live, power play (glow and the lines-only pass) | 9.36 | 8.01 |
| Hockey shootout (the rink in three bands) | 7.23 | 5.20 |
| Hockey final (six stars) | 6.82 | 6.39 |
| MLB live (diamond, bases, inning arrow, count dots) | 8.25 | 7.73 |
| Lock toast | 8.94 | 8.23 |
| Spinner toast | 9.96 | 8.26 |
| Football live, still a blit — the run-to-run floor | 7.68 | 7.36 |

### What NCAA basketball cost in flash (NCAAB.md §5)

Measured 2026-11-10 as a clean before/after: 915f594 (stable
2026.11.09-915f594) against 0bc240e (B0–B8 landed, the arena court and the
college golden frames), both built boot-integrated with
`SCOREBOARD_FW_VERSION=measure` from detached worktrees.

| Section | Before | After | Δ |
|---|---:|---:|---:|
| `.text` | 785,504 | 788,816 | +3,312 |
| `.rodata` | 378,020 | 380,836 | +2,816 |
| `.data` | 13,892 | 14,140 | +248 |
| `.bss` | 295,848 | 296,488 | +640 |
| Raw image | 1,177,724 | 1,184,100 | **+6,376** |

The arena court drew smaller than the flat one it replaced:
`frame::render`, which inlines the screens, fell 2,918 B, because the
lines, keys, oval and hoops are runs filled by one loop rather than
projected and staircased per frame. The marks' `Camera::origin` is 456 B,
and the tables are 601 three-byte runs (the floor, both hoops and their
knockout, and each rule book's lines, keys and caption floor), ≈ 1.8 KB of
the `.rodata` growth. The rest is elsewhere: the config's `basketball`
list through serde's visitors (+2.3 KB across `DeviceConfig` and
`ConfigPatch`), the app's `main` (+1.7 KB, the tenth source and the longer
key inlined), the model's rules, periods table and OT column, and the
rebuilt `index.html.gz` (+123 B). `.bss` is the poller arena's +640 B (the 40-byte key and
the tenth source, as measured above). The image is 75.3 % of the 1.5 MiB
active partition; **380 KB of headroom** remain.

### What the hardware description cost in flash (SPEC §4.1)

Measured as a before/after in one tree: cb7e17b (the knob, and the
description's pure crate and backend) against the same tree with the device
side in, both built boot-integrated, `--locked`, as version `dev`. The
"after" column was re-taken on 2026-12-22, with the five fixes a review asked
for in; they added 736 B to the image and nothing to RAM.

| Section | Before | After | Δ |
|---|---:|---:|---:|
| `.text` | 807,056 | 892,584 | +85,528 |
| `.rodata` | 379,628 | 384,888 | +5,260 |
| `.data` | 14,164 | 14,256 | +92 |
| `.bss` | 296,628 | 297,156 | +528 |
| Raw image | 1,201,156 | 1,292,024 | **+90,868** |

**Most of it is not pins.** By symbol, from `arm-none-eabi-nm -S` on both,
as first measured on 2026-12-21 at 1,291,288 B:

- **Reading a description, about 19 KB.** `Description::from_json` alone is
  13,588 B: the strict reader (every key required, none unknown, a `"type"`
  read in any position) as serde's derive expands it, run twice, once for
  the version and once for the rest. With it come `validate` (1,350 B), the
  stored form's writer (1,616 B) and the words of every refusal. This is
  SPEC §7.3's note about `ConfigPatch` again: serde deserialization is the
  flash cost.
- **Acting on one, about 23 KB** (`hardware.rs`). `Sync::start` is 11,038 B
  with what it inlines: the checks, both I2C controllers' pin-pair tables
  (1,560 and 1,616 B when measured out of line, so the forty-two pairings a
  controller has on the header cost about 37 B each) and the panel driver's
  constructor, which `main` used to hold. `Sync::answered` is 5,204 B with
  `reconcile` inside it; the rest is proving, publishing and saying why.
- **The unit's own API, about 13 KB.** `Dispatch` grew 8,796 B for three
  routes and a bench one, each with picoserve's method router and request
  handler beneath it; the pin report's handler is 1,406 B.
- **Pins by number, about 3 KB** (`pins.rs`), after one measured fix:
  `Header::holds` and `Header::surrender` are twenty-six-arm tables asked of
  every pin a description names, and inlined at each asking they were
  6,296 B more than called. They are `#[inline(never)]`.
- **The rest, about 32 KB.** In pieces of a few kilobytes: `main` (+4.5 KB),
  serde's glue for the new response bodies (+3.7 KB), a second I2C
  controller's copy of the sensor's driver (+3.8 KB), the poll loop's new
  phase (+2.9 KB), the controls taking pins by number (+2.0 KB), two storage
  records (+1.6 KB), the trial's decision and its breadcrumb (+1.3 KB). And
  about 12 KB across smaller symbols and constant data that was not taken
  apart.

`.bss` and `.data` are the 620 B of RAM the table above accounts for. The
image is **82.1 % of the 1.5 MiB active partition; 274 KB of headroom
remain**, down from 363 KB. The `diag` build is 1,329,400 B, 84.5 %.

### What the list of games cost in flash (2026-12-22)

| Raw image, boot-integrated | Bytes | Δ |
|---|---:|---:|
| c9a227f, before it (bench) | 1,294,552 | |
| 277554e: rows, the screen, what the list does, the savings (bench) | 1,321,788 | +27,236 |
| Wired into the loop (bench) | 1,337,644 | +15,856 |
| The same, published | 1,339,452 | +1,808 |
| 53b30bf, after the cutover to list version 3 (published settings) | 1,338,656 | -796 |
| `quiet_refresh_seconds` a setting, 2026-12-23 (published settings) | 1,341,984 | +3,328 |

The last two were built from clean copies of the tree with the published debug
buffer, not by `publish-fw`. The setting costs 8 B of static RAM, 314,744 B in
all, and what its 3.3 KB of flash are was not looked into: 314 B is the
settings page.

The wiring's 15.9 KB is mostly code that was there to be linked and that
nothing had called: until the loop showed the list, the linker dropped it. By
symbol, `Board::publish` with `Course::show_list` in it is 2,284 B, and
`browse::publish`, which writes the six rows, 1,856 B. The screen's own share,
22,752 B measured when it landed, **has not been taken apart by symbol**.
The published build's 1,808 B over the bench one were not looked into either.

The image is **85.3 % of the 1.5 MiB active partition; 225 KB of
headroom remain**, down from 272 KB. The `diag` build is 1,380,092 B, 87.7 %.

### Correction to SPEC §4 — the handoff needs three buffers, not two

SPEC §4 specifies `static SNAPSHOTS: [ScoreboardSnapshot; 2]`: core 0 fills the
inactive buffer and publishes by storing its index. That is one buffer short of
correct. Core 1 latches an index at the top of a frame and reads from it for the
whole 50 ms frame, so the buffer it latched is still live *after* core 0 has
published a newer one — and core 0's next publish targets exactly that buffer.
Two publishes inside one frame is not a corner case: every live commit is
followed immediately by the play-flash commit, microseconds later.

Three slots is provably sufficient for one writer and one reader — one
published, one possibly latched, the writer takes the third. That is what the
MicroPython `TripleBufferedState` does (with a lock around the index
bookkeeping); `scoreboard-model`'s `SnapshotChannel` reaches the same guarantee
with one atomic swap per side and no lock, so core 0 never waits on core 1.

The cost is one extra 2,848 B slot over the spec's shape. The `Store` line is a
fourth copy: core 0 keeps the authoritative snapshot and publishes clones of it.
Folding those together — mutating the publisher's back buffer in place and
carrying forward from the just-published slot — would recover 2,848 B at the
price of making the whole state machine borrow the channel. If RAM ever gets
tight, that is the lever. **RAM has since got tight** — 36.6 % headroom, under
the ≥ 40 % target — so this is now a live option rather than a note, and it is
the cheapest 2,848 B in the file. It is still coupling the whole state machine
to the channel, so it should be taken deliberately and not as a reflex.

### Thirty-two crest slots, and what the last twenty-four bought

The pool was `display.py`'s `LogoPool(size=8)` — two crests per game, so eight
covered the game on screen, the one before it, and two more. That is enough to
rotate without thrashing and **not enough to ever stop fetching**. A full MLB
day is 15 games and 30 teams: an eight-slot pool evicts a crest it will want
again one lap later, every lap, for the whole evening.

| Slate | Teams | 8 slots | 32 slots |
|---|---:|---|---|
| Full MLB day | 30 | evicts every lap, forever | converges after one lap, 2 spare |
| NFL Sunday | 32 | evicts every lap, forever | converges after one lap, exact fit |
| College-football Saturday (~70 games) | ~140 | thrashes | fills once, then stops trying |

Thirty-two costs **27,648 B** of core-1 RAM (24 × 1,152) and 2,184 B in the
poller's arena for the directory that indexes it, and it is the single largest
deliberate spend in this file after the framebuffers. What it buys is a
property rather than a speedup: **after one lap of a normal slate the board
fetches no logos at all**, so a rotation, a skip, a league-skip and a mashed
button all paint immediately, and the `logo: evicting slot` line — which is the
only direct evidence a pool is too small — goes quiet for the evening. That line
staying quiet across a real MLB night is the acceptance test for this number.

The idle warmer (`poller::warm_crests`) is what reaches the property without
waiting for the rotation to walk the whole slate, and it is deliberately unable
to make this worse: it fills **free slots only** and never evicts, so on the
college-football row above it fills the pool once and then goes silent instead
of two fetchers taking turns evicting each other's work. Its own memory is a
record of eight crests that keep failing, inside the poller arena line.

**The steady state is zero traffic, not just zero logo traffic.** A crest is
keyed by `{league key}/{abbreviation}`, and the games list names both teams of
every game that has a row, so the warmer knows what a game needs from a list
the board has already fetched. A game without a row is not warmed: its crests
are fetched when the board first reaches it. (Until 2026-12-22 it fetched a
game's whole detail to learn its two teams, once per game, and kept an index of
sixteen of them.)

| | Requests per idle window |
|---|---|
| Cold slate, rows in the list | ≤ 6, all of them crests |
| Converged, or no rows in the list | 0 |
| Pool full (slate larger than 32 crests) | 0 |

Six is a *convergence* number, not a latency one — the warmer asks the board
between every fetch, so a press waits for one 1.1 KB logo whatever the budget
is. At six a 15-game MLB slate (30 crests) is warm in two to three minutes
from boot, inside the first sitting. The warmer also stops when the next tick
is due, so it cannot push the next poll late however short
`poll_interval_seconds` is set, nor the idle list by more than the crest that
is out.

The 40 % floor is what bounds this. When the pool grew, thirty-two slots left
44.8 % headroom and sixty-four would have cost another 36,864 B and landed at
37.9 %, under the target — so this was the last doubling that fits, and it is
worth writing down that it was checked rather than assumed.

**Drill day then spent the margin somewhere else.** The four-connection HTTP
pool put the whole budget at 36.6 %, so the floor this section was checked
against no longer holds and the pool is now the largest single reversible item
in the file: dropping back to sixteen slots returns 18,432 B and puts the budget
back over 40 %. That is a real trade, and the table above is what prices it: a
full MLB day is 30 teams and an NFL Sunday is 32, so sixteen slots evict every
lap on both — which is exactly the property the last twenty-four slots were
bought to remove. It is written here so that whoever needs
RAM next finds the price already worked out instead of re-deriving it.

### The crest pool's split across the cores is not the cheap arrangement, because the cheap one is undefined behaviour

`display.py`'s `LogoPool` was one pool of buffers: Core 0 filled them, Core 1
drew from them, and evicting a slot the displayed state referenced tore a crest
for a frame. In Python that is a cosmetic race. In Rust a `&[LogoSlot]` handed
to a renderer *asserts* those bytes do not change while the borrow lives, so the
same arrangement is not a race but undefined behaviour, and no amount of care on
core 0 makes it sound while core 0 can write them.

Three ways out, priced at the pool's 32 slots:

| | Bytes | |
|---|---:|---|
| Crest bytes in the snapshot | 18,432 | Four more copies (three channel slots + the `Store`) at 2,304 B each, plus 2,304 B copied on **every publish**. Does not scale with the pool at all — it holds the *current* game's two crests — but it makes every publish 2,304 B more expensive and caches nothing, so a rotation re-fetches both crests every time. The `SnapshotChannel` docs reject it for exactly this reason. |
| One shared pool, `UnsafeCell` per slot | 36,864 | Cheapest, and it does not work: forming the `&[LogoSlot]` the renderer wants covers a cell core 0 may be writing, whatever the eviction rule says. |
| **Pixels on core 1, directory on core 0** | **39,201** | `CRESTS` 36,865 B, owned outright by the render loop, plus a 2,336 B channel. Core 0 keeps keys and LRU only. |

The third is what is built. It costs 2,337 B over the unsound option — a
*constant*, not a per-slot cost, which is why growing the pool to 32 did not
widen the gap — and one 1,152 B copy per crest *fetched*, on a path that runs
once per team per boot. In exchange the renderer's borrow is exclusive, which is
the only way it is sound at all.

It also closed the tear on purpose rather than by luck: eviction never chooses a
slot the published snapshot references, so the pixels behind a handle core 1 is
drawing cannot be replaced. **That rule did not have to change for 32 slots.**
It is stated over the two slots the published snapshot names, not over the pool,
so a bigger pool only widens the gap between the held slots and the eviction
candidates — and the idle warmer, the one new writer, does not evict at all.

### The receive buffer is 4,096 B, and `api_client.py` derived it from the wrong body

The constant is MicroPython's and it is right; the comment justifying it
(`api_client.py:22-27`) is not. It sizes 4 KB as "~3.5× the largest body (a
1,152 B logo)". The largest body is a **games list**, and it is the only one
that scales with anything:

| | Bytes |
|---|---:|
| List body at the wire format's ceiling: `2 + 255 × (2 + 9)` | 2,807 |
| Response header block, measured against the deployed backend | 386 |
| Worst case | 3,193 |
| Buffer | 4,096 |
| Spare | 903 |

255 is the format's own limit (the count is a `u8`); 9 is the game-id length
across every corpus fixture, asserted in `scoreboard-model::poll`'s tests so a
backend that changed it fails a host test rather than a device. The header block
counts because reqwless parses headers and body in the *same* caller-owned
buffer, so the peak is their sum.

One buffer, not two: a list refresh and a detail poll never overlap, so the list
gets all 4,096 B, and the detail phase — which is the only time a decoded game
and a crest are alive at once — splits it 2,048/2,048 with `split_at_mut`. The
2,048 B detail half holds a corpus maximum of 221 B, a computed worst case near
800 B, and the headers. The maximum was 148 B (a soccer final) until hockey: a
live NHL game carries its goals, so the corpus runs 60–221 B live (`empty_net`,
seven goals, is the largest), 89–101 B pregame and 57–110 B final. Hockey's own
worst case — sixteen goals and a 255-byte play line — is about 460 B (NHL.md
§5), under soccer's 800 B. Overflow is loud: reqwless answers `BufferTooSmall`
and the panel shows `Network error / response too large`.

### The render tables are flash, and that is checked rather than assumed

SPEC §11 budgeted "Glyph/font tables: 0 RAM — `&'static` in flash". True, but a
`static` only lands in `.rodata` while nothing can write to it, and a single
`static mut` or a `Cell` in a palette would move kilobytes into `.bss` without a
compiler complaint. `scoreboard-render` forbids `unsafe`, mutates no static at
all (the mutation-contract table in its crate docs says why), and the result is
visible in the symbol table:

| Table | Bytes | Section |
|---|---:|---|
| `unscii_16` heap + index | 3,888 | `.rodata` |
| `unscii_8` heap + index | 2,360 | `.rodata` |
| `spleen_5x8` heap + index | 1,410 | `.rodata` |
| The three font descriptors | 60 | `.rodata` |
| 4 hand-drawn sprites, `art/*.png` (pixels + palettes) | 1,468 | `.rodata` |
| **Total** | **9,186** | **flash, 0 B RAM** |

Re-measured 2026-11-08 for BACKLOG 116: eight of the twelve sprites became
code (see "What retiring the Aseprite pipeline cost in flash" above), and the
four left are compiled from PNGs, all at 4 bpp — the field, the football and
its field byte for byte what they were, the base marker 5 B larger for
leaving 2 bpp. The table read 10,811 B with twelve sprites at 3,093 B.
Re-measured 2026-11-08 for BACKLOG 115: the palettes went from RGB565 `u16`
entries to the art's eight-bit colours as `Option<Rgb888>` (8 B an entry, `None`
being the see-through index), 106 → 424 B across the twelve sprites; nothing
else moved. Re-measured 2026-10-15 for NHL.md §5. Hockey's two sprites are 955 B of it:
the rink, a 124×15 four-bit sheet with an 8-color palette (930 + 16 B), and
the 5×5 star (5 + 4 B). That is inside §5's "< 1 KB", and it is the whole
difference from the 9,538 B this table read before. The descriptors were
counted in the sprite row until now; the total is the same either way.

The rectangles the art needs — the 24 Aseprite slices until BACKLOG 116, the
geometry tables' fields since — cost nothing at all: they are `const`
rectangles, folded into the code that reads them.

Reproduce (needs `binutils-arm-none-eabi`):

```sh
cargo build -p scoreboard-render --release --target thumbv8m.main-none-eabihf
RLIB=target/thumbv8m.main-none-eabihf/release/libscoreboard_render.rlib
# Every generated table, by section. All 'R' (read-only) is the claim.
arm-none-eabi-nm -S -td "$RLIB" | grep scoreboard_render9generated
# Writable statics from this crate. Zero is the claim.
arm-none-eabi-nm -S -td "$RLIB" | awk '$3 ~ /^[bBdD]$/' | grep scoreboard_render
```

The QR encoder is the crate's only sizeable working memory and it is **stack**,
not static: two 211 B buffers live inside `QrBitmap::encode` for the duration of
one call. The 343 B bitmap it fills is a field of the app's `PreparedView`,
which lands wherever the render loop's locals do — a core-1 stack line, not a
static.

### Correction to SPEC §11

The spec's framebuffer line read "~48 KB · 64×32×8 planes ×2 buffers". Both
halves were wrong: the shipping panel is 128×64, not 64×32, and ~48 KB did not
follow from the 64×32 geometry it cited either (that pairing works out to
16 KiB). The measured figure for the real panel is 65,536 B of bitplane buffers
— four times what the seed's own stated geometry implies, and the largest single
item in the budget.

### Correction to SPEC §11 — the core-1 loop state is arena, not stack

SPEC §11 budgets a "Core-1 stack, 8 KB, render loop only" and says nothing about
where the loop's own state lives. On embassy it is not the stack: a task's
future is a `static` in the task's pool, so `LoopState` — the frame rail, the
`PreparedView` with its 343 B QR bitmap, the skip memo, the frame probe — plus
the `Hub75Display` and the channel reader all sit in a 1,392 B arena that
`arm-none-eabi-nm` reports as `render_loop::POOL`.

That is why 8 KB of stack turns out to be generous: with the cross-frame state
elsewhere, the stack only carries renderer call frames and the one deep
transient, `QrBitmap::encode`'s two 211 B Reed-Solomon buffers. Measured
high-water is **2,480 B**, stable to within 4 B across every scenario.

**The QR gap is now closed.** That figure was recorded with a caveat: the setup
screen is the only caller of `QrBitmap::encode` and it was not in the probe's
rotation. Phase 3's networking put it there — an un-provisioned device boots
straight into it — and the setup screen measures **2,476 B**, four bytes *under*
the deepest demo scenario. The QR encoder is not the deepest frame after all;
the live game screens are. The 8 KB stays as sized regardless.

---

## Core 1: measured frame times

**The Phase 3 acceptance measurement.** `scoreboard-render` dropped
MicroPython's strip pre-rendering on the thesis that a compiled glyph blit is
cheap enough to do inline every frame. On silicon (Pico 2 W, 150 MHz, release
profile, `firmware-rs/app`'s frame probe, 100 frames per scenario), it is:

| Scenario | frame mean | frame max | render mean | render max | rebuild |
|---|---:|---:|---:|---:|---:|
| Idle — static screen, every frame skipped | 0.07 ms | 5.92 ms | 0.48 ms | 0.48 ms | 15 µs |
| Startup — static screen, 6 commits in 5 s | 0.39 ms | 6.36 ms | 0.79 ms | 0.89 ms | 14 µs |
| **Final line score, three rows scrolling** | 6.46 ms | 6.84 ms | 1.17 ms | 1.31 ms | 15 µs |
| Final + sticky spinner toast (full-frame dim) | 6.81 ms | 7.30 ms | 1.51 ms | 1.81 ms | 15 µs |
| Menu — 5 rows, marquee every frame | 6.85 ms | 7.19 ms | 1.57 ms | 1.69 ms | 14 µs |
| **MLB live + 255-byte play flash scrolling** | 6.90 ms | 7.41 ms | 1.59 ms | 1.96 ms | 116 µs |

**Worst frame measured: 7.41 ms of the 50 ms budget — 15 %.** Zero overruns in
any scenario; core 1 held 20 FPS exactly (200 ticks per 10 s window) through a
5-minute soak, 58 consecutive scenario reports.

> **These numbers were taken at 20 FPS and are still the frame costs.** Task
> #17 moved the loop to 60 FPS, which changes the budget and therefore the duty,
> not the cost of drawing a frame — nothing in the render path or the packer
> depends on how often it is called. Against the 16.67 ms budget the same 7.41
> ms worst frame is **44 %**, with 9.26 ms of margin, and the busiest scenario's
> mean of 6.90 ms is a **41 % duty** on core 1 where it was 14 %. The one
> measured number the change invalidated was the gamma hook, and that was fixed
> rather than re-measured — see below. The frame probe now reports every 1,800
> ticks (still 30 s) and the liveness line reads 600 ticks per 10 s.
>
> **Then task #20 rebuilt the pack and the duty question went away**: `show`
> measures 2,241 µs where this table's frames were paying 5,250, so the busiest
> scenario's ~41 % duty is ~20 % (BACKLOG 63, closed on device 2026-08-09, zero
> overruns across 14,400+ drawn frames at 60 FPS). **A full scenario-by-scenario
> re-take at 60 FPS has still not been done** — drill day spent its bench time on
> the OTA path, and the numbers it did produce are in the "Drill day" section
> below. What exists is the pack measurement and the overrun count, which is
> what the acceptance question actually turned on.

The thesis holds by a wide margin. The two cases MicroPython could not draw
inline are the two in bold: three line-score rows measured ~41 ms there and
**1.17 ms** here; a long play line measured over 50 ms there and **1.96 ms**
here (worst case, at the wire format's 255-byte ceiling). The strip pool, its
capacity invariants and its per-glyph fallback bought about 35× of something
this port does not need.

The `frame max` column for the two static scenarios is not a slow frame — it is
the one frame in a hundred that actually drew, sitting next to ninety-nine that
skipped. Read the `render` columns for what drawing costs.

### Re-measured with the network stack up

The numbers above were taken with core 0 running three placeholder tasks. The
question Phase 3's networking has to answer is whether core 0's real load —
cyw43's SPI runner, smoltcp's poll loop, DHCP, a TCP connection to the backend
— starves core 1's executor. It does not:

| Scenario | frame mean | frame max | render max | Δ frame max |
|---|---:|---:|---:|---:|
| Idle | 0.08 ms | 5.56 ms | 0.53 ms | −0.36 ms |
| Startup | 0.39 ms | 6.03 ms | 0.93 ms | −0.33 ms |
| Final line score | 6.35 ms | 6.72 ms | 1.48 ms | −0.12 ms |
| Final + spinner toast | 6.68 ms | 7.20 ms | 2.18 ms | −0.10 ms |
| Menu | 6.70 ms | 7.18 ms | 1.73 ms | −0.01 ms |
| MLB live + 255-byte play flash | 6.72 ms | 7.15 ms | 1.98 ms | −0.26 ms |

Every window reported exactly **200 ticks per 10 s — 20.0 FPS — with zero
overruns**, across the station bench run, the AP-fallback run, and the
un-provisioned run. (At 60 FPS the same line reads 600 ticks per 10 s; the
question this section answers — whether core 0's real load starves core 1's
executor — is one the higher rate asks three times as often, so it is on the
drill-day list.) The deltas are all *negative* and all within the build noise
the section below warns about (flash placement moves the XIP cache under
hub75's packing loop); the honest reading is not "networking made rendering
faster" but "networking costs core 1 nothing that this instrument can see".

That is the expected result rather than a lucky one. The two cores share no
lock, no allocator and no data path except the snapshot channel's single atomic
swap and the brightness atomic; the network lives entirely on core 0's
executor, and core 1's frame is dominated (~76 %) by `show`, which is DMA setup
and a pure-CPU repack that touches neither.

### Where a frame actually goes

`show` — `load_rgb565` + `flip`, repacking 8,192 RGB565 pixels into eight BCM
bitplanes — costs **5.25 ms** and is flat across every scenario, because it does
not depend on what was drawn. That is **~76 % of a drawn frame**, and it is
`crates/hub75`, not the render path. Two consequences:

- The render budget question is settled and needs no further work. If frame time
  ever has to come down, the driver's packer is where the time is, not the
  glyphs (BACKLOG item 63). 7.41 ms against 50 ms was not a problem to solve;
  what made it one was 60 FPS, which left the pack unchanged at 5.25 ms per
  drawn frame but ran it three times as often — **31 % of core 1's wall time**
  on a screen that draws every frame, against 10 % before. **That is what task
  #20 then fixed**: the pack measures 2,241 µs today and the duty is ~20 %, so
  this bullet's advice was taken and the item is closed. The glyph path was
  never the place to look, and still is not.
- A *skipped* frame costs 0.07 ms, two orders of magnitude less than a drawn
  one. The static-screen skip is worth every line it costs.

> **Pack rebuilt by task #20 and measured on device — BACKLOG 63, closed
> 2026-08-09.** The repack now goes through fused gamma+bitspread tables
> (`hub75::packing::FusedTables` — 1 KiB in the driver, rebuilt by `set_gamma`
> itself) and the loop runs from RAM instead of XIP; BACKLOG 63 carries the
> design record and the declined alternatives. thumbv8m codegen went from ~165
> instructions per pixel pair to 78, and the projection of ~2.1–2.6 ms landed:
> **`show` mean 2,241 µs against 5,250, a 2.34× speedup**, stable across eight
> 30 s windows, worst lap 2,257 µs, **zero overruns in 14,400+ drawn frames at
> 60 FPS**. Core 1's duty on a screen that draws every frame went from ~44 % to
> **~20 %**. The predicted RAM deltas were right too, and are now in the table
> above: `render_loop::POOL` 1,384 → 3,448 B and 562 B of `.data` for the
> RAM-resident loop.
>
> **So every 5.25 ms-derived number below is superseded**, and the tables have
> deliberately not been rewritten around 2.241 ms: they are the measurement that
> justified the rebuild, and re-deriving them by arithmetic would turn measured
> rows into computed ones. What changed is the conclusion, not the history —
> `show` is no longer ~76 % of a drawn frame, and the headroom question the
> 60 FPS move opened is closed with ~13 ms of margin per frame.

> **BACKLOG 115 (2026-11-08) changed both halves of a drawn frame, and neither
> has been measured on device.** `show` is now `load_rgb888`: the RGB565 pack is
> deleted and the RGB888 one, a scalar per-plane pluck until then, has a fused
> table of its own (`hub75::packing::FusedTables`, 1 KiB, interleaved plane
> nibbles). On thumbv8m its loop is **47.5 instructions per pixel pair against
> the RGB565 pack's 78.5** compiled alone (`benches/pack.rs` has the asm
> table), and 51 against 74.5 as linked into the app, so if cycles track
> instructions as they did for task #20 the 2,241 µs `show` should land near
> 1.5 ms; it reads six input bytes a pair where the RGB565 pack read four,
> which is the reason to measure rather than assume. The render side writes
> three bytes a pixel instead of two and the toast's dim walks 6,144 words
> instead of 4,096; on the host the corpus renders **28 % slower on average**
> (5.37 → 6.85 µs a frame), the dimmed frames ~50 % (6.40 → 9.59 µs for
> `toast_lock` at t0), the live screens 10–50 %. Applied to the worst render
> measured on device (2.18 ms, final + spinner toast) that is ~3.3 ms, so a
> drawn frame should cost within about half a millisecond of what it did — a
> render ~1.1 ms slower, a pack ~0.7 ms faster — and stays far inside the
> 16.7 ms budget. The first bench session should take the frame probe's
> numbers.

`rebuild` (the prepared view, on commit frames only) is 14–16 µs for everything
except the 255-byte play line, where measuring 255 glyphs to size the flash
window takes **116 µs** — still a rounding error, and it happens once per
commit, not once per frame.

`brightness` — core 0 moving the atomic, core 1 re-deriving the driver's OE
timing stream — costs **112–138 µs mean, 190 µs worst**, and only on the frames
where the value actually changed (25 of every 100 ticks under the demo's
deliberately brisk sweep; a real light sensor moves far slower). It is not a
per-frame cost and it is not hiding in the render number.

One caution on precision: `show` moved from 5.07 to 5.25 ms across two builds
that differed only by a reordered statement and 120 B of code. Flash placement
moves the XIP cache under the hot packing loop, so treat the third significant
figure as build noise and compare orders of magnitude, not percentages.

Reproduce: flash `firmware-rs/app` and capture a full 30 s scenario cycle —

```sh
cd firmware-rs/app
cargo build --release --locked --target thumbv8m.main-none-eabihf
probe-rs download --chip RP235x target/thumbv8m.main-none-eabihf/release/scoreboard-app
timeout 80 probe-rs run --chip RP235x target/thumbv8m.main-none-eabihf/release/scoreboard-app > session.log 2>&1
```

The demo task that drove those scenarios was scaffolding for this measurement
and left with the real poller, as planned — `demo::feed::POOL` is gone from the
symbol table below. Re-running the scenario cycle now means driving the real
poller against fixtures, which is why the re-take at 60 FPS is still outstanding.

---

## Measured breakdown — `scoreboard-app`, release, `thumbv8m.main-none-eabihf`

**`link-boot-integrated`, with flip-link, measured 2026-08-17** after the
flat-dispatch router and the picoserve select-fix pin landed (previous
measures: 337,712 B at 108bc85 — the image the production unit runs — and
330,352 B with the flat dispatch alone). **1,091,776 B flash** as a raw
`.bin` (69.4 % of the 1,536 KB active partition), **11,296 B `.data`**,
**289,552 B `.bss`**, **4,096 B `.uninit`** → **304,944 B of RAM statics**
(**42.7 % headroom**), with core-0 stack below them (flip-link keeps
`_stack_start` at the statics' floor).

Three rows were re-measured on 2026-11-08 for BACKLOG 115 and say so —
`FRAME`, `render_loop::POOL` and the pack loop; the rest are 2026-08-17's, and
the headline total for today is the one at the top of this file.

The previous version of this table was the task-#10 snapshot — standalone
profile, two HTTP connections, the demo feed still in it, and no poller, crest
pool, mDNS or OTA path. It is not annotated here because almost every row moved;
what follows replaces it.

| Symbol | Bytes | Owner |
|---|---:|---|
| `http::serve::POOL` | 55,552 | the four HTTP connection tasks. **13,888 B each, of which 8,552 B is buffers** — see the multiplier note below, and its 2026-08-17 addendum for the two cuts that took each task from 22,080 B |
| `hub75::driver::FRAMEBUFFERS` | 65,536 | hub75 — the two BCM bitplane buffers |
| `scoreboard_app::CRESTS` | 36,865 | the 32-slot crest pool, owned outright by core 1 |
| `ringlog::RING` | 28,812 | the deployed log: 200 × 144 B slots. `.bss`, deliberately — see below |
| `scoreboard_app::FRAME` | 24,577 | app — RGB888 drawing surface (24,576 + 1 B `ConstStaticCell` flag); 16,385 B at RGB565, before BACKLOG 115 |
| `poller::run::POOL` | 16,096 | the poll loop's arena: `Slate`, the 4,096 B receive buffer, the crest directory, the warm index (since gone), and a whole tick's futures. 18,688 B on 2026-12-22 |
| `net::CYW43_STATE` | 12,696 | cyw43's ioctl state and its 4-deep packet channel in each direction |
| `http::scratch::SLOTS` | 12,292 | four 3,072 B response buffers and their claim flags, pooled rather than held in handler futures |
| `scoreboard_app::CHANNEL` | 8,552 | the three-slot snapshot handoff. **In `.data`, not `.bss`** — see below |
| `scoreboard_app::CORE1_STACK` | 8,192 | core 1's stack; 3,348 B high-water |
| `net::STACK_RESOURCES` | 5,336 | `StackResources<10>` — smoltcp's `SocketSet` storage |
| `net::cyw43_runner::POOL` | 5,232 | the radio runner's arena — its SPI scratch dominates |
| `defmt_rtt::BUFFER` | 4,096 | defmt ring, `.uninit`. **Dev-only** |
| `display_core1::render_loop::POOL` | 3,016 | core 1's task arena — the loop state, the display, and the driver's 1 KiB fused pack table (3,528 B before BACKLOG 115) |
| `scoreboard_app::STORE` | 2,888 | core 0's authoritative snapshot |
| `net::dhcp_server::serve::POOL` | 2,752 | the DHCP task's two 1 KiB packet scratch buffers and its lease table |
| `logos::UPDATES` | 2,336 | the two-deep channel core 0 ships new crest pixels over |
| `net::api_client::TCP_STATE` | 2,050 | the poller's one connection: 1,536 B receive + 512 B send |
| `net::mdns::serve::POOL` | 1,776 | the mDNS task's arena |
| `net::bringup::POOL` | 1,656 | provisioning's arena: the scan's BSSID table and the credentials |
| `net::mdns::{RX,TX}_BUFFER` | 2,050 | 1,537 + 513 — the mDNS socket's payload buffers |
| `net::captive_dns::serve::POOL` | 1,168 | the DNS task's 512 B query and 528 B response scratch |
| `net::{dhcp_server,captive_dns}::{RX,TX}_BUFFER` | 4,100 | 4 × 1,025 — the four UDP socket payload buffers |
| `config::CONFIG` | 960 | **`.data`** — the running configuration behind one lock |
| `net::…::{RX,TX}_META` | 600 | UDP packet metadata across all three responders |
| `hub75::packing::pack_rgb888` | 438 | **`.data`** — the pack loop itself, copied to RAM so it does not run from XIP (the RGB565 loop it replaced was 562 B) |
| `inputs::run::POOL` + `brightness::auto_brightness::POOL` | 528 | 264 each |
| `.L_MergedGlobals` ×4 | 404 | hub75 driver statics, `net::hosts::HOSTS`, the stack-watermark atomics, embassy/defmt/probe singletons |
| `supervise::watchdog::POOL` | 360 | the feeder |
| `settings::DISPLAY` | 312 | **`.data`** — the live display settings core 1 applies at a frame boundary |
| `embassy_rp::gpio::BANK0_WAKERS` | 240 | embassy-rp |
| `supervise::PREVIOUS` | 228 | the decoded breadcrumb `/api/logs/previous` serves |
| `net::net_runner::POOL` | 136 | smoltcp's driver arena |
| `net::watch_link::POOL` + `supervise::reboot_on_request::POOL` | 136 | |
| `embassy_rp::dma::CHANNEL_WAKERS` | 128 | embassy-rp, for CH0 |
| `supervise::liveness::POOL` | 104 | |
| `net::status::STATUS` | 100 | what provisioning decided, for `/api/status` |
| `embassy_rp::pio::…::WAKERS` | 96 | embassy-rp, for PIO2 |
| `flash::ram_helpers::write_flash_inner` | 68 | **`.data`** — embassy-rp's XIP-disabled programmer, likewise RAM-resident |
| `hub75::driver::TIMING_BUFFER` | 64 | the OE/BCM timing stream |
| `_SEGGER_RTT` + `defmt_rtt::NAME` | 54 | `.data`, RTT control block. Dev-only |
| everything else (wakers, flags, padding) | ~440 | |

**The breadcrumb cell is not in this table and that is the point.** It is 256 B
at `scoreboard_layout::BREADCRUMB_BASE`, above the top of every profile's RAM
region, so no linker allocated it and no stack can reach it. See the caveat at
the end of this file.

### A buffer in a picoserve handler costs its size times the router's depth

The single most surprising number in this table is `http::serve::POOL`: 22,080 B
per connection, of which the actual buffers — 1,536 B TCP receive, 2,920 B TCP
send, 4,096 B request — are 8,552 B. The other 13,528 B is the future, and it is
paid four times over.

picoserve's router is a **type**, not a dispatch table. Each `.route()` produces
`Route<Path, Handler, Fallback>` wrapping the previous router as its fallback,
so nine routes are nine layers of nested generics, and the future for "handle
one request" contains, at every layer, that layer's handler future *and* the
whole fallback chain beneath it. A `heapless::Vec` local to a handler is
therefore instantiated once per layer it appears under.

Measured directly, by building the same code twice:

| Response buffer | Log chunk | `http::serve::POOL` |
|---:|---:|---:|
| 256 B | 256 B | 60,336 B |
| 3,072 B | 2,048 B | 263,088 B |

4,608 B of extra buffer, 202,752 B of extra arena — a **22× multiplier**. Those
two builds were made at two connections, and the multiplier is *per connection*:
at four, the same buffer change costs twice as much arena again. So response
buffers live in
`http::scratch`, a pool of one slot per connection, and a handler's future holds
an eight-byte `Lease`. The pool is the 12,292 B line above; it grows with the
connection count and not when a route is added.

**Before adding a route or a response type, check this number again.** The rule
of thumb: anything larger than a pointer that lives across an `await` inside a
handler should be in the pool, not in the handler.

*Addendum (2026-08-17, BACKLOG 94):* the `-Zprint-type-sizes` walk the item
prescribed named every byte. Each `.route()` wrapper cost a flat 120 B of
future, and the whole "handle one request" future was materialised **three
times per connection** — picoserve's internal `select`/`select_either` were
`async fn`s taking futures by value, and a generator never overlaps its
argument slots with the `pin!`-ed locals they move into. Both cuts are in:
the route chain is one flat `PathRouterService` (`routes.rs::Dispatch`,
−7,360 B), and the select duplication is fixed by named `Select` future
structs on fork `dgrantpete/picoserve` branch `perf/select-by-ref`
(−25,408 B more; the app pins it by rev — drop the patch when an upstream
release carries it. No PR: upstream fixed the same duplication
independently on its development branch, 47be022, unreleased as of
0.19.0 — convergent evidence the diagnosis is right). HTTP behavior was held byte-identical under
a 16-probe matrix against the seated unit through both changes. The 22×
table above still holds for anything a handler keeps across an `await` —
these cuts changed who multiplies, not that multiplication happens.

### The ring log is in `.bss`, and that was not free

`Ring::new()` is 28,812 B of mostly zeros. Two non-zero fields would have put
the whole thing in `.data` — where it costs its size *again* in flash, for an
initializer image that is almost entirely zeros. Both were removed: the
sequence counter tracks the last-used sequence (0 at boot) rather than the next
one (1), and the level filter is stored as `2 - level` so that the default,
`Debug`, is the zero value. `.data` fell from 38,992 B to 10,184 B when they
were, which is 28,808 B of flash and of every OTA transfer.

### A gamma change used to cost 27.5 ms on core 1, and no longer runs there

`PUT /api/config` sends display settings to core 1, which applies them at the
top of a frame. Measured on hardware at 20 FPS, per hook:

| Hook | Cost |
|---|---:|
| gamma (rebuilds the 256-entry LUT, 256 × `libm::pow`) | 27,562 µs |
| data clock + refresh rate + blanking, together | included above |
| render settings only (variants, dividers, scroll speed) | 10 µs |
| boot, every hook at once | 2,017 µs |

27.5 ms was over half a 50 ms frame. It fit — the frame itself is ~7 ms, no
overrun was recorded, and the loop held 20.0 FPS across the whole config
exercise — but it was the largest single thing that happened inside a frame,
and it is why the settings message carries the *set of hooks to run* rather
than just the values: a `PUT` that changes an SSID must not pay it. The boot
figure is lower because the LUT it builds is sRGB, which is a `const` table copy
rather than 256 calls to `pow`.

**The 60 FPS move turned that from a large cost into an impossible one** — 27.5
against a 16.7 ms budget is a guaranteed overrun — so it was fixed rather than
re-measured (BACKLOG 68, task #17). `hub75::gamma::GammaTable` carries the
finished 256 bytes, `DisplayUpdate` is built on core 0 where the request lands,
and core 1's share of a gamma change is a `copy_from_slice`. The row above is
kept because it is the measurement that motivated the change, and because it is
the only number in this file that a frame-rate change invalidated outright.
**Re-measure the gamma hook at drill day**: it should now be indistinguishable
from the render-settings row.

**The flash number is mostly not code.** `.rodata` is 269,660 B, and 232,803 B
of that is the CYW43's firmware, CLM and board NVRAM — `include_bytes!`
(`firmware-rs/app/cyw43-firmware/`). The radio has no flash of its own, so the
host uploads the image over SPI at every boot; there is no way to not carry it.
Phase 4 should note that every OTA image and every OTA transfer includes those
232 KB.

**`CHANNEL` is initialized data, so it costs its 8,552 B twice** — once in RAM
and once in flash, plus a boot-time copy. `ScoreboardSnapshot::new()` sets
`UiColors` to white, so the initializer is not all-zero and the linker cannot
put it in `.bss`. Harmless at 0.5 % of the active partition, and noted here so
the flash number is not a surprise later.

Reproduce (needs `binutils-arm-none-eabi`; CI runs exactly this):

```sh
cd firmware-rs/app
cargo build --release --locked --target thumbv8m.main-none-eabihf
ELF=target/thumbv8m.main-none-eabihf/release/scoreboard-app
arm-none-eabi-size -B -d "$ELF"
arm-none-eabi-nm -C --size-sort -r -S -td "$ELF" | awk '$3 ~ /^[bBdD]$/'
```

---

## Measured breakdown — `hub75-diag`, release, `thumbv8m.main-none-eabihf`

The panel-driver reference point, kept so the hub75 numbers stay comparable
across commits. Links plain (no flip-link), which is why its symbol addresses
are not comparable with the app's.
Re-measured 2026-11-08, after BACKLOG 115's RGB888 surface. **31,908 B flash**
(`.text` + `.rodata` + `.data` + vector/boot blocks), **492 B `.data`**,
**92,776 B `.bss`**, **1,024 B `.uninit`** → **94,292 B of RAM statics**,
leaving 419.9 KiB of its 512 KiB map unspent. It read 32,348 B flash and
86,736 B of RAM on 2026-08-09, after task #20's repack.

| Symbol | Bytes | Owner |
|---|---:|---|
| `hub75::driver::FRAMEBUFFERS` | 65,536 | hub75 — the two BCM bitplane buffers |
| `hub75_diag::FRAME` | 24,577 | app — RGB888 drawing surface (24,576 + 1 B `ConstStaticCell` flag) |
| `hub75_diag::__embassy_main::POOL` | 2,304 | embassy task arena — holds the `Hub75Display`, hence the fused pack table. It was 768 B before task #20 and 2,816 B before BACKLOG 115 dropped the driver's gamma LUT |
| `defmt_rtt::BUFFER` | 1,024 | defmt-rtt ring, `.uninit`. **Dev-only**; not in the deployed budget |
| `embassy_rp::gpio::BANK0_WAKERS` | 240 | embassy-rp |
| `.L_MergedGlobals` | 104 | embassy/defmt singletons and driver flags |
| `hub75::driver::TIMING_BUFFER` | 64 | the OE/BCM timing stream |
| `hub75::packing::pack_rgb888` | 438 | **`.data`** — the RAM-resident pack loop, which is why `.data` is not 56 B (task #20's RGB565 loop was 562 B) |
| `_SEGGER_RTT` + `defmt_rtt::NAME` | 54 | `.data`, RTT control block. Dev-only |
| `embassy_rp::time_driver::DRIVER` + clocks cache + PAC flag | 21 | |

Reproduce (needs `binutils-arm-none-eabi`; CI runs exactly this and echoes it
into the job summary):

```sh
cd firmware-rs/hub75-diag
cargo build --release --locked --target thumbv8m.main-none-eabihf
ELF=target/thumbv8m.main-none-eabihf/release/hub75-diag
arm-none-eabi-size -B -d "$ELF"   # headline text/data/bss
arm-none-eabi-size -A -d "$ELF"   # per-section; ignore .debug_* and its Total
arm-none-eabi-nm -C --size-sort -r -S -td "$ELF" | awk '$3 ~ /^[bBdD]$/'
```

### What a flash write costs the panel — measured

A flash program on the RP2350 runs from RAM with XIP disabled, and embassy-rp
arranges that by parking core 1 through the multicore FIFO. Core 1 executes the
render loop from XIP, so **every config save stops the display**. The question is
only how long, and the frame probe answers it directly.

Measured on the bench unit, `PUT /api/config` with a 942 B document, against
`Mode(final)` reports either side of it:

| | frame mean | frame max | render max | show max | overruns |
|---|---:|---:|---:|---:|---:|
| baseline (600 ticks) | 6,642 µs | 7,259 µs | 1,331 µs | 6,341 µs | 0 |
| baseline (600 ticks) | 6,654 µs | 9,657 µs | 4,130 µs | 7,152 µs | 0 |
| **containing the save** | 6,669 µs | **14,544 µs** | 7,639 µs | 7,022 µs | **0** |

So one save costs the frame it lands in about **5–7 ms**, taking it to 14.5 ms
against the 50 ms budget, and **drops nothing**. The mean does not move, because
one frame in six hundred is not a rate. The hitch shows up in `render` or in
`show` depending on where core 1 happened to be when it was parked, which is why
both maxima rise.

**This is the measurement 60 FPS pressed hardest on, and it is still the one to
re-take first.** 14.5 ms was 29 % of a 50 ms budget and is 87 % of a 16.67 ms
one. It still fits, but the margin was 2.1 ms where every other number in this
file has at least 9 — and the baseline frames either side of the save ranged 7.3
to 9.7 ms, so a save landing on the unluckier of those would cross the deadline.

Task #20's repack has since taken roughly 3 ms out of every drawn frame, which
moves both the baseline and the save frame down by about that much and is the
one thing that would materially change this row. **It has not been re-measured**,
so the 14.5 ms stands as the number of record and the margin should be read as
"wider than 2.1 ms, by an amount nobody has put a probe on".
What that costs is bounded and already handled: the loop counts an overrun,
re-anchors, and carries on one frame late; it does not drop or fast-forward
anything. A config save producing an occasional counted overrun is the expected
behaviour at 60 FPS, not a fault, and the probe's `overrun` column is where it
will show up.

That is an *append*, not an erase. `sequential-storage` only erases when a page
fills and the region wraps: at ~942 B per save into 4 KB pages across a 980 KB
region, the first erase is about a thousand saves away. An erase is roughly
30 ms per sector — under a 50 ms frame and comfortably over a 16.67 ms one, so
at 60 FPS it is about two frames of visible hitch rather than a long frame. It
is not on the normal path, and the one place it *is* deliberate — a storage
region that does not read as a map at all, erased once and only ever once — runs
at boot before core 1 starts, where parking core 1 is a no-op and the cost is
zero frames.

The same reasoning is why every boot-time flash read happens before
`spawn_core1`.

---

## Phase 4: the three images, and the RAM the OTA path did not cost

Measured 2026-08-08, `--release`, `thumbv8m.main-none-eabihf`, raw `.bin` via
`rust-objcopy -O binary` (what actually occupies flash, not the ELF).

| Image | Bytes | Of its partition | Notes |
|---|---:|---:|---|
| `scoreboard-boot` | 14,208 | 43.4% of 32 KB | `opt-level = "s"`, defmt + `embassy_boot=trace`. The spike's was 12.2 KB; the difference is logging kept on purpose — those trace lines are the only direct evidence of what a given boot decided, and drill day reads them. |
| `scoreboard-app`, `link-boot-integrated` | 1,088,880 | 69.1% of 1536 KB | What `publish-fw` ships. **1,096,104 B / 69.7 % as of 108bc85** — the four-connection change added 7,224 B of code. **1,170,988 B / 74.4 % at dda7ed0** (2026-10-15), hockey 30,832 B of it. |
| `scoreboard-app`, `link-standalone` | 1,015,136 | — | The bench image. Not re-measured since. |

**The boot-integrated image is 73,744 B larger**, and all of it is the OTA
path: `ed25519-dalek` + `curve25519-dalek`, `sha2`, and `embassy-boot`. That is
the price of the device being able to refuse an image, and it is paid only by
the profile that can install one.

**476,760 B of headroom** before an image stops fitting the active partition
(401,876 B at dda7ed0, 2026-10-15).
Worth watching rather than worrying about: the DFU partition is one erase page
larger than active by construction, so the ceiling is a single number and the
const asserts in `firmware-rs/layout` fail the build rather than the swap.

### The download costs zero RAM, which was not a given

SPEC §11's table budgeted an OTA chunk buffer and hedged it as "unioned where
phases can't overlap (OTA vs. poll)". The union turned out to be exact. Because
an update is a *phase of the poll loop* rather than a task of its own
(`app/src/ota`'s module docs argue why), the poller's 4,096 B receive buffer is
idle for the whole download — so it splits into a 2,048 B header half and a
2,048 B chunk half and nothing new is allocated. The updater's own state buffer
is **one byte** (embassy-rp's `NorFlash::WRITE_SIZE` is 1).

The same argument returned a socket. §7's budget reserved one for OTA; the
poller's connection is free while an update runs, so the total is unchanged
even though Phase 4 also added an mDNS responder — which took the slot.

| Phase 4 addition | RAM | Where |
|---|---:|---|
| OTA chunk + header buffers | **0** | Split from the poller's existing 4,096 B |
| `BlockingFirmwareUpdater` aligned buffer | 1 B | Stack, per call |
| mDNS socket buffers | 2,050 B | 1,537 rx + 513 tx, `net::mdns` statics |
| mDNS packet metadata | 200 B | 12 slots: 8 rx + 4 tx |
| mDNS task arena | 1,776 B | `net::mdns::serve::POOL`, including the `Responder` |
| One socket slot | 0 | It took the one §7.1 had reserved for OTA |

### Drill day 2026-08-16 — the numbers, measured

The section this replaces existed to be deleted; here is what the hardware
said. All figures from the seated production unit over real Wi-Fi, captured
by SWD snapshots of the defmt ring plus `/api/status` polling.

- **The DFU hash: 10,635 ms at 1,094,232 B (~103 KB/s).** PAST the 8 s
  watchdog ceiling — the estimate's "spans both sides of the limit" resolved
  on the wrong side, and the single blocking call reset the device at the end
  of every install, three times, until the attempt record blocked the
  version. Survivable only because the verify now feeds and yields between
  4 KB chunks (`ota/install.rs`); the walk's duration is no longer
  correctness-relevant. For scale: embassy-boot's own two-byte path at ~30×
  would be five-plus minutes.
- **The swap: ~29 s** (41 s of dark panel reset-to-HTTP, of which ~12 s is
  boot + Wi-Fi rejoin). Inside the 35–70 s budget. The revert cycle — swap
  in, 8 s wedge starvation, revert swap, boot — measured **~86 s of dark**.
- **The download: 1.09 MB in ~35 s** with smooth 10 %-steps, core 1 dipping
  to ~53 FPS during chunk writes (one 9 ms overrun frame observed; benign).
- **Download-to-confirmed, end to end: ~132 s** (35 download + 11 verify +
  5 countdown + 41 dark + ~30 trial-to-confirm).

## Phase S2 — what TLS 1.3 actually costs, measured 2026-08-17 night (history)

History: direct mode (Phase S) was deleted from `main` on 2026-11-08, and the
spike with it (preserved at the git tag `archive/phase-s`); where this
section says S3, nothing follows. The receive-window finding still holds for
any bulk transfer through `api_client` (BACKLOG 99 leans on it).

`firmware-rs/tls-spike` (standalone, bench pattern) on the seated unit's
RP2350 over real Wi-Fi: embedded-tls via reqwless, `TlsVerify::None` (the
ruled posture), AES-128-GCM, P-256 key exchange, 5 reps per cell. Three
lanes: the LAN TLS terminator fronting the `tools/espn` mock, real
`site.api.espn.com`, and `github.com` (the all-ECDSA chain).

| | connect + handshake | kept-alive request | cold full fetch |
|---|---:|---:|---:|
| terminator (LAN, 481–498 KB body) | 132–198 ms | ~2.8–3.1 s | 3.0–5.3 s |
| site.api.espn.com (215 KB body) | 311 ms | 49–110 ms¹ | 6.02–6.15 s |
| github.com (2.3 KB body) | 389–409 ms | 239–312 ms | 570–680 ms |

¹ Keep-alive reps answered 404 (a reqwless `resource()` base-path quirk in
the spike, not a server or TLS issue) — still full request/response cycles
on the open connection, which is what the cell measures.

**The finding that sizes S3: transfers are TCP-window-limited, not
crypto-limited.** The spike reused `api_client`'s 1,536 B receive buffer;
throughput pinned at window/RTT everywhere — ~36 KB/s against ESPN
(1,536 B / ~40 ms, measured 35.5 KB/s) and ~160 KB/s on the LAN. The
crypto itself is bounded by the LAN handshake (≤ ~200 ms including ECDHE)
and never showed as a bulk-rate ceiling. So a real ESPN poll at S3 costs
**~6 s as-is, or well under 1 s with a 16 KB receive window** — a
+14.8 KB RAM line against the re-earned headroom, decided when S3 lands
it, measured not estimated.

TLS statics the spike carried (the S3 baseline): 16,640 B read-record +
4,096 B write-record buffers = **20.7 KB**, plus the request future in
the task arena (spike main future: 16.4 KB total). Handshake numbers used
the fork `dgrantpete/embedded-tls` `port/der-0.8-stable` (two commits:
stable-der build fix, and unconditional RSA signature-scheme advertising —
without which ESPN's edge aborts a no-verify client's handshake outright;
measured before/after on this silicon).

Both caveats these numbers carried are now closed (2026-08-19):

- **Sustained soak, 28.5 h against the fronted mock** — 2,890 polls over
  one kept-alive TLS connection at a 33 s median cadence (p95 36 s,
  worst interval 94 s). ~29 device handshakes total: the kept-alive
  connection occasionally dropped and every reconnect succeeded. The
  only failure class all run was Wi-Fi association loss (the known
  BACKLOG 69/71 family, not TLS): one 76-minute stall in the first hour
  cleared by reset, and one 4-minute event at hour three that the
  spike's reconnect-on-failure recovered with **no intervention**.
  ~25.5 h unbroken after that. TLS never wedged; the S3 poller inherits
  the app's existing association-liveness machinery for the Wi-Fi class.
- **PowerSave control** — the soak build ran
  `PowerManagementMode::None` (the first measurement round's PowerSave
  was the spike's only power-state difference). Per-poll fetch time on
  the LAN lane was unchanged (~3 s for the ~490 KB body, the same
  window/RTT floor as the PowerSave round), so the throughput floors
  above are TCP-window physics, not a power-state artifact.

## The backend's JSON cache — 16 → 48 entries for hockey (2026-10-15)

Not device RAM: the backend's, on a 256 MB Fly machine (`backend/fly.toml`,
the staging app's too). NHL.md §5 priced it here. `JSON_CACHE_CAPACITY`
(`backend/src/espn/client.rs`) went from 16 to 48 with the NHL routes
(6fc4e08). Sixteen covered the league scoreboards and the live soccer
summaries. D3 adds a summary per live or final NHL game any device shows, up
to 16 a night at 85–630 KB each.

- **Resident worst case: ≈ 30 MB.** Every slot holds the largest body the
  backend fetches, a double-overtime NHL final summary at ~630 KB:
  48 × 630 KB. An expired entry is replaced, never purged, so this is the
  steady state of a busy night, not a spike.
- **Per request: a 64 KiB extractor scratch** (`espn::adapt::SCRATCH_LEN`).
  The extractors stream and build no document tree, so the cached bodies are
  the whole cost.
- **Measured:** a local release build against the mock serving `final_2ot`'s
  629 KB summary for 48 events went from **5.4 to 35.4 MB private**, with a
  **52 MB peak working set** under 48 concurrent refetches. Against 256 MB it
  fits with room to spare.

### 48 → 64 for college basketball (2026-11-10)

NCAAB.md §5 expected 48 to hold; B5 found it did not (f7ca267). The tenth
league's scoreboard and a summary per live college game a device polls join
the NHL's 16 and the NBA's 15. ESPN's default college slate runs to 26 games
a day spread from noon to late evening, so at most about half are live at
once (the B0 captures peak at 5 of 5 and 4 of 16): 10 + 16 + 15 + 13 = 54
when every league's busiest night coincides, before live soccer's
commentary. `JSON_CACHE_CAPACITY` is 64.

- **Resident worst case: ≈ 40 MB** of bodies (64 × 630 KB, the NHL's
  double-overtime summary still the largest; college summaries are
  121–443 KB live), **≈ 45 MB private** scaled from the 48-slot measurement
  above, against the machine's 256 MB.

## Caveats to close before the numbers can be trusted end to end

- **Stacks are still not in `size`'s output**, but both are now measured
  another way. `arm-none-eabi-size` reports statics only. Core 1's stack is an
  8,192 B static painted with 0xAA before the core starts, and
  `supervise::liveness` reports the deepest byte touched every 10 s — 3,348 B
  against real backend data. Core 0's stack is painted and probed the same way,
  and its **high-water was 25,816 B when the stack was 266,536 B**. The stack is
  now 186,304 B, because it is the remainder below the statics and the statics
  grew; the *depth* should not have moved, but that has not been confirmed since
  drill day and the ratio it is reported as certainly has. The watermark is worth
  watching, because the two 3 KB buffers that live on it (the storage scratch
  and a config save) are the deepest transients in the firmware.
  `hub75-diag` still has neither.
- **`flip-link` is wired up for `firmware-rs/app`**, and the numbers above are
  measured with it. Core 0's stack sits below `.bss`/`.data`
  (`_stack_start = 0x2002_d7c0`, `_stack_end = 0x2000_0000`) and
  `install_core0_stack_guard()` arms MSPLIM at the bottom, so overflow faults
  rather than eating `FRAMEBUFFERS`. Core 1 gets the same protection by a
  different route: `spawn_core1` arms MSPLIM at the bottom of the static stack
  it is handed. `hub75-diag` still links plain — a bench binary with one shallow
  task and 427.3 KiB of slack, where the guard buys little (BACKLOG 64).
- **512 KiB vs. 520 KiB, minus one cell.** `memory.x` declares
  `RAM : LENGTH = 0x7ff00` — **524,032 B**, the contiguous striped banks less the
  top 256 B the layout crate withholds for the crash breadcrumb (drill day: the
  bootloader's stack shredded a cell that lived inside the app's map; see
  `scoreboard_layout::BREADCRUMB_BASE`). The RP2350's other 8 KiB (two
  non-striped 4 KiB banks) is likewise not in the linker's map, so neither
  can be spent without a deliberate placement. The headroom target is stated
  against 520 KiB per the spec; the linked figure is what is actually
  reachable today: 40.9 % and 39.9 % for a published image, so the first
  clears 40 % and the second just does not.
- **defmt/RTT is in every image, at two sizes.** The app links it
  unconditionally, so a published image carries it too, with nobody to read
  it: 1,078 B there (a 1 KB ring plus the control block), set by
  `tools/build.py`, and 4,150 B in a bench build, whose ring is 4 KB because
  two cores log into it and a capture tool polls it. This paragraph said until
  2026-12-22 that it left the release image. It did not, and the 4 KB went
  out in every one. `hub75-diag` has 1,078 B.
- **The measurements above come from the artifact in the tree, not from CI.**
  Both ELFs were built by hand on the days they are dated. The symbol tables
  reconcile to their section totals, which is the check that they are not stray
  builds, but the next size-relevant PR should re-run the reproduce blocks under
  `--locked` and replace these rather than adding to them.
