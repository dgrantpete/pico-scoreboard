# The knob, the slate screen and the wire changes behind them

**Status, 2026-12-22.** The input firmware (section 2) is proven on hardware
and released. So is the first form of the gestures, in which a turn walked the
board. The list of games, the
wire changes behind it and the request savings (sections 3 to 6) are built on
the branch `slate-release`. **They are host-tested and compiled, no board has
run any of it, and nothing of it is released**; section 7 has what comes
first, and the question that waits for the owner. The hardware description
(section 8) is released, and section 10 says what of it has run on hardware.
This file is the record of what was decided and why, what was built, and the
order of what is left. The proposal page the owner approved, with its figures,
is https://claude.ai/artifact/2KqwHCUrpM1vh56omBoCuX (private to the owner;
revision 3). Where it and this file differ, this file says what the code does.

## 1. What this is for

A unit with a rotary encoder in place of the two buttons: the first is the
hand-wired board for the owner's father (Christmas 2026), and the controller
PCB takes either. A knob has direction and speed, which two buttons do not, so
it can pick a game out of a day's slate instead of stepping through it. That
needs one new screen, and the screen needed data the device did not have: a
games list carried only an id and a state for each game.

## 2. Input firmware (built, proven, committed in `b65c609`)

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
- **Driver.** `firmware-rs/app/src/inputs.rs`. Which controls a unit has,
  and on which GPIOs, is in its hardware description (section 8):
  `"buttons"` with `a` and `b`, behaving toward the app as before, or
  `"encoder"` with `a`, `b` and `push`; every input is a switch to ground on
  the chip's own pull-up. There is no pin number in the firmware.
- **Which way the knob counts.** Two things decide it, and they are kept
  apart. The encoder machine counts `a`'s edges and takes the direction from
  `b`'s level, so **a description that swaps `a` and `b` reverses that unit's
  knob and changes nothing else**: a detent is still one click, a nudge still
  none, and the knob still rests on an odd count. That is how one board that
  runs backwards is put right, and it is proven on the simulator
  (`encoder.rs`,
  `swapping_the_two_channels_reverses_the_clicks_and_changes_nothing_else`:
  one chattering shaft, turned through both wirings), not yet on a board.
  `KNOB_REVERSE` in `inputs.rs` is the other: the one sign the firmware
  applies to every knob. It is `false` since 2026-12-21: on the father's
  board, `a` on GPIO 18 and `b` on 19, `true` made clockwise go to the
  previous game, against the first run's note that clockwise read as minus
  three without it. The two observations do not agree and why has not been
  found, so which value is right for a knob wired A to `a` and B to `b` is
  open; change it only for a reason that holds for every knob. Clockwise is
  a positive turn, and a positive turn is the next game, the row below in
  the menu and brighter; that part was never wrong.
- **Where turns and presses go.** Turns reach the poller as the knob's
  position, the running sum of its clicks, through a signal that keeps the
  newest value (`poller::knob_at`); presses as `Command::KnobPress(Press)`
  through the command queue. An event clip on screen takes a press, as it
  takes a button's, and the clicks of the read that dismisses it; the rest of
  that turn still reaches the board (BACKLOG 138; the event table is empty
  today). What the poller does with them is section 4.
- **The bench stopgap is gone (2026-12-21).** `SCOREBOARD_BENCH_PINS` and
  `SCOREBOARD_BENCH_KNOB` were deleted with the pin map they overrode. A
  bench board is described like any other unit: a row in the backend's
  table, or `PUT /api/hardware` on the board itself (section 8).

## 3. Gestures (built)

| Gesture | On a game screen | On the list of games |
|---|---|---|
| Turn one click | The list opens with the frame one row past the game showing: right is next, left is previous | The frame moves one row; nothing is fetched for it |
| Stop for 1.2 s | | Jump to the framed game, pinned |
| Press | Toggle pinned / auto-rotation | Jump now, pinned |
| Long press | Open the menu | Close the list without a jump, open the menu |

In the menu, turning moves, pressing selects, and a long press or a timeout
saves and leaves. Brightness is a menu item (the father's unit has no light
sensor). Every jump that completes ends pinned; one that does not leaves the
board as it was, pinned or rotating. No press-and-turn and no double press: both
are hard to discover, and a double press delays every single press.

A two-button unit has no way to open the list, but the idle list (section 5)
comes up on it by itself. While it is up, button A short opens the next
game's card at once and leaves the pin as it is, button B short opens the
framed game's card pinned, and the long presses do what they always do and
close the list.

## 4. Turns and presses that do something (built)

Two pieces of work. The first (`b65c609`, `5696c85`) made a turn walk the
board itself, and is in the release `2026.12.23-c9a227f`. The second
(`5cf42a8`, `5c4c5d6`, on the branch `slate-release`, unreleased) put the
list between the hand and the board: a turn moves a frame, and the board
moves when a game is chosen. What follows is the second. The gesture table
for both kinds of unit is in `scoreboard_input::menu`'s module docs.

