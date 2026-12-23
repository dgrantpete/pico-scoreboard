//! The menu: a session, a cursor, and one dispatch point for the controls,
//! whichever a unit has — two buttons, or a knob.
//!
//! Port of `scoreboard/menu.py`. The controller owns the **whole** session —
//! the working checkbox flags, the cursor, the scroll window and the inactivity
//! timeout — and everything core 1 draws is computed here, so
//! `scoreboard_render::menu` stays a pure reader of the published view.
//!
//! # Two sets of controls, one session
//!
//! | | menu closed | menu open |
//! |---|---|---|
//! | button A, short | next game | cursor down, wrapping through DONE |
//! | button A, long | next league | nothing (but it counts as input) |
//! | button B, short | pin or release the board | select the highlighted row |
//! | button B, long | open the menu | save and close |
//! | knob, a turn | move that many games in the list, opening it | cursor that many rows, either way, wrapping; or the brightness, while it is being adjusted |
//! | knob, short press | pin or release the board | select the highlighted row |
//! | knob, long press | open the menu | save and close |
//!
//! **"Menu closed" includes the list of games**, which is not this
//! controller's: it belongs to the board's course, and so does what a press
//! means over it. A short press comes back from here as [`Action::Skip`] or
//! [`Action::ToggleLock`] whether or not the list is up, and the caller offers
//! it to the list first
//! ([`list_pressed`](scoreboard_model::Course::list_pressed)), which takes it
//! as "go to the framed game now". A long press that opens the menu needs
//! nothing said about it: the course finds the menu in the store, and the list
//! is over.
//!
//! [`MenuController::press`] takes the buttons and [`MenuController::knob`]
//! the knob; underneath them the session is the same one. The one thing that
//! differs is its rows: a session a knob opens has a brightness row above the
//! leagues, because the unit a knob is on has no light sensor to set it for
//! itself, and a session the buttons open is the leagues alone, as it has
//! always been.
//!
//! Selecting the brightness row hands the knob to it: until the next press a
//! turn changes the setting and leaves the cursor where it is, one click for
//! [`BRIGHTNESS_STEP`], so that one turn of a twenty-click knob is the whole
//! range. It stops at either end ([`BRIGHTNESS_MIN`], [`BRIGHTNESS_MAX`]) and
//! does not wrap: a panel that jumps from its dimmest to full because the
//! hand went one click too far is the thing to avoid. Each change is handed
//! back at once ([`Action::Brightness`]) so that the panel follows the hand
//! while the menu is still open — a brightness nobody can see until they
//! leave is not something a person can choose — and is saved with everything
//! else when the session closes, which a long press does from either state.
//!
//! # The checked set is the configuration
//!
//! The rows are the registered leagues ([`LEAGUES`], all nine, in rotation
//! order), and a checked row is a league that is on in the device
//! configuration — the same `sports` section the settings page's switches
//! edit. Opening the menu reads that configuration as a mask
//! (`DeviceConfig::enabled_leagues`); closing it hands a new mask back
//! ([`Action::Save`]), and the caller writes it into the
//! configuration, saves it to flash **once** — the same single write a
//! settings save makes — and rebuilds the poll sources. Nothing here touches
//! the `Slate`, the configuration or flash: the controller decides what was
//! chosen, and the poller does the rest in the order its own docs give.
//!
//! `menu.py` applied a *session filter* instead — a mask over the configured
//! sources, forgotten at reboot, the configuration left alone. That gave the
//! board two notions of "which leagues": one in flash and one in RAM, free to
//! disagree, with the web's switches needing a reboot and the panel's
//! checkboxes not surviving one. One state, edited from both ends, is simpler
//! to explain and cannot drift. It is also why `menu.py`'s "no configured
//! leagues" refusal is gone: the nine rows always exist, and opening the menu
//! with nothing checked is how a league gets switched on from the panel.
//!
//! # Three semantics are user-locked, and two of them are surprising
//!
//! * **Every exit applies.** DONE, a long press on B or on the knob, and the
//!   10 s timeout all commit the working flags. There is deliberately no
//!   cancel path — the menu is a setting you are adjusting, not a form you are
//!   filling in, and a cancel would mean the highlighted state on screen was
//!   not the state in effect. An exit that lands back on what it opened with
//!   is [`Action::Handled`], so an untouched menu costs no flash write.
//! * **The last checked league cannot be unchecked**, silently. An empty
//!   selection is a blank scoreboard, and refusing is better than explaining.
//!   There is no toast to explain with, either: the menu view preempts the
//!   renderer's mode dispatch entirely, so nothing else is on screen while it
//!   is open.
//! * **It does not open over an OTA progress screen.** A reboot is imminent
//!   and the bar has to stay visible.
//!
//! # Why this is the dispatch point for presses the menu does not want
//!
//! `menu.py`'s controller is bound to *both* buttons' trackers and falls
//! through to the poller's actions whenever the menu is closed. Keeping that
//! shape means the open/closed question is asked in exactly one place; the
//! alternative — the input loop deciding, and the controller handling only what
//! it was given — puts the same condition in two files that can disagree about
//! it mid-press. So [`MenuController::press`] and [`MenuController::knob`]
//! take every press and every turn, and return an [`Action`] for the ones that
//! are not the menu's.

use heapless::Vec;
use scoreboard_model::feed::LEAGUES;
use scoreboard_model::snapshot::MenuMark;
use scoreboard_model::store::MenuRowInput;
use scoreboard_model::{Mode, Store};
use scoreboard_render::menu::thumb;

pub use crate::button::Press;

/// Inactivity before the menu applies and closes itself. `menu.py`'s
/// `_TIMEOUT_MS`.
pub const TIMEOUT_MS: u64 = 10_000;

/// League rows in the menu: one per registered league, in registry order, so
/// the mask the checkboxes make is `DeviceConfig::enabled_leagues`'s bit for
/// bit.
pub const ROWS: usize = LEAGUES.len();

const _: () = assert!(ROWS <= u16::BITS as usize);

/// What one click of the knob is worth while the brightness is being
/// adjusted, in the units of the configuration's `display.brightness`.
///
/// Five, because the knob has twenty clicks to a turn and the setting runs to
/// a hundred: one turn is the whole range, and no part of it takes a second.
pub const BRIGHTNESS_STEP: u8 = 5;

/// The dimmest setting the knob will choose. Not zero: a row that reads
/// `BRIGHTNESS 0` reads as a panel switched off, and it never is.
pub const BRIGHTNESS_MIN: u8 = 5;

/// The brightest setting there is.
pub const BRIGHTNESS_MAX: u8 = 100;

/// The brightness row's identity in the published view, where a league row's
/// is its index: one past the last league, so it can never be mistaken for
/// one.
const BRIGHTNESS_ROW: u8 = ROWS as u8;

/// The brightness row's label. Ten glyphs, which leaves the last four cells
/// of the label window to the number the renderer draws there.
const BRIGHTNESS_LABEL: &str = "BRIGHTNESS";

/// Which physical button a press came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    /// GPIO 10. Skip, and the cursor while the menu is open.
    A,
    /// GPIO 22. Lock, and the menu itself.
    B,
}

/// What a knob did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Knob {
    /// Turned this many clicks since the last report: positive clockwise,
    /// negative the other way, never zero. [`Position::follow`] is where the
    /// count comes from.
    ///
    /// **Positive is forward in all three places a turn is used:** the next
    /// game in the day's order, the row below in the menu, and a brighter
    /// panel. Making clockwise come out positive is the driver's business.
    Turn(i32),
    /// Its push switch, folded into short or long exactly as a button is.
    Press(Press),
}

