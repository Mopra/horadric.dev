//! The Hireling's talk key: held, the microphone is open and what is said
//! goes to the Hireling the moment it is let go (decided 2026-12-20, "I'd
//! like Hireling to be always on and just be able to press a button to
//! speak to it always, no matter what program or game I'm in").
//!
//! What a key is and its name ([`TalkKey`]), a talk key made of
//! modifiers and at most one key ([`Combo`]), which may be one
//! ([`Combo::refused`]), how a combo is picked by holding it ([`Build`])
//! and heard while held ([`Matcher`]), the two ways of talking ([`Mode`]),
//! and what a press comes to: a hold that sends, or a tap ([`Presses`],
//! [`tap_does`]).
//! No Win32 here: keys are virtual key codes and mouse buttons as numbers,
//! as a low level hook reports them.

use serde::{Deserialize, Serialize};

/// Held shorter than this, a press is a tap: too short to hold a word, so
/// nothing is sent, and it does what [`tap_does`] says.
pub const TAP_MS: u64 = 250;

/// How the Hireling hears the human.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Only while the talk key is held, and the sentence ends as it is let
    /// go. The default: nothing is heard unasked, and no pause has to be
    /// waited out.
    #[default]
    PushToTalk,
    /// While the cube is up, every sentence, ended by its pause.
    OpenMic,
}

impl Mode {
    /// In the order the Settings list shows them.
    pub const ALL: [Mode; 2] = [Mode::PushToTalk, Mode::OpenMic];

    pub fn label(self) -> &'static str {
        match self {
            Mode::PushToTalk => "Push to talk",
            Mode::OpenMic => "Open mic",
        }
    }

    pub fn is_push(&self) -> bool {
        *self == Mode::PushToTalk
    }
}

/// A mouse button a talk key may be. The left and right buttons never
/// are: every program needs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    Middle,
    /// The first side button, XBUTTON1, Back in a browser.
    Back,
    /// The second side button, XBUTTON2, Forward in a browser.
    Forward,
}

/// A talk key: a key by its virtual key code, left and right told apart
/// as a low level hook tells them (Right Ctrl is 0xA3), or a mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TalkKey {
    Key(u16),
    Mouse(Button),
}

/// Key names, as Settings shows them and state.json keeps them.
const NAMES: &[(u16, &str)] = &[
    (0x08, "Backspace"),
    (0x09, "Tab"),
    (0x0D, "Enter"),
    (0x13, "Pause"),
    (0x14, "Caps Lock"),
    (0x1B, "Esc"),
    (0x20, "Space"),
    (0x21, "Page Up"),
    (0x22, "Page Down"),
    (0x23, "End"),
    (0x24, "Home"),
    (0x25, "Left"),
    (0x26, "Up"),
    (0x27, "Right"),
    (0x28, "Down"),
    (0x2C, "Print Screen"),
    (0x2D, "Insert"),
    (0x2E, "Delete"),
    (0x5B, "Left Win"),
    (0x5C, "Right Win"),
    (0x5D, "Menu"),
    (0x6A, "Num *"),
    (0x6B, "Num +"),
    (0x6D, "Num -"),
    (0x6E, "Num ."),
    (0x6F, "Num /"),
    (0x90, "Num Lock"),
    (0x91, "Scroll Lock"),
    (0xA0, "Left Shift"),
    (0xA1, "Right Shift"),
    (0xA2, "Left Ctrl"),
    (0xA3, "Right Ctrl"),
    (0xA4, "Left Alt"),
    (0xA5, "Right Alt"),
];

impl TalkKey {
    /// The default: the forward side button, the one a browser misses
    /// least, and free in most games. A dev instance takes the back button,
    /// so it never fights the installed Horadric for one: the hook put in
    /// last would swallow it from the other.
    pub fn default_mouse(dev: bool) -> TalkKey {
        TalkKey::Mouse(if dev { Button::Back } else { Button::Forward })
    }

    /// The second default, for a mouse without side buttons: Right Ctrl,
    /// on nearly every keyboard, laptops too, bound by few games, and
    /// typing nothing. Right Alt would be nearer, but it is AltGr on the
    /// Danish and German layouts, which types @ and the braces. A dev
    /// instance takes Scroll Lock, for the same reason as the mouse.
    pub fn default_key(dev: bool) -> TalkKey {
        TalkKey::Key(if dev { 0x91 } else { 0xA3 })
    }

    /// "Mouse 5", "Right Ctrl", "F13".
    pub fn name(self) -> String {
        match self {
            TalkKey::Mouse(Button::Middle) => "Middle mouse".to_string(),
            TalkKey::Mouse(Button::Back) => "Mouse 4".to_string(),
            TalkKey::Mouse(Button::Forward) => "Mouse 5".to_string(),
            TalkKey::Key(vk) => key_name(vk),
        }
    }