1. **With the menu closed** a turn opens or moves the list; a short press
   goes to the framed game, or with no list up pins or releases, with the
   padlock toast button B gives; a long press opens the menu. In the menu a
   turn moves the cursor either way, a press selects, and a long press, DONE
   or the 10 s timeout saves and closes. A menu the knob opens has a
   `BRIGHTNESS` row above the leagues; the buttons' menu is as it was. A
   press on that row hands it the knob (owner, 2026-12-21): until the next
   press a turn changes the brightness and the cursor stays, one click for 5
   of the setting's 100, so one turn of the knob is the whole range. It stops
   at 5 and at 100 and does not wrap. The panel follows as the knob turns, a
   long press saves and closes from either state, and there is still one
   flash write, at the close.
2. **A turn is heard while a request is in flight.** Every wait on the
   network listens (`poller::Board::hear`). The loop's state is split into
   what a request borrows and the board a command changes, so there is still
   one owner and no lock. An answer for a game the board has left is dropped.
   One request can be cut short: a list asked for because the list was opened
   by hand, if it is still out when the jump is due (`Board::hear_in_pass`).
   The update check and an install do not listen. Every decision the loop
   makes between two requests is in one host-tested type,
   `scoreboard_model::poll::Course`, which the tests drive through the same
   calls the firmware makes; the firmware's loop is the requests, the toasts
   and the order of those calls.
3. **Turns add up.** The driver sends the knob's position, and a newer
   position replaces an unread one without losing a click (`menu::Position`).
4. **A pinned board keeps its lists fresh** on a clock of their own
   (`poll::Pacer`): every five minutes by default (the quiet refresh, section
   6), and once more on the tick after its
   game's detail first answers 404 (once for each absence, not at every
   poll that answers 404). If every league's list fails on such a pass the
   pinned game is polled all the same, and the lists wait out their
   period again. A pin holds its game when another game starts. **It holds
   it through an absence too** (owner, 2026-12-21): the backend leaves a
   baseball game out of its list, and answers 404 for it, for as long as
   rain has stopped it, and a list that will not decode names no game. The
   board stays on the game with its last screen up, the game's detail is
   still asked for at each poll, and play that resumes is on the panel at the
   next poll with nothing touched. When the game has been absent for three
   hours without a break (`poll::PIN_ABSENCE_MS`) the pin is released,
   without a toast, and the rotation resumes from its top. This is BACKLOG
   133, and two-button units get it too.
5. **The order is in play, still to start, finished** (`Slate`). The
   rotation still shows only the games in play while there are any; the knob
   walks every game that has a row.

**Chosen where section 3 was silent; each is the owner's to overrule.** These
are about the board and the menu. The list's own are in section 5.

- A poll that falls due while the knob is turning waits for the knob to
  rest, but only until the turn is five seconds old
  (`poll::TURN_HOLD_MS`, `Course::wake`). After that the board polls on its
  own clock through the turn, for the game whose card is under the list, and
  the turn is still fetched when it rests. A person reading down a long list
  gets that far and sees nothing of it; an encoder whose contacts chatter
  never rests, and without the limit it would stop the polls and the update
  check for good.
- A tick whose fetch was held back for a turn that began while it was in
  flight is no poll: it neither ends a run of failed polls nor adds to one
  (`poll::Tick::HeldBack`).
- A turn counts from the game on the panel. The board's place can be a game
  ahead of it, while a rotation's fetch is out or after a fetch that failed,
  and a click counted from there would land one game past the one meant.
  Once the panel has gone to `no games` there is no such game, and a pin is
  not sent back to the game that was up before the day emptied
  (`Course::target`).
- A pin only ever holds a game whose last screen is the one that is up. A
  skip that moves a pinned board onto a game that answers 404 is put back on
  the panel's game, and so is a pin pressed while the rotation is fetching
  such a game (`Course::answered`, `Slate::pin_to`). The lists are looked at
  once, early, which takes a game that has really gone out of the walk. If
  the panel's game was itself being held when a skip moved the board off it,
  it is held again, and its three hours start over. A jump that comes to
  nothing does not restart them.
- A jump shows no padlock: a completed jump ends pinned, and a toast over each
  game chosen would be in the way. The press that releases the pin shows
  one.
- A game a pin is holding has a place of its own after the day's last game,
  outside the rotation, and no row: one click on from it is the first row and
  one back is the last. Once the board has gone to another game it cannot be
  turned back to while no list has it.
- The three hours run from the first look at the lists that does not find
  the game, and are checked at each look after, so the release can come up
  to one quiet refresh past them, five minutes by default. A list that names the game again, or a detail
  that is found, starts the count over; so a game whose league's list will
  not decode while its detail still answers is never released, and is live
  on the panel throughout. A look that fetched no list at all releases
  nothing: after an outage the pin waits for the first look that works.
- A pin released by hand during an absence leaves the last screen up until
  the rotation's next step, usually the next poll, which is the top of the
  rotation.
- A game chosen from the list gets a full dwell before the rotation moves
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
  only the clicks read as it is dismissed; the turn's later clicks open the
  list and move its frame (BACKLOG 138).
- The crest warmer warms only the games the rotation visits, so a jump to
  another game fetches its own two crests.

**Two-button units changed in five ways with the first piece**, all from
items 2, 4 and 5. A press is acted on when it lands and not a request later.
A press during a skip is rejected with the dimmed toast, where it used to
queue a second skip (what `tests/burst.rs` has always described). Games still
to start rotate before finished ones. A locked board refreshes its lists,
holds its game when another starts and while no list names it, and unlocks
when its game has been gone for three hours. And when the game on the panel
drops out of the rotation or leaves the day, the next rotation or skip lands
on the rotation's first game, where it used to land on its second (BACKLOG
137). The second piece adds the idle list and the request savings.