/// Where a knob is: whole clicks since its driver started, wrapping.
///
/// A turn has to add up. Sent as "three clicks more" through anything that
/// can be full, a turn is lost whenever it is; so the driver sends where the
/// knob *is* instead, through a slot that keeps the newest value and lets the
/// older ones go. The driver keeps one of these and adds each turn to it; the
/// reader keeps another and asks how far the driver's has come since it last
/// looked. However many reports were written over in between, the distance is
/// every click that was made.
///
/// Wrapping is part of the arithmetic, not an edge of it: only the difference
/// between two positions is ever used, and that is right across the wrap as
/// long as the reader looks more often than once every two thousand million
/// clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Position(i32);

impl Position {
    pub const fn new() -> Position {
        Position(0)
    }

    /// The driver's side: the knob turned `clicks`. Returns the position to
    /// report.
    pub fn turn(&mut self, clicks: i32) -> i32 {
        self.0 = self.0.wrapping_add(clicks);
        self.0
    }

    /// The reader's side: the driver reported `position`. Returns how many
    /// clicks that is from the last report this reader took, which is zero
    /// when the knob went out and came back between two looks.
    pub fn follow(&mut self, position: i32) -> i32 {
        let clicks = position.wrapping_sub(self.0);
        self.0 = position;
        clicks
    }
}

/// The configuration as a session a knob opens reads it. Read only by the
/// press that opens the menu; every other input ignores it, which is why the
/// caller can pass it unconditionally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// `DeviceConfig::enabled_leagues`.
    pub leagues: u16,
    /// `display.brightness`.
    pub brightness: u8,
}

/// What a closed session leaves to be saved: each setting that ended somewhere
/// other than where the session found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Changes {
    /// The leagues, one bit per row of [`LEAGUES`] — the shape
    /// `DeviceConfig::set_enabled_leagues` takes.
    pub leagues: Option<u16>,
    /// The brightness setting. The panel is already showing it
    /// ([`Action::Brightness`]); what is left is to keep it.
    pub brightness: Option<u8>,
}

/// What the caller must do with an input the menu did not consume.
///
/// The poller owns the rotation, so these are requests rather than effects —
/// the arm/reject decision for a skip is about poller state and is made there,
/// exactly where `poller.py` made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The menu handled it, or refused it. Nothing else to do.
    Handled,
    /// Advance to the next game; or, with the list of games up, open the one
    /// the rotation is on its way to.
    Skip,
    /// Advance to the next league's games.
    SkipLeague,
    /// Toggle the rotation lock; or, with the list of games up, go to the
    /// framed game now and pin it.
    ToggleLock,
    /// Move this many games through the list, opening it if it is closed: a
    /// knob turned with the menu closed.
    Turn(i32),
    /// The knob turned the brightness to this setting. Show it now, by
    /// putting it in the running configuration, and do not save it yet: the
    /// session is still open, and its close says what to keep.
    Brightness(u8),
    /// The menu closed on something other than what it opened with. From here
    /// the work is the caller's: write what changed, save the configuration
    /// once, and if the leagues are among it rebuild the sources and tick
    /// now, so the board moves off a league that was just switched off within
    /// a tick rather than a poll interval (`poller.py:353` woke the loop at
    /// this point for the same reason).
    Save(Changes),
}

/// The brightness row of a session that has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Brightness {
    /// The setting the session opened with, for the same reason the league
    /// mask is kept: an exit that lands back on it saves nothing.
    opened_with: u8,
    /// The setting the row shows, and the panel with it.
    level: u8,
}

/// What the cursor is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Brightness,
    /// A league, by its index into [`LEAGUES`].
    League(usize),
    /// The DONE footer.
    Done,
}

/// Core 0's owner of the menu session.
#[derive(Debug, Clone)]
pub struct MenuController {
    active: bool,
    /// The mask the session opened with. An exit that lands back on it is
    /// [`Action::Handled`], not a write: toggling a league off and on again, or
    /// walking away from an untouched menu, must not cost a flash write.
    opened_with: u16,
    /// Working checkbox flags, parallel to [`LEAGUES`].
    checked: [bool; ROWS],
    /// The brightness row, in a session a knob opened; `None` in one the
    /// buttons did.
    brightness: Option<Brightness>,
    /// The knob is the brightness row's: a turn changes the setting and the
    /// cursor stays on the row. Entered and left by a press on that row, so
    /// it is never true with the cursor anywhere else.
    adjusting: bool,
    /// `0..items()` are rows; `items()` is the DONE footer.
    cursor: usize,
    /// First visible row.
    scroll: usize,
    last_input_ms: u64,
}

impl MenuController {
    pub const fn new() -> MenuController {
        MenuController {
            active: false,
            opened_with: 0,
            checked: [false; ROWS],
            brightness: None,
            adjusting: false,
            cursor: 0,
            scroll: 0,
            last_input_ms: 0,
        }
    }

    pub const fn active(&self) -> bool {
        self.active
    }

    /// When the inactivity timeout expires, or `None` while the menu is closed.
    ///
    /// `menu.py` checked the timeout from the 50 ms button poll, which was a
    /// task that ran whatever else was happening. Here the controller lives
    /// with the poller — the only owner of the `Store` — and the poller spends
    /// most of its life asleep on the poll interval, which at the default 30 s
    /// is three times the timeout. So the deadline is *published* and the
    /// poller's sleep is capped by it. Without that the menu would sit open on
    /// the panel for up to a poll interval after the user walked away.
    pub const fn deadline_ms(&self) -> Option<u64> {
        if self.active {
            Some(self.last_input_ms + TIMEOUT_MS)
        } else {
            None
        }
    }

    /// The single dispatch point for both buttons. See the module docs.
    ///
    /// `enabled` is the configuration's league mask *now*. It is read only by
    /// the press that opens the menu, to seed the checkboxes; from then on the
    /// session works on its own copy, so a settings save landing mid-session
    /// cannot renumber the boxes under the cursor. Every other press ignores
    /// it, which is why the caller can pass it unconditionally.
    pub fn press(
        &mut self,
        button: Button,
        press: Press,
        enabled: u16,
        store: &mut Store,
        now_ms: u64,
    ) -> Action {
        match (button, press, self.active) {
            (Button::A, Press::Short, true) => {
                self.touch(now_ms);
                self.move_cursor(1, store, now_ms);
                Action::Handled
            }
            (Button::A, Press::Short, false) => Action::Skip,
            // A deliberate no-op that still counts as input: holding A inside
            // the menu means nothing, but it means the user is still there.
            (Button::A, Press::Long, true) => {
                self.touch(now_ms);
                Action::Handled
            }
            (Button::A, Press::Long, false) => Action::SkipLeague,
            (Button::B, Press::Short, true) => {
                self.touch(now_ms);
                self.select(store, now_ms)
            }
            (Button::B, Press::Short, false) => Action::ToggleLock,
            (Button::B, Press::Long, true) => self.apply_and_close(store),
            (Button::B, Press::Long, false) => {
                self.open(enabled, None, store, now_ms);
                Action::Handled
            }
        }
    }

    /// The single dispatch point for a knob, as [`MenuController::press`] is
    /// for the buttons. See the module docs for what each gesture does.
    ///
    /// A turn is taken whole: `Turn(3)` moves three rows, or three steps of
    /// the brightness, or asks for three games, in one go. The count is what
    /// the hand did since the last report, and splitting it into single clicks
    /// would only repaint the menu twice on the way to where it was going.
    pub fn knob(
        &mut self,
        input: Knob,
        settings: Settings,
        store: &mut Store,
        now_ms: u64,
    ) -> Action {
        match (input, self.active) {
            (Knob::Turn(clicks), true) => {
                // Input whatever it does, a turn against a stop included: the
                // person is still there, and the timeout is about that.
                self.touch(now_ms);
                if self.adjusting {
                    self.adjust(clicks, store, now_ms)
                } else {
                    self.move_cursor(clicks, store, now_ms);
                    Action::Handled
                }
            }
            (Knob::Turn(clicks), false) => Action::Turn(clicks),
            (Knob::Press(Press::Short), true) => {
                self.touch(now_ms);
                self.select(store, now_ms)
            }
            (Knob::Press(Press::Short), false) => Action::ToggleLock,
            (Knob::Press(Press::Long), true) => self.apply_and_close(store),
            (Knob::Press(Press::Long), false) => {
                self.open(settings.leagues, Some(settings.brightness), store, now_ms);
                Action::Handled
            }
        }
    }