    /// A key as [`TalkKey::name`] writes it, any case. None for a name it
    /// never writes.
    pub fn parse(s: &str) -> Option<TalkKey> {
        let s = s.trim();
        let lower = s.to_ascii_lowercase();
        match lower.as_str() {
            "middle mouse" => return Some(TalkKey::Mouse(Button::Middle)),
            "mouse 4" => return Some(TalkKey::Mouse(Button::Back)),
            "mouse 5" => return Some(TalkKey::Mouse(Button::Forward)),
            _ => {}
        }
        if let Some((vk, _)) = NAMES.iter().find(|(_, n)| n.eq_ignore_ascii_case(s)) {
            return Some(TalkKey::Key(*vk));
        }
        if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()) {
            return (1..=24).contains(&n).then_some(TalkKey::Key(0x6F + n));
        }
        if let Some(n) = lower
            .strip_prefix("num ")
            .and_then(|n| n.parse::<u16>().ok())
        {
            return (n <= 9).then_some(TalkKey::Key(0x60 + n));
        }
        if let Some(hex) = lower.strip_prefix("key 0x") {
            return u16::from_str_radix(hex, 16)
                .ok()
                .filter(|vk| (1..=0xFE).contains(vk))
                .map(TalkKey::Key);
        }
        let mut chars = s.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_ascii_alphanumeric() => {
                Some(TalkKey::Key(c.to_ascii_uppercase() as u16))
            }
            _ => None,
        }
    }

    /// Why this can not be a talk key, None when it can. The key is
    /// swallowed while it is the talk key, so nothing else sees it: a key
    /// that types, Esc (the Hireling's stop), a modifier shortcuts are
    /// made with or Windows' own key would be lost to every program.
    pub fn refused(self) -> Option<&'static str> {
        let TalkKey::Key(vk) = self else {
            return None;
        };
        match vk {
            0x1B => Some("Esc stops the Hireling, so it can not be the talk key"),
            0x08 | 0x09 | 0x0D | 0x20 => Some("That key types, so it can not be the talk key"),
            0x30..=0x39 | 0x41..=0x5A => Some("That key types, so it can not be the talk key"),
            0x5B | 0x5C => Some("The Windows key is Windows' own"),
            0xA0 | 0xA2 | 0xA4 | 0x10..=0x12 => {
                Some("Shortcuts are made with that key; try a right hand one, or F13 to F24")
            }
            _ => None,
        }
    }

    /// Whether a low level keyboard event of `vk` is this key.
    pub fn is_key(self, vk: u32) -> bool {
        matches!(self, TalkKey::Key(k) if u32::from(k) == vk)
    }

    /// Whether a low level mouse event of the middle button (`middle`) or
    /// of side button `x` (1 or 2, the high word of its mouse data) is
    /// this button.
    pub fn is_button(self, middle: bool, x: u16) -> bool {
        match self {
            TalkKey::Mouse(Button::Middle) => middle,
            TalkKey::Mouse(Button::Back) => !middle && x == 1,
            TalkKey::Mouse(Button::Forward) => !middle && x == 2,
            TalkKey::Key(_) => false,
        }
    }

    /// Packed into one number, for a hook to read without a lock: 0 is
    /// none, a key is its code, a button 0x1_0000 and up.
    pub fn pack(key: Option<TalkKey>) -> u32 {
        match key {
            None => 0,
            Some(TalkKey::Key(vk)) => u32::from(vk),
            Some(TalkKey::Mouse(Button::Middle)) => 0x1_0000,
            Some(TalkKey::Mouse(Button::Back)) => 0x1_0001,
            Some(TalkKey::Mouse(Button::Forward)) => 0x1_0002,
        }
    }

    pub fn unpack(n: u32) -> Option<TalkKey> {
        match n {
            0 => None,
            0x1_0000 => Some(TalkKey::Mouse(Button::Middle)),
            0x1_0001 => Some(TalkKey::Mouse(Button::Back)),
            0x1_0002 => Some(TalkKey::Mouse(Button::Forward)),
            n if n <= 0xFF => Some(TalkKey::Key(n as u16)),
            _ => None,
        }
    }
}

fn key_name(vk: u16) -> String {
    if let Some((_, n)) = NAMES.iter().find(|(k, _)| *k == vk) {
        return n.to_string();
    }
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        _ => format!("Key 0x{vk:02X}"),
    }
}

/// The modifiers a [`Combo`] holds, either side alike, as bits.
pub const CTRL: u8 = 1;
pub const SHIFT: u8 = 2;
pub const ALT: u8 = 4;

/// The modifier bit of a virtual key, left, right or either; 0 for a key
/// that is not one.
pub fn mod_bit(vk: u16) -> u8 {
    match vk {
        0x10 | 0xA0 | 0xA1 => SHIFT,
        0x11 | 0xA2 | 0xA3 => CTRL,
        0x12 | 0xA4 | 0xA5 => ALT,
        _ => 0,
    }
}

/// A talk key as the human holds it (decided 2026-12-20, "talk keys must
/// take combinations", Discord style): modifiers, either side, and at
/// most one other key or mouse button. Two shapes are kept apart so one
/// combo has one form: a lone modifier is its key, sided ("Right Ctrl",
/// `mods` 0), and a combo of modifiers only has two or more and no key
/// ("Ctrl + Shift").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Combo {
    pub mods: u8,
    pub key: Option<TalkKey>,
}

/// Why a combo can not be a talk key, short enough for the cube's line.
const OWN_CHORD: &str = "That is my own chord";
const SHORTCUT: &str = "That is a common shortcut";
const TYPES: &str = "That key types";

impl Combo {
    /// One key or button alone, as every talk key was before combos.
    pub fn single(key: TalkKey) -> Combo {
        Combo {
            mods: 0,
            key: Some(key),
        }
    }

    /// "Ctrl + Shift + Mouse 5", "Right Ctrl", "Ctrl + Shift".
    pub fn name(self) -> String {
        let mut parts: Vec<String> = [(CTRL, "Ctrl"), (SHIFT, "Shift"), (ALT, "Alt")]
            .iter()
            .filter(|(b, _)| self.mods & b != 0)
            .map(|(_, n)| n.to_string())
            .collect();
        parts.extend(self.key.map(TalkKey::name));
        parts.join(" + ")
    }

    /// A combo as [`Combo::name`] writes it, any case; a single key's name
    /// as state.json has always kept it reads as that key alone.
    pub fn parse(s: &str) -> Option<Combo> {
        let parts: Vec<&str> = s.split('+').map(str::trim).collect();
        if parts.len() == 1 {
            return TalkKey::parse(parts[0]).map(Combo::single);
        }
        let mut mods = 0u8;
        let mut key = None;
        for (i, p) in parts.iter().enumerate() {
            let bit = match p.to_ascii_lowercase().as_str() {
                "ctrl" => CTRL,
                "shift" => SHIFT,
                "alt" => ALT,
                _ => 0,
            };
            match bit {
                0 if i + 1 == parts.len() => key = Some(TalkKey::parse(p)?),
                0 => return None,
                b => mods |= b,
            }
        }
        let c = Combo { mods, key };
        c.well_formed().then_some(c)
    }

    /// The one form: a key, or two modifiers or more without one, and
    /// never a modifier key beside modifiers.
    fn well_formed(self) -> bool {
        match self.key {
            None => self.mods.count_ones() >= 2,
            Some(TalkKey::Key(vk)) if mod_bit(vk) != 0 => self.mods == 0,
            Some(_) => true,
        }
    }

    /// Packed into one number for a hook to read without a lock: the key
    /// as [`TalkKey::pack`] packs it, the modifiers above. 0 is none.
    pub fn pack(c: Option<Combo>) -> u32 {
        c.map_or(0, |c| TalkKey::pack(c.key) | (u32::from(c.mods) << 24))
    }

    pub fn unpack(n: u32) -> Option<Combo> {
        if n == 0 {
            return None;
        }
        let key = TalkKey::unpack(n & 0xFF_FFFF);
        Some(Combo {
            mods: (n >> 24) as u8 & (CTRL | SHIFT | ALT),
            key,
        })
    }