**Evidence.** Host tests only, at `50e84b6`: 1,610 in the workspace, all
passing, of which `scoreboard-model` has 378 (265 in the crate, and
`browse`, `savings`, `slate_rows`, `slate_view` and `warmer` beside it) and
`scoreboard-input` 152 (137, `burst` 4, `knob` 11). They drive the real
`Course` tick by tick against stand-in backends, with loops written for the
tests that make the firmware's calls; BACKLOG 163 lists what those loops do
not copy.

## 5. The list of games (built, never run on a board)

The proposal called it the slate screen, and the code still does:
`crates/scoreboard-render/src/slate.rs` draws it,
`crates/scoreboard-model/src/browse.rs` holds where it is, and `Course` in
`poll.rs` decides everything it does.

- **Layout.** Six rows of 10 pixels in `spleen_5x8`, from y = 2 to y = 61;
  fewer than six games sit in the middle. A row is: status icon (3x6, outside
  the frame), away colour chip (3x6) and abbreviation, away score
  right-aligned, home chip, abbreviation and score, status at the right, and
  a scrollbar at the right edge when there are more games than rows. The
  columns are constants at the top of `slate.rs`, pinned to exact pixels by
  its tests. An abbreviation shows five glyphs, or as many as fit before its
  score.
- **States by form, not only colour.** In play: a green play triangle, white
  scores, the period in green. Live but stopped: a green pause mark. Still to
  start: no icon, no scores, the start time, or the weekday if it is not
  today, or nothing while the unit has no UTC offset. Finished: no icon and
  the loser greyed; a game that ended level greys neither. Called off: no
  icon, no scores, the word in grey.
- **Words are the game screens' words**, in at most five glyphs, written by
  the backend (`crates/scoreboard-espn/src/row.rs`):

  | Sport | In play | Stopped | Finished |
  |---|---|---|---|
  | NBA | `Q1` to `Q4`, `OT`, `2OT` | halftime `HALF`; a break keeps the period | `FINAL`, `F/OT`, `F/2OT` |
  | NFL, college football | `Q1` to `Q4`, `OT`, `2OT` | halftime `HT`; a break keeps the period | `FINAL`, `F/OT`, `F/2OT` |
  | College basketball | `1ST`, `2ND`, `OT` | halftime `HALF`; a break keeps the period | `FINAL`, `F/OT` |
  | NHL | `1ST` to `3RD`, `OT`, then `SO`, or `2OT` in the playoffs | the period just played | `FINAL`, `F/OT`, `F/SO`, `F/2OT` |
  | MLB | the inning, with an arrow for its top or bottom | never | `FINAL`, `F/10` and up |
  | Soccer | `1ST`, `2ND`, `ET`, `PENS`, never the minute | `HT`; other breaks keep the phase | `FT`, `AET`, `PENS` |

  Postponed is `PPD` and cancelled `CANC` in every sport (confirmed by the
  owner, 2026-12-23; `called_off_word` in `row.rs`). Glyphs may touch
  the cursor frame: the owner relaxed his dark-gap rule for this screen on
  purpose.
- **Cursor.** A one-pixel frame in the accent colour, yellow by default, and
  nothing else on the screen uses it. Its bottom line drains from the right
  during the 1.2 s dwell, so the jump is not a surprise.
- **Scrolling.** The list opens with the game being left on the third row
  where the ends allow it. The frame walks down to the fifth row, or up to
  the second, and then the list moves under it. Both ends wrap.
- **No league cue, no idle animation.** Look-alike colour chips are accepted.
- **Loading.** On a jump the list dims to half and the chosen row's frame
  pulses at once; after 300 ms (`SLATE_SPINNER_DELAY_MS`) a small spinner
  replaces that row's status. The game screen replaces the list in one commit
  when the detail and both crests are in.
- **The order holds still while the list is open** (`Slate::freeze`). Scores
  and periods change in place; games that join, leave or change group wait
  for the list to close.
- **Idle.** When nothing is in play, the board is not pinned and the rotation
  period is at least 12 s, each step of the rotation passes through the list:
  6 s before the step is due the list replaces the card with the frame on
  that game, after 1.5 s the frame cross-fades to the next one in 250 ms, and
  at the step's own time that game's card opens. The 6 s come out of the
  card's time, so a lap of the day takes as long as it did. The step's
  requests are made behind the list; if the card is late the list waits for
  it, a minute at most. A turn takes the list over from the row the frame is
  on. If the refresh finds a game in play the list closes and the board goes
  to that game. With games in play the cards cut directly and the list is one
  click away. The pregame and final cards stay: they are what a chosen game
  looks like. **Every unit shows the idle list, with a knob or without**
  (confirmed by the owner, 2026-12-23): one constant, `IDLE_LIST` in
  `poll.rs`.

**Choices made while building it; each is the owner's to overrule.**

