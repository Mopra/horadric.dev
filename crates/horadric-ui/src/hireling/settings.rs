//! The Hireling reading and changing Horadric's settings by name:
//! `hireling_settings` and `hireling_set`. The rows are the Settings
//! window's own ([`settings::lines`]), and a change goes through the
//! function a click on the row or a pick from its list calls, so a new
//! setting is covered the day it has a row. How each kind of row is set is
//! [`way`], which has no wildcard: a new kind has to say.
//!
//! A change runs outside the app's borrow ([`super::super::outside`]),
//! since a row may ask something, which [`acting`] answers from what the
//! call gave. A value kept as a secret is in no answer: the Secrets section
//! is told by names only ([`vault::kept_rows`]).

use horadric_core::hireling_act::{self as act, plain, Step};
use horadric_core::hireling_settings::{
    find_rows, on_off, pick_row, pick_value, spoken_chord, spoken_talk_key, Fit, Row,
};
use horadric_core::talk_key::{Combo, TalkKey};
use horadric_core::Setting;
use horadric_hooks::listener::Reply;
use serde_json::json;
use windows::Win32::Foundation::RECT;

use super::super::{offer_update, outside, settings_ask, with_app, App};
use crate::acting;
use crate::hotkey::{Action, Chord, Press};
use crate::settings::{self, Control, Field, Section, Values};
use crate::talk_key::{self, Captured};
use crate::town_settings::{self, Row as TownRow};
use crate::vault::settings::{self as vault, Row as VaultRow};
use crate::window::project_name;

/// Up to how many rows a look tells the choices of too.
const TELL_CHOICES: usize = 6;

const BUSY: &str = "Horadric is busy with a question in Settings. Answer or close it first.";

/// What `hireling_set` was asked. No Debug: a value may be a secret.
pub(super) struct Wanted {
    pub setting: String,
    pub value: String,
    pub answers: Vec<String>,
    pub project: String,
}

impl Drop for Wanted {
    fn drop(&mut self) {
        crate::field::zero(&mut self.value);
        self.answers.iter_mut().for_each(crate::field::zero);
    }
}

/// A row as the Hireling knows it.
struct Entry {
    section: Section,
    label: String,
    value: String,
    help: &'static str,
    what: What,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum What {
    Row(Field, Control),
    Keep(vault::Keep),
}

impl Entry {
    fn row(&self) -> Row<'_> {
        Row {
            section: self.section.label(),
            label: &self.label,
            also: match &self.what {
                What::Row(field, _) => also(*field),
                What::Keep(_) => "secret vault",
            },
        }
    }

    /// Whether it is one project's, and another has its own.
    fn of_project(&self) -> bool {
        matches!(self.section, Section::Projects | Section::Secrets)
            && !matches!(self.what, What::Row(Field::Project, _))
    }

    /// The same setting, whatever it stands at.
    fn is(&self, other: &Entry) -> bool {
        match (&self.what, &other.what) {
            (What::Row(a, _), What::Row(b, _)) => a == b && self.section == other.section,
            (What::Keep(a), What::Keep(b)) => a == b,
            _ => false,
        }
    }
}

/// How a row is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// A pick from its list.
    List,
    Switch(bool),
    Shortcut(Action),
    TalkKey(usize),
    /// Its click, and answers to what that asks.
    Press,
    /// Not set, and why.
    Says(&'static str),
}

/// How a row of `control` is set.
fn way(field: Field, control: Control) -> Way {
    match control {
        Control::List => Way::List,
        Control::Switch(on) => Way::Switch(on),
        Control::Button => match field {
            Field::Key(action) => Way::Shortcut(action),
            Field::HirelingTalkKey(slot) => Way::TalkKey(slot),
            Field::Vault(VaultRow::Summary) => {
                Way::Says("It counts what is kept. Name a secret, or add one, to change that.")
            }
            _ => Way::Press,
        },
        Control::Fixed => Way::Says("It only says how things stand now."),
        Control::Note | Control::Error => Way::Says("It is a line of text, not a setting."),
        // What the Secrets section draws. The Hireling is given what is
        // kept there by name instead ([`vault::kept_rows`]).
        Control::Fold(_)
        | Control::Item(_)
        | Control::Input { .. }
        | Control::Buttons
        | Control::Segments(_)
        | Control::Removable => Way::Says("It is a part of the form the Secrets are drawn in."),
    }
}

