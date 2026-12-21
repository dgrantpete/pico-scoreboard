# The knob, the slate screen and the wire changes behind them

**Status, 2026-12-20.** The input firmware is written and proven on hardware
but not committed. The gestures (section 4) are built, host-tested and
compiled, not yet tried on the real knob and not committed. The slate screen
and the wire changes are decided and not built. One release has shipped ahead of them
(`2026.12.21-9c34c54`, section 7). This file is the record of what was decided
and why, and the order of what is left; the figures and byte layouts are in
the proposal page, https://claude.ai/artifact/2KqwHCUrpM1vh56omBoCuX
(private to the owner; revision 3), which this file summarises and does not
replace.

## 1. What this is for

A unit with a rotary encoder in place of the two buttons: the first is the
hand-wired board for the owner's father (Christmas 2026), and the controller
PCB takes either. A knob has direction and speed, which two buttons do not, so
it can pick a game out of a day's slate instead of stepping through it. That
needs one new screen, and the screen needs data the device does not have
today: a games list carries only an id and a state for each game.

## 2. Input firmware (built, proven, uncommitted)

Both PIO programs were rewritten and share one PIO block (PIO1), each on its
own state machine: 25 of 32 instruction words.

| | Before | Now | Where |
|---|---|---|---|
| Button | 26 words | 15 | `crates/scoreboard-input/src/button.rs` |
| Encoder | 27 words, fixed at address 0, adjacent pins | 10, any address, any two pins | `crates/scoreboard-input/src/encoder.rs` |

- **Button.** An edge is accepted on the sample that sees it, the pin is then
  ignored for the debounce window, and after the window the pin is compared
  with the reported level again. Every press therefore gets a release. The
  decoder keeps its clock in machine cycles, resolves whole wraps of the
  counter against the CPU clock, and is told at every drain what time it is
  (`drained`). The program it replaced had three defects, measured before it
  was deleted and recorded in `button.rs`'s module docs: a tap shorter than the
  window lost its release and fired a long press; the decoder's clock fell
  0.5 to 1 ms behind per edge, so after roughly 500 presses since boot every
  press read as long; and after 24.8 days without a press the clock was left
  24.8 days behind. **Every fielded two-button unit has these until it takes
  the release that carries the new program.**
- **Encoder.** No jump table. It waits for each edge of channel A and takes
  the direction from channel B's level; the next `wait` instruction is built
  from the count's lowest bit and run with `mov exec`. The count is published
  to an RX status register (`mov rxfifo[0], isr`, RP2350 only), so the CPU
  reads the current count whenever it likes: no FIFO, DMA or interrupt. It
  gives 2 counts per click on an EC11 where the table gave 4; the click count
  is the same, and 4x is available by running the same program on a second
  state machine with the pins swapped.