    /// Apply and close if nothing has happened for [`TIMEOUT_MS`].
    pub fn check_timeout(&mut self, store: &mut Store, now_ms: u64) -> Action {
        if !self.active || now_ms.saturating_sub(self.last_input_ms) < TIMEOUT_MS {
            return Action::Handled;
        }
        self.apply_and_close(store)
    }

    /// Open the session, seeding the checkboxes from the configuration, with
    /// a brightness row when a setting for one is given.
    ///
    /// Refuses during an OTA: the progress screen must stay visible because a
    /// reboot is imminent. `menu.py` also refused with no configured sources;
    /// the rows are the registry now, so there is always something to show.
    fn open(&mut self, enabled: u16, brightness: Option<u8>, store: &mut Store, now_ms: u64) {
        if store.mode() == Mode::Updating {
            return;
        }
        self.opened_with = enabled;
        for (index, checked) in self.checked.iter_mut().enumerate() {
            *checked = enabled & (1 << index) != 0;
        }
        self.brightness = brightness.map(|level| Brightness {
            opened_with: level,
            level,
        });
        self.adjusting = false;
        self.active = true;
        self.cursor = 0;
        self.scroll = 0;
        self.touch(now_ms);
        self.stage(store, now_ms);
    }

    /// Rows above the DONE footer: the brightness row if the session has one,
    /// then the leagues.
    fn items(&self) -> usize {
        ROWS + usize::from(self.brightness.is_some())
    }

    /// What is at `position`, counting the rows from the top and DONE after
    /// the last of them.
    fn item(&self, position: usize) -> Item {
        let leagues_from = self.items() - ROWS;
        if position >= self.items() {
            Item::Done
        } else if position < leagues_from {
            Item::Brightness
        } else {
            Item::League(position - leagues_from)
        }
    }

    /// Move the cursor `rows` down, or up for a negative count, wrapping
    /// through DONE in either direction.
    fn move_cursor(&mut self, rows: i32, store: &mut Store, now_ms: u64) {
        let items = self.items();
        let stops = items as i32 + 1;
        self.cursor = (self.cursor as i32 + rows).rem_euclid(stops) as usize;
        // Keep the cursor inside the window. DONE is drawn in its own footer
        // and is always visible, so it needs no scroll of its own.
        if self.cursor < self.scroll {
            self.scroll = self.cursor;
        } else if self.cursor < items && self.cursor >= self.scroll + thumb::VISIBLE_ROWS {
            self.scroll = self.cursor + 1 - thumb::VISIBLE_ROWS;
        }
        self.stage(store, now_ms);
    }

    /// Turn the brightness `clicks` steps, up for a positive count. Returns
    /// the setting for the panel to take, or [`Action::Handled`] when the
    /// turn was against a stop and changed nothing.
    fn adjust(&mut self, clicks: i32, store: &mut Store, now_ms: u64) -> Action {
        let Some(brightness) = self.brightness.as_mut() else {
            return Action::Handled;
        };
        let level = stepped(brightness.level, clicks);
        if level == brightness.level {
            return Action::Handled;
        }
        brightness.level = level;
        self.stage(store, now_ms);
        Action::Brightness(level)
    }

    /// Act on the highlighted row: toggle a league's checkbox, hand the knob
    /// to the brightness or take it back, or activate DONE.
    fn select(&mut self, store: &mut Store, now_ms: u64) -> Action {
        match self.item(self.cursor) {
            Item::Done => self.apply_and_close(store),
            Item::Brightness => {
                // Entering changes nothing but who the knob belongs to, and
                // leaving keeps what was set: the panel is already showing it.
                self.adjusting = !self.adjusting;
                self.stage(store, now_ms);
                Action::Handled
            }
            Item::League(index) => {
                if self.checked[index] && self.checked_count() == 1 {
                    // Silent: there is nowhere to say it. See the module docs.
                    return Action::Handled;
                }
                self.checked[index] = !self.checked[index];
                self.stage(store, now_ms);
                Action::Handled
            }
        }
    }

    /// Take the menu off the panel and report what was chosen, where it
    /// differs from what the session opened with.
    fn apply_and_close(&mut self, store: &mut Store) -> Action {
        let chosen = self.chosen();
        let changes = Changes {
            leagues: (chosen != self.opened_with).then_some(chosen),
            brightness: self
                .brightness
                .filter(|brightness| brightness.level != brightness.opened_with)
                .map(|brightness| brightness.level),
        };
        self.active = false;
        self.adjusting = false;
        store.clear_menu();
        if changes.leagues.is_none() && changes.brightness.is_none() {
            Action::Handled
        } else {
            Action::Save(changes)
        }
    }

    /// The working flags as the configuration's mask.
    fn chosen(&self) -> u16 {
        self.checked
            .iter()
            .enumerate()
            .filter(|(_, checked)| **checked)
            .fold(0, |mask, (index, _)| mask | (1 << index))
    }

    fn checked_count(&self) -> usize {
        self.checked.iter().filter(|checked| **checked).count()
    }

    fn touch(&mut self, now_ms: u64) {
        self.last_input_ms = now_ms;
    }

    /// Build the visible window and STAGE it into the store.
    ///
    /// Staged, not published: this writes core 0's authoritative `Store`, and
    /// nothing reaches core 1 until the caller pushes the store across the
    /// snapshot channel. The app's poller does that on every `Action` this
    /// controller returns — a `Handled` that skipped the push left the menu
    /// running invisibly, which is the bug that earned this method its name.
    ///
    /// `menu.py` built fresh lists every time because core 1 may still be
    /// holding the previously published ones; here `Store::set_menu` copies
    /// into the snapshot it owns, so the wholesale-replacement contract is the
    /// snapshot channel's and this just passes a slice of borrowed labels.
    fn stage(&self, store: &mut Store, now_ms: u64) {
        let items = self.items();
        let mut rows: Vec<MenuRowInput<'_>, { thumb::VISIBLE_ROWS }> = Vec::new();
        let end = (self.scroll + thumb::VISIBLE_ROWS).min(items);
        for position in self.scroll..end {
            let row = match (self.item(position), self.brightness) {
                (Item::League(index), _) => MenuRowInput {
                    label: LEAGUES[index].display_name,
                    mark: MenuMark::Checkbox(self.checked[index]),
                    source: index as u8,
                },
                (Item::Brightness, Some(brightness)) => MenuRowInput {
                    label: BRIGHTNESS_LABEL,
                    mark: MenuMark::Value {
                        value: brightness.level,
                        adjusting: self.adjusting,
                    },
                    source: BRIGHTNESS_ROW,
                },
                // `item` names the brightness row only in a session that has
                // one, and never names DONE below `items`.
                (Item::Brightness, None) | (Item::Done, _) => continue,
            };
            let _ = rows.push(row);
        }
        // -1 is the DONE footer, which is where the cursor is when it is past
        // the last row.
        let highlight = if self.cursor < items {
            (self.cursor - self.scroll) as i8
        } else {
            -1
        };
        let (thumb_y, thumb_h) = thumb::compute(items, self.scroll);
        store.set_menu(&rows, highlight, thumb_y, thumb_h, now_ms);
    }
}

