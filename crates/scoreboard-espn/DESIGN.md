# scoreboard-espn — the shared ESPN transform (Phase S1)

> **The backend is this crate's only consumer.** The firmware's direct feed
> (S3), which parts of this design were written for, was deleted from `main`
> on 2026-11-08 with the rest of Phase S (code at the git tag
> `archive/phase-s`). Where this document speaks of the device, S3 or S4,
> read it as history; the parity contract and the rulings are live.

Written 2026-08-16 by the S1 orchestrator, before any implementation. This
is the design the lanes build against; deviations go through the
orchestrator. Strategy context: `firmware-rs/PHASE-S.md`; tracker:
`firmware-rs/PHASE-S-CHECKLIST.md`.

## What this crate is

One `no_std` implementation of the ESPN-JSON → game-model transform, used by
the backend (it was `no_std` so the firmware's direct feed could share it,
the move `scoreboard-wire` made for the wire format in Phase 0). The ESPN-specific
knowledge lives in one declarative const path table per sport plus the
semantic mapping around it; everything else is a small streaming engine.

```
crates/scoreboard-espn/
├── DESIGN.md        this file
├── src/lib.rs       crate docs, re-exports
├── src/path.rs      the engine: path patterns + matcher over picojson events
├── src/{mlb,basketball,football,soccer}.rs   per-sport: extract structs, PATHS
│                    table, sink with the semantic mapping
└── tests/           corpus extraction + chunk-split invariance
```

Dependencies: `picojson` (=0.2.3 + the PR #98 lifetime fix, pinned by rev
via the workspace `[patch.crates-io]` until upstream releases it),
`heapless`. Nothing else. `#![no_std]`, no alloc, SPEC §10 applies.

## The parity contract (what "correct" means)

**Byte-identical wire output.** For every fixture in `backend/testdata/`,
running the fixture through this crate's extraction and encoding the result
with `scoreboard-wire` must produce the same bytes the backend's existing
`types.rs → transform.rs → wire.rs` pipeline produces. That harness lives in
`backend/` as a dev-dependency test (the backend is the only place both
pipelines exist under `std`). Reviewed-and-accepted diffs are the only
escape, same as Phase 2's golden rule.

Corollaries the implementer inherits:

- Truncation must happen where and how the backend does it today, with the
  same limits (the inventory reports capture where that is, per field).
- Extract-struct string bounds are wire limits or measured corpus maxima
  plus margin, whichever the inventory justifies — cited in a comment at
  the bound, per SPEC §10.
- JSON-DTO-only fields (served by the backend's JSON representation but
  never wire-encoded) ARE in scope: the backend must be able to build its
  DTOs from extracts alone, or S1's exit (backend deployed on this crate)
  is unreachable.

## The extract structs (the seam, resolved)

Per sport, an owned bounded struct (`heapless`-backed `Text<N>` semantics,
plain ints/enums) holding the post-transform fields — domain-shaped, not
raw-ESPN-shaped. Two consumers:

- **Backend (S1)**: thin adapter Extract → existing domain structs;
  `wire.rs`, handlers, and DTOs unchanged; per-sport serde `types.rs` is
  deleted. Lenient parsing is preserved by the engine's skip-unknown
  default plus per-field Option/default rules from the inventory.
- **The wire view**: `impl Extract { pub fn as_game(&self) -> wire::Game<'_> }`
  — a borrowed wire-shaped view over the extract's own storage, which the
  backend encodes. It was designed as the firmware's (S3) seam, so `Store`
  and `GameDetail` would be untouched; that consumer is gone.

Streaming forbids borrowing from the receive buffer, so every extracted
value is copied into the extract immediately — the discipline PHASE-S.md
already noted is exactly the `Text<N>` shape.

## The engine (src/path.rs) — requirements, not prescriptions

The implementer owns the mechanism; these are the contract:

- **Input**: picojson `PushParser` events (the S0-audited tokenizer;
  `DefaultConfig` = 32 nesting levels, ESPN needs ~15 — assert headroom in
  a test). The engine itself is sport-agnostic.