- **Evidence.** `cargo test -p scoreboard-input` (107 + 4 when the programs
  were proven; 136 + 4 + 9 with section 4's tests). `encoder_duel.rs`
  runs the original table program and the new one on identical chattering
  signals: over 100,000 quarter steps the new count is always the old count
  halved, and both follow any signal whose edges are at least 10 cycles apart
  (67 ns at 150 MHz). On hardware (the father's board, 2026-12-20): the
  status-register self-check passed, 2 counts per click resting on odd counts,
  five clicks out and five back returned to the same count, 8 clicks caught in
  one 50 ms read, 5 presses gave 5 short presses, a 2 s hold gave one long
  press and no short one.
- **Driver.** `firmware-rs/app/src/inputs.rs`: `Controls::Buttons` (GPIO 10
  and 22, behaving toward the app as before) or `Controls::Knob` (A on GPIO
  18, B on 19, switch on 20, internal pull-ups). `KNOB_REVERSE` is `false`
  since 2026-12-21: on the father's board `true` made clockwise go to the
  previous game, against the first run's note that clockwise read as minus
  three without it. Clockwise is a positive turn, and a positive turn is
  the next game, the row below in the menu and brighter; that part was
  never wrong. Turns reach the poller as the knob's position, the
  running sum of its clicks, through a signal that keeps the newest value
  (`poller::knob_at`); presses as `Command::KnobPress(Press)` through the
  command queue. An event clip on screen takes a press, as it takes a
  button's, and the clicks of the read that dismisses it; the rest of that
  turn still reaches the board (BACKLOG 138; the event table is empty today).
  What the poller does with them is section 4.
- **Bench stopgap.** A knob build is selected at build time,
  `SCOREBOARD_BENCH_PINS=0,6,8,9 SCOREBOARD_BENCH_KNOB=18,19,20`, and a
  published build refuses both. It goes when the unit reads its wiring from a
  stored hardware description (section 8).

## 3. Gestures (decided)

| Gesture | On a game screen | On the slate |
|---|---|---|
| Turn one click | The slate opens with the frame one row past the game showing: right is next, left is previous | The frame moves one row; nothing is fetched |
| Stop for about 1.2 s | | Jump to the framed game, pinned |
| Press | Toggle pinned / auto-rotation | Jump now |
| Long press | Open the menu | Close the slate, open the menu |

In the menu, turning moves, pressing selects, and a long press or a timeout
saves and leaves. Brightness is a menu item (the father's unit has no light
sensor). Every turn ends pinned. No press-and-turn and no double press: both
are hard to discover, and a double press delays every single press.

## 4. Turns and presses that do something (built 2026-12-20 and 21, uncommitted)

Built, host-tested and compiled for the bench board. **Not yet run on the
knob.** No backend change. The gesture table for both kinds of unit is in
`scoreboard_input::menu`'s module docs.

1. **The gestures of section 3, without the slate.** With the menu closed a
   turn walks the day's games and pins the board; a short press pins or
   releases, with the padlock toast button B gives; a long press opens the
   menu. In the menu a turn moves the cursor either way, a press selects, and
   a long press, DONE or the 10 s timeout saves and closes. A menu the knob
   opens has a `BRIGHTNESS` row above the leagues; the buttons' menu is as it
   was. A press on that row hands it the knob (owner, 2026-12-21): until the
   next press a turn changes the brightness and the cursor stays, one click
   for 5 of the setting's 100, so one turn of the knob is the whole range.
   It stops at 5 and at 100 and does not wrap. The panel follows as the knob
   turns, a long press saves and closes from either state, and there is
   still one flash write, at the close.
2. **A turn is heard while a request is in flight.** Every wait on the
   network listens (`poller::Board::hear`). The loop's state is split into
   what a request borrows and the board a command changes, so there is still
   one owner and no lock. Nothing is cancelled: an answer for a game the
   board has left is dropped. The update check and an install do not listen.
   Every decision the loop makes between two requests is in one host-tested
   type, `scoreboard_model::poll::Course`, which the tests drive through the
   same calls the firmware makes; the firmware's loop is the requests, the
   toasts and the order of those calls.
3. **Turns add up.** The driver sends the knob's position, and a newer
   position replaces an unread one without losing a click (`menu::Position`).
   `Command::Turn` is gone.
4. **A pinned board keeps its lists fresh** on a clock of their own
   (`poll::Pacer`): every five minutes, and once more on the tick after its
   game's detail first answers 404 (once for each absence, not at every
   poll that answers 404). If every league's list fails on such a pass the
   pinned game is polled all the same, and the lists wait out their five
   minutes again. A pin holds its game when another game starts. **It holds
   it through an absence too** (owner, 2026-12-21): the backend leaves a
   baseball game out of its list, and answers 404 for it, for as long as
   rain has stopped it, and a list that will not decode names no game. The
   board stays on the game with its last screen up, the game's detail is
   still the one request each poll makes, and play that resumes is on the
   panel at the next poll with nothing touched. When the game has been
   absent for three hours without a break (`poll::PIN_ABSENCE_MS`) the pin
   is released, without a toast, and the rotation resumes from its top.
   This is BACKLOG 133, and two-button units get it too.
5. **The order is in play, still to start, finished** (`Slate`). The
   rotation still shows only the games in play while there are any; the knob
   walks all of them.

**Chosen where section 3 was silent; each is the owner's to overrule.**

- A turn is fetched once, when the knob has rested 300 ms
  (`poll::TURN_SETTLE_MS`). Until then each click moves the board's place
  and the spinner is up. A turn does not refresh the lists.
- A poll that falls due while the knob is turning waits for the knob to
  rest, but only until the turn is five seconds old
  (`poll::TURN_HOLD_MS`, `Course::wake`). After that the board polls on its
  own clock through the turn, asking for the game it is on at that moment,
  and the turn is still fetched when it rests. A hand never gets that far;
  an encoder whose contacts chatter never rests, and without the limit it
  would stop the polls and the update check for good.
- A tick whose fetch was held back for a turn that began while it was in
  flight is no poll: it neither ends a run of failed polls nor adds to one
  (`poll::Tick::HeldBack`).
- A turn counts from the game on the panel. The board's place can be a game
  ahead of it, while a rotation's fetch is out or after a fetch that failed,
  and a click counted from there would land one game past the one meant.
  Once the panel has gone to `no games` there is no such game: the next
  turn counts from the board's place, and a pin is not sent back to the
  game that was up before the day emptied (`Course::target`).
- If the fetch for the game a knob stopped on fails, the choice stands, the
  spinner comes down and the next poll asks again: what a failed skip does,
  and every failed poll. If it answers 404 the game is not on the backend
  and was never on the panel, so the pin does not stay on it: it goes back
  to the game the panel shows, pinned, and that game is polled again from
  the next poll (`Course::answered`, `Slate::pin_to`). The lists are looked
  at once, early, which takes a game that has really gone out of the walk.
  A skip that moves a pinned board onto such a game is put back the same
  way, and so is a pin pressed while the rotation is fetching one. So a pin
  only ever holds a game whose last screen is the one that is up. If the
  panel's game was itself being held when the board was turned off it, it
  is held again, and its three hours start over.
- A turn wraps at either end of the day. With one game it pins that game and
  refetches it; with none it does nothing.
- A turn shows no padlock: every turn ends pinned, and a toast over each
  game chosen would be in the way. The press that releases the pin shows
  one.
- A game a pin is holding has a place of its own after the day's last game,
  outside the rotation: one click on from it is the top of the day and one
  back is the last game. Turning or skipping off it lets it go, and it
  cannot be turned back to while no list has it.
- The three hours run from the first look at the lists that does not find
  the game, and are checked at each look after, so the release can come up
  to five minutes past them. A list that names the game again, or a detail
  that is found, starts the count over; so a game whose league's list will
  not decode while its detail still answers is never released, and is live
  on the panel throughout. A look that fetched no list at all releases
  nothing: after an outage the pin waits for the first look that works.
- A pin released by hand during an absence leaves the last screen up until
  the rotation's next step, usually the next poll, which is the top of the
  rotation.
- A game the knob stopped on gets a full dwell before the rotation moves
  on, if the pin is released by hand.
- A poll that is answered and has nothing to put on the panel, a 404 or an
  answer for a game the board has since left, takes the error screen down
  if it is up and puts back the game screen it went up over
  (`Store::lift_error`, BACKLOG 139). So an outage during an absence ends
  at the first 404, on the held game's last screen, and not hours later
  when the game returns or the pin lets go. When the error screen goes up
  is unchanged: five failed polls, and a 404 has never been a failed poll.
- In the menu a turn wraps through DONE both ways, as button A does one way.
- `BRIGHTNESS` is the first row.
- While the knob is the brightness row's, the cursor's bar moves off the row
  and onto its number: the word is drawn plain and the number sits in a box
  at the right-hand end. Resting, the row is barred from end to end like any
  other. Two dark columns separate the word from the box.
- A turn against either stop does nothing, and says nothing.
- A setting that is not a multiple of 5 goes to the next multiple in the
  direction turned (owner). One outside 5 to 100, which only the settings
  page or a hand-written file can leave, comes into the range on a turn
  towards it and is left alone by a turn away, so no click moves the panel
  against the hand.
- On a board with no light sensor the setting is the level: 100 is full and
  50 is half as bright to the eye (`brightness::SetBrightness`). **Approved
  by the owner, 2026-12-21.** As a bias on an assumed bright room, which is
  what it is on a board with a sensor, 50 to 100 would all be full. Boards
  with a sensor are unchanged. The knob's twenty settings are nineteen panel
  levels there: 5 and 10 are both the duty floor (13 of 255), and the next
  few clicks are small (14, 15, 17, 19, 23, 28).
- An event clip on screen takes a turn, as it takes a press. Today that is
  only the clicks read as it is dismissed; the turn's later clicks walk the
  games (BACKLOG 138).
- The crest warmer still warms only the games the rotation visits, so a
  turn onto another game fetches its own two crests.

**Two-button units change in five ways**, all from items 2, 4 and 5. A press
is acted on when it lands and not a request later. A press during a skip is
rejected with the dimmed toast, where it used to queue a second skip (what
`tests/burst.rs` has always described). Games still to start rotate before
finished ones. A locked board refreshes its lists, holds its game when
another starts and while no list names it, and unlocks when its game has
been gone for three hours. And when the game on the panel drops out of the
rotation or leaves the day, the next rotation or skip lands on the
rotation's first game, where it used to land on its second (BACKLOG 137).

**Evidence.** Host tests: `scoreboard-model` 272 (the slate's order, turns,
pins and held games; `TurnSettle`; `Pacer`; `Course`, driven tick by tick
against a stand-in backend, through a rain delay, an outage and the three
hours; and the error screen coming down, in the store and beside the
course) and `scoreboard-input` 136 + 4 + 9 (the menu under a knob
and its brightness adjustment, `Position`, `SetBrightness`, and
`tests/knob.rs`, which follows a turn from the driver's report to its one
fetch through the menu and the real `Course`, and states which way a
positive turn goes). Two golden screens were
added, `menu_knob` and `menu_knob_adjusting`, and no existing frame changed.
The default image, the boot-integrated image and the bench knob image build,
and clippy is clean on stable and on 1.100.1. The poller's task arena is
17,000 B, up 128, and a snapshot is 3,776 B, up 8, for the number a menu row
can now show. Not covered by any host test: `Board::hear` itself, that the
firmware makes `Course`'s calls in the order the tests do, and its two
calls of `Store::lift_error`.
**None of it has run on the father's board:** how the 300 ms rest feels,
whether the spinner is the right answer to a click, and how the brightness
follows the knob, at the dim end above all, are for the bench.

## 5. The slate screen (decided)

- **Layout.** Six rows of 10 pixels in `spleen_5x8`, from y = 2 to y = 61.
  A row is: status icon (3x6, outside the frame), away colour chip (3x6) and
  abbreviation, away score right-aligned, home chip, abbreviation and score,
  status at the right, and a scrollbar at the right edge when there are more
  games than rows. Exact columns are in the proposal's geometry table.
- **States by form, not only colour.** In play: a green play triangle, white
  scores, the period in green. Live but stopped (halftime, intermission,
  delay): a green pause mark. Still to start: no icon, no scores, the start
  time. Finished: no icon, the loser greyed, `F`, `F/OT` or `F/SO`.
- **Words are the game screens' words.** `Q1` to `Q4` for basketball and
  football, `1ST` `2ND` `3RD` for hockey, `HALF`; soccer shows the half and
  never the minute. Glyphs may touch the cursor frame: the owner relaxed his
  dark-gap rule for this screen on purpose.
- **Cursor.** A one-pixel yellow frame, and yellow means nothing else here.
  Its bottom line drains during the dwell so the jump is not a surprise.
- **No league cue, no idle animation.** Look-alike colour chips are accepted.
- **Loading.** On a jump the list dims to half and the chosen row's frame
  pulses at once; after 300 ms a small spinner replaces that row's status.
  The game screen replaces the list in one commit when the detail and both
  crests are in.
- **Idle.** When nothing is in play, game cards alternate with the slate: a
  card, then the slate with the frame on that game, the frame cross-fades to
  the next game and lingers, then that game's card (about 6 s of slate inside
  each 60 s; starting values for the bench). With games in play the cards cut
  directly and the slate is one click away. The pregame and final cards stay:
  they are what a chosen game looks like.