- *Choice:* the durations: 1.2 s dwell (`poll::TURN_SETTLE_MS`), 6 s idle
  list, 1.5 s rest and 12 s shortest rotation (`IDLE_LIST_MS`,
  `IDLE_REST_MS`, `IDLE_MIN_ROTATION_MS` in `browse.rs`), 60 s wait for a
  late card (`IDLE_PATIENCE_MS`), and a pulse of 800 ms. All are starting
  values for the bench.
- *Choice:* games without a row are not stopped on and not counted. With no
  rows at all a turn does nothing.
- *Choice:* a jump that fails, or finds the game gone, gives the list back
  with the frame where it was and tries nothing by itself. A press tries
  again. Untouched, the list closes after ten seconds (`LIST_PATIENCE_MS`).
- *Choice:* a turn while a game loads takes the choice back and moves the
  frame on from there.
- *Choice:* only a jump that completes changes the pin. One that fails, finds
  its game gone, is taken back by a turn or is overtaken by a skip leaves the
  board as it was before: on the panel's game, pinned if it was pinned and
  rotating if it was not (`Course::undo_jump`). So does closing the list
  without a jump. A game the pin was holding through an absence is held
  still, and its three hours run on from when they began. If the
  menu has closed the list with the jump still out and the board is then
  pinned or released by hand, that is what it goes back to.
- *Choice:* closing the list without a jump gives the card its whole dwell
  again.
- *Choice:* a game already loading when the menu opens still arrives, under
  the menu.
- *Choice:* a turn on the error screen opens the list over it. The idle list
  never covers an error.
- *Choice:* in the idle list's first 1.5 s, while the frame is still on the
  old game, button A means the next game, and button B and the knob's press
  mean the framed one.
- *Choice:* if the next game's detail answers 404, the idle list closes on
  the old card. A step to or from a game without a row is a direct cut.
- *Choice:* when a game starts, the old card is up again for the length of
  one fetch before the new game's.
- *Choice:* a list whose framed game loses its row closes.
- *Choice:* a pin whose three hours run out while the list is open is
  released at the next look at the lists after it closes.
- *Choice:* a pregame's and a called-off game's scores are sent as 0 and not
  drawn, and ten or more overtimes read `F/OT`.
- *Choice:* an MLB arrow sits one dark column left of its inning, in the same
  green.
- *Choice:* crest warming stops when the idle list is due.
- *Choice:* the frame-time probe reports the list as a screen of its own.

**Cost, measured in the build.** The published image has 314,736 B of static
RAM, 4,752 B under the 40 % ceiling, as of `5c4c5d6`, and 8 B more
since the quiet refresh became a setting; before this work a bench build had
315,508 B, and 3,072 B of what the published image saves is its smaller debug
buffer. The image is 1,339,452 B, 85.2 % of its partition. The screen's
22,752 B of flash have not been explained (BACKLOG 158). BUDGET.md has the
steps. Frame time with the list up has not been measured.

## 6. Wire and backend changes (built, one breaking release)

- **The rows ride the existing games list**, which is now list version 3
  (`crates/scoreboard-wire/src/games.rs`, the layout table; SPEC section 3).
  No new route and no negotiation. Version 2 is deleted at both ends. A game
  is 12 bytes without a row and at most 60 with one, at today's nine-digit
  ids. A row carries both teams' abbreviations and colours, scores, start
  time and status, with flags for play stopped, the inning arrow and a game
  called off. The backend makes no new ESPN request: the league scoreboard it
  already fetches and caches for 5 s holds all of it.
- **Caps.** The backend sends rows for at most 48 games a league and a body
  of at most 3,584 bytes, dropping the least urgent rows first (finished,
  then to start), and logs what it dropped (`encode_game_list` in
  `backend/src/shared/wire.rs`). The device keeps 64 rows across all leagues
  and 160 games. A game without a row still rotates, pins and polls.
- **The tag** is a hash of the body, so it changes with every field a row
  shows. A list of a league in play therefore comes back whole more often
  than it did; the proposal estimates how often, and nobody has measured it.
  The version byte is in the hash, so a unit that cannot read version 3 is
  never answered 304. The JSON list has a tag of its own, over its own body.
  That departs from the plan, which had one tag for both, on purpose: the
  packed list leaves out rows that the JSON list still shows, and under its
  tag a browser would be told that a score in one of those had not changed.
- **A game never leaves the list because its row is bad.** Two older ways to
  lose a whole game are still there (BACKLOG 156).
- **Basketball lost its `ext` levels.** One detail format, byte for byte what
  level 2 was, every block required. Released Rust firmware asks for level 2,
  the backend ignores the parameter, and those units go on reading
  basketball. New firmware against a rolled-back backend fails, for
  basketball and for every list (section 7). The MicroPython firmware could
  read neither the longer basketball payload nor list version 3, and it does
  not matter: **no unit runs it** (the owner, 2026-12-23).
- **The crest warmer reads the rows.** It no longer fetches a game's detail
  to learn who is playing (BACKLOG 86).