- **Patterns**: const tables of segments — `Key("competitions")`,
  `Index(0)`, `AnyIndex` — e.g.
  `$.events[*].competitions[0].competitors[*].score`. Matching is against
  the current structural path; nothing about unmatched subtrees is stored
  (skip-unknown is the default by construction). No key text is buffered:
  incoming keys are compared against the active states' next segments.
- **Sink callback**: on a matched leaf, the sink receives the pattern
  index, the concrete indices bound to each `AnyIndex` (u16 — a college
  Saturday slate can exceed a u8), and the value (`Str`/raw `Num` text/
  `Bool`/`Null`). Values are valid only for the duration of the call.
- **Element boundaries**: sinks must be able to finalize per-element state
  for arrays of objects (close out game N when `events[N]` ends). The
  engine provides boundary notification for patterns that designate
  containers; the mechanism is the implementer's choice.
- **Skip directive**: a sink may answer "skip the enclosing element" (used
  to fast-forward events whose id is not the requested game). The engine
  must skip without matching work until the depth unwinds.
- **Bounded everything**: state is O(patterns × depth) in small ints/bits;
  no allocation; caller-owned scratch only (picojson's own scratch buffer
  is provided by the caller).
- **Chunk-split invariance is inherited, then proven again**: S0 proved the
  tokenizer; the engine's tests must prove the *extract* level — whole-buffer
  vs 1-byte-at-a-time vs random chunkings produce identical extracts over
  the corpus (same methodology as `repos/picojson-feasibility`).

## Decisions recorded here so nobody relitigates them mid-lane

- **Soccer commentary**: the per-event summary is fetched for live soccer
  (by direct mode, as designed; by the backend, as built), streamed like
  everything else (~450 KB is a non-issue streamed;
  the CPU is ~30 ms). The soccer lane's tables cover both the scoreboard
  event and the summary's commentary paths. (Owner may veto; recorded in
  the checklist as resolved-by-design.)
- **Numbers**: picojson default features (`int64` + `float`). ESPN encodes
  many numerics as JSON strings; per-field handling comes from the
  inventory, and `Value::Num` hands the sink raw text so nothing is lost.

## Rulings (2026-08-16, after the football + NBA inventories)

The inventory reports (session scratchpad, `s1-inventory/*.md`) converged on
a set of cross-sport questions. Answered here once so no lane relitigates:

1. **Rejection parity is part of the contract.** The backend's per-state
   required-field rules (a pregame event missing `displayClock` is dropped;
   the games *list* is the same parse) must be reproduced: extract finalize
   validates the same required set and skips the event exactly where the
   backend's DU conversion would. Byte parity on transformed games does not
   imply set parity on the list — we owe both. Likewise the two-tier error
   model survives: DU-tier failure = skip event; transform-tier failure
   (bad color hex, unparseable score/date) = extract error the backend
   adapter maps to today's 5xx.
2. **Extract strings are bound at `MAX_STRING_BYTES` (255), never tighter.**
   The backend truncates strings only at wire encode (char-boundary walk in
   `codec.rs`); a tighter extract bound would silently diverge. The copy
   into the extract truncates with the *same shared function* —
   `scoreboard-wire`'s `truncate_utf8` becomes `pub` and both call it (one
   implementation, zero drift). Structurally-bounded fields (colors,
   scores) keep their integer types. `scoreboard-model`'s tighter `Text<N>`
   bounds are downstream at `Store` copy-in and unchanged.
3. **`start_time` parsing is hand-rolled, not a date crate**: fixed-width
   parse of the two observed formats + days-from-civil epoch arithmetic
   (~40 lines of pure `core`), property-tested against `chrono` in a std
   dev-test. A date dependency for one field fails the edge-mdns
   proportion test.
4. **Field-order independence is a hard rule.** serde never depended on
   ESPN's key order; the tables may not either. Cross-field logic
   (possession → `Side`, home/away by marker never by index) resolves at
   element finalize from buffered ids. No sport table may assume emission
   order inside an object.
5. **Warn-only duplicate clamps are dropped** (the wire-side clip is
   authoritative and byte-identical); the *diagnostic* survives as ruling 6.
6. **Diagnostics**: the crate emits structured quirk events (unknown phase
   label, malformed record, clipped line score, …) through a small
   caller-wired callback — backend routes them to `tracing`, the device to
   its log ring. An enum with minimal payload; no formatting in the crate.