    /// Whether `other` lies inside this combo: its modifiers and its key.
    fn holds(self, other: Combo) -> bool {
        self.mods & other.mods == other.mods && self.key == other.key
    }

    /// Why this can not be a talk key, None when it can, short enough for
    /// the cube's line. The key part is swallowed while held, so a combo
    /// that types or is a shortcut everyone uses would be lost to every
    /// program; and one holding the Hireling's own chord (`chord`) would
    /// fight it.
    pub fn refused(self, chord: Option<Combo>) -> Option<&'static str> {
        if chord.is_some_and(|c| self.holds(c)) {
            return Some(OWN_CHORD);
        }
        let key = self.key?;
        if self.mods == 0 {
            return brief_refusal(key);
        }
        let TalkKey::Key(vk) = key else {
            return None;
        };
        let types = matches!(vk, 0x08 | 0x09 | 0x0D | 0x20 | 0x30..=0x39 | 0x41..=0x5A);
        match vk {
            0x1B => Some("Esc is my stop key"),
            0x5B | 0x5C => Some("That is Windows' key"),
            _ if types && self.mods == SHIFT => Some(TYPES),
            // Copy, paste, cut, undo, redo, select all, save.
            0x41 | 0x43 | 0x53 | 0x56 | 0x58 | 0x59 | 0x5A if self.mods & CTRL != 0 => {
                Some(SHORTCUT)
            }
            // Alt+Tab, Alt+F4, Ctrl+Alt+Delete.
            0x09 | 0x73 | 0x2E if self.mods & ALT != 0 => Some(SHORTCUT),
            _ => None,
        }
    }

    /// Whether holding it swallows its key: only a key that is not a
    /// modifier is swallowed, so Windows and other programs never see a
    /// Ctrl or Shift stuck down or missing.
    pub fn swallows(self) -> bool {
        match self.key {
            Some(TalkKey::Key(vk)) => mod_bit(vk) == 0,
            Some(TalkKey::Mouse(_)) => true,
            None => false,
        }
    }

    /// Whether it is still held, from Windows' own state of the keys:
    /// `mods` the modifiers down and `key` whether a key is. None when
    /// that state can not say: a key the hook swallowed never reaches it
    /// and reads as up all the while it is held.
    pub fn still_down(self, mods: u8, key: impl Fn(u16) -> bool) -> Option<bool> {
        if mods & self.mods != self.mods {
            return Some(false);
        }
        match self.key {
            _ if self.swallows() => None,
            Some(TalkKey::Key(vk)) => Some(key(vk)),
            _ => Some(true),
        }
    }
}

/// What a hook saw: a key by its virtual key code, or a mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Key(u16),
    Button(Button),
}

impl Input {
    fn is(self, key: TalkKey) -> bool {
        match (self, key) {
            (Input::Key(a), TalkKey::Key(b)) => a == b,
            (Input::Button(a), TalkKey::Mouse(b)) => a == b,
            _ => false,
        }
    }

    fn mod_bit(self) -> u8 {
        match self {
            Input::Key(vk) => mod_bit(vk),
            Input::Button(_) => 0,
        }
    }

    /// The key or button it is.
    pub fn key(self) -> TalkKey {
        match self {
            Input::Key(vk) => TalkKey::Key(vk),
            Input::Button(b) => TalkKey::Mouse(b),
        }
    }
}

impl From<TalkKey> for Input {
    fn from(k: TalkKey) -> Input {
        match k {
            TalkKey::Key(vk) => Input::Key(vk),
            TalkKey::Mouse(b) => Input::Button(b),
        }
    }
}

/// What a talk key's press did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// The whole combo of slot `n` is down: talking starts.
    Down(usize),
    /// A part of it came up: what was said goes.
    Up(usize),
    /// Another key went down while a combo that swallows nothing was held:
    /// it was a shortcut, not talking (Ctrl + Shift, then T), so nothing
    /// is sent.
    Cancel(usize),
}

/// The talk keys heard while held, on the hook's thread: which combo is
/// down, and which swallowed key's up is still to be swallowed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Matcher {
    held: Option<usize>,
    swallowing: [bool; 2],
}

impl Matcher {
    /// `input` went down or up with `mods` held just before it. Whether
    /// to swallow it, and what it did.
    pub fn event(
        &mut self,
        combos: [Option<Combo>; 2],
        input: Input,
        down: bool,
        mods: u8,
    ) -> (bool, Option<Act>) {
        let bit = input.mod_bit();
        let after = match (bit, down) {
            (0, _) => mods,
            (b, true) => mods | b,
            (b, false) => mods & !b,
        };
        for (slot, c) in combos.iter().enumerate() {
            let Some(c) = *c else { continue };
            let main = c.key.is_some_and(|k| input.is(k));
            if down && main {
                if self.held == Some(slot) || self.swallowing[slot] {
                    // A held key's repeat.
                    return (self.swallowing[slot], None);
                }
                if after & c.mods == c.mods && self.held.is_none() {
                    self.held = Some(slot);
                    self.swallowing[slot] = c.swallows();
                    return (c.swallows(), Some(Act::Down(slot)));
                }
                continue;
            }
            if down && c.key.is_none() && bit != 0 {
                let whole = after & c.mods == c.mods && mods & c.mods != c.mods;
                if whole && self.held.is_none() {
                    self.held = Some(slot);
                    return (false, Some(Act::Down(slot)));
                }
                continue;
            }
            if !down && main {
                let swallow = std::mem::take(&mut self.swallowing[slot]);
                let act = (self.held == Some(slot)).then(|| {
                    self.held = None;
                    Act::Up(slot)
                });
                return (swallow, act);
            }
            if !down && bit & c.mods != 0 && self.held == Some(slot) {
                self.held = None;
                return (false, Some(Act::Up(slot)));
            }
            if down && bit == 0 && self.held == Some(slot) && !c.swallows() {
                self.held = None;
                return (false, Some(Act::Cancel(slot)));
            }
        }
        (false, None)
    }

    /// Let go of without an up, as [`Presses::forget`].
    pub fn forget(&mut self) {
        *self = Matcher::default();
    }
}

/// A combo being picked by holding it: everything pressed is gathered,
/// and the combo is taken as the first part of it is let go, so Ctrl,
/// then Shift, then letting go takes Ctrl + Shift.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Build {
    /// The modifier keys pressed, sided, in order.
    mods: Vec<u16>,
    key: Option<TalkKey>,
}