/// The brightness setting `clicks` steps from `level`: up for a positive
/// count, down for a negative one, stopping at [`BRIGHTNESS_MIN`] and
/// [`BRIGHTNESS_MAX`].
///
/// The steps are the multiples of [`BRIGHTNESS_STEP`]. The setting is the
/// settings page's too and need not be on one, so the first click goes to the
/// next multiple in the direction turned — from 62, one click up is 65 and
/// one click down is 60 — and every click after it is a whole step.
///
/// Nor need it be inside the knob's range: the page can leave 0, and a file
/// written by hand anything a byte holds. Such a setting is brought into the
/// range by a turn towards it and left alone by a turn away, so that no click
/// ever moves the panel against the hand.
fn stepped(level: u8, clicks: i32) -> u8 {
    let step = i32::from(BRIGHTNESS_STEP);
    let from = i32::from(level);
    let on_a_step = match clicks {
        0 => return level,
        // Down to the multiple below, so that the first click up lands on
        // the one above; and the other way round.
        1.. => from.div_euclid(step) * step,
        _ => (from + step - 1).div_euclid(step) * step,
    };
    let target = on_a_step
        .saturating_add(clicks.saturating_mul(step))
        .clamp(i32::from(BRIGHTNESS_MIN), i32::from(BRIGHTNESS_MAX));
    let settled = if clicks > 0 {
        target.max(from)
    } else {
        target.min(from)
    };
    // Between 0 and the level it started from, or the range's top: a byte.
    settled as u8
}

impl Default for MenuController {
    fn default() -> MenuController {
        MenuController::new()
    }
}

#[cfg(test)]
mod tests {
    use scoreboard_model::snapshot::MenuRow;

    use super::*;

    /// Bits of the configuration mask, by registry position.
    const MLB: u16 = 1 << 0;
    const NBA: u16 = 1 << 1;
    const NCAA_BASKETBALL: u16 = 1 << 2;
    const NHL: u16 = 1 << 3;
    const NFL: u16 = 1 << 4;
    const WORLD_CUP: u16 = 1 << 9;
    /// Every registered league on.
    const ALL: u16 = (1 << ROWS) - 1;
    /// What the caller passes on a press that is not the opening one: the
    /// controller does not read it, and these tests prove that by passing
    /// something that would be wrong if it did.
    const IGNORED: u16 = 0;

    fn open(enabled: u16, store: &mut Store) -> MenuController {
        let mut menu = MenuController::new();
        assert_eq!(
            menu.press(Button::B, Press::Long, enabled, store, 0),
            Action::Handled
        );
        assert!(menu.active(), "a long press on B opens the menu");
        menu
    }

    /// `steps` short presses on A.
    fn down(menu: &mut MenuController, store: &mut Store, steps: usize) {
        for _ in 0..steps {
            menu.press(Button::A, Press::Short, IGNORED, store, 0);
        }
    }

    /// A short press on B: toggle the highlighted row, or activate DONE.
    fn select(menu: &mut MenuController, store: &mut Store) -> Action {
        menu.press(Button::B, Press::Short, IGNORED, store, 0)
    }

    /// A long press on B inside the menu: apply and close.
    fn close(menu: &mut MenuController, store: &mut Store) -> Action {
        menu.press(Button::B, Press::Long, IGNORED, store, 0)
    }

    /// A close that changed the leagues and nothing else.
    fn leagues(mask: u16) -> Action {
        Action::Save(Changes {
            leagues: Some(mask),
            brightness: None,
        })
    }

    /// Whether a row is a ticked checkbox.
    fn checked(row: &MenuRow) -> bool {
        row.mark == MenuMark::Checkbox(true)
    }

    #[test]
    fn a_closed_menu_routes_every_press_to_the_poller() {
        let mut menu = MenuController::new();
        let mut store = Store::new();
        for (button, press, expected) in [
            (Button::A, Press::Short, Action::Skip),
            (Button::A, Press::Long, Action::SkipLeague),
            (Button::B, Press::Short, Action::ToggleLock),
        ] {
            assert_eq!(menu.press(button, press, ALL, &mut store, 0), expected);
            assert!(!menu.active(), "none of these open the menu");
        }
    }

    #[test]
    fn opening_shows_the_registry_in_rotation_order_seeded_from_the_configuration() {
        let mut store = Store::new();
        // The shipped defaults switch on every league but soccer's (NCAAB.md
        // D11); these are the five rows the window shows.
        let _menu = open(MLB | NBA | NCAA_BASKETBALL | NHL | NFL, &mut store);
        let view = &store.snapshot().menu;
        assert!(view.active);
        let labels: Vec<&str, { thumb::VISIBLE_ROWS }> =
            view.rows.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(labels, ["MLB", "NBA", "NCAA BASKETBALL", "NHL", "NFL"]);
        let checked: Vec<bool, { thumb::VISIBLE_ROWS }> = view.rows.iter().map(checked).collect();
        assert_eq!(checked, [true, true, true, true, true]);
        assert_eq!(view.highlight, 0, "the cursor starts on the first item");
        assert!(view.thumb_y >= 0, "ten rows need a scrollbar");
    }

    #[test]
    fn the_tenth_league_is_the_tenth_bit_and_reopens_as_the_configuration_says() {
        // Past what a byte-wide mask could hold.
        let mut store = Store::new();
        let mut menu = open(ALL, &mut store);
        down(&mut menu, &mut store, 9);
        select(&mut menu, &mut store);
        assert_eq!(close(&mut menu, &mut store), leagues(ALL & !WORLD_CUP));

        // The caller wrote that mask; the next session opens on it.
        menu.press(Button::B, Press::Long, ALL & !WORLD_CUP, &mut store, 1_000);
        down(&mut menu, &mut store, 9);
        let view = &store.snapshot().menu;
        let row = &view.rows[view.highlight as usize];
        assert_eq!(row.source, 9);
        assert_eq!(row.label.as_str(), "WORLD CUP");
        assert!(!checked(row));
        select(&mut menu, &mut store);
        assert_eq!(close(&mut menu, &mut store), leagues(ALL));
    }

    #[test]
    fn opening_with_nothing_on_is_how_a_league_gets_switched_on() {
        // `menu.py` refused to open with no configured sources. The rows are
        // the registry now, so a board with every sport off can turn one on
        // from the panel.
        let mut store = Store::new();
        let mut menu = open(0, &mut store);
        assert!(store.snapshot().menu.rows.iter().all(|row| !checked(row)));
        assert_eq!(select(&mut menu, &mut store), Action::Handled);
        assert!(checked(&store.snapshot().menu.rows[0]));
        assert_eq!(close(&mut menu, &mut store), leagues(MLB));
    }

    #[test]
    fn the_menu_refuses_to_open_over_an_ota_progress_screen() {
        let mut store = Store::new();
        store.set_mode(Mode::Updating);
        let mut menu = MenuController::new();
        menu.press(Button::B, Press::Long, ALL, &mut store, 0);
        assert!(!menu.active(), "a reboot is imminent; the progress bar stays");
        assert!(!store.snapshot().menu.active);
    }

    #[test]
    fn a_short_wraps_through_done_and_back_to_the_top() {
        let mut store = Store::new();
        let mut menu = open(ALL, &mut store);
        down(&mut menu, &mut store, 1);
        assert_eq!(store.snapshot().menu.highlight, 1);
        // The rest of the items, then DONE, then wrap.
        down(&mut menu, &mut store, ROWS - 1);
        assert_eq!(store.snapshot().menu.highlight, -1, "DONE");
        down(&mut menu, &mut store, 1);
        assert_eq!(store.snapshot().menu.highlight, 0, "wrapped to the top");
    }