7. **Behavior changes are out of scope, all of them.** Line-score period
   gaps, NFL tie-record drops, OT phase labels, absent-vs-explicit-null
   leniency, device-side bad-color policy: S1 reproduces today's behavior
   bit for bit; each becomes a BACKLOG candidate for the owner.
8. **`is_college` is a call parameter** of the football extractor, not a
   table row; conditional logic gates in the sink.
9. **The parity oracle is the existing golden harness.**
   `backend/src/wire_corpus.rs` already pins transform→wire bytes to
   committed goldens over every fixture; S1's acceptance test runs the
   shared crate over the same fixtures against the same goldens. Corpus
   gaps (no OT, no non-ASCII play text, synthetic-only football) are
   surfaced to the owner as a capture/synthesis request — the gate extends
   automatically as fixtures land.
10. **Unicode uppercasing** (the college rank line) uses `core`'s
    `char::to_uppercase`; a std dev-test property-checks byte-identity
    against `str::to_uppercase` over the corpus plus targeted non-ASCII
    names.

Added after the MLB + soccer inventories, same day:

11. **Hex colors parse with `core`'s `u32::from_str_radix`** after the
    identical `#`-strip and exactly-6 check — the backend's own function,
    available in `no_std`, so quirks like the accepted leading `+` carry
    over by construction instead of by re-implementation.
12. **The datetime parse replicates chrono's flexibility**: both observed
    formats AND 1-or-2-digit numeric fields (`"2026-7-8T1:40Z"` parses
    today); the chrono property test covers those forms explicitly.
13. **Extractors report ok/failed event counts**, because
    `find_event`'s 404-vs-502 rule (a glitched scoreboard must never look
    like "game ended") needs the failure count. And every sport lane must pin the tie-break
    semantics with named tests: `max_by`/`max_by_key` keep the LAST of
    equal maxima, sorts are stable — the soccer goldens encode both, so a
    fold-based max or `sort_unstable` silently breaks bytes.

Added as the sport lanes landed:

14. **Detail mode validates until the target is found, then skips**
    (REVISED same day — the football lane's deviation is adopted
    crate-wide, superseding the skip-at-id policy and its backend
    workaround). Rationale: `SkipElement` never skipped *tokenization*,
    only matching work, so blind skipping bought almost nothing — while
    validate-until-found makes the failure counts exact precisely when
    the 404-vs-502 verdict consumes them: a missing target means nothing
    was ever skipped. Post-target events are skipped and uncounted, which
    is fine — the verdict is already Found. Pinned by football's
    `events_after_found_target_are_skipped` (both directions); MLB, NBA
    and soccer retrofit to the same policy and pin it the same way. The
    backend adapter no longer needs a separate full-validation pass.
15. **Local-helper promotion happens once, after all four lanes land** —
    the duplicated serde-shape integer parsers, `wire_phase`, and the
    stable insertion sort consolidate into `common.rs` in one
    orchestrator pass, so mid-flight lanes never chase a moving target.
16. **Compare keys refuse to truncate (`common::Exact`), crate-wide.**
    Two storages for >255-byte compare keys existed: truncate-at-bound
    (genuinely-equal keys stay equal, but distinct keys sharing a
    255-byte prefix silently *match* — wrong possession bit, wrong game
    served) and `Exact`'s refuse-to-store (equality checks fail visibly,
    the situation drops, the game resolves NotFound). Both diverge from
    the backend's unbounded compare only in absurd-land, but a false
    positive is wrong data and a false negative is safe degradation —
    `Exact` wins. Applies to detail-target ids, `team.id`, possession
    ids, and any future key whose equality gates a byte.
17. **Betting lines never fail an event** (2026-10-12). Odds are the first
    field with no serde-era predecessor and they only decorate the pregame,
    so ruling 1's rejection parity has nothing to match: a wrong type, an
    empty, overlong or non-numeric string, or a missing side leaves the
    lines out and the event whole (`common::OddsScratch`). Only
    `odds[0]`'s `close` numbers are read; a second sportsbook never stands
    in for the first. Football shows them only when neither team is ranked
    (ranks or lines, never one of each); the NBA's ride the wire's `ext=1`.