/// What a press or a release did to a [`Build`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Built {
    Nothing,
    /// Esc alone: keep what was there.
    Keep,
    /// Backspace alone: no key at all.
    Clear,
    /// It grew, to show as it is held.
    Growing(Combo),
    /// A part was let go: this is the combo.
    Took(Combo),
}

impl Build {
    /// `input` went down or up. Whether to swallow it, and what it did.
    /// Modifiers are never swallowed; the key is, down and up.
    pub fn event(&mut self, input: Input, down: bool) -> (bool, Built) {
        let empty = self.mods.is_empty() && self.key.is_none();
        let bit = input.mod_bit();
        match (down, input) {
            (true, Input::Key(0x1B)) if empty => return (true, Built::Keep),
            (true, Input::Key(0x08)) if empty => return (true, Built::Clear),
            (true, Input::Key(vk)) if bit != 0 => {
                if !self.mods.contains(&vk) {
                    self.mods.push(vk);
                }
                return (false, Built::Growing(self.combo()));
            }
            (true, _) => {
                self.key = Some(input.key());
                return (true, Built::Growing(self.combo()));
            }
            _ => {}
        }
        let part = match input {
            Input::Key(vk) if bit != 0 => self.mods.contains(&vk),
            _ => self.key.is_some_and(|k| input.is(k)),
        };
        if !part {
            return (false, Built::Nothing);
        }
        let took = self.combo();
        *self = Build::default();
        (bit == 0, Built::Took(took))
    }

    /// The combo held so far, in its one form.
    pub fn combo(&self) -> Combo {
        let mods = self.mods.iter().fold(0, |m, vk| m | mod_bit(*vk));
        match self.key {
            Some(key) => Combo {
                mods,
                key: Some(key),
            },
            None if mods.count_ones() >= 2 => Combo { mods, key: None },
            None => Combo {
                mods: 0,
                key: self.mods.first().map(|vk| TalkKey::Key(*vk)),
            },
        }
    }
}

/// A talk key slot as state.json keeps it: None is the default, an empty
/// name is none at all, else the key. A name no longer understood is the
/// default.
pub fn saved(slot: Option<&str>, default: Combo) -> Option<Combo> {
    match slot {
        None => Some(default),
        Some("") => None,
        Some(name) => Some(Combo::parse(name).unwrap_or(default)),
    }
}

/// What state.json keeps of a slot holding `key`: nothing when it is the
/// default.
pub fn to_save(key: Option<Combo>, default: Combo) -> Option<String> {
    match key {
        Some(k) if k == default => None,
        Some(k) => Some(k.name()),
        None => Some(String::new()),
    }
}

/// Whether the human has chosen a talk key. The defaults used to apply
/// unasked; since 2026-12-20 the first start asks instead, so a key is
/// only watched once chosen. A state file from before the flag counts as
/// chosen when it names a key, which only a choice in Settings wrote.
pub fn chosen_before(flag: bool, key: Option<&str>, key2: Option<&str>) -> bool {
    flag || [key, key2].iter().any(|k| k.is_some_and(|s| !s.is_empty()))
}

/// Whether the cube asks for a talk key before anything else: push to
/// talk with nothing chosen hears nothing at all.
pub fn must_pick(mode: Mode, chosen: bool) -> bool {
    mode.is_push() && !chosen
}

/// The cube asking for the talk keys: the first start's step, and the
/// menu's "Choose talk keys". The press itself picks; key 2 is offered
/// once key 1 is taken and skipped by Esc or by simply talking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// Waiting for key 1, and why the last press was not taken.
    First { refused: Option<&'static str> },
    /// Key 1 taken and ready to try; a second may be pressed.
    Second {
        first: Combo,
        refused: Option<&'static str>,
    },
    /// A combo being held, not yet let go, shown as it grows; `then` is
    /// the step it is for.
    Holding { combo: Combo, then: Step },
    /// Both steps done: the line says how to talk until the first talk.
    Done { first: Combo, second: Option<Combo> },
    /// Esc before key 1: nothing chosen, and the line says a click picks
    /// one, right there, until the cube goes (asked again next start).
    Later,
}

/// The step a held combo is for, kept while it is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    First,
    Second(Combo),
}

impl Pick {
    pub fn start() -> Pick {
        Pick::First { refused: None }
    }

    /// The slot a press is taken for now, None once done.
    pub fn slot(&self) -> Option<usize> {
        match self {
            Pick::First { .. }
            | Pick::Holding {
                then: Step::First, ..
            } => Some(0),
            Pick::Second { .. } | Pick::Holding { .. } => Some(1),
            Pick::Done { .. } | Pick::Later => None,
        }
    }

    /// Whether key 1 is taken: the keys are chosen from here on.
    pub fn taken(&self) -> bool {
        matches!(self, Pick::Second { .. } | Pick::Done { .. })
    }

    /// The step it is at, while it listens.
    fn step(self) -> Option<Step> {
        match self {
            Pick::First { .. } => Some(Step::First),
            Pick::Second { first, .. } => Some(Step::Second(first)),
            Pick::Holding { then, .. } => Some(then),
            _ => None,
        }
    }

    /// A combo is being held and has grown to `combo`.
    pub fn holding(self, combo: Combo) -> Pick {
        match self.step() {
            Some(then) => Pick::Holding { combo, then },
            None => self,
        }
    }

    /// `key` was let go of, `chord` the Hireling's own. A refused one is
    /// said why and listened past.
    pub fn pressed(self, key: Combo, chord: Option<Combo>) -> Pick {
        let why = key.refused(chord);
        let at = match self.step() {
            Some(Step::First) => Pick::First { refused: None },
            Some(Step::Second(first)) => Pick::Second {
                first,
                refused: None,
            },
            None => self,
        };
        match at {
            Pick::First { .. } => match why {
                Some(why) => Pick::First { refused: Some(why) },
                None => Pick::Second {
                    first: key,
                    refused: None,
                },
            },
            Pick::Second { first, .. } if key == first => Pick::Second {
                first,
                refused: Some("That is key 1 already"),
            },
            Pick::Second { first, .. } => match why {
                Some(why) => Pick::Second {
                    first,
                    refused: Some(why),
                },
                None => Pick::Done {
                    first,
                    second: Some(key),
                },
            },
            done => done,
        }
    }