    #[test]
    fn the_window_scrolls_to_keep_the_cursor_visible_and_the_thumb_follows() {
        let mut store = Store::new();
        let mut menu = open(ALL, &mut store);
        let (top_y, top_h) = (
            store.snapshot().menu.thumb_y,
            store.snapshot().menu.thumb_h,
        );
        assert!(top_y >= 0 && top_h > 0, "nine items need a scrollbar");

        // Four presses put the cursor on row 4, the last visible one.
        down(&mut menu, &mut store, 4);
        assert_eq!(store.snapshot().menu.highlight, 4);
        assert_eq!(store.snapshot().menu.thumb_y, top_y, "no scroll yet");

        // The fifth scrolls by one, and the highlight stays pinned to the
        // bottom row.
        down(&mut menu, &mut store, 1);
        assert_eq!(store.snapshot().menu.highlight, 4);
        assert!(store.snapshot().menu.thumb_y > top_y, "the thumb moved down");
        assert_eq!(
            store.snapshot().menu.rows[0].source,
            1,
            "the window starts at the second league"
        );

        // Wrapping back to the top resets the window in one step, rather than
        // scrolling back up through it.
        down(&mut menu, &mut store, ROWS - 5);
        assert_eq!(store.snapshot().menu.highlight, -1, "DONE");
        down(&mut menu, &mut store, 1);
        assert_eq!(store.snapshot().menu.highlight, 0);
        assert_eq!(store.snapshot().menu.thumb_y, top_y);
        assert_eq!(store.snapshot().menu.rows[0].source, 0);
    }

    #[test]
    fn b_short_toggles_the_highlighted_checkbox() {
        let mut store = Store::new();
        let mut menu = open(MLB | NBA, &mut store);
        select(&mut menu, &mut store);
        assert!(!checked(&store.snapshot().menu.rows[0]));
        select(&mut menu, &mut store);
        assert!(checked(&store.snapshot().menu.rows[0]));
    }

    #[test]
    fn the_last_checked_league_cannot_be_unchecked() {
        let mut store = Store::new();
        let mut menu = open(MLB | NBA, &mut store);
        // Uncheck the first, move to the second, try to uncheck it too.
        select(&mut menu, &mut store);
        down(&mut menu, &mut store, 1);
        assert_eq!(select(&mut menu, &mut store), Action::Handled);
        assert!(
            checked(&store.snapshot().menu.rows[1]),
            "an empty selection is a blank scoreboard; the refusal is silent"
        );
        assert_eq!(
            close(&mut menu, &mut store),
            leagues(NBA),
            "and what applies is the set with the refusal in it"
        );
    }

    #[test]
    fn b_long_applies_and_closes_with_the_chosen_mask() {
        let mut store = Store::new();
        let mut menu = open(MLB | NBA, &mut store);
        select(&mut menu, &mut store);
        assert_eq!(close(&mut menu, &mut store), leagues(NBA));
        assert!(!menu.active());
        assert!(!store.snapshot().menu.active, "the menu left the panel");
    }

    #[test]
    fn done_applies_and_closes_the_same_way_b_long_does() {
        let mut store = Store::new();
        let mut menu = open(MLB | NBA, &mut store);
        select(&mut menu, &mut store);
        // Cursor to DONE, then activate it.
        down(&mut menu, &mut store, ROWS);
        assert_eq!(store.snapshot().menu.highlight, -1);
        assert_eq!(select(&mut menu, &mut store), leagues(NBA));
        assert!(!menu.active());
        assert!(!store.snapshot().menu.active);
    }

    #[test]
    fn the_inactivity_timeout_applies_it_does_not_cancel() {
        let mut store = Store::new();
        let mut menu = open(MLB | NBA, &mut store);
        select(&mut menu, &mut store);

        assert_eq!(menu.deadline_ms(), Some(TIMEOUT_MS));
        assert_eq!(
            menu.check_timeout(&mut store, TIMEOUT_MS - 1),
            Action::Handled
        );
        assert!(menu.active(), "not yet");
        assert_eq!(
            menu.check_timeout(&mut store, TIMEOUT_MS),
            leagues(NBA),
            "there is no cancel path: walking away commits what is on screen"
        );
        assert!(!menu.active());
        assert!(!store.snapshot().menu.active);
        assert_eq!(menu.deadline_ms(), None);
    }

    #[test]
    fn every_press_including_the_no_op_hold_pushes_the_timeout_out() {
        let mut store = Store::new();
        let mut menu = open(MLB | NBA, &mut store);
        // A long press on A does nothing inside the menu, but the user is
        // clearly still there.
        assert_eq!(
            menu.press(Button::A, Press::Long, IGNORED, &mut store, 5_000),
            Action::Handled
        );
        assert_eq!(menu.deadline_ms(), Some(5_000 + TIMEOUT_MS));
        assert_eq!(
            menu.check_timeout(&mut store, TIMEOUT_MS + 1),
            Action::Handled
        );
        assert!(menu.active());
    }

    #[test]
    fn an_exit_that_lands_where_it_opened_is_handled_not_a_write() {
        let mut store = Store::new();
        // Off and on again is no change.
        let mut menu = open(MLB | NBA, &mut store);
        select(&mut menu, &mut store);
        select(&mut menu, &mut store);
        assert_eq!(
            close(&mut menu, &mut store),
            Action::Handled,
            "the configuration already says this, so there is nothing to save"
        );
        assert!(!store.snapshot().menu.active, "but the menu still closed");

        // And an untouched menu timing out is the same.
        menu.press(Button::B, Press::Long, ALL, &mut store, 20_000);
        assert_eq!(
            menu.check_timeout(&mut store, 20_000 + TIMEOUT_MS),
            Action::Handled
        );
        assert!(!menu.active());
        assert!(!store.snapshot().menu.active);
    }

    #[test]
    fn reopening_reads_the_configuration_not_the_last_session() {
        let mut store = Store::new();
        let mut menu = open(MLB | NBA, &mut store);
        select(&mut menu, &mut store);
        assert_eq!(close(&mut menu, &mut store), leagues(NBA));

        // The caller wrote NBA alone, and that is what the next session shows.
        menu.press(Button::B, Press::Long, NBA, &mut store, 20_000);
        let rows = &store.snapshot().menu.rows;
        assert!(!checked(&rows[0]));
        assert!(checked(&rows[1]));
        close(&mut menu, &mut store);

        // Had the write not happened — or a settings save undone it — the
        // menu would show that instead. It keeps nothing of its own between
        // sessions; the configuration is the only memory.
        menu.press(Button::B, Press::Long, MLB | NBA, &mut store, 40_000);
        assert!(checked(&store.snapshot().menu.rows[0]));
    }

    #[test]
    fn a_press_that_arrives_while_the_menu_is_open_never_reaches_the_poller() {
        let mut store = Store::new();
        let mut menu = open(MLB | NBA, &mut store);
        for (button, press) in [
            (Button::A, Press::Short),
            (Button::A, Press::Long),
            (Button::B, Press::Short),
        ] {
            let action = menu.press(button, press, IGNORED, &mut store, 0);
            assert!(
                matches!(action, Action::Handled | Action::Save(_)),
                "the menu owns both buttons while it is open, got {action:?}"
            );
        }
    }

    // -- The knob ---------------------------------------------------------

    /// What the configuration holds when a knob session opens.
    fn settings(leagues: u16, brightness: u8) -> Settings {
        Settings {
            leagues,
            brightness,
        }
    }

    /// What the caller passes on an input that is not the opening one.
    const UNREAD: Settings = Settings {
        leagues: 0,
        brightness: 0,
    };