/// Words the human may use for a setting that its row does not show.
fn also(field: Field) -> &'static str {
    match field {
        Field::Default(Setting::Permissions) => "permission mode default new sessions bypass ask",
        Field::Default(Setting::Effort) => "default new sessions thinking",
        Field::Default(Setting::Model) => "default new sessions claude",
        Field::Default(Setting::Workflow) => "default new sessions workflows subagents",
        Field::TerminalSessions => "chat folio default",
        Field::LocalModels => "auto ollama gemma save tokens quests small jobs",
        Field::SwitchAccounts => "accounts automatic limit",
        Field::Theme => "colours colors look skin dark light",
        Field::Font => "typeface",
        Field::Screen => "monitor display",
        Field::Animations => "motion movement moving",
        Field::Autostart => "autostart startup boot sign in",
        Field::Explorer => "right click menu",
        Field::Notify => "notifications notification toasts",
        Field::Sounds => "sound effects",
        Field::Discord => "status presence",
        Field::Companion => "trail follow watch",
        Field::Microphone => "mic input",
        Field::DictationEngine => "speech recognition whisper parakeet",
        Field::DictationModel => "speech recognition whisper",
        Field::DictationWords => "word list vocabulary",
        Field::TidyDictation => "clean up",
        Field::HirelingTalkMode => "talk mode push to talk open mic microphone",
        Field::HirelingTalkKey(_) => "push to talk button",
        Field::Voice => "speak speech aloud answers",
        Field::VoiceEngine => "voice speech phonon windows",
        Field::VoiceName => "voice name speaker sound",
        Field::VoiceSpeed => "voice speech rate fast slow",
        Field::HirelingElevated => "admin elevated",
        Field::HirelingInstant => "glide fast clicks",
        Field::HirelingEdge => "band bar cube face",
        Field::HirelingPause => "pause patience",
        Field::Key(_) => "shortcut hotkey chord",
        Field::Recall => "memory other projects",
        Field::Horadrim => "horadrim sigils",
        Field::Ask => "runetome stone confirm",
        Field::Hidden => "hidden stones runetome bring back",
        Field::Project => "shown in settings",
        Field::Colour => "color accent",
        Field::WorkMode => "worktree worktrees branches trunk",
        Field::Hosts | Field::AddHost => "machine remote server",
        Field::Drive => "autopilot drive",
        Field::ShipsPublic => "release public warriv",
        Field::Forge => "forge open files",
        Field::BackupTo => "target place drive folder",
        Field::BackupAccount => "sign in out drive",
        Field::BackupPassphrase => "password",
        Field::Updates => "update check version",
        Field::Vault(VaultRow::Pick) => "logins",
        Field::Vault(VaultRow::Tool(..)) => "login",
        Field::Town(TownRow::Shown(_)) => "hide hidden",
        _ => "",
    }
}

/// Every setting there is, as `v` has it.
fn entries(v: &Values) -> Vec<Entry> {
    let mut out = Vec::new();
    for section in Section::ALL {
        if section == Section::Secrets {
            let key = v.project.as_ref().map_or("", |p| p.key.as_str());
            out.extend(
                (vault::kept_rows(key).into_iter()).map(|(keep, label, value)| Entry {
                    section,
                    label,
                    value,
                    help: "",
                    what: What::Keep(keep),
                }),
            );
            continue;
        }
        // Every town and identity has rows of the same names under its own.
        let mut whose = String::new();
        for l in settings::lines(section, v) {
            if matches!(
                l.field,
                Field::Town(TownRow::Heading(_)) | Field::Vault(VaultRow::Heading(_))
            ) {
                whose = format!("{}: ", l.value);
            } else if !l.label.is_empty() {
                out.push(Entry {
                    section,
                    label: format!("{whose}{}", l.label),
                    value: l.value,
                    help: l.help,
                    what: What::Row(l.field, l.control),
                });
            }
        }
    }
    out
}