    /// Esc: before key 1, later; at key 2, skipped.
    pub fn skipped(self) -> Pick {
        match self {
            Pick::First { .. } => Pick::Later,
            Pick::Second { first, .. } => Pick::Done {
                first,
                second: None,
            },
            Pick::Holding {
                then: Step::First, ..
            } => Pick::Later,
            Pick::Holding {
                then: Step::Second(first),
                ..
            } => Pick::Done {
                first,
                second: None,
            },
            done => done,
        }
    }

    /// The two slots as this leaves them, from what they are `now`. Key 1
    /// replaces slot 1; slot 2 keeps its key unless a new one was pressed
    /// or it would now be key 1 twice.
    pub fn keys(&self, now: [Option<Combo>; 2]) -> [Option<Combo>; 2] {
        let (first, second) = match *self {
            Pick::First { .. } | Pick::Later | Pick::Holding { .. } => return now,
            Pick::Second { first, .. }
            | Pick::Done {
                first,
                second: None,
            } => (first, None),
            Pick::Done { first, second } => (first, second),
        };
        let kept = second.or(now[1].filter(|k| *k != first));
        [Some(first), kept]
    }

    /// The line under the cube, short enough to fit it whole.
    pub fn line(&self) -> String {
        let fit = |s: String, or: &str| match s.chars().count() <= crate::cube::LINE_CHARS {
            true => s,
            false => or.to_string(),
        };
        match *self {
            Pick::First { refused: None } => "Press your talk key".to_string(),
            Pick::First { refused: Some(why) }
            | Pick::Second {
                refused: Some(why), ..
            } => why.to_string(),
            Pick::Second { first, .. }
            | Pick::Done {
                first,
                second: None,
            } => fit(
                format!("Hold {} to talk", first.name()),
                &fit(first.name(), "Hold it to talk"),
            ),
            Pick::Holding { combo, .. } => fit(combo.name(), "Let go to take it"),
            Pick::Done {
                second: Some(k), ..
            } => fit(format!("{} talks too", k.name()), "Both keys talk now"),
            Pick::Later => "Click to pick a talk key".to_string(),
        }
    }

    /// The hint, shown while the pointer is on the cube.
    pub fn hint(&self) -> &'static str {
        match self {
            Pick::First { refused: None } => "try a mouse side button, esc: later",
            Pick::First { .. } => "press another key or button, esc: later",
            Pick::Second { refused: None, .. } => "press a second key to add one, esc skips",
            Pick::Second { .. } => "press another, esc skips",
            Pick::Holding { .. } => "let go to take it",
            Pick::Done { .. } => "click me to choose again",
            Pick::Later => "click me, then press the key",
        }
    }
}

/// Why a press can not be a talk key, short enough for the cube's line.
fn brief_refusal(key: TalkKey) -> Option<&'static str> {
    let TalkKey::Key(vk) = key else {
        return None;
    };
    key.refused().map(|_| match vk {
        0x1B => "Esc is my stop key",
        0x5B | 0x5C => "That is Windows' key",
        0xA0 | 0xA2 | 0xA4 | 0x10..=0x12 => "Shortcuts need that key",
        _ => "That key types",
    })
}

/// A press whose key Windows says is up, though no up was heard, is let go
/// after this long without speech. Not at once: a program that types may
/// lift a modifier for a moment, and in front of a window that runs as
/// administrator Windows may not tell of the key.
pub const UP_QUIET_MS: u64 = 30_000;

/// The same where Windows can not say: only silence is left to go by, and
/// this much of it is no pause to think.
pub const UNKNOWN_QUIET_MS: u64 = 300_000;

/// Whether the up of a held press was missed (a secure desktop came
/// between, or the key was let go over a window of a program that runs as
/// administrator) and the press is to be let go, or it would hold the
/// microphone open for good. `down` is what [`Combo::still_down`] says,
/// `quiet_ms` how long no speech was heard. How long it was held never
/// counts: the human speaks for as long as they like.
pub fn missed_up(down: Option<bool>, quiet_ms: u64) -> bool {
    match down {
        Some(true) => false,
        Some(false) => quiet_ms >= UP_QUIET_MS,
        None => quiet_ms >= UNKNOWN_QUIET_MS,
    }
}

/// How long a combo that swallows nothing (modifiers only, or a lone
/// right modifier) is held quietly before anything shows: the microphone
/// opens at once, its pre-roll keeps the first syllable, but the voice is
/// not cut, the cube not shown and the talker not started until then. A
/// key joining it within this was a shortcut (the Hireling's own chord,
/// Ctrl + Shift + Space, among them), dropped without a trace on screen.
/// Long enough for a shortcut's key to follow its modifiers, short enough
/// that the cube still comes up as the human starts to speak.
pub const GRACE_MS: u64 = 200;

/// A talk key's press as it starts: shown at once when its key is
/// swallowed (nothing else can have meant it), else after [`GRACE_MS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Start {
    since: u64,
    shown: bool,
}

impl Start {
    pub fn of(combo: Combo, now_ms: u64) -> Start {
        Start {
            since: now_ms,
            shown: combo.swallows(),
        }
    }

    pub fn shown(&self) -> bool {
        self.shown
    }

    /// At `now_ms`: true the once the grace has run out and it shows now.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        if self.shown || now_ms.saturating_sub(self.since) < GRACE_MS {
            return false;
        }
        self.shown = true;
        true
    }

    /// The milliseconds of grace still to run.
    pub fn left(&self, now_ms: u64) -> u64 {
        GRACE_MS.saturating_sub(now_ms.saturating_sub(self.since))
    }

    /// Let go of, or joined by another key: silently dropped while still
    /// quiet (nothing was shown, so nothing is taken back, and a press too
    /// short to hold a word is no tap either: at rest a tap does nothing,
    /// and one meant to hush or stop is made with a key that shows),
    /// otherwise ended as any talk is.
    pub fn silent_end(&self) -> bool {
        !self.shown
    }
}

/// What a press came to when it was let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    /// Held long enough to hold words: what was said is sent.
    Send,
    /// A tap: nothing is sent.
    Tap,
    /// It turned out a shortcut ([`Act::Cancel`]): nothing is sent and
    /// nothing else is done.
    Cancel,
}

/// The talk keys' presses, from the hook: which key holds the
/// microphone, and since when. The other key going down meanwhile, and a
/// held key's repeats, change nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Presses {
    held: Option<(usize, u64)>,
}