    fn knob_open(leagues: u16, brightness: u8, store: &mut Store) -> MenuController {
        let mut menu = MenuController::new();
        assert_eq!(
            menu.knob(
                Knob::Press(Press::Long),
                settings(leagues, brightness),
                store,
                0
            ),
            Action::Handled
        );
        assert!(menu.active(), "a long press on the knob opens the menu");
        menu
    }

    fn turn(menu: &mut MenuController, store: &mut Store, clicks: i32) -> Action {
        menu.knob(Knob::Turn(clicks), UNREAD, store, 0)
    }

    fn push(menu: &mut MenuController, store: &mut Store) -> Action {
        menu.knob(Knob::Press(Press::Short), UNREAD, store, 0)
    }

    fn hold(menu: &mut MenuController, store: &mut Store) -> Action {
        menu.knob(Knob::Press(Press::Long), UNREAD, store, 0)
    }

    /// The label under the cursor, or `None` on DONE.
    fn highlighted(store: &Store) -> Option<&str> {
        let view = &store.snapshot().menu;
        usize::try_from(view.highlight)
            .ok()
            .map(|row| view.rows[row].label.as_str())
    }

    #[test]
    fn a_reader_that_misses_reports_still_counts_every_click() {
        // The driver reports after every read that saw the knob move; the
        // reader gets to look only now and then, and sees only the newest.
        let turns = [1, 1, 2, -1, 3, 1, -4, 1, 1, 1, 2, -1];
        for looks_every in 1..=turns.len() {
            let mut driver = Position::new();
            let mut reader = Position::new();
            let mut counted = 0;
            let mut newest = 0;
            for (index, clicks) in turns.iter().enumerate() {
                newest = driver.turn(*clicks);
                if (index + 1) % looks_every == 0 {
                    counted += reader.follow(newest);
                }
            }
            counted += reader.follow(newest);
            assert_eq!(
                counted,
                turns.iter().sum::<i32>(),
                "looking every {looks_every} reports"
            );
            assert_eq!(reader.follow(newest), 0, "and nothing is counted twice");
        }
    }

    #[test]
    fn a_position_counts_across_the_wrap_in_both_directions() {
        let mut driver = Position(i32::MAX - 1);
        let mut reader = Position(i32::MAX - 1);
        let reported = driver.turn(5);
        assert!(reported < 0, "the position wrapped");
        assert_eq!(reader.follow(reported), 5);
        let reported = driver.turn(-9);
        assert!(reported > 0, "and back");
        assert_eq!(reader.follow(reported), -9);
    }

    #[test]
    fn a_closed_menu_hands_the_knob_to_the_poller() {
        let mut menu = MenuController::new();
        let mut store = Store::new();
        for (input, expected) in [
            (Knob::Turn(1), Action::Turn(1)),
            (Knob::Turn(-4), Action::Turn(-4)),
            (Knob::Press(Press::Short), Action::ToggleLock),
        ] {
            assert_eq!(
                menu.knob(input, settings(ALL, 100), &mut store, 0),
                expected
            );
            assert!(!menu.active(), "none of these open the menu");
        }
    }

    /// The brightness row as the panel is told to draw it: its number, and
    /// whether the knob is the row's. It is the top row whenever it is in the
    /// window.
    #[track_caller]
    fn brightness_row(store: &Store) -> (u8, bool) {
        let row = &store.snapshot().menu.rows[0];
        assert_eq!(row.label.as_str(), "BRIGHTNESS");
        match row.mark {
            MenuMark::Value { value, adjusting } => (value, adjusting),
            other => panic!("the brightness row is marked {other:?}"),
        }
    }

    /// A knob session with the knob already handed to the brightness row.
    fn adjusting(leagues: u16, brightness: u8, store: &mut Store) -> MenuController {
        let mut menu = knob_open(leagues, brightness, store);
        assert_eq!(push(&mut menu, store), Action::Handled);
        assert_eq!(brightness_row(store), (brightness, true));
        menu
    }

    #[test]
    fn a_knob_session_has_a_brightness_row_above_the_leagues() {
        let mut store = Store::new();
        let _menu = knob_open(MLB | NBA, 100, &mut store);
        let view = &store.snapshot().menu;
        let labels: Vec<&str, { thumb::VISIBLE_ROWS }> =
            view.rows.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(
            labels,
            ["BRIGHTNESS", "MLB", "NBA", "NCAA BASKETBALL", "NHL"]
        );
        assert_eq!(
            view.rows[0].mark,
            MenuMark::Value {
                value: 100,
                adjusting: false
            },
            "a number, not a checkbox, and the knob is still the cursor's"
        );
        assert_eq!(view.rows[1].mark, MenuMark::Checkbox(true));
        assert_eq!(view.rows[3].mark, MenuMark::Checkbox(false));
        assert_eq!(view.highlight, 0, "and the cursor starts on it");
        // The leagues keep their own indices: the mask must not shift by one.
        assert_eq!(view.rows[1].source, 0);
        assert_ne!(view.rows[0].source, view.rows[1].source);
        assert!(view.rows[0].source as usize >= ROWS);
    }

    #[test]
    fn a_button_session_has_no_brightness_row() {
        let mut store = Store::new();
        let mut menu = open(ALL, &mut store);
        assert_eq!(store.snapshot().menu.rows[0].label.as_str(), "MLB");
        // All the way round: ten leagues and DONE, and nothing else.
        let mut seen = 0;
        loop {
            down(&mut menu, &mut store, 1);
            seen += 1;
            if store.snapshot().menu.highlight == 0 && store.snapshot().menu.rows[0].source == 0 {
                break;
            }
            assert!(
                store
                    .snapshot()
                    .menu
                    .rows
                    .iter()
                    .all(|row| matches!(row.mark, MenuMark::Checkbox(_)))
            );
        }
        assert_eq!(seen, ROWS + 1);
    }

    #[test]
    fn a_turn_moves_the_cursor_that_many_rows_in_either_direction() {
        let mut store = Store::new();
        let mut menu = knob_open(ALL, 100, &mut store);
        assert_eq!(turn(&mut menu, &mut store, 1), Action::Handled);
        assert_eq!(highlighted(&store), Some("MLB"));
        turn(&mut menu, &mut store, 2);
        assert_eq!(highlighted(&store), Some("NCAA BASKETBALL"));
        turn(&mut menu, &mut store, -1);
        assert_eq!(highlighted(&store), Some("NBA"));
        turn(&mut menu, &mut store, -2);
        assert_eq!(highlighted(&store), Some("BRIGHTNESS"));
        assert_eq!(
            brightness_row(&store),
            (100, false),
            "moving the cursor over the row does not touch its setting"
        );
    }

    #[test]
    fn a_turn_wraps_through_done_both_ways() {
        let mut store = Store::new();
        let mut menu = knob_open(ALL, 100, &mut store);
        // Back from the top is DONE, and back again is the last league.
        turn(&mut menu, &mut store, -1);
        assert_eq!(store.snapshot().menu.highlight, -1, "DONE");
        turn(&mut menu, &mut store, -1);
        assert_eq!(highlighted(&store), Some("WORLD CUP"));
        // Forward from the last league is DONE, then the top.
        turn(&mut menu, &mut store, 1);
        assert_eq!(store.snapshot().menu.highlight, -1);
        turn(&mut menu, &mut store, 1);
        assert_eq!(highlighted(&store), Some("BRIGHTNESS"));
        // A whole lap in one report lands where it started.
        turn(&mut menu, &mut store, ROWS as i32 + 2);
        assert_eq!(highlighted(&store), Some("BRIGHTNESS"));
    }