/// What the list of `field` offers, as id and label.
fn choices(app: &App, field: Field) -> Vec<(String, String)> {
    let labels = app.settings_list(field).map_or(Vec::new(), |l| l.labels);
    let mut out: Vec<(String, String)> = labels.into_iter().map(|l| (l.clone(), l)).collect();
    if let Field::Default(setting) = field {
        // Default stands first, with no id.
        for (c, (id, _)) in out.iter_mut().skip(1).zip(setting.choices()) {
            c.0 = id.to_string();
        }
    }
    out
}

/// What a call may say for a switch: on, off, or the other way.
fn switched(on: bool, said: &str) -> Option<bool> {
    match plain(said).as_str() {
        "toggle" | "switch" | "flip" | "skift" => Some(!on),
        _ => on_off(said),
    }
}

fn is_default(said: &str) -> bool {
    matches!(
        plain(said).as_str(),
        "default" | "the default" | "reset" | "standard"
    )
}

/// The keys a talk key's slot is set to by `said`: Some(None) for none.
fn talk_key_said(slot: usize, said: &str) -> Option<Option<Combo>> {
    if matches!(
        plain(said).as_str(),
        "none" | "nothing" | "no key" | "clear" | "off" | "ingen"
    ) {
        return Some(None);
    }
    if is_default(said) {
        let dev = horadric_hooks::dev();
        return Some(Some(Combo::single(match slot {
            0 => TalkKey::default_mouse(dev),
            _ => TalkKey::default_key(dev),
        })));
    }
    (Combo::parse(said).or_else(|| Combo::parse(&spoken_talk_key(said)))).map(Some)
}

/// Whether `value` can be what `e` is set to.
fn fit(app: &App, e: &Entry, value: &str) -> Fit {
    let What::Row(field, control) = e.what else {
        return Fit::Any;
    };
    let yes = |on: bool| if on { Fit::Yes } else { Fit::No };
    if value.is_empty() {
        return Fit::Any;
    }
    match way(field, control) {
        Way::List => yes(pick_value(&choices(app, field), value).is_ok()),
        Way::Switch(on) => yes(switched(on, value).is_some()),
        Way::Shortcut(_) => yes(is_default(value) || Chord::parse(&spoken_chord(value)).is_some()),
        Way::TalkKey(slot) => yes(talk_key_said(slot, value).is_some()),
        Way::Press => Fit::Any,
        Way::Says(_) => Fit::No,
    }
}

/// What `e` can be set to, in words.
fn takes(app: &App, e: &Entry) -> String {
    let What::Row(field, control) = &e.what else {
        let What::Keep(keep) = &e.what else {
            return String::new();
        };
        return keep.takes().to_string();
    };
    match way(*field, *control) {
        Way::List => {
            let labels: Vec<String> = choices(app, *field).into_iter().map(|(_, l)| l).collect();
            labels.join(", ")
        }
        Way::Switch(_) => "on or off".into(),
        Way::Shortcut(_) => "a shortcut such as Ctrl+Alt+K, or default".into(),
        Way::TalkKey(_) => "a key, a mouse button or a combo, such as Mouse 5, or none".into(),
        Way::Press if matches!(field, Field::BackupPassphrase) => {
            "value: the passphrase, or clipboard to take it from there".into()
        }
        Way::Press if matches!(field, Field::BackupRestore) => {
            "value: the machine; answers: its passphrase, or clipboard".into()
        }
        Way::Press => "nothing, or what it asks for: the first in value, more in answers".into(),
        Way::Says(why) => why.into(),
    }
}

/// `e` and what it stands at, for an answer.
fn told(e: &Entry, project: Option<&str>) -> String {
    let place = match project.filter(|_| e.of_project()) {
        Some(p) => format!("{} of {p}", e.section.label()),
        None => e.section.label().to_string(),
    };
    match e.value.is_empty() {
        true => format!("{place} > {}", e.label),
        false => format!("{place} > {}: {}", e.label, e.value),
    }
}