impl Presses {
    /// Key `slot` went down at `now_ms`: true when this begins a press.
    pub fn down(&mut self, slot: usize, now_ms: u64) -> bool {
        if self.held.is_some() {
            return false;
        }
        self.held = Some((slot, now_ms));
        true
    }

    /// Key `slot` went up at `now_ms`: what the press came to, None when it
    /// was not the key holding.
    pub fn up(&mut self, slot: usize, now_ms: u64) -> Option<(Release, u64)> {
        let (_, since) = self.held.filter(|(s, _)| *s == slot)?;
        self.held = None;
        let long = now_ms.saturating_sub(since);
        Some((release(long), long))
    }

    pub fn holding(&self) -> bool {
        self.held.is_some()
    }

    /// Let go of without an up: the hook was taken out, or a key's up was
    /// never seen (a secure desktop came between).
    pub fn forget(&mut self) {
        self.held = None;
    }
}

/// What a press held `held_ms` comes to.
pub fn release(held_ms: u64) -> Release {
    match held_ms < TAP_MS {
        true => Release::Tap,
        false => Release::Send,
    }
}

/// What a tap does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapDoes {
    /// Its voice is cut and the rest of its reply dropped; what it does
    /// goes on. The press itself cut the voice already.
    Hush,
    /// What it does stops, as Esc twice or a click on the cube at work.
    Stop,
    /// Nothing: at rest, a tap is a slip of the finger in a game, and
    /// waking a microphone or a model for it would be worse than nothing.
    Nothing,
}