- **Cost.** About 3.3 KB of RAM by estimate, not measured; BUDGET.md has
  about 1.4 KB above its 40 % floor after that.

## 6. Wire and backend changes (decided, one breaking release)

- **The rows ride the existing games list.** No new route and no `ext`
  negotiation: the list format changes outright (list version 3). A row
  carries both teams' abbreviations and colours, scores, start time and
  status, about 36 bytes a game. The backend makes no new ESPN request: the
  league scoreboard it already fetches and caches for 5 s holds all of it.
  Rows are capped at 48 a league (live first, then upcoming, then finished) so
  the largest college Saturday fits the 4,096-byte buffer, and the device
  keeps at most 64 rows.
- **Basketball loses its `ext` levels.** One detail format, identical to
  today's level-2 bytes with every block required. Fielded firmware already
  asks for level 2 and keeps working; only new firmware against a rolled-back
  backend fails.
- **Two request savings, in the same release.** Leagues with nothing in play
  and cards that cannot change are asked every 5 minutes, not every poll: an
  idle six-league board goes from about 8 requests a minute to about 2.
- **The owner's constraint:** calls are fine where needed, but cache
  short-term wherever possible, on the device and on the backend.

## 7. Releases

1. **Done: `2026.12.21-9c34c54`, stable and dev.** Update checks hourly, and
   one check when the error screen first goes up. It had to ship first: a
   faster check only shortens an outage if the boards already have it.