impl App {
    /// The project whose settings a call means: the one named, else the
    /// one on the stage. None leaves the one Settings shows.
    fn hireling_settings_key(&self, project: &str) -> Result<Option<String>, String> {
        let (key, named) = match project.is_empty() {
            false => {
                let (name, _, key) = self.hireling_project(project)?;
                (Some(key), Some(name))
            }
            true => (self.stage.as_ref().map(|s| s.project()), None),
        };
        let here = key.filter(|k| self.settings_projects().iter().any(|(p, _)| p == k));
        match (here, named) {
            (None, Some(name)) => Err(format!(
                "Settings has no rows for {name}: it has them for projects opened in Horadric."
            )),
            (here, _) => Ok(here),
        }
    }

    /// `hireling_settings`: the sections, or the settings `find` names and
    /// what each stands at.
    pub(super) fn hireling_settings(
        &mut self,
        find: &str,
        project: &str,
    ) -> Result<String, String> {
        if find.is_empty() {
            let names: Vec<&str> = Section::ALL.iter().map(|s| s.label()).collect();
            return Ok(format!(
                "The sections of Settings: {}. Name one, or a setting, in find.",
                names.join(", ")
            ));
        }
        let key = self.hireling_settings_key(project)?;
        let shown = self.settings_project.clone();
        if key.is_some() {
            self.settings_project = key;
        }
        let answer = self.hireling_settings_found(find);
        self.settings_project = shown;
        answer
    }

    fn hireling_settings_found(&self, find: &str) -> Result<String, String> {
        let all = entries(&self.settings_values());
        let rows: Vec<Row> = all.iter().map(Entry::row).collect();
        let help: Vec<&str> = all.iter().map(|e| e.help).collect();
        let hits = find_rows(&rows, &help, find);
        if hits.is_empty() {
            return Err(format!("There is no setting like \"{find}\"."));
        }
        let project = self.settings_key().map(|k| project_name(&k));
        let lines: Vec<String> = (hits.iter().map(|&i| &all[i]))
            .map(|e| {
                let mut line = format!("- {}", told(e, project.as_deref()));
                if hits.len() <= TELL_CHOICES {
                    if !e.help.is_empty() {
                        line.push_str(&format!(". {}", e.help));
                    }
                    line.push_str(&format!(". Takes: {}", takes(self, e)));
                }
                line
            })
            .collect();
        Ok(lines.join("\n"))
    }

    /// `hireling_set`: one setting changed, by the name the human used.
    pub(super) fn hireling_set(&mut self, wanted: Wanted, reply: Reply) {
        outside(self.notify, move || {
            if reply.wanted() {
                set(wanted, reply);
            }
        });
    }

    /// Sets `action`'s shortcut, as pressing `press` in Settings does.
    fn hireling_shortcut(&mut self, action: Action, press: Press) -> Result<(), String> {
        self.listen_for_key(action);
        self.settings_press(press);
        let why = self.keys_note.take();
        if self.key_listening.is_some() {
            // Refused: Settings would wait for another try.
            self.settings_press(Press::Keep);
        }
        self.refresh_settings();
        why.map_or(Ok(()), Err)
    }

    /// Sets talk key `slot`, as holding it in Settings does.
    fn hireling_talk_key(&mut self, slot: usize, keys: Option<Combo>) -> Result<(), String> {
        talk_key::capture(None);
        self.talk_captured(slot, keys.map_or(Captured::Clear, Captured::Key));
        let why = talk_key::note().map(|(_, why)| why);
        talk_key::set_note(None);
        self.refresh_settings();
        why.map_or(Ok(()), |why| Err(format!("{why}.")))
    }
}

/// `f` on the app, from outside its borrow.
fn app<R>(f: impl FnOnce(&mut App) -> R) -> Result<R, String> {
    with_app(f).ok_or_else(|| "Horadric is busy, try again.".to_string())
}