- **Two request savings.** Both are the device's alone (`Slate::quiet`,
  `Slate::settled`, `Course` in `poll.rs`):
  - *Quiet leagues.* A rotating board asks for a league's list once in a
    quiet refresh, and not at every rotation, while nothing in it can change: no
    game in play, none due to start within ten minutes or at an unknown time,
    and no game in play that has gone missing in the last three hours, which
    is what a rain delay looks like from here.
  - *Settled cards.* The card of a game that is over, called off or more than
    ten minutes from its start is fetched when it opens and then once in a
    quiet refresh, on a pinned board too. The list's word is not enough: while the
    card's own detail, as last committed, still shows the game in play, it
    keeps its normal poll. Two backend machines can disagree for a while, and
    otherwise the last in-play screen could stay up for a whole quiet refresh.
  - Both are off from boot until a poll has worked, and again after any
    failed poll, any list request that failed, any request still unanswered
    at a tick, and a change of UTC offset. So five failed polls still take
    two minutes, and the error screen and its update check come no later. The
    quiet rule and a pregame's settled card also need the clock to have
    synced.

- **The quiet refresh is a setting** (owner, 2026-12-23: five minutes is right
  "as long as it's configurable somewhere"). `display.quiet_refresh_seconds`,
  300 by default, on the settings page beside the poll interval and the
  rotation. It is one period for everything that is not expected to change: a
  quiet league's list, a settled card, and every list on a pinned board. The
  loop reads it at every tick, as it does the other two, so a change needs no
  restart, and a shorter one shortens the wait already begun
  (`poll::Pace`). A unit whose stored settings are older takes the default.
  - *Not shorter than the poll interval.* The board looks at nothing more
    often than it polls. It may be shorter than the rotation, and then quiet
    leagues are asked for at every step.
  - *Not longer than half an hour* (`QUIET_REFRESH_MAX_S`). It is added to how
    late an unannounced start is noticed and to how long a pin can hold past
    its three hours, which are checked only at a pass over the lists. And a
    quiet board may ask for nothing in between, so a backend that has gone is
    found out only at the next request. The five failures after that still
    take two minutes. The watchdog does not depend on it: a request without
    an answer ends the savings whatever the period is.
  - Anything else is refused as the other two are, with `400
    invalid_cadence`, and nothing in the request is applied.

  Requests a minute, six leagues, default cadence, counted over a simulated
  hour (`the_requests_of_an_hour`, `tests/savings.rs`). Crests, the clock and
  update checks are not in them:

  | Board | Before | Now |
  |---|---:|---:|
  | Nothing in play, rotating | 8 | 2.2 |
  | Nothing in play, pinned on a final | 3.2 | 1.4 |
  | Four leagues in play, rotating | 8 | 6.4 |
  | Six leagues in play, rotating | 8 | 8 |
  | Four in play, pinned on a game in play | 3.2 | 3.2 |

  What it costs, the longest time from a game's start to the board knowing,
  over simulated starts one second apart, with the backend's 5 s cache in it:

  | Case | Worst case |
  |---|---:|
  | A game that starts at its time or late | 64 s |
  | A game that starts unannounced, 60 s rotation | 304 s |
  | The same, 59 s rotation (five minutes is then no whole number of steps) | 358 s |
  | A pinned pregame card | 34 s |

- **Opening the list by hand refreshes it once**, in the dwell, so the scores
  a person reads are the newest (`Course::begin_refresh`). The request gives
  way to the jump.
- **The owner's constraint:** calls are fine where needed, but cache
  short-term wherever possible, on the device and on the backend.

**Choices made while building it; each is the owner's to overrule.**

- **Decided (owner, 2026-12-23):** a pinned board refreshes every league's
  list on the quiet refresh, quiet or not: every five minutes by default, and
  a setting. The proposal had 60 seconds, which is 6.4 requests a minute in
  place of 3.2 with four leagues in play.
- *Choice:* opening the list skips quiet leagues heard from within one quiet
  refresh, and makes no second pass if one is already out.
- *Choice:* a press, a skip or a jump always fetches, even a settled game.
- *Choice:* a league that lost a game in play is asked at the full pace for
  the whole three hours, even if the game returns and finishes. A list that
  will not decode can set this off.
- *Choice:* a called-off game keeps the state ESPN files it under. Its place
  in the order is that state's.
- *Choice:* a manual timezone change shows on the card at the next poll.
- *Choice:* a tick with no game to poll and a request still unanswered asks
  for the time, so that one lost request on a quiet day cannot reach the
  watchdog's limit. That gap is older than this work.
- *Choice:* a list request cut short for a jump drops its connection.
- *Choice:* an abbreviation over eight bytes is cut by the backend with a
  warning. A game id over ten bytes is skipped by the device with an error
  line, never cut.

## 7. Releases

1. **Done: `2026.12.21-9c34c54`, stable and dev.** Update checks hourly, and
   one check when the error screen first goes up. It had to ship first: a
   faster check only shortens an outage if the boards already have it.
2. **Done: `2026.12.23-c9a227f`, stable and dev.** The input programs of
   section 2, the first piece of section 4, and the hardware description
   (section 8).
3. **Next, not made: the list release.** Sections 3 to 6 and the timezone
   change (section 8a), commits `b0c073a` to `50e84b6` on the branch
   `slate-release` and the fixes from the review after them. Nothing of it has been published or deployed. **None of
   this code has run on a board: it is host-tested, linted and compiled.**
   The backend and the firmware must go out in one deploy, because the
   released firmware cannot read list version 3 and the new firmware reads
   nothing else.

