//! Direct2D and DirectWrite drawing for a cluster window and the usage
//! window.
//!
//! [`Gpu`] holds the process wide factories and text formats. [`Target`] is
//! one window's render target and brushes. Drawing happens in DIPs; Direct2D
//! applies the DPI.
//!
//! A cluster is a faceplate on a piece of hardware: matte metal lit from
//! above, sessions as keys standing up off it, each with a lamp, and a
//! screen sunk into it for the files. Shadows and shade are the GPU's
//! shadow effect, baked once per shape (`shade.rs`); light is drawn sharp
//! and bloomed (`shine.rs`, `crate::light`). A session's lamp says what
//! it does: a working one has light running up and down it, a waiting one
//! breathes and backlights its whole key, an ended one is dark and its key
//! latched down.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::mem::ManuallyDrop;
use std::time::{Duration, SystemTime};

use horadric_core::diff::Diff;
use horadric_core::rarity::Rarity;
use horadric_core::usage::format_until;
use horadric_core::{format_age, Limit, Phase, Session, Usage};
use windows::core::{w, Interface, Result, BOOL, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_END_CLOSED, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1BitmapRenderTarget, ID2D1Factory, ID2D1Geometry,
    ID2D1GradientStopCollection, ID2D1HwndRenderTarget, ID2D1LinearGradientBrush,
    ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_ALIASED,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND,
    D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE, D2D1_DASH_STYLE_CUSTOM,
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LAYER_OPTIONS_NONE, D2D1_LAYER_PARAMETERS,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_LINE_JOIN_ROUND,
    D2D1_OPACITY_MASK_CONTENT_GRAPHICS, D2D1_PRESENT_OPTIONS_IMMEDIATELY,
    D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteRenderingParams,
    IDWriteTextFormat, IDWriteTextLayout, IDWriteTextLayout1, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_TRIMMING_GRANULARITY_NONE, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::{Matrix3x2, Vector2};

use crate::anim::{Look, Stance};
use crate::board::{Ink, RowState};
use crate::files::{Row, Tree};
use crate::layout::{
    self, AskLayout, Button, CaptionHit, CaptionLayout, CatchupLayout, CatchupRow, ClusterLayout,
    DialogHit, DialogLayout, DropdownLayout, FilesLayout, FinderLayout, Hit, MenuLayout, Metrics,
    Rect, SettingRow, SettingsHit, SettingsLayout, StartHit, StartLayout, SuggestLayout,
    TasksLayout, ToastLayout, TomeLayout, UsageHit, UsageLayout, FINDER_ROW_H, KNOB_R,
};
use crate::motion;
use crate::portal_key::Look as PortalLook;
use crate::settings::Control;
use crate::theme::{self, Color};

mod keycube;
pub(crate) use keycube::{little_stone, Mini};
mod shade;
pub(crate) use shade::Shading;
mod shine;
mod stone;
pub(crate) use stone::{StoneLook, StoneState};

mod questlog;
pub(crate) use questlog::{DetailList, QuestDetail, QuestLogScene, QuestRowLook, WakeLook};

mod context;
pub(crate) use context::ContextScene;

const FONT: PCWSTR = w!("Segoe UI Variable Text");
/// For the project's name: the optical size cut for larger text.
const FONT_DISPLAY: PCWSTR = w!("Segoe UI Variable Display");
/// Windows 11's icon font, and the one Windows 10 has in its place.
const ICON_FONTS: [PCWSTR; 2] = [w!("Segoe Fluent Icons"), w!("Segoe MDL2 Assets")];
/// DirectWrite's enhanced contrast. The usual system value is 0.5 to 1.
const TEXT_CONTRAST: f32 = 2.0;

use crate::layout::TILE_TEXT_X;
/// A window's name from the left of its header, in line with the text in
/// the boxes below it.
const NAME_INSET: f32 = INNER_PAD;

/// Room the town's mark takes before its name, in DIPs.
const TOWN_MARK: f32 = 20.0;
/// Between the edge of a key, screen or section and the text in it.
const INNER_PAD: f32 = 14.0;
/// The room a background session's mark takes after a catch-up line.
const MARK_W: f32 = 18.0;
/// The activity trace at the bottom right of a tile.
pub const TRACE_BARS: usize = 20;
const TRACE_BAR_W: f32 = 1.6;
const TRACE_GAP: f32 = 0.8;
const TRACE_H: f32 = 11.0;
/// How far a finished turn's key jumps, in DIPs.
const LAND_RISE: f32 = 3.0;
/// How tall a finished turn's loot beam grows above its key, in DIPs.
const BEAM_H: f32 = 120.0;
/// How far a tile whose session has gone sinks as it fades, in DIPs.
const LEAVE_SINK: f32 = 8.0;
/// One slow breath of a busy project's wash.
const BUSY_BREATH: Duration = Duration::from_millis(4000);
/// One slow breath of the quests tile's edge while Warriv works.
const WARRIV_BREATH: Duration = Duration::from_millis(3200);
/// A glint's run along a nearly full context meter.
const SHIMMER: Duration = Duration::from_millis(2600);
/// More subagents than this still draw this many sparks.
const MAX_SPARKS: usize = 5;
/// A hireling's rune going once round the lamp: slower than a spark, so
/// its strokes can be read.
const HIRELING_ORBIT: Duration = Duration::from_millis(4800);
/// A working hireling cutting its rune and holding it, over and over.
const RUNE_CARVE: Duration = Duration::from_millis(1800);
/// How long a finished hireling's rune takes to settle into the lamp, in
/// seconds.
const RUNE_SETTLE: f32 = 2.0;
const RUNE_STROKE: f32 = 1.1;

/// The Folio's button, a chat bubble.
const FOLIO_ICON: char = '\u{E8F2}';
/// The globe on the bottom row's browser button.
const WEB_ICON: char = '\u{E774}';
/// A page on the bottom row's Forge button, for the files made there.
const FORGE_ICON: char = '\u{E8A5}';

/// Process wide Direct2D and DirectWrite objects.
pub struct Gpu {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    pub title: IDWriteTextFormat,
    pub body: IDWriteTextFormat,
    pub small: IDWriteTextFormat,
    pub small_right: IDWriteTextFormat,
    /// A menu's default line, the one a left click would do.
    pub small_bold: IDWriteTextFormat,
    /// A button's label, centred on it.
    pub small_centre: IDWriteTextFormat,
    /// The project's name at the top of its cluster.
    pub display: IDWriteTextFormat,
    /// A session's name on its tile.
    pub name: IDWriteTextFormat,
    /// The counts in a cluster's header.
    pub chip: IDWriteTextFormat,
    /// Icons, centred in the rect they are drawn in.
    pub icon: IDWriteTextFormat,
    pub icon_small: IDWriteTextFormat,
    /// The initial on a browser tab's badge, centred on it.
    pub badge: IDWriteTextFormat,
    pub text_params: IDWriteRenderingParams,
}

impl Gpu {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let normal = DWRITE_FONT_WEIGHT_NORMAL;
            let semi = DWRITE_FONT_WEIGHT_SEMI_BOLD;
            let title = format(&dw, FONT, 14.0, semi, false)?;
            let body = format(&dw, FONT, 14.0, normal, false)?;
            let small = format(&dw, FONT, 12.5, normal, false)?;
            let small_right = format(&dw, FONT, 12.5, normal, true)?;
            let small_bold = format(&dw, FONT, 12.5, DWRITE_FONT_WEIGHT_BOLD, false)?;
            let small_centre = format(&dw, FONT, 12.5, semi, false)?;
            small_centre.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let display = format(&dw, FONT_DISPLAY, 15.5, semi, false)?;
            let name = format(&dw, FONT, 13.5, semi, false)?;
            let chip = format(&dw, FONT, 11.5, semi, false)?;
            let icons = icon_family(&dw)?;
            let icon = format(&dw, icons, 14.0, normal, false)?;
            icon.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let icon_small = format(&dw, icons, 11.0, normal, false)?;
            icon_small.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let badge = format(&dw, FONT, 9.5, DWRITE_FONT_WEIGHT_BOLD, false)?;
            badge.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            // The system's text contrast is tuned for dark text on white.
            // Light strokes on a near black background come out thin with
            // it, so raise it and keep the rest of the user's tuning.
            let system = dw.CreateRenderingParams()?;
            let text_params = dw.CreateCustomRenderingParams(
                system.GetGamma(),
                system.GetEnhancedContrast().max(TEXT_CONTRAST),
                system.GetClearTypeLevel(),
                system.GetPixelGeometry(),
                system.GetRenderingMode(),
            )?;
            Ok(Gpu {
                text_params,
                d2d,
                dw,
                title,
                body,
                small,
                small_right,
                small_bold,
                small_centre,
                display,
                name,
                chip,
                icon,
                icon_small,
                badge,
            })
        }
    }
}

/// The first icon font this Windows has.
unsafe fn icon_family(dw: &IDWriteFactory) -> Result<PCWSTR> {
    let mut collection: Option<IDWriteFontCollection> = None;
    dw.GetSystemFontCollection(&mut collection, false)?;
    let Some(collection) = collection else {
        return Ok(ICON_FONTS[0]);
    };
    for name in ICON_FONTS {
        let (mut index, mut exists) = (0u32, BOOL(0));
        collection.FindFamilyName(name, &mut index, &mut exists)?;
        if exists.as_bool() {
            return Ok(name);
        }
    }
    Ok(ICON_FONTS[0])
}

/// One line, vertically centred, trimmed with an ellipsis, no wrapping.
unsafe fn format(
    dw: &IDWriteFactory,
    family: PCWSTR,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    right: bool,
) -> Result<IDWriteTextFormat> {
    let f = dw.CreateTextFormat(
        family,
        None,
        weight,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        w!("en-us"),
    )?;
    f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    if right {
        f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
    }
    let trimming = DWRITE_TRIMMING {
        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
        delimiter: 0,
        delimiterCount: 0,
    };
    let sign = dw.CreateEllipsisTrimmingSign(&f)?;
    f.SetTrimming(&trimming, &sign)?;
    Ok(f)
}

/// Everything one frame of a cluster needs.
pub struct Scene<'a> {
    pub layout: &'a ClusterLayout,
    pub name: &'a str,
    /// The cluster is Tristram's, drawn with the town's mark so it never
    /// reads as one more repository.
    pub town: bool,
    /// The brother the project lives on, for a cluster of another PC's,
    /// by key and name: its mark goes on the frame, so a remote tile is
    /// never taken for a local one.
    pub brother: Option<(&'a str, &'a str)>,
    pub collapsed: bool,
    pub sessions: &'a [&'a Session],
    /// The row for a bot's earlier rounds, where the layout has one.
    pub rounds: Option<horadric_core::rounds::Row>,
    /// The browser's tabs, a tile each below the sessions'. Only the
    /// town's cluster has any.
    pub pages: &'a [crate::web::TabTile],
    /// The tab whose pane on the stage has the keyboard.
    pub page_selected: Option<usize>,
    /// Whose pane is parked off the stage, in the same order.
    pub parked: &'a [bool],
    /// How each tile draws this frame, in the same order.
    pub looks: &'a [Look],
    /// Tiles whose sessions have gone: where each was, what it showed,
    /// and how far through leaving it is.
    pub ghosts: &'a [(Rect, Session, f32)],
    /// Lights flying from a task's row to the new tile that took it: from,
    /// to, and how far along.
    pub flights: &'a [Flight],
    /// The tile being carried to a new place, drawn over the others.
    pub held: Option<usize>,
    /// This project is the one the stage shows.
    pub on_stage: bool,
    /// The tile whose pane on the stage has the keyboard.
    pub selected: Option<usize>,
    /// The project's colour.
    pub accent: Color,
    pub now: SystemTime,
    pub files: Option<FilesScene<'a>>,
    pub tasks: Option<TasksScene>,
    pub tome: Option<TomeScene<'a>>,
    /// The quests, the Runetome and the files are hidden, so the divider's
    /// chevron points down to bring them back.
    pub lower_hidden: bool,
    /// While they are hidden, a quest waits on the human: the divider
    /// carries the quest giver's mark beside its chevron.
    pub quests_call: bool,
    /// What the cursor is over and what the left button is held on, for
    /// the buttons to light up.
    pub hot: Hit,
    pub pressed: Option<Hit>,
    /// How lit each button is, fading with the cursor.
    pub glow: &'a crate::anim::Glow,
    /// Windows' animation setting. Off, the light holds still.
    pub ambient: bool,
    /// Something other than the light changed since the last frame, so the
    /// kept layer has to be drawn again.
    pub rebuild: bool,
}

impl Scene<'_> {
    /// Whether the `i`th tile's lamp flashes this frame, showing `s`.
    fn beckons(&self, i: usize, s: &Session) -> bool {
        let parked = self.parked.get(i).copied().unwrap_or(false);
        self.ambient && crate::anim::beckons(&s.phase, s.unread(), parked)
    }

    fn button(&self, which: Hit) -> Button {
        layout::button(which, self.hot, self.pressed)
    }

    /// How a bay button draws this frame. Windows' animation setting off,
    /// it is lit or not, as the cursor says, and holds still.
    fn bay(&self, which: Hit) -> Bay {
        let (rise, dust) = match self.button(which) {
            Button::Pressed => (0.0, None),
            Button::Hover if !self.ambient => (1.0, None),
            _ if !self.ambient => (0.0, None),
            _ => (
                crate::anim::heft(self.glow.of(which), self.glow.rising(which)),
                self.glow.dust(which),
            ),
        };
        Bay { rise, dust }
    }
}

/// A bay button's moment: how high its key stands (1 at rest under the
/// cursor, a touch more as it carries past), and how far the dust it shook
/// loose has fallen.
#[derive(Clone, Copy)]
struct Bay {
    rise: f32,
    dust: Option<f32>,
}

/// How far a bay's key lifts off the plate when fully up, in DIPs.
const BAY_LIFT: f32 = 1.5;

impl Bay {
    fn ink(&self) -> Color {
        theme::text_dim().mix(theme::text(), self.rise.clamp(0.0, 1.0))
    }

    /// Where what is on the key is drawn, lifted with it.
    fn face(&self, r: &Rect) -> Rect {
        Rect::new(r.x, r.y - BAY_LIFT * self.rise.max(0.0), r.w, r.h)
    }
}

/// A light on its way from a task's row to a tile's lamp.
pub struct Flight {
    pub from: (f32, f32),
    pub to: (f32, f32),
    /// How far along, 0 to 1.
    pub done: f32,
}

/// What the files tile shows.
pub struct FilesScene<'a> {
    pub tree: &'a Tree,
    /// Every row, open folders expanded. `scroll` of them are above the top.
    pub rows: &'a [Row],
    pub scroll: usize,
    pub collapsed: bool,
}

/// What the tasks tile shows.
pub struct TasksScene {
    /// The rows in view, top to bottom.
    pub rows: Vec<TaskRow>,
    /// How many rows there are in all, and how many are above the top.
    pub total: usize,
    pub scroll: usize,
    /// What the header says about the whole list.
    pub summary: String,
    pub mode: String,
    /// What the line under the header says of Warriv, and its ink.
    pub warriv: Option<(String, Ink)>,
    /// Warriv drives the project, and the mode key reads in its gold.
    pub drives: bool,
    pub collapsed: bool,
    /// Warriv, a reviewer or an errand is at work in the project, and the
    /// tile's edge breathes in Warriv's gold.
    pub astir: bool,
}

/// What the Runetome shows.
pub struct TomeScene<'a> {
    pub stones: &'a [TomeStone],
    pub collapsed: bool,
    /// The stone being dragged, and where the cursor is, in DIPs.
    pub carried: Option<(usize, (f32, f32))>,
}

/// One stone of a project's Runetome, as the app hands it to the tile.
#[derive(Debug, Clone, PartialEq)]
pub struct TomeStone {
    /// None for the empty stone, which makes new ones.
    pub label: Option<String>,
    pub carving: horadric_core::runeword::Carving,
    /// What hovering it says.
    pub tip: String,
    pub cracked: bool,
    /// Where it is while it is cast: "2/4".
    pub progress: Option<String>,
    /// A project's stone whose steps are not the ones last cast, or an
    /// errand not armed for its steps.
    pub marked: bool,
    /// An errand whose last cast failed: its dot is red.
    pub failed: bool,
    /// An errand's ring, which fills toward its next cast.
    pub ring: Option<ErrandRing>,
}

/// The ring round an errand's stone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrandRing {
    /// Armed: when it last went, or was armed, and when it goes next, in
    /// Unix seconds. None while it is not armed, which draws it dim.
    pub span: Option<(u64, u64)>,
    /// Being cast: the ring is full.
    pub running: bool,
}

/// How a stone of the tome draws.
fn tome_look(s: &TomeStone, hot: bool) -> StoneLook<'_> {
    let state = if s.label.is_none() {
        StoneState::Empty
    } else if s.cracked {
        StoneState::Cracked
    } else if s.progress.is_some() {
        StoneState::Running(0.7)
    } else {
        StoneState::Rest
    };
    StoneLook {
        carving: &s.carving,
        state,
        hot,
    }
}

/// One item on a row of the tasks tile.
pub struct TaskRow {
    pub title: String,
    pub state: RowState,
    /// What the right end says in place of the state's word.
    pub note: Option<String>,
    /// Done a moment ago: how far through being struck out and folded.
    pub finish: Option<f32>,
}

/// Everything one frame of the usage window needs.
pub struct UsageScene<'a> {
    pub layout: &'a UsageLayout,
    pub collapsed: bool,
    /// Locked against folding and dragging.
    pub locked: bool,
    /// What the screen says while no limit is known.
    pub empty: &'a str,
    pub usage: Option<&'a Usage>,
    /// Unix seconds.
    pub now: u64,
    pub settings: Vec<SettingLook<'a>>,
    pub hot: UsageHit,
    pub pressed: Option<UsageHit>,
    /// The setting whose list is dropped down.
    pub open: Option<usize>,
    /// The search field at the bottom. None when its text could not be
    /// laid out, which leaves the well blank.
    pub search: Option<FieldLook<'a>>,
}

/// A setting as the usage window shows it.
pub struct SettingLook<'a> {
    pub label: &'a str,
    /// What it is set to, "Default" for nothing.
    pub value: String,
    /// For a scale, the stop it is at and how many there are.
    pub stop: Option<(usize, usize)>,
    /// A click drops a list, so the row shows a chevron.
    pub list: bool,
}

/// Everything one frame of the Settings window needs.
pub struct SettingsScene<'a> {
    pub layout: &'a SettingsLayout,
    /// The sections' names, down the left.
    pub sections: &'a [&'a str],
    /// The one picked, whose rows show. None while a search shows what
    /// it found instead.
    pub section: Option<usize>,
    pub heading: &'a str,
    /// What is typed in the search field.
    pub search: &'a str,
    /// The search field has the keyboard.
    pub typing: bool,
    pub rows: &'a [SettingsLook],
    /// The fields typed into in place, each by the row it stands in.
    pub fields: Vec<(usize, FieldLook<'a>)>,
    /// The row the keyboard is on, and which of its parts.
    pub focus: Option<(usize, usize)>,
    pub hot: SettingsHit,
    pub pressed: Option<SettingsHit>,
}

/// A row of the Settings window as it is drawn.
pub struct SettingsLook {
    pub label: String,
    pub value: String,
    pub control: Control,
    /// What it does, drawn under its name.
    pub help: &'static str,
    /// Its list is dropped down.
    pub open: bool,
    /// Its buttons' names.
    pub parts: Vec<String>,
    /// Inside an item opened above it.
    pub nested: bool,
}

impl SettingsScene<'_> {
    fn button(&self, which: SettingsHit) -> Button {
        layout::button(which, self.hot, self.pressed)
    }
}

impl SettingsLook {
    /// Ringed by its parts, not as a whole.
    fn control_in_parts(&self) -> bool {
        matches!(
            self.control,
            Control::Input { .. } | Control::Buttons | Control::Segments(_) | Control::Removable
        )
    }
}

/// Everything one frame of a setting's dropped down list needs.
pub struct DropdownScene<'a> {
    pub layout: &'a DropdownLayout,
    /// When a pick takes hold.
    pub note: &'a str,
    pub items: &'a [&'a str],
    pub current: usize,
    pub hot: Option<usize>,
    pub pressed: Option<usize>,
}

/// Everything one frame of the address field's suggestions needs.
pub struct SuggestScene<'a> {
    pub layout: &'a SuggestLayout,
    /// Each page's title, which may be empty, and its address.
    pub rows: &'a [(String, String)],
    /// Each page's site's picture, where it has one.
    pub icons: &'a [Option<std::rc::Rc<crate::favicon::Favicon>>],
    /// The row the arrow keys are on.
    pub chosen: Option<usize>,
    pub hot: Option<usize>,
}

/// Everything one frame of the conversations the usage window's search
/// found needs.
pub struct FinderScene<'a> {
    pub layout: &'a FinderLayout,
    /// The rows shown, from the first one scrolled to.
    pub rows: &'a [FoundLook],
    /// The row the keys or the mouse are on, counted among those shown.
    pub chosen: Option<usize>,
    /// The first row shown and how many there are, for the thumb.
    pub top: usize,
    pub total: usize,
    /// Said while there are no rows.
    pub note: &'a str,
}

/// A conversation as the search's list shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundLook {
    pub title: String,
    /// Its project and how long ago, right of the title.
    pub meta: String,
    /// The words it was found by, fainter on the line below.
    pub snippet: String,
    /// A tile holds it already, so a pick shows that tile.
    pub held: bool,
}

/// Everything one frame of a menu needs.
pub struct MenuScene<'a> {
    pub layout: &'a MenuLayout,
    pub lines: &'a [MenuLook<'a>],
    pub hot: Option<usize>,
    /// How far the lines are scrolled up, when they do not all fit.
    pub scroll: f32,
}

/// One line of a menu as it is drawn. A separator has no label.
pub struct MenuLook<'a> {
    pub label: &'a str,
    /// Right aligned beside the label, fainter: a shortcut, a place.
    pub detail: &'a str,
    pub detail_w: f32,
    pub separator: bool,
    pub checked: bool,
    /// Drawn bold: what a left click would have done.
    pub bold: bool,
    pub enabled: bool,
    /// Opens more lines beside it.
    pub sub: bool,
    /// Its lines are open beside it now.
    pub open: bool,
}

/// Everything one frame of the stage's caption needs.
pub struct CaptionScene<'a> {
    pub layout: &'a CaptionLayout,
    /// The caption's size, and the plate's colour at its top and bottom
    /// edges: the plate's light runs down the whole stage.
    pub size: (f32, f32),
    pub top: Color,
    pub bottom: Color,
    /// How far in the plate's seam is cut.
    pub seam: f32,
    pub project: &'a str,
    /// The session with the keyboard and what its agent is doing.
    pub detail: &'a str,
    /// The window is in front. Behind, the caption goes quiet.
    pub active: bool,
    pub maximized: bool,
    pub hot: Option<CaptionHit>,
    pub pressed: Option<CaptionHit>,
    /// Town Portal's key: what it shows, how far the scroll has become
    /// the portal (0 to 1), and how far its light has turned.
    pub portal: PortalLook,
    pub opened: f32,
    pub spin: f32,
}

/// Everything one frame of a notification needs.
pub struct ToastScene<'a> {
    pub layout: &'a ToastLayout,
    pub title: &'a str,
    /// Wrapped to the layout's width by [`wrapped`], if there is any.
    pub text: Option<&'a IDWriteTextLayout>,
    pub tone: Color,
    /// The mouse is on the toast, and on its cross.
    pub hover: bool,
    pub close_hot: bool,
}