/// Finds the setting and changes it, with the project's rows shown for as
/// long as it takes. Outside the app's borrow.
fn set(wanted: Wanted, reply: Reply) {
    let shown = with_app(|a| a.settings_project.clone()).flatten();
    let answer = change(&wanted, &reply);
    // The project the human looks at is theirs, but for a call that
    // changed which one that is.
    if !matches!(answer, Ok(Some((_, true)))) {
        with_app(|a| {
            a.settings_project = shown;
            a.refresh_settings();
        });
    }
    match answer {
        Ok(Some((text, _))) => reply.send(json!({ "text": text })),
        Ok(None) => {}
        Err(e) => reply.send(json!({ "error": e })),
    }
}

/// What came of it, and whether the project Settings shows was changed.
/// None when the reply was answered on the way.
fn change(w: &Wanted, reply: &Reply) -> Result<Option<(String, bool)>, String> {
    let (all, i) = app(|a| {
        let picked = a.settings_project.is_some();
        let key = a.hireling_settings_key(&w.project)?;
        let sure = picked || key.is_some();
        if key.is_some() {
            a.settings_project = key;
        }
        let all = entries(&a.settings_values());
        let rows: Vec<Row> = all.iter().map(Entry::row).collect();
        let i = pick_row(&rows, &w.setting, |i| fit(a, &all[i], &w.value))?;
        if !sure && all[i].of_project() {
            return Err("Say whose it is: project.".to_string());
        }
        Ok((all, i))
    })??;
    let e = &all[i];
    let of = app(|a| a.settings_key())?;
    let name = of.as_deref().map(project_name);
    let refused = |why: &str| {
        let takes = with_app(|a| takes(a, e)).unwrap_or_default();
        let lead = if why.is_empty() {
            String::new()
        } else {
            format!("{why} ")
        };
        format!("{lead}{}. It takes: {takes}.", told(e, name.as_deref()))
    };
    let mut said = String::new();
    match &e.what {
        What::Keep(keep) => {
            let given: Vec<String> = std::iter::once(w.value.clone())
                .chain(w.answers.iter().cloned())
                .collect();
            let mut given = given;
            let answer = vault::kept_set(of.as_deref().unwrap_or_default(), keep, &given);
            given.iter_mut().for_each(crate::field::zero);
            let place = name.unwrap_or_default();
            return Ok(Some((format!("{} In {place}.", answer?), false)));
        }
        What::Row(field, control) => match way(*field, *control) {
            Way::Says(why) => return Err(format!("{why} {}.", told(e, name.as_deref()))),
            Way::List if w.value.is_empty() => return Err(refused("Say the value.")),
            Way::List => {
                // Listed again right before the pick: some lists keep what
                // they last offered, and a pick is a place in it.
                let all = app(|a| choices(a, *field))?;
                let at = pick_value(&all, &w.value)
                    .map_err(|why| format!("{} takes no such value. {why}", e.label))?;
                // The pick has nobody to tell that it could not be saved.
                if let Field::Default(Setting::Model) | Field::LocalModels = field {
                    if let Some(why) = crate::local_llm::trouble() {
                        return Err(why);
                    }
                }
                app(|a| a.settings_picked(*field, Some(at)))?;
                match field {
                    Field::Default(Setting::Model) => {
                        said.push_str(" Running sessions keep the model they are on.");
                    }
                    Field::Default(Setting::Effort) => {
                        said.push_str(" Running sessions switch as each is free.");
                    }
                    _ => {}
                }
            }
            Way::Switch(on) => {
                let Some(want) = switched(on, &w.value) else {
                    return Err(refused(""));
                };
                if want == on {
                    said.push_str(" It was already.");
                } else {
                    press(*field, of.as_deref(), Vec::new())?;
                }
                let after = app(|a| entries(&a.settings_values()))?;
                let now = after.iter().find(|n| n.is(e)).map(|n| &n.what);
                if !matches!(now, Some(What::Row(_, Control::Switch(is))) if *is == want) {
                    return Err(refused("It did not change."));
                }
            }
            Way::Shortcut(action) => {
                let press = match is_default(&w.value) {
                    true => Press::Reset,
                    false => match Chord::parse(&spoken_chord(&w.value)) {
                        Some(chord) => Press::Set(chord),
                        None => return Err(refused("That is no shortcut.")),
                    },
                };
                app(|a| a.hireling_shortcut(action, press))?.map_err(|why| format!("{why}."))?;
            }
            Way::TalkKey(slot) => {
                let Some(keys) = talk_key_said(slot, &w.value) else {
                    return Err(refused("That is no talk key."));
                };
                app(|a| a.hireling_talk_key(slot, keys))??;
            }
            Way::Press => match button(*field, w, of.as_deref(), reply)? {
                Some(text) => said = text,
                None => return Ok(None),
            },
        },
    }
    let after = app(|a| entries(&a.settings_values()))?;
    let name = app(|a| a.settings_key())?.map(|k| project_name(&k));
    let now = match after.iter().find(|n| n.is(e)) {
        Some(n) => format!("{} now.", told(n, name.as_deref())),
        None => "Done.".to_string(),
    };
    let moved = matches!(e.what, What::Row(Field::Project, _));
    Ok(Some((format!("{now}{said}"), moved)))
}