18. **Team colours are optional** (2026-11-09, `firmware-rs/NCAAB.md` D13).
    ESPN's college teams can come without `color` or `alternateColor` (1 of
    56 college football games on 2026-11-07/08; 19 of 74 ranked college
    basketball games in a week), and ruling 1's serde-era parity dropped
    their games. Absent or null now reads as black (0), slot by slot, and
    the device's colour rule lifts it or yields to the other colour; any
    other JSON type still fails the event, and a string that is not six hex
    digits still rejects the target. Football (C3) and basketball (both
    leagues); hockey keeps its own lane rule (an absent alternate reads as
    the primary).
19. **A lastPlay without a string id and text is no last play**
    (2026-11-10; it supersedes ruling 1 for that field — the MicroPython
    fleet the serde-era behaviour was frozen for does not exist). ESPN posts
    live NBA lastPlays with an id, a type, a scoreValue and a win
    probability but no `text`: 584 polls of 57 games in the collector's
    capture, 56 of them preseason and one on 2026-11-03. Parity dropped the
    whole game for those polls — out of the list, a 502 for its detail. The
    flash is the field's only reader and cannot flash without a text, so
    basketball reads such a lastPlay, one whose id or text is not a string,
    or a scalar, as absent, in both leagues; the event stands. Hockey
    already read it as no flash. Football still drops the event (its
    `LAST_PLAY` leave invalidates it), unchanged pending a decision.

## The hockey lane (2026-10-14, NHL.md phase 6.2)

The fifth sport, built after the parity contract had done its work: hockey
has no serde predecessor, so rulings 1 and 9 have nothing to compare
against and the lane's correctness is `firmware-rs/NHL.md` §3, which is
normative, plus the corpus under `backend/testdata/hockey/nhl/` with the
evidence in its `PROVENANCE.md`. Everything else — field-order
independence, chunk-split invariance, bounded memory, quirks, the ok/failed
counts, `Exact` compare keys — applies unchanged. What is specific to the
lane, decided here so nobody relitigates it:

