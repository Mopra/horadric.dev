//! The desktop face of Horadric. Windows only: nothing builds this crate
//! on another system, and the Linux node does without it.
//!
//! One frameless window per project cluster. Tiles are drawn
//! inside it with Direct2D and DirectWrite. There is no toolkit and no web
//! view: the window manager fight is the whole project, so nothing sits
//! between us and Win32.
//!
//! An expanded session is a second kind of window, a real terminal: the
//! agent runs in a ConPTY, `alacritty_terminal` keeps the grid, and the grid
//! is drawn with DirectWrite glyph runs. The sessions share one terminal,
//! the stage, which shows one project at a time with each of its sessions
//! as a pane in a grid. A click on a tile switches it to that project.
//!
//! One more window belongs to no project: the usage window, with the
//! account's Claude limits and the settings for sessions ([`usage`]), whose
//! lists drop down in a window of their own (`dropdown`).
//! Another stands in for the first project while none is open, so an empty
//! desktop says how to begin (`start`).
//!
//! A file clicked in a files tile is shown on the stage too, read only, as a
//! pane with no program behind it ([`viewer`], [`highlight`]).
//!
//! A project can also have plain terminals, a shell with no agent, for
//! whatever else the work needs. They are sessions with a tile and a pane
//! like the rest ([`shell`]).
//!
//! Each project has a quest log, `.horadric/quests.md`, shown in a quests
//! tile in its cluster. A click on an item starts a session on it, and the
//! app can work down the list by itself ([`board`], `horadric_core::tasks`).
//!
//! [`anim`], [`art`], [`board`], [`columns`], [`field`], [`files`], [`find`], [`layout`], [`theme`], [`palette`], [`paste`],
//! [`keys`], [`frame`], [`icon`], [`inbox`], [`joining`], [`loot`], [`motion`], [`particles`], [`paths`], [`viewer`],
//! [`highlight`], [`history`], [`hotkey`], [`screens`], [`shell`] and [`sky`] are pure and tested, and so is
//! the list logic in `recent`.
//! `update` is the updater's crypto through CNG, tested with keys made in
//! the tests.
//! The rest is verified on screen.

pub mod ancestry;
pub mod anim;
pub mod art;
pub mod board;
pub mod browse;
pub use browse::AGENT_PROMPT;
pub mod columns;
pub mod crashlog;
pub mod field;
pub mod files;
pub mod find;
pub mod folio_look;
pub mod forge_office;
pub mod frame;
pub mod glide;
pub mod highlight;
pub mod history;
pub mod hotkey;
pub mod icon;
pub mod inbox;
pub mod inventory;
// Joining a brother and where each stands, shared with the Linux node.
pub use horadric_core::joining;
pub mod keys;
pub mod layout;
pub mod links;
pub mod loot;
pub mod motion;
pub mod palette;
pub mod particles;
pub mod paste;
pub mod paths;
pub mod pick;
pub mod portal;
pub mod portal_key;
pub mod rain;
pub mod reflex_engine;
pub mod screens;
// How brothers share the lore, shared with the Linux node.
pub use horadric_memory::sharing;
pub mod shell;
pub mod sky;
pub mod sparks;
pub mod spectator;
pub mod turning;
pub use horadric_core::standing;
pub mod theme;
pub mod tilecube;
pub mod viewer;
pub mod viewport;