/// The click of `field`, with what it asks answered from `answers`. Err
/// when it needs more, or says it failed.
fn press(field: Field, key: Option<&str>, answers: Vec<String>) -> Result<String, String> {
    let mut free = true;
    let script = acting::Script {
        answers,
        ..acting::Script::default()
    };
    let steps = acting::run(script, || match field {
        Field::Town(row) => free = town_settings::act_now(row),
        Field::Vault(row) => free = vault::act_now(key, row),
        _ => {
            with_app(|a| a.settings_click(field, RECT::default()));
            // Asked now and not from the message posted, which comes after
            // the script and then finds nothing to ask.
            if with_app(|a| a.settings_ask.is_some()).unwrap_or(false) {
                settings_ask();
            }
        }
    });
    if !free {
        return Err(BUSY.into());
    }
    if act::unfinished(&steps) {
        return Err(format!(
            "{} The first goes in value, the next in answers.",
            act::says(&steps)
        ));
    }
    // A failure is a dialog with nothing to choose.
    let failed =
        (steps.iter()).any(|s| matches!(s, Step::Pressed { others, .. } if others.is_empty()));
    match (failed, steps.is_empty()) {
        (true, _) => Err(act::says(&steps)),
        (false, true) => Ok(String::new()),
        (false, false) => Ok(format!(" {}", act::says(&steps))),
    }
}

/// A button pressed. What it said, None when the reply was answered here.
fn button(
    field: Field,
    w: &Wanted,
    key: Option<&str>,
    reply: &Reply,
) -> Result<Option<String>, String> {
    let mut answers: Vec<String> = Vec::new();
    if !w.value.is_empty() {
        answers.push(w.value.clone());
    }
    answers.extend(w.answers.iter().cloned());
    match field {
        // They ask nothing, so a value is for something they do not do:
        // "updates off" must not install one.
        Field::Updates | Field::DictationWords | Field::Hidden | Field::BackupNow
            if !goes(&w.value) =>
        {
            return Err(format!(
                "\"{}\" was not set and nothing was pressed: this row only does something when \
                 it is pressed with no value. {}.",
                w.value,
                match field {
                    Field::Updates => "It looks for an update, and installs one it found",
                    Field::DictationWords => "It opens dictation's word list in an editor",
                    Field::Hidden => "It brings the stones put away back",
                    _ => "It backs up now",
                }
            ));
        }
        Field::BackupRestore => return restore(answers, reply).map(|()| None),
        Field::BackupNow => {
            if let Some(why) = app(|a| a.backup_missing())? {
                return Err(why.into());
            }
        }
        Field::BackupAccount => {
            let inside = crate::google::account().is_some();
            let said = plain(&w.value);
            let want = match said.split(' ').any(|x| x == "out") {
                true => Some(false),
                false if said.split(' ').any(|x| x == "in") => Some(true),
                false => on_off(&w.value),
            };
            if want == Some(inside) {
                return Ok(Some(" It was already.".into()));
            }
            press(field, key, Vec::new())?;
            return Ok(Some(match inside {
                true => String::new(),
                false => " Google asks for the sign in, in the browser.".into(),
            }));
        }
        // It is typed twice, against a slip of the fingers.
        Field::BackupPassphrase => answers.extend(answers.first().cloned()),
        Field::Updates => {
            if let Some(m) = app(|a| a.update.clone())? {
                // The update starts Horadric again, and with it this turn.
                reply.send(json!({ "text": format!(
                    "Updating to Horadric {}. It starts again by itself and the sessions go on.",
                    m.version
                ) }));
                acting::run(acting::Script::default(), || offer_update(&m));
                return Ok(None);
            }
            press(field, key, answers)?;
            return Ok(Some(
                " Ask hireling_settings in a few seconds what it found.".into(),
            ));
        }
        _ => {}
    }
    press(field, key, answers).map(Some)
}