- **Two documents, one combiner.** The scoreboard event feeds
  `hockey::GameExtractor` / `ListExtractor` (soccer's split); the per-event
  summary feeds `hockey::SummaryExtractor`, for live *and* final games
  (NHL.md D3: strength, goals, flash and shootout live; the reliable shots
  on finals). Both produce owned extracts and
  `Extract::as_game(&self, Option<&Summary>)` borrows the wire view from
  them; without a summary the view is the scoreboard alone.
- **The summary extractor takes a `SummaryContext`** built by
  `Extract::summary_context()` from the scoreboard extract — the season
  kind, the state, and whether a live shootout is on. It must know the
  season kind *while streaming*: a period-5 scoring play is a goal in the
  playoffs and a shootout attempt in the regular season, and ruling 4
  forbids waiting for the summary header to say which. Football's
  `is_college` precedent (ruling 8); the backend extracts the scoreboard
  first anyway, and the context has no other constructor.
- **Required fields, written once** (the module docs carry the full list):
  `id`, `date`, `competitions`; with a competition `status.type.state`,
  exactly two competitors each with `homeAway`, `team.id`,
  `team.abbreviation`, `team.color`; live adds `status.period` and
  `status.displayClock`; live and final add each `score`. Missing or
  wrong-typed drops the event (counted failed). A found target is rejected
  (`TransformError`, the 5xx tier) on an unparseable color or score, a
  pregame date that is not a start time, or two home/two away markers.
  `alternateColor` is optional — ESPN sent none for the NHL through
  2026-10-14, then one for every team from 23:44 UTC that day — so absent
  (or not a string) reads as the primary and only a string that is not six
  hex digits rejects. A `linescores[*]` entry without a numeric `value`
  drops the event in every state — the NBA lane's rule, since skipping it
  would shift the periods after it. Everything else degrades; nothing in a
  summary fails a game.
- **The summary table** reads `plays[*]` (`id`, `type.{id,penaltyType,
  penaltyMinutes}`, `text`, `period.number`, `clock.displayValue`,
  `team.id`, `scoringPlay`, `participants[*].{type,athlete.id,
  athlete.shortName}`, `coordinate.{x,y}`, `strength.id`, `shotInfo.id`),
  `onIce[*].{teamId,entries[*].athleteid}`,
  `boxscore.players[*].{team.id,statistics[*].name,
  statistics[*].athletes[*].athlete.id}` (the goalie groups),
  `boxscore.teams[*].{team.id,statistics[*].{name,displayValue}}`
  (`shotsTotal`) and `header.competitions[0].competitors[*].{team.id,
  homeAway}` — the one team-id → side mapping every other summary
  reference resolves through, at finish.
- **Bounds** (each documented at its constant, overflow degrades): goals,
  the newest 16 (the wire's `MAX_GOALS`); shootout attempts, the first
  `ATTEMPT_MAX` = 40 in sequence (20 rounds, the longest NHL shootout),
  `BoundedOverflow` past it; `ATTEMPT_ATHLETES` = 3 participant ids per
  attempt for the goalie fallback, extras dropped silently; `ON_ICE_IDS` =
  8 athlete ids per `onIce` side (more entries are insane whether or not a
  goalie is among them); `GOALIES_PER_TEAM` = 4, a fifth is a quirk;
  `LISTED_PER_TEAM` = 32 listed players per team (a dressed roster is 20),
  past which the relief-goalie inference is suspended for that team with a
  quirk — an incomplete listing must never make a real skater read as the
  goalie and hide an empty net; a third `onIce` block, player group,
  boxscore team or header competitor is a quirk and ignored; line scores
  at the wire's `MAX_LINE_SCORE`; the games list at `LIST_MAX` = 32 (16
  games a night, 2×).
- **Known goalies** (§3.4, 2026-10-15): the boxscore goalies group plus
  the scoreboard's probable starting goalie, whose `athlete.id` rides the
  `SummaryContext`; a goalie is present when a known one is on the ice or
  when an on-ice id is not a listed player of its team (the relief goalie
  before the boxscore lists him). A goalie-less unit (2026-10-16) is not
  yet a pull: ESPN omits on-ice goalies and freezes a pulled unit after
  the goal that ended it, so it is believed pulled only when the count fits
  (six attackers, five when trailing in period ≥ 3, more than the
  opponent's skaters in the regular season's overtime) and the context
  fits (the team trails, or a penalty is pending against the other side —
  the opponent's newest penalty since the last face-off with no face-off,
  period boundary, goal or later-clock row after it); otherwise the goalie
  is presumed omitted and the unit capped at five. The pending penalties
  are tracked per team id as the plays stream and resolved to sides at
  finish, like everything else. An intermission's pulled reading is the
  frozen last unit and yields no strength.
- **Quirks** (`common::Quirk`): `OnIceInsane`, `FinalDetailMismatch`,
  `UnknownStatusName`, `TiedFinal`, `UnplaceableAttempt`, `UnplaceableGoal`,
  plus the shared `MalformedRecord` (W-L-OTL), `ClippedLineScore` and
  `BoundedOverflow`. NHL.md §3 names the cases that stay quiet: `onIce`
  `[]` at a period start, the shootout and an intermission's pulled reading
  (no strength at all), the 143 placeholder and minutes-less penalty-shot
  calls (expected shapes, not quirks); puck drop's empty goalie groups are
  covered by the probables and compute a real strength. Two empty nets at
  once is insane, not an empty net. A shootout
  attempt the play itself cannot place takes its side from the nearest
  placed attempt in either direction — strict alternation determines it —
  and is dropped only when there is none.

## The NBA summary lane (2026-11-08, NBA.md phase 6.2)

The NBA already had a scoreboard lane with a serde predecessor (the parity
contract above still binds every v2 byte it writes); the court screens add
a second document. What is specific to the lane, decided here so nobody
relitigates it:

- **Two documents, one combiner.** The scoreboard event feeds
  `basketball::Extractor` as before, its table grown by the fields §3.1 and
  §3.7–3.9 read (`season.type`, `status.type.{name,altDetail}`,
  `series.summary`, `notes[0].headline`, `lastPlay.type.id`, the
  competitors' `leaders[*]`); the per-event summary feeds
  `basketball::SummaryExtractor`, for **live games only** (NBA.md D3: finals and
  pregames come from the scoreboard alone). Both produce owned extracts and
  `Extract::as_game(&self, Option<&Summary>)` borrows the wire view from
  them; without a summary the view is the scoreboard alone, the `ext=2`
  groups absent.
- **The summary extractor takes a `SummaryContext`** built by
  `Extract::summary_context()` — the scoreboard's state, nothing else. A
  context that is not live makes the pass a no-op (an empty `Summary`), so
  a final's 500 KB body is never read for live facts even when a caller
  hands one over; §3's rules themselves depend on nothing the scoreboard
  knows (the run survives period breaks, the makes carry their own side).
- **Nothing new fails an event.** The added scoreboard fields have no
  serde predecessor and only decorate, so like the betting lines (ruling
  17) a wrong type reads as absent; the deserialize and transform tiers
  are untouched, and the committed v2 goldens still bind. Nothing in a
  summary fails a game.
- **The flash is §3.7's filter at both sources.** The wire's `last_play` is
  the scoreboard's `lastPlay` when its type is in the one pinned table
  (`basketball::NBA_FLASH_TYPES`: timeout, challenge and review outcomes,
  technicals, flagrant; since the college lane, the league's table), else the summary's newest eligible play, else none — with and
  without a summary, so a degraded poll flashes less, never more. The
  filter is applied where the scoreboard play is built, so `Live::last_play`
  is already the filtered play and no unfiltered copy exists for the wire
  view or the backend's JSON DTO to disagree over (phase 6.3
  re-blessed every golden under it; the gift fleet's level-0 payload flashes
  timeouts-and-news too, NBA.md §3.7). Trailing whitespace is trimmed at the
  wire view (the defensive three-seconds technical's text ends in a
  newline).
- **The summary table** reads `header.competitions[0].competitors[*]`
  (`team.id`, `homeAway`, `fouls.{teamFoulsCurrent,bonusState,foulsToGive}`,
  `timeoutsRemaining` — the ledger by `homeAway` and the one team-id → side
  mapping every play resolves through, at finish), `plays[*]` (`id`,
  `sequenceNumber`, `type.id`, `text`, `scoringPlay`, `scoreValue`,
  `pointsAttempted`, `coordinate.{x,y}`, `team.id`, `awayScore`, `homeScore`,
  `participants[0].athlete.id`), and `boxscore.players[*]` (`team.id`,
  `statistics[0].names[*]` / `keys[*]`, `statistics[0].athletes[*].
  {athlete.id,stats[*]}`). Plays fold as they close — the run walk, the
  make ring, the newest scoring play, the flash candidate — and are never
  buffered whole; the PTS column is found by name (`PTS`, else the key
  `points`), never by position, and because `names` may stream after the
  athletes every row keeps its numeric cells until finish.
- **Document order is play order.** `plays[]` is chronological while
  `sequenceNumber` is posting order and not monotone (late-posted review and
  foul rows sit at their clock with higher numbers), so §3.4–3.6's "in
  order" is the array's. `seq` is the news key and nothing else.
- **A step no single basket explains is a correction** (§3.5): both sides
  rising, or a side falling, on a scoring play — a row ESPN revised — ends
  the run with `Quirk::RunCorrection` and starts none; the next clean step
  starts fresh. Only scoring plays step (2026-11-10): the dead-ball rows
  around free throws and stoppages carry stale or future scores (ORL@GS's
  two stale rows after the tying putback, which the first walk read as a
  correction and then counted the putback again).
- **Bounds** (each documented at its constant, overflow degrades): the make
  ring keeps the newest `MAX_MAKES` = 128 (the wire's cap) as a ring, never
  every play; `ATHLETES_PER_TEAM` boxscore rows per team (18 for the NBA's
  fifteen contracts and three two-way players; 40 since the college lane),
  one more is `Quirk::BoundedOverflow` and unlisted; `STAT_COLUMNS` = 16 numeric cells
  per row (ESPN's row has fourteen), a PTS column past them is the same
  quirk; a third header competitor or player block is a quirk and ignored;
  strings at `MAX_STRING_BYTES` (ruling 2), compare keys at `ID_BYTES` = 24
  (ruling 16); a coordinate outside −100..=200 ft is the sentinel.
- **Quirks** (`common::Quirk`): `LedgerGlitch` (§3.3's impossible penalty
  state: `foulsToGive` 0 under fewer than two team fouls — the one-poll
  reset; two teams out of timeouts and both in the penalty is real and
  stands), `UnplacedMake` (a made field goal with no team, the sentinel, or
  a team matching neither side — once per body), `RunCorrection`, plus the
  shared `UnknownStatusName` (the five NBA names and STATUS_DELAYED are
  known), `FinalDetailMismatch` (`altDetail` against the period: none ↔ 4,
  "OT" ↔ 5, "{n−4}OT"), `MalformedRecord` (a final's `total`, as the
  pregame's) and `BoundedOverflow`. Quiet by design: a scoring play whose
  text has no " makes " (a placeholder's "makes 2-foot shot", a goaltending
  award) has no scorer and no quirk; a missing ledger field is absence, not
  a glitch; a placeholder-typed make (91) is a make like any other, but
  never the newest score (2026-11-10: ESPN re-types it in place under the
  same id and `sequenceNumber`, so the news must wait for the real play;
  a held score then loses `marked` when the placeholder's mark is newer).

## The college basketball lane (2026-11-09, NCAAB.md phase B4)

NCAA men's basketball joins the NBA in `basketball.rs` the way college
football shares `football.rs`: one table, one sink, one wire format.
`firmware-rs/NCAAB.md` §3 is normative; the corpus is
`backend/testdata/basketball/mens-college-basketball/` with its
`PROVENANCE.md`. What is specific to the lane, decided here so nobody
relitigates it:

- **Properties, not a league.** `basketball::Rules` is a product of
  independent axes — `rank_line`, `ledger`, `frame_shift_y`, `regulation`,
  `flash_types` — with `Rules::NBA` and `Rules::MENS_COLLEGE`; the backend's
  `BasketballLeague` resolves one at the edge (D2, ruling 8 generalised).
  Nothing in the crate asks which league it reads. `Extractor::game_detail`
  takes the rules and the extract carries them, so `summary_context()`
  stays the only road to a summary pass and the two passes cannot disagree
  about the league. The games list takes none: its state and the
  deserialize tier are the same for every league.
- **College per §3:** no ledger lane (the header's fouls and timeouts are
  never read — ESPN publishes zeros, and zeros there are the league's
  normal, so no `LedgerGlitch` either); ESPN's y plus one foot, after
  rounding and before the wire's clamp (D4: the wire's y is feet from the
  backboard plane for every league); the flash table {578, 579, 521, 215,
  216} — never the TV timeout (580) or the placeholder (91); `altDetail`
  judged against two halves, so a college overtime is period 3 and quiet;
  and the pregame team line by football's rank rule, `common::team_lines`
  (promoted at its second user, ruling 15; football byte-identical). The
  note is the pregame's second line as in the NBA; college has no series.
- **New scoreboard fields** (`curatedRank.current`, and
  `shortDisplayName` now kept as text) decorate like every court-screen
  field: a wrong type reads as absent, nothing fails an event.
- **Colours** are optional for both leagues (ruling 18): the corpus's
  `pregame_colourless` (West Coast Baptist) keeps its game.
- **Bounds:** `ATHLETES_PER_TEAM` 18 → 40 (college lists 14–18 a team and a
  non-Division-I side listed 37; the extractor runs only on the backend).
- **Quiet by design:** college summaries post the dead-ball rows around
  free throws (substitutions, a TV timeout, rebounds) with a stale or a
  future score, two to four times in each full game of the corpus. The
  first walk read them as corrections (twice in `end_of_regulation`, 190
  times over the first night's live summaries); since §3.5 walks scoring
  plays only, the corpus is quiet.

## Lanes and validation

- Engine lane: `src/path.rs` + its tests. Hard subsystem — strongest model,
  richly briefed, reviewed line-by-line by the orchestrator.
- Sport lanes (×4, disjoint files): `src/{sport}.rs` + corpus tests, built
  on the frozen engine API and the inventory reports.
- Backend migration lane: adapter + `types.rs` deletion + the byte-parity
  harness, after sport lanes land.
- The orchestrator reads every diff, runs every test, and commits with
  explicit pathspecs. Agents do not run git (kickoff rules).