2. **Next: everything else, together, once clean.** The new input programs
   on every unit, the knob behaviour, the slate, the list format, basketball
   without `ext`, the request savings, and the hardware description. Before
   it: run the new button program on a real two-button unit (the hardware
   proof of 2026-12-20 was the knob board only: one button machine beside the
   encoder, never two button machines together); confirm from the backend's `fw device request` log lines that every
   fielded board reports `2026.12.21-9c34c54`, and rehearse on a bench board
   what old firmware does when the list changes (traced in the code only:
   error screen after five failed polls, update checks carry on). The backend
   and the firmware go out in one deploy; boards then lose scores for about
   five minutes each.

## 8. What this waits on

- **Hardware description.** A unit learns its wiring from a JSON description
  keyed by chip id (backend) and cached in flash, with nothing off the Pico
  module driven until a valid one is loaded. The format is agreed: optional
  items, each a tagged variant carrying its own pins, one base pin wherever
  the PIO forces pins to be adjacent, all or nothing. The father's board
  cannot run a published image until this exists, and must never run firmware
  with the old pin map. A description newer than the firmware reading it is
  rejected whole; a unit whose cached description is valid keeps it when a
  fetched one is not. Decided 2026-12-21: the backend's device table is a
  committed file in this repo; the backend's entry is authoritative over the
  device's cached copy; there is no form on the device for entering one by
  hand; a variant keeps its `"type"` field, as below, unless reading that on
  the device proves a real problem; and this ships in the same release as the
  slate. The father's board, as agreed so far:

  ```json
  {
    "v": 1,
    "i2c": [],
    "display": { "data_base": 0, "clock_base": 6, "output_enable": 8, "address_base": 9 },
    "light_sensor": null,
    "controls": { "type": "encoder", "ab_base": 18, "push": 20 },
    "panel_power": null
  }
  ```

  `ab_base` assumed adjacent encoder pins, which the old program needed and
  the new one does not: revisit that field when this is built.
- **Timezone.** The owner wants the backend's IP lookup to be the source
  again, not the settings page. Decided 2026-12-21: the settings page stops
  posting the browser's timezone by itself, and the manual override stays,
  above the IP lookup. Not built.
- **The father's unit before it is given:** real backend address (it holds
  the staging one), its name, and a published image.

## 9. Where things are

- Proposal page with all figures: the artifact above. The scripts that drew
  them and the page's source are in `.claude/scratch/slate-proposal/`, which
  git ignores (`slate.js`, `lib.js`, `render.js`, `build.js`, run with bun).
- Defects found on the way: BACKLOG 131 to 135.
- Code: `crates/scoreboard-input/src/{button,encoder,encoder_duel,pio_model}.rs`,
  `firmware-rs/app/src/inputs.rs`, `main.rs` (`BENCH_PANEL_PINS`,
  `BENCH_KNOB`), `poller.rs` (the `KNOB` position signal, `Command::KnobPress`,
`Board::hear`), `brightness.rs`.