    #[test]
    fn the_window_follows_the_cursor_up_as_well_as_down() {
        let mut store = Store::new();
        let mut menu = knob_open(ALL, 100, &mut store);
        let top = store.snapshot().menu.thumb_y;

        // Seven rows down: past the five the window shows.
        turn(&mut menu, &mut store, 7);
        assert_eq!(highlighted(&store), Some(LEAGUES[6].display_name));
        assert_eq!(
            store.snapshot().menu.highlight,
            4,
            "pinned to the bottom row"
        );
        assert!(store.snapshot().menu.thumb_y > top);

        // Back up inside the window: the window stays, the highlight moves.
        turn(&mut menu, &mut store, -3);
        assert_eq!(store.snapshot().menu.highlight, 1);
        assert_eq!(highlighted(&store), Some(LEAGUES[3].display_name));

        // Above the window: it scrolls up to keep the cursor in view.
        turn(&mut menu, &mut store, -3);
        assert_eq!(store.snapshot().menu.highlight, 0);
        assert_eq!(highlighted(&store), Some(LEAGUES[0].display_name));
        turn(&mut menu, &mut store, -1);
        assert_eq!(highlighted(&store), Some("BRIGHTNESS"));
        assert_eq!(store.snapshot().menu.thumb_y, top);

        // From DONE, reached backwards with the window at the top, one more
        // back is the last league, and the window goes down to show it.
        turn(&mut menu, &mut store, -1);
        assert_eq!(store.snapshot().menu.highlight, -1);
        turn(&mut menu, &mut store, -1);
        assert_eq!(highlighted(&store), Some("WORLD CUP"));
        assert_eq!(store.snapshot().menu.highlight, 4);
    }

    // -- Adjusting the brightness ------------------------------------------

    #[test]
    fn a_press_on_the_brightness_row_hands_it_the_knob_and_changes_nothing_else() {
        let mut store = Store::new();
        let mut menu = knob_open(ALL, 100, &mut store);
        assert_eq!(
            push(&mut menu, &mut store),
            Action::Handled,
            "entering is not a change of brightness"
        );
        assert_eq!(brightness_row(&store), (100, true));
        assert_eq!(store.snapshot().menu.highlight, 0, "the cursor is on it");
        assert!(menu.active());
    }

    #[test]
    fn while_adjusting_a_turn_changes_the_setting_and_the_cursor_stays() {
        let mut store = Store::new();
        let mut menu = adjusting(ALL, 100, &mut store);
        assert_eq!(
            turn(&mut menu, &mut store, -1),
            Action::Brightness(95),
            "handed back at once, so the panel follows the hand"
        );
        assert_eq!(brightness_row(&store), (95, true));
        assert_eq!(store.snapshot().menu.highlight, 0);

        assert_eq!(turn(&mut menu, &mut store, -1), Action::Brightness(90));
        assert_eq!(turn(&mut menu, &mut store, 1), Action::Brightness(95));
        assert_eq!(brightness_row(&store), (95, true));
        assert_eq!(
            store.snapshot().menu.rows[1].label.as_str(),
            "MLB",
            "and the window has not moved either"
        );
    }

    #[test]
    fn the_clicks_of_one_read_are_taken_together() {
        let mut store = Store::new();
        let mut menu = adjusting(ALL, 100, &mut store);
        assert_eq!(turn(&mut menu, &mut store, -4), Action::Brightness(80));
        assert_eq!(turn(&mut menu, &mut store, 3), Action::Brightness(95));
        assert_eq!(turn(&mut menu, &mut store, -11), Action::Brightness(40));
        assert_eq!(brightness_row(&store), (40, true));
    }

    #[test]
    fn one_turn_of_a_twenty_click_knob_is_the_whole_range() {
        let mut store = Store::new();
        let mut menu = adjusting(ALL, BRIGHTNESS_MAX, &mut store);
        let mut seen = Vec::<u8, 20>::new();
        for _ in 0..20 {
            if let Action::Brightness(level) = turn(&mut menu, &mut store, -1) {
                seen.push(level).unwrap();
            }
        }
        assert_eq!(seen.len(), 19, "nineteen steps down from the top");
        assert!(
            seen.windows(2)
                .all(|pair| pair[0] - pair[1] == BRIGHTNESS_STEP)
        );
        assert_eq!(seen.last(), Some(&BRIGHTNESS_MIN));
        assert_eq!(
            brightness_row(&store),
            (BRIGHTNESS_MIN, true),
            "and the twentieth click finds the stop"
        );
    }

    #[test]
    fn the_setting_stops_at_both_ends_and_does_not_wrap() {
        let mut store = Store::new();
        let mut menu = adjusting(ALL, 100, &mut store);

        // Up, at the top: nothing happens, however far the hand goes.
        assert_eq!(turn(&mut menu, &mut store, 1), Action::Handled);
        assert_eq!(turn(&mut menu, &mut store, 7), Action::Handled);
        assert_eq!(brightness_row(&store), (100, true));

        // Down past the bottom in one go: the bottom, not round to the top.
        assert_eq!(turn(&mut menu, &mut store, -25), Action::Brightness(5));
        assert_eq!(turn(&mut menu, &mut store, -1), Action::Handled);
        assert_eq!(turn(&mut menu, &mut store, -40), Action::Handled);
        assert_eq!(
            brightness_row(&store),
            (5, true),
            "the dimmest is five: the row never reads as off"
        );

        // And back up past the top in one go.
        assert_eq!(turn(&mut menu, &mut store, 1), Action::Brightness(10));
        assert_eq!(turn(&mut menu, &mut store, 1_000), Action::Brightness(100));
        assert_eq!(
            turn(&mut menu, &mut store, i32::MAX),
            Action::Handled,
            "a count of any size is still only a turn against the stop"
        );
        assert_eq!(turn(&mut menu, &mut store, i32::MIN), Action::Brightness(5));
    }

    #[test]
    fn a_setting_off_the_steps_goes_to_the_next_one_in_the_direction_turned() {
        // The settings page's slider can leave any value.
        for (from, clicks, to) in [
            (62, 1, 65),
            (62, -1, 60),
            (62, 2, 70),
            (62, -3, 50),
            (99, 1, 100),
            (99, -1, 95),
            (6, -1, 5),
            (96, 1, 100),
            (8, -1, 5),
            (8, 1, 10),
        ] {
            assert_eq!(stepped(from, clicks), to, "{clicks} from {from}");
            let mut store = Store::new();
            let mut menu = adjusting(ALL, from, &mut store);
            assert_eq!(
                turn(&mut menu, &mut store, clicks),
                Action::Brightness(to),
                "{clicks} from {from}"
            );
        }
        // On a step already, a click is a whole step.
        assert_eq!(stepped(60, 1), 65);
        assert_eq!(stepped(60, -1), 55);
    }

    #[test]
    fn a_setting_outside_the_knobs_range_is_never_moved_against_the_hand() {
        // Zero from the settings page, or anything a byte holds from a file
        // written by hand.
        for (from, clicks, to) in [
            (0u8, 1, 5u8),
            (3, 1, 5),
            (3, 4, 20),
            (255, -1, 100),
            (104, -1, 100),
            (104, -2, 95),
        ] {
            assert_eq!(stepped(from, clicks), to, "{clicks} from {from}");
        }
        // A turn away from the range leaves it where it is: turning down must
        // not brighten a panel set below the bottom, nor turning up dim one
        // set above the top.
        for (from, clicks) in [(0u8, -1), (3, -2), (4, -40), (255, 1), (104, 3)] {
            assert_eq!(stepped(from, clicks), from, "{clicks} from {from}");
            let mut store = Store::new();
            let mut menu = adjusting(ALL, from, &mut store);
            assert_eq!(turn(&mut menu, &mut store, clicks), Action::Handled);
            assert_eq!(brightness_row(&store), (from, true));
        }
    }