/// Whether `value`, said to a button that takes none, only says to press.
fn goes(value: &str) -> bool {
    matches!(
        plain(value).as_str(),
        "" | "press"
            | "now"
            | "go"
            | "yes"
            | "ja"
            | "run"
            | "run it"
            | "do it"
            | "check"
            | "check now"
            | "update"
            | "update now"
            | "install"
            | "install it"
            | "open"
            | "bring back"
            | "back up"
            | "back up now"
            | "backup now"
    )
}

/// Puts a backup back, on a thread: which machine's, and its passphrase
/// when it is not this PC's, come from `answers`. In place of the click,
/// whose questions come long after it.
fn restore(answers: Vec<String>, reply: &Reply) -> Result<(), String> {
    use crate::backup::run::{self, Done};
    let mut answers = answers.into_iter();
    let machine = answers.next().unwrap_or_default();
    let passphrase = answers
        .next()
        .map(|p| crate::acting::secret(&p))
        .transpose()?;
    let reply = reply.clone();
    super::cli::answer_in_time(&reply, "Still restoring. Horadric says when it is ready.");
    app(|a| {
        a.backup_start("Restoring\u{2026}", move |state, cfg| {
            let staged = run::machines(&cfg)
                .and_then(|all| one_machine(&all, &machine))
                .and_then(|m| {
                    let done = run::stage_restore(state, &cfg, &m, passphrase.as_deref())?;
                    Ok((m, done))
                });
            match staged {
                Ok((m, done)) => {
                    reply.send(json!({ "text": format!(
                        "{m}'s backup is ready to go in when Horadric is quit from the tray and \
                         started again. What it replaces is kept."
                    ) }));
                    Done::Restored(m, Ok(done))
                }
                Err(e) => {
                    let more = match e == crate::backup::WRONG_PASSPHRASE {
                        true => " Give the machine in value and its passphrase in answers.",
                        false => "",
                    };
                    reply.send(json!({ "error": format!("Nothing was restored: {e}.{more}") }));
                    Done::Machines(Err(e))
                }
            }
        })
    })
}