/// Everything one frame of the plate dictation shows by another
/// program's caret needs ([`crate::dictate::plate`]).
pub struct DictationScene<'a> {
    /// In DIPs.
    pub size: (f32, f32),
    /// The end of the words heard so far, or what to do when none are.
    pub text: &'a IDWriteTextLayout,
    /// Whether `text` is words heard, drawn brighter than a hint.
    pub heard: bool,
    /// How loud the microphone is, 0 to 1.
    pub level: f32,
    /// The microphone is shut and the last words are being written.
    pub writing: bool,
    /// Seconds since the plate showed, for the runes' clock.
    pub t: f32,
}

/// Everything one frame of the catch-up needs.
pub struct CatchupScene<'a> {
    pub layout: &'a CatchupLayout,
    pub title: &'a str,
    /// What it covers: how long you were away, or since when.
    pub sub: &'a str,
    /// One look per row of the layout, in order.
    pub rows: &'a [CatchupLook<'a>],
    /// Says how many rows did not fit, when some did not.
    pub more: &'a str,
    pub hot: Option<usize>,
    pub close_hot: bool,
    /// The fields of the rows that are fields, in order.
    pub fields: Vec<FieldLook<'a>>,
}

/// A row of the catch-up as it is drawn. A heading uses only the text.
pub struct CatchupLook<'a> {
    pub text: &'a str,
    pub detail: &'a str,
    pub age: &'a str,
    /// The lamp's colour, None for a line that asks nothing of you.
    pub tone: Option<Color>,
    /// A background session's line, marked after its text.
    pub background: bool,
}

/// Everything one frame of a dialog needs.
pub struct DialogScene<'a> {
    pub layout: &'a DialogLayout,
    pub title: &'a str,
    /// Wrapped to the layout's width by [`wrapped`].
    pub text: &'a IDWriteTextLayout,
    /// The lamp by the title: what kind of question it is.
    pub tone: Color,
    pub buttons: &'a [String],
    /// The button Enter presses, ringed.
    pub focus: usize,
    pub hot: Option<DialogHit>,
    pub pressed: Option<DialogHit>,
    /// The check's label and whether it is ticked, when it has one.
    pub check: Option<(&'a str, bool)>,
    /// A line beside the buttons where the check would go, such as the
    /// time left to answer.
    pub note: Option<&'a str>,
}

/// Everything one frame of the input the app asks with needs.
pub struct AskScene<'a> {
    pub layout: &'a AskLayout,
    pub title: &'a str,
    /// What it asks, wrapped to the layout's width by [`wrapped`].
    pub prompt: &'a IDWriteTextLayout,
    pub notes_label: &'a str,
    pub hint: &'a str,
    /// The hint says why the answer cannot be taken.
    pub refused: bool,
    pub fields: Vec<FieldLook<'a>>,
    /// What the field could be, a label and a fainter detail each, and
    /// the one Enter takes.
    pub list: &'a [(&'a str, &'a str)],
    pub picked: Option<usize>,
    /// The icon on each suggestion.
    pub glyph: char,
    /// The Browse key's look, when it has one.
    pub browse: Button,
}

/// One field of the input. Everything in it is in DIPs from the top left
/// of the field's text, before scrolling.
pub struct FieldLook<'a> {
    pub rect: Rect,
    pub text: &'a IDWriteTextLayout,
    /// Shown in place of the text while there is none.
    pub placeholder: Option<&'a str>,
    pub multiline: bool,
    pub scroll: (f32, f32),
    pub selection: Vec<Rect>,
    /// While the field has the keyboard and the caret is lit.
    pub caret: Option<Rect>,
    pub focused: bool,
    /// Room kept clear at the field's right end, for a key drawn there:
    /// the text is cut off before it.
    pub keep_right: f32,
}

impl UsageScene<'_> {
    fn button(&self, which: UsageHit) -> Button {
        layout::button(which, self.hot, self.pressed)
    }
}

/// The blue of a town portal.
const PORTAL_BLUE: Color = Color::rgb(0x3FA2FF);

/// Everything one frame of the start window needs.
pub struct StartScene<'a> {
    pub layout: &'a StartLayout,
    /// Each recent project's folder name and where it is.
    pub recent: &'a [(String, String)],
    pub hot: StartHit,
    pub pressed: Option<StartHit>,
}

impl StartScene<'_> {
    fn button(&self, which: StartHit) -> Button {
        layout::button(which, self.hot, self.pressed)
    }
}

thread_local! {
    /// The rows that show of each window cut at a column's top or bottom,
    /// by its handle, in its own pixels.
    static CUTS: RefCell<HashMap<isize, (i32, i32)>> = RefCell::default();
}

/// Tells a window's frames that only its rows `from..to` show, None when
/// all of it does, so they fade into the plate at a cut edge rather than
/// stop dead at it.
pub fn set_cut(hwnd: HWND, cut: Option<(i32, i32)>) {
    CUTS.with(|c| {
        let mut c = c.borrow_mut();
        match cut {
            Some(cut) => c.insert(hwnd.0 as isize, cut),
            None => c.remove(&(hwnd.0 as isize)),
        };
    });
}

/// Forgets the cuts of windows no longer in the columns, so a handle
/// Windows gives a new window does not inherit a fade.
pub fn retain_cuts(keep: impl Fn(isize) -> bool) {
    CUTS.with(|c| c.borrow_mut().retain(|id, _| keep(*id)));
}

/// How far in from a cut edge the window fades into its plate, in DIPs.
const CUT_FADE: f32 = 28.0;

/// The bands that fade into the plate in a window `h` tall of which only
/// `from..to` shows, each as the row at the cut where the plate is solid
/// and the row `band` inside it where the window shows through clear. None
/// at an edge that is the window's own.
pub fn fade_bands((from, to): (f32, f32), h: f32, band: f32) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    if from >= to {
        return out;
    }
    if from > 0.0 {
        out.push((from, (from + band).min(to)));
    }
    if to < h {
        out.push((to, (to - band).max(from)));
    }
    out
}

/// A window's render target. Recreated when Direct2D asks for it.
pub struct Target {
    rt: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    /// What holds still, kept between frames, and the size it was made at.
    layer: RefCell<Option<(ID2D1BitmapRenderTarget, D2D_SIZE_U)>>,
    /// The theme the layer was drawn in, so a new one draws it again.
    theme: Cell<theme::Theme>,
    gradients: Gradients,
    shades: shade::Shades,
    /// The light that moves, bloomed fresh each frame.
    light: crate::light::Light,
    /// The light that holds still, bloomed into the kept layer.
    still_light: crate::light::Light,
    /// The still light as last bloomed, kept while it stays the same.
    kept_light: RefCell<Option<shine::Kept>>,
    /// The retinue's stones, made as its portraits first need them.
    stones: RefCell<Stones>,
    /// Which titles the last frame cut short, for hovering them to read
    /// the rest.
    trimmed: RefCell<Trimmed>,
}

/// A title a cluster draws in a row of its own, by what the row shows
/// rather than where: a scroll or a tile moving on before the next frame
/// must not lend one row's cut to another.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Titled {
    /// A tile's session name, by the session's id.
    Tile(String),
    /// A quest's title in the log.
    Quest(String),
}

/// Which of a cluster's titles were drawn cut short.
type Trimmed = HashSet<Titled>;

/// Gradient brushes by their stops. A gradient is a texture on the GPU, and
/// making dozens a frame cost more than all the rest of the drawing. The
/// stops of each are fixed; what moves is where the brush sits and how
/// opaque it is, which a kept brush can be told.
#[derive(Default)]
struct Gradients {
    linear: RefCell<HashMap<Vec<u32>, ID2D1LinearGradientBrush>>,
}

/// Enough for every colour a cluster uses, with room for the passing ones
/// a tile sliding in makes. Past it the cache starts over.
const GRADIENTS_KEPT: usize = 96;

fn stops_key(stops: &[(f32, Color)]) -> Vec<u32> {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    stops
        .iter()
        .flat_map(|&(p, c)| {
            [
                (p * 1000.0) as u32,
                byte(c.r) << 24 | byte(c.g) << 16 | byte(c.b) << 8 | byte(c.a),
            ]
        })
        .collect()
}

/// A render target for a window, at its DPI, drawing in DIPs.
pub fn hwnd_target(
    gpu: &Gpu,
    hwnd: HWND,
    width_px: u32,
    height_px: u32,
    dpi: u32,
    retain: bool,
) -> Result<ID2D1HwndRenderTarget> {
    unsafe {
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 0.0,
            dpiY: 0.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: width_px.max(1),
                height: height_px.max(1),
            },
            // Every window paints on the one UI thread. Waiting for the
            // vertical blank in each EndDraw would cost a whole frame per
            // window that moves. The vsync clock paces paints instead, and
            // DWM composes them, so nothing tears.
            presentOptions: if retain {
                D2D1_PRESENT_OPTIONS_IMMEDIATELY | D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS
            } else {
                D2D1_PRESENT_OPTIONS_IMMEDIATELY
            },
        };
        let rt = gpu.d2d.CreateHwndRenderTarget(&props, &hwnd_props)?;
        rt.SetDpi(dpi as f32, dpi as f32);
        rt.SetTextRenderingParams(&gpu.text_params);
        Ok(rt)
    }
}

pub fn resize_target(rt: &ID2D1HwndRenderTarget, width_px: u32, height_px: u32) -> Result<()> {
    unsafe {
        rt.Resize(&D2D_SIZE_U {
            width: width_px.max(1),
            height: height_px.max(1),
        })
    }
}

impl Target {
    pub fn new(gpu: &Gpu, hwnd: HWND, width_px: u32, height_px: u32, dpi: u32) -> Result<Self> {
        let rt = hwnd_target(gpu, hwnd, width_px, height_px, dpi, false)?;
        let brush = unsafe { rt.CreateSolidColorBrush(&color(theme::text()), None)? };
        Ok(Target {
            rt,
            brush,
            layer: RefCell::new(None),
            theme: Cell::new(theme::current()),
            gradients: Gradients::default(),
            shades: shade::Shades::default(),
            light: crate::light::Light::default(),
            still_light: crate::light::Light::default(),
            kept_light: RefCell::new(None),
            stones: RefCell::default(),
            trimmed: RefCell::default(),
        })
    }

    pub fn resize(&self, width_px: u32, height_px: u32) -> Result<()> {
        resize_target(&self.rt, width_px, height_px)
    }

    pub fn set_dpi(&self, dpi: u32) {
        unsafe { self.rt.SetDpi(dpi as f32, dpi as f32) }
    }

    /// Draws a whole cluster. `Err` means the target must be recreated.
    ///
    /// Everything that holds still is drawn once into a layer kept between
    /// frames. A frame that only moves the light (a working tile's orbit, a
    /// waiting tile's breath) copies the layer and draws the light over it,
    /// which is most frames and costs a fraction of drawing it all.
    pub fn draw(&self, gpu: &Gpu, m: &Metrics, scene: &Scene) -> Result<()> {
        unsafe {
            let size = self.rt.GetPixelSize();
            let mut layer = self.layer.borrow_mut();
            let retheme = self.theme.replace(theme::current()) != theme::current();
            let stale = scene.rebuild || retheme || layer.as_ref().is_none_or(|(_, s)| *s != size);
            if stale {
                let bitmap = match layer.take() {
                    Some((b, s)) if s == size => b,
                    _ => self.rt.CreateCompatibleRenderTarget(
                        None,
                        None,
                        None,
                        D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE,
                    )?,
                };
                bitmap.SetTextRenderingParams(&gpu.text_params);
                bitmap.BeginDraw();
                let emitters = RefCell::new(Vec::new());
                Painter {
                    emit: Some(&emitters),
                    ..self.painter(&bitmap)
                }
                .still(gpu, m, scene);
                // Still light is light for all that, so a failed bloom
                // leaves the layer without its glow, never without the layer.
                let _ = self.still_bloom(&bitmap, &emitters.into_inner(), size);
                bitmap.EndDraw(None, None)?;
                *layer = Some((bitmap, size));
            }
            self.rt.BeginDraw();
            if let Some((bitmap, _)) = layer.as_ref() {
                let still = bitmap.GetBitmap()?;
                self.rt.DrawBitmap(
                    &still,
                    None,
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    None,
                );
            }
            self.painter(&self.rt).key_stones(scene, &self.stones);
            if scene.ambient {
                self.painter(&self.rt).light(scene);
            }
            // Light adds over what is drawn, the breathing lamp's glass
            // included. A failed bloom leaves the frame without its glow,
            // never without its frame.
            let _ = self.bloom(gpu, m, scene);
            self.fade_cut();
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws the usage window. `Err` means the target must be recreated.
    pub fn draw_usage(&self, gpu: &Gpu, m: &Metrics, scene: &UsageScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.usage(gpu, m, scene));
            self.fade_cut();
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws the Settings window. `Err` means the target must be recreated.
    pub fn draw_settings(&self, gpu: &Gpu, m: &Metrics, scene: &SettingsScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.settings(gpu, m, scene));
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws a setting's list. `Err` means the target must be recreated.
    pub fn draw_dropdown(&self, gpu: &Gpu, m: &Metrics, scene: &DropdownScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.dropdown(gpu, m, scene));
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws the address field's suggestions. `Err` means the target must
    /// be recreated.
    pub fn draw_suggest(&self, gpu: &Gpu, m: &Metrics, scene: &SuggestScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.suggest(gpu, m, scene));
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws the conversations a search found. `Err` means the target
    /// must be recreated.
    pub fn draw_finder(&self, gpu: &Gpu, m: &Metrics, scene: &FinderScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.finder(gpu, m, scene));
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws a menu. `Err` means the target must be recreated.
    pub fn draw_menu(&self, gpu: &Gpu, m: &Metrics, scene: &MenuScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.menu(gpu, m, scene));
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws the stage's caption. `Err` means the target must be recreated.
    pub fn draw_caption(&self, gpu: &Gpu, scene: &CaptionScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.caption(gpu, scene));
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws a notification. `Err` means the target must be recreated.
    pub fn draw_toast(&self, gpu: &Gpu, m: &Metrics, scene: &ToastScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.toast(gpu, m, scene));
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws the dictation plate. `Err` means the target must be recreated.
    pub fn draw_dictation(&self, m: &Metrics, scene: &DictationScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            let p = self.painter(&self.rt);
            p.plate(m, scene.size);
            p.dictation(scene);
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws the catch-up. `Err` means the target must be recreated.
    pub fn draw_catchup(&self, gpu: &Gpu, m: &Metrics, scene: &CatchupScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.catchup(gpu, m, scene));
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws a dialog. `Err` means the target must be recreated.
    pub fn draw_dialog(&self, gpu: &Gpu, m: &Metrics, scene: &DialogScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.dialog(gpu, m, scene));
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws the input. `Err` means the target must be recreated.
    pub fn draw_ask(&self, gpu: &Gpu, m: &Metrics, scene: &AskScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.ask(gpu, m, scene));
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws the start window. `Err` means the target must be recreated.
    pub fn draw_start(&self, gpu: &Gpu, m: &Metrics, scene: &StartScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.lit(|p| p.start(gpu, m, scene));
            self.fade_cut();
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws a button's line, `size` in DIPs and the text `pad` in from
    /// its top left. `Err` means the target must be recreated.
    pub fn draw_tip(
        &self,
        m: &Metrics,
        text: &IDWriteTextLayout,
        size: (f32, f32),
        pad: (f32, f32),
    ) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            let p = self.painter(&self.rt);
            p.plate(m, size);
            p.draw_layout(text, theme::text(), Rect::new(pad.0, pad.1, size.0, size.1));
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws a pane's war table. `Err` means the target must be recreated.
    pub fn draw_table(&self, gpu: &Gpu, scene: &TableScene) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.painter(&self.rt).table(gpu, scene);
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws a pane's retinue, a portrait per hireling. `Err` means the
    /// target must be recreated.
    pub fn draw_retinue(&self, gpu: &Gpu, scene: &RetinueScene) -> Result<()> {
        unsafe {
            let mut stones = self.stones.borrow_mut();
            for row in scene.rows {
                let f = crate::turning::frame_at(row.turn());
                if let std::collections::hash_map::Entry::Vacant(e) = stones.entry(f) {
                    let (stone, light) = crate::turning::frame(f);
                    let size = crate::turning::SIZE as u32;
                    e.insert((self.bitmap(size, &stone)?, self.bitmap(size, &light)?));
                }
            }
            self.rt.BeginDraw();
            self.painter(&self.rt).retinue(gpu, scene, &stones);
            self.rt.EndDraw(None, None)
        }
    }

    /// Fades the window into its plate at the edges the column cuts it
    /// at, so a tile scrolling past one dissolves rather than is sliced.
    unsafe fn fade_cut(&self) {
        let id = self.rt.GetHwnd().0 as isize;
        let Some((from, to)) = CUTS.with(|c| c.borrow().get(&id).copied()) else {
            return;
        };
        let (mut dpi_x, mut dpi_y) = (96.0, 96.0);
        self.rt.GetDpi(&mut dpi_x, &mut dpi_y);
        let k = 96.0 / dpi_y.max(1.0);
        let size = self.rt.GetSize();
        let h = size.height.max(1.0);
        let p = self.painter(&self.rt);
        for (solid, clear) in fade_bands((from as f32 * k, to as f32 * k), h, CUT_FADE) {
            // Where the plate's own light is, in steps, so a scroll does
            // not make a new gradient every frame.
            let t = ((solid / h).clamp(0.0, 1.0) * 32.0).round() / 32.0;
            let c = theme::plate_top().mix(theme::plate_bottom(), t);
            let r = Rect::new(0.0, solid.min(clear), size.width, (clear - solid).abs());
            p.fill_gradient(&r, (solid, clear), &[(0.0, c), (1.0, c.fade(0.0))]);
        }
    }

    /// A `size` square bitmap of premultiplied BGRA pixels, on this target.
    fn bitmap(&self, size: u32, bgra: &[u8]) -> Result<ID2D1Bitmap> {
        bitmap_on(&self.rt, size, bgra)
    }
}

/// A `size` square bitmap of premultiplied BGRA pixels, on `rt`.
fn bitmap_on(rt: &ID2D1RenderTarget, size: u32, bgra: &[u8]) -> Result<ID2D1Bitmap> {
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    unsafe {
        rt.CreateBitmap(
            D2D_SIZE_U {
                width: size,
                height: size,
            },
            Some(bgra.as_ptr() as *const _),
            size * 4,
            &props,
        )
    }
}

impl Target {
    /// Draws with `draw` on the window, which is drawing, and blooms what
    /// it lit over it. A failed bloom leaves the window without its glow,
    /// never without the window.
    unsafe fn lit<T>(&self, draw: impl FnOnce(&Painter) -> T) -> T {
        let emitters = RefCell::new(Vec::new());
        let out = draw(&Painter {
            emit: Some(&emitters),
            ..self.painter(&self.rt)
        });
        let _ = self.bloom_over(&emitters.into_inner());
        out
    }

    fn painter<'a>(&'a self, rt: &'a ID2D1RenderTarget) -> Painter<'a> {
        Painter {
            rt,
            brush: &self.brush,
            gradients: &self.gradients,
            shades: &self.shades,
            emit: None,
            trimmed: Some(&self.trimmed),
        }
    }

    /// Whether the last frame drew `which` cut short.
    pub fn trimmed(&self, which: &Titled) -> bool {
        self.trimmed.borrow().contains(which)
    }
}

/// A brother's colour, the same on every cluster of its.
fn brother_ink(name: &str) -> Color {
    theme::accent(&format!("brother {name}"))
}

/// Draws on the window or on its kept layer, which share their brushes.
/// One hireling's portrait in a pane's retinue, made ready to draw.
pub struct RetinueRow {
    pub lot: horadric_core::hireling::Lot,
    /// How long it has run, for how far its stone has turned.
    pub age: Duration,
    /// How long since it was last heard, for the beat of one waiting.
    pub waited: Duration,
    /// The colour of the craft of the tool it is in, while it works.
    pub tool: Option<Color>,
    /// Its latest tool calls, oldest first, in their craft's colour.
    pub ticks: Vec<Color>,
    /// How many hirelings of its own it has out, which get no portrait.
    pub nested: usize,
}

impl RetinueRow {
    /// How far its stone has turned from the icon's angle, in degrees: one
    /// at work turns, the rest stand still.
    pub fn turn(&self) -> f32 {
        match self.lot {
            horadric_core::hireling::Lot::Working => self.age.as_secs_f32() * STONE_TURN_DEG_S,
            _ => 0.0,
        }
    }
}

/// The turning stone's frames a target has made, by frame: the stone, and
/// its runes' light as a mask to fill with the state's colour.
pub type Stones = HashMap<usize, (ID2D1Bitmap, ID2D1Bitmap)>;

/// Baked stone frame `f` from `stones`, made on `rt` the first time it is
/// drawn: there are hundreds, and a window draws few of them.
fn stone_frame(
    rt: &ID2D1RenderTarget,
    stones: &RefCell<Stones>,
    f: usize,
) -> Option<(ID2D1Bitmap, ID2D1Bitmap)> {
    let mut stones = stones.borrow_mut();
    if let std::collections::hash_map::Entry::Vacant(e) = stones.entry(f) {
        let (stone, light) = crate::turning::frame(f);
        let size = crate::turning::SIZE as u32;
        e.insert((
            bitmap_on(rt, size, &stone).ok()?,
            bitmap_on(rt, size, &light).ok()?,
        ));
    }
    stones.get(&f).cloned()
}

/// A pane's retinue: a portrait per hireling, the one under the cursor,
/// and its size in DIPs.
pub struct RetinueScene<'a> {
    pub rows: &'a [RetinueRow],
    pub hot: Option<usize>,
    pub size: (f32, f32),
    pub accent: Color,
}

/// The retinue's column at the glass's left, in DIPs: its width, the war
/// table's glyph atop it, and the room each portrait takes.
pub const RETINUE_W: f32 = 44.0;
pub const RETINUE_HEAD: f32 = 22.0;
pub const RETINUE_CELL: f32 = 48.0;
/// A portrait's frame, square.
const PORTRAIT: f32 = 34.0;
/// How fast the stone of one at work turns.
const STONE_TURN_DEG_S: f32 = 30.0;

/// How many of `n` portraits a column `h` DIPs tall shows. When they do
/// not all fit the last place goes to a "+N" for the rest.
pub fn retinue_fit(n: usize, h: f32) -> usize {
    let room = ((h - RETINUE_HEAD) / RETINUE_CELL).floor().max(0.0) as usize;
    if n <= room {
        n
    } else {
        room.saturating_sub(1)
    }
}

/// One track of the war table: the main loop's or a hireling's.
pub struct TableTrack {
    /// None for the main loop, which has no rune.
    pub rune: Option<usize>,
    pub label: String,
    /// Seconds from the table's left edge.
    pub start: f32,
    pub end: f32,
    pub lot: horadric_core::hireling::Lot,
    /// Each tool call: from, to, its colour, and whether it failed.
    pub marks: Vec<(f32, f32, Color, bool)>,
}

/// The war table: the turn over time, a track per hireling under the
/// main loop's, on one axis of `span` seconds.
pub struct TableScene<'a> {
    pub tracks: &'a [TableTrack],
    pub span: f32,
    pub title: &'a str,
    pub hot: Option<usize>,
    /// The tick under the cursor: its track, and its place in the marks.
    pub hot_tick: Option<(usize, usize)>,
    pub size: (f32, f32),
    pub accent: Color,
    /// For the runes' carving.
    pub age: Duration,
}

/// Where `t` seconds falls across a war table `w` DIPs wide that spans
/// `span` seconds. The hover reads ticks back with the same sum.
pub fn table_x(t: f32, span: f32, w: f32) -> f32 {
    let (x0, x1) = (TABLE_LABEL_W, (w - 16.0).max(TABLE_LABEL_W + 10.0));
    x0 + (x1 - x0) * (t / span.max(1.0)).clamp(0.0, 1.0)
}

/// Where a tool call from `from` to `to` seconds is drawn across the
/// war table, never thinner than a sliver so a quick one still shows.
pub fn tick_span(from: f32, to: f32, span: f32, w: f32) -> (f32, f32) {
    let a = table_x(from, span, w);
    (a, table_x(to, span, w).max(a + 2.0))
}

/// The war table's heading, its axis under it, and a track, in DIPs.
pub const TABLE_HEAD: f32 = 26.0;
pub const TABLE_AXIS: f32 = 18.0;
pub const TABLE_ROW_H: f32 = 24.0;
/// The column of names left of the tracks.
pub const TABLE_LABEL_W: f32 = 170.0;

#[derive(Clone, Copy)]
struct Painter<'a> {
    rt: &'a ID2D1RenderTarget,
    brush: &'a ID2D1SolidColorBrush,
    gradients: &'a Gradients,
    shades: &'a shade::Shades,
    /// Where light that holds still goes, while the kept layer is drawn:
    /// it is bloomed into the layer once the rest is.
    emit: Option<&'a RefCell<Vec<shine::Emitter>>>,
    /// Where a window's painter notes the titles it cut short.
    trimmed: Option<&'a RefCell<Trimmed>>,
}

impl Painter<'_> {
    /// Light that holds still, for the bloom, when this painter draws the
    /// kept layer. Elsewhere it has no light to go to and is left out.
    fn emit(&self, e: shine::Emitter) {
        if let Some(emitters) = self.emit {
            emitters.borrow_mut().push(e);
        }
    }

