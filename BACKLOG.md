# BACKLOG (ephemeral — delete me when empty)

> Working doc, not documentation. This is the **authoritative source of truth for
> what we work on next**. Add new "we should fix X someday" findings here instead
> of leaving TODOs in code. Remove items as they land; delete the file when it's
> empty.

> Ops note: device logs live in a RAM ring (`#/logs` in the webapp,
> `GET /api/logs`) and flush to flash on errors. When the network is dead,
> read them over USB: `mpremote cat :/logs/previous.log` (or `current.log`).
>
> Flashing: `python tools/build.py flash --no-build` (the MicroPython app
> can no longer be built from source since 2026-11-08, so it flashes an
> existing build) reboots the device into safe mode first (no Core 1
> thread — mpremote hangs otherwise, micropython#13476).
> Deploys as ROMFS by default (build.config.json `flash_release`); pass
> `--dev` for a littlefs deploy — costs ~100 KB of heap (GC thrash), only
> for quick iteration.
> Manual escape hatch when the device is wedged: hold Button A (GPIO 10)
> while power-cycling — the app skips startup and the REPL is free.

## Cross-sport consistency overhaul follow-ups (2026-07-15)

The overhaul itself landed (backend Mlb prefix + shared helpers + generic
/{sport}/{league}/games routes; firmware wire.py split, table-driven poller,
mlb_live naming + Core-0 pre-build, per-sport variant keys; soccer venue +
knockout wire change — see commits 53217ae..bc71e57). Remaining threads:

50. **mlb_live frame-health A/B** — the Core-1 pre-build shipped with
    device-REPL microbenchmarks (per-glyph 2-59 ms/frame vs strip blits
    0.3-0.7 ms; dark-color conversion 98 us + 64 B garbage per call) but
    the on-device before/after in `mlb_live` mode needs a live daytime MLB
    game. Baseline: worst=70 ms; post-ship soccer-mode windows 68-80 ms /
    slow 0-9 (GC-driven, unchanged renderers). Watch `[DISPLAY] health`
    during the next MLB slate.
51. **WNBA as the 4th sport** — 9,420-body corpus already collected and
    modeled (schema/presence/spec/discover under data/espn/generated/,
    incl. a pooled nba+wnba discover for contract comparison). The
    conventions from the overhaul are exactly what it lands on: registry
    rows in poller/SportsCard, its own module pair. Plus, from the
    consistency pass (2026-07-19): prefixed wire symbols
    (`encode_<sport>_game`, `<SPORT>_FLAG_*`), `{Sport}PregameTeam`
    naming, shared enums/handlers from `shared/`, and testdata nested per
    ESPN league slug.
52. **The league registry is written down five times** (recounted
    2026-10-15, with the NHL). Three copies are maintained: the backend's
    `espn/league.rs` (which slugs exist, `VALID_LEAGUES`; it holds no
    names), the panel's names in `scoreboard-model`'s `feed.rs` ("PREMIER
    LEAGUE"), and the settings page's labels and hints in
    `SportsCard.svelte` ("Premier League"). Two are frozen with the
    MicroPython tree, `football.py` and `soccer.py` `LEAGUE_NAMES`, and
    leave with it. The case differs by surface because the panel draws upper
    case; that is presentation, not drift. A new league is a row in each
    maintained copy, as the NHL was. Single source or codegen for the three.
53. **Soccer `attendance`** — 100%-present in the corpus for every state;
    add to the wire only when a screen design wants it.
57. **spleen-5x8 accent glyphs are ASCII stand-ins** — the Latin-1 font
    support (2026-07-15) renders real accents in unscii 8/16, but the
    spleen-5x8 asset ships blank placeholder bitmaps for its whole accented
    range (upstream too), so `tools/compile_fonts.py` remaps those entries
    to the base letter's record ("Peña" -> "Pena" in spleen only). If it
    ever grates: draw the ~60 accented glyphs into a patched BDF (lowercase
    accents fit 5x8; caps are the hard part) — the build picks up real
    bitmaps automatically, no code change.
55. **CONDITIONAL — time-sync one-shot failure** (only act if it recurs):
    all displayed times/dates vanished once (2026-07-15) for a full uptime
    after a webapp-triggered restart, then cleared on the next reboot.
    Structural suspect: `_sync_time_from_backend` (main.py) runs once per
    boot with a 15 s timeout and NO retry — any transient (DNS settling
    right after re-association, Fly cold start) returns None and the
    poller then omits local times for the entire uptime by design. The one
    archived boot log was inconclusive (`time_sync_ok=True` visible, but
    rotation timing made boot attribution ambiguous), so cause is NOT
    confirmed. If it recurs: reboot rotates the evidence into
    `GET /api/logs/previous` — grep `[TIME]` for the failure exception
    (TimeoutError = slow backend; OSError errno = DNS race; http= = backend).
    Planned fix when confirmed: retry-with-backoff task until a sync
    lands + `poller.set_utc_offset()` so a late sync restores times
    mid-uptime.

54. **tools/espn optimizations** (from the pipeline audit):
    - Staleness stamp: corpus fingerprint (max requested_at + distinct
      count per league) written into every generated artifact;
      `validate`/`spec` warn when the DB has newer bodies. The committed
      artifacts were 9 days stale when the soccer knockout gap surfaced.
    - Incremental inference: memoize per-body-hash contributions so
      schema/discover stop re-inflating the full corpus every run
      (discover currently makes two full passes). Now reads the v2
      Postgres store on the NUC.
    - ~~Idle-league row bloat~~ SUPERSEDED by the 2026-07-19 v2 store:
      there is no `source` column anymore, and every poll row is kept
      deliberately — `coverage`'s gap accounting needs poll-cadence
      facts, and body dedup bounds the cost.

60. **espn `ui` viewer → Postgres (fast-follow, do next)** — `ui.py`/`ui.html`
    were kept in-tree but the `ui` subcommand was unregistered when the store
    moved to Postgres (2026-07-19; they still speak the old sqlite Store API —
    if this item slips more than a couple of weeks, delete them instead).
    Port: (a) each request opens a psycopg connection from `ESPN_DB_URL`
    (tools/espn/.env), replacing `Store(readonly=True)`; (b) dashboard keeps
    league_stats / latest_bodies_per_league / body_totals (already ported in
    db.py) and gains a collector-health panel from `collector_sessions`:
    running?, heartbeat age, current session's `targets` jsonb, recent
    sessions with end_reason; the LIVE badge switches from "db recently
    written" to "heartbeat fresh AND latest body has a state=in event";
    (c) artifacts endpoints stay filesystem-based over `data/espn/generated`;
    (d) add a coverage panel rendering `coverage.py` output (reuse the
    module, don't reimplement in SQL); (e) re-register the subcommand. The
    viewer stays a local dev tool — NOT part of the compose stack.

61. **Archive import into Postgres + extract_fixtures port** —
    `data/espn/espn.db` is frozen locally (v1 schema, free-text `source`;
    288,150 rows through 2026-07-20 00:22 UTC), and NFL/NBA capture DBs from
    the old machine sit in the desktop folder (NBA possibly already folded
    into the frozen db — verify by row counts; NFL almost certainly not).
    Import all of them into the v2 store: synthesize one `collector_sessions`
    row per archive file/source (hostname `archive`, version `import:<name>`,
    targets `[]`) so provenance stays a session FK — no `source` strings
    return; scoreboard endpoint only, `date_param` preserved; body dedup by
    hash makes re-runs idempotent. Then port `tools/extract_fixtures.py`
    (raw sqlite3 today) to the v2 store, then delete the frozen sqlite.
    Until this lands, `schema`/`discover`/`validate` see only the new corpus
    — regenerating artifacts for existing sports needs this import or fresh
    capture.

62. **Collector/mock ops odds and ends (consciously deferred)** —
    ~~bundle exports / fake-ESPN staging replay~~ SHIPPED 2026-07-19
    (`python -m tools.espn mock` / `bundle`, Fly staging pair
    `pico-scoreboard-api-staging-dgrantpete` → private
    `pico-mock-espn-dgrantpete`; see tools/espn README). Remaining follow-ups
    from that leg: re-export a genuinely replay-grade bundle once a full
    pregame→final capture lands (the baked mlb_20260719 bundle was --force'd,
    mid-game start) and swap it into infra/fly/mock.staging.yml; consider an
    HTTP scenario-control page on the mock for phone-driven demos. Still
    deferred: pg_dump backup cadence for the NUC pgdata volume; log shipping
    (docker logs suffices); binding the published 5432 to specific
    LAN+WireGuard addresses if the exposure posture changes (note: Docker's
    published ports bypass host firewall rules — relevant to homelab).
    Known-benign: at host reboot the collector's final
    session-close write can lose the race against postgres shutdown, so that
    session sweeps as `crash` with `ended_at = last_heartbeat` (≤60 s early)
    on next boot — accounting stays honest, not worth fighting dockerd's
    unordered shutdown.

## Firmware

2. **OTA follow-ups** — the core OTA shipped 2026-07-07; the full drill
   suite re-ran 2026-07-14 ahead of gifting devices: 3× end-to-end forced
   update cycles (incl. on-demand via the new `POST /api/check-update`),
   corrupt `/ota_staging` discarded, `/ota_dev` rollback guard (both the
   endpoint and the +120s auto-check paths), and the new crash-loop
   self-heal (`/boot_fails` ≥ 5 consecutive non-power-cycle boots →
   forced `ota.recover()`; verified on console: download, apply, reset,
   counter cleared at the healthy point). Failed checks now retry hourly
   instead of daily. Remaining:
   - *littlefs files are outside OTA scope by design*: `main.py`,
     `ota.py`, `config.json` only update via USB flash. Fine while rare;
     if they start churning, consider having the ROMFS image carry
     canonical copies that early-boot syncs to littlefs (with version
     guard).
   - ~~"Check for updates" button~~ — SHIPPED 2026-07-14 (StatusCard:
     button + up-to-date/installing/updated states; dropped responses
     treated as "probably updating" with a status poll).
   - Full firmware-image OTA still blocked upstream (RP2350 A/B needs QMI
     address-translation in MicroPython; track micropython#17544).
4. **Captive portal reliability** — DNS task hardening landed; observe. If
   still flaky: add OS-probe-specific responses (Android `/generate_204`,
   Apple `hotspot-detect.html`, Windows `connecttest.txt`) before considering
   splitting the setup portal into its own tiny page. Splitting for *page
   complexity* alone is unlikely to fix detection (detection happens
   pre-page-load).
6. **Local time / `utc_offset` use** — fetched from `/time` and currently
   unused; needed when a clock display lands (NBA).
10. **Auto-brightness tuning** — re-tune `LUX_MIN`/`LUX_MAX`/curve now that the
    light diffuser sits over the sensor and reduces readings.
11. **Auto-brightness algorithm vs config brightness** — rethink the dual-lerp
    `apply_preference` relationship between ambient response and the user's
    brightness setting.
12. **Multiple `Button` instances per PIO block** — the skip/lock feature runs
    two on PIO1; verify program-offset reuse and deinit ordering on hardware,
    and document the pattern in `button.py` if anything surprising shows up.
13. **Persistent lock indicator** — the lock/unlock icon toasts landed
    2026-07-09 (transient, centered), but a *persistent* subtle indicator
    while rotation lock is engaged (small corner glyph?) is still open —
    right now nothing on screen says the board is locked after the toast
    fades. (The league filter that used to share this item stopped being
    hidden state on the Rust firmware 2026-11-08: the menu's checked set
    is the `sports` configuration, readable on the settings page, so it
    needs no on-panel indicator. The frozen MicroPython's menu-applied
    filter still has none.)
35. **Toast-dim golden** — the icon-toast frame dim + fade ladder
    (2026-07-11) has two implementations of `display._dim_frame` (viper on
    device, pure Python in the preview) that must stay mask-identical, and
    no golden exercises a toast frame. Add a `live-toast-locked` golden to
    pin the CPython half; the viper half needs one on-hardware eyeball.

17. **Re-baseline heap behavior after `gc.threshold(48*1024)`** — the
    threshold landed 2026-07-07 (main.py; calibrated from the measured
    ~4 KB/s churn → collect every ~12 s). Watch a game-day session: free
    memory should never grind near zero anymore, and TLS reconnects
    (~33 KB contiguous) should stop being fragmentation-exposed. If
    collections are too frequent/rare, tune toward 64 KB. History: heap
    457 KB, live set ~270-340 KB; pre-glyph-table churn was ~80 KB/s with
    GC every ~1.4 s and free bottoming at 1.9 KB.
    2026-07-16 update: plaintext polling (see item 22) removes the ~21 KB
    standing TLS buffers AND the 33 KB-contiguous reconnect spike from the
    polling path entirely — TLS allocs now happen only at boot (time sync)
    and the daily OTA check. The 48 KB threshold was calibrated around
    those spikes; re-baseline with that input gone (likely room to relax
    upward → fewer collections).

18. **IPv6 reachability** — the device advertises an IPv6 AAAA over mDNS
    but the web server binds IPv4-only; IPv6-first clients eat a ~2 s stall
    per connection (confirmed: HTTP over IPv6 fails outright). Either bind
    dual-stack (if MicroPython's lwip supports an AF_INET6 listener) or
    suppress the AAAA. Low priority now that the socket-leak half of the
    "site unreachable" failure is fixed (microdot `connection_timeout`,
    landed 2026-07-06 — verified live: 4 pinned sockets kill inbound
    accepts, the 60 s reaper recovers without a reboot). Known limit worth
    remembering: lwip accepts only ~4 concurrent inbound sockets, so a
    burst of abandoned connections can still cause an up-to-60 s brownout.

19. **Brightness loop fixed-point math** — ~15-20 boxed floats per 200 ms
    tick (EMA, log map, ramp, dual-lerp) ≈ 2-3 KB/s of churn. Convert the
    pipeline to integer math (e.g. brightness in 0-1000, lux in milli-lux
    LUT for the log map). Small win; do alongside/after item 8. Pairs
    naturally with the re-tune in items 10/11.

21. **aiohttp: stop building the decoded header dict per response** — only
    `etag` and `content-length` are ever read; `_request` decodes/splits
    every header line into a dict (~50 small allocs per poll). Let
    `_get_header` scan the raw `_headers` bytes list instead. Minor
    (~0.5 KB/s), do opportunistically.

22. **Custom firmware: deferred levers** — the custom build itself landed
    2026-07-06 (v1.28.0 submodule + `firmware/board/PICO2W_SCOREBOARD`:
    ROMFS 256 KB, BT off ≈ +20 KB RAM, `MEMP_NUM_TCP_PCB=16`). Still on
    the table for later:
    - ~~mbedTLS `MBEDTLS_SSL_IN_CONTENT_LEN` 16 K → 8 K~~ — SUPERSEDED
      2026-07-16 by plaintext polling (owner decision: score polling runs
      over plain HTTP with no API key; OTA keeps TLS + key). Research
      findings preserved in case TLS polling ever returns: per-connection
      buffers are 16,717 B in + 4,429 B out on the GC HEAP (mbedtls_calloc
      → m_tracked_calloc), held for the connection's life — and the
      aiohttp fork keeps ONE polling connection alive, so this was a
      standing cost, not a spike. Fly/rustls ignores MFL (probed with
      s_client); RFC 8449 record-size-limit needs TLS 1.3 (disabled).
      Measured records from Fly: routine API ≤ ~4.5 KB (cert-chain flight
      3,602 B), but `/app/image` streams full 16 K records — so an 8 K
      buffer requires Range-chunked OTA downloads (backend 206 support +
      ota.py sequential 4 K ranges over one keep-alive conn) plus a
      board-level `MBEDTLS_USER_CONFIG_FILE` override (deferred
      target_compile_definitions on `micropy_lib_mbedtls`). Fully designed
      and viable; just no longer needed.
    - *mbedTLS flash trims*: drop TLS 1.0/1.1, PSK, SECP*K1 curves
      (flash-only win, low priority).
    - *`mpy-cross -O2` for release builds*: strips asserts, keeps line
      numbers (which our log tracebacks need — never -O3).
    - *Firmware A/B OTA*: blocked upstream, see item 2.

28. **MLB poller: skip games whose detail endpoint 404s** — observed
    2026-07-07: ESPN had no summary for one scheduled game (401816055);
    the backend 404s and the poller retried it every poll interval for
    its whole rotation slot before moving on. Harmless but wasteful, and
    the display presumably shows nothing useful for that slot. Drop a
    game from rotation after N consecutive 404s (it can re-enter on the
    next list refresh).

25. **Reduce webapp HTTP connection churn** — every poll is a fresh TCP
    connection (Microdot has no server-side keep-alive), so the status
    (5 s) + logs (3 s) polls churn ~0.5 conn/s through a ~4-socket pool,
    and the browser's parallel fetches cause connect-phase drops.
    Escalation ladder: (a) *combined poll endpoint*
    (`GET /api/dashboard?since=` returning status + new log entries in
    one response) — halves connections, trivial on both sides, do first;
    (b) *WebSocket push* for logs/status (vendor microdot's websocket.py;
    firmware task pushes deltas on change; frontend reconnect logic) —
    biggest reduction, but each open WS pins one socket permanently —
    viable once the custom firmware's `MEMP_NUM_TCP_PCB=16` is flashed
    (landed in the board config 2026-07-06); the 60 s
    `connection_timeout` reaper must exempt WS (ping/pong keepalive
    instead).
    (2026-07-11 note: an apparent "burst kills the listener" episode was
    misdiagnosed — the real cause was the OTA rollback reboot, item 36.
    A ~40-request status burst at 0.5 req/s was handled fine.)

26. **Event-loop latency instrumentation** — to attribute the "device did
    not respond in time" stalls to specific work: a tiny Core 0 task
    sleeps 50 ms and logs when actual wakeup overshoots by >100 ms
    (`ticks_diff`), plus max stall per minute. Correlate spikes with the
    existing request logs (TLS reconnects, flash flushes, config saves).
    ~10 lines; answers "what blocks the loop" with data instead of
    guesses. Note: TLS crypto itself is atomic C — the fix for it is
    fewer requests (item 25's combined backend endpoint also halves the
    poller's round-trips per cycle), not finer yielding.
    2026-07-16: polling moved to plain HTTP (item 22) — TLS handshake
    stalls now only possible at boot (time sync) and the daily OTA check;
    if the stalls persist after that ships, TLS is exonerated.

## Soccer (end-to-end wiring landed 2026-07-09; remaining polish)

Landed 2026-07-09: soccer wire encodings in `wire.rs` (clock as elapsed
seconds u16, floor-minute convention matching ESPN's displayClock) +
firmware `soccer.py` parsers cross-checked against the Rust golden bytes;
backend serves all three states with struct negotiation (`SoccerGame::Final`
carries scores + scorer strings); `GamePoller` (`scoreboard/poller.py`)
merges MLB + configured soccer leagues into one live-first rotation with
league-namespaced logo keys and the soccer stale-clock guard; config gained
`sports.mlb.enabled` + `sports.soccer.leagues`; a second preview golden pins
the soccer live frame.

32. **Soccer live polish** — the layout pick closed 2026-11-08: A ("phase
    ledger") is the only design, B and C were deleted with the whole
    layout-variant system. Still open from the original item: goal
    score-flash (NFL-era `should_flash` pattern), red-card count chips,
    aggregate/penalty shootout states (ESPN descriptions for ET/shootout
    not yet observed — backend warns and degrades to in-play; extra-time
    periods 3/4 already render as "ET" with 105/120 stoppage bases).

33. **Sports config hot-reload** — landed on the Rust firmware 2026-11-08:
    a `PUT /api/config` with a `sports` section sends the poller
    `Command::SourcesChanged`, which rebuilds the sources only when the
    list actually differs (ETags cleared, rotation restarted from an
    unconditional list refresh), and the device's menu writes the same
    section, so there is no separate league filter left to prune or
    self-heal. The settings page no longer raises the reboot dialog for
    the Sports card. What remains is the frozen MicroPython, which still
    builds its `LeagueSource` list once at startup and keeps its session
    filter; it is not getting this (CLAUDE.md), so the gift fleet's reboot
    stays until the last unit migrates.

34. **Soccer + UX on-hardware shakedown** — first live match day with a
    real device: the extrapolated clock across 30 s polls (drift should
    re-anchor invisibly), halftime flip, goal ticker color, commentary
    flash cadence (does a line per poll feel chatty?), cross-league
    rotation with MLB on the same slate, long-press feel (800 ms
    threshold), spinner smoothness on the panel, and heap headroom with
    the per-league list polls + per-live-game summary fetches.

36. ~~OTA rolls back unpublished local builds~~ — FIXED 2026-07-14 with
    the `/ota_dev` marker: `build.py flash --release` compares the
    deployed sha against the published manifest and writes (mismatch) or
    removes (match) `/ota_dev`; dev/littlefs deploys always write it.
    `ota.check_and_stage()` refuses to update while it exists;
    `ota.recover()` clears it (a broken dev deploy heals to the published
    app). Drilled on hardware both ways. `ota.enabled` is back to true.
    Still open (folded into item 2's littlefs note): a compat guard for
    the main.py↔ROMFS seam — don't publish images older than the fleet's
    littlefs main.py expects.

37. ~~Safe-mode request/sentinel reliability~~ — ROOT-CAUSED and FIXED
    2026-07-12: `sys.exit()` from main.py is a FORCED EXIT to the rp2
    port (`ports/rp2/main.c`: `PYEXEC_FORCED_EXIT` → soft reboot), which
    re-runs main.py — so every safe-mode entry consumed its trigger,
    "exited", soft-rebooted, and re-entered the app. Safe mode had never
    once held; the fs-probe fallback (removed same night) was what let
    flashes through historically. Both `sys.exit()` sites in main.py now
    raise a non-SystemExit exception instead (halts to the REPL with the
    `_SAFE_MODE` sentinel intact — the printed traceback is by design).
    Verified on hardware: sentinel probe returned SAFE and a full
    release flash ran through the sentinel path. Butt-covering drill for
    a rainy day: `Button A` held now parks in safe mode instead of
    soft-reset-looping (the "dark panel while held" symptom).

38. **Early-boot display splash — exonerate or fix, then re-add** — the
    `_early_display_show()` splash calls were removed from main.py's
    safe-mode/OTA paths while it was suspected of hard-faulting; the
    actual villain was item 37's soft-reset loop (each loop iteration
    tore down the panel before the splash could show, so the splash may
    be entirely innocent). If the boot splashes are still wanted: test
    `_early_display_show()` from a REPL on hardware, and only ever call
    it AFTER the safe-mode halt decision (the escape hatch must never
    depend on display bring-up).

39. **Play-flash stutter — RESOLVED, plus a characterized residual**
    (2026-07-12, measured via the temporary `[MEMPROF]` display-thread
    instrumentation and a local mock-ESPN + local-backend repro rig):
    - FIXED: play/commentary text wider than the 640 px strip pool fell
      back to the per-glyph draw path, blowing the 50 ms frame budget on
      ~half of all frames (worst 170 ms, ~10 FPS effective — and since
      scroll motion rides the frame rail, the text visibly scrolled at
      half speed). Fix: `_PLAY_POOL` grown to 2048 px (≥ the wire
      format's 255-char string cap, +5.5 KB heap) so no legal text can
      overflow it, `fit_play_text()` at commit as the belt, and the
      renderer's glyph-fallback branches deleted (strip is an
      invariant). Full text now scrolls at full speed; A/B-benchmarked
      in the mock rig with the same 172-char line: budget-blown frames
      95-104 per 10 s (glyph) → 9-15 (strip) — indistinguishable from
      short-text windows; slow frames 206-389/min → 0-31; full 20 FPS.
    - RESIDUAL (open): a metronomic ~1.1/s frame overrun (~60-75 ms —
      exactly one dropped frame per second), content-independent, and it
      SURVIVES Core 0 death (measured on a bare Core-1 render loop with
      asyncio dead). Prime suspect: cyw43/lwip ~1 Hz housekeeping vs the
      heap lock that MEMPROF's per-frame gc.mem_alloc() walk also takes
      — the profiler may amplify or partly cause it. Discriminators for
      next session: sample mem_alloc every Nth frame (over should scale
      down if the sampler collides), then MEM_PROFILE=False + a 50 ms
      `slow` threshold; also try WiFi PM mode. Barely visible; decide
      if it's worth chasing once the profiler comes back out.
    - REMOVE when done: `MEM_PROFILE` + the `[MEMPROF]` sampler in
      display.py's run_display_thread, and the mock rig notes (the mock
      lives in the session scratchpad, nothing in-repo).

## Football (end-to-end wiring landed 2026-07-18; live validation remaining)

Landed 2026-07-18 as a full sibling sport (NFL + NCAAF, soccer-style
multi-league): backend `football/` module + `FootballLeague` registry rows +
wire encodings with goldens; firmware `football.py` parser (cross-pinned to
the Rust bytes), `football_live` screen (broadcast
corners over the sprite field strip — endzones palette-tinted to team
colors, Core-0-projected scrimmage/first-down perspective lines, ball at
the LOS, timeout bars, possession arrow, red-zone warning colors; first
game screen born edge-rule-compliant, item 56 unaffected), shared
pregame/final reuse (NCAAF rank line rides the pitcher slot, venue rides
the weather slot), poller/config/menu/frontend registry rows, preview
scenarios + two goldens. `football_layout.aseprite` was generated from the
archived legacy art via the aseprite-io harness (repos/aseprite-io-feasibility,
`examples/gen_football_layout.rs`); the archive zip is deleted — the
.aseprite was then the only source of truth, until the field and ball became
PNGs under `crates/scoreboard-render/art/` (2026-11-08).

58. **Football corpus is empty until preseason — validate on live games
    (Aug 2026)** — no live NFL/NCAAF bodies exist off-season, so the
    transforms ship against synthetic fixtures modeled on the excavated
    pre-rewrite ESPN shapes. When preseason starts (~Aug 7): confirm the
    `yardLine` possession-relative semantics (THE highest-risk assumption —
    the abs-ball mirror math in `set_football_live` is excavated from
    working code but never validated live; flagged in the backend
    `validate_situation` doc comment), displayClock string forms, live
    status descriptions ("End of Period" vs "End of Quarter" alias),
    curatedRank shape, timeouts presence timing, and last-play id/text
    cadence. Capture real fixtures (tools/extract_fixtures.py), swap the
    synthetics in backend/testdata/football/, re-run tools/espn
    schema/spec/validate for nfl+ncaaf, and give the screens the same
    on-hardware shakedown soccer/NBA got (items 34/41): rotation with
    other sports, field/ball render on the physical panel, play-flash
    cadence. NCAAF deliberately polls ESPN's default Top-25 slate
    (doc-commented in the handler) — revisit only if the rotation wants
    more games.

## Rust firmware rewrite (firmware-rs)

63. **hub75 pack — CLOSED 2026-08-09, measured on device.** Fused
    three-table+shift pack (tiers 1-2): `show mean` 5,250 -> **2,241 us**
    (2.34x), stable across 8x30 s windows, worst lap 2,257 us, zero overruns
    in 14,400+ drawn frames at 60 FPS; core-1 duty 44% -> ~20%. Landed 241 us
    above the <=2 ms target; tier-4 dirty-region deliberately NOT pulled
    forward - the target's purpose (animation headroom, now ~13 ms/frame) is
    achieved and dirty tracking is real complexity for 0.24 ms nobody needs.
    Re-open only when measured demand appears. Decision tables and the
    thumbv8m-vs-host benching trap: `crates/hub75/benches/pack.rs`.


64. **`hub75-diag` still links without flip-link** — the app got the
    stack-overflow guard in Phase 3 (`firmware-rs/app/.cargo/config.toml`, two
    lines, plus `cargo install flip-link` which CI now does). The bench binary
    was left alone on purpose: one shallow task, 429.9 KiB of slack, and it is
    another task's working tree. Copy the two lines and re-measure its BUDGET
    breakdown whenever that tree is quiet.

65. **Report the `cyw43` scan bug upstream** — found on the bench 2026-08-08.
    `ScanOptions::nprobes` is an `Option<u16>`; `Control::scan` turns `None`
    into `!0u16` and widens it into `ScanParams::nprobes`, which is a `u32`
    standing in for the firmware's `int32` field whose "use the default"
    sentinel is `-1`. The chip therefore receives `nprobes = 65535`, rejects
    it, and ends the scan in about a millisecond having found nothing — which
    is indistinguishable from "there are no networks here", so the failure
    reads as an empty neighbourhood rather than as a bug. Reproduced on cyw43
    0.7.0 / Pico 2 W: `None` finds 0 every time, `Some(2)` finds 36 in 710 ms.
    The firmware works around it in `net::wifi::scan` by always passing
    `Some(2)`. The upstream fix is one line — either widen the sentinel or make
    the field `Option<u32>` — and it is worth filing because every embassy user
    who takes `ScanOptions::default()` has a scan that silently returns
    nothing.

66. **Advertise the captive portal with DHCP option 114 (RFC 8910)** — the
    AP-mode DHCP server deliberately leaves `captive_url` unset. Modern clients
    (iOS 14+, Android 11+, Windows) will follow that option straight to a setup
    page instead of guessing from probe results, which is strictly better than
    the DNS-lie-plus-redirect dance. It is not sent today because RFC 8910's
    pointer is supposed to lead to an RFC 8908 JSON API, and a client that
    follows it and finds HTML can end up worse off than one that falls back to
    probing. Do this with task #10, which owns the HTTP surface: serve
    `/api/captive-portal` returning `{"captive": true, "user-portal-url": …}`
    and set `options.captive_url` to it in `net::dhcp_server`.
    **Not done in task #10** (2026-08-08): it is an improvement on the
    MicroPython behaviour rather than parity with it, and the parity release
    should not ship a captive-portal mechanism the old firmware never had and
    the soak has never exercised. The HTTP half is now a ten-line route.

67. **Bench-validate the AP-mode captive redirect from a phone** — the
    station-mode half of the `Host` check is validated on hardware (foreign
    `Host` → 404, which is also the MicroPython bug fixed), but the setup-mode
    `302` to `http://<ap ip>/#/setup` has only host tests behind it: firing it
    needs the test client associated to the device's own AP, which takes the
    developer's machine off its network. Do it once during Phase 3's soak with
    a phone — join the setup SSID, confirm the OS opens the setup page by
    itself. That is the client the redirect exists for and the only one whose
    behaviour matters.

68. **The gamma LUT rebuild runs inside a core-1 frame (27.5 ms)** — a
    `PUT /api/config` that changes gamma costs 256 `libm::pow` calls on core 1,
    measured at 27,562 µs, which is over half a 50 ms frame. It fits today (no
    overrun recorded, 20.0 FPS held) and it happens only on an explicit config
    save, so it is not urgent. If a frame ever gets slower, the fix is to build
    the LUT on core 0 and send the finished 256-byte table instead of the
    `Gamma` value — the driver already stores the LUT, so it is a change of
    what crosses the seam, not of the driver.

    **CLOSED by task #17, 2026-08-08**, and the frame did get shorter: 60 FPS
    makes the budget 16.7 ms, so 27.6 ms went from "over half a frame" to a
    guaranteed overrun on every gamma save. Fixed exactly as written above —
    `hub75::gamma::GammaTable` is a mode plus its finished 256 bytes,
    `DisplayUpdate` carries one, and `Hub75Driver::set_gamma` takes one. There
    is deliberately **no** entry point left that hands the driver a bare `Gamma`
    to expand, so the cost cannot come back by accident; the message is 256
    bytes wider and core 1's share is a `copy_from_slice`.

69. **A station that loses its association never comes back** — observed
    2026-08-08 on the Rust bench unit during task #10: after roughly half an
    hour of idle uptime the device stopped answering entirely — no HTTP, and
    **no ARP reply**, which is what makes it a link/stack failure rather than
    an application one (two wedged HTTP sockets would still leave the device
    pingable). Meanwhile core 1 was rendering at a steady 20.0 FPS with no
    errors, and `net::watch_link` logged nothing at all in a 75 s window: no
    `wait_config_down` transition fired, so embassy-net still believed its
    IPv4 configuration was up while the radio was off the network. A
    `probe-rs reset` had it serving again in 6 s.

    This is the documented consequence of `net::watch_link` deliberately not
    being a reconnect loop (`main.py` has none either, and task #9 recorded the
    choice), so it is not a regression — but the MicroPython firmware's answer
    was the watchdog, and that is task #12's. **It blocks the one-week soak in
    task #13**: a unit that silently falls off the network and keeps drawing is
    exactly what a soak is supposed to catch, and there is nothing to catch it
    with yet. Two things are needed, and the second is not optional: the
    watchdog feeder, and a liveness signal that notices *this* failure — a
    frame counter will not, because core 1 is perfectly healthy throughout.
    Candidates: fail the health gate when `stack.config_v4()` has been `None`
    past a threshold, or when the poller has had no successful fetch in N
    intervals. Worth reproducing first with a long `probe-rs attach` capture to
    find out whether cyw43 reports the disassociation at all — if it does not,
    that is an upstream bug worth filing alongside item 65.

    **The second candidate now exists** (task #11): `poller::health()` returns
    the consecutive-failure streak and seconds since the last successful poll,
    and `supervise::liveness` already logs both every 10 s, so the number is
    visible before anything depends on it. `Health`'s docs carry the gate #12
    should use and the argument for it — `since_success_s > 3 × poll_interval`
    **or** `streak >= MAX_FAILURES`, not `streak > 0`, because one failed poll
    is a backend restart and rebooting over it is worse than a stale score.
    Both halves are needed: the streak alone cannot tell a poller that is
    failing from one that has stopped ticking, and a task that has stopped is
    what a watchdog is for.

    **CLOSED by task #12, 2026-08-08.** `supervise::watchdog` feeds the hardware
    watchdog only while `FRAME_SEQ` advances *and* that gate passes, and starves
    it deliberately otherwise. Drilled on the bench by pointing `api.url` at a
    closed port: starvation at 91 s of uptime, hardware reset, and the next boot
    served the reason at `/api/logs/previous`. Two things came out of building
    it that are worth carrying forward:

    - **A watchdog reset used to be indistinguishable from a power cut.** The
      ring log is RAM. So the feeder writes a breadcrumb to a `.uninit` RAM cell
      *before* it stops feeding, and the next boot promotes it to flash — the
      cell survives a watchdog reset, which the drill demonstrates.
    - **The watchdog is still opt-in and still defaults off**, which bounds the
      one pathology below. Task #13's soak has to turn it on, or the soak is not
      testing the thing that unblocks it.

    **2026-10-14: the gate is unconditional on fleet builds.** A friend's unit
    (boot-integrated, stable channel) went silent three times in two days —
    2026-10-12 08:49 and 21:05 MDT, 2026-10-13 16:32 MDT — and stayed silent
    until somebody power-cycled it: no TCP connection reached the backend
    afterwards, which is this item's failure exactly. The gate built above
    would have had each one back within about two minutes, but it only starved
    when `watchdog.enabled` was set, the flag defaults off, and the device
    persists its whole configuration document — so every unit carried an
    explicit `"enabled": false` and no default change could have reached them.
    Under `link-boot-integrated` the flag is no longer read and the gate is
    mandatory (`supervise::WATCHDOG_ALWAYS_ON`, which carries the argument: the
    toggle is for a developer at a debugger, and a fleet unit has none). Under
    `link-standalone` it keeps its meaning. No migration; `/api/status` reports
    `watchdog_always_on` and the settings page drops the switch where it does
    nothing. Making the gate mandatory first meant fixing what opt-in had
    hidden — see item 70's note of the same date.

    The same change closed this item's other way of staying dark: a unit whose
    three station attempts all fail at boot — a router slower to come back from
    a power cut than the scoreboard — used to sit in setup mode forever. With a
    network configured (`connection_failed`, `bad_auth`), setup mode now resets
    to retry station mode after five minutes with no DHCP lease granted and no
    HTTP request served (`supervise::setup_retry`, decided by the host-tested
    `scoreboard_model::poll::setup_retry`), with a `setup retry` breadcrumb at
    `/api/logs/previous`.

70. **The health gate cannot tell a dead network from a dead backend** — the
    known cost of closing item 69, worth fixing before the watchdog is ever
    defaulted on. With `watchdog.enabled`, a backend outage longer than
    `3 × poll_interval` (90 s by default) resets the device, and keeps resetting
    it every ~100 s until the backend returns. MicroPython showed the error
    screen and sat there. The device recovers on its own either way, so this is
    a nuisance rather than a hazard, and it only affects units whose owner
    deliberately enabled the watchdog.

    The fix is to gate on *reachability* rather than on poll success: record a
    timestamp whenever the backend answers at the HTTP layer **at all**,
    including a 500, because an answer proves the link works — and let only that
    clock feed the "backend unreachable" half. A poll that fails to decode, or
    fails with an HTTP status, would then keep the device alive; only a
    transport failure (DNS, connect, timeout) would eventually starve it. That
    is a small change in `poller.rs` where errors are recorded, plus one more
    atomic in `Health`. Left undone because the gate as specified in `Health`'s
    docs is the one that was reviewed and agreed, and changing it quietly while
    implementing it would have been the wrong way round.

    **CLOSED 2026-08-08, approved after the failure recurred live.** The gate
    now keys on `Health::since_answer_s` — seconds since anything answered at
    the HTTP layer — and the failure streak is no longer an input to it. The
    streak still counts and still raises the error screen at `MAX_FAILURES`; it
    just never starves a watchdog.

    **"Answer" means the HTTP layer, not TCP, and that was the one real design
    question.** A refused connection is in principle equally good evidence of a
    live link. It is not usable evidence here, for two reasons found by
    measurement rather than argument: `api_client`'s own comment from task #11
    records that embassy-net answers `ConnectionReset` for a refused connect and
    an exhausted socket pool alike, so `Transport::Connect` already cannot tell
    them apart — and the task #12 drill that pointed `api.url` at a *closed
    port* produced `Timeout`, not a connect error at all. A gate keyed on
    "refused" would therefore have starved in precisely the case it was written
    to exempt. Against the deployed backend the distinction is nearly vacuous
    anyway, because a dead app behind Fly's edge answers 502. The residual — an
    `api.url` typed to a reachable-but-refusing address reads as link death — is
    a misconfiguration, is visible on the error screen, and the watchdog is
    opt-in.

    Drilled in both directions with the streak deliberately on the wrong side
    each time: 404s from the real backend reached a streak of **19**, nearly 4×
    `MAX_FAILURES`, and were fed throughout with no reset; an unroutable address
    starved at a streak of **2**, well below it. Transcripts in PARITY.md.

    **Revised 2026-10-14: the gate keys on waiting, not silence.** "Seconds
    since anything answered" was wrong the other way, and only the gate being
    opt-in hid it: a poller that asks nothing reads exactly like a link that
    answers nothing, and three supported states ask nothing for longer than
    three poll intervals — an empty slate on any rotation over twice the poll
    interval (every day without a game), no sports enabled, and an `api.url`
    that does not parse. Found while making the gate mandatory on fleet builds
    (item 69's 2026-10-14 note), where each would have been a reboot loop. The gate
    now reads `Health::unanswered_s` — how long the oldest request that
    actually left the device has gone without any HTTP answer — from
    `scoreboard_model::poll::LinkClock`. Everything above about *what counts as
    an answer* stands unchanged: a 404 or a 500 still clears the clock. The
    `since_answer_s` clock survives only for the OTA confirm. The cost, written
    down on `gate`: a poller wedged outside a request is no longer caught, and
    the poll loop has no such await left to wedge on.

72. **`probe-rs run` reports "Exception" on a device that is running fine** —
    a bench-workflow trap that cost an hour during BACKLOG 70 and will cost the
    next person the same unless it is written down. Symptoms: `probe-rs run`
    prints `Firmware exited unexpectedly: Exception`, then
    `UNWIND: Tried to unwind RegisterRule at CFA = None`, then a backtrace
    naming plausible-but-unrelated code (a football renderer frame and a
    reqwless `unreachable!` in one case, both innocent). Killing a backgrounded
    `probe-rs` mid-operation seems to make it more likely, and it leaves the
    core halted afterwards, so the device really is dead *until the next flash*
    — which is what makes the false positive convincing.

    **The oracle is HTTP, not probe-rs.** `curl /api/status` answered within ten
    seconds on a build that `probe-rs run` had just declared crashed, twice. Two
    corroborating checks that cost nothing: the boot line
    `supervise: stored record: …` will still name the *old* breadcrumb if no new
    panic was recorded, and a genuine panic always leaves one — so
    "probe-rs says Exception but the breadcrumb has not changed" means the
    firmware did not panic. Prefer `probe-rs attach` for observation and reserve
    `probe-rs run` for flashing; never background it and never `TaskStop` it.


73. ~~**Better auto-brightness algorithm**~~ — owner request, 2026-08-08.
    **CLOSED by task #19, 2026-08-09**, design approved by the owner after the
    old-curve hardware sweep was banked as the parity baseline. The gate held:
    nothing landed until there was a recorded "before".

    What shipped is a new pipeline, not a tuning pass —
    `crates/scoreboard-input/src/brightness.rs`, written up in PARITY.md's
    *Post-parity divergences*. Lux → EMA → log curve to a **perceptual** `B` in
    [0,1] → additive clamped bias `B + (pref−50)/50` → asymmetric ramp on `B`
    (1.5 s up, 8 s down) → `duty = 0.05 + 0.95·B³`. Three of this item's five
    avenues are in it: the perceptual mapping (a cube, from CIE L\* and
    Stevens, rather than CIE's own piecewise form — the knee is below the duty
    floor, so it would be arithmetic nobody could see), the asymmetric
    response, and, indirectly, the hunting complaint: the ramp asymmetry plus
    the EMA leave nothing fast enough to hunt, so no deadband was added and no
    hysteresis state exists to get stuck in.

    The real reason it was worth doing was none of the five, and only became
    obvious once the numbers were on the bench: **the dual lerp's knob strength
    depended on the room.** Preference 25 sat 0.475 below auto at 300 lux and
    0.143 below it at 9 lux — the same slider, a 3.3× different amount of
    change — so a setting found in a lit room quietly lost two thirds of its
    authority after dark. An additive bias in perceptual space is the same step
    everywhere it does not clamp, and that property is host-tested.

    **Still deliberately absent, and no longer worth an item:** auto-ranging
    integration time and the Vishay high-lux correction polynomial. Both only
    matter above ~1,900 lux, where the sensor saturates, and the curve has been
    flat since 300 lux — they would change a number nothing reads. The
    VEML7700 gain table stays pinned including its two wrong-vs-datasheet
    cells; the driver is untouched by this change.

    Bench work outstanding (task #19, after the owner flashes): re-run the
    thumb/flashlight sweep and a 0/25/50/75/100 preference ladder against the
    banked baseline.

74. **Config storage write-granularity (owner asked: "minimize flash wear —
    can we drop JSON?")** — analysis 2026-08-08; the wear half is already
    solved *by construction* and the item exists so nobody re-solves it.
    The store is `sequential-storage`, embedded Rust's append-only flash map
    — the thing the owner half-remembered (its MicroPython cousin is
    littlefs's dynamic wear leveling). A save never rewrites in place: it
    appends to the current 4 KB page; a page is erased only when the 980 KB
    / 245-page region wraps. The math: a 942 B JSON document = ~4 saves per
    page ≈ 980 saves per full-region cycle; at the flash's 100 K
    erase-cycle rating that is ~10⁸ saves, i.e. **~27,000 years at ten
    config changes a day**. JSON's cost is bytes-per-append, not rewrites —
    and it buys the schema-evolution story (serde defaults *are*
    `config.py`'s deep merge; task #12's decision), where a packed format
    (postcard) would make every added field a versioned migration to gain a
    ~4× improvement on a meter that reads "geological". The genuinely
    interesting refinement if write volume ever grows (e.g. sticky prefs
    written per button press): **per-field keys** — the map is built for
    many small records, so a brightness tweak would append ~16 B instead of
    942 B (~60×). Trade-offs to work through at that point: boot assembles
    the config from N keys, `reset-network` becomes key deletion rather
    than document rewrite, and the one-flash-write-per-PUT-batch property
    needs restating per key.

85. **The firmware does not answer ICMP echo** — found 2026-08-09 while
    verifying mDNS: `ping scoreboard.local` resolves the name (mDNS working)
    but the echo times out; MicroPython's lwIP replied. Name resolution and
    HTTP are unaffected, so this is cosmetic — but ping is exactly the "is it
    up?" check a guest tries first, and a timeout reads as "down". smoltcp
    can answer echo; check what embassy-net needs (an ICMP socket or a
    feature) and wire it. One evening, low priority.

## Backend

14. **Per-device API keys** — comma-separated key list in backend config →
    `HashSet` lookup; enables revoking one friend's device. ~20 lines.

## Frontend

23. **Settings-page render jank** — during the 2026-07-06 audit, Chrome's
    CDP screenshots of the settings page intermittently timed out
    ("renderer frozen") and the page occasionally painted blank/partial.
    No console errors. Persisted after the cleanup (buffered sliders,
    visibility-gated polling), so likely CDP-screenshot-specific; profile
    long tasks if a real user ever reports it.

24. **Page serving stalls under concurrent load** — observed 2026-07-06
    evening (4 live games rotating + browser tab + parallel curls): the
    51 KB bundle usually serves in 1-3 s, but occasionally stalls
    mid-transfer indefinitely (34 KB then nothing). Same lwip
    constraint family as item 18 (~4 sockets, small pbuf/memory pools) —
    concurrent inbound connections can starve an in-flight send. Bounded
    now by microdot's 60 s connection reaper. If it annoys: instrument
    with a serve-duration log line, consider raising
    `Response.send_file_buffer_size` (2 KB → 8 KB, fewer awrite
    round-trips), or serve with `Connection: close` semantics sooner.


---

## Phase 4 (OTA integration) — what it left open

75. **The DFU hash has never been timed on hardware, and one design turns on
    it.** `scoreboard_ota::verify` does not use embassy-boot's
    `verify_and_mark_updated` because that call hashes through a hardcoded
    two-byte buffer inside a single blocking call, and the bootloader's 8 s
    watchdog cannot be disarmed — an overrun is a reboot loop on every update.
    The app hashes with a 4 KB buffer instead and logs
    `ota: hashed N bytes of DFU in M ms` at ERROR. **Drill day reads M**
    (`firmware-rs/DRILL.md` step 1). If it is well under 8,000 ms the design
    has margin and the note stands as recorded; if it is close, the boot
    sequence needs a second look, because 4 KB is already ~30× fewer flash
    reads than the path that was rejected.

76. **Swap time at a real image size is a budget, not a measurement.** The
    spike measured ~5 s with *mostly-erased* 1.5 MB partitions and said time
    scales with content. The shipping image is 1.06 MB of programmed flash, so
    BUDGET.md carries 35–70 s of dark panel as an estimate. Drill day replaces
    it with a number.

77. **The 600 s confirm deadline has only ever been reasoned about.** The
    health gate confirms a trial image on the weaker evidence — boots, renders,
    provisioned — if no backend answer has arrived in ten minutes, because an
    unconfirmed image is *armed*: it reverts at the next unrelated power cut,
    days later, and the owner sees an unexplained downgrade. Nothing has ever
    exercised the path. `DRILL.md` step 6.

78. **`/fw/*` sends its API key in cleartext.** Unavoidable given SPEC §8's
    removal of device TLS, and mitigated by `APP_FW_API_KEY` being a *different*
    key from the MicroPython fleet's — so the exposure cannot reach `/app/*`,
    and what it buys is a download that is worthless without the signing key.
    Worth revisiting only if the artifacts ever stop being freely downloadable
    in principle, which they are today.

79. **No NSEC for AAAA.** `scoreboard_portal::mdns` answers A and stays silent
    on AAAA rather than sending a negative response saying "I own this name and
    have no IPv6". Correct behaviour is silence-then-retry from the resolver;
    a strictly-conforming responder would save a fraction of a second on the
    first lookup. Related to item 18.

80. **No known-answer suppression in the mDNS responder.** A query may carry
    records the asker already holds, and RFC 6762 §7.1 says a responder should
    stay quiet if its copy is not materially fresher. Skipped: the cost is one
    redundant 66-byte datagram per query for one record, against parsing the
    answer section of every query on a busy multicast group.

81. **The signing key exists in exactly one place.** `backend/.fw-signing-key`,
    gitignored, on one machine. Losing it means every deployed unit needs a
    physical flash before it can ever be updated again — the public half is
    compiled into each image. It needs a backup somewhere outside this
    repository, and rotating it later is a two-release dance
    (`app/src/ota/key.rs` documents the order).

82. **`publish-fw` does not gate on a clean tree.** It warns and stamps
    `-dirty` into the version, which is visible in `/api/status` and in every
    request log line, but it will still publish. Deliberate — a bench cycle
    against the staging channel should not need a commit — and worth
    reconsidering if `--channel stable` ever runs from anything but CI.

83. **A finer toast dim ladder is now affordable** — deferred by task #17,
    2026-08-08, after the 60 FPS change turned out *not* to need it. The fade
    steps every 50 ms off the wall clock, not once per frame, so it was never
    frame-coupled: 60 FPS shows the same four rungs (7/8, 3/4, 5/8, 1/2) for
    three frames each instead of one, over the same 150 ms in and 150 ms out.
    `tests/screens.rs::the_toast_fade_takes_the_same_time_at_any_frame_rate`
    pins that, and `toast::FADE_STEP_MS`'s docs say why the coincidence looks
    like coupling.

    What *is* newly available is resolution: 150 ms is now nine frames rather
    than three, so a finer ladder would actually be seen. The ceiling is the
    dim's arithmetic, not the frame rate. `Canvas::dim` is a masked shift-add —
    `w>>1` plus optional `w>>2` and `w>>3` — which spans 1/2 to 7/8 in eighths.
    Since BACKLOG 115 it runs on eight-bit channels (per-byte masks `0x7F`,
    `0x3F`, `0x1F`), which moved the ceiling: a `w>>4` term (`0x0F` a byte)
    doubles the ladder to eight rungs in sixteenths and a `w>>5` term (`0x07`)
    to thirty-seconds, both without the tint the RGB565 masks forced (there,
    1/32's mask kept only the 6-bit green channel).

    Eight rungs over eight frames is 133 ms against today's 150, which is the
    natural landing spot. `toast_lock` and `toast_spinner` are in the golden
    corpus at `t0`, where rung 0 would go from 7/8 to 15/16 — since the goldens
    became Rust-owned (2026-10-01) that is a re-bless and a PARITY.md
    divergence entry, no longer an accepted-diff class.

84. **60 FPS narrowed the flip/load tearing window, and nobody has looked at
    the panel while it was narrow** — found by task #17's audit, 2026-08-08,
    computed rather than observed. `Hub75Driver::flip` swaps the framebuffer
    pointer, but the data-control DMA keeps scanning the old buffer until the
    next panel frame boundary, and the old buffer is what the next
    `load_rgb888` writes into. Safe while the gap between a flip and the next
    load exceeds one refresh period: at 120 Hz that is 8.3 ms against 48 ms of
    gap at 20 FPS and **15 ms at 60 FPS**. Still clear by 6.7 ms, and the
    margin was 40 ms.

    Two things follow. First, at 60 FPS the condition fails if the configured
    `target_refresh_rate` drops below roughly 66 Hz — which is a value the
    config accepts and the settings form offers, where at 20 FPS it would have
    taken about 20 Hz to get there. Second, the whole thing is arithmetic from
    a comment: nobody has put a camera on the panel at 60 Hz refresh and 60 FPS
    render to see whether the tear is visible or whether the BCM scan makes it
    moot. Do that at drill day — it is one config PUT and a look — and if it
    tears, the fix is a refresh-rate floor in `scoreboard-config` rather than
    anything in the driver.

86. **CLOSED 2026-12-22 on the branch `slate-release`, unreleased — the games
    list carried no team abbreviations, which cost the crest warmer one
    detail fetch per game** (found by task #18, 2026-08-09). List version 3
    carries both teams in each game's row, so `prefetch::Warmer` reads them
    from the slate; the probe fetch and `WarmIndex` are gone, and a converged
    board still makes no requests. In their place is a record of up to eight
    crests that keep failing. The rows have a pool of their own (64 of them,
    `slate::MAX_ROWS`), and the abbreviations are not on `SlateEntry`, which
    shrank to 16 bytes. A game without a row is not warmed: its crests are
    fetched when the board reaches it.

87. **The OTA verify reads-and-hashes at ~103 KB/s, and nobody knows which
    half is slow.** Drill day measured the DFU walk at 10,635 ms for 1.09 MB
    (4 KB chunks through `BlockingPartition` + software SHA-512 at
    opt-level 3). The fed-chunk loop makes the duration harmless, so this is
    curiosity with a payoff only if verify time ever matters (fleet-scale
    OTA windows): profile whether
    the flash read path (driver overhead vs. a straight XIP memcpy) or the
    64-bit-arithmetic hash core dominates, and whether the RP2350's SHA-256
    accelerator plus a scheme change could collapse it. Wants a bench probe
    session, not a refactor on a hunch — benchmark before touching it.

88. **The staging pair keeps a second stopped machine that serves stale
    manifests for ~20 s after every deploy.** Fly's rolling deploy plus the
    auto-start spare meant three separate drill runs read `current` from a
    machine still holding the previous image; DRILL.md now documents the
    wait-and-retry, but the right fix is one of: pin staging to a single
    machine (`fly scale count 1` is its steady state anyway), or gate the
    deploy on both machines reporting the new release before `publish-fw`
    declares success. Prod has the same topology and the same window.

89. **`POST /api/check-update`'s 20 s patience loses the race with the
    poller's 30 s tick.** First answer after a quiet stretch is
    `{"status":"updating","message":"The check is still running"}` — the
    handler gave up waiting, not a verdict, and the SPA shows it as if an
    update were in flight. Either the handler waits one full poll interval
    (bounded by config, not a constant), or the poll loop wakes on the
    request signal instead of meeting it at the next tick — the second is
    nicer and the signal is already there.

90. **mDNS resolution dies minutes after boot while unicast keeps working —
    diagnosed to the answer leg, not the responder.** Drill-day probes
    (2026-08-16, all against the live unit): unicast A queries answered
    instantly, QU-flagged queries answered instantly, a group-addressed
    query from the desktop answered instantly — but Windows and iOS
    resolvers both go blind after the device has been up a few minutes,
    reboots buy a short grace window, and the symptom predates the Rust
    firmware ("mDNS from this PC flaky" in the July notes). The responder
    replies *multicast* to source-port-5353 queriers, and that
    device-outward multicast leg is what the AP stops distributing;
    cross-band phone queries may additionally never arrive. cyw43 power
    save is already off; embassy-net's `multicast` (IGMP) feature is
    already on. First lever is the ROUTER (IGMP snooping / multicast
    enhancement toggles — check for a missing IGMP querier on the LAN).
    Firmware follow-ups worth doing regardless: (a) answer AAAA queries
    for our name negatively (NSEC per RFC 6762 §6.1) instead of ignoring
    them — phones ask A+AAAA and hang on the dangling half; (b) periodic
    unsolicited announcements (§8.3) plus a periodic leave/rejoin of the
    group to re-emit IGMP reports, which refreshes snooping tables even
    on querier-less networks. Probe scripts in the 2026-08-16 session
    scratchpad; the `dev.toml`-era note "mDNS from this PC flaky, use the
    IP" is this bug.

    **(a) and (b) LANDED 2026-08-22** — live rx logging on the seated
    unit pinned the mechanism exactly as diagnosed (group traffic stops
    reaching the station minutes after the boot-time join; the responder
    itself was never wrong), and the keepalive + announcements held
    resolution alive at 15+ minutes uptime, triple the old death window,
    with a full page fetch by name. What remains open here: the router
    lever above (a proper IGMP querier would make the keepalive
    belt-and-braces instead of load-bearing), and a separate desk-PC
    path quirk found the same day — the bench PC's ICMP and unicast UDP
    to the device vanish while its TCP flows; harmless to users
    (resolvers ride multicast) but worth remembering before trusting a
    ping from that machine.

91. **Smarthome support.** Owner wish-list (2026-08-16, no spec yet): let the
    scoreboard participate in the house's smart home — the obvious shapes are
    Home Assistant discovery, MQTT state/command topics (power, brightness,
    current game), or both, and the right one is a design conversation before
    it is a crate choice. It adds always-on outbound connections to the same
    radio and RAM budget the poller uses. DECIDED in part (owner, 2026-08-16):
    its headroom is reserved — ~1 socket + 10–15 KB, folded into item 94's
    re-earn target — and the design conversation itself stays deferred.

92. **Sensor and input state in the frontend.** Surface what the hardware
    already knows on the settings SPA: the VEML7700's live lux reading (and
    the brightness the auto-dimmer derived from it), plus button state /
    last-press info. The device side is nearly free — the values sit in
    atomics already read by the auto-brightness and input paths — so this is
    mostly a `/api/status` (or new endpoint) field addition plus SPA work.
    Pairs naturally with 93.

93. **Frontend cleanup pass.** Owner-reported polish debt (2026-08-16):
    certain items are not centered — modals especially — and some config
    items should be removed outright. Needs an inventory pass over the SPA
    with the owner pointing at offenders before any code; fold 92's additions
    into the same pass so the layout is reworked once.

94. **RAM headroom: re-earned to 42.7 % (2026-08-17); one residual call is
    the owner's.** The re-earn came entirely from the two structural levers
    the `-Zprint-type-sizes` walk exposed, with zero product cost: the flat
    HTTP dispatch (`routes.rs::Dispatch`, -7,360 B) and picoserve's
    select-duplication fix (fork `dgrantpete/picoserve`
    `perf/select-by-ref`, -25,408 B; upstream PR held pending outward
    contact, the picojson pattern; drop the app's `[patch.crates-io]` when
    a release carries it). Statics 337,712 -> 304,944 B; per-connection
    HTTP arena 22,080 -> 13,888 B, of which 8,552 B is buffers. The
    product levers (Store fold 2,848 B, crest pool halving 18,432 B) were
    priced and deliberately NOT taken. Residual: headroom beyond the 40 %
    floor is 14,544 B, which covers item 91's smarthome reservation at the
    10 KB reading and is 816 B short at 15 KB. If that forces a lever, the
    Store fold is the cheapest but couples the state machine to the
    cross-core channel (BUDGET's own caution); the ring log at 200 slots
    (28,812 B) is the biggest untouched line whose size is a product choice.
    Decide when item 91 is designed, not before.

96. **Parse-perf follow-ups after the tokenizer lever landed (2026-08-17
    afternoon).** The SWAR scan was pulled and validated (fork branch
    `perf/tokenizer-swar-scan`: `ca799df` + the `ram-exec` feature
    `8fb8a76`, stacked on the batched drive; pushed 2026-08-17 evening) — host
    3.1×, silicon 1.3–2.5× with `ram-exec`, full story and tables in
    `firmware-rs/PARSE-PERF.md` (history: the on-device parse went with
    direct mode on 2026-11-08, and `ram-exec` for the firmware with it).
    What remains in its orbit:
    (a) ~~push the fork branches upstream~~ DONE 2026-08-17 evening (PR
    #99 stacked on #98; SWAR offered as follow-up; ram-exec held — item
    97); the root `[patch.crates-io]` git pin moves to a release when one
    carries the fixes;
    (b) the FCS missing-`alternateColor` events that drop real games from
    the college board — live, since the backend runs the same extractor (a
    fallback color would show them — behavior change, owner's call).

97. **Open-source stewardship ledger (owner-requested, 2026-08-17).** What
    this project carries from the community and what it owes back, kept
    current so the debts don't rot.
    *Outstanding upstream:* picojson issue #97 + PR #98 (lifetime fix, open)
    and PR #99 (batched drive, stacked on #98, filed 2026-08-17 with
    measurements and reproduction); the SWAR tokenizer branch
    (`perf/tokenizer-swar-scan`) is pushed and offered in #99's body as a
    follow-up once #99 settles — keep the PRs watched and rebase promptly
    when the maintainer engages. The `ram-exec` feature is deliberately NOT
    in the upstream stack: it expands API surface, so gauge interest with an
    issue after the perf PRs land rather than growing the stack.
    *Standing debts:* drop `[patch.crates-io]` pins when releases land —
    picojson (root `Cargo.toml`) after a release carries #98/#99; picoserve
    (`firmware-rs/app`) after the next release
    (upstream fixed the select duplication independently on development,
    47be022 — no PR owed there, and the near-miss is the lesson: **check the
    default branch before filing**).
    *Practices that make us good guests, learned this phase:* measure before
    proposing and put the numbers plus reproduction in the PR body; run the
    upstream suite AND a downstream corpus before asking for review; respect
    upstream policy over local preference (deny(unsafe_code) → pin-project,
    not an unsafe block); keep each PR a refinement with one idea; label
    stacked PRs as stacked; file the issue before the PR when the change is
    a judgment call rather than a defect.

99. **Events as content: download a clip once, play it from flash (owner
    direction, 2026-09-30).** Today every event is a firmware release, because
    clips are embedded. The shape agreed on: the backend publishes events
    (window + signed clip, the `/fw/*` ed25519 key), the device fetches a live
    event's clip once into a dedicated flash region, verifies it, and plays it
    from there with the existing `Clip`/`EventPlayer` unchanged. Rejected for
    real-time streaming: the one HTTP client's 1,536 B receive window caps
    throughput at window ÷ RTT (~31 KB/s measured to iad) against a clip that
    averages ~25 KB/s, it would starve polling for 13 s every play, and a
    Wi-Fi blip freezes the panel mid-clip. Rejected for on-device procedural
    generation: every event becomes firmware code, and the particle state
    alone eats a real share of the ~14.5 KB RAM headroom. **The hard part is
    the region:** the only space large enough is inside the 980 KB storage
    partition, and `sequential-storage` erases the whole map — config, Wi-Fi
    credentials and all — if its range changes under it (`storage.rs`
    `reset_region`). Needs a migration that reads every key under the old
    range and rewrites it under the new one, power-loss-safe, drilled on the
    bench before any fielded device takes it. Targeting a single friend's
    unit wants `X-Device-Id` on the events request (today only `/fw/*` and
    `/time` send it).
101. **Back off the link-silence reset when the internet, not the Wi-Fi, is
    down (2026-10-14).** Since the health gate became mandatory on fleet
    builds (item 69's 2026-10-14 note), a unit whose router is up but whose
    internet is not — an ISP outage, or a network that blocks the backend —
    starves, resets and rejoins about every two minutes until it returns:
    every request it sends goes unanswered, and from the device that is
    indistinguishable from the radio having fallen off the network, which is
    the failure a reset does fix. It recovers on its own the moment the
    internet does, so this is a nuisance (the startup sequence every two
    minutes, a breadcrumb write per reset) rather than a hazard. The shape
    worth building: count consecutive `LinkSilent` resets in the breadcrumb
    cell (it already survives a watchdog reset) and stretch the gate's
    patience per consecutive reset — doubling, capped near 30 minutes — so a
    radio wedge is still caught on the first lap and an outage costs a reset
    every half hour instead of every two minutes. Host-test the schedule
    beside `poll::gate`.
102. **A final hockey game's summary is refetched every cache window
    (2026-10-15).** D3 fetches the per-game summary for finals too, because
    the summary's boxscore is the reliable shots source there (NHL.md §3.3:
    185/188 sides against the scoreboard identity's 151/188). But a final
    summary is 470–630 KB, it no longer changes, and the JSON cache keys
    freshness off ESPN's short max-age — so every device poll of a final in
    rotation costs the backend another full summary fetch, all for two
    numbers. Fits today (one cache slot per game, measured in
    `JSON_CACHE_CAPACITY`'s note), but it is the one hockey cost that scales
    with how long finals stay on screen. The shape: once a game's scoreboard
    state is `post`, cache its summary for minutes rather than seconds (the
    stars come from the scoreboard, so nothing on the final screen waits on a
    fresh summary). Measure the upstream bytes before and after. **Smaller
    since 2026-12-22, on `slate-release`, unreleased:** a unit asks for the
    card of a finished game when it opens and then every five minutes
    (`poll::SETTLED_POLL_MS`), not at every poll, so a board left on a final
    causes a tenth of these fetches. The backend's cache is as it was.

Items 102–106 are the cross-sport cleanups `firmware-rs/NHL.md` §7 found
while designing hockey and kept out of the NHL change (D8). Each is its own
reviewed change.

103. **Snapshot views as a sum (NHL.md C3).** Every sport's view lives in
    the snapshot side by side, though only one is ever shown: 3,760 B a
    snapshot (the NBA's court screens added 640 B on 2026-11-08, five dead
    fields gave back 88 B on 2026-11-09; 3,224 after hockey's 400), and four
    copies resident (three channel slots and the `Store`). The NBA live view is the largest at 496 B, the 128-make
    ring 385 B of it. An enum would make the `Mode`/view pairing
    unrepresentable when wrong, and save the difference between the sum and
    the largest view, four times over. Measure first; take it only if RAM
    wants it.
105. **Shootout markers for soccer penalties (NHL.md C5).** Soccer shows only
    "PENS". Hockey's shootout marker row is sport-neutral and could carry the
    kick-by-kick sequence, which needs the penalty sequence from the soccer
    summary.
106. **`GameDetail` boilerplate (NHL.md C6).** `game_id()` and
    `abbreviations()` in `scoreboard-model`'s `feed.rs` are 15-arm matches
    now, five sports by three states. A shared header accessor per sport
    module would make them 5.
107. **CONDITIONAL — a final "decision line" (NHL.md C7).** Only if D2 ever
    flips to the cycling final (the line score with a cycling stars line):
    the same line would serve MLB's W/L/SV pitchers, since ESPN's
    `featuredAthletes` exists there too.
108. **An identify blink from the settings page (2026-11-06).** The LED
    vocabulary (SPEC §12, `scoreboard_model::led`) encodes state; it has no
    way to answer "which unit is this one" with several boards open on a
    bench. The shape that fits the design: a `POST /api/identify` that
    signals `led::run`, which plays a look none of the five states use for
    ten seconds and then returns to the facts. One `Signal`, one look, and
    no new owner of the control handle — the task already holds it. Worth
    building the first time two boards are open at once, not before.
109. **Core-1 stack high-water is 7,060 B of 8,192 with NHL content
    (2026-11-06).** BUDGET's "Core-1 stack" row says 3,348 B (41 %),
    measured in August over real MLB data before hockey existed. The first
    board measured since the NHL release — a bare Pico 2 W on the standalone
    dev build at main plus the LED change, which touches core 0 only —
    reported `core1_stack_used` 7,060 B (86 %) within twenty minutes of
    boot, stable across samples, with MLB off-season and a rotation of three
    NHL games spanning live and pregame screens. That is 1,132 B of margin
    on a core whose overflow faults at MSPLIM rather than corrupting the
    framebuffers, so it is a crash waiting on a deeper frame, not silent
    corruption — but the number nobody re-took after hockey. Find the deep
    frame (the hockey live or pregame renderer is the obvious suspect; the
    QR encoder's setup screen was already the known deepest and still is not
    in that rotation), re-measure per screen on the bench by bisecting
    enabled sports, and trim it before raising `CORE1_STACK_BYTES` — RAM
    headroom is already under the 40 % rule (BUDGET 94).
110. **RESOLVED 2026-11-07 — the lower half of the bench panel flooded blue
    at the handoff.** Root cause: a wrap wire on the Rev 3 bench adapter
    landed the panel's B2 line on GP22 (header pin 29) instead of GP21 (pin
    27), one position over with only GND between. GP22 is button B, whose
    driver puts a pull-up on it the moment the station arm spawns it, so the
    panel's blue input sat on the reset-default pull-down through boot and went
    high exactly at the mode switch. Two Picos, the firmware A/B and the diag
    harness (black frame, zero B2 bits in the planes, lower half still blue)
    all pointed below the pack before the owner found the wire. Resoldered;
    clean since. The original write-up follows for the method.
    Originally: On the Rev 3 bench rig with one 64x64 panel, the lower
    half (rows 32-63, the B2 lane on GP21) turns solid blue the moment the
    network phase ends and stays blue, on two different Pico 2 Ws running
    the same standalone LED build, while the boot screen before it renders
    the same lane correctly. Ruled out so far: the Pico (two boards, same
    symptom), the missing second panel (it only selects which half is
    visible), and content (the boot screen's lower-half lines are white and
    carry blue without flooding; the default palette is all white, see item
    111). Not yet separated: this build versus main (the pre-change main
    build ran on the first board for ten minutes reachable, but nobody was
    watching the panel), a one-off corruption of the packed frame or the
    fused pack tables at the handoff, PIO/DMA state, and a marginal B2
    connection on the adapter or ribbon that something at the handoff
    disturbs. Same evening's two network drops on the fresh board, LED frozen dark,
    were not the radio: they were BACKLOG 113, tripped by the gamma probes
    this very investigation sent. Tooling now exists for this: the `diag` feature
    (SPEC §12, `app/src/diag.rs`, `tools/diag.py`). The first experiments
    to run, in order: boot into the harness, `pattern black` then
    `lanes black` (a non-zero B2 count with a black frame is the pack or
    its buffer; zero with a blue panel is the wire); `pattern lower_blue`
    then `shot`; `led 200 50` while watching the lower half (does radio
    command traffic flood it?); and a long `pattern black` soak to see
    whether the flood arrives on a timer rather than at the handoff. Then
    the ribbon's B2 conductor and the adapter's GP21 joint, by hand.
111. **Configured UI colours did not survive a reboot — FIXED on main
    2026-11-07, unreleased.** `DisplayUpdate::boot` sends `ui_colors:
    false` and only `PUT /api/config` ever published the palette, so every
    boot drew `UiColors::new()`'s all-white defaults until the next settings
    save. `main` now seeds the `Store` from the stored config before the
    first publish. Ships with the next release; the friend's unit has been
    showing default colours on every boot since the Rust migration.
113. **FIXED on main 2026-11-07, unreleased — a config save could deadlock
    both cores, and a `power` gamma did so every time.** `config::persist`
    ran the flash write inside `config::with`, a critical-section mutex, so
    core 0 held spinlock 31 for the whole write — including embassy-rp's
    `pause_core1`, which parks core 1 through the SIO FIFO and waits for the
    echo. Core 1 can only echo from its FIFO interrupt, can only take that
    interrupt outside its own critical sections, and can only leave one once
    the spinlock is free: if core 1 was entering a critical section as the
    write began, both cores spun forever, no fault, no panic, no reset.
    Selecting `power` made it certain because its 27 ms LUT was also built
    inside the lock, queueing core 1 behind it so that it reached its next
    `defmt` call exactly as the save started. Found with the probe: GDB showed
    core 0 in `pause_core1` under `config::with` and core 1 in
    `critical_section::acquire` under `apply_settings`, LOCK_OWNER = core 0.
    Fix: `persist` serializes under the lock and writes outside it;
    `DisplayUpdate::plan` reads under the lock and `Planned::expand` builds
    the LUT after. The fleet has carried the rare form of this since the
    Rust migration; a settings save that happened to land on one of core 1's
    critical sections would have frozen the unit until a power cycle.
114. **OPEN — a downgrade install's trial boot stalled dark on the bench
    (2026-11-08 UTC).** While validating the 2026.11.07 release, the bench
    unit on the new image checked prod before the deploy, found October's
    version string and installed it (the OTA rule is an exact match in
    either direction). Download, verify and swap completed; the trial boot of
    2026.10.15-a5fa0d5 then sat dark with no network for ten minutes, no
    breadcrumb, both cores executing app code and the state partition still
    reading "swap". A probe reflash cleared it, and the forward path
    (October client installing 2026.11.07, trial, confirm at 30 s) then
    passed cleanly, which is the path the fleet takes. Not reproduced yet.
    Candidates: the October image's trial under a bootloader built from
    today's main (the boot crate's pins are unchanged, but confirm), or a
    DFU partition holding the standalone image's leftovers from the probe
    sessions. Reproduce on the bench with two published versions before
    treating the backward path as safe, and consider refusing a downgrade in
    `scoreboard_ota::decide` unless the channel says so.

117. **The NBA pregame's injury line (NBA.md D10, deferred).** The mockups
    showed "OUT: GILBERT, NEWELL, LANDALE (ATL) DEMIN (BKN)" as the info
    cycle's second line; it needs the 122 KB pregame summary per game per
    cache window (`injuries[]`), which the backend does not fetch for
    pregames. Today the second line is the scoreboard's note and, in the
    playoffs, the series. Decide whether the line is worth the fetch once
    the court screens have run a while.
118. **Extractor helpers shared by hockey and the NBA (NBA.md C7, C10;
    DESIGN.md ruling 15).** `hockey.rs` and `nba.rs` each carry a per-team
    `Pool`, a `side_of` lookup, a `code` parser and an "eligible play"
    filter (goals and penalties; stoppages and news). Promote them into
    `common` now that the second lane exists; the backend's quirk → message
    match grows with every lane and could become a method on `Quirk`.
119. **NBA corpus — the states the first night did not have (NBA.md §6.0).**
    `double_overtime` (a live period-6 body), `final_no_leaders` (0 of 372
    post rows lacked them), a live playoff body (`series` and a game-number
    headline), a live NBA Cup body for the pregame's second line. Pull them
    from the collector's first fortnight of NBA summaries (from 2026-11-08)
    by `backend/testdata/basketball/nba/PROVENANCE.md`'s method, and re-check §2's
    counts against it. The list's `2OT` waits on the same double-overtime body
    (2026-12-22): until then no real game in play has been seen to produce it.
120. **Crests at eight bits — what BACKLOG 115 left (2026-11-08).** The
    drawing surface is RGB888, but the 32-slot crest pool is still RGB565
    (36,864 B) and the blit widens each crest by bit replication, which keeps
    every crest exactly as the panel drew it before. Going to RGB888 is
    +18,432 B for the pool (55,296 B) and a slot-size change in the poller's
    channel and directory; the backend already serves `image/x-rgb888` when
    asked. 115's plan was to re-measure the pool first; BUDGET.md's headroom
    after 115 is 41.0 %, so the pool's growth would take it to 37.5 %, under
    the 40 % rule. Event clips' palettes are the same kind of content: a
    version-2 `.sbev` with three-byte palette entries is the matching change
    there, at most 256 B a clip. Neither is visibly wrong today; take them if
    a crest's banding or a clip's palette is ever noticed on the panel.
121. **Do ESPN's football feeds carry play coordinates? (owner,
    2026-11-09).** The basketball court plots makes from the summary's
    `plays[].coordinate`, and nobody has looked for a football equivalent:
    where a play starts and ends on the field, in yards or in x/y. Look in
    the NFL and college-football summaries (their drives and plays) and the
    core API's plays resource, over a live game and a final of each league.
    Football collects scoreboards only today (`infra/config/targets.yml`
    has no `follow_summaries` for `nfl` or `ncaaf`) and the backend's
    football routes read the scoreboard alone, so this starts from ad-hoc
    fetches or a targets flip. Findings first; a screen that uses them is
    its own design.
122. **One indicator vocabulary across sports (owner, 2026-11-09).** The
    small markers grew one sport at a time: count dots (MLB balls, strikes
    and outs, the NBA's team fouls, hockey's skaters, the start-up Wi-Fi
    attempts), timeout blocks (football's three, the NBA's seven), the
    possession, caption and banner arrow, the clock-warning colour, hockey's
    power-play glow and the NBA's run glow, the BONUS caption. They differ in
    colour (team colour, UI primary or warning), in what an unfilled slot
    looks like (an outlined dot with a dark interior, a dark-gray block,
    hockey's empty fifth skater), in direction (timeouts empty left to right
    on both sides; skater rows run outward from each crest), and in what
    happens near a threshold (MLB's critical-count pulse, the NBA's foul row
    turning red at the opponent's bonus). Decide one rule per dimension and
    apply it everywhere. One rule is agreed already: an unlit slot means a
    known zero (a foul not committed, a timeout burned) and is never a
    placeholder for missing data. Data missing for a poll holds or stays
    dark; data a league never has gets no track at all, and the layout gives
    the space away by league facts, not per-poll presence. Hockey's skater
    dots (123) are the first case under it.
123. **Hockey's skater dots go, once the banner says every count (owner,
    decided 2026-11-09).** Five team-coloured dots sit under each crest all
    game, and friends asked what they mean. Decision: remove them and let
    the banner line carry strength in words, shown only when strength is
    not even. Not yet true: NHL.md §3.4 rule 7 says a power play shows
    "POWER PLAY" plus "a ON d", but the renderer draws only the title and
    the arrow for a power play or an empty net (`game/hockey.rs`
    `situation`) and the count only for a matched "4 ON 4", so today the
    dots are the only thing that tells 5-on-4 from 5-on-3. "POWER PLAY 5 ON
    3" is 17 glyphs and the 73 px line holds 14, so the wording needs a
    rule; the proposal is to name the standard cases and count the rest:
    "POWER PLAY" (5 on 4), "EMPTY NET" (6 on 5), "5 ON 3", "4 ON 3", "6 ON
    4", "4 ON 4", "3 ON 3" (outside the regular-season overtime, as today),
    each with the arrow toward the side ahead in its colour. The banner model
    already carries both counts. Mock the wording, fix rule 7 to match, then
    drop `skater_dots` and give its row away. Icons (a stick, a helmet,
    crossed-out skaters) were considered and set aside: at 5-8 px they read
    as noise and still have to be counted. A separate, evidence-first
    question is an arena-style penalty clock ("MATTHEWS 1:42"). ESPN
    publishes none (NHL.md §2), and §3.4 ruled out rebuilding one because
    coincidental minors and power-play goals break the arithmetic. Penalty
    plays do carry `penaltyMinutes`, `penaltyType`, the player and the
    elapsed clock (behind the 143 placeholder for 10-30 s), and the
    collector has kept NHL summaries with `onIce` since October, so a
    rebuilt clock can be measured against `onIce`'s strength changes before
    anyone designs it. Show it only where one penalty explains the strength,
    and only if that holds on nearly every power play.
124. **College basketball's ledger, derived from plays (NCAAB.md D3,
    2026-11-10).** ESPN publishes zeros for college team fouls, bonus and
    timeouts, so the college band has no tracks (`ledger: false`). A derived
    ledger would count each half's foul plays against the NCAA men's bonus
    (one-and-one at 7, double at 10) and the team timeouts (578, 579)
    against the game's allowance, overtime adding one. It encodes the rule
    book on the backend, and one missed play row miscounts silently for the
    rest of the half, with nothing to check it against: ESPN's own fields
    are the zeros. Revisit if ESPN ever fills them (the sweep would show
    non-zero headers) or if friends ask. The band already keys its layout
    on the league's rules, so turning a ledger on is a rules flip plus the
    extractor lane.
125. **Navy primaries mark faintly on the wood (NCAAB.md C4).** Virginia
    (#232D4B) and Cal (#003262) pass the colour rule, which lifts only
    hue-less darks, so their 2 × 2 makes at 96/256 over the wood (30, 20,
    10), and their key at two thirds, barely read on the panel. Lift by
    contrast against the wood rather than by hue, and pin every corpus
    team's mark contrast in one test, across both basketball leagues and
    hockey's ice.
126. **The rink under the arena camera (NCAAB.md C5).** The court is seen
    through `court::Camera` with pixel-art hoops; the rink is still flat.
    For one look across the two floor sports, fit the camera to the rink's
    rectangle, draw the nets as the hoops are drawn, and reuse
    `tests/court_compile.rs`'s region, trace and knockout tooling, so the
    rink's static pixels become tables in the same way. Goal marks follow
    the camera, as makes do.
127. **The diag build drops off the network under frame pushes (NCAAB.md
    C6).** On 2026-11-09 the bench unit, running the diag build, stopped
    answering partway through a run of `diag` frame uploads, as it had
    once before. A probe sample had core 0 idle in the executor's WFE and
    core 1 still rendering, which points at the radio path, not the CPU.
    That is the field units' "goes dark until power-cycled" signature.
    Reproduce with a scripted push loop, catch the stall over RTT with
    cyw43's state, and see whether the release build can reach the same
    state through its ordinary polling.
    Not a third sample: on 2026-11-10 (the NCAAB vouch) the bench went
    black for 9 minutes at ~03:52 UTC and again for ~20 minutes after an
    OTA reboot at ~04:10, both times with a `probe-rs run` session attached
    or just killed. Each time, the next probe access released it to boot
    normally: 31 s of uptime the first time; the second time the timer
    read 0, held at reset in the bootloader. The debugger held the core,
    not the firmware. Never leave
    `probe-rs run` attached across a reboot, or kill it with `timeout`.
128. **College basketball corpus — what B0 did not have (NCAAB.md §6).** A
    live overtime body (period 3), a technical foul (521) as the flash, a
    delayed game, a live neutral-site tournament body, and a type-91
    placeholder as a summary's newest scoring play. Pull them from the
    collector's college summaries (kept since 2026-11-09 21:13 UTC) by
    `backend/testdata/basketball/mens-college-basketball/PROVENANCE.md`'s
    method, and re-check NCAAB.md §2 against them. The overtime body is also
    what would confirm the list's `OT` for a college game (2026-12-22).
129. **NCAA women's basketball, a third league.** The collector has kept
    `ncaaw` scoreboards since 2026-11-09 21:34 UTC, without summaries. The
    device's rules already fit it: `Periods::QUARTERS`, `CourtLines::NCAA`,
    `ledger: false` (the reason `BasketballRules` is a product type). It
    needs: `follow_summaries` on, a corpus, the frame shift fitted on its
    plays, the flash table pinned from its play types, the extractor's
    regulation at 4, `MAX_SOURCES` 10 → 11, and a menu label, which is the
    owner's call. `LEAGUE_KEY` (40) already holds
    "basketball/womens-college-basketball".
130. **The basketball flash's summary fallback can be old news (found in
    NCAAB.md B7, 2026-11-10).** §3.7 flashes the scoreboard's `lastPlay` when
    its type is eligible, else the summary's newest eligible play, and the
    model flashes any play id it did not flash last, so rotating onto a live
    game flashes that play on its first look. When the newest eligible play
    is old, the first look hides the court behind stale news. In the corpus
    the NBA's `in_progress` flashes a Q1 4:52 "Knicks Full timeout" 18 wall
    minutes after it was posted (now Q2 11:41), and college's `in_progress`
    a "Grambling Timeout" from 15 minutes earlier. College's table is
    sparser (no TV timeouts), so it goes stale more often. Every summary
    play carries `wallclock`, so the extractor could drop a summary-sourced
    play older than a window (the flash's own length, or a few minutes)
    against the newest play's `wallclock`. Check hockey's and football's
    flash sources for the same shape first, since the rule should be one
    rule. The decision is the owner's.
131. **`POST /api/check-update` can answer with the previous check's result
    (found 2026-12-20, releasing 2026.12.21-9c34c54).** `ota::check` signals
    `ANSWERED` at the end of every check, scheduled ones included, and
    nothing clears it. The handler in `http/routes.rs` calls
    `request_check()` and then `wait_for_answer()`, which returns at once
    with whatever the last check left behind, so the settings page's button
    reports an earlier answer while the check it asked for has not yet run.
    Checks are hourly since that release, so a stale answer is nearly always
    waiting; it reads right only because the answer is usually still
    "current", and it is wrong exactly when it matters, just after a
    publish. Clear `ANSWERED` before asking, or signal it only for a check
    somebody requested, and mind the `REQUESTED.reset()` ordering `check`
    already documents. Read in the code, not reproduced on a device.
132. **`panic-probe` reads as an unused dependency in release builds (found
    2026-12-20).** cargo 1.100 warns `unused dependency` on
    `firmware-rs/app/Cargo.toml`, because `main.rs` names the crate only
    under `#[cfg(debug_assertions)]`. It is a warning in CI's app clippy
    steps, not an error, and CI's `-D warnings` does not reach cargo's own
    lints today. Either scope the dependency to the builds that use it or
    tell cargo why it stays, before a later cargo makes the lint louder.
133. **FIXED in the working tree 2026-12-20, uncommitted and unreleased — a
    locked board never refreshed its games lists.** `Poller::tick_inner`
    refreshed the lists on the first tick, on a skip, and when the rotation
    was due *and the slate was not locked*. A board locked on one game
    therefore kept the list it had when it was locked: games that started or
    finished went unnoticed, and (traced in the code, not reproduced) when
    its own game left the day's scoreboard the detail answered 404 and the
    last screen stayed up. The knob pins on every turn, so this stopped being
    a corner case with it. Fix: the lists have a clock of their own
    (`scoreboard_model::poll::Pacer`, host-tested). A pinned board refreshes
    them every five minutes, and on its next tick when its game's detail
    answers 404. A pin holds its game when it drops out of the rotation
    because another game started, and (owner, 2026-12-21) when no list names
    it at all, which is a rain delay as well as a day that has rolled over:
    the last screen stays, the game is still polled, and the pin is released
    when the game has been absent for three hours without a break
    (`poll::PIN_ABSENCE_MS`). Two-button units get the same fix: the lock is
    the same lock. Not yet run on a device.
134. **FIXED in the working tree 2026-12-21, uncommitted and unreleased —
    an update check during an unconfirmed trial spends an install attempt
    (found 2026-12-20 by reading, not reproduced).** The fix is the last
    sentence of this entry, as a sixth answer of `scoreboard_ota::decide`
    (`Decision::Unconfirmed`, host-tested): a check that finds a version to
    install while the running image still owes the bootloader its
    confirmation reports it and writes nothing, and the next check after
    the confirmation installs. `ota::needs_confirm()` now reads what the
    bootloader said of the boot and not the status byte, which a check in
    flight repaints. It mattered more once a trial could last five minutes
    looking for a hardware description, and it was worse than this entry
    said: if the trial image was then rolled back, the firmware that came
    back marked the record's version, the new and untried one, as reverted.
    As found: a check that lands
    while the running image has not yet earned `mark_booted` and finds a
    different version writes the attempt record before the download, as
    designed, and embassy-boot then refuses the DFU write because the state
    is not `Boot`. The attempt is counted against a version that was never
    given a chance. With hourly checks and the check a new error screen
    asks for, a trial that is slow to confirm meets this more often than it
    did on a daily cadence. Refuse to start an install while
    `needs_confirm()` is true, before the record is written.
135. **Outage checks can use up a version's three attempts in minutes
    (2026-12-20, a consequence of 2026.12.21-9c34c54).** The check that a
    new error screen asks for runs once per outage, and an outage ends at
    the first poll that works. On a link that flaps (five failed polls, one
    good, five failed) each cycle is a new outage and a new check, and if
    an update is on offer and its download fails each time, the attempt
    record reaches its limit in a few cycles and blocks that version until
    the next publish. The same three failures took three hours before.
    Related and harmless: when the fifth failed poll lands on a scheduled
    check, the two run back to back in one pass of the loop (seen on the
    bench, 2026-12-20). A minimum spacing between checks that count as
    attempts would cover both.
136. **A pin does not survive a change of leagues (found 2026-12-20, building
    the knob's behaviour; older than it).** Switching a league on or off, from
    the menu or the settings page, installs a new source list, and
    `Slate::set_sources` drops every cached game along with the memory of
    which one was on screen. The lock is kept on purpose, so after the
    refresh a pinned board is pinned to the first game of the new list and
    not to the game it was pinned to, even when that game's league is still
    on. A knob unit is pinned most of the time, so its owner will meet this
    whenever they change leagues. Carry the game across the change by league
    key and id, and release the pin only if its league was the one switched
    off.
137. **FIXED in the working tree 2026-12-20, uncommitted and unreleased — the
    rotation passed over its first game once, when the game on screen
    dropped out of it (older than the knob).** A refresh that found the shown
    game no longer in the rotation (not in play, and another game had
    started) put the board at the top, and the `advance` that followed in the
    same tick stepped past it; so did a shown game that had left the day, and
    the first games to appear after a `no games` screen. With two or more
    games to rotate the first was not shown until the rotation came round
    again. First left alone, then found to be the same defect as a knob's pin
    released by hand on a game outside the rotation, which cannot be told
    apart from it. Fix: `Slate::rebuild` leaves the board on its game for as
    long as the day lists it and says what it did (`Settled`); `advance` from
    a game the rotation does not visit is its top; and `Course::listed` makes
    no step when settling has already moved the board. Host-tested at both
    levels. Two-button units get it.
138. **Turning the knob to dismiss an event clip also walks the games (found
    in review 2026-12-20; cannot happen yet, the event table is empty).** The
    knob's driver gives a clip the turn as it gives it a press, but only the
    50 ms read that dismisses is spent (`firmware-rs/app/src/inputs.rs`,
    `knob`): a turn is several reads long, so the clicks counted after the
    dismissal are sent on and move the board. A press has no such tail. Spend
    the whole gesture: once a turn has dismissed a clip, drop the clicks that
    follow until the knob has been still for the time a gesture's end is
    judged by (`poll::TURN_SETTLE_MS`). Since 2026-12-22 (`slate-release`)
    those later clicks open the list and move its frame, and the board moves
    only if the frame is then left to rest, which it would be.
139. **FIXED in the working tree 2026-12-21, uncommitted and unreleased —
    after an outage, a board whose game answered 404 kept the error screen
    (found building the pin that holds an absent game; older than it, and
    made longer by it).** Five failed polls put the error screen up
    (`poll::MAX_FAILURES`), and the only thing that took it down was a game
    being committed. A poll that works but whose game answers 404 commits
    nothing, so the board had recovered and the panel still said it had
    not. Before the hold that lasted until the next rotation, or the pinned
    board's next look at its lists; with a pin holding an absent game it
    would have lasted until the game came back or the pin's three hours ran
    out (`poll::PIN_ABSENCE_MS`), and a rain delay is exactly when that pin
    is held. Fix: `Store::set_error` overwrites only the mode and the
    error's own lines, so the store now remembers the game screen an error
    goes up over, and `Store::lift_error` puts it back. The poll loop calls
    it where a poll has been answered and commits nothing: a 404, or an
    answer for a game the board has left. Only a game's screen is put back;
    over the boot screen, `no games` or an update's progress bar the error
    stays until something is committed, as before. When the error screen
    goes up and the update check it owes are unchanged. Host-tested in the
    store and beside the course; the two calls in the firmware are not. Not
    yet run on a device.
140. **The hardware description leaves three things to the change that
    needs each (2026-12-21, `crates/scoreboard-hardware`; none is a defect
    today).** (a) The rule that an analog input sits on GP26 to GP28 is not
    checked, because no item in version 1 of the format reads an analog
    pin. It goes into `validate` with the first item that does, in the
    same change as that item's driver. (b) CLOSED 2026-12-21: how many
    GPIOs each display base stands for was stated twice with nothing
    holding the two together. `hub75::driver::Pins` has the run lengths as
    public constants now, its own `pin_numbers` reads them, and
    `firmware-rs/app/src/hardware.rs` refuses to compile unless they equal
    `DisplayPins`'. (c) Which way a knob counts is a fact about a board's
    wiring. A board says it by which channel its description calls `a` and
    which `b`: that the swap reverses the count and does nothing else is
    proven on the PIO model (2026-12-21,
    `swapping_the_two_channels_reverses_the_clicks_and_changes_nothing_else`)
    and not yet on a board. What is still open is the other half, the sign
    the firmware gives every knob (`KNOB_REVERSE` in
    `firmware-rs/app/src/inputs.rs`): the two observations of the father's
    board disagree about which value is right for a knob wired A to `a`
    and B to `b`. Settle it with the knob in hand, both ways round, slow
    and fast, and then either leave the constant or delete it.
141. **A pinned game whose detail comes and goes gets a list pass every
    second poll (review, 2026-12-21; needs a backend that flaps).** A 404
    for the pinned game brings the pinned board's next look at its lists
    forward, once for each absence (`poll::Pacer::game_gone`), and a detail
    that is found ends the absence (`game_found`). A game that answers 404,
    found, 404, found is a new absence every second poll, so the lists are
    fetched every second poll in place of every five minutes: one request
    per league each time. Nothing does this today; a backend that drops a
    game on alternate reads would. Give the early look a floor of its own,
    so that it comes at most once in some span however often the absence
    starts over.
142. **A pinned board with no games never shows the error screen (review,
    2026-12-21).** A pinned board's own look at its lists does not end the
    tick when every list fails, so that its game is polled all the same
    (`poll::Course::listed`, the `Refresh` plan). With no game there is
    nothing to poll either: the tick ends at `no games`
    (`Poller::tick_inner`) and counts as a poll that worked. Through an
    outage of any length such a board fails no poll, so the failure streak
    stays at nothing, the panel goes on saying `no games`, and the update
    check an error screen owes is never asked for. An unpinned board is not
    affected: its failed list pass fails the tick, and the pass stays due.
    A board gets here by a press of the pin with no game on it, or by a
    change of leagues while pinned (BACKLOG 136). A pinned board with no
    game should take a failed pass as an unpinned one does.
143. **The model tests' stand-in for the firmware treats a list that will
    not decode differently from the firmware (review, 2026-12-21).** In
    `Poller::refresh_lists` a list that does not decode is a failed source,
    and a pass in which every source failed is a failed pass. The tests'
    driver (`Backend::tick_hearing` in `crates/scoreboard-model/src/tests.rs`,
    its `garbled` league) empties that league and still reports the pass as
    fetched. With two leagues and one of them sound the two agree. With one
    league configured they do not: the firmware's pass has failed, a failed
    pass releases no pin (`Course::listed`), and so the release after three
    hours that `a_list_that_does_not_decode_and_a_detail_that_is_gone_run_the_same_clock`
    shows does not happen on such a board, which holds its game for as long
    as the list will not decode and the detail answers 404. Make the driver
    count sources as the firmware does, and then decide whether three hours
    of a list that will not decode should release a pin on a board with one
    league.
144. **An update whose download fails during a hold leaves its progress bar
    up, or the error screen over it, for as long as the hold lasts (review,
    2026-12-21).** The bar is taken down by the next game committed, which
    on most boards is the tick that follows the check. A pin holding an
    absent game commits nothing: its polls answer 404. The 404
    takes down an error screen only when a game's screen is under it
    (`Store::lift_error`, `Mode::is_game`), and a progress bar is not one,
    so neither the bar nor an error screen that went up over the bar is
    lifted. The game's last screen is still in the store. Remember the
    game screen an update's bar goes up over as the error screen's is
    remembered, and put it back when the download has failed.
145. **Two gaps in the model tests (review, 2026-12-21).** (a) The tests'
    driver has a place for input while the lists are out and while the
    detail is out, and none between `Course::answered` and `Course::on`,
    which in the firmware is while the two crests are fetched. So `on`
    answering `false`, a board moved off its game during the crest fetches,
    is never run by a test; it needs a third slot in
    `Backend::tick_hearing`. (b) `every_mode_is_a_games_screen_or_the_boards_own`
    restates `Mode::is_game` arm for arm and would pass for any body copied
    into it. The match in `is_game` is already exhaustive, which is the
    protection that matters; replace the test with one that shows what the
    answer is for, or drop it.
146. **No published image can forget its hardware description
    (2026-12-21).** `POST /api/diag/forget-hardware` is how a board replays
    the first boot of a unit nobody has described, and it is behind `diag`,
    which `tools/build.py publish-fw` never builds. A board on a
    probe-flashed `diag` build carries version `dev` and refuses updates,
    so the replay that matters most, an update's trial starting unbound,
    cannot be set up with it over the air. Rehearsing that on the father's
    board needs one of: a `publish-fw` that can build `diag` for the dev
    channel only (it costs 48 KB of RAM and must never reach stable), or
    the route moved out of `diag` behind a guard of its own. Until then
    the bare Pico (DRILL.md step 8A) is the one board that makes the
    crossing, once, from the released firmware.
147. **A unit that resets to take up a different description leaves no
    record of why (2026-12-21).** `hardware::Sync::stage` stores the new
    description as the candidate and resets through `request_reboot`, as a
    reboot from the settings page does, with no breadcrumb: there is no
    `Cause` for it, and adding one changes the stored record's format. The
    next boot's status says `candidate` and whose description it is, which
    is the evidence there is. If a unit in the field is ever seen to
    restart with no explanation after a row was corrected, this is the
    explanation, and a `Cause::NewDescription` is the fix.
148. **`PUT /api/hardware` answers before anything has happened, and the
    settings page shows none of it (2026-12-21).** The route holds the
    description and answers `202`; what became of it is `hardware` in
    `/api/status`, which has to be polled, and the frontend's status type
    does not know `device_id` or `hardware` at all. A unit with no
    description has a dark panel and says why only in JSON. The settings
    page should show the state and the reason, and the chip ID to give
    whoever keeps the table; a form for the description itself was decided
    against for now (KNOB.md section 8). Related: a unit that is running a
    description asks the backend about it hourly, so a corrected row
    reaches it up to an hour later, or at its next boot. Nothing asks now
    short of a reboot; `POST /api/check-update` could.
149. **Reading a hardware description is 13.6 KB of flash, and the whole
    feature 90 KB (2026-12-21, BUDGET.md).** `Description::from_json` is
    serde's derive over a strict format, run twice so that a newer version
    is reported as that. The partition has 274 KB left. If that ever
    binds, the reader is the first place to look: one pass, with the
    version read from the same walk, or a hand-written reader for a format
    this small.
150. **A storage region that will not read takes the hardware description
    with it (review, 2026-12-21).** `storage::load_config` answers a read
    error from the map by erasing the whole 980 KB region
    (`reset_region`), which is right for the configuration and now also
    removes both hardware records. The unit comes up with no Wi-Fi and no
    description, so it is in setup mode with a dark panel: the setup screen
    and its QR code have nowhere to be shown. It is recoverable without a
    cable, by someone who knows to look for the unit's access point from a
    phone: once Wi-Fi is set again the backend's row brings the panel back.
    It is not recoverable by someone who is waiting for the panel to tell
    them what to do. Options, none chosen: keep the hardware records
    outside the region the configuration's recovery erases; or try to read
    them before the erase and write them back after.
151. **An unbound unit leaves the panel's output-enable line where reset
    put it (review, 2026-12-21).** HUB75's OE is active low, and a pad at
    reset is an input with its pull-down on, so until the firmware drives
    the line high the panel's drivers are enabled with whatever their
    shift registers woke up holding. The fixed-pin firmware left it so for
    under a second, between reset and the driver's constructor. The state
    is not new: it lasts about 40 s through every bootloader swap, when no
    firmware is running at all. It is longer than it was in one more
    place: a unit with no description does not know which pin OE is, so
    the line stays on its pull-down for the whole of the time the unit is
    unbound, up to the 300 s before a trial image is given up, and
    indefinitely on a confirmed image waiting for its row. What a panel
    shows in that state has not been looked at for longer than the swap.
    DRILL.md step 8B says to look, before the father's board is given its
    row. If it shows anything, the remedies are in hardware (a pull-up on
    OE at the panel) or in the description's absence being shorter, not
    in the firmware guessing a pin.
152. **States no corpus has, which the list's words were written for
    (2026-12-22, `slate-release`).** `crates/scoreboard-espn/tests/list_rows.rs`
    covers them with edited fixtures only. Football: overtime in play, and any
    college game that is live or final. MLB: `Mid` and `End`, and extra
    innings. NHL: a playoff overtime in play (`2OT` where the regular season
    has `SO`). Soccer: a draw at full time, which should grey neither side.
    Basketball's are in 119 and 128. Pull real bodies from the collector and
    check each row's word, icon and arrow against them.
153. **`PPD` and `CANC` have never met a real called-off game (2026-12-22).**
    `called_off_word` (`crates/scoreboard-espn/src/row.rs`) matches
    `status.type.description` against `Postponed`, `Canceled` and
    `Cancelled`; no corpus has such a game in any sport, so the spellings and
    the state ESPN files one under are assumptions. If a spelling is wrong
    the game reads as a pregame or as a 0-0 final. Capture one of each and
    compare. The two words also wait for the owner (KNOB.md section 7).
154. **Suspended, abandoned and forfeited games have no word (2026-12-22).**
    They show whatever their state gives: an abandoned soccer match that ESPN
    files as finished reads `FT`. Choose the words, or decide that they are
    called off, and add them in `called_off_word`.
155. **A basketball or football game delayed in play looks as if play were
    running (2026-12-22).** Its row has the play triangle and its period,
    because only halftime and the end of a period count as stopped. Baseball
    has the opposite rule: a rain-delayed game is left out of the list
    altogether. Find what ESPN sends for a delay in each sport (128 wants a
    delayed college body too), then set the row's stopped flag for it.
156. **Two ways a whole game is still lost over one field (older than the
    list; left alone 2026-12-22 because the details have the same rule and
    units in the field read them).** MLB and soccer drop a game when a team
    has no colours, where the other sports show it in black, which the device
    lifts. And every sport but the NHL drops a game that has no `score` field
    for a team, before the start as well, when it means nothing. The list's
    own rule is that a bad row costs the row and never the game. Bring both
    in line, in the list and the detail together.
157. **A game left out because all 160 places are taken stays out until its
    league's list changes (older than the list).** The unit's next request is
    answered 304, which brings nothing, even if places have come free. The
    same gap for rows is closed (`Slate::short_of_rows` drops the tag); this
    one is not. A list frozen on the panel can now cause it too, since games
    that have left keep their places until it closes. `slate::MAX_SLATE` is
    past any day seen so far. The fix is the rows' one: remember that a
    source had a game refused, and ask for its list without the tag.
158. **22,752 bytes of flash for the list screen, unexplained (2026-12-22).**
    Measured when the screen landed, by the size of the whole image, and
    never taken apart by symbol. It is a 351-line module that draws with
    helpers the image already had. Find out before the release: something
    may have been duplicated that need not be. The published build's 1,808
    bytes over the bench build are not explained either. BUDGET.md has the
    table; 228 KB of the partition are free, so nothing is blocked on it.
159. **A settled card whose crest failed waits up to five minutes for it
    (2026-12-22).** A crest whose request got an HTTP error used to be tried
    again at the next poll, 30 s later, as part of the card's fetch. The card
    of a finished game or one hours away is now fetched every five minutes.
    The idle warmer may fetch the crest into the pool sooner, but the card
    shows it only at its next commit. Mark a card committed without both
    crests as not settled.
160. **A poll interval under about 10 s can reset the unit over one timeout
    (older than the list).** The watchdog's gate allows a request three poll
    intervals without an answer (`poll::SILENCE_INTERVALS`), and a request
    times out after 15 s. At short intervals one lost request and the wait
    for the next answer use that up. The default is 30 s. Give the gate a
    floor in seconds, or the setting a minimum.
161. **An encoder that chatters without stopping holds the list open
    (2026-12-22).** Every false click counts as input, so the list stays up
    and the slate under it stays frozen: games that join the day wait. The
    card beneath goes on being polled and update checks go on
    (`poll::TURN_HOLD_MS`), so the unit can still be mended over the air, but
    its panel shows nothing but the list. A limit on how long a list may
    stay open with no jump would let the card back.
162. **The idle list can open late by one crest request (2026-12-22).** The
    warmer stops when the list is due, but not a request already out. Usually
    a fraction of a second; 15 s at worst. `Board::hear` could give the
    list's opening the same way out that a by-hand refresh has.
163. **What the list's tests do not copy from the firmware's loop
    (2026-12-22; see also 143 and 145).** The drivers in
    `crates/scoreboard-model/tests/browse.rs` and `savings.rs` make the
    course's calls in the firmware's order, but leave out: the update check
    (nothing is heard while it runs, and the list's time is not kept), the
    hardware description's request, flash writes, crest requests and the
    warmer, the menu's timeout, and event clips. The clock sync is there only
    as the question a board with no game asks. The firmware also sets `no
    games` only when it changes, publishes a few times more, and at the end
    of a dwell publishes and then ticks. None of these is known to matter; a
    board has to say (KNOB.md section 7).
164. **Hockey's list stops at 32 games and soccer's at 64, before the
    backend's own caps (found 2026-12-22; the limits are older).** Both
    extractors collect into a fixed list (`LIST_MAX` in
    `crates/scoreboard-espn/src/hockey.rs` and `soccer.rs`), so the NHL can
    never reach the 48 rows a league may send. No NHL day has more than 16
    games. What it means is that the cap which prefers games in play
    (`encode_game_list`) never gets to choose for a hockey list that is too
    long: the extractor's limit goes by feed order.
165. **Static RAM was not measured after the list cutover (2026-12-22).** The
    figures in BUDGET.md and KNOB.md, 314,736 bytes published, are the
    wiring step's (`5c4c5d6`). The commit after it (`50e84b6`) removes the
    version-2 reader and should cost nothing. Measure the image that is to be
    released, with the publish environment, before it is.