#[cfg(windows)]
mod accounts;
#[cfg(windows)]
mod acting;
#[cfg(windows)]
mod agents;
#[cfg(windows)]
pub mod app;
#[cfg(windows)]
mod appear;
#[cfg(windows)]
mod ask;
#[cfg(windows)]
mod asked;
#[cfg(windows)]
pub mod autostart;
#[cfg(windows)]
mod away;
#[cfg(windows)]
mod backdrop;
#[cfg(windows)]
mod browsers;
#[cfg(windows)]
mod caption;
#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod cloud_tiles;
#[cfg(windows)]
mod console;
#[cfg(windows)]
mod contextpanel;
#[cfg(windows)]
pub mod credential;
#[cfg(windows)]
mod dialog;
#[cfg(windows)]
mod dictate;
#[cfg(windows)]
pub mod discord;
#[cfg(windows)]
pub mod explorer;
#[cfg(windows)]
mod haiku;
#[cfg(windows)]
pub mod local_llm;
#[cfg(windows)]
mod titler;
#[cfg(windows)]
pub mod vault;
#[cfg(windows)]
pub mod voice;
#[cfg(windows)]
pub use dialog::error_alone;
/// The app's question window, for the elevated takeover helper, which
/// asks with no app around it.
#[cfg(windows)]
pub mod question {
    pub use crate::dialog::{ask_alone, Answer, Aside, Dialog, Tone};
}
/// For `horadric quest`, which writes the chronicle from a session's shell
/// under the same project key the app uses.
pub use {
    project::{folder_key, project_name},
    store::{chronicle, chronicle_all, spent},
};
#[cfg(windows)]
pub mod backup;
#[cfg(windows)]
mod brothers;
#[cfg(windows)]
mod dropdown;
#[cfg(windows)]
mod far_node;
#[cfg(windows)]
mod far_phone;
#[cfg(windows)]
mod forge;
#[cfg(windows)]
mod gaps;
#[cfg(windows)]
mod glows;
#[cfg(windows)]
mod glyphs;
#[cfg(windows)]
pub mod google;
#[cfg(windows)]
pub mod google_drive;
#[cfg(all(windows, test))]
mod link_interop;
// The memory's thread, shared with the Linux node.
#[cfg(windows)]
pub use horadric_memory::service as memory;
#[cfg(windows)]
pub mod companion;
#[cfg(windows)]
pub mod desk;
#[cfg(windows)]
mod favicon;
#[cfg(windows)]
mod finder;
#[cfg(windows)]
mod folio;
#[cfg(windows)]
mod folio_cli;
#[cfg(windows)]
mod folio_review;
#[cfg(windows)]
mod folio_rewind;
#[cfg(windows)]
mod folio_session;
#[cfg(windows)]
mod folio_slash;
#[cfg(windows)]
mod light;
#[cfg(windows)]
mod menu;
#[cfg(windows)]
mod mind;
#[cfg(windows)]
mod model_list;
#[cfg(windows)]
mod net;
#[cfg(windows)]
mod new_tab;
#[cfg(windows)]
pub(crate) mod orb;
#[cfg(windows)]
pub use orb::cube_shot::run as cube_shot;
/// The Hireling's stops, beside the ghost's input but reached by the
/// Hireling's session too, which lives outside the app module.
#[cfg(windows)]
#[path = "ghost/touch.rs"]
pub(crate) mod hireling_touch;
#[cfg(windows)]
mod pane;
#[cfg(windows)]
mod picker;
#[cfg(windows)]
mod portal_ask;
#[cfg(windows)]
pub mod portal_crypto;
#[cfg(windows)]
pub mod portal_link;
#[cfg(windows)]
pub mod portal_pair;
#[cfg(windows)]
pub mod portal_push;
#[cfg(windows)]
mod folders;
mod project;
#[cfg(windows)]
mod quick;
#[cfg(windows)]
mod questlog;
#[cfg(windows)]
mod quests;
#[cfg(windows)]
mod recent;
#[cfg(windows)]
mod remote_gate;
#[cfg(windows)]
mod render;
#[cfg(windows)]
mod retinue;
#[cfg(windows)]
pub mod sanctuary;
#[cfg(windows)]
mod screen_share;
#[cfg(windows)]
mod screencast;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod snapping;
#[cfg(windows)]
mod sound;
#[cfg(windows)]
mod start;
mod store;
#[cfg(windows)]
mod suggest;
#[cfg(windows)]
mod takeover_mode;
#[cfg(windows)]
pub(crate) mod talk_key;
#[cfg(windows)]
mod terminal;
#[cfg(windows)]
mod tip;
#[cfg(windows)]
mod toast;
#[cfg(windows)]
pub mod town;
#[cfg(windows)]
mod town_settings;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod unseen;
#[cfg(windows)]
pub mod update;
#[cfg(windows)]
mod usage;
#[cfg(windows)]
mod vsync;
#[cfg(windows)]
mod watch;
#[cfg(windows)]
mod web;
#[cfg(windows)]
mod web_window;
#[cfg(windows)]
mod window;
#[cfg(windows)]
pub mod workos;
#[cfg(windows)]
mod worktree;