    /// Everything that holds still between frames.
    unsafe fn still(&self, gpu: &Gpu, m: &Metrics, scene: &Scene) {
        // The titles cut are this drawing's, not those of rows long gone.
        if let Some(t) = self.trimmed {
            t.borrow_mut().clear();
        }
        self.plate(m, scene.layout.size);
        self.wash(scene);
        if scene.on_stage || scene.brother.is_some() {
            self.frame(m, scene);
        }

        self.header(gpu, scene);
        // A tile that has gone sinks back into the plate and fades, under
        // the ones sliding up over its place.
        for (r, s, t) in scene.ghosts {
            let k = motion::ease_in_out(*t);
            let look = Look {
                enter: 1.0 - k,
                phase_age: motion::ARRIVAL * 4,
                ..Look::still(r.y + LEAVE_SINK * k)
            };
            let at = Rect::new(r.x, look.y, r.w, r.h);
            // Its lamp's light would shine through the tiles sliding over
            // it; it is going out anyway.
            let dark = Painter {
                emit: None,
                ..*self
            };
            dark.tile(gpu, m, scene, usize::MAX, &at, s, &look);
        }
        if let (Some(r), Some(row)) = (&scene.layout.rounds, &scene.rounds) {
            self.rounds(gpu, scene, r, row);
        }
        for (i, (r, s, look)) in tiles(scene).enumerate() {
            if scene.held != Some(i) {
                self.tile(gpu, m, scene, i, &r, s, &look);
            }
        }
        if let Some(i) = scene.held {
            if let Some((r, s, look)) = tiles(scene).nth(i) {
                // The key in hand hides the light of what it is over.
                self.emit(shine::Emitter::Cover {
                    r,
                    radius: m.tile_radius,
                });
                self.tile(gpu, m, scene, i, &r, s, &look);
                // Blue, as a pane is while it is dragged.
                self.stroke_rounded(&r, m.tile_radius, theme::working().with_alpha(0.7), 1.5);
            }
        }
        for (i, (r, p)) in scene.layout.pages.iter().zip(scene.pages).enumerate() {
            self.page(gpu, m, scene, i, r, p);
        }
        if let Some(folio) = &scene.layout.folio {
            let b = scene.bay(Hit::Folio);
            self.add_labelled(gpu, m, folio, b, FOLIO_ICON, "New chat");
        }
        if let Some(web) = &scene.layout.web {
            self.add(gpu, m, web, scene.bay(Hit::Web), WEB_ICON);
        }
        if let Some(forge) = &scene.layout.forge {
            self.add(gpu, m, forge, scene.bay(Hit::Forge), FORGE_ICON);
        }
        if let Some(fold) = &scene.layout.fold {
            self.fold(gpu, scene, fold);
        }
        if let (Some(l), Some(t)) = (&scene.layout.tasks, &scene.tasks) {
            self.tasks(gpu, m, scene, l, t);
        }
        if let (Some(l), Some(f)) = (&scene.layout.files, &scene.files) {
            self.files(gpu, m, l, f);
        }
        if let (Some(l), Some(t)) = (&scene.layout.tome, &scene.tome) {
            self.tome(gpu, m, scene, l, t);
        }
    }