/// The machine `said` names, or with none said this PC or the only one.
fn one_machine(all: &[String], said: &str) -> Result<String, String> {
    let here = crate::backup::config::machine();
    let said = said.trim();
    let hit = match (said, all) {
        ("", [only]) => Some(only),
        ("", _) => all.iter().find(|m| **m == here),
        _ => all.iter().find(|m| m.eq_ignore_ascii_case(said)),
    };
    hit.cloned().ok_or_else(|| match all.is_empty() {
        true => "there is no backup there".to_string(),
        false => format!("say whose in value, one of {}", all.join(", ")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::tests::values;

    /// Rows that can not be set, and why that is right. A new row that is
    /// none of these and has no way to be set fails here.
    const ONLY_SAY: &[&str] = &[
        "SSH hosts",       // Add an SSH host adds one; config.json holds them.
        "Lexicon",         // A count.
        "Saved this week", // A count.
        "Stones put away", // Until one is put away.
        "Version",
        "Last backup",
        "And ships public", // Until Warriv drives.
        "Secrets",          // A count; each is set by its name.
        "Vault",            // A linked machine's.
        "Secrets file",     // Why it will not open.
    ];

    fn sample() -> Values {
        let mut v = values();
        v.backup.to = crate::backup::config::To::Folder;
        v.towns = vec![
            town_settings::View::default(),
            town_settings::View::default(),
        ];
        v.towns[0].saved.name = "Work".into();
        v.towns[1].saved.name = "Home".into();
        if let Some(p) = v.project.as_mut() {
            p.key = "c:/dev/site".into();
        }
        v
    }

    #[test]
    fn a_button_with_no_value_is_not_pressed_by_one() {
        for off in ["off", "never", "weekly", "no"] {
            assert!(!goes(off), "{off}");
        }
        assert!(goes("") && goes("Check now"));
    }

    #[test]
    fn every_row_of_every_section_is_set_or_said_why_not() {
        for e in entries(&sample()) {
            let What::Row(field, control) = e.what else {
                continue;
            };
            if let Way::Says(why) = way(field, control) {
                assert!(!why.is_empty());
                assert!(ONLY_SAY.contains(&e.label.as_str()), "{}: {why}", e.label);
            }
        }
        // The parts the Secrets section is drawn in are set by name.
        for control in [
            Control::Fold(true),
            Control::Item(false),
            Control::Input {
                secret: true,
                shown: false,
            },
            Control::Buttons,
            Control::Segments(0),
            Control::Removable,
            Control::Note,
            Control::Error,
        ] {
            assert!(matches!(way(Field::Theme, control), Way::Says(_)));
        }
    }

    fn found(said: &str) -> Result<String, String> {
        let all = entries(&sample());
        let rows: Vec<Row> = all.iter().map(Entry::row).collect();
        pick_row(&rows, said, |_| Fit::Yes).map(|i| told(&all[i], None))
    }

    #[test]
    fn a_setting_is_found_by_the_words_the_human_uses() {
        for (said, row) in [
            ("default model", "Sessions > Model"),
            ("default effort", "Sessions > Effort"),
            ("permission mode", "Sessions > Permissions"),
            ("theme", "Appearance > Theme"),
            ("notifications", "General > Notify when a session waits"),
            ("voice", "Hireling > Voice"),
            ("talk mode", "Hireling > Talk with"),
            ("push to talk key 1", "Hireling > Talk key 1"),
            ("start with windows", "General > Start with Windows"),
            ("autostart", "General > Start with Windows"),
            ("the Hireling's voice speed", "Hireling > Speed"),
            ("dictation language", "Dictation > Language"),
            ("mute the hireling shortcut", "Keys > Mute the Hireling"),
            (
                "silence the hireling shortcut",
                "Keys > Silence the Hireling",
            ),
            ("project colour", "Projects > Colour"),
            ("backup passphrase", "Backup > Passphrase"),
            ("show Work tile", "Towns > Work: Show its tile"),
        ] {
            let got = found(said).unwrap_or_else(|e| e);
            assert!(got.starts_with(row), "{said}: {got}");
        }
    }

    #[test]
    fn a_switch_and_a_talk_key_are_read_as_said() {
        assert_eq!(switched(true, "toggle"), Some(false));
        assert_eq!(switched(true, "sl\u{e5} til"), Some(true));
        assert_eq!(switched(true, "maybe"), None);
        assert_eq!(talk_key_said(0, "none"), Some(None));
        let mouse = Combo::parse("Mouse 5");
        assert!(mouse.is_some());
        assert_eq!(talk_key_said(0, "mouse button five"), Some(mouse));
        assert_eq!(talk_key_said(0, "coffee"), None);
    }

    #[test]
    fn a_backup_to_restore_is_named_or_the_only_one() {
        let all = ["desk-one".to_string(), "desk-two".to_string()];
        assert_eq!(one_machine(&all[..1], ""), Ok("desk-one".into()));
        assert_eq!(one_machine(&all, "Desk-Two"), Ok("desk-two".into()));
        assert!(one_machine(&all, "")
            .unwrap_err()
            .contains("desk-one, desk-two"));
        assert!(one_machine(&[], "").is_err());
    }
}