**What the released firmware does when the list changes.** Its decoder
refuses every version-3 body at the first byte (tested on a copy of the
released source, `crates/scoreboard-wire/tests/fielded_list.rs`); the rest is
read in the code and not run.

- *Rotating:* its last card stays up while each poll fails. The fifth failure
  makes the update check, then puts the error screen up. Estimated at four to
  five minutes from the deploy to scores again.
- *Pinned:* no error screen. Its own game goes on being polled and shown, and
  it learns of the update from the hourly check. So up to an hour on one
  game, then the length of an install, about 100 seconds by the drill-day
  times.
- *Pinned after the change:* on a rotating board, a press of the pin button
  after its first failed list pass shows `no games`. The lists have been
  emptied and a pinned board does not need them, so each poll then counts as
  a good one: the count of failures goes back to nothing, the early update
  check is never made, and the unit waits for its hourly one.
- *Updates switched off:* it stays on the error screen. It asks for no
  update, early or hourly, until somebody switches them on.
- *While the deploy is rolling:* old and new backend machines both answer for
  a while. One league that an old machine answers makes the whole pass good
  and the count of failures start again, so the fifth failure comes later.

**What the new firmware does if the backend is rolled back.** It refuses a
version-2 list as the old firmware refuses a version-3 one, so every updated
unit goes through the same sequence in the other direction: failed polls, the
update check, the old image installed from the rolled-back backend. Read in
the code and not run. It can start later than at the cutover: a pass that
asked only some of the leagues and got none is not a failed poll, so a
rotating board goes on with the games of its quiet leagues until their quiet
refresh is up.

**Before it is made:**

- [ ] The question below answered.
- [ ] Every fielded unit seen on `2026.12.23-c9a227f` in the backend's
      `fw device request` lines.
- [ ] The hop rehearsed on staging with the bare Pico: today's released pair
      first, a mock day with games in play, then the new pair deployed; once
      rotating and once pinned. Record the first failure, the fifth, the
      check, the install and the confirmation.
- [ ] The mock run through nothing in play, a game that starts between two
      slow polls, a postponed game and 70 games in one league, with the
      requests counted against section 6.
- [ ] Staging rolled back to the released pair, and the unit seen to follow.
      That is the way out in production.
- [ ] The button program run on a real two-button unit, if it has not been:
      the hardware proof of 2026-12-20 was one button machine beside the
      encoder, never two together.
- [ ] A clean tree, `publish-fw --channel stable --deploy` at a quiet hour,
      and every Fly machine on the new release before walking away (BACKLOG
      88).

**After it is made: read each unit's timezone from the backend's log.** The
backend writes one `time served` line for each answer to `/time`, with the
unit's `device_id` and the `utc_offset` it was given, in seconds (`-` where
there is none), and no network address. The new firmware names itself on that
request (`X-Device-Id`), as it starts and then hourly; older firmware does not
and shows as `-`. Compare each unit's offset with where the unit is. The
lookup places a network address and can be wrong, and nothing remote can
correct it: somebody at the unit has to set the override on its settings page.
The line says what the lookup answered, not whether an override is set over
it.

**First on a board** (a `diag` build, a panel, the new backend). The gestures
can be made with no knob: `python tools/diag.py --host HOST knob 1`, `knob
short`, `knob long` (SPEC section 12).

1. `knob 1`: frame time and overruns with the list up, which is redrawn every
   frame for as long as it is open, above all while a game loads.
2. Rest until it jumps; press to jump; turn while it loads; a jump that
   fails.
3. Open the list on a slow network: the jump still arrives and the requests
   after it work.
4. A pinned final for fifteen minutes or more, once with a lost request: no
   reset.
5. The idle rotation through the list.

Only the panel can say how the dwell feels, whether the pulse and the idle
timings are right, and how the rows read across a room.

### Question for the owner (open)

**An evening on the father's board before the release?** Nobody has turned a
real knob through the list.

The other four were answered on 2026-12-23 and are in the text above: no unit
runs the MicroPython firmware (section 6), every unit shows the idle list and
the words are `PPD` and `CANC` (section 5), and the lists' five minutes on a
pinned board are a setting (section 6).

## 8. The hardware description (built 2026-12-21, never run on a board)

A unit learns what is wired to its Pico from a JSON description, and drives
nothing off the Pico module until it holds one that can be wired. **The
firmware has no pin map.** The format and every decision are host-tested;
the firmware that acts on them compiles in every configuration and has not
been flashed to anything.

- **The format** is `crates/scoreboard-hardware`'s, version 1: optional items,
  each a tagged variant carrying its own pins, one base pin wherever the PIO
  forces pins to be adjacent, all or nothing. A description newer than the
  firmware reading it is refused whole. The father's board:

  ```json
  {
    "v": 1,
    "i2c": [],
    "display": { "data_base": 0, "clock_base": 6, "output_enable": 8, "address_base": 9 },
    "light_sensor": null,
    "controls": { "type": "encoder", "a": 18, "b": 19, "push": 20 },
    "panel_power": null
  }
  ```

  The encoder's two channels are separate GPIOs and need not be adjacent
  (`ab_base`, in the draft of this section, assumed they were). Swapping them
  reverses the knob (section 2).