/// What a tap does, given whether the Hireling's voice was heard and
/// whether it was at work (thinking, acting, a task handed over) as the
/// key went down. The voice first: a word cut short is the gentlest
/// stop, and a second tap stops the work, as a second click on the cube does.
pub fn tap_does(speaking: bool, working: bool) -> TapDoes {
    match (speaking, working) {
        (true, _) => TapDoes::Hush,
        (false, true) => TapDoes::Stop,
        (false, false) => TapDoes::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missed_up_lets_a_held_press_go() {
        let combo = |s: &str| Combo::parse(s).unwrap();
        let (both, hour) = (CTRL | SHIFT, 3_600_000);
        let up = |c: Combo, mods, key: bool, quiet| missed_up(c.still_down(mods, |_| key), quiet);
        // Held, it stays held, an hour of silence too.
        assert!(!up(combo("Ctrl + Shift"), both, false, hour));
        assert!(!up(combo("Right Ctrl"), CTRL, true, hour));
        // Its up was missed: let go, but never under somebody's words.
        assert!(up(combo("Ctrl + Shift"), CTRL, false, UP_QUIET_MS));
        assert!(!up(combo("Ctrl + Shift"), 0, false, UP_QUIET_MS - 1));
        assert!(up(combo("Right Ctrl"), 0, false, UP_QUIET_MS));
        // A swallowed key reads as up while it is held: a long think does
        // not end it, only silence no one is thinking through.
        for c in ["Mouse 5", "F13"].map(combo) {
            assert_eq!(c.still_down(0, |_| false), None);
            assert!(!up(c, 0, false, 2 * 60_000));
            assert!(up(c, 0, false, UNKNOWN_QUIET_MS));
        }
    }

    #[test]
    fn every_name_reads_back_as_its_key() {
        let mut keys: Vec<TalkKey> = (1..=0xFEu16).map(TalkKey::Key).collect();
        keys.extend([Button::Middle, Button::Back, Button::Forward].map(TalkKey::Mouse));
        for k in keys {
            assert_eq!(TalkKey::parse(&k.name()), Some(k), "{}", k.name());
            assert_eq!(TalkKey::unpack(TalkKey::pack(Some(k))), Some(k));
        }
        assert_eq!(TalkKey::parse("f13"), Some(TalkKey::Key(0x7C)));
        assert_eq!(TalkKey::parse("RIGHT CTRL"), Some(TalkKey::Key(0xA3)));
        assert_eq!(TalkKey::parse("F25"), None);
        assert_eq!(TalkKey::parse("Mouse 9"), None);
        assert_eq!(TalkKey::unpack(TalkKey::pack(None)), None);
    }

    #[test]
    fn the_defaults_are_free_and_differ_from_a_dev_instances() {
        for dev in [false, true] {
            assert_eq!(TalkKey::default_mouse(dev).refused(), None);
            assert_eq!(TalkKey::default_key(dev).refused(), None);
        }
        assert_eq!(TalkKey::default_mouse(false).name(), "Mouse 5");
        assert_eq!(TalkKey::default_key(false).name(), "Right Ctrl");
        assert_ne!(TalkKey::default_mouse(true), TalkKey::default_mouse(false));
        assert_ne!(TalkKey::default_key(true), TalkKey::default_key(false));
    }

    #[test]
    fn keys_that_type_or_stop_are_refused() {
        for name in [
            "Esc",
            "A",
            "7",
            "Space",
            "Enter",
            "Tab",
            "Left Ctrl",
            "Left Alt",
            "Left Win",
        ] {
            let k = TalkKey::parse(name).unwrap();
            assert!(k.refused().is_some(), "{name}");
        }
        for name in [
            "F13",
            "Caps Lock",
            "Right Ctrl",
            "Right Alt",
            "Scroll Lock",
            "Mouse 4",
        ] {
            let k = TalkKey::parse(name).unwrap();
            assert_eq!(k.refused(), None, "{name}");
        }
    }

    #[test]
    fn a_slot_keeps_its_default_unwritten_and_none_as_empty() {
        let d = Combo::single(TalkKey::default_mouse(false));
        let f13 = Combo::single(TalkKey::Key(0x7C));
        assert_eq!(saved(None, d), Some(d));
        assert_eq!(saved(Some(""), d), None);
        assert_eq!(saved(Some("F13"), d), Some(f13));
        assert_eq!(saved(Some("nonsense"), d), Some(d));
        assert_eq!(to_save(Some(d), d), None);
        assert_eq!(to_save(None, d), Some(String::new()));
        assert_eq!(to_save(Some(f13), d).as_deref(), Some("F13"));
        // Old single key values read unchanged; a combo round trips.
        assert_eq!(
            saved(Some("Right Ctrl"), d),
            Some(Combo::single(TalkKey::Key(0xA3)))
        );
        let cs = Combo {
            mods: CTRL | SHIFT,
            key: None,
        };
        assert_eq!(to_save(Some(cs), d).as_deref(), Some("Ctrl + Shift"));
        assert_eq!(saved(Some("Ctrl + Shift"), d), Some(cs));
    }

    #[test]
    fn buttons_match_by_side_and_middle() {
        let back = TalkKey::Mouse(Button::Back);
        assert!(back.is_button(false, 1));
        assert!(!back.is_button(false, 2));
        assert!(!back.is_button(true, 0));
        assert!(TalkKey::Mouse(Button::Middle).is_button(true, 0));
        assert!(TalkKey::Key(0xA3).is_key(0xA3));
        assert!(!TalkKey::Key(0xA3).is_key(0xA2));
    }

    #[test]
    fn a_short_press_is_a_tap_and_a_long_one_sends() {
        let mut p = Presses::default();
        assert!(p.down(0, 1000));
        // Repeats of a held key, and the other key, change nothing.
        assert!(!p.down(0, 1030));
        assert!(!p.down(1, 1040));
        assert_eq!(p.up(1, 1100), None);
        assert_eq!(p.up(0, 1100), Some((Release::Tap, 100)));
        assert!(!p.holding());
        assert!(p.down(1, 2000));
        assert_eq!(p.up(1, 2000 + TAP_MS), Some((Release::Send, TAP_MS)));
        assert_eq!(p.up(1, 3000), None);
    }

    #[test]
    fn a_tap_hushes_the_voice_first_then_stops_the_work() {
        assert_eq!(tap_does(true, true), TapDoes::Hush);
        assert_eq!(tap_does(true, false), TapDoes::Hush);
        assert_eq!(tap_does(false, true), TapDoes::Stop);
        assert_eq!(tap_does(false, false), TapDoes::Nothing);
    }

    #[test]
    fn the_first_start_picks_key_one_then_offers_key_two() {
        // Only a key the human chose counts; the defaults never did.
        assert!(!chosen_before(false, None, None));
        assert!(!chosen_before(false, Some(""), Some("")));
        assert!(chosen_before(false, Some("F13"), None));
        assert!(chosen_before(true, None, None));
        assert!(must_pick(Mode::PushToTalk, false));
        assert!(!must_pick(Mode::OpenMic, false));
        assert!(!must_pick(Mode::PushToTalk, true));

        let m5 = Combo::single(TalkKey::Mouse(Button::Forward));
        let f13 = Combo::single(TalkKey::Key(0x7C));
        let p = Pick::start();
        assert_eq!(p.slot(), Some(0));
        // Esc before key 1 is later, with nothing chosen.
        assert_eq!(p.skipped(), Pick::Later);
        assert!(!Pick::Later.taken());
        assert_eq!(Pick::Later.keys([None, None]), [None, None]);
        // A typing key is refused, said why, and listened past.
        let p = p.pressed(Combo::single(TalkKey::Key(0x41)), None);
        assert_eq!(
            p,
            Pick::First {
                refused: Some("That key types")
            }
        );
        // Held, it shows as it grows, and is for the same step.
        let held = p.holding(m5);
        assert_eq!(held.slot(), Some(0));
        assert_eq!(held.line(), "Mouse 5");
        let p = held.pressed(m5, None);
        assert_eq!(p.slot(), Some(1));
        assert_eq!(p.line(), "Hold Mouse 5 to talk");
        assert_eq!(p.keys([None, None]), [Some(m5), None]);
        // Key 2 may not be key 1 again.
        assert_eq!(p.pressed(m5, None).line(), "That is key 1 already");
        let done = p.holding(f13).pressed(f13, None);
        assert_eq!(
            done,
            Pick::Done {
                first: m5,
                second: Some(f13)
            }
        );
        assert_eq!(done.keys([None, None]), [Some(m5), Some(f13)]);
        assert_eq!(done.line(), "F13 talks too");
        // Skipped, key 2 keeps what it had, unless that is key 1 now.
        let skipped = p.skipped();
        assert_eq!(skipped.slot(), None);
        assert_eq!(skipped.keys([None, Some(f13)]), [Some(m5), Some(f13)]);
        assert_eq!(skipped.keys([None, Some(m5)]), [Some(m5), None]);
        for p in [
            Pick::start(),
            Pick::Later,
            p,
            done,
            Pick::First {
                refused: Some("Shortcuts need that key"),
            },
        ] {
            assert!(
                p.line().chars().count() <= crate::cube::LINE_CHARS,
                "{}",
                p.line()
            );
        }
        let long = Pick::start().pressed(Combo::single(TalkKey::Mouse(Button::Middle)), None);
        // "Hold Middle mouse to talk" would not fit the line: the name does.
        assert_eq!(long.line(), "Middle mouse");
    }

    #[test]
    fn combos_name_parse_and_pack_in_one_form() {
        let cs = Combo {
            mods: CTRL | SHIFT,
            key: None,
        };
        let c_m5 = Combo {
            mods: CTRL,
            key: Some(TalkKey::Mouse(Button::Forward)),
        };
        for c in [
            cs,
            c_m5,
            Combo::single(TalkKey::Key(0xA3)),
            Combo {
                mods: ALT | SHIFT,
                key: Some(TalkKey::Key(0x7C)),
            },
        ] {
            assert_eq!(Combo::parse(&c.name()), Some(c), "{}", c.name());
            assert_eq!(Combo::unpack(Combo::pack(Some(c))), Some(c));
        }
        assert_eq!(cs.name(), "Ctrl + Shift");
        assert_eq!(c_m5.name(), "Ctrl + Mouse 5");
        assert_eq!(Combo::parse("shift+ctrl"), Some(cs));
        // A lone modifier is its sided key, never one bit alone.
        assert_eq!(Combo::parse("Ctrl + Right Shift"), None);
        assert_eq!(Combo::parse("Ctrl + A + B"), None);
        assert_eq!(Combo::unpack(Combo::pack(None)), None);
    }

    #[test]
    fn combos_that_type_are_shortcuts_or_hold_the_chord_are_refused() {
        let chord = Combo {
            mods: CTRL | SHIFT,
            key: Some(TalkKey::Key(0x20)),
        };
        let k = |mods, vk| Combo {
            mods,
            key: Some(TalkKey::Key(vk)),
        };
        assert_eq!(
            Combo {
                mods: CTRL | SHIFT,
                key: None
            }
            .refused(Some(chord)),
            None
        );
        assert_eq!(chord.refused(Some(chord)), Some(OWN_CHORD));
        assert_eq!(
            k(CTRL | SHIFT | ALT, 0x20).refused(Some(chord)),
            Some(OWN_CHORD)
        );
        assert_eq!(k(SHIFT, 0x41).refused(None), Some(TYPES));
        assert_eq!(k(CTRL, 0x43).refused(None), Some(SHORTCUT));
        assert_eq!(k(CTRL, 0x56).refused(None), Some(SHORTCUT));
        assert_eq!(k(ALT, 0x09).refused(None), Some(SHORTCUT));
        assert!(k(CTRL, 0x1B).refused(None).is_some());
        assert!(k(CTRL, 0x5B).refused(None).is_some());
        // A lone left modifier fires on every shortcut; a right one is fine.
        assert!(Combo::single(TalkKey::Key(0xA2)).refused(None).is_some());
        assert_eq!(Combo::single(TalkKey::Key(0xA3)).refused(None), None);
        assert_eq!(k(CTRL, 0x7C).refused(None), None);
        assert_eq!(k(ALT, 0x51).refused(None), None);
    }

    #[test]
    fn a_combo_talks_while_whole_and_swallows_only_its_key() {
        let c_m5 = Combo {
            mods: CTRL,
            key: Some(TalkKey::Mouse(Button::Forward)),
        };
        let cs = Combo {
            mods: CTRL | SHIFT,
            key: None,
        };
        let m5 = Input::Button(Button::Forward);
        let mut m = Matcher::default();
        // Mouse 5 alone is the browser's, not swallowed.
        assert_eq!(m.event([Some(c_m5), None], m5, true, 0), (false, None));
        assert_eq!(m.event([Some(c_m5), None], m5, false, 0), (false, None));
        // Ctrl held, Mouse 5 talks and is swallowed; Ctrl up ends it but
        // passes, and the button's later up is still swallowed.
        assert_eq!(
            m.event([Some(c_m5), None], Input::Key(0xA2), true, 0),
            (false, None)
        );
        assert_eq!(
            m.event([Some(c_m5), None], m5, true, CTRL),
            (true, Some(Act::Down(0)))
        );
        assert_eq!(
            m.event([Some(c_m5), None], Input::Key(0xA2), false, CTRL),
            (false, Some(Act::Up(0)))
        );
        assert_eq!(m.event([Some(c_m5), None], m5, false, 0), (true, None));
        // Ctrl + Shift: down as the second goes down, nothing swallowed.
        let both = [None, Some(cs)];
        assert_eq!(m.event(both, Input::Key(0xA2), true, 0), (false, None));
        assert_eq!(
            m.event(both, Input::Key(0xA0), true, CTRL),
            (false, Some(Act::Down(1)))
        );
        assert_eq!(
            m.event(both, Input::Key(0xA0), false, CTRL | SHIFT),
            (false, Some(Act::Up(1)))
        );
        // Ctrl + Shift, then T: a shortcut, cancelled, T passes.
        assert_eq!(
            m.event(both, Input::Key(0xA0), true, CTRL),
            (false, Some(Act::Down(1)))
        );
        assert_eq!(
            m.event(both, Input::Key(0x54), true, CTRL | SHIFT),
            (false, Some(Act::Cancel(1)))
        );
        assert_eq!(
            m.event(both, Input::Key(0xA0), false, CTRL | SHIFT),
            (false, None)
        );
        // Right Ctrl alone talks and is never swallowed.
        let rc = [Some(Combo::single(TalkKey::Key(0xA3))), None];
        let mut m = Matcher::default();
        assert_eq!(
            m.event(rc, Input::Key(0xA3), true, 0),
            (false, Some(Act::Down(0)))
        );
        assert_eq!(m.event(rc, Input::Key(0xA3), true, CTRL), (false, None));
        assert_eq!(
            m.event(rc, Input::Key(0xA3), false, CTRL),
            (false, Some(Act::Up(0)))
        );
    }

    #[test]
    fn a_combo_of_modifiers_shows_only_after_its_grace() {
        let cs = Combo {
            mods: CTRL | SHIFT,
            key: None,
        };
        // A key joining within the grace (the chord's Space): dropped,
        // nothing was shown.
        let mut s = Start::of(cs, 1000);
        assert!(!s.shown());
        assert!(!s.tick(1000 + GRACE_MS - 1));
        assert_eq!(s.left(1050), GRACE_MS - 50);
        assert!(s.silent_end());
        // Held past it: a talk like any other, shown once.
        assert!(s.tick(1000 + GRACE_MS));
        assert!(!s.tick(1000 + GRACE_MS + 50));
        assert!(!s.silent_end());
        // Let go before it: nothing either.
        let s = Start::of(Combo::single(TalkKey::Key(0xA3)), 0);
        assert!(s.silent_end());
        // A swallowed key shows at once.
        let s = Start::of(Combo::single(TalkKey::Mouse(Button::Forward)), 0);
        assert!(s.shown() && !s.silent_end());
    }

    #[test]
    fn a_combo_is_picked_as_its_first_part_is_let_go() {
        let mut b = Build::default();
        assert_eq!(
            b.event(Input::Key(0xA2), true),
            (false, Built::Growing(Combo::single(TalkKey::Key(0xA2))))
        );
        let cs = Combo {
            mods: CTRL | SHIFT,
            key: None,
        };
        assert_eq!(b.event(Input::Key(0xA0), true), (false, Built::Growing(cs)));
        // An up of something not held (the chord's Space) changes nothing.
        assert_eq!(b.event(Input::Key(0x20), false), (false, Built::Nothing));
        assert_eq!(b.event(Input::Key(0xA0), false), (false, Built::Took(cs)));
        assert_eq!(b, Build::default());
        // A key is swallowed, down and up.
        let c_f13 = Combo {
            mods: CTRL,
            key: Some(TalkKey::Key(0x7C)),
        };
        b.event(Input::Key(0xA3), true);
        assert_eq!(
            b.event(Input::Key(0x7C), true),
            (true, Built::Growing(c_f13))
        );
        assert_eq!(b.event(Input::Key(0x7C), false), (true, Built::Took(c_f13)));
        // Esc or Backspace alone keep or clear.
        assert_eq!(b.event(Input::Key(0x1B), true), (true, Built::Keep));
        assert_eq!(b.event(Input::Key(0x08), true), (true, Built::Clear));
    }

    #[test]
    fn push_to_talk_is_the_default_and_written_as_a_word() {
        assert_eq!(Mode::default(), Mode::PushToTalk);
        assert_eq!(
            serde_json::to_string(&Mode::OpenMic).unwrap(),
            "\"open_mic\""
        );
    }
}