    #[test]
    fn a_second_press_gives_the_knob_back_to_the_cursor() {
        let mut store = Store::new();
        let mut menu = adjusting(ALL, 100, &mut store);
        turn(&mut menu, &mut store, -2);

        assert_eq!(push(&mut menu, &mut store), Action::Handled);
        assert_eq!(
            brightness_row(&store),
            (90, false),
            "what was set stays set, and the row is an ordinary row again"
        );
        assert_eq!(store.snapshot().menu.highlight, 0, "with the cursor on it");

        // The knob moves the cursor again, and the setting is left alone.
        assert_eq!(turn(&mut menu, &mut store, 1), Action::Handled);
        assert_eq!(highlighted(&store), Some("MLB"));
        assert_eq!(brightness_row(&store), (90, false));

        // Back on the row, a third press takes the knob once more.
        turn(&mut menu, &mut store, -1);
        push(&mut menu, &mut store);
        assert_eq!(turn(&mut menu, &mut store, 1), Action::Brightness(95));
    }

    #[test]
    fn a_long_press_saves_and_closes_from_adjust_mode() {
        let mut store = Store::new();
        let mut menu = adjusting(MLB | NBA, 100, &mut store);
        turn(&mut menu, &mut store, -5);
        assert_eq!(
            hold(&mut menu, &mut store),
            Action::Save(Changes {
                leagues: None,
                brightness: Some(75),
            })
        );
        assert!(!menu.active());
        assert!(!store.snapshot().menu.active);

        // The next session starts with the knob the cursor's, whatever state
        // the last one closed in.
        menu.knob(
            Knob::Press(Press::Long),
            settings(MLB | NBA, 75),
            &mut store,
            20_000,
        );
        assert_eq!(brightness_row(&store), (75, false));
        assert_eq!(turn(&mut menu, &mut store, 1), Action::Handled);
        assert_eq!(highlighted(&store), Some("MLB"));
    }

    #[test]
    fn the_timeout_restarts_on_every_click_while_adjusting() {
        let mut store = Store::new();
        let mut menu = knob_open(ALL, 100, &mut store);
        menu.knob(Knob::Press(Press::Short), UNREAD, &mut store, 1_000);
        assert_eq!(menu.deadline_ms(), Some(1_000 + TIMEOUT_MS));

        menu.knob(Knob::Turn(-1), UNREAD, &mut store, 7_000);
        assert_eq!(menu.deadline_ms(), Some(7_000 + TIMEOUT_MS));
        menu.knob(Knob::Turn(1), UNREAD, &mut store, 9_000);
        assert_eq!(menu.deadline_ms(), Some(9_000 + TIMEOUT_MS));

        // A click against the stop changes nothing on the panel, and is still
        // a person at the knob.
        assert_eq!(
            menu.knob(Knob::Turn(1), UNREAD, &mut store, 12_000),
            Action::Handled
        );
        assert_eq!(menu.deadline_ms(), Some(12_000 + TIMEOUT_MS));
        assert_eq!(
            menu.check_timeout(&mut store, 12_000 + TIMEOUT_MS - 1),
            Action::Handled
        );
        assert!(menu.active(), "not yet");
    }

    #[test]
    fn the_timeout_saves_and_closes_from_adjust_mode() {
        let mut store = Store::new();
        let mut menu = adjusting(ALL, 100, &mut store);
        turn(&mut menu, &mut store, -3);
        assert_eq!(
            menu.check_timeout(&mut store, TIMEOUT_MS),
            Action::Save(Changes {
                leagues: None,
                brightness: Some(85),
            })
        );
        assert!(!menu.active());
        assert!(!store.snapshot().menu.active);
    }

    #[test]
    fn closing_saves_leagues_and_brightness_together() {
        let mut store = Store::new();
        let mut menu = adjusting(MLB | NBA, 100, &mut store);
        turn(&mut menu, &mut store, -10);
        push(&mut menu, &mut store);
        // Down to MLB and untick it, then on to DONE.
        turn(&mut menu, &mut store, 1);
        assert_eq!(push(&mut menu, &mut store), Action::Handled);
        turn(&mut menu, &mut store, ROWS as i32);
        assert_eq!(store.snapshot().menu.highlight, -1);
        assert_eq!(
            push(&mut menu, &mut store),
            Action::Save(Changes {
                leagues: Some(NBA),
                brightness: Some(50),
            }),
            "DONE closes a knob session as it does a button one"
        );
    }

    #[test]
    fn a_brightness_turned_away_and_back_saves_nothing() {
        let mut store = Store::new();
        let mut menu = adjusting(ALL, 100, &mut store);
        assert_eq!(turn(&mut menu, &mut store, -6), Action::Brightness(70));
        assert_eq!(turn(&mut menu, &mut store, 6), Action::Brightness(100));
        assert_eq!(
            hold(&mut menu, &mut store),
            Action::Handled,
            "the configuration already says this"
        );
    }

    #[test]
    fn a_turn_counts_as_input_for_the_timeout() {
        let mut store = Store::new();
        let mut menu = knob_open(ALL, 100, &mut store);
        menu.knob(Knob::Turn(1), UNREAD, &mut store, 6_000);
        assert_eq!(menu.deadline_ms(), Some(6_000 + TIMEOUT_MS));
        menu.knob(Knob::Press(Press::Short), UNREAD, &mut store, 9_000);
        assert_eq!(menu.deadline_ms(), Some(9_000 + TIMEOUT_MS));
    }

    #[test]
    fn the_last_checked_league_cannot_be_unchecked_with_a_knob_either() {
        let mut store = Store::new();
        let mut menu = knob_open(MLB, 100, &mut store);
        turn(&mut menu, &mut store, 1);
        assert_eq!(push(&mut menu, &mut store), Action::Handled);
        assert!(checked(&store.snapshot().menu.rows[1]));
        assert_eq!(hold(&mut menu, &mut store), Action::Handled);
    }

    #[test]
    fn an_open_menu_keeps_every_knob_input_from_the_poller() {
        let mut store = Store::new();
        let mut menu = knob_open(MLB | NBA, 100, &mut store);
        for input in [
            Knob::Turn(3),
            Knob::Turn(-3),
            Knob::Press(Press::Short),
            Knob::Turn(-2),
            Knob::Turn(50),
            Knob::Press(Press::Short),
            Knob::Turn(1),
            Knob::Press(Press::Short),
        ] {
            let action = menu.knob(input, UNREAD, &mut store, 0);
            assert!(
                matches!(action, Action::Handled | Action::Brightness(_)),
                "the menu owns the knob while it is open, got {action:?}"
            );
        }
    }

    #[test]
    fn a_knob_session_reads_the_configuration_only_when_it_opens() {
        let mut store = Store::new();
        let mut menu = knob_open(MLB | NBA, 50, &mut store);
        // A different configuration on a later input changes nothing: the
        // session works on its own copy.
        menu.knob(Knob::Turn(1), settings(ALL, 100), &mut store, 0);
        menu.knob(Knob::Turn(-1), settings(ALL, 100), &mut store, 0);
        assert_eq!(brightness_row(&store), (50, false));
        assert_eq!(hold(&mut menu, &mut store), Action::Handled);

        // The next session opens on whatever the configuration says then.
        menu.knob(
            Knob::Press(Press::Long),
            settings(NBA, 25),
            &mut store,
            20_000,
        );
        assert_eq!(brightness_row(&store), (25, false));
        assert!(!checked(&store.snapshot().menu.rows[1]));
    }

    #[test]
    fn the_knob_does_not_open_the_menu_over_an_ota_progress_screen() {
        let mut store = Store::new();
        store.set_mode(Mode::Updating);
        let mut menu = MenuController::new();
        menu.knob(Knob::Press(Press::Long), settings(ALL, 100), &mut store, 0);
        assert!(!menu.active());
    }
}