- **Two ways in, one rule between them.** The backend's table
  (`backend/src/hardware/devices.json`, a committed file, served at
  `GET /hw/<chip id>` with no key) and the unit's own API
  (`PUT /api/hardware`, the same document). **The backend's row wins wherever
  the backend has spoken.** What is set on the unit is used when the backend
  says it holds no row, and while the backend cannot be reached unless the
  unit is running a row it gave. There is no form for it on the settings
  page. Anyone on the unit's network can set one, as they can set its
  configuration, and a description that names the wrong pins drives them.
- **The unit's routes** (contract in `http/routes.rs`'s module docs).
  `GET /api/hardware`: the description the unit is bound to, or `404`.
  `PUT /api/hardware`: `202` and held in memory, or `400` with what is wrong
  in the description's own words. `GET /api/hardware/pins`: every header
  GPIO's function select, output enable, levels and pulls, read from the
  chip. `/api/status` gains `device_id` (the chip ID the table is keyed by)
  and `hardware`: `state` (`none`, `unstored`, `candidate`, `proven`,
  `failed`), `source` (`backend`, `local`), `reason` (words, when there is
  something to say) and `waiting_local`.
- **A description that has not run here is never the only thing the next
  boot can reach for** (`scoreboard_hardware::sync`). Confirmed firmware
  writes it to flash as a candidate, counted, before a pin moves, gives it
  two boots to stay up for thirty seconds, and then either stores it as
  proven or sets it aside and stays alive without it; pulling the plug
  starts the count again. Firmware on trial writes nothing: it binds from
  memory, and any reset puts the old firmware back. A candidate that was
  set aside is removed from flash when the firmware it failed under is
  replaced, or when the offer goes back to the proven description; left
  there, every power-on would run it again for two crash boots.
- **A trial is cleared by a lit panel, not by a description.** What confirms
  an image is thirty seconds of driving a *display* from the unit's
  description. Hardware that started with no display in it clears nothing,
  and the image is given up at five minutes like one that found no
  description. **A unit described with `"display": null` therefore takes no
  update over the air**: every update's trial ends in the old firmware coming
  back, and the old firmware then refuses that version. That is the
  deliberate cost of describing a unit with no display; the other choice was
  an update that could be confirmed with the panel dark. Its status says so
  while the trial runs (`reason`).
- **What carried a trial is stored first.** The moment an image is
  confirmed, the description it ran on is written as the proven record,
  before the backend is asked anything and before any answer can stage a
  different one over it.
- **An unconfirmed image installs nothing** (BACKLOG 134, fixed with this).
  An update check that finds a newer version while the running image is
  still on trial reports it and writes nothing; the check after the
  confirmation installs it.
- **How a unit in the field crosses over.** Its old firmware has its pins
  compiled in; the new firmware arrives with none. The new image boots
  unbound inside the update's own trial, joins, asks, binds with no reset,
  and the panel comes on. It is confirmed only after thirty seconds of
  driving the panel from a description, with the rest of the health gate,
  and the description is stored then, at once. An image still driving no
  panel at five minutes is given up: the watchdog is starved and the
  bootloader puts the old firmware, and the panel, back. The backend offers
  firmware only to a chip ID with a
  row, or to a unit that says it is already running from a proven
  description (`X-Hardware: described`), so a unit with neither keeps the
  firmware that knows its pins.
- **A unit with no description** runs its radio, settings page, poller and
  updates, with a dark panel and the LED on its slow blink, and asks the
  backend again every twenty seconds for five minutes and every minute after.
  A unit with one asks once as it starts and then hourly. A different row
  for a running unit is taken up, when it is next asked for, by a reset the
  unit makes by itself.
- **What cannot be detected:** a panel, controls or sensor that are bound
  without error and do not work. The image confirms and stays; the fix is a
  corrected row.
- **Before a release, two rehearsals, and nothing else can prove this.**
  (A) The father's board: one wired flash (`tools/build.py usb-image`, a
  release candidate from the dev channel), then its row, its first bind, the
  knob's direction, one update over the air, and from there the fielded
  first boot replayed on it. (B) A bare Pico 2 W, nothing wired, chip ID
  `c0ede53bcd3048b7`: flashed over USB with the released `2026.12.21-9c34c54`,
  given the fielded row, left to update itself, and its pin report compared
  with what the fielded description implies. DRILL.md has both as steps.
- **Code.** `crates/scoreboard-hardware` (format, checks, `sync`, `gate`,
  `report`), `backend/src/hardware/`, and in `firmware-rs/app/src/`:
  `hardware.rs` (the owner), `pins.rs` (a pin from its number),
  `storage.rs` (two records), `display_core1.rs` (a panel that arrives
  late), `supervise.rs` with `scoreboard_model::poll::confirm` (the trial).

## 8a. What this still waits on

- **Timezone.** Built 2026-12-22 (`2d7716f`), not yet run on a unit; it goes
  out with the list release. The offset is the manual override if one is set,
  otherwise the backend's IP lookup, asked for hourly; the settings page no
  longer posts the browser's timezone.
- **The father's unit before it is given:** its name, and a published image.
  It has pointed at the production backend since 2026-12-21, so a staging
  deploy does not reach it and a production one does.

## 9. Where things are

- Proposal page with all figures: the artifact above. The scripts that drew
  them and the page's source are in `.claude/scratch/slate-proposal/`, which
  git ignores (`slate.js`, `lib.js`, `render.js`, `build.js`, run with bun).