    /// The Runetome: its stones standing in a well under a header, the
    /// built in ones first and the empty stone last. Drawn after the files
    /// tile, so a stone carried over it stays on top.
    unsafe fn tome(&self, gpu: &Gpu, m: &Metrics, scene: &Scene, l: &TomeLayout, t: &TomeScene) {
        self.sunk(gpu, &l.rect, m.tile_radius, theme::well());
        let pad = INNER_PAD;
        let h = l.header;
        let chevron = if t.collapsed { '\u{E76C}' } else { '\u{E70D}' };
        self.icon(
            &gpu.icon_small,
            theme::text_dim(),
            chevron,
            Rect::new(h.x + pad - 2.0, h.y, 14.0, h.h),
        );
        let label_x = h.x + pad + 14.0;
        // The letters are spaced out, which the measure does not count.
        let label_w = self.measure(gpu, &gpu.chip, "RUNETOME") + 8.0 + 8.0 * 1.2;
        self.text_spaced(
            gpu,
            &gpu.chip,
            theme::text_dim(),
            "RUNETOME",
            1.2,
            Rect::new(label_x, h.y, label_w, h.h),
        );
        let casting = t.stones.iter().filter(|s| s.progress.is_some()).count();
        let made = t.stones.iter().filter(|s| s.label.is_some()).count();
        let summary = match casting {
            0 => format!("{made} stones"),
            n => format!("{n} casting"),
        };
        let summary_x = label_x + label_w + 4.0;
        self.text_tabular(
            gpu,
            &gpu.small_right,
            theme::text_dim(),
            &summary,
            Rect::new(summary_x, h.y, h.right() - pad - summary_x, h.h),
        );

        let gold = theme::rarity_color(Rarity::Unique);
        let look = tome_look;
        let carried = t.carried.map(|(i, _)| i);
        let now = scene
            .now
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        for (i, ((r, lr), s)) in l.stones.iter().zip(&l.labels).zip(t.stones).enumerate() {
            let lifted = carried == Some(i);
            let hot = !lifted && scene.button(Hit::Stone(i)) != Button::Idle;
            if lifted {
                // Its place stays, dim, for where it goes back to.
                self.fill_rounded(&r.inset(4.0), 10.0, theme::text_dim().with_alpha(0.08));
            } else {
                if let Some(ring) = s.ring {
                    let fill = match (ring.running, ring.span) {
                        (true, _) => 1.0,
                        (false, Some((last, next))) => {
                            horadric_core::runeword::toward(last, next, now)
                        }
                        (false, None) => 0.0,
                    };
                    self.errand_ring(gpu, r, fill, ring.span.is_some());
                }
                self.stone(gpu, r, &look(s, hot));
            }
            if (s.marked || s.failed) && !lifted {
                let e = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: r.right() - 3.0,
                        Y: r.y + 4.0,
                    },
                    radiusX: 3.0,
                    radiusY: 3.0,
                };
                let dot = if s.failed {
                    theme::error()
                } else {
                    theme::waiting()
                };
                self.brush.SetColor(&color(dot));
                self.rt.FillEllipse(&e, self.brush);
            }
            let (text, ink) = match (&s.progress, &s.label) {
                (Some(p), _) => (p.as_str(), gold),
                (None, Some(label)) => (label.as_str(), theme::text_dim()),
                (None, None) => ("New stone", theme::text_dim().fade(0.7)),
            };
            let ink = if hot {
                ink.mix(theme::text(), 0.5)
            } else {
                ink
            };
            self.text(&gpu.small_centre, ink, text, *lr);
        }
        if let Some((i, (x, y))) = t.carried {
            if let (Some(r), Some(s)) = (l.stones.get(i), t.stones.get(i)) {
                let at = Rect::new(x - r.w / 2.0, y - r.h / 2.0, r.w, r.h);
                self.stone(gpu, &at, &look(s, true));
            }
        }
    }

    /// The usage window, dressed like a cluster: the same plate, the
    /// limits on a screen and the settings in a grooved section, no name
    /// on top: the limits say what it is.
    unsafe fn usage(&self, gpu: &Gpu, m: &Metrics, scene: &UsageScene) {
        let l = scene.layout;
        self.plate(m, l.size);

        self.screen(gpu, &l.limits_box, m.tile_radius);
        // A town with a login of its own adds its rows after the machine's.
        let limits = crate::town::limit_rows(scene.usage);
        let first = l.limits.first().copied();
        match (limits.first(), first) {
            (None, Some(r)) => {
                let r = Rect::new(r.x + INNER_PAD, r.y, r.w - 2.0 * INNER_PAD, r.h);
                self.text(&gpu.small, theme::text_dim(), scene.empty, r);
            }
            _ => {
                for (r, (name, limit)) in l.limits.iter().zip(&limits) {
                    self.limit(gpu, r, name, limit, scene.now);
                }
            }
        }
        // Open, it is only a hint, so it stays faint until pointed at;
        // closed, it says why a click on the limits does nothing.
        let ink = match (scene.button(UsageHit::Lock), scene.locked) {
            (Button::Idle, false) => theme::text_dim().fade(0.45),
            (Button::Idle, true) => theme::text_dim(),
            _ => theme::text(),
        };
        let glyph = if scene.locked { '\u{E72E}' } else { '\u{E785}' };
        self.notch(gpu, l.size.1, &l.lock, &l.limits_box, m.tile_radius);
        self.icon(&gpu.icon_small, ink, glyph, l.lock);
        // The screen folds the window, so it says so as a cluster's name
        // does: a chevron beside the first word, always there when folded.
        let folding = !scene.locked && scene.button(UsageHit::Limits) != Button::Idle;
        if let (Some(r), true) = (first, scene.collapsed || folding) {
            let name = limits.first().map_or("", |(n, _)| n.as_str());
            let x = r.x + INNER_PAD + self.measure(gpu, &gpu.body, name);
            let chevron = if scene.collapsed {
                '\u{E76C}'
            } else {
                '\u{E70D}'
            };
            if !name.is_empty() {
                self.icon(
                    &gpu.icon_small,
                    theme::text_dim(),
                    chevron,
                    Rect::new(x + 5.0, r.y + 6.0, 14.0, 22.0),
                );
            }
        }

        if let Some(b) = l.settings_box {
            self.group(&b, m.tile_radius);
        }
        for (i, (row, look)) in l.settings.iter().zip(&scene.settings).enumerate() {
            let b = scene.button(UsageHit::Setting(i));
            self.setting(gpu, m, row, look, b, scene.open == Some(i));
        }
        self.search_field(gpu, &l.search, scene);
    }

    /// The usage window's search: a well like the Settings window's, its
    /// magnifier lit while it has the keyboard or the cursor.
    unsafe fn search_field(&self, gpu: &Gpu, r: &Rect, scene: &UsageScene) {
        let radius = 8.0;
        self.sunk(gpu, r, radius, theme::well());
        let focused = scene.search.as_ref().is_some_and(|f| f.focused);
        if focused {
            self.stroke_rounded(
                &r.inset(0.5),
                radius,
                theme::working().with_alpha(0.55),
                1.0,
            );
        }
        let ink = if focused || scene.hot == UsageHit::Search {
            theme::text()
        } else {
            theme::text_dim()
        };
        self.icon(
            &gpu.icon_small,
            ink,
            '\u{E721}',
            Rect::new(r.x + 9.0, r.y + 1.0, 16.0, r.h),
        );
        if let Some(f) = &scene.search {
            self.field_text(gpu, f, &layout::search_inner(r));
        }
    }

    /// A portal of `c` centred on `at` with radii `r`: an oval with light
    /// turning inward on rings inside it, `speck` the size of that light.
    unsafe fn portal_oval(
        &self,
        (cx, cy): (f32, f32),
        (rx, ry): (f32, f32),
        c: Color,
        bright: f32,
        spin: f32,
        speck: f32,
    ) {
        if rx <= 0.5 {
            return;
        }
        // The portal's own light, faint, under the specks turning in it.
        self.emit(shine::Emitter::Dot {
            x: cx,
            y: cy,
            radius: rx * 0.8,
            c: c.fade(0.25 * bright),
        });
        let oval = |k: f32, c: Color| {
            self.brush.SetColor(&color(c));
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: rx * k,
                    radiusY: ry * k,
                },
                self.brush,
            );
        };
        let black = Color::rgb(0);
        oval(1.0, c.fade(bright));
        oval(0.82, c.mix(black, 0.45).fade(bright));
        oval(0.5, c.mix(black, 0.75).fade(bright));
        // Specks on three rings, each ring turning faster than the one
        // outside it, as into a whirlpool.
        for ring in 0..3 {
            let k = 0.85 - ring as f32 * 0.25;
            let turn = spin * (2.0 + ring as f32 * 1.5);
            for i in 0..6 {
                let a = i as f32 * std::f32::consts::TAU / 6.0 + turn + ring as f32;
                let (x, y) = (cx + rx * k * a.cos(), cy + ry * k * a.sin());
                let hot = c.mix(Color::rgb(0xFFFFFF), 0.4);
                let e = D2D1_ELLIPSE {
                    point: Vector2 { X: x, Y: y },
                    radiusX: speck * 0.5,
                    radiusY: speck * 0.5,
                };
                self.brush.SetColor(&color(hot.fade(bright)));
                self.rt.FillEllipse(&e, self.brush);
                self.emit(shine::Emitter::Dot {
                    x,
                    y,
                    radius: speck * 0.5,
                    c: hot.fade(0.8 * bright),
                });
            }
        }
    }

    /// The divider that hides the tiles under the New chat row or brings
    /// them back: a hairline either side of a chevron in its middle, lit
    /// only under the cursor, so it reads as a seam and not a button.
    /// Hidden with a quest waiting on the human, the quest giver's mark
    /// stands beside the chevron.
    unsafe fn fold(&self, gpu: &Gpu, scene: &Scene, r: &Rect) {
        let (fill, ink) = theme::button_look(scene.button(Hit::Fold));
        if let Some(fill) = fill {
            self.fill_rounded(r, 5.0, fill);
        }
        let (glyph_w, call_w, apart) = (14.0, 14.0, 6.0);
        let call = if scene.quests_call { call_w } else { 0.0 };
        let left = r.x + (r.w - glyph_w - call) / 2.0;
        let right = left + glyph_w + call;
        let y = r.y + r.h / 2.0;
        let line = theme::text_dim().with_alpha(0.25);
        let (from, to) = (r.x + INNER_PAD, r.right() - INNER_PAD);
        self.fill_rounded(
            &Rect::new(from, y - 0.5, left - apart - from, 1.0),
            0.0,
            line,
        );
        self.fill_rounded(
            &Rect::new(right + apart, y - 0.5, to - right - apart, 1.0),
            0.0,
            line,
        );
        let chevron = if scene.lower_hidden {
            '\u{E70D}'
        } else {
            '\u{E70E}'
        };
        self.icon(
            &gpu.icon_small,
            ink,
            chevron,
            Rect::new(left, r.y, glyph_w, r.h),
        );
        if scene.quests_call {
            self.quest_mark(gpu, &Rect::new(left + glyph_w, r.y, call_w, r.h));
        }
    }

    /// The row a bot's earlier rounds fold into: a chevron and how many,
    /// in the lists' dim ink and lit only under the cursor, so it stands
    /// back from the tiles around it.
    unsafe fn rounds(&self, gpu: &Gpu, scene: &Scene, r: &Rect, row: &horadric_core::rounds::Row) {
        let (fill, ink) = theme::button_look(scene.button(Hit::Rounds));
        if let Some(fill) = fill {
            self.fill_rounded(r, 5.0, fill);
        }
        let chevron = if row.open { '\u{E70D}' } else { '\u{E76C}' };
        self.icon(
            &gpu.icon_small,
            ink,
            chevron,
            Rect::new(r.x + INNER_PAD - 2.0, r.y, 14.0, r.h),
        );
        let x = r.x + INNER_PAD + 14.0;
        self.text(
            &gpu.small,
            ink,
            &row.label(),
            Rect::new(x, r.y, r.right() - INNER_PAD - x, r.h),
        );
    }

    /// The gold exclamation over a quest giver's head, as the games draw
    /// it: a bar narrowing to its foot and a dot, edged in black so it
    /// stands off any surface. The font's glyph is too thin to read as one.
    unsafe fn quest_mark(&self, gpu: &Gpu, r: &Rect) {
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let (top, foot, dot) = (y - 6.5, y + 2.0, y + 4.8);
        let bar = |grow: f32| {
            [
                Vector2 {
                    X: x - 2.4 - grow,
                    Y: top - grow,
                },
                Vector2 {
                    X: x + 2.4 + grow,
                    Y: top - grow,
                },
                Vector2 {
                    X: x + 1.1 + grow,
                    Y: foot + grow,
                },
                Vector2 {
                    X: x - 1.1 - grow,
                    Y: foot + grow,
                },
            ]
        };
        let edge = Color::rgb(0x000000).with_alpha(0.75);
        for (grow, c) in [(1.0, edge), (0.0, theme::quest())] {
            self.polygon(gpu, &bar(grow), c);
            self.brush.SetColor(&color(c));
            let e = D2D1_ELLIPSE {
                point: Vector2 { X: x, Y: dot },
                radiusX: 1.6 + grow,
                radiusY: 1.6 + grow,
            };
            self.rt.FillEllipse(&e, self.brush);
        }
        let shine = Color::rgb(0xFFFFFF).with_alpha(0.45);
        self.fill_rounded(&Rect::new(x - 1.6, top + 0.6, 1.0, 3.5), 0.5, shine);
    }

    /// A filled shape through `points`.
    unsafe fn polygon(&self, gpu: &Gpu, points: &[Vector2], c: Color) {
        let Some((first, rest)) = points.split_first() else {
            return;
        };
        let Ok(path) = gpu.d2d.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = path.Open() else {
            return;
        };
        sink.BeginFigure(*first, D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLines(rest);
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        if sink.Close().is_err() {
            return;
        }
        self.brush.SetColor(&color(c));
        self.rt.FillGeometry(&path, self.brush, None);
    }

    /// A setting's row: its name, its value, and either the chevron of the
    /// list it drops or the slider under it.
    unsafe fn setting(
        &self,
        gpu: &Gpu,
        m: &Metrics,
        row: &SettingRow,
        look: &SettingLook,
        b: Button,
        open: bool,
    ) {
        let b = if open { Button::Hover } else { b };
        let pad = m.setting_pad;
        let inner = Rect::new(
            row.line.x + pad,
            row.line.y,
            row.line.w - 2.0 * pad,
            row.line.h,
        );
        let ink = if look.value == "Default" {
            theme::text_dim()
        } else {
            theme::text()
        };
        let Some(track) = row.track else {
            if let (Some(fill), _) = theme::button_look(b) {
                self.fill_rounded(&row.rect.inset(3.0), 8.0, fill);
            }
            self.text(&gpu.small, theme::text_dim(), look.label, inner);
            if !look.list {
                self.text(&gpu.small_right, ink, &look.value, inner);
                return;
            }
            let chevron = 12.0;
            let glyph = if open { '\u{E70E}' } else { '\u{E70D}' };
            self.icon(
                &gpu.icon_small,
                theme::text_dim(),
                glyph,
                Rect::new(inner.right() - chevron, inner.y + 1.0, chevron, inner.h),
            );
            let value_r = Rect::new(inner.x, inner.y, inner.w - chevron - 6.0, inner.h);
            self.text(&gpu.small_right, ink, &look.value, value_r);
            return;
        };
        self.text(&gpu.small, theme::text_dim(), look.label, inner);
        self.text(&gpu.small_right, ink, &look.value, inner);
        let (stop, n) = look.stop.unwrap_or((0, 1));
        self.slider(gpu, &track, stop, n, b);
    }

    /// A fader: a slot cut into the plate with a notch at each stop, the
    /// ones up to the knob lit, and a small key riding in it. The cursor
    /// lifts the key as it does every other.
    unsafe fn slider(&self, gpu: &Gpu, track: &Rect, stop: usize, n: usize, b: Button) {
        let cy = track.y + track.h / 2.0;
        let slot = Rect::new(track.x - 3.0, cy - 2.5, track.w + 6.0, 5.0);
        self.sunk(gpu, &slot, 2.5, theme::well());
        let knob_x = layout::slider_x(track, n, stop);
        if stop > 0 {
            let lit = Rect::new(track.x, cy - 1.0, knob_x - track.x, 2.0);
            self.fill_rounded(&lit, 1.0, theme::text_dim().fade(0.8));
        }
        for i in 0..n {
            let x = layout::slider_x(track, n, i);
            let c = if i <= stop && stop > 0 {
                theme::text()
            } else {
                theme::lamp_off().mix(theme::text_dim(), 0.3)
            };
            let notch = Rect::new(x - 1.0, cy + 5.0, 2.0, 3.0);
            self.fill_rounded(&notch, 1.0, c);
        }
        let depth = match b {
            Button::Idle => 0.5,
            Button::Hover => 0.8,
            Button::Pressed => 0.2,
        };
        let knob = Rect::new(knob_x - KNOB_R, cy - KNOB_R, 2.0 * KNOB_R, 2.0 * KNOB_R);
        self.key(gpu, &knob, KNOB_R, theme::surface(), depth, 1.0);
    }

    /// The Settings window: its name and cross on a bar cut off by a
    /// groove, the sections down the left with the one picked latched
    /// down, and its rows in a group drawn as the usage window's are. A
    /// switch has a lamp beside its word.
    unsafe fn settings(&self, gpu: &Gpu, m: &Metrics, scene: &SettingsScene) {
        let l = scene.layout;
        self.plate(m, l.size);
        let t = &l.title;
        let name = Rect::new(m.pad + 4.0, t.y, t.w / 2.0, t.h);
        self.text(&gpu.body, theme::text(), "Settings", name);
        let (fill, ink) = theme::button_look(scene.button(SettingsHit::Close));
        if let Some(fill) = fill {
            self.fill_rounded(&l.close, 6.0, fill);
        }
        self.icon(&gpu.icon_small, ink, '\u{E711}', l.close);
        self.groove(m.pad, l.size.0 - m.pad, t.bottom());

        for (i, (r, name)) in l.sections.iter().zip(scene.sections).enumerate() {
            let r = r.inset(2.0);
            let picked = Some(i) == scene.section;
            let b = scene.button(SettingsHit::Section(i));
            // Lit as well as latched: a theme with no depth shows only the
            // fill.
            if picked {
                self.fill_rounded(&r, 8.0, theme::hover_fill());
                self.latched(gpu, &r, 8.0, 1.0);
            } else if let (Some(fill), _) = theme::button_look(b) {
                self.fill_rounded(&r, 8.0, fill);
            }
            let ink = if picked || b != Button::Idle {
                theme::text()
            } else {
                theme::text_dim()
            };
            let label = Rect::new(r.x + 12.0, r.y, r.w - 24.0, r.h);
            self.text(&gpu.small, ink, name, label);
        }

        let f = &l.search;
        self.sunk(gpu, f, 8.0, theme::well());
        let inner = Rect::new(f.x + 30.0, f.y, f.w - 40.0, f.h);
        self.icon(
            &gpu.icon_small,
            theme::text_dim(),
            '\u{E721}',
            Rect::new(f.x + 8.0, f.y + 1.0, 16.0, f.h),
        );
        if scene.search.is_empty() && !scene.typing {
            self.text(&gpu.small, theme::legend(), "Search", inner);
            self.text(&gpu.small_right, theme::legend(), "Ctrl+F", inner);
        } else {
            self.text(&gpu.small, theme::text(), scene.search, inner);
        }
        if scene.typing {
            let x = inner.x + self.measure(gpu, &gpu.small, scene.search) + 1.0;
            let caret = Rect::new(x.min(inner.right()), f.y + 8.0, 1.5, f.h - 16.0);
            self.fill_rounded(&caret, 0.5, theme::text());
        }

        let h = &l.heading;
        let heading = Rect::new(h.x + 4.0, h.y, h.w - 8.0, h.h);
        self.text(&gpu.small, theme::legend(), scene.heading, heading);
        self.group(&l.group, m.tile_radius);
        // Rows scrolled past the box's edges are cut off at them.
        self.rt.PushAxisAlignedClip(
            &rect(&l.group.inset(1.0)),
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
        let none: Vec<Rect> = Vec::new();
        for (i, (row, look)) in l.rows.iter().zip(scene.rows).enumerate() {
            let parts = l.parts.get(i).unwrap_or(&none);
            // An opened item's rows stand on a shade of their own, with no
            // groove between them.
            let inside = i > 0 && look.nested && scene.rows[i - 1].nested;
            if look.nested {
                let r = &row.rect;
                let shade = Rect::new(r.x + 6.0, r.y, r.w - 12.0, r.h);
                self.fill_rounded(&shade, 4.0, theme::well().with_alpha(0.45));
            }
            if i > 0 && !inside {
                let r = &row.rect;
                self.groove(r.x + m.setting_pad, r.right() - m.setting_pad, r.y);
            }
            match scene.focus {
                Some((f, p)) if f == i && look.control_in_parts() => {
                    if let Some(r) = parts.get(p) {
                        self.stroke_rounded(&r.inset(-2.0), 9.0, theme::text_dim(), 1.5);
                    }
                }
                Some((f, _)) if f == i => {
                    self.stroke_rounded(&row.rect.inset(2.0), 8.0, theme::text_dim(), 1.5);
                }
                _ => {}
            }
            let indent = if look.nested {
                layout::SETTINGS_INDENT
            } else {
                0.0
            };
            let text_r = {
                let r = &row.line;
                Rect::new(
                    r.x + m.setting_pad + indent,
                    r.y,
                    r.w - 2.0 * m.setting_pad - indent,
                    r.h,
                )
            };
            match look.control {
                Control::Note => {
                    self.text(&gpu.small, theme::legend(), &look.value, text_r);
                    continue;
                }
                Control::Error => {
                    self.text(&gpu.small, theme::error(), &look.value, text_r);
                    continue;
                }
                Control::Fold(open) | Control::Item(open) => {
                    let fold = matches!(look.control, Control::Fold(_));
                    let b = scene.button(SettingsHit::Row(i));
                    if let (Some(fill), _) = theme::button_look(b) {
                        self.fill_rounded(&row.rect.inset(3.0), 8.0, fill);
                    }
                    let chevron = 12.0;
                    let glyph = match (fold, open) {
                        (true, true) => '\u{E70D}',
                        (true, false) => '\u{E76C}',
                        (false, true) => '\u{E70E}',
                        (false, false) => '\u{E70D}',
                    };
                    if fold {
                        let at = Rect::new(text_r.x, text_r.y + 1.0, chevron, text_r.h);
                        self.icon(&gpu.icon_small, theme::text_dim(), glyph, at);
                        let name = Rect::new(
                            text_r.x + chevron + 8.0,
                            text_r.y,
                            text_r.w - chevron - 8.0,
                            text_r.h,
                        );
                        self.text(&gpu.small_bold, theme::text(), &look.label, name);
                        self.text(&gpu.small_right, theme::legend(), &look.value, text_r);
                    } else {
                        let at =
                            Rect::new(text_r.right() - chevron, text_r.y + 1.0, chevron, text_r.h);
                        self.icon(&gpu.icon_small, theme::text_dim(), glyph, at);
                        self.text(&gpu.small, theme::text(), &look.label, text_r);
                        let value =
                            Rect::new(text_r.x, text_r.y, text_r.w - chevron - 8.0, text_r.h);
                        self.text(&gpu.small_right, theme::text_dim(), &look.value, value);
                    }
                    continue;
                }
                Control::Input { .. } => {
                    // Level with the field, which stands in the middle of
                    // the row. The field itself is drawn once every row
                    // is, from the scene's fields, its show key after it.
                    let r = &row.rect;
                    let name = Rect::new(text_r.x, r.y, layout::SETTINGS_LABEL_W - 8.0, r.h);
                    self.text(&gpu.small, theme::text_dim(), &look.label, name);
                    continue;
                }
                Control::Buttons | Control::Segments(_) | Control::Removable => {
                    let picked = match look.control {
                        Control::Segments(at) => Some(at),
                        _ => None,
                    };
                    let words = if look.label.is_empty() {
                        &look.value
                    } else {
                        &look.label
                    };
                    if look.control == Control::Removable {
                        let top = Rect::new(text_r.x, row.rect.y + 4.0, text_r.w - 96.0, 20.0);
                        self.text(&gpu.small, theme::text(), &look.label, top);
                        let under = Rect::new(text_r.x, top.bottom(), top.w, 18.0);
                        self.text(&gpu.small, theme::legend(), &look.value, under);
                    } else if !words.is_empty() {
                        let ink = if look.label.is_empty() {
                            theme::legend()
                        } else {
                            theme::text_dim()
                        };
                        let first = parts.first().map_or(text_r.right(), |r| r.x);
                        let room =
                            Rect::new(text_r.x, row.rect.y, first - text_r.x - 8.0, row.rect.h);
                        self.text(&gpu.small, ink, words, room);
                    }
                    for (j, (r, name)) in parts.iter().zip(&look.parts).enumerate() {
                        let b = scene.button(SettingsHit::Part(i, j));
                        let lit = picked == Some(j);
                        if lit {
                            self.fill_rounded(r, 7.0, theme::hover_fill());
                            self.latched(gpu, r, 7.0, 1.0);
                        } else {
                            let depth = match b {
                                Button::Idle => 0.5,
                                Button::Hover => 0.8,
                                Button::Pressed => 0.2,
                            };
                            self.key(gpu, r, 7.0, theme::surface(), depth, 1.0);
                        }
                        let ink = if lit || b != Button::Idle {
                            theme::text()
                        } else {
                            theme::text_dim()
                        };
                        let sink = if b == Button::Pressed { 1.0 } else { 0.0 };
                        let at = Rect::new(r.x + 4.0, r.y + sink, r.w - 8.0, r.h);
                        self.text(&gpu.small_centre, ink, name, at);
                    }
                    continue;
                }
                _ => {}
            }
            let b = match look.control {
                Control::Fixed => Button::Idle,
                _ => scene.button(SettingsHit::Row(i)),
            };
            let shown = SettingLook {
                label: &look.label,
                value: look.value.clone(),
                stop: None,
                list: look.control == Control::List,
            };
            self.setting(gpu, m, row, &shown, b, look.open);
            if !look.help.is_empty() && row.rect.h > row.line.h {
                let r = &row.line;
                let below = Rect::new(
                    r.x + m.setting_pad,
                    r.bottom(),
                    r.w - 2.0 * m.setting_pad,
                    row.rect.bottom() - r.bottom() - 6.0,
                );
                self.text(&gpu.small, theme::legend(), look.help, below);
            }
            if let Control::Switch(on) = look.control {
                let right = row.line.right() - m.setting_pad;
                let x = right - self.measure(gpu, &gpu.small, &look.value) - 10.0;
                let y = row.line.y + row.line.h / 2.0;
                if on {
                    self.led(x, y, theme::working());
                } else {
                    let dot = Rect::new(x - 2.5, y - 2.5, 5.0, 5.0);
                    self.fill_rounded(&dot, 2.5, theme::lamp_off().mix(theme::text_dim(), 0.3));
                }
            }
        }
        for (i, f) in &scene.fields {
            self.input(gpu, f);
            let Some(look) = scene.rows.get(*i) else {
                continue;
            };
            let (
                Control::Input {
                    secret: true,
                    shown,
                },
                Some(eye),
            ) = (look.control, l.parts.get(*i).and_then(|p| p.get(1)))
            else {
                continue;
            };
            let b = scene.button(SettingsHit::Part(*i, 1));
            if let (Some(fill), _) = theme::button_look(b) {
                self.fill_rounded(eye, 6.0, fill);
            }
            if scene.focus == Some((*i, 1)) {
                self.stroke_rounded(&eye.inset(-1.0), 7.0, theme::text_dim(), 1.5);
            }
            let ink = if shown {
                theme::text()
            } else {
                theme::text_dim()
            };
            let glyph = if shown { '\u{ED1A}' } else { '\u{E890}' };
            self.icon(&gpu.icon_small, ink, glyph, *eye);
        }
        self.rt.PopAxisAlignedClip();
        // Rows that do not fit: a thin thumb says how far down they are.
        if let (Some(first), true) = (l.rows.first(), l.overflow > 0.0) {
            let g = &l.group;
            let scrolled = (g.y + 4.0 - first.rect.y).clamp(0.0, l.overflow);
            let track = g.h - 12.0;
            let thumb = (track * g.h / (g.h + l.overflow)).max(24.0);
            let y = g.y + 6.0 + (track - thumb) * scrolled / l.overflow;
            let bar = Rect::new(g.right() - 6.0, y, 3.0, thumb);
            self.fill_rounded(&bar, 1.5, theme::text_dim().fade(0.5));
        }
    }

    /// A setting's list, on a plate of its own: when a pick takes hold,
    /// then the values, the one in use lit.
    unsafe fn dropdown(&self, gpu: &Gpu, m: &Metrics, scene: &DropdownScene) {
        let l = scene.layout;
        self.plate(m, l.size);
        let pad = m.setting_pad - m.menu_pad + 4.0;
        let n = l.note;
        self.text(
            &gpu.small,
            theme::legend(),
            scene.note,
            Rect::new(n.x + pad, n.y, n.w - 2.0 * pad, n.h),
        );
        for (i, (r, label)) in l.items.iter().zip(scene.items).enumerate() {
            let b = layout::button(Some(i), scene.hot, scene.pressed.map(Some));
            if let (Some(fill), _) = theme::button_look(b) {
                self.fill_rounded(&r.inset(1.0), 7.0, fill);
            }
            let current = i == scene.current;
            let cy = r.y + r.h / 2.0;
            if current {
                self.led(r.x + pad + 3.0, cy, theme::text());
            }
            let ink = if current || b == Button::Hover {
                theme::text()
            } else {
                theme::text_dim()
            };
            let text = Rect::new(r.x + pad + 14.0, r.y, r.w - 2.0 * pad - 14.0, r.h);
            self.text(&gpu.small, ink, label, text);
        }
    }

    /// The pages the address field suggests, on a plate of their own like
    /// a menu: each one's title, then its address fainter, the one the
    /// arrows or the mouse are on lit.
    unsafe fn suggest(&self, gpu: &Gpu, m: &Metrics, scene: &SuggestScene) {
        let l = scene.layout;
        self.plate(m, l.size);
        for (i, (r, (title, url))) in l.rows.iter().zip(scene.rows).enumerate() {
            let lit = scene.chosen == Some(i) || scene.hot == Some(i);
            if lit {
                self.fill_rounded(&r.inset(1.0), 7.0, theme::hover_fill());
            }
            let ink = if lit {
                theme::text()
            } else {
                theme::text_dim().mix(theme::text(), 0.35)
            };
            let pad = 12.0;
            let mut inner = Rect::new(r.x + pad, r.y, r.w - 2.0 * pad, r.h);
            // Every row keeps the picture's room, so the titles line up.
            let side = 16.0;
            if let Some(icon) = scene.icons.get(i).and_then(Option::as_ref) {
                let at = Rect::new(inner.x, r.y + (r.h - side) / 2.0, side, side);
                crate::favicon::draw(self.rt, icon, rect(&at));
            }
            inner.x += side + 10.0;
            inner.w -= side + 10.0;
            let address = horadric_core::history::bare(url).trim_end_matches('/');
            if title.is_empty() {
                self.text(&gpu.small, ink, address, inner);
                continue;
            }
            let w = self.measure(gpu, &gpu.small, title).min(inner.w * 0.6);
            self.text(
                &gpu.small,
                ink,
                title,
                Rect::new(inner.x, inner.y, w, inner.h),
            );
            let x = inner.x + w + 14.0;
            let rest = Rect::new(x, inner.y, inner.right() - x, inner.h);
            self.text(&gpu.small, theme::legend(), address, rest);
        }
    }

    /// The conversations a search found, on a plate of their own like the
    /// address field's suggestions: each one's title in bold with its
    /// project and age to the right, the words it was found by under it,
    /// and the one the keys or the mouse are on lit.
    unsafe fn finder(&self, gpu: &Gpu, m: &Metrics, scene: &FinderScene) {
        let l = scene.layout;
        self.plate(m, l.size);
        if scene.rows.is_empty() {
            let n = l.note;
            let at = Rect::new(n.x + 12.0, n.y, n.w - 24.0, n.h);
            self.text(&gpu.small, theme::legend(), scene.note, at);
            return;
        }
        let pad = 12.0;
        for (i, (r, row)) in l.rows.iter().zip(scene.rows).enumerate() {
            let lit = scene.chosen == Some(i);
            if lit {
                self.fill_rounded(&r.inset(1.0), 7.0, theme::hover_fill());
            }
            let ink = if lit {
                theme::text()
            } else {
                theme::text_dim().mix(theme::text(), 0.5)
            };
            let inner = Rect::new(r.x + pad, r.y + 5.0, r.w - 2.0 * pad, r.h - 10.0);
            let top = Rect::new(inner.x, inner.y, inner.w, 20.0);
            let under = Rect::new(inner.x, top.bottom(), inner.w, inner.h - top.h);
            let mut meta_w = self.measure(gpu, &gpu.small, &row.meta).min(inner.w * 0.45);
            if row.held {
                // A lamp, as a checked menu line has, says a tile holds it.
                let cy = top.y + top.h / 2.0;
                self.led(inner.right() - meta_w - 9.0, cy, theme::text());
                meta_w += 16.0;
            }
            self.text(&gpu.small_right, theme::legend(), &row.meta, top);
            let title = Rect::new(top.x, top.y, inner.w - meta_w - 14.0, top.h);
            self.text(&gpu.small_bold, ink, &row.title, title);
            self.text(
                &gpu.small,
                theme::text_dim().fade(0.85),
                &row.snippet,
                under,
            );
        }
        // Where the view is in a list longer than the window.
        let shown = l.rows.len();
        if scene.total > shown {
            let first = l.rows[0];
            let track = shown as f32 * FINDER_ROW_H;
            let total = scene.total as f32;
            let thumb_h = (track * shown as f32 / total).max(12.0);
            let thumb_y = first.y + (track - thumb_h) * scene.top as f32 / (total - shown as f32);
            self.fill_rounded(
                &Rect::new(first.right() - 1.0, thumb_y, 3.0, thumb_h),
                1.5,
                theme::text_dim().with_alpha(0.5),
            );
        }
    }

    /// A menu, on a plate of its own like a setting's list: each line lit
    /// under the mouse, a lamp beside a checked one, a chevron on one that
    /// opens more, and grooves between the groups.
    unsafe fn menu(&self, gpu: &Gpu, m: &Metrics, scene: &MenuScene) {
        let l = scene.layout;
        self.plate(m, l.size);
        let v = l.view;
        self.rt
            .PushAxisAlignedClip(&rect(&v), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        for (i, (r, line)) in l.lines.iter().zip(scene.lines).enumerate() {
            let r = Rect::new(r.x, r.y - scene.scroll, r.w, r.h);
            if r.bottom() < v.y || r.y > v.bottom() {
                continue;
            }
            if line.separator {
                let y = (r.y + r.h / 2.0).floor();
                self.groove(r.x + 10.0, r.right() - 10.0, y);
                continue;
            }
            let lit = line.enabled && (scene.hot == Some(i) || line.open);
            if lit {
                self.fill_rounded(&r.inset(1.0), 7.0, theme::hover_fill());
            }
            let ink = if !line.enabled {
                theme::legend().fade(0.7)
            } else if lit {
                theme::text()
            } else {
                theme::text_dim().mix(theme::text(), 0.35)
            };
            let cy = r.y + r.h / 2.0;
            if line.checked {
                self.led(r.x + layout::MENU_TEXT_X / 2.0, cy, theme::text());
            }
            let right = r.right() - layout::MENU_ARROW_W;
            let text = Rect::new(
                r.x + layout::MENU_TEXT_X,
                r.y,
                right - r.x - layout::MENU_TEXT_X,
                r.h,
            );
            // A label too long for the menu gives way to its detail.
            let room = if line.detail.is_empty() {
                text.w
            } else {
                text.w - line.detail_w - 16.0
            };
            let face = if line.bold {
                &gpu.small_bold
            } else {
                &gpu.small
            };
            self.text(
                face,
                ink,
                line.label,
                Rect::new(text.x, text.y, room, text.h),
            );
            if !line.detail.is_empty() {
                let faint = if line.enabled {
                    theme::legend()
                } else {
                    theme::legend().fade(0.6)
                };
                self.text(&gpu.small_right, faint, line.detail, text);
            }
            if line.sub {
                let at = Rect::new(right, r.y, layout::MENU_ARROW_W, r.h);
                self.icon(&gpu.icon_small, ink, '\u{E76C}', at);
            }
        }
        self.rt.PopAxisAlignedClip();
    }

    /// The stage's caption: the top of the faceplate, its seam and light
    /// carried on from the plate below, with the project's lamp and name,
    /// what its session is doing, and the window's keys.
    unsafe fn caption(&self, gpu: &Gpu, scene: &CaptionScene) {
        let (w, h) = scene.size;
        self.rt.Clear(Some(&color(scene.bottom)));
        self.fill_gradient(
            &Rect::new(0.0, 0.0, w, h),
            (0.0, h),
            &[(0.0, scene.top), (1.0, scene.bottom)],
        );
        // The seam as the plate cuts it with GDI, which has no alpha: a dark
        // line with a lit one under it along the top, dark down the sides.
        let s = scene.seam;
        let black = Color::rgb(0);
        let white = Color::rgb(0xFFFFFF);
        let dark = theme::window_bg().mix(black, 0.5);
        let light = theme::window_bg().mix(white, 0.05);
        self.fill_rounded(
            &Rect::new(s + 1.0, s + 1.0, w - 2.0 * s - 2.0, 1.0),
            0.0,
            light,
        );
        self.fill_rounded(&Rect::new(s, s, w - 2.0 * s, 1.0), 0.0, dark);
        self.fill_rounded(&Rect::new(s, s, 1.0, h - s), 0.0, dark);
        self.fill_rounded(&Rect::new(w - s - 1.0, s, 1.0, h - s), 0.0, dark);

        let l = scene.layout;
        let quiet = |c: Color| if scene.active { c } else { c.fade(0.6) };
        let name_w = self
            .layout(gpu, &gpu.name, scene.project, l.title)
            .map(|t| text_size(&t).0.ceil())
            .unwrap_or(0.0)
            .min(l.title.w);
        let name = Rect::new(l.title.x, l.title.y, name_w, l.title.h);
        self.text(&gpu.name, quiet(theme::text()), scene.project, name);
        // A session named after the folder says nothing the name does not.
        if !scene.detail.is_empty() && scene.detail != scene.project {
            let x = name.right() + 12.0;
            let rest = Rect::new(x, l.title.y, l.title.right() - x, l.title.h);
            self.text(&gpu.small, quiet(theme::text_dim()), scene.detail, rest);
        }

        self.portal_key(gpu, scene, &quiet);

        let restore = if scene.maximized {
            '\u{E923}'
        } else {
            '\u{E922}'
        };
        let keys = [
            (CaptionHit::Min, l.min, '\u{E921}'),
            (CaptionHit::Max, l.max, restore),
            (CaptionHit::Close, l.close, '\u{E8BB}'),
        ];
        for (which, r, glyph) in keys {
            let b = layout::button(Some(which), scene.hot, scene.pressed.map(Some));
            let close = which == CaptionHit::Close;
            let ink = match b {
                Button::Idle => quiet(theme::text_dim()),
                Button::Hover if close => white,
                Button::Hover => theme::text(),
                Button::Pressed if close => white.fade(0.8),
                Button::Pressed => theme::text_dim(),
            };
            let fill = match b {
                Button::Idle => None,
                Button::Hover if close => Some(theme::error().mix(black, 0.15)),
                Button::Pressed if close => Some(theme::error().mix(black, 0.35)),
                _ => theme::button_look(b).0,
            };
            if let Some(f) = fill {
                self.fill_rounded(&r, 7.0, f);
            }
            self.icon(&gpu.icon_small, ink, glyph, r);
        }
    }

    /// Town Portal's key: a pill with the art and a word. Closed, a rolled
    /// scroll on the plate's own grey; open, a blue portal on blue glass,
    /// swirling while a phone is through.
    unsafe fn portal_key(&self, gpu: &Gpu, scene: &CaptionScene, quiet: &dyn Fn(Color) -> Color) {
        let r = scene.layout.portal;
        if r.x < scene.layout.title.x {
            return;
        }
        let b = layout::button(Some(CaptionHit::Portal), scene.hot, scene.pressed.map(Some));
        let open = scene.portal.is_open();
        let o = if open { scene.opened } else { 0.0 };
        let bright = match scene.portal {
            PortalLook::Closed => 0.0,
            PortalLook::Opening => 0.45,
            PortalLook::Open => 0.85,
            PortalLook::Phones(_) => 1.0,
        };
        let white = Color::rgb(0xFFFFFF);
        let grey = theme::window_bg().mix(white, 0.06);
        let glass = theme::window_bg().mix(PORTAL_BLUE, 0.12 + 0.1 * bright);
        let mut fill = grey.mix(glass, o);
        let mut rim = theme::text_dim()
            .fade(0.35)
            .mix(PORTAL_BLUE.fade(0.4 + 0.4 * bright), o);
        match b {
            Button::Hover => {
                fill = fill.mix(white, 0.06);
                rim = rim.mix(white, 0.2);
            }
            Button::Pressed => fill = fill.mix(Color::rgb(0), 0.2),
            Button::Idle => {}
        }
        self.fill_rounded(&r, r.h / 2.0, quiet(fill));
        self.stroke_rounded(&r.inset(0.5), r.h / 2.0, quiet(rim), 1.0);

        let (cx, cy) = (r.x + 18.0, r.y + r.h / 2.0);
        if o < 1.0 {
            self.scroll_art((cx, cy), 1.0 - o);
        }
        if o > 0.0 {
            let spin = if scene.portal.swirls() {
                scene.spin
            } else {
                0.0
            };
            let c = quiet(PORTAL_BLUE);
            self.portal_oval((cx, cy), (6.5 * o, 10.0 * o), c, bright * o, spin, 1.6);
        }

        let ink = match (b, open) {
            (Button::Idle, false) => quiet(theme::text_dim()),
            (Button::Idle, true) => quiet(theme::text().mix(PORTAL_BLUE, 0.35)),
            _ => theme::text(),
        };
        let left = r.x + 34.0;
        let text = Rect::new(left, r.y, r.right() - 10.0 - left, r.h);
        self.text(&gpu.small, ink, &scene.portal.label(), text);
    }

    /// A town portal scroll, rolled, `k` of it showing: parchment between
    /// two rolls, tied with a blue band.
    unsafe fn scroll_art(&self, (cx, cy): (f32, f32), k: f32) {
        let w = 8.0 * k;
        let ink = |c: u32| Color::rgb(c).fade(k);
        let roll = 2.0 + 2.0 * k;
        let body = Rect::new(cx - w, cy - 4.0, w * 2.0, 8.0);
        self.fill_rounded(&body, 1.5, ink(0xD9C59C));
        let left = Rect::new(cx - w - roll + 1.0, cy - 6.0, roll, 12.0);
        let right = Rect::new(cx + w - 1.0, cy - 6.0, roll, 12.0);
        self.fill_rounded(&left, 2.0, ink(0xA4865A));
        self.fill_rounded(&right, 2.0, ink(0xA4865A));
        let band = Rect::new(cx - 1.5, cy - 4.5, 3.0, 9.0);
        self.fill_rounded(&band, 1.0, ink(0x3D7DDB));
    }

    /// A notification: a lamp in its tone by the title, the text under it,
    /// and a cross that shows while the mouse is on it.
    /// Three runes and the words. Listening, the runes light with the
    /// voice, the one under the loudest lit last, and a slow wave runs
    /// through them so a quiet room still shows it is listening. Writing,
    /// they are cut again one after another, round and round.
    unsafe fn dictation(&self, scene: &DictationScene) {
        const RUNES: [usize; 3] = [2, 7, 10];
        let (_, h) = scene.size;
        let mid = h / 2.0;
        for (i, &rune) in RUNES.iter().enumerate() {
            let at = (18.0 + i as f32 * 15.0, mid);
            let k = i as f32 / RUNES.len() as f32;
            if scene.writing {
                let drawn = (scene.t * 0.9 - k).rem_euclid(1.0) * 1.4;
                self.rune(rune, at, 13.0, theme::working(), drawn.min(1.0));
            } else {
                let wave = 0.5 + 0.5 * (scene.t * 2.4 - k * 2.0).sin();
                let voice = ((scene.level * 1.25 - k * 0.6) / 0.4).clamp(0.0, 1.0);
                let lit = (0.15 + 0.2 * wave).max(voice);
                let ink = theme::text_dim().mix(theme::working(), lit);
                self.rune(rune, at, 13.0, ink.fade(0.45 + 0.55 * lit), 1.0);
            }
        }
        let x = 18.0 + RUNES.len() as f32 * 15.0 + 4.0;
        let (_, th) = text_size(scene.text);
        let ink = if scene.heard {
            theme::text()
        } else {
            theme::text_dim()
        };
        self.draw_layout(
            scene.text,
            ink,
            Rect::new(x, mid - th / 2.0, scene.size.0 - x - 12.0, th),
        );
    }

    unsafe fn toast(&self, gpu: &Gpu, m: &Metrics, scene: &ToastScene) {
        let l = scene.layout;
        self.plate(m, l.size);
        self.led(l.lamp.0, l.lamp.1, scene.tone);
        self.text(&gpu.name, theme::text(), scene.title, l.title);
        if let Some(text) = scene.text {
            self.rt
                .PushAxisAlignedClip(&rect(&l.text), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.draw_layout(text, theme::text_dim(), l.text);
            self.rt.PopAxisAlignedClip();
        }
        if scene.hover {
            let b = if scene.close_hot {
                Button::Hover
            } else {
                Button::Idle
            };
            let (fill, ink) = theme::button_look(b);
            if let Some(fill) = fill {
                self.fill_rounded(&l.close, 6.0, fill);
            }
            self.icon(&gpu.icon_small, ink, '\u{E711}', l.close);
        }
    }

    /// The catch-up: its title, then each project's name engraved over
    /// its lines, a lamp by each in the colour of what it asks of you, dark
    /// for what simply happened.
    unsafe fn catchup(&self, gpu: &Gpu, m: &Metrics, scene: &CatchupScene) {
        let l = scene.layout;
        self.plate(m, l.size);
        self.text(&gpu.title, theme::text(), scene.title, l.title);
        self.text(&gpu.small, theme::text_dim(), scene.sub, l.sub);
        for (i, (row, look)) in l.rows.iter().zip(scene.rows).enumerate() {
            match *row {
                CatchupRow::Heading(r) => {
                    self.text_spaced(gpu, &gpu.chip, theme::legend(), look.text, 1.2, r);
                }
                CatchupRow::Line {
                    rect: r,
                    lamp,
                    text,
                    detail,
                    age,
                } => {
                    let hot = scene.hot == Some(i);
                    if hot {
                        self.fill_rounded(&r.inset(1.0), 7.0, theme::hover_fill());
                    }
                    self.led(lamp.0, lamp.1, look.tone.unwrap_or(theme::lamp_off()));
                    let ink = if look.tone.is_some() || hot {
                        theme::text()
                    } else {
                        theme::text_dim().mix(theme::text(), 0.35)
                    };
                    let text = if look.background {
                        let room = Rect::new(text.x, text.y, text.w - MARK_W, text.h);
                        // The mark goes right after the words, not at the
                        // far end of the room they may have.
                        let fits = self.measure(gpu, &gpu.name, look.text).min(room.w);
                        let mark = Rect::new(text.x + fits + 2.0, text.y, MARK_W, text.h);
                        self.icon(
                            &gpu.icon_small,
                            theme::legend(),
                            theme::BACKGROUND_ICON,
                            mark,
                        );
                        room
                    } else {
                        text
                    };
                    self.text(&gpu.name, ink, look.text, text);
                    if let Some(d) = detail {
                        self.text(&gpu.small, theme::text_dim(), look.detail, d);
                    }
                    self.text(&gpu.small_right, theme::legend(), look.age, age);
                }
                CatchupRow::Field(_) => {}
            }
        }
        for f in &scene.fields {
            self.input(gpu, f);
        }
        if let Some(r) = l.more {
            self.text(&gpu.small, theme::legend(), scene.more, r);
        }
        let b = if scene.close_hot {
            Button::Hover
        } else {
            Button::Idle
        };
        let (fill, ink) = theme::button_look(b);
        if let Some(fill) = fill {
            self.fill_rounded(&l.close, 6.0, fill);
        }
        self.icon(&gpu.icon_small, ink, '\u{E711}', l.close);
    }

    /// A dialog: a lamp in its tone by the title, the text, and a key for
    /// each answer, the one Enter presses ringed like a focused field.
    unsafe fn dialog(&self, gpu: &Gpu, m: &Metrics, scene: &DialogScene) {
        let l = scene.layout;
        self.plate(m, l.size);
        self.led(l.lamp.0, l.lamp.1, scene.tone);
        self.text(&gpu.title, theme::text(), scene.title, l.title);
        self.draw_layout(scene.text, theme::text_dim(), l.text);
        let button = |h: Option<DialogHit>| match h {
            Some(DialogHit::Button(i)) => Some(i),
            _ => None,
        };
        let (hot, pressed) = (button(scene.hot), button(scene.pressed));
        for (i, (r, label)) in l.buttons.iter().zip(scene.buttons).enumerate() {
            let b = layout::button(Some(i), hot, pressed.map(Some));
            let depth = match b {
                Button::Idle => 0.5,
                Button::Hover => 0.8,
                Button::Pressed => 0.2,
            };
            let radius = 8.0;
            self.key(gpu, r, radius, theme::surface(), depth, 1.0);
            let focused = i == scene.focus;
            if focused {
                self.stroke_rounded(
                    &r.inset(0.5),
                    radius,
                    theme::working().with_alpha(0.55),
                    1.0,
                );
            }
            let ink = if focused || b == Button::Hover {
                theme::text()
            } else {
                theme::text_dim()
            };
            let sink = if b == Button::Pressed { 1.0 } else { 0.0 };
            let at = Rect::new(r.x, r.y + sink, r.w, r.h);
            self.text(&gpu.small_centre, ink, label, at);
        }
        if let (Some((boxed, at)), Some((label, ticked))) = (l.check, scene.check) {
            let lit = scene.hot == Some(DialogHit::Check);
            // A small well sunk into the plate, as a field is, lit when
            // ticked.
            self.sunk(gpu, &boxed, 4.0, theme::well());
            if lit {
                self.stroke_rounded(
                    &boxed.inset(0.5),
                    4.0,
                    theme::working().with_alpha(0.55),
                    1.0,
                );
            }
            if ticked {
                self.fill_rounded(&boxed.inset(4.0), 2.0, theme::working());
            }
            let ink = if lit || ticked {
                theme::text()
            } else {
                theme::text_dim()
            };
            self.text(&gpu.small, ink, label, at);
        }
        if let (Some(note), Some(at)) = (scene.note, layout::dialog_note(l)) {
            self.text(&gpu.small, theme::text_dim(), note, at);
        }
    }

    /// The input: its title and what it asks on the plate, each field a
    /// well sunk into it, and under them which keys do what.
    unsafe fn ask(&self, gpu: &Gpu, m: &Metrics, scene: &AskScene) {
        let l = scene.layout;
        self.plate(m, l.size);
        self.text(&gpu.title, theme::text(), scene.title, l.title);
        self.draw_layout(scene.prompt, theme::text_dim(), l.prompt);
        if let Some(r) = l.notes_label {
            self.text_spaced(gpu, &gpu.chip, theme::legend(), scene.notes_label, 1.2, r);
        }
        for f in &scene.fields {
            self.input(gpu, f);
        }
        for (i, (r, (label, detail))) in l.list.iter().zip(scene.list).enumerate() {
            let lit = scene.picked == Some(i);
            if lit {
                self.fill_rounded(&r.inset(1.0), 7.0, theme::hover_fill());
            }
            let ink = if lit {
                theme::text()
            } else {
                theme::text_dim()
            };
            let glyph = Rect::new(r.x + 4.0, r.y, 22.0, r.h);
            self.icon(&gpu.icon_small, ink, scene.glyph, glyph);
            let text = Rect::new(r.x + 32.0, r.y, r.w - 32.0 - 10.0, r.h);
            self.text(&gpu.small, ink, label, text);
            if !detail.is_empty() {
                self.text(&gpu.small_right, theme::legend(), detail, text);
            }
        }
        let hint = if scene.refused {
            theme::error().mix(theme::text(), 0.2)
        } else {
            theme::legend()
        };
        self.text(&gpu.small, hint, scene.hint, l.hint);
        if let Some(b) = l.browse {
            let depth = match scene.browse {
                Button::Idle => 0.5,
                Button::Hover => 0.8,
                Button::Pressed => 0.2,
            };
            self.key(gpu, &b, 8.0, theme::surface(), depth, 1.0);
            let ink = if scene.browse == Button::Hover {
                theme::text()
            } else {
                theme::text_dim()
            };
            self.text(&gpu.small_centre, ink, "Browse\u{2026}", b);
        }
    }

    unsafe fn input(&self, gpu: &Gpu, f: &FieldLook) {
        let radius = 8.0;
        self.sunk(gpu, &f.rect, radius, theme::well());
        if f.focused {
            self.stroke_rounded(
                &f.rect.inset(0.5),
                radius,
                theme::working().with_alpha(0.55),
                1.0,
            );
        }
        let mut inner = layout::ask_inner(&f.rect);
        inner.w = (inner.w - f.keep_right).max(0.0);
        self.field_text(gpu, f, &inner);
    }

    /// A field's text inside `inner`: the selection under it, the
    /// placeholder while it is empty, and the caret.
    unsafe fn field_text(&self, gpu: &Gpu, f: &FieldLook, inner: &Rect) {
        let inner = *inner;
        self.rt.PushAxisAlignedClip(
            &rect(&Rect::new(inner.x - 2.0, inner.y, inner.w + 4.0, inner.h)),
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
        let (ox, oy) = (inner.x - f.scroll.0, inner.y - f.scroll.1);
        let shade = if f.focused { 0.4 } else { 0.18 };
        for r in &f.selection {
            let r = Rect::new(ox + r.x, oy + r.y, r.w.max(3.0), r.h);
            self.fill_rounded(&r, 2.0, theme::working().with_alpha(shade));
        }
        match f.placeholder {
            Some(p) => {
                let h = if f.multiline { FIELD_LINE_H } else { inner.h };
                let at = Rect::new(inner.x, inner.y, inner.w, h);
                self.text(&gpu.body, theme::text_dim().with_alpha(0.55), p, at);
            }
            None => self.draw_layout(f.text, theme::text(), Rect::new(ox, oy, inner.w, inner.h)),
        }
        if let Some(c) = f.caret {
            let (left, right) = caret_edges(ox + c.x);
            let r = Rect::new(left, oy + c.y, right - left, c.h);
            self.fill_rounded(&r, 0.0, theme::text());
        }
        self.rt.PopAxisAlignedClip();
    }

    /// The start window: a cluster with no project yet. Its tile is drawn
    /// as the empty bay a key will fill, like the bottom plus.
    unsafe fn start(&self, gpu: &Gpu, m: &Metrics, scene: &StartScene) {
        let l = scene.layout;
        self.plate(m, l.size);
        let h = l.header;
        self.text(
            &gpu.display,
            theme::text_dim(),
            "No project open",
            Rect::new(h.x + NAME_INSET, h.y, h.w - NAME_INSET, h.h),
        );

        let r = l.open;
        let b = scene.button(StartHit::Open);
        let (_, ink) = theme::button_look(b);
        self.slot(gpu, m, &r, if b == Button::Hover { 1.0 } else { 0.0 });
        let (ix, iy) = icon_centre(&r);
        self.icon(
            &gpu.icon,
            ink,
            '\u{E8F4}',
            Rect::new(ix - 14.0, iy - 14.0, 28.0, 28.0),
        );
        let left = r.x + TILE_TEXT_X;
        let width = r.right() - INNER_PAD - left;
        let row_h = r.h / 2.0;
        self.text(
            &gpu.name,
            theme::text(),
            "Open a project",
            Rect::new(left, r.y + 5.0, width, row_h - 3.0),
        );
        self.text(
            &gpu.small,
            theme::text_dim(),
            "Pick a folder, or drop one here",
            Rect::new(left, r.y + row_h - 1.0, width, row_h - 5.0),
        );

        let (Some(b), Some(label)) = (l.recent_box, l.recent_label) else {
            return;
        };
        self.group(&b, m.tile_radius);
        let pad = INNER_PAD;
        self.text_spaced(
            gpu,
            &gpu.chip,
            theme::legend(),
            "RECENT",
            1.2,
            Rect::new(label.x + pad, label.y, label.w - 2.0 * pad, label.h),
        );
        for (i, (r, (name, place))) in l.recent.iter().zip(scene.recent).enumerate() {
            if let (Some(fill), _) = theme::button_look(scene.button(StartHit::Recent(i))) {
                self.fill_rounded(&r.inset(3.0), 8.0, fill);
            }
            let inner = Rect::new(r.x + pad, r.y, r.w - 2.0 * pad, r.h);
            let name_w = self.measure(gpu, &gpu.small, name).min(inner.w * 0.6);
            self.text(
                &gpu.small,
                theme::text(),
                name,
                Rect::new(inner.x, inner.y, name_w + 1.0, inner.h),
            );
            // Where it is only tells two projects of the same name apart,
            // so it gets the room the name leaves.
            let place_x = inner.x + name_w + 12.0;
            self.text(
                &gpu.small_right,
                theme::text_dim().with_alpha(0.7),
                place,
                Rect::new(place_x, inner.y, inner.right() - place_x, inner.h),
            );
        }
    }

    /// One limit: its name and how much is used over a bar of it, and when
    /// it starts over.
    unsafe fn limit(&self, gpu: &Gpu, r: &Rect, name: &str, limit: &Limit, now: u64) {
        let (used, left) = limit.at(now);
        let inner = Rect::new(r.x + INNER_PAD, r.y + 5.0, r.w - 2.0 * INNER_PAD, 22.0);
        self.text(&gpu.body, theme::text(), name, inner);
        let numbers = match left {
            Some(s) => format!("{}% \u{00B7} resets in {}", used.round(), format_until(s)),
            None => format!("{}%", used.round()),
        };
        self.text(&gpu.small_right, theme::text_dim(), &numbers, inner);
        let track = Rect::new(inner.x, inner.bottom() + 5.0, inner.w, 5.0);
        self.meter(&track, used / 100.0, theme::fullness_color(used), 32);
    }

    /// The light that never stops while a session works or waits, drawn
    /// fresh over the kept layer every frame.
    unsafe fn light(&self, scene: &Scene) {
        self.busy_wash(scene);
        for (i, (r, s, look)) in tiles(scene).enumerate() {
            let phase = &s.phase;
            let c = theme::phase_color(phase);
            if keycube::has_stone(s) || under_held(scene, i, &r) {
                continue;
            }
            if scene.beckons(i, s) {
                let on = motion::beacon(look.phase_age) * look.enter;
                self.lamp(&lamp_rect(&r), c, on);
                continue;
            }
            // A working lamp's surge, its context glint and every
            // hireling's rune are light, drawn by the bloom.
            if phase.is_waiting() {
                let breath = motion::waiting_breath(look.phase_age);
                let level = (0.55 + 0.45 * breath) * look.enter;
                self.lamp(&lamp_rect(&r), c, level);
            }
        }
    }

    /// Warriv's gold round the inside of the quests tile, `breath` from 0
    /// to 1, so the camp is seen moving without a word read: a rim and a
    /// softer band inside it.
    unsafe fn astir(&self, r: &Rect, radius: f32, breath: f32) {
        let gold = theme::warriv();
        self.stroke_rounded(
            &r.inset(3.0),
            radius - 3.0,
            gold.with_alpha(0.06 + 0.12 * breath),
            4.0,
        );
        self.stroke_rounded(
            &r.inset(0.75),
            radius - 0.75,
            gold.with_alpha(0.3 + 0.5 * breath),
            1.5,
        );
    }

    /// While any of its sessions works, the project's colour glows a little
    /// deeper down from the top and breathes slowly, so a busy project
    /// reads as busy from across the screen.
    unsafe fn busy_wash(&self, scene: &Scene) {
        if !scene.sessions.iter().any(|s| s.phase == Phase::Working) {
            return;
        }
        let clock = scene
            .now
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let glow = 0.5 + 0.5 * motion::breathe(clock, BUSY_BREATH);
        let (w, h) = scene.layout.size;
        let depth = 110.0f32.min(h);
        let a = scene.accent;
        let stops = [(0.0, a.with_alpha(0.1)), (1.0, a.with_alpha(0.0))];
        self.fill_rounded_gradient(&Rect::new(0.0, 0.0, w, depth), 0.0, &stops, glow);
    }

    /// The project's colour, washed faintly down from the top edge, so each
    /// cluster reads as its own project before a word is read.
    unsafe fn wash(&self, scene: &Scene) {
        let (w, h) = scene.layout.size;
        let depth = 64.0f32.min(h);
        self.fill_gradient(
            &Rect::new(0.0, 0.0, w, depth),
            (0.0, depth),
            &[
                (0.0, scene.accent.with_alpha(0.05)),
                (1.0, scene.accent.with_alpha(0.0)),
            ],
        );
    }

    unsafe fn header(&self, gpu: &Gpu, scene: &Scene) {
        let Scene {
            layout,
            name,
            town,
            collapsed,
            sessions,
            ..
        } = *scene;
        let h = layout.header;
        let header_button = scene.button(Hit::Header);
        // Out into the padding on the left so the mark is not against its
        // edge, and short of the plus, which lights up on its own.
        if let (Some(fill), _) = theme::button_look(header_button) {
            let x = h.x - 4.0;
            let r = Rect::new(x, h.y + 3.0, layout.new.x - 2.0 - x, h.h - 6.0);
            self.fill_rounded(&r, 6.0, fill);
        }

        let cy = h.y + h.h / 2.0;
        let mut name_x = h.x + NAME_INSET;
        if town {
            // Segoe Fluent's house, in the town's colour.
            self.icon(
                &gpu.icon_small,
                scene.accent,
                '\u{E80F}',
                Rect::new(name_x - 2.0, h.y, 18.0, h.h),
            );
            name_x += TOWN_MARK;
        }
        if let Some((key, name)) = scene.brother {
            // The brother's mark: its initial on a chip in its own colour,
            // the colour by key, so two of one name still differ.
            let chip = Rect::new(name_x - 2.0, cy - 8.0, 16.0, 16.0);
            self.fill_rounded(&chip, 4.0, brother_ink(key).with_alpha(0.85));
            let initial: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
            self.text(&gpu.small_centre, theme::surface(), &initial, chip);
            name_x += TOWN_MARK;
        }
        let name_w = self.measure(gpu, &gpu.display, name).min(h.w * 0.62);
        self.text(
            &gpu.display,
            theme::text(),
            name,
            Rect::new(name_x, h.y, name_w + 1.0, h.h),
        );
        // Folding is the header's click. The chevron says so where it
        // matters: under the cursor, and when folded.
        if collapsed || header_button != Button::Idle {
            let chevron = if collapsed { '\u{E76C}' } else { '\u{E70D}' };
            self.icon(
                &gpu.icon_small,
                theme::text_dim(),
                chevron,
                Rect::new(name_x + name_w + 4.0, h.y + 1.0, 14.0, h.h),
            );
        }

        let waiting = sessions.iter().filter(|s| s.phase.is_waiting()).count();
        let working = sessions
            .iter()
            .filter(|s| s.phase == Phase::Working)
            .count();
        let mut right = layout.new.x - 2.0;
        for (n, label, c) in [
            (waiting, "waiting", theme::waiting()),
            (working, "working", theme::working()),
        ] {
            if n == 0 {
                continue;
            }
            let text = format!("{n} {label}");
            let text_w = self.measure(gpu, &gpu.chip, &text) + 2.0;
            let w = text_w + 12.0;
            let x = right - w;
            if x < name_x + name_w + 20.0 {
                break;
            }
            self.led(x + 3.0, cy, c);
            let at = Rect::new(x + 12.0, cy - 9.0, text_w, 18.0);
            self.text(&gpu.chip, theme::text_dim(), &text, at);
            right = x - 10.0;
        }

        self.groove(h.x, h.right(), h.bottom() + 3.0);

        let b = scene.button(Hit::New);
        let (_, ink) = theme::button_look(b);
        let depth = match b {
            Button::Idle => 0.35,
            Button::Hover => 0.6,
            Button::Pressed => 0.1,
        };
        let cap = layout.new.inset(4.0);
        self.key(gpu, &cap, cap.h / 2.0, theme::surface(), depth, 1.0);
        self.icon(&gpu.icon_small, ink, '\u{E710}', layout.new);
    }

    /// The faceplate: matte metal, lighter at the top where the light
    /// falls, with a seam cut round it inside the window's edge.
    unsafe fn plate(&self, m: &Metrics, (w, h): (f32, f32)) {
        self.rt.Clear(Some(&color(theme::plate_bottom())));
        let all = Rect::new(0.0, 0.0, w, h);
        self.fill_gradient(
            &all,
            (0.0, h),
            &[(0.0, theme::plate_top()), (1.0, theme::plate_bottom())],
        );
        let seam = Rect::new(5.5, 5.5, w - 11.0, h - 11.0);
        self.engrave(&seam, (m.window_radius - 3.0).max(2.0));
    }

    /// A line cut into the plate: a dark groove with the light catching the
    /// edge under it.
    unsafe fn engrave(&self, r: &Rect, radius: f32) {
        let lit = Rect::new(r.x, r.y + 1.0, r.w, r.h);
        self.stroke_rounded(&lit, radius, theme::engrave_light(), 1.0);
        self.stroke_rounded(r, radius, theme::engrave_dark(), 1.0);
    }

    /// A straight groove across the plate, from `x0` to `x1` at `y`.
    unsafe fn groove(&self, x0: f32, x1: f32, y: f32) {
        self.fill_rounded(
            &Rect::new(x0, y + 1.0, x1 - x0, 1.0),
            0.0,
            theme::engrave_light(),
        );
        self.fill_rounded(&Rect::new(x0, y, x1 - x0, 1.0), 0.0, theme::engrave_dark());
    }

    /// A key standing `depth` off the plate: its face lit from above, a
    /// bevel along its top edge, its side showing below the face and its
    /// shadow falling on the plate. Near zero it is latched down.
    /// `opacity` fades the whole of it in.
    #[allow(clippy::too_many_arguments)]
    unsafe fn key(&self, gpu: &Gpu, r: &Rect, radius: f32, face: Color, depth: f32, opacity: f32) {
        let opacity = opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            return;
        }
        let d = depth.clamp(0.0, 2.5);
        let side = 1.0 + 2.5 * d;
        let shadow = theme::cast().fade(opacity * (0.35 + 0.35 * d.min(1.0)));
        self.cast(gpu, r, radius, (0.0, side + 1.5 * d), 3.0 + 6.0 * d, shadow);
        let below = Rect::new(r.x, r.y + side, r.w, r.h);
        let black = Color::rgb(0);
        self.fill_rounded(&below, radius, face.mix(black, 0.6).fade(opacity));
        let white = Color::rgb(0xFFFFFF);
        self.fill_rounded_gradient(
            r,
            radius,
            &[(0.0, face.mix(white, 0.07)), (1.0, face.mix(black, 0.1))],
            opacity,
        );
        let bevel = (1.0, 2.0);
        let shade = theme::bevel_shade().fade(0.6);
        self.inner(gpu, r, radius, bevel, theme::bevel_light(), shade, opacity);
    }

    /// Something sunk into the plate: its floor in `fill`, shade under its
    /// top edge, and the plate's lit lip along its bottom.
    unsafe fn sunk(&self, gpu: &Gpu, r: &Rect, radius: f32, fill: Color) {
        let lip = Rect::new(r.x, r.y + 1.0, r.w, r.h).inset(-0.5);
        self.stroke_rounded(&lip, radius + 0.5, theme::engrave_light(), 1.0);
        self.fill_rounded(r, radius, fill);
        let (near, far) = (theme::hollow_shade(), theme::hollow_light());
        self.inner(gpu, r, radius, (1.5, 5.0), near, far, 1.0);
    }

    /// A key latched in, level with the plate: the plate's shade falls in
    /// over its top edge and the plate's lit lip runs along its bottom, as
    /// round a bay.
    unsafe fn latched(&self, gpu: &Gpu, r: &Rect, radius: f32, opacity: f32) {
        let lip = Rect::new(r.x, r.y + 1.0, r.w, r.h).inset(-0.5);
        self.stroke_rounded(
            &lip,
            radius + 0.5,
            theme::engrave_light().fade(opacity),
            1.0,
        );
        let (near, far) = (theme::hollow_shade(), theme::hollow_light());
        self.inner(gpu, r, radius, (2.0, 6.0), near, far, opacity);
    }

    /// A screen sunk into the plate, for anything that scrolls: black
    /// glass with a faint sheen across its top.
    unsafe fn screen(&self, gpu: &Gpu, r: &Rect, radius: f32) {
        self.sunk(gpu, r, radius, theme::screen());
        let white = Color::rgb(0xFFFFFF);
        let sheen = Rect::new(r.x, r.y, r.w, (r.h * 0.4).min(60.0));
        self.fill_rounded_gradient(
            &sheen,
            radius,
            &[(0.0, white.with_alpha(0.035)), (1.0, white.with_alpha(0.0))],
            1.0,
        );
    }

    /// The plate reaching into `screen` over `bite`, which the screen's
    /// edge runs round: the plate's shade falls on the glass under its
    /// rounded inner corner as it does along the screen's top.
    unsafe fn notch(&self, gpu: &Gpu, h: f32, bite: &Rect, screen: &Rect, radius: f32) {
        let corner = radius - 4.0;
        self.masked(gpu, screen, radius, || {
            let shade = theme::hollow_shade().fade(0.6);
            let grown = bite.inset(-1.5);
            self.cast(gpu, &grown, corner + 1.5, (-0.5, 1.5), 4.0, shade);
        });
        self.masked(gpu, bite, corner, || {
            let stops = [(0.0, theme::plate_top()), (1.0, theme::plate_bottom())];
            self.fill_gradient(bite, (0.0, h), &stops);
        });
    }

    /// Draws `paint` clipped to the rounded rectangle `r`.
    unsafe fn masked(&self, gpu: &Gpu, r: &Rect, radius: f32, paint: impl FnOnce()) {
        let Ok(mask) = gpu.d2d.CreateRoundedRectangleGeometry(&rounded(r, radius)) else {
            return;
        };
        let Ok(layer) = self.rt.CreateLayer(None) else {
            return;
        };
        let params = D2D1_LAYER_PARAMETERS {
            contentBounds: rect(r),
            geometricMask: ManuallyDrop::new(mask.cast::<ID2D1Geometry>().ok()),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity: 1.0,
            opacityBrush: ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        self.rt.PushLayer(&params, &layer);
        paint();
        self.rt.PopLayer();
        drop(ManuallyDrop::into_inner(params.geometricMask));
    }

    /// A section of the plate, outlined by a groove, holding rows of
    /// labelled settings.
    unsafe fn group(&self, r: &Rect, radius: f32) {
        self.engrave(r, radius);
    }

    /// A session's lamp in its slot at `r`, burning `level` of full in `c`.
    /// Off, it is dark glass with a glint on it, so an unlit lamp still
    /// reads as a lamp. Lit, this is the glass's colour; its light is the
    /// bloom's, baked with the kept layer or drawn each frame by the shine.
    unsafe fn lamp(&self, r: &Rect, c: Color, level: f32) {
        let round = r.w / 2.0;
        let housing = r.inset(-1.5);
        let black = Color::rgb(0);
        self.fill_rounded(&housing, round + 1.5, black.with_alpha(0.55));
        if level <= 0.0 {
            self.fill_rounded(r, round, theme::lamp_off());
            let glint = Rect::new(r.x + 1.0, r.y + 2.0, r.w - 2.0, r.h * 0.3);
            self.fill_rounded(&glint, 1.0, Color::rgb(0xFFFFFF).with_alpha(0.08));
            return;
        }
        let level = level.min(1.0);
        self.fill_rounded(r, round, theme::lamp_off().mix(c, 0.7 * level));
        self.emit(shine::Emitter::Glass { r: *r, c, level });
    }

    /// One of the twelve runes, `h` tall, centred on `at`, `drawn` of its
    /// strokes cut so far, in the order a hand would cut them. Leaves the
    /// brush in `ink`.
    unsafe fn rune(&self, rune: usize, at: (f32, f32), h: f32, ink: Color, drawn: f32) {
        self.rune_cut(rune, at, h, ink, drawn, RUNE_STROKE);
    }

    /// [`Self::rune`] cut `stroke` wide, for one drawn larger. Where the
    /// cut has got to, while it is not done.
    unsafe fn rune_cut(
        &self,
        rune: usize,
        at: (f32, f32),
        h: f32,
        ink: Color,
        drawn: f32,
        stroke: f32,
    ) -> Option<(f32, f32)> {
        let strokes = crate::sparks::RUNES[rune % crate::sparks::RUNES.len()];
        let place = |(u, v): (f32, f32)| Vector2 {
            X: at.0 + u * h,
            Y: at.1 + (v - 0.5) * h,
        };
        let len = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
        let total: f32 = strokes
            .iter()
            .flat_map(|s| s.windows(2))
            .map(|w| len(w[0], w[1]))
            .sum();
        let mut left = total * drawn.clamp(0.0, 1.0);
        self.brush.SetColor(&color(ink));
        for seg in strokes.iter().flat_map(|s| s.windows(2)) {
            if left <= 0.0 {
                break;
            }
            let l = len(seg[0], seg[1]);
            let f = (left / l).min(1.0);
            let end = (
                seg[0].0 + (seg[1].0 - seg[0].0) * f,
                seg[0].1 + (seg[1].1 - seg[0].1) * f,
            );
            self.rt
                .DrawLine(place(seg[0]), place(end), self.brush, stroke, None);
            if f < 1.0 {
                let p = place(end);
                return Some((p.X, p.Y));
            }
            left -= l;
        }
        None
    }

    /// The retinue: a column of portraits, the war table's glyph atop
    /// it. A portrait is the icon's rune stone, a track of its hireling's
    /// latest tool calls under it, and in its corners the craft of the
    /// tool it is in and how many hirelings of its own it sent. The stone
    /// turns while it works and its runes breathe while it waits on a
    /// permission; a finished one's runes turn gold with a check, a failed
    /// one's red, and it cracks.
    unsafe fn retinue(&self, gpu: &Gpu, scene: &RetinueScene, stones: &Stones) {
        use horadric_core::hireling::Lot;
        let (w, h) = scene.size;
        let p = theme::palette();
        let fg = p.term_fg;
        self.rt.Clear(Some(&color(p.term_bg)));
        let parting = Rect::new(w - 1.0, 4.0, 1.0, (h - 8.0).max(0.0));
        self.fill_rounded(&parting, 0.0, fg.with_alpha(0.1));
        let line = |a: (f32, f32), b: (f32, f32), c: Color, width: f32| {
            self.brush.SetColor(&color(c));
            self.rt.DrawLine(
                Vector2 { X: a.0, Y: a.1 },
                Vector2 { X: b.0, Y: b.1 },
                self.brush,
                width,
                None,
            );
        };
        // The war table's glyph: a waterfall of three tracks.
        let head_ink = if scene.hot == Some(usize::MAX) {
            fg.with_alpha(0.9)
        } else {
            fg.with_alpha(0.4)
        };
        let mid = (w - 1.0) / 2.0;
        for (x, y, len) in [(-7.0, 7.0, 8.0), (-3.0, 11.0, 10.0), (1.0, 15.0, 6.0)] {
            self.fill_rounded(&Rect::new(mid + x, y, len, 2.0), 1.0, head_ink);
        }
        let fit = retinue_fit(scene.rows.len(), h);
        let fx = mid - PORTRAIT / 2.0;
        let gold = p.unique;
        for (i, row) in scene.rows.iter().take(fit).enumerate() {
            let y = RETINUE_HEAD + i as f32 * RETINUE_CELL;
            if scene.hot == Some(i) {
                let r = Rect::new(2.0, y - 1.0, w - 5.0, RETINUE_CELL - 3.0);
                self.fill_rounded(&r, 4.0, fg.with_alpha(0.07));
            }
            let frame = Rect::new(fx, y + 2.0, PORTRAIT, PORTRAIT);
            // The rune light in the state's colour; one waiting on you
            // breathes it, as the tray does.
            let ink = match row.lot {
                Lot::Working => scene.accent,
                Lot::Waiting => {
                    theme::waiting().fade(0.4 + 0.6 * motion::waiting_breath(row.waited))
                }
                Lot::Done => gold,
                Lot::Failed => theme::error(),
            };
            if let Some((stone, light)) = stones.get(&crate::turning::frame_at(row.turn())) {
                let dest = rect(&frame);
                self.rt.DrawBitmap(
                    stone,
                    Some(&dest),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
                // An opacity mask draws only without antialiasing.
                self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                self.brush.SetColor(&color(ink));
                self.rt.FillOpacityMask(
                    light,
                    self.brush,
                    D2D1_OPACITY_MASK_CONTENT_GRAPHICS,
                    Some(&dest),
                    None,
                );
                self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            }
            let (l, t, r, b) = (frame.x, frame.y, frame.x + PORTRAIT, frame.y + PORTRAIT);
            match row.lot {
                Lot::Done => {
                    line((r - 11.0, b - 7.0), (r - 8.0, b - 4.0), gold, 1.4);
                    line((r - 8.0, b - 4.0), (r - 3.5, b - 10.0), gold, 1.4);
                }
                Lot::Failed => {
                    // The frame broken where the crack starts, then the
                    // crack down through the rune.
                    let crack = [
                        (l + 21.0, t + 3.0),
                        (l + 17.0, t + 10.0),
                        (l + 22.0, t + 16.0),
                        (l + 16.0, t + 25.0),
                    ];
                    for seg in crack.windows(2) {
                        line(seg[0], seg[1], theme::error(), 1.2);
                    }
                }
                _ => {}
            }
            if let (true, Some(c)) = (row.lot.at_work(), row.tool) {
                self.fill_rounded(&Rect::new(r - 8.0, t + 3.0, 5.0, 5.0), 1.0, c);
            }
            if row.nested > 0 {
                let badge = Rect::new(l + 3.0, t + 1.0, 18.0, 12.0);
                let n = format!("+{}", row.nested);
                self.text(&gpu.small, fg.with_alpha(0.75), &n, badge);
            }
            // The track of its tool calls, newest at the right.
            let track = Rect::new(fx, b + 4.0, PORTRAIT, 3.0);
            self.fill_rounded(&track, 1.0, fg.with_alpha(0.08));
            let room = ((PORTRAIT + 1.0) / 3.0).floor() as usize;
            let shown = &row.ticks[row.ticks.len().saturating_sub(room)..];
            for (k, &c) in shown.iter().rev().enumerate() {
                let x = r - 2.0 - k as f32 * 3.0;
                self.fill_rounded(&Rect::new(x, track.y, 2.0, track.h), 0.5, c);
            }
        }
        if fit < scene.rows.len() {
            let y = RETINUE_HEAD + fit as f32 * RETINUE_CELL;
            let r = Rect::new(0.0, y + 4.0, w - 1.0, 16.0);
            let more = format!("+{}", scene.rows.len() - fit);
            self.text(&gpu.small_centre, fg.with_alpha(0.55), &more, r);
        }
    }

    /// The war table: a heading, an axis of time, and a track per worker
    /// on it, the main loop first. A track is a faint bar from its start
    /// to its end, its tool calls as ticks in their craft's colour over
    /// it, and while it works a rune carving itself at its front edge.
    unsafe fn table(&self, gpu: &Gpu, scene: &TableScene) {
        use horadric_core::hireling::Lot;
        let (w, h) = scene.size;
        let p = theme::palette();
        self.rt.Clear(Some(&color(p.term_bg)));
        let fg = p.term_fg;
        let head = Rect::new(14.0, 4.0, w - 28.0, TABLE_HEAD - 6.0);
        self.text(&gpu.name, scene.accent, scene.title, head);
        let close = if scene.hot == Some(usize::MAX) {
            0.9
        } else {
            0.45
        };
        self.text(&gpu.small_right, fg.with_alpha(close), "Close  Esc", head);
        let x0 = TABLE_LABEL_W;
        let x1 = (w - 16.0).max(x0 + 10.0);
        let span = scene.span.max(1.0);
        let at = |t: f32| table_x(t, span, w);
        // The axis: a mark at every step that fits, its time under it.
        let axis_y = TABLE_HEAD + TABLE_AXIS - 4.0;
        let step = [
            5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0,
        ]
        .into_iter()
        .find(|s| (x1 - x0) * s / span >= 64.0)
        .unwrap_or(3600.0);
        let mut t = 0.0;
        while t <= span {
            let x = at(t);
            self.fill_rounded(&Rect::new(x, axis_y, 1.0, 4.0), 0.0, fg.with_alpha(0.3));
            let rows_h = scene.tracks.len() as f32 * TABLE_ROW_H;
            let guide = Rect::new(x, axis_y + 6.0, 1.0, rows_h.min(h - axis_y - 6.0).max(0.0));
            self.fill_rounded(&guide, 0.0, fg.with_alpha(0.04));
            let secs = t as u64;
            let label = format!("{}:{:02}", secs / 60, secs % 60);
            let r = Rect::new(x - 30.0, TABLE_HEAD, 60.0, TABLE_AXIS - 4.0);
            self.text(&gpu.small_centre, fg.with_alpha(0.4), &label, r);
            t += step;
        }
        let top = TABLE_HEAD + TABLE_AXIS + 6.0;
        for (i, tr) in scene.tracks.iter().enumerate() {
            let y = top + i as f32 * TABLE_ROW_H;
            if y + TABLE_ROW_H > h {
                break;
            }
            let row = Rect::new(4.0, y, w - 8.0, TABLE_ROW_H);
            if scene.hot == Some(i) {
                self.fill_rounded(&row, 4.0, fg.with_alpha(0.06));
            }
            let mid = y + TABLE_ROW_H / 2.0;
            let ink = match tr.lot {
                Lot::Working => scene.accent,
                Lot::Waiting => theme::waiting(),
                Lot::Done => fg.with_alpha(0.7),
                Lot::Failed => theme::error(),
            };
            if let Some(rune) = tr.rune {
                self.rune(rune, (18.0, mid), 11.0, ink, 1.0);
            }
            let label_r = Rect::new(30.0, y + 3.0, x0 - 40.0, TABLE_ROW_H - 6.0);
            self.text(&gpu.small, ink, &tr.label, label_r);
            // The track itself, then its ticks.
            let (sx, ex) = (at(tr.start), at(tr.end).max(at(tr.start) + 2.0));
            let lane = Rect::new(sx, mid - 3.0, ex - sx, 6.0);
            self.fill_rounded(&lane, 3.0, ink.with_alpha(0.16));
            for (k, &(from, to, c, failed)) in tr.marks.iter().enumerate() {
                let (a, b) = tick_span(from, to, span, w);
                let tick = Rect::new(a, mid - 5.0, b - a, 10.0);
                self.fill_rounded(&tick, 1.5, if failed { theme::error() } else { c });
                if scene.hot_tick == Some((i, k)) {
                    let ring = Rect::new(a - 2.0, mid - 7.0, b - a + 4.0, 14.0);
                    self.stroke_rounded(&ring, 2.5, fg.with_alpha(0.9), 1.0);
                }
            }
            match tr.lot {
                Lot::Working | Lot::Waiting => {
                    let carve = motion::cycle(
                        scene.age + Duration::from_millis(i as u64 * 300),
                        RUNE_CARVE,
                    );
                    let drawn = if tr.lot == Lot::Working {
                        (carve * 1.6).min(1.0)
                    } else {
                        1.0
                    };
                    self.rune(tr.rune.unwrap_or(0), (ex + 7.0, mid), 11.0, ink, drawn);
                }
                Lot::Failed => {
                    self.rune(tr.rune.unwrap_or(0), (ex + 7.0, mid), 11.0, ink, 1.0);
                }
                Lot::Done => {}
            }
        }
        // The legend, along the foot.
        let crafts = [
            ("read", theme::git_modified()),
            ("edit", theme::git_added()),
            ("shell", theme::waiting()),
            ("web", theme::git_untracked()),
            ("agent", scene.accent),
            ("other", fg.with_alpha(0.5)),
        ];
        let mut x = x0;
        let y = h - 18.0;
        for (name, c) in crafts {
            self.fill_rounded(&Rect::new(x, y + 4.0, 8.0, 8.0), 1.5, c);
            let r = Rect::new(x + 12.0, y, 60.0, 16.0);
            self.text(&gpu.small, fg.with_alpha(0.5), name, r);
            x += 12.0 + self.measure(gpu, &gpu.small, name) + 18.0;
        }
    }

    /// A small round indicator, lit in `c`. Its glow is the bloom's.
    unsafe fn led(&self, x: f32, y: f32, c: Color) {
        let hot = c.mix(Color::rgb(0xFFFFFF), 0.3);
        // The dot again as light: lit, it reads brighter than its glass.
        self.emit(shine::Emitter::Dot {
            x,
            y,
            radius: 2.5,
            c: hot.fade(0.6),
        });
        let dot = D2D1_ELLIPSE {
            point: Vector2 { X: x, Y: y },
            radiusX: 2.5,
            radiusY: 2.5,
        };
        self.brush.SetColor(&color(hot));
        self.rt.FillEllipse(&dot, self.brush);
    }

    /// A bar of lamps across `r`, `fraction` of them lit in `c`, as a
    /// level meter on a mixing desk.
    unsafe fn meter(&self, r: &Rect, fraction: f32, c: Color, segments: usize) {
        let gap = if r.w / segments as f32 > 4.0 {
            1.5
        } else {
            1.0
        };
        let w = (r.w - gap * (segments as f32 - 1.0)) / segments as f32;
        let lit = (fraction.clamp(0.0, 1.0) * segments as f32).ceil() as usize;
        for i in 0..segments {
            let seg = Rect::new(r.x + i as f32 * (w + gap), r.y, w, r.h);
            let c = if i < lit { c } else { theme::lamp_off() };
            self.fill_rounded(&seg, 1.0, c);
        }
    }

    /// A meter that fills like a liquid: `fraction` of the way along, the
    /// segment it has reached only as far lit as the level is into it.
    unsafe fn tank(&self, r: &Rect, fraction: f32, c: Color, segments: usize) {
        let gap = 1.0;
        let w = (r.w - gap * (segments as f32 - 1.0)) / segments as f32;
        let level = fraction.clamp(0.0, 1.0) * segments as f32;
        for i in 0..segments {
            let seg = Rect::new(r.x + i as f32 * (w + gap), r.y, w, r.h);
            self.fill_rounded(&seg, 1.0, theme::lamp_off());
            let full = (level - i as f32).clamp(0.0, 1.0);
            if full > 0.0 {
                let lit = Rect::new(seg.x, seg.y, seg.w * full, seg.h);
                self.fill_rounded(&lit, 1.0, c);
            }
        }
    }

    /// A waiting tile's rim, lit, for when nothing may move: light, so it
    /// is baked with the rest of the still light.
    unsafe fn halo(&self, r: &Rect, radius: f32, c: Color, strength: f32) {
        self.emit(shine::Emitter::Rim {
            r: *r,
            radius,
            c,
            strength,
        });
    }

    unsafe fn fill_rounded(&self, r: &Rect, radius: f32, c: Color) {
        let rr = rounded(r, radius);
        self.brush.SetColor(&color(c));
        self.rt.FillRoundedRectangle(&rr, self.brush);
    }

    unsafe fn stroke_rounded(&self, r: &Rect, radius: f32, c: Color, width: f32) {
        let rr = rounded(r, radius);
        self.brush.SetColor(&color(c));
        self.rt.DrawRoundedRectangle(&rr, self.brush, width, None);
    }

    /// A vertical or diagonal gradient across `r`, from `(from_y, to_y)`
    /// with stops at 0 to 1 along it.
    unsafe fn fill_gradient(&self, r: &Rect, (from_y, to_y): (f32, f32), stops: &[(f32, Color)]) {
        let Some(brush) = self.linear(r.x, from_y, r.x, to_y, stops) else {
            return;
        };
        self.rt.FillRectangle(&rect(r), &brush);
    }

    /// A rounded rectangle filled top to bottom through `stops`.
    unsafe fn fill_rounded_gradient(
        &self,
        r: &Rect,
        radius: f32,
        stops: &[(f32, Color)],
        opacity: f32,
    ) {
        let Some(brush) = self.linear(r.x, r.y, r.x, r.bottom(), stops) else {
            return;
        };
        brush.SetOpacity(opacity);
        self.rt.FillRoundedRectangle(&rounded(r, radius), &brush);
    }

    unsafe fn gradient_stops(&self, stops: &[(f32, Color)]) -> Option<ID2D1GradientStopCollection> {
        let stops: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|&(position, c)| D2D1_GRADIENT_STOP {
                position,
                color: color(c),
            })
            .collect();
        self.rt
            .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            .ok()
    }

    unsafe fn linear(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        stops: &[(f32, Color)],
    ) -> Option<ID2D1LinearGradientBrush> {
        let key = stops_key(stops);
        let mut kept = self.gradients.linear.borrow_mut();
        if kept.len() > GRADIENTS_KEPT {
            kept.clear();
        }
        let brush = match kept.get(&key) {
            Some(b) => b.clone(),
            None => {
                let collection = self.gradient_stops(stops)?;
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default();
                let b = self
                    .rt
                    .CreateLinearGradientBrush(&props, None, &collection)
                    .ok()?;
                kept.insert(key, b.clone());
                b
            }
        };
        brush.SetStartPoint(Vector2 { X: x0, Y: y0 });
        brush.SetEndPoint(Vector2 { X: x1, Y: y1 });
        brush.SetOpacity(1.0);
        Some(brush)
    }

    /// The stage shows a whole project, so the project is what gets marked,
    /// not each of its tiles: its colour around everything in the window.
    unsafe fn frame(&self, m: &Metrics, scene: &Scene) {
        let (w, h) = scene.layout.size;
        let inset = 1.0;
        let r = Rect::new(inset, inset, w - 2.0 * inset, h - 2.0 * inset);
        // Inside the corner DWM rounds the window to.
        let radius = m.window_radius - inset;
        match scene.brother {
            Some((b, _)) => {
                let ink = brother_ink(b).with_alpha(if scene.on_stage { 0.9 } else { 0.6 });
                self.stroke_rounded(&r, radius, ink, 2.0);
            }
            None => self.stroke_rounded(&r, radius, scene.accent.with_alpha(0.55), 1.5),
        }
    }

    /// The `i`th browser tab's tile: a key like an idle session's, with
    /// its site's picture where a session has its icon, its title and its
    /// address. Its lamp stays dark, since a page does no work of its own.
    unsafe fn page(
        &self,
        gpu: &Gpu,
        m: &Metrics,
        scene: &Scene,
        i: usize,
        r: &Rect,
        p: &crate::web::TabTile,
    ) {
        let b = scene.button(Hit::Page(i));
        let selected = scene.page_selected == Some(i);
        let rest = theme::key_depth(&Phase::Idle, selected);
        let lift = match b {
            Button::Pressed => (0.15 - rest).min(0.0),
            Button::Hover if !selected => 0.3,
            _ => 0.0,
        };
        let hover = if b == Button::Hover { 1.0 } else { 0.0 };
        let face = theme::surface().mix(theme::text(), 0.03 * hover);
        let face = if selected {
            face.mix(theme::well(), 0.25)
        } else {
            face
        };
        self.key(gpu, r, m.tile_radius, face, rest + lift, 1.0);
        if selected {
            self.latched(gpu, r, m.tile_radius, 1.0);
        }
        self.lamp(&lamp_rect(r), theme::text_dim(), 0.0);
        let (ix, iy) = icon_centre(r);
        match &p.icon {
            Some(icon) => {
                let side = 20.0;
                let at = Rect::new(ix - side / 2.0, iy - side / 2.0, side, side);
                crate::favicon::draw(self.rt, icon, rect(&at));
            }
            None => self.icon(
                &gpu.icon,
                theme::text_dim(),
                '\u{E774}',
                Rect::new(ix - 14.0, iy - 14.0, 28.0, 28.0),
            ),
        }
        let left = r.x + TILE_TEXT_X;
        let width = r.right() - INNER_PAD - left;
        let row_h = r.h / 2.0;
        let top = Rect::new(left, r.y + 5.0, width, row_h - 3.0);
        let bottom = Rect::new(left, r.y + row_h - 1.0, width, row_h - 5.0);
        self.text(&gpu.name, theme::text(), &p.name, top);
        self.text(&gpu.small, theme::text_dim(), &p.address, bottom);
    }

    /// The `i`th tile, at `r` this frame, showing `s`.
    #[allow(clippy::too_many_arguments)]
    unsafe fn tile(
        &self,
        gpu: &Gpu,
        m: &Metrics,
        scene: &Scene,
        i: usize,
        r: &Rect,
        s: &Session,
        look: &Look,
    ) {
        // Its hirelings' line is a part of it, and lights it as the rest.
        let b = match scene.button(Hit::Band(i)) {
            Button::Idle => scene.button(Hit::Tile(i)),
            lit => lit,
        };
        // A finished turn jumps off the plate and settles, so the moment
        // it lands is seen from across the screen.
        let landing = if scene.ambient && s.phase == Phase::Done {
            motion::land(look.phase_age)
        } else {
            0.0
        };
        let r = &Rect::new(r.x, r.y - LAND_RISE * landing, r.w, r.h);
        // The layout puts the browser button where the tile will be; the
        // tile may still be sliding there.
        let slid = r.y - scene.layout.tiles.get(i).map_or(r.y, |t| t.y);
        let slide = |rects: &[Option<Rect>]| {
            rects
                .get(i)
                .copied()
                .flatten()
                .map(|k| Rect::new(k.x, k.y + slid, k.w, k.h))
        };
        let mark = slide(&scene.layout.marks);
        let code = slide(&scene.layout.codes);
        let phase = &s.phase;
        let c = theme::phase_color(phase);
        // A finished turn you have looked at is identified: nothing left
        // for you there, so its lamp goes dark and it stands back like an
        // idle one. Only an unread one keeps the green light.
        let lit = if *phase == Phase::Done && !s.unread() {
            &Phase::Idle
        } else {
            phase
        };
        let radius = m.tile_radius;
        let ambient = scene.ambient;

        // A key. The cursor lifts it a little and a press pushes it down,
        // so the text keeps its colours: dimming a session's name on a press
        // would look like the session changed. The one with the keyboard
        // stays latched in, level with the plate and out of the light, and
        // does not rise under the cursor.
        let selected = scene.selected == Some(i) && scene.held != Some(i);
        // A new phase moves the key from where the last one stood it: out
        // of a pause it rises and its lamp warms up from dark glass.
        let stance = Stance {
            depth: theme::key_depth(phase, selected),
            presence: theme::presence(lit),
            lamp: theme::lamp(lit),
        };
        let stance = if selected || !ambient {
            stance
        } else {
            stance.from(look.was, look.settle)
        };
        let rest = stance.depth;
        // A brother out of reach keeps its tiles with their last phase,
        // dimmed, so a dropped link never looks like finished work.
        let reach = if s.brother.as_ref().is_some_and(|b| !b.reach) {
            0.45
        } else {
            1.0
        };
        let presence = stance.presence * look.enter * reach;
        let lift = match b {
            Button::Pressed => (0.15 - rest).min(0.0),
            _ if selected => 0.0,
            _ => 0.3 * look.hover,
        };
        let held = if scene.held == Some(i) { 1.0 } else { 0.0 };
        let depth = rest + lift + held + 0.9 * landing;
        let face = theme::phase_fill(phase).mix(theme::text(), 0.03 * look.hover);
        let face = if selected {
            face.mix(theme::well(), 0.25)
        } else {
            face
        };
        self.key(gpu, r, radius, face, depth, look.enter);
        if selected {
            self.latched(gpu, r, radius, look.enter);
        }
        // A session that runs on another brother than the cluster's (one
        // handed off that kept its place) wears that brother's mark.
        if let Some(b) = s
            .brother
            .as_ref()
            .filter(|b| scene.brother.map(|(k, _)| k) != Some(b.id.as_str()))
        {
            let ink = brother_ink(&b.id).with_alpha(0.8 * look.enter * reach);
            self.stroke_rounded(r, radius, ink, 2.0);
        }

        // The phase, as light. Waiting needs you, so it is the one that
        // moves most: its lamp breathes and its key is backlit, light
        // spilling out under it. A finished turn flashes once.
        let arrival = if ambient { look.arrival } else { 0.0 };
        match phase {
            Phase::Waiting(_) => {
                let glow = c.with_alpha(0.3);
                self.inner(gpu, r, radius, (2.0, 8.0), glow, glow, look.enter);
                if !ambient {
                    self.halo(r, radius, c, 0.6);
                }
            }
            Phase::Done if arrival > 0.0 => {
                self.fill_rounded(r, radius, c.with_alpha(0.14 * arrival * look.enter));
            }
            _ => {}
        }
        // A waiting lamp breathes and a beckoning one flashes, so the light
        // draws them fresh each frame.
        let breathing = ambient && phase.is_waiting() || scene.beckons(i, s);
        let level = if breathing {
            0.0
        } else {
            (stance.lamp + 0.3 * arrival) * look.enter * reach
        };
        // An agent's rune stone says all the lamp would, so it has none;
        // the stone is the switch instead.
        let stone = keycube::has_stone(s) && i != usize::MAX;
        // The lamp is a switch too, so it lights under the cursor, and a
        // parked session's sits in a ring: its pane is off the stage.
        if let (Some(fill), _) = theme::button_look(scene.button(Hit::Lamp(i))) {
            let slot = layout::lamp_slot(r);
            let well = Rect::new(slot.x + 6.0, r.y + 6.0, slot.w - 8.0, r.h - 12.0);
            self.fill_rounded(&well, 6.0, fill);
        }
        let parked = scene.parked.get(i).copied().unwrap_or(false);
        if stone {
            if parked {
                let slot = layout::lamp_slot(r);
                let ring = Rect::new(slot.x + 6.0, r.y + 6.0, slot.w - 8.0, r.h - 12.0);
                self.stroke_rounded(&ring, 6.0, theme::text_dim().fade(presence), 1.2);
            }
        } else {
            // A lamp going out is light, drawn by the bloom.
            self.lamp(&lamp_rect(r), c, level);
            if parked {
                let l = lamp_rect(r);
                let ring = Rect::new(l.x - 3.0, l.y - 3.0, l.w + 6.0, l.h + 6.0);
                self.stroke_rounded(&ring, 4.0, theme::text_dim().fade(presence), 1.2);
            }
        }

        // The icon: what the agent is doing, in the phase's light.
        let icon_c = if matches!(lit, Phase::Idle | Phase::Ended | Phase::Paused) {
            theme::text_dim()
        } else {
            c
        };
        let (ix, iy) = icon_centre(r);
        // How full the context is, as a short bar under the icon, the way
        // the usage window draws a limit. Only while the process that
        // measured it runs.
        let context = s
            .status
            .as_ref()
            .and_then(|st| st.context)
            .filter(|_| !matches!(phase, Phase::Paused | Phase::Ended));
        if let Some(c) = context.filter(|_| !stone) {
            let ink = if c >= 75.0 {
                theme::fullness_color(c)
            } else {
                theme::text_dim().with_alpha(0.7)
            };
            let track = Rect::new(ix - 10.0, iy + 14.0, 20.0, 3.0);
            let level = if ambient { look.context } else { c / 100.0 };
            self.tank(&track, level, ink.fade(presence), 5);
        }
        // An agent's place here is its rune stone, which moves every frame
        // and so is drawn over this layer by `key_stones`. A plain
        // terminal has no agent, so it keeps the flat glyph, turned over
        // like a card; so does a tile on its way out, which has no stone.
        let icon_r = Rect::new(ix - 14.0, iy - 14.0, 28.0, 28.0);
        let icon_ink = icon_c.fade(presence);
        if stone {
            // Left clear for the stone.
        } else if ambient && look.flip > 0.0 {
            let t = 1.0 - look.flip;
            let (glyph, squash) = if t < 0.5 {
                (look.was_icon, (std::f32::consts::PI * t).cos())
            } else {
                (theme::tile_icon(s), -(std::f32::consts::PI * t).cos())
            };
            self.rt.SetTransform(&Matrix3x2 {
                M11: 1.0,
                M12: 0.0,
                M21: 0.0,
                M22: squash.max(0.02),
                M31: 0.0,
                M32: iy * (1.0 - squash.max(0.02)),
            });
            self.icon(&gpu.icon, icon_ink, glyph, icon_r);
            self.rt.SetTransform(&Matrix3x2::identity());
        } else {
            self.icon(&gpu.icon, icon_ink, theme::tile_icon(s), icon_r);
        }

        let pad = INNER_PAD;
        let left = r.x + TILE_TEXT_X;
        let width = r.right() - pad - left;
        let row_h = r.h / 2.0;
        let top = Rect::new(left, r.y + 5.0, width, row_h - 3.0);
        let bottom = Rect::new(left, r.y + row_h - 1.0, width, row_h - 5.0);

        // Name, then how long it has been so, right aligned on the same row.
        // The icon already says working, done or idle. Waiting says what
        // for, since that decides what you do about it.
        let age = format_age(scene.now.duration_since(s.since).unwrap_or_default());
        let age = match phase {
            Phase::Waiting(_) | Phase::Paused | Phase::Ended => {
                format!("{} {age}", theme::phase_verb(phase))
            }
            _ => age,
        };
        // A model server answers it: said in words where the age is, the
        // one place a tile has for a word that is not its own.
        let age = match s.backend.is_local() {
            true => format!("{} \u{b7} {age}", horadric_core::folio::models::LOCAL_MARK),
            false => age,
        };
        let age_w = self.measure(gpu, &gpu.small, &age).min(top.w * 0.55);
        let name_rect = Rect::new(top.x, top.y, top.w - age_w - 8.0, top.h);
        // Its name says how it ended, in item colours, apart from the lamp.
        // Warriv's own sessions and its errands' are in its gold instead.
        let ink = if horadric_core::warriv::is_warriv(&s.id)
            || horadric_core::runeword::is_errand(&s.id)
        {
            theme::warriv()
        } else {
            theme::rarity_color(s.rarity())
        };
        let ink = ink.fade(presence);
        self.text(&gpu.name, ink, s.label(), name_rect);
        // One on its way out has no place of its own to hover.
        if i != usize::MAX {
            let full = self.measure(gpu, &gpu.name, s.label());
            self.note_trim(Titled::Tile(s.id.clone()), full, name_rect.w);
        }
        let age_c = match phase {
            Phase::Waiting(_) => c,
            _ => theme::text_dim(),
        };
        self.text_tabular(gpu, &gpu.small_right, age_c.fade(presence), &age, top);

        // Last line, and what the agent did lately beside it.
        // Queued for heavy first: a session that waits its turn there
        // looks stuck otherwise.
        let at_work = if let Some(queued) = s.queued_line(scene.now) {
            queued
        } else if phase == &Phase::Working && s.is_compacting() {
            // No other hook speaks for the minute this can take.
            "compacting".to_string()
        } else if !s.band.hirelings.is_empty() {
            s.band.line(scene.now).unwrap_or_default()
        } else if phase == &Phase::Working || s.agents_alone(scene.now) > 0 {
            horadric_core::session::subagent_line(&s.subagent_types(scene.now))
        } else if matches!(phase, Phase::Done | Phase::Idle) {
            // At rest with a dev server or a monitor still running is
            // not the same as at rest. Only at rest: a wait's own line
            // says what the human must do.
            s.program
                .as_ref()
                .and_then(|h| h.background.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let last = if !at_work.is_empty() {
            &at_work
        } else if s.last_line.is_empty() {
            &s.cwd
        } else {
            &s.last_line
        };
        // Stopping short of the buttons at its end.
        // A button is a glyph with room around it, so the line runs up to
        // the button's box rather than stopping a whole pad short of it.
        let end = [mark, code]
            .into_iter()
            .flatten()
            .map(|b| b.x - 2.0)
            .fold(bottom.right(), f32::min);
        let mut bottom = Rect::new(bottom.x, bottom.y, end - bottom.x, bottom.h);
        // What its worktree changed, in the files tile's colours, so a
        // session with work to look at shows it from across the screen.
        let diff = s
            .diff
            .as_ref()
            .map(Diff::totals)
            .filter(|&(added, removed)| added + removed > 0)
            .map(|(added, removed)| {
                let minus = format!("\u{2212}{removed}");
                let plus = format!("+{added}");
                let minus_w = self.measure(gpu, &gpu.small, &minus);
                let plus_w = self.measure(gpu, &gpu.small, &plus);
                (plus, minus, plus_w, minus_w)
            });
        // A context nearly full is worth words, not only the meter: it says
        // the session is due a `/compact` or a fresh start.
        let crowded = context.filter(|&c| c >= 75.0);
        let crowded_w = 58.0;
        let (activity, scrolled) = s.trace(scene.now, TRACE_BARS);
        let trace_w = TRACE_BARS as f32 * (TRACE_BAR_W + TRACE_GAP) - TRACE_GAP;
        let busy = activity.iter().any(|&a| a > 0.0);
        let gap = 8.0;
        let parts = layout::tile_line(
            bottom.w,
            diff.as_ref().map(|d| d.2 + 4.0 + d.3 + gap),
            crowded.map(|_| crowded_w + gap),
            busy.then_some(trace_w + gap),
        );
        if let Some((plus, minus, plus_w, minus_w)) = diff.filter(|_| parts.diff) {
            let ink = |c: Color| c.fade(presence);
            self.text_tabular(
                gpu,
                &gpu.small_right,
                ink(theme::git_deleted()),
                &minus,
                bottom,
            );
            let left = Rect::new(bottom.x, bottom.y, bottom.w - minus_w - 4.0, bottom.h);
            self.text_tabular(gpu, &gpu.small_right, ink(theme::git_added()), &plus, left);
            bottom.w -= minus_w + 4.0 + plus_w + gap;
        }
        if let Some(c) = crowded.filter(|_| parts.context) {
            let at = Rect::new(bottom.right() - crowded_w, bottom.y, crowded_w, bottom.h);
            self.text_tabular(
                gpu,
                &gpu.small_right,
                theme::fullness_color(c).fade(presence),
                &format!("ctx {}%", c.round()),
                at,
            );
            bottom.w -= crowded_w + gap;
        }
        if parts.trace {
            let trace_c = if icon_c == theme::text_dim() {
                theme::text_dim().with_alpha(0.45)
            } else {
                c.with_alpha(0.7)
            };
            let base = bottom.y + bottom.h / 2.0 + TRACE_H / 2.0;
            self.trace(
                &activity,
                scrolled,
                bottom.right() - trace_w,
                base,
                trace_c.fade(presence),
            );
            bottom.w -= trace_w + gap;
        }
        // A runeword's rune in the cube's gold, before what it last said.
        if let Some(w) = &s.runeword {
            let room = bottom.w * 0.6;
            let fits = |word: String| {
                let word_w = self.measure(gpu, &gpu.small, &word);
                (word_w + gap < room).then_some((word, word_w))
            };
            if let Some((word, word_w)) = fits(w.progress()).or_else(|| fits(w.progress_short())) {
                let gold = theme::rarity_color(Rarity::Unique).fade(presence);
                self.text(&gpu.small, gold, &word, bottom);
                bottom.x += word_w + gap;
                bottom.w -= word_w + gap;
            }
        }
        // Lit under the cursor with the rest of the tile it belongs to.
        let last_c = if scene.button(Hit::Band(i)) == Button::Idle {
            theme::text_dim()
        } else {
            theme::text()
        };
        self.text(&gpu.small, last_c.fade(presence), last, bottom);
        if let Some(mark) = mark {
            self.browser_mark(&mark, scene.button(Hit::Browser(i)));
        }
        if let Some(code) = code {
            self.code_mark(&code, scene.button(Hit::Code(i)));
        }
    }

    /// The session has a worktree of its own: angle brackets, code, since
    /// a click opens the worktree in VS Code.
    unsafe fn code_mark(&self, r: &Rect, b: Button) {
        let (fill, ink) = theme::button_look(b);
        if let Some(fill) = fill {
            self.fill_rounded(r, 5.0, fill);
        }
        self.brush.SetColor(&color(ink));
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let line = |a: (f32, f32), b: (f32, f32)| {
            self.rt.DrawLine(
                Vector2 { X: a.0, Y: a.1 },
                Vector2 { X: b.0, Y: b.1 },
                self.brush,
                1.2,
                None,
            );
        };
        let (reach, half) = (7.0, 4.0);
        for side in [-1.0, 1.0] {
            let tip = (cx + side * reach, cy);
            let back = cx + side * (reach - half);
            line((back, cy - half), tip);
            line(tip, (back, cy + half));
        }
        line((cx + 1.5, cy - half - 0.5), (cx - 1.5, cy + half + 0.5));
    }

    /// Bars of how busy a session was over the last minutes, oldest on the
    /// left, standing on `base`. A slice with nothing in it is a dot, so
    /// quiet reads as quiet rather than as missing. The bars drift left as
    /// the newest slice fills, `scrolled` of a bar, and the oldest fades
    /// as it goes.
    unsafe fn trace(&self, activity: &[f32], scrolled: f32, x: f32, base: f32, c: Color) {
        let step = TRACE_BAR_W + TRACE_GAP;
        for (i, &a) in activity.iter().enumerate() {
            let bx = x + (i as f32 - scrolled) * step;
            let c = if i == 0 { c.fade(1.0 - scrolled) } else { c };
            let h = if a > 0.0 {
                2.0 + a * (TRACE_H - 2.0)
            } else {
                1.0
            };
            let alpha = if a > 0.0 { 1.0 } else { 0.35 };
            self.fill_rounded(
                &Rect::new(bx, base - h, TRACE_BAR_W, h),
                TRACE_BAR_W / 2.0,
                c.fade(alpha),
            );
        }
    }

    /// The session has a browser open: a small window with a tab bar, the
    /// shape every browser shares. A button, since a click brings it up.
    unsafe fn browser_mark(&self, r: &Rect, b: Button) {
        let (fill, ink) = theme::button_look(b);
        if let Some(fill) = fill {
            self.fill_rounded(r, 5.0, fill);
        }
        let (w, h) = (14.0, 11.0);
        let x = (r.x + (r.w - w) / 2.0).round() + 0.5;
        let y = (r.y + (r.h - h) / 2.0).round() + 0.5;
        let outline = D2D1_ROUNDED_RECT {
            rect: rect(&Rect::new(x, y, w - 1.0, h - 1.0)),
            radiusX: 2.0,
            radiusY: 2.0,
        };
        self.brush.SetColor(&color(ink));
        self.rt
            .DrawRoundedRectangle(&outline, self.brush, 1.2, None);
        self.rt.DrawLine(
            Vector2 { X: x, Y: y + 3.0 },
            Vector2 {
                X: x + w - 1.0,
                Y: y + 3.0,
            },
            self.brush,
            1.2,
            None,
        );
    }

    /// Another session in this project, or a plain terminal: an empty bay
    /// where the next key would go, sunk in so it never reads as a
    /// session.
    unsafe fn add(&self, gpu: &Gpu, m: &Metrics, r: &Rect, b: Bay, glyph: char) {
        self.bay_slot(gpu, m, r, b);
        self.icon(&gpu.icon_small, b.ink(), glyph, b.face(r));
    }

    /// A glyph with words beside it, the pair centred in the bay, for the
    /// button that should say what it makes.
    unsafe fn add_labelled(
        &self,
        gpu: &Gpu,
        m: &Metrics,
        r: &Rect,
        b: Bay,
        glyph: char,
        label: &str,
    ) {
        let ink = b.ink();
        self.bay_slot(gpu, m, r, b);
        let r = &b.face(r);
        let glyph_w = 12.0;
        let gap = 6.0;
        let label_w = self.measure(gpu, &gpu.small, label);
        let x = r.x + ((r.w - glyph_w - gap - label_w) / 2.0).max(0.0);
        self.icon(&gpu.icon_small, ink, glyph, Rect::new(x, r.y, glyph_w, r.h));
        let text_x = x + glyph_w + gap;
        let text = Rect::new(text_x, r.y, (r.x + r.w - text_x).max(0.0), r.h);
        self.text(&gpu.small, ink, label, text);
    }

    /// A bay sunk into the plate, where something is yet to go, its edge
    /// dashed. The cursor raises a key into it, as if offering one.
    unsafe fn slot(&self, gpu: &Gpu, m: &Metrics, r: &Rect, rise: f32) {
        if rise < 1.0 {
            self.sunk(gpu, r, m.tile_radius, theme::well());
            self.dashed(gpu, m, r, 1.0 - rise);
        }
        if rise > 0.0 {
            self.key(gpu, r, m.tile_radius, theme::surface(), 0.6 * rise, rise);
        }
    }

    /// A bay under the cursor: its key lifted like a stone, and as it
    /// lands at the top a little dust shaken from its underside, falling
    /// past its foot and gone.
    unsafe fn bay_slot(&self, gpu: &Gpu, m: &Metrics, r: &Rect, b: Bay) {
        let rise = b.rise.clamp(0.0, 1.0);
        if rise < 1.0 {
            self.sunk(gpu, r, m.tile_radius, theme::well());
            self.dashed(gpu, m, r, 1.0 - rise);
        }
        if b.rise > 0.0 {
            let face = b.face(r);
            self.key(
                gpu,
                &face,
                m.tile_radius,
                theme::surface(),
                0.6 * b.rise,
                rise,
            );
        }
        let Some(u) = b.dust else {
            return;
        };
        // Across the foot of the key, some way in from the corners, each
        // mote with its own drift and fall so they do not move as one.
        const MOTES: [(f32, f32, f32); 6] = [
            (0.12, -1.6, 1.0),
            (0.27, -0.6, 0.8),
            (0.41, 0.4, 1.15),
            (0.6, -0.3, 0.9),
            (0.76, 0.9, 1.05),
            (0.9, 1.7, 0.85),
        ];
        let foot = r.y + r.h + 1.5;
        let fade = (1.0 - u) * (1.0 - u);
        for (along, drift, weight) in MOTES {
            let x = r.x + r.w * along + drift * u * 2.0;
            let y = foot + 7.0 * weight * u * u;
            let e = D2D1_ELLIPSE {
                point: Vector2 { X: x, Y: y },
                radiusX: 0.75,
                radiusY: 0.75,
            };
            self.brush.SetColor(&color(
                theme::legend().with_alpha(0.55 * fade * weight.min(1.0)),
            ));
            self.rt.FillEllipse(&e, self.brush);
        }
    }

    /// The dashed outline of a bay.
    unsafe fn dashed(&self, gpu: &Gpu, m: &Metrics, r: &Rect, opacity: f32) {
        let edge = r.inset(2.5);
        let radius = m.tile_radius - 2.5;
        let length = motion::perimeter(edge.w, edge.h, radius);
        // Whole dashes all the way round, so no seam where the outline meets
        // itself.
        let count = (length / 7.0).round().max(1.0);
        let unit = length / count / 1.2;
        let style = gpu.d2d.CreateStrokeStyle(
            &D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 1.0,
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                dashOffset: 0.0,
            },
            Some(&[unit * 0.35, unit * 0.65]),
        );
        self.brush
            .SetColor(&color(theme::legend().with_alpha(0.35 * opacity)));
        self.rt.DrawRoundedRectangle(
            &rounded(&edge, radius),
            self.brush,
            1.0,
            style.ok().as_ref(),
        );
    }

    /// The project's task list on a screen of its own: a row per item not
    /// done yet, its state as a glyph and a word in its session's colour,
    /// and in the header the mode and a plus for another item.
    unsafe fn tasks(&self, gpu: &Gpu, m: &Metrics, scene: &Scene, l: &TasksLayout, t: &TasksScene) {
        self.screen(gpu, &l.rect, m.tile_radius);
        // Held at half a breath where animations are off, and drawn over
        // the kept layer every frame where they are on.
        if t.astir && !scene.ambient {
            self.astir(&l.rect, m.tile_radius, 0.5);
        }

        let pad = INNER_PAD;
        let h = l.header;
        let chevron = if t.collapsed { '\u{E76C}' } else { '\u{E70D}' };
        self.icon(
            &gpu.icon_small,
            theme::text_dim(),
            chevron,
            Rect::new(h.x + pad - 2.0, h.y, 14.0, h.h),
        );
        let label_x = h.x + pad + 14.0;
        // The letters are spaced out, which the measure does not count.
        let label_w = self.measure(gpu, &gpu.chip, "QUESTS") + 8.0 + 6.0 * 1.2;
        self.text_spaced(
            gpu,
            &gpu.chip,
            theme::text_dim(),
            "QUESTS",
            1.2,
            Rect::new(label_x, h.y, label_w, h.h),
        );
        let summary_x = label_x + label_w + 2.0;
        self.text_tabular(
            gpu,
            &gpu.small,
            theme::text_dim(),
            &t.summary,
            Rect::new(summary_x, h.y, l.mode.x - 10.0 - summary_x, h.h),
        );

        // The mode, as a small key: a click offers the others.
        let mode = scene.button(Hit::TasksMode);
        let (fill, ink) = theme::button_look(mode);
        self.fill_rounded(
            &l.mode,
            5.0,
            fill.unwrap_or(theme::surface().with_alpha(0.6)),
        );
        let ink = if t.drives {
            self.stroke_rounded(&l.mode, 5.0, theme::warriv().with_alpha(0.55), 1.0);
            theme::warriv()
        } else {
            ink
        };
        let word_w = self.measure(gpu, &gpu.chip, &t.mode);
        let (caret_gap, caret_w) = (3.0, 10.0);
        let x = l.mode.x + (l.mode.w - word_w - caret_gap - caret_w) / 2.0;
        self.text(
            &gpu.chip,
            ink,
            &t.mode,
            Rect::new(x, l.mode.y, word_w + 1.0, l.mode.h),
        );
        self.icon(
            &gpu.icon_small,
            ink,
            '\u{E70D}',
            Rect::new(x + word_w + caret_gap, l.mode.y, caret_w, l.mode.h),
        );

        // Under the mode, so it reads as part of how the list runs.
        if let (Some(r), Some((words, ink))) = (l.warriv, &t.warriv) {
            let ink = match ink {
                Ink::Working => theme::working(),
                Ink::Drives => theme::quest(),
                Ink::Quiet => theme::text_dim(),
            };
            let right = l.mode.right();
            self.text(
                &gpu.small_right,
                ink,
                words,
                Rect::new(r.x + pad, r.y, right - r.x - pad, r.h),
            );
        }

        let add = scene.button(Hit::TasksAdd);
        let (fill, ink) = theme::button_look(add);
        if let Some(fill) = fill {
            self.fill_rounded(&l.add.inset(4.0), 6.0, fill);
        }
        self.icon(&gpu.icon_small, ink, '\u{E710}', l.add);

        // The mark over a quest giver's head: an agent with quests to give.
        let (fill, _) = theme::button_look(scene.button(Hit::TasksGive));
        if let Some(fill) = fill {
            self.fill_rounded(&l.give.inset(4.0), 6.0, fill);
        }
        self.quest_mark(gpu, &l.give);

        // A row done a moment ago is struck through left to right, then
        // folds away, and the rows under it close up over its place.
        let mut closed = 0.0;
        for (i, (r, row)) in l.rows.iter().zip(&t.rows).enumerate() {
            let r = &Rect::new(r.x, r.y - closed, r.w, r.h);
            let (strike, fold) = row.finish.map_or((0.0, 0.0), |p| {
                let share = motion::STRIKE_SHARE;
                let strike = motion::ease_out((p / share).min(1.0));
                (strike, ((p - share) / (1.0 - share)).clamp(0.0, 1.0))
            });
            let shown = 1.0 - motion::ease_in_out(fold);
            if row.finish.is_none() {
                if let (Some(fill), _) = theme::button_look(scene.button(Hit::Task(i))) {
                    self.fill_rounded(&r.inset(2.0), 5.0, fill);
                }
            }
            let (c, glyph) = if row.finish.is_some() {
                (theme::done(), '\u{E73E}')
            } else {
                (row.state.color(), row.state.icon())
            };
            let c = c.fade(shown);
            self.icon(
                &gpu.icon_small,
                c,
                glyph,
                Rect::new(r.x + pad - 3.0, r.y, 14.0, r.h),
            );
            let mut right = r.right() - pad;
            if let Some(Some(a)) = l.approve.get(i) {
                let b = scene.button(Hit::TaskApprove(i));
                let depth = match b {
                    Button::Idle => 0.35,
                    Button::Hover => 0.6,
                    Button::Pressed => 0.1,
                };
                self.key(
                    gpu,
                    a,
                    5.0,
                    theme::surface().mix(theme::done(), 0.25),
                    depth,
                    1.0,
                );
                self.icon(&gpu.icon_small, theme::done(), '\u{E8FB}', *a);
                right = a.x - 6.0;
            }
            let word = if row.finish.is_some() {
                ""
            } else {
                row.note.as_deref().unwrap_or(row.state.label())
            };
            let word_w = if word.is_empty() {
                0.0
            } else {
                self.measure(gpu, &gpu.small, word) + 2.0
            };
            if word_w > 0.0 {
                self.text(
                    &gpu.small_right,
                    c,
                    word,
                    Rect::new(right - word_w, r.y, word_w, r.h),
                );
            }
            let title_x = r.x + pad + 16.0;
            let ink = if row.finish.is_some() {
                theme::text_dim()
            } else if row.state.needs_you() || row.state == RowState::Working {
                theme::text()
            } else {
                theme::text().mix(theme::text_dim(), 0.35)
            };
            let title_r = Rect::new(title_x, r.y, right - word_w - 8.0 - title_x, r.h);
            self.text(&gpu.body, ink.fade(shown), &row.title, title_r);
            let full = self.measure(gpu, &gpu.body, &row.title);
            self.note_trim(Titled::Quest(row.title.clone()), full, title_r.w);
            if strike > 0.0 {
                let long = full.min(title_r.w);
                let y = (r.y + r.h / 2.0).round() + 0.5;
                self.brush.SetColor(&color(theme::done().fade(0.9 * shown)));
                self.rt.DrawLine(
                    Vector2 { X: title_x, Y: y },
                    Vector2 {
                        X: title_x + long * strike,
                        Y: y,
                    },
                    self.brush,
                    1.3,
                    None,
                );
            }
            closed += r.h * motion::ease_in_out(fold);
        }

        // Where the view is in a list longer than the tile.
        let shown = l.rows.len();
        if shown > 0 && t.total > shown {
            let body = l.body();
            let track = shown as f32 * m.task_row_h;
            let total = t.total as f32;
            let thumb_h = (track * shown as f32 / total).max(12.0);
            let thumb_y = body.y + (track - thumb_h) * t.scroll as f32 / (total - shown as f32);
            self.fill_rounded(
                &Rect::new(body.right() - 4.0, thumb_y, 3.0, thumb_h),
                1.5,
                theme::text_dim().with_alpha(0.5),
            );
        }
    }

    /// The project's files as VS Code's explorer shows them: folders with a
    /// chevron, names in the colour of their change, the change letter at the
    /// right edge, a dot on a folder holding one.
    unsafe fn files(&self, gpu: &Gpu, m: &Metrics, l: &FilesLayout, f: &FilesScene) {
        self.screen(gpu, &l.rect, m.tile_radius);

        let pad = INNER_PAD;
        let h = l.header;
        let chevron = if f.collapsed { '\u{E76C}' } else { '\u{E70D}' };
        self.icon(
            &gpu.icon_small,
            theme::text_dim(),
            chevron,
            Rect::new(h.x + pad - 2.0, h.y, 14.0, h.h),
        );
        self.text_spaced(
            gpu,
            &gpu.chip,
            theme::text_dim(),
            "FILES",
            1.2,
            Rect::new(h.x + pad + 14.0, h.y, h.w * 0.5, h.h),
        );
        let (summary, c) = match f.tree.changed {
            0 => ("no changes".to_string(), theme::text_dim()),
            n => (format!("{n} changed"), theme::git_modified()),
        };
        self.text_tabular(
            gpu,
            &gpu.small_right,
            c,
            &summary,
            Rect::new(h.x, h.y, h.w - pad, h.h),
        );

        let visible = f.rows.iter().skip(f.scroll);
        let badge_w = 18.0;
        for (r, row) in l.rows.iter().zip(visible) {
            let node = f.tree.node(row.node);
            let x = r.x + pad + row.depth as f32 * m.file_indent;
            if node.dir {
                let chevron = if row.open { '\u{E70D}' } else { '\u{E76C}' };
                self.icon(
                    &gpu.icon_small,
                    theme::text_dim().with_alpha(0.8),
                    chevron,
                    Rect::new(x - 2.0, r.y, 14.0, r.h),
                );
            }
            let name_c = node.change.map_or(theme::text(), theme::change_color);
            let name_x = x + 14.0;
            let name = Rect::new(name_x, r.y, r.right() - pad - badge_w - name_x, r.h);
            self.text(&gpu.body, name_c, &row.label, name);

            let Some(change) = node.change else {
                continue;
            };
            let badge = Rect::new(r.right() - pad - badge_w, r.y, badge_w, r.h);
            if node.dir {
                let (dx, dy) = (badge.right() - 4.0, badge.y + badge.h / 2.0);
                let hot = theme::change_color(change).mix(Color::rgb(0xFFFFFF), 0.3);
                self.emit(shine::Emitter::Dot {
                    x: dx,
                    y: dy,
                    radius: 2.5,
                    c: hot.fade(0.4),
                });
                let dot = D2D1_ELLIPSE {
                    point: Vector2 { X: dx, Y: dy },
                    radiusX: 2.5,
                    radiusY: 2.5,
                };
                self.brush.SetColor(&color(theme::change_color(change)));
                self.rt.FillEllipse(&dot, self.brush);
            } else {
                self.text(
                    &gpu.small_right,
                    theme::change_color(change),
                    change.letter(),
                    badge,
                );
            }
        }

        // Where the view is in a list longer than the tile.
        let shown = l.rows.len();
        if shown > 0 && f.rows.len() > shown {
            let body = l.body();
            let track = shown as f32 * m.file_row_h;
            let total = f.rows.len() as f32;
            let thumb_h = (track * shown as f32 / total).max(12.0);
            let thumb_y = body.y + (track - thumb_h) * f.scroll as f32 / (total - shown as f32);
            self.fill_rounded(
                &Rect::new(body.right() - 4.0, thumb_y, 3.0, thumb_h),
                1.5,
                theme::text_dim().with_alpha(0.5),
            );
        }
    }

    unsafe fn text(&self, fmt: &IDWriteTextFormat, c: Color, s: &str, r: Rect) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let wide: Vec<u16> = s.encode_utf16().collect();
        self.brush.SetColor(&color(c));
        self.rt.DrawText(
            &wide,
            fmt,
            &rect(&r),
            self.brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    unsafe fn icon(&self, fmt: &IDWriteTextFormat, c: Color, glyph: char, r: Rect) {
        let mut buf = [0u8; 4];
        self.text(fmt, c, glyph.encode_utf8(&mut buf), r);
    }

    /// Text with every digit the same width, so a counting age does not
    /// shuffle the letters beside it each second.
    unsafe fn text_tabular(&self, gpu: &Gpu, fmt: &IDWriteTextFormat, c: Color, s: &str, r: Rect) {
        let Some(layout) = self.layout(gpu, fmt, s, r) else {
            return;
        };
        if let Ok(typography) = gpu.dw.CreateTypography() {
            let _ = typography.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            });
            let _ = layout.SetTypography(&typography, whole(s));
        }
        self.draw_layout(&layout, c, r);
    }

    /// Small capitals read better with air between the letters.
    unsafe fn text_spaced(
        &self,
        gpu: &Gpu,
        fmt: &IDWriteTextFormat,
        c: Color,
        s: &str,
        spacing: f32,
        r: Rect,
    ) {
        let Some(layout) = self.layout(gpu, fmt, s, r) else {
            return;
        };
        if let Ok(l1) = layout.cast::<IDWriteTextLayout1>() {
            let _ = l1.SetCharacterSpacing(0.0, spacing, 0.0, whole(s));
        }
        self.draw_layout(&layout, c, r);
    }

    unsafe fn layout(
        &self,
        gpu: &Gpu,
        fmt: &IDWriteTextFormat,
        s: &str,
        r: Rect,
    ) -> Option<IDWriteTextLayout> {
        if r.w <= 0.0 || r.h <= 0.0 {
            return None;
        }
        let wide: Vec<u16> = s.encode_utf16().collect();
        gpu.dw.CreateTextLayout(&wide, fmt, r.w, r.h).ok()
    }

    unsafe fn draw_layout(&self, layout: &IDWriteTextLayout, c: Color, r: Rect) {
        self.brush.SetColor(&color(c));
        self.rt.DrawTextLayout(
            Vector2 { X: r.x, Y: r.y },
            layout,
            self.brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
    }

    /// Notes whether title `which`, `full` DIPs wide and drawn in `room`,
    /// was cut short.
    fn note_trim(&self, which: Titled, full: f32, room: f32) {
        if let Some(t) = self.trimmed.filter(|_| crate::tip::cut(full, room)) {
            t.borrow_mut().insert(which);
        }
    }

    /// How wide a line of text is.
    unsafe fn measure(&self, gpu: &Gpu, fmt: &IDWriteTextFormat, s: &str) -> f32 {
        line_width(gpu, fmt, s)
    }
}

/// How wide a line of text is in `fmt`, uncut.
pub fn line_width(gpu: &Gpu, fmt: &IDWriteTextFormat, s: &str) -> f32 {
    let wide: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        gpu.dw
            .CreateTextLayout(&wide, fmt, 10_000.0, 100.0)
            .and_then(|l| {
                let mut m = Default::default();
                l.GetMetrics(&mut m)
                    .map(|_| m.widthIncludingTrailingWhitespace)
            })
            .unwrap_or(0.0)
    }
}

/// Each tile with where it is this frame and how it looks.
fn tiles<'a>(scene: &'a Scene) -> impl Iterator<Item = (Rect, &'a Session, Look)> + 'a {
    scene
        .layout
        .tiles
        .iter()
        .zip(scene.sessions)
        .enumerate()
        .map(|(i, (rect, s))| {
            let look = scene
                .looks
                .get(i)
                .copied()
                .unwrap_or_else(|| Look::still(rect.y));
            (Rect::new(rect.x, look.y, rect.w, rect.h), *s, look)
        })
}

fn icon_centre(r: &Rect) -> (f32, f32) {
    // Far enough from the lamp that the rune stone stands clear of it.
    (r.x + 35.0, r.y + r.h / 2.0)
}

/// Whether tile `i`, at `r`, lies under the key being dragged, which is
/// drawn over it: light drawn each frame over the kept layer would show
/// through that key, so such a tile gives none while it is covered.
fn under_held(scene: &Scene, i: usize, r: &Rect) -> bool {
    let Some(h) = scene.held.filter(|&h| h != i) else {
        return false;
    };
    tiles(scene).nth(h).is_some_and(|(k, _, _)| {
        k.x < r.right() && r.x < k.right() && k.y < r.bottom() && r.y < k.bottom()
    })
}

/// Where a tile's lamp sits: a slot down its left edge.
fn lamp_rect(r: &Rect) -> Rect {
    Rect::new(r.x + 12.0, r.y + 14.0, 4.0, r.h - 28.0)
}

/// One line of body text, what a field's placeholder takes up.
const FIELD_LINE_H: f32 = 19.0;

/// A field's text laid out for drawing and for the caret. One line runs on
/// past the field and scrolls; notes wrap at its width and scroll down.
pub fn field_layout(
    gpu: &Gpu,
    s: &str,
    inner: &Rect,
    multiline: bool,
) -> Result<IDWriteTextLayout> {
    let wide: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let (w, h) = if multiline {
            (inner.w, 10_000.0)
        } else {
            (100_000.0, inner.h)
        };
        let l = gpu.dw.CreateTextLayout(&wide, &gpu.body, w, h)?;
        let none = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_NONE,
            delimiter: 0,
            delimiterCount: 0,
        };
        l.SetTrimming(&none, None)?;
        if multiline {
            l.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
        }
        Ok(l)
    }
}

/// Text that wraps at `width`, from the top.
pub fn wrapped(
    gpu: &Gpu,
    fmt: &IDWriteTextFormat,
    s: &str,
    width: f32,
) -> Result<IDWriteTextLayout> {
    let wide: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let l = gpu.dw.CreateTextLayout(&wide, fmt, width, 10_000.0)?;
        l.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
        l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
        Ok(l)
    }
}

/// How wide and tall laid out text is.
pub fn text_size(l: &IDWriteTextLayout) -> (f32, f32) {
    let mut m = Default::default();
    match unsafe { l.GetMetrics(&mut m) } {
        Ok(()) => (m.widthIncludingTrailingWhitespace, m.height),
        Err(_) => (0.0, 0.0),
    }
}

/// The caret before UTF-16 offset `at`, as a rect one line tall.
pub fn caret_at(l: &IDWriteTextLayout, at: u32) -> Rect {
    let (mut x, mut y) = (0.0, 0.0);
    let mut hit = DWRITE_HIT_TEST_METRICS::default();
    let _ = unsafe { l.HitTestTextPosition(at, false, &mut x, &mut y, &mut hit) };
    Rect::new(x, hit.top, 1.0, hit.height.max(FIELD_LINE_H - 2.0))
}

/// The left and right edge of the drawn caret for a caret at `x`. It
/// starts a little right of `x`, because a line flush with (or centred on)
/// the edge of the glyph before it reads as part of that glyph, and the
/// last letter typed is the one people check. Mid-text the gap falls in
/// the next glyph's side bearing, so it still reads as between the two.
pub fn caret_edges(x: f32) -> (f32, f32) {
    const GAP: f32 = 1.5;
    const WIDTH: f32 = 1.5;
    let left = x.round() + GAP;
    (left, left + WIDTH)
}

/// The UTF-16 offset nearest a point.
pub fn offset_at(l: &IDWriteTextLayout, x: f32, y: f32) -> u32 {
    let (mut trailing, mut inside) = (BOOL(0), BOOL(0));
    let mut hit = DWRITE_HIT_TEST_METRICS::default();
    let _ = unsafe { l.HitTestPoint(x, y, &mut trailing, &mut inside, &mut hit) };
    hit.textPosition + if trailing.as_bool() { hit.length } else { 0 }
}

/// The boxes a run of text covers, one a line.
pub fn range_rects(l: &IDWriteTextLayout, at: u32, len: u32) -> Vec<Rect> {
    if len == 0 {
        return Vec::new();
    }
    unsafe {
        let mut n = 0u32;
        let _ = l.HitTestTextRange(at, len, 0.0, 0.0, None, &mut n);
        let mut hits = vec![DWRITE_HIT_TEST_METRICS::default(); n as usize];
        if l.HitTestTextRange(at, len, 0.0, 0.0, Some(&mut hits), &mut n)
            .is_err()
        {
            return Vec::new();
        }
        hits.iter()
            .take(n as usize)
            .map(|h| Rect::new(h.left, h.top, h.width, h.height))
            .collect()
    }
}

fn whole(s: &str) -> DWRITE_TEXT_RANGE {
    DWRITE_TEXT_RANGE {
        startPosition: 0,
        length: s.encode_utf16().count() as u32,
    }
}

fn rounded(r: &Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: rect(r),
        radiusX: radius.max(0.0),
        radiusY: radius.max(0.0),
    }
}

pub(crate) fn color(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

fn rect(r: &Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_edge_fades_inward_and_a_window_edge_does_not() {
        assert_eq!(fade_bands((40.0, 300.0), 300.0, 28.0), vec![(40.0, 68.0)]);
        assert_eq!(fade_bands((0.0, 200.0), 300.0, 28.0), vec![(200.0, 172.0)]);
        assert_eq!(fade_bands((0.0, 300.0), 300.0, 28.0), vec![]);
        // A sliver narrower than the fade fades across all of it.
        assert_eq!(
            fade_bands((290.0, 300.0), 400.0, 28.0),
            vec![(290.0, 300.0), (300.0, 290.0)]
        );
        assert_eq!(fade_bands((50.0, 50.0), 300.0, 28.0), vec![]);
    }
}