- Defects found on the way: BACKLOG 131 to 135, and 152 to 165 with the list.
- Code: `crates/scoreboard-input/src/{button,encoder,encoder_duel,pio_model}.rs`,
  `firmware-rs/app/src/inputs.rs`, `poller.rs` (the `KNOB` position signal,
  `Command::KnobPress`, `Board::hear`), `brightness.rs`. The list:
  `crates/scoreboard-wire/src/games.rs` (format),
  `crates/scoreboard-espn/src/row.rs` (words),
  `crates/scoreboard-model/src/{slate,browse,poll}.rs` (games, list, course),
  `crates/scoreboard-render/src/slate.rs` (screen). The hardware
  description's is listed in section 8.

## 10. What has run on hardware (hardware description)

Rehearsed on 2026-12-22 against the staging backend, on a bare Pico 2 W
running the released `2026.12.21-9c34c54` with the bootloader, flashed from
one `usb-image` file. Nothing is wired to it, so this proves the hop, the
pin functions and the storage, not a panel, buttons or a sensor.

- **The first hop.** The released firmware found candidate
  `2026.12.22-2053105` by itself, installed it and swapped. The new image
  booted on trial with nothing stored, drove nothing, fetched its row, bound
  it at 6 s of uptime without restarting, was confirmed at 36 s and stored
  the description as proven.
- **The pins.** `GET /api/hardware/pins` then showed GP11 to GP21 and GP26 to
  GP28 as PIO0 outputs, GP10 and GP22 as PIO1 inputs with pull-ups, GP0 and
  GP1 on I2C with pull-ups, and GP2 to GP9 untouched: what the fixed-pin
  firmware set up.
- **A restart** bound the proven description from flash at 0 s.
- **A changed row** (the sensor removed, on staging only) was staged, run as
  a candidate after a reset ("boot 1 of 2") and proven 30 s later; GP0 and
  GP1 were then untouched.
- **The device's own API** refused an invalid description with the reason
  (`display.data_base claims GP23, which is not on the Pico 2 W's headers`)
  and held a valid one without displacing the backend's.
- **The backend's gate** withheld firmware from a request with no chip ID or
  an unknown one, and offered it to an ID with a row.

Not run on hardware: the give-up at 300 s for a trial image that cannot bind,
and the rollback that follows. Replaying it needs a unit on the old firmware
with nothing stored, which is another wired flash; the gate and the stored
record prevent arranging it over the air (BACKLOG 146). The rule is
host-tested, and the revert is the watchdog starve the update path already
used. A unit that sat unbound and unconfirmed would be put back on its old
firmware by a power cycle.

## 11. What has run on hardware (the slate release)

Rehearsed on 2026-12-22 against the staging backend (mock ESPN, four
leagues, 24 games) on the bare Pico 2 W of section 10: no panel, no buttons,
no knob. It proves the update path in both directions, the requests and the
logs. **Nobody has seen the list on a panel or turned a knob through it.**
Candidate `2026.12.23-9902090`; released firmware `2026.12.23-c9a227f`.

- **The cutover on a running unit.** With the unit more than four minutes
  past its start, staging went to the new pair. The released firmware
  logged `unsupported wire version 3 (expected 2)` for every league and
  `poll failed (1/5)` to `(5/5)` thirty seconds apart, and at the fifth
  logged `installing 2026.12.23-9902090 ... over 2026.12.23-c9a227f`. It
  verified, swapped, bound its stored description at 0 s and was confirmed
  at 30 s: about four minutes from the first failed poll to a confirmed unit
  on the new firmware.
- **The same hop from a fresh start** twice: the routine check two minutes
  after a start found the update before five polls had failed.
- **The new firmware against the new backend** read all four leagues' lists
  (24 games), fetched crests for teams named in rows it had not shown, and
  at the next refresh asked only the two leagues with games in play, both
  answered 304.
- **A rollback.** With the unit on the new firmware, staging went back to
  the released pair. The two leagues in play failed to decode at once
  (`unsupported wire version 2 (expected 3)`) without failing the poll; the
  two quiet leagues came due three minutes later and the count began; the
  fifth failure started the install 5 min 15 s after the rollback, and the
  unit was confirmed on the released firmware about seven minutes after it.
  Run twice, the same both times.

Not run: a pinned unit at the cutover (the bare board has no buttons to pin
with), the list on a panel, the knob, the bench route `POST /api/diag/knob`
(published images do not carry it), and a real game day.

## 12. The knob board on released firmware (2026-12-23)

The owner's father's board was flashed once, by USB, with the `usb-image` of
`2026.12.23-0b1b971`, and given its wiring over the network with
`PUT /api/hardware`.

- With no description stored, nothing on the panel was lit.
- The description bound and was proven from the local source; the panel came
  on and the list opened under the knob. This is the first time the list has
  been seen on a panel and turned through by hand.
- **Encoder order: A on GPIO 18, B on GPIO 19, with `KNOB_REVERSE` false, is
  clockwise = down the list.** That settles the contradiction recorded in
  section 2: the reading of 2026-12-20 that led to `true` was wrong.
- Its update channel is `stable`, and its row is in the backend's table from
  the release after this one, which the board takes over the air.
