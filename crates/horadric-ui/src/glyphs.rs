//! Draws a terminal [`Frame`] with Direct2D glyph runs.
//!
//! One monospace font, four faces. Every glyph in a run is given the cell
//! width as its advance, so text lands exactly on the grid no matter what the
//! font's own advances say. Characters the font lacks go through DirectWrite
//! font fallback one at a time, each pinned to its own cell.
//!
//! A pane is a screen set into the stage's faceplate: a bezel of plate
//! round it, the glass sunk in with rounded corners and shade under its top
//! edge, and the session's name printed on the plate above it beside a
//! lamp.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::rc::Rc;

use alacritty_terminal::vte::ansi::{CursorShape, Rgb};
use windows::core::Interface;
use windows::core::{w, Result, BOOL, HSTRING};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1HwndRenderTarget, ID2D1LinearGradientBrush, ID2D1RenderTarget, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteFont1, IDWriteFontCollection, IDWriteFontFace, IDWriteFontFamily,
    IDWriteTextFormat, IDWriteTextLayout, DWRITE_FONT_METRICS, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE, DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_GLYPH_METRICS, DWRITE_GLYPH_OFFSET,
    DWRITE_GLYPH_RUN, DWRITE_MEASURING_MODE_NATURAL, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows_numerics::{Matrix3x2, Vector2};

use crate::favicon::{self, Favicon};
use crate::frame::{Decoration, Frame, BOLD, ITALIC};
use crate::layout::Rect;
use crate::light::{Bloom, Light};
use crate::particles::{self, Burst};
use crate::render::{self, hwnd_target, Gpu};
use crate::sky::SkyFrame;
use crate::sparks::{self, Ash, Burn, Fx, Ink};
use crate::theme::{self, Color};
use crate::{rain, viewport};
use horadric_core::sanctuary::Kind;
use horadric_core::saved::Side;

/// Cascadia ships with Windows 11. Consolas is on every Windows since Vista.
const FAMILIES: [&str; 2] = ["Cascadia Mono", "Consolas"];

/// Space between the grid and the edge of the glass, in DIPs.
pub const PAD: f32 = 14.0;

/// The plate between the glass and the pane's edge, in DIPs. None: the
/// glass runs to the pane's edge, so a pane is its header and its glass
/// and nothing round them.
pub const BEZEL: f32 = 0.0;

/// The glass's corners, in DIPs.
const SCREEN_RADIUS: f32 = 6.0;

/// The pane's own corners, round the glass's at the bezel's distance so
/// the two curves run parallel.
const PANE_RADIUS: f32 = SCREEN_RADIUS + BEZEL;

/// Height of a pane's header, in DIPs: the plate above the glass that the
/// name is printed on.
pub const HEADER_H: f32 = 22.0;

/// Where a header's name starts, after its lamp.
pub const NAME_LEFT: f32 = BEZEL + 8.0;

/// How wide `name` is printed in a header, never more than `max`.
pub fn name_width(gpu: &Gpu, name: &str, max: f32) -> f32 {
    let name: Vec<u16> = name.encode_utf16().collect();
    unsafe {
        gpu.dw
            .CreateTextLayout(&name, &gpu.title, max.max(0.0), HEADER_H)
            .and_then(|l| {
                let mut m = Default::default();
                l.GetMetrics(&mut m)
                    .map(|_| m.widthIncludingTrailingWhitespace)
            })
            .unwrap_or(max)
    }
}

/// Where the glass starts, below the header.
pub const SCREEN_TOP: f32 = HEADER_H;

/// Where the first cell of the grid is drawn, in DIPs from the pane's top
/// left.
pub fn grid_origin() -> (f32, f32) {
    (BEZEL + PAD, SCREEN_TOP + PAD)
}

/// The pixel rectangle of the cell at `row` and `col`, from the pane's top
/// left, at `scale` pixels per DIP.
pub fn cell_rect(cell: &CellSize, row: usize, col: usize, scale: f32) -> [i32; 4] {
    let (ox, oy) = grid_origin();
    let x = ox + col as f32 * cell.w;
    let y = oy + row as f32 * cell.h;
    [
        (x * scale).round() as i32,
        (y * scale).round() as i32,
        ((x + cell.w) * scale).round() as i32,
        ((y + cell.h) * scale).round() as i32,
    ]
}

/// How much of a pane `width` by `height` DIPs the grid can have.
pub fn grid_room(width: f32, height: f32) -> (f32, f32) {
    let (x, y) = grid_origin();
    (width - 2.0 * x, height - y - PAD - BEZEL)
}

/// The strip above a pane's grid: which session it is, its buttons, and
/// the handle it is dragged by.
pub struct Header<'a> {
    pub name: &'a str,
    /// What the agent says it is doing, dimmer, after the name.
    pub detail: &'a str,
    /// The project's colour, under the header of the pane with the keyboard.
    pub accent: Color,
    /// Has the keyboard.
    pub active: bool,
    /// Being dragged to another place in the grid.
    pub lifted: bool,
    /// Ends in a cross that closes it, a square [`HEADER_H`] wide.
    pub close: bool,
    /// Has the button that zooms it, a square left of the cross, and
    /// whether it is zoomed now.
    pub zoom: Option<bool>,
    /// A browser pane's back, forward and reload and its address, in
    /// place of the name.
    pub bar: Option<Bar<'a>>,
    /// The sanctuary's place buttons, before the header's own, with the
    /// side it stands on lit. None on every other pane.
    pub places: Option<Option<Side>>,
}

/// A browser pane's address bar, as a browser has one.
pub struct Bar<'a> {
    /// The page's address, or what is being typed over it.
    pub text: &'a str,
    /// While it is being typed in: the caret and the selection, in UTF-16
    /// offsets.
    pub edit: Option<BarEdit>,
    pub back: bool,
    pub forward: bool,
    /// The page has a size of its own, so the size button is lit.
    pub sized: bool,
    /// The zoom the user gave the page, as a percent, where it is not 100.
    pub zoom: Option<u32>,
    /// The side the pane stands on beside the grid, whose place button is
    /// lit. None in the grid.
    pub dock: Option<Side>,
    /// It stands in a window of its own, so the pop out button is lit.
    pub popped: bool,
    /// What each tab is called, in the strip along the glass's top.
    pub tabs: &'a [String],
    /// The tab shown.
    pub tab: usize,
    /// The session whose agent works in each tab, where one does.
    pub badges: &'a [Option<TabBadge>],
    /// Each tab's site's picture, where it has one.
    pub icons: &'a [Option<Rc<Favicon>>],
    /// The tab being carried to a new place and how far, in DIPs.
    pub carried: Option<(usize, f32)>,
    /// How far the strip is scrolled, in DIPs, once its tabs no longer
    /// fit at their narrowest.
    pub tab_scroll: f32,
    /// Which tabs are loading a page: each cuts a rune where its lamp is.
    pub loading: &'a [bool],
    /// The shown tab is loading, so the reload button stops it instead.
    pub stops: bool,
    /// The clock the loading runes are cut by. None while animations are
    /// off, which leaves them whole and still.
    pub clock: Option<std::time::Duration>,
    /// The file the shown tab shows, its name and the Forge's buttons,
    /// which put the Forge's bar where the address would be. None for a
    /// web page.
    pub forge: Option<&'a crate::forge::bar::Shown>,
    /// What the mouse is over, drawn a little brighter.
    pub hot: Option<Hot>,
    /// The mouse's button is down on what it is over.
    pub pressed: bool,
}

/// A part of a browser pane's bar or tab strip that answers a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hot {
    Bar(BarHit),
    Tab(TabHit),
    /// A button of the Forge's bar, in the address field's place.
    Forge(crate::forge::bar::Button),
}

/// A button's ink under the mouse: most of the way to the text's.
fn hot_ink(ink: Color) -> Color {
    ink.mix(theme::text(), 0.7)
}

/// The mark on a tab an agent works in: its session's initial on a disc
/// in the colour of what the session is doing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabBadge {
    pub letter: char,
    pub ink: Color,
}

/// The letter that stands for a session on a tab: the first letter or
/// digit of its name, in capitals, or a dot for a name with none.
pub fn badge_letter(label: &str) -> char {
    label
        .chars()
        .find(|c| c.is_alphanumeric())
        .and_then(|c| c.to_uppercase().next())
        .unwrap_or('\u{2022}')
}

/// A tab badge's radius, in DIPs.
const BADGE_R: f32 = 6.5;

/// A site's picture on its tab, in DIPs square.
const ICON: f32 = 16.0;

/// Height of a browser pane's tab strip, a row of keys on the plate
/// between its address bar and its glass.
pub const TABS_H: f32 = HEADER_H + 4.0;
/// A tab's widest. Past that many tabs share the strip.
const TAB_MAX: f32 = 220.0;
/// A tab's narrowest with its gap: a key with room for its site's picture
/// and nothing else. More tabs than fit at that scroll.
const TAB_MIN: f32 = 28.0 + TAB_GAP;
/// The shown tab's narrowest with its gap, which keeps its cross.
const TAB_SHOWN_MIN: f32 = 3.0 * TAB_CROSS + TAB_GAP;
/// A key narrower than this has no room for a name: it shows its site's
/// picture alone, in its middle.
const TAB_NAMED: f32 = 48.0;
/// A loading tab cutting its rune and holding it, over and over, at the
/// pace a working hireling cuts its own.
const TAB_CARVE: std::time::Duration = std::time::Duration::from_millis(1800);
/// A loading tab's rune, in DIPs tall, and how wide it is cut.
const TAB_RUNE_H: f32 = 11.0;
const TAB_RUNE_STROKE: f32 = 1.1;
/// The new tab button's width, after the last tab.
const TAB_NEW: f32 = HEADER_H;
/// A tab's cross, at its right end.
const TAB_CROSS: f32 = 20.0;
/// Between two tabs: plate showing between keys.
const TAB_GAP: f32 = 5.0;
/// Between the strip's ends and the glass's edges.
const TAB_INSET: f32 = 0.0;
/// A tab key's top and bottom in the strip, room left under it for its
/// side and its shadow.
const TAB_KEY_TOP: f32 = 3.0;
const TAB_KEY_H: f32 = 21.0;
const TAB_RADIUS: f32 = 5.0;

/// Where a browser pane's tabs go, in DIPs from its left.
#[derive(Debug, Clone, PartialEq)]
pub struct TabLayout {
    /// Each tab's left and right edges.
    pub tabs: Vec<(f32, f32)>,
    /// Where each tab's cross starts, where it is wide enough for one.
    pub crosses: Vec<Option<f32>>,
    /// Where the new tab button starts.
    pub new: f32,
    /// Where the Forge's button starts, after the new tab button.
    pub forge: f32,
    /// The part of the strip the tabs have, left and right. A tab
    /// scrolled past either end is cut off there.
    pub view: (f32, f32),
    /// How far the tabs are scrolled left, and the furthest they can be:
    /// both nothing while they all fit.
    pub scroll: f32,
    pub reach: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabHit {
    Tab(usize),
    Close(usize),
    New,
    /// The Forge's home for the project, its files.
    Forge,
}

/// `count` tabs in a pane `width` DIPs wide, the tab `shown` the one on
/// the glass, scrolled `scroll` DIPs: as wide as [`TAB_MAX`] while they
/// fit and sharing the strip when they do not, then the new tab button
/// and the Forge's.
///
/// Sharing stops where it would cost the shown tab its cross: from there
/// it keeps [`TAB_SHOWN_MIN`] and the rest share what is left, down to
/// [`TAB_MIN`] each. More tabs than that scroll, the two buttons staying
/// at the strip's end.
pub fn tab_layout(width: f32, count: usize, shown: usize, scroll: f32) -> TabLayout {
    let left = BEZEL + TAB_INSET;
    let room = (width - BEZEL - TAB_INSET - left - 2.0 * TAB_NEW).max(0.0);
    let even = if count == 0 {
        0.0
    } else {
        (room / count as f32).min(TAB_MAX)
    };
    // The shown tab's step and every other's.
    let (wide, each) = if even >= TAB_SHOWN_MIN || count < 2 || shown >= count {
        (even, even)
    } else {
        let rest = (room - TAB_SHOWN_MIN) / (count - 1) as f32;
        (TAB_SHOWN_MIN, rest.max(TAB_MIN))
    };
    let step = |i: usize| if i == shown { wide } else { each };
    let total: f32 = (0..count).map(step).sum();
    // Shares that add up to the room can miss it by a hair.
    let reach = Some(total - room)
        .filter(|over| *over > 0.01)
        .unwrap_or(0.0);
    let scroll = scroll.clamp(0.0, reach);
    let mut at = left - scroll;
    let tabs: Vec<(f32, f32)> = (0..count)
        .map(|i| {
            let l = at;
            at += step(i);
            (l, (at - TAB_GAP).max(l))
        })
        .collect();
    // A hair of slack, since a scrolled key's width is not exact.
    let crosses = tabs
        .iter()
        .map(|&(l, r)| (r - l >= 3.0 * TAB_CROSS - 0.01).then_some(r - TAB_CROSS))
        .collect();
    let new = left + total.min(room);
    TabLayout {
        tabs,
        crosses,
        new,
        forge: new + TAB_NEW,
        view: (left, new),
        scroll,
        reach,
    }
}

/// How far the strip has to be scrolled for the tab `shown` to be in
/// view whole, starting from `scroll`: no further than it takes, so the
/// strip stays where it was when the tab already shows.
pub fn tab_reveal(width: f32, count: usize, shown: usize, scroll: f32) -> f32 {
    let l = tab_layout(width, count, shown, scroll);
    let Some(&(a, b)) = l.tabs.get(shown) else {
        return l.scroll;
    };
    let by = if a < l.view.0 {
        a - l.view.0
    } else {
        (b + TAB_GAP - l.view.1).max(0.0)
    };
    (l.scroll + by).clamp(0.0, l.reach)
}

/// The strip's scroll after the wheel turned `notches` over it, towards
/// the user for the tabs further right, two narrow tabs a notch.
pub fn tab_wheel(l: &TabLayout, notches: i32) -> f32 {
    (l.scroll - notches as f32 * 2.0 * TAB_MIN).clamp(0.0, l.reach)
}

/// What in the tab strip is under `x`, a point in it.
pub fn tab_hit(l: &TabLayout, x: f32) -> Option<TabHit> {
    if x >= l.new && x < l.new + TAB_NEW {
        return Some(TabHit::New);
    }
    if x >= l.forge && x < l.forge + TAB_NEW {
        return Some(TabHit::Forge);
    }
    if x < l.view.0 || x >= l.view.1 {
        return None;
    }
    let i = l.tabs.iter().position(|&(a, b)| x >= a && x < b)?;
    match l.crosses[i] {
        Some(c) if x >= c => Some(TabHit::Close(i)),
        _ => Some(TabHit::Tab(i)),
    }
}

/// How far the tab at `i` is from the next one's place: its key and the
/// gap after it.
fn tab_step(l: &TabLayout, i: usize) -> f32 {
    l.tabs.get(i).map_or(0.0, |&(a, b)| b - a + TAB_GAP)
}

/// One step along the strip for the tab `from` while it is carried: the
/// width of the tabs it passes. The shown tab may be wider than the
/// rest, and it is the one carried, so this is the narrowest other.
fn tab_pass(l: &TabLayout, from: usize) -> f32 {
    let pass = (0..l.tabs.len())
        .filter(|&i| i != from)
        .map(|i| tab_step(l, i))
        .fold(f32::INFINITY, f32::min);
    if pass.is_finite() {
        pass
    } else {
        0.0
    }
}

/// The place the tab `from` drops into, carried `dx` DIPs along the strip:
/// the one its middle is nearest, never past either end.
pub fn tab_slot(l: &TabLayout, from: usize, dx: f32) -> usize {
    let step = tab_pass(l, from);
    let last = l.tabs.len().saturating_sub(1);
    if step <= 0.0 || from > last {
        return from.min(last);
    }
    (from as f32 + dx / step).round().clamp(0.0, last as f32) as usize
}

/// How far each tab is drawn from its place while the tab `from` is
/// carried `dx` DIPs: it under the pointer, kept to the strip, and the
/// ones between its place and where it would drop moved over by its
/// width to open the gap for it.
pub fn tab_offsets(l: &TabLayout, from: usize, dx: f32) -> Vec<f32> {
    let count = l.tabs.len();
    if from >= count {
        return vec![0.0; count];
    }
    let (own, pass) = (tab_step(l, from), tab_pass(l, from));
    let to = tab_slot(l, from, dx);
    (0..count)
        .map(|i| {
            if i == from {
                dx.clamp(-(from as f32) * pass, (count - 1 - from) as f32 * pass)
            } else if from < i && i <= to {
                -own
            } else if to <= i && i < from {
                own
            } else {
                0.0
            }
        })
        .collect()
}

/// A browser pane's page laid out at a size of its own: a rim round it,
/// grips on its right and bottom edges, and its size under it.
pub struct PageFrame<'a> {
    /// Left, top, right, bottom in DIPs.
    pub page: [f32; 4],
    pub label: &'a str,
    /// Being resized, so the grips and the label are lit.
    pub dragging: bool,
}

#[derive(Clone, Copy)]
pub struct BarEdit {
    pub caret: u32,
    pub selection: (u32, u32),
}

/// Shown in an empty address field.
pub const BAR_PLACEHOLDER: &str = "Search or type an address";

/// Where a browser pane's header puts its parts, in DIPs from its left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BarLayout {
    pub back: f32,
    pub forward: f32,
    pub reload: f32,
    /// The button for the page's size.
    pub size: f32,
    /// The buttons that stand the pane on the left, on top and on the
    /// right of the stage, [`PLACE_W`] wide each.
    pub places: [(Side, f32); 3],
    /// The button that pops the browser out into a window of its own, or
    /// back onto the stage, [`PLACE_W`] wide.
    pub pop: f32,
    /// The field's left and right edges.
    pub field: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarHit {
    Back,
    Forward,
    Reload,
    Size,
    Place(Side),
    Pop,
    Field,
}

/// A place button's width, narrower than a square so the three fit.
pub const PLACE_W: f32 = 20.0;

/// Room between the field's edge and its text.
pub const BAR_INSET: f32 = 8.0;
/// Between the field and the header's top and bottom.
const BAR_MARGIN: f32 = 3.0;
/// Room at the field's right end for the page's zoom, "500%" at most.
const BAR_ZOOM_W: f32 = 40.0;

/// Back, forward, reload and size after the lamp, one square each, the
/// three place buttons and the pop out button, then the field up to the
/// zoom button or the cross.
pub fn bar_layout(width: f32, zoom: bool, close: bool) -> BarLayout {
    let back = BEZEL + 14.0;
    let forward = back + HEADER_H;
    let reload = forward + HEADER_H;
    let size = reload + HEADER_H;
    let end = header_buttons(width, zoom, close).start(width);
    let first = size + HEADER_H + 2.0;
    let places = [Side::Left, Side::Top, Side::Right];
    let places = std::array::from_fn(|i| (places[i], first + i as f32 * PLACE_W));
    let pop = first + 3.0 * PLACE_W;
    let left = pop + PLACE_W + 6.0;
    BarLayout {
        back,
        forward,
        reload,
        size,
        places,
        pop,
        field: (left, (end - 4.0).max(left)),
    }
}

/// The sanctuary's place buttons, left, top and right, [`PLACE_W`] wide
/// each and ending a little before the header's buttons.
pub fn header_places(width: f32, zoom: bool, close: bool) -> [(Side, f32); 3] {
    let first = header_buttons(width, zoom, close).start(width) - 4.0 - 3.0 * PLACE_W;
    let places = [Side::Left, Side::Top, Side::Right];
    std::array::from_fn(|i| (places[i], first + i as f32 * PLACE_W))
}

/// The place button under `x`, a point in the header.
pub fn place_hit(places: &[(Side, f32); 3], x: f32) -> Option<Side> {
    places
        .iter()
        .find(|(_, at)| x >= *at && x < at + PLACE_W)
        .map(|&(side, _)| side)
}

/// What in the address bar is under `x`, a point in the header.
pub fn bar_hit(l: &BarLayout, x: f32) -> Option<BarHit> {
    let on = |at: f32| x >= at && x < at + HEADER_H;
    if on(l.back) {
        Some(BarHit::Back)
    } else if on(l.forward) {
        Some(BarHit::Forward)
    } else if on(l.reload) {
        Some(BarHit::Reload)
    } else if on(l.size) {
        Some(BarHit::Size)
    } else if let Some(side) = place_hit(&l.places, x) {
        Some(BarHit::Place(side))
    } else if x >= l.pop && x < l.pop + PLACE_W {
        Some(BarHit::Pop)
    } else if x >= l.field.0 && x < l.field.1 {
        Some(BarHit::Field)
    } else {
        None
    }
}

/// How far the field's text is scrolled left so the caret at `caret_x`
/// shows in a field `view` wide: not at all until it runs past the end.
pub fn bar_scroll(caret_x: f32, view: f32) -> f32 {
    (caret_x + 2.0 - view).max(0.0)
}

/// The width the field's text is laid out in, for drawing and for where a
/// click lands.
pub fn bar_view(l: &BarLayout) -> f32 {
    (l.field.1 - l.field.0 - 2.0 * BAR_INSET).max(0.0)
}

/// The address laid out on one line, as the field draws it.
pub fn bar_text(gpu: &Gpu, text: &str) -> Result<IDWriteTextLayout> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let l = gpu
            .dw
            .CreateTextLayout(&wide, &gpu.small, 100_000.0, HEADER_H)?;
        l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(l)
    }
}

/// Where each of a header's buttons starts, from its left.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Buttons {
    pub zoom: Option<f32>,
    pub close: Option<f32>,
}

impl Buttons {
    /// Where the first button starts, or the glass's right edge when there
    /// is none: what the name or the address runs up to.
    pub fn start(&self, width: f32) -> f32 {
        self.zoom.or(self.close).unwrap_or(width - BEZEL)
    }
}

/// Where a header's name has to stop in a pane `width` DIPs wide: at its
/// buttons, or at the sanctuary's place buttons before them when it has
/// them (`places`).
pub fn name_right(width: f32, zoom: bool, close: bool, places: bool) -> f32 {
    if places {
        return header_places(width, zoom, close)[0].1 - 4.0;
    }
    let at = header_buttons(width, zoom, close);
    if at == Buttons::default() {
        width - 8.0
    } else {
        at.start(width)
    }
}

/// Where a header's buttons start in a pane `width` DIPs wide: the zoom
/// button's, then the cross's. They end over the
/// glass's right edge.
pub fn header_buttons(width: f32, zoom: bool, close: bool) -> Buttons {
    let mut end = width - BEZEL;
    let mut place = |on: bool| {
        on.then(|| {
            end -= HEADER_H;
            end
        })
    };
    let close = place(close);
    let zoom = place(zoom);
    Buttons { zoom, close }
}

/// The search bar over a pane's top right corner, while it is open.
pub struct FindBar<'a> {
    pub query: &'a str,
    /// After the query, dimmer: "No match", or a hint while it is empty.
    pub status: &'a str,
}

/// The search bar's size in DIPs, and its distance from the edges.
const FIND_W: f32 = 320.0;
const FIND_H: f32 = 30.0;
const FIND_INSET: f32 = 8.0;

/// Behind the search bar: the plate, tinted toward the blue of a
/// selection.
fn header_bg() -> Color {
    theme::window_bg()
}

/// Cell geometry in DIPs, snapped so every cell edge is a whole device pixel.
/// Without the snap, backgrounds of neighbouring cells leave hairline seams.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellSize {
    pub w: f32,
    pub h: f32,
    /// From the top of the cell to the baseline.
    pub baseline: f32,
    pub underline: f32,
    pub strike: f32,
    pub stroke: f32,
}

pub struct Font {
    /// The family and its faces. A new family swaps them all at once.
    faces: RefCell<Faces>,
    /// For the characters drawn one at a time. They carry the size and the
    /// family, so a new size or family makes new ones.
    formats: RefCell<[IDWriteTextFormat; 4]>,
    dw: IDWriteFactory,
    /// In DIPs, the same for every pane.
    size: Cell<f32>,
    cache: RefCell<HashMap<(char, u8), u16>>,
    /// The characters drawn one at a time, laid out once. Laying one out
    /// finds its fallback font, which is most of what drawing it costs.
    layouts: RefCell<HashMap<(String, u8), IDWriteTextLayout>>,
    /// The face the Matrix rain is drawn in and its glyphs, loaded the
    /// first time it rains.
    rain: RefCell<Option<(IDWriteFontFace, Vec<u16>)>>,
}

/// Loose characters kept laid out, at most. A screen of a script the font
/// lacks stays under it; more than that and the cache starts over.
const LAYOUTS: usize = 2048;

struct Faces {
    /// Regular, bold, italic, bold italic: indexed by the frame's style bits.
    faces: [IDWriteFontFace; 4],
    family: HSTRING,
    metrics: DWRITE_FONT_METRICS,
    /// Advance of `0` in design units. Monospace, so every glyph's.
    advance: u32,
}

const VARIANTS: [(DWRITE_FONT_WEIGHT, DWRITE_FONT_STYLE); 4] = [
    (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL),
    (DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_NORMAL),
    (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_ITALIC),
    (DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_ITALIC),
];

fn formats(dw: &IDWriteFactory, family: &HSTRING, size: f32) -> Result<[IDWriteTextFormat; 4]> {
    let format = |(weight, style): (DWRITE_FONT_WEIGHT, DWRITE_FONT_STYLE)| unsafe {
        let f = dw.CreateTextFormat(
            family,
            None,
            weight,
            style,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-us"),
        )?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok::<_, windows::core::Error>(f)
    };
    Ok([
        format(VARIANTS[0])?,
        format(VARIANTS[1])?,
        format(VARIANTS[2])?,
        format(VARIANTS[3])?,
    ])
}

/// The families to try in order: the one chosen, then the defaults. A
/// chosen family that was uninstalled falls through to them.
pub fn families(chosen: Option<&str>) -> Vec<&str> {
    let mut names: Vec<&str> = chosen
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .into_iter()
        .collect();
    for name in FAMILIES {
        if !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            names.push(name);
        }
    }
    names
}

/// The regular face of `family`, when it is installed.
unsafe fn regular_face(dw: &IDWriteFactory, family: &str) -> Option<IDWriteFontFace> {
    let collection = system_fonts(dw).ok()?;
    let mut index = 0u32;
    let mut exists = BOOL(0);
    collection
        .FindFamilyName(&HSTRING::from(family), &mut index, &mut exists)
        .ok()?;
    if !exists.as_bool() {
        return None;
    }
    collection
        .GetFontFamily(index)
        .ok()?
        .GetFirstMatchingFont(
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
        )
        .ok()?
        .CreateFontFace()
        .ok()
}

fn system_fonts(dw: &IDWriteFactory) -> Result<IDWriteFontCollection> {
    let mut collection: Option<IDWriteFontCollection> = None;
    unsafe { dw.GetSystemFontCollection(&mut collection, false)? };
    collection.ok_or_else(windows::core::Error::empty)
}

impl Faces {
    fn load(dw: &IDWriteFactory, chosen: Option<&str>) -> Result<Faces> {
        unsafe {
            let collection = system_fonts(dw)?;
            let names = families(chosen);
            let mut family_index = 0u32;
            let mut family_name = names[names.len() - 1];
            for name in &names {
                let mut exists = BOOL(0);
                collection.FindFamilyName(&HSTRING::from(*name), &mut family_index, &mut exists)?;
                if exists.as_bool() {
                    family_name = name;
                    break;
                }
            }
            let family = collection.GetFontFamily(family_index)?;

            let face = |(weight, style): (DWRITE_FONT_WEIGHT, DWRITE_FONT_STYLE)| {
                family
                    .GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, style)?
                    .CreateFontFace()
            };
            let faces = [
                face(VARIANTS[0])?,
                face(VARIANTS[1])?,
                face(VARIANTS[2])?,
                face(VARIANTS[3])?,
            ];

            let mut metrics = DWRITE_FONT_METRICS::default();
            faces[0].GetMetrics(&mut metrics);
            let zero = glyph_index(&faces[0], '0');
            let mut gm = DWRITE_GLYPH_METRICS::default();
            faces[0].GetDesignGlyphMetrics(&zero, 1, &mut gm, false)?;
            Ok(Faces {
                faces,
                family: HSTRING::from(family_name),
                metrics,
                advance: gm.advanceWidth.max(1),
            })
        }
    }
}

impl Font {
    /// The terminal font: `family` when it is installed, else the defaults.
    pub fn new(dw: &IDWriteFactory, family: Option<&str>, size: f32) -> Result<Font> {
        let faces = Faces::load(dw, family)?;
        Ok(Font {
            formats: RefCell::new(formats(dw, &faces.family, size)?),
            faces: RefCell::new(faces),
            dw: dw.clone(),
            size: Cell::new(size),
            cache: RefCell::new(HashMap::new()),
            layouts: RefCell::new(HashMap::new()),
            rain: RefCell::new(None),
        })
    }

    /// The face for the rain and the glyphs of [`rain::CHARS`] it has: a
    /// Japanese face for the katakana where one is installed, otherwise the
    /// terminal's own with the digits and signs.
    fn rain_glyphs(&self) -> (IDWriteFontFace, Vec<u16>) {
        if let Some(r) = self.rain.borrow().as_ref() {
            return r.clone();
        }
        let japanese = ["MS Gothic", "Yu Gothic", "Meiryo"]
            .iter()
            .find_map(|name| unsafe { regular_face(&self.dw, name) })
            .filter(|f| glyph_index(f, '\u{FF71}') != 0);
        let face = japanese.unwrap_or_else(|| self.faces.borrow().faces[0].clone());
        let glyphs: Vec<u16> = rain::CHARS
            .chars()
            .map(|c| glyph_index(&face, c))
            .filter(|&g| g != 0)
            .collect();
        *self.rain.borrow_mut() = Some((face.clone(), glyphs.clone()));
        (face, glyphs)
    }

    pub fn size(&self) -> f32 {
        self.size.get()
    }

    /// The family in use, which is not the one asked for when that one is
    /// not installed.
    pub fn family(&self) -> String {
        self.faces.borrow().family.to_string()
    }

    /// Changes the size for every pane. They have to fit their grids again.
    pub fn set_size(&self, size: f32) -> Result<()> {
        *self.formats.borrow_mut() = formats(&self.dw, &self.faces.borrow().family, size)?;
        self.size.set(size);
        self.layouts.borrow_mut().clear();
        Ok(())
    }

    /// Changes the family for every pane. Its cells are another size, so
    /// they have to fit their grids again.
    pub fn set_family(&self, family: &str) -> Result<()> {
        let faces = Faces::load(&self.dw, Some(family))?;
        *self.formats.borrow_mut() = formats(&self.dw, &faces.family, self.size.get())?;
        *self.faces.borrow_mut() = faces;
        self.cache.borrow_mut().clear();
        self.layouts.borrow_mut().clear();
        Ok(())
    }

    /// Cell geometry at a DPI.
    pub fn cell(&self, dpi: u32) -> CellSize {
        let scale = dpi.max(96) as f32 / 96.0;
        let faces = self.faces.borrow();
        let m = &faces.metrics;
        let k = self.size.get() / m.designUnitsPerEm as f32;
        let snap_round = |dip: f32| (dip * scale).round().max(1.0) / scale;
        let snap_up = |dip: f32| (dip * scale).ceil().max(1.0) / scale;

        let ascent = m.ascent as f32 * k;
        let descent = m.descent as f32 * k;
        let gap = (m.lineGap.max(0)) as f32 * k;
        let w = snap_round(faces.advance as f32 * k);
        let h = snap_up(ascent + descent + gap);
        let baseline = snap_round(ascent + (h - ascent - descent) / 2.0);
        let stroke = snap_round((m.underlineThickness as f32 * k).max(1.0 / scale));
        CellSize {
            w,
            h,
            baseline,
            underline: snap_round(baseline - m.underlinePosition as f32 * k),
            strike: snap_round(baseline - m.strikethroughPosition as f32 * k),
            stroke,
        }
    }

    /// Glyph index for a character in a style, zero when the face lacks it.
    pub fn glyph(&self, c: char, style: u8) -> u16 {
        *self
            .cache
            .borrow_mut()
            .entry((c, style))
            .or_insert_with(|| glyph_index(&self.faces.borrow().faces[style as usize & 3], c))
    }

    /// `text` laid out in a style, from the cache when it was drawn before.
    fn layout(&self, text: &str, style: u8) -> Option<IDWriteTextLayout> {
        let key = (text.to_string(), style & 3);
        if let Some(l) = self.layouts.borrow().get(&key) {
            return Some(l.clone());
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        // Leading aligned and never wrapped, so the box only has to be big
        // enough: where the text starts does not depend on it.
        let room = self.size.get() * 4.0;
        let layout = unsafe {
            self.dw
                .CreateTextLayout(&wide, &self.formats.borrow()[key.1 as usize], room, room)
                .ok()?
        };
        let mut layouts = self.layouts.borrow_mut();
        if layouts.len() >= LAYOUTS {
            layouts.clear();
        }
        layouts.insert(key, layout.clone());
        Some(layout)
    }
}

/// The installed families whose regular face is monospaced, for the menu
/// that picks the terminal font.
pub fn monospaced(dw: &IDWriteFactory) -> Vec<String> {
    let mut names = Vec::new();
    let Ok(collection) = system_fonts(dw) else {
        return names;
    };
    unsafe {
        for i in 0..collection.GetFontFamilyCount() {
            let Ok(family) = collection.GetFontFamily(i) else {
                continue;
            };
            let mono = family
                .GetFirstMatchingFont(
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                )
                .and_then(|f| f.cast::<IDWriteFont1>())
                .is_ok_and(|f| f.IsMonospacedFont().as_bool());
            if let (true, Some(name)) = (mono, family_name(&family)) {
                names.push(name);
            }
        }
    }
    menu_names(names)
}

/// A family's English name, or its first when it has none.
fn family_name(family: &IDWriteFontFamily) -> Option<String> {
    unsafe {
        let names = family.GetFamilyNames().ok()?;
        let mut index = 0u32;
        let mut exists = BOOL(0);
        let _ = names.FindLocaleName(w!("en-us"), &mut index, &mut exists);
        if !exists.as_bool() {
            index = 0;
        }
        let len = names.GetStringLength(index).ok()? as usize;
        let mut buf = vec![0u16; len + 1];
        names.GetString(index, &mut buf).ok()?;
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

/// Sorted without regard to case, each once. Names that start with `@` are
/// the vertical twins of East Asian fonts, of no use to a terminal.
pub fn menu_names(mut names: Vec<String>) -> Vec<String> {
    names.retain(|n| !n.is_empty() && !n.starts_with('@'));
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

fn glyph_index(face: &IDWriteFontFace, c: char) -> u16 {
    let code = c as u32;
    let mut index = 0u16;
    unsafe {
        let _ = face.GetGlyphIndices(&code, 1, &mut index);
    }
    index
}

/// One terminal window's render target.
/// Where a pane's glass is this frame, for the light drawn in it.
struct Glass<'a> {
    font: &'a Font,
    cell: &'a CellSize,
    screen: &'a D2D_RECT_F,
    /// The glass inside the grid's margin.
    inner: &'a D2D_RECT_F,
    rain: Option<(u64, f32)>,
    /// The grid's top left.
    origin: (f32, f32),
    sky: Option<&'a SkyFrame>,
}

pub struct GridTarget {
    rt: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    /// The faceplate's light, top to bottom of the whole stage.
    plate: ID2D1LinearGradientBrush,
    /// A key's face, lit from above.
    face: ID2D1LinearGradientBrush,
    /// The theme the gradients were made in.
    theme: theme::Theme,
    /// The light in the glass and on the plate, bloomed over the pane.
    light: Light,
    /// Key shadows and the shade in a latched key, through the GPU's
    /// shadow effect.
    shading: render::Shading,
    /// The tab lamps lit this frame, for the light.
    lamps: RefCell<Vec<(f32, f32, Color)>>,
}

impl GridTarget {
    pub fn new(gpu: &Gpu, hwnd: HWND, width_px: u32, height_px: u32, dpi: u32) -> Result<Self> {
        // Kept after each present, so a pane only uncovered or moved can
        // be shown again without being drawn again.
        let rt = hwnd_target(gpu, hwnd, width_px, height_px, dpi, true)?;
        unsafe {
            // Cell backgrounds meet edge to edge. Antialiased, their shared
            // edges would blend into a visible line.
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            let brush = rt.CreateSolidColorBrush(&color(Rgb { r: 0, g: 0, b: 0 }), None)?;
            let black = Color::rgb(0);
            let plate = gradient(&rt, &[theme::plate_top(), theme::plate_bottom()])?;
            let white = Color::rgb(0xFFFFFF);
            let face = gradient(
                &rt,
                &[
                    theme::surface().mix(white, 0.07),
                    theme::surface().mix(black, 0.1),
                ],
            )?;
            let shading = render::Shading::new(&rt)?;
            Ok(GridTarget {
                rt,
                brush,
                plate,
                face,
                theme: theme::current(),
                light: Light::default(),
                shading,
                lamps: RefCell::default(),
            })
        }
    }

    pub fn resize(&self, width_px: u32, height_px: u32) -> Result<()> {
        crate::render::resize_target(&self.rt, width_px, height_px)
    }

    pub fn set_dpi(&self, dpi: u32) {
        unsafe { self.rt.SetDpi(dpi as f32, dpi as f32) }
    }

    /// Whether its gradients and its kept frame are of another theme.
    pub fn outdated(&self) -> bool {
        self.theme != theme::current()
    }

    /// Shows the frame drawn last again. `Err` means the target must be
    /// recreated.
    pub fn present(&self) -> Result<()> {
        unsafe {
            self.rt.BeginDraw();
            self.rt.EndDraw(None, None)
        }
    }

    /// Draws a frame, below `header`, and the search bar
    /// over it when open. `veil` from 0 to 1 lays the background over the
    /// glass: a pane without the keyboard steps back, a pane just shown
    /// fades in. `plate` is where the pane's top is in the stage and how
    /// tall the stage is, in DIPs, so the faceplate's light runs across all
    /// panes as one. `Err` means the target must be recreated.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        gpu: &Gpu,
        font: &Font,
        cell: &CellSize,
        frame: &Frame,
        header: &Header,
        find: Option<&FindBar>,
        page: Option<&PageFrame>,
        start: Option<&crate::new_tab::Start>,
        veil: f32,
        plate: (f32, f32),
        rain: Option<(u64, f32)>,
        sky: Option<&SkyFrame>,
        fx: &Fx,
    ) -> Result<()> {
        let (ox, oy) = grid_origin();
        let x = |col: usize| ox + col as f32 * cell.w;
        let y = |row: usize| oy + row as f32 * cell.h;
        let rect = |row: usize, col: usize, cells: usize| D2D_RECT_F {
            left: x(col),
            top: y(row),
            right: x(col + cells),
            bottom: y(row) + cell.h,
        };
        unsafe {
            let size = self.rt.GetSize();
            // A browser pane's tabs stand on the plate, so its glass starts
            // under them, where its page does.
            let tabs = if header.bar.is_some() { TABS_H } else { 0.0 };
            let screen = D2D_RECT_F {
                left: BEZEL,
                top: SCREEN_TOP + tabs,
                right: size.width - BEZEL,
                bottom: size.height - BEZEL,
            };
            self.rt.BeginDraw();
            self.lamps.borrow_mut().clear();
            self.bezel(&screen, frame.background, plate, size);
            self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            // Nothing a program draws spills out of the glass, nor into the
            // margin the grid keeps inside it. A grid fitted to its pane
            // never reaches that far: one held at its size while the pane
            // passes through a smaller cell is cut off with its margin.
            let inner = D2D_RECT_F {
                right: screen.right - PAD,
                bottom: screen.bottom - PAD,
                ..screen
            };
            self.rt
                .PushAxisAlignedClip(&inner, D2D1_ANTIALIAS_MODE_ALIASED);

            if let Some((seed, t)) = rain {
                self.rain(&self.rt, font, cell, &inner, seed, t, false);
            }

            for f in &frame.fills {
                self.brush.SetColor(&color(f.color));
                self.rt
                    .FillRectangle(&rect(f.row, f.col, f.cells), &self.brush);
            }
            let faces = font.faces.borrow();
            let mut advances: Vec<f32> = Vec::new();
            // A letter still gathering is drawn only as its slices.
            let gathering: Vec<(usize, usize)> = fx
                .burns
                .iter()
                .filter(|b| b.gather < 1.0)
                .map(|b| (b.row, b.col))
                .collect();
            let mut hidden: Vec<usize> = Vec::new();
            for r in &frame.runs {
                advances.clear();
                advances.resize(r.glyphs.len(), cell.w);
                hidden.clear();
                hidden.extend(gathering.iter().filter(|g| g.0 == r.row).map(|g| g.1));
                for (from, count) in sparks::unhidden(r.col, r.glyphs.len(), &hidden) {
                    let run = DWRITE_GLYPH_RUN {
                        fontFace: ManuallyDrop::new(Some(
                            faces.faces[r.style as usize & 3].clone(),
                        )),
                        fontEmSize: font.size.get(),
                        glyphCount: count as u32,
                        glyphIndices: r.glyphs[from..].as_ptr(),
                        glyphAdvances: advances.as_ptr(),
                        glyphOffsets: std::ptr::null(),
                        isSideways: false.into(),
                        bidiLevel: 0,
                    };
                    self.brush.SetColor(&color(r.color));
                    self.rt.DrawGlyphRun(
                        Vector2 {
                            X: x(r.col + from),
                            Y: y(r.row) + cell.baseline,
                        },
                        &run,
                        &self.brush,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                    let mut run = run;
                    ManuallyDrop::drop(&mut run.fontFace);
                }
            }

            for l in &frame.loose {
                let Some(layout) = font.layout(&l.text, l.style) else {
                    continue;
                };
                // Colour glyphs only for wide characters, which is where
                // emoji presentation lives. A one cell symbol such as Claude
                // Code's bullet has to keep the colour the program gave it.
                let options = if l.cells == 2 {
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT
                } else {
                    D2D1_DRAW_TEXT_OPTIONS_NONE
                };
                self.brush.SetColor(&color(l.color));
                self.rt.DrawTextLayout(
                    Vector2 {
                        X: x(l.col),
                        Y: y(l.row),
                    },
                    &layout,
                    &self.brush,
                    options,
                );
            }

            for s in &frame.strokes {
                let top = y(s.row)
                    + match s.kind {
                        Decoration::Underline => cell.underline,
                        Decoration::Strike => cell.strike,
                    };
                self.brush.SetColor(&color(s.color));
                self.rt.FillRectangle(
                    &D2D_RECT_F {
                        left: x(s.col),
                        top,
                        right: x(s.col + s.cells),
                        bottom: top + cell.stroke,
                    },
                    &self.brush,
                );
            }

            if let Some(c) = &frame.caret {
                let mut r = rect(c.row, c.col, c.cells);
                if let Some((gx, gy)) = fx.caret {
                    let (w, h) = (r.right - r.left, r.bottom - r.top);
                    r.left = ox + gx;
                    r.top = oy + gy;
                    r.right = r.left + w;
                    r.bottom = r.top + h;
                }
                let bar = cell.stroke.max(cell.w / 8.0);
                self.brush.SetColor(&color(c.color));
                match c.shape {
                    CursorShape::Beam => self.rt.FillRectangle(
                        &D2D_RECT_F {
                            right: r.left + bar,
                            ..r
                        },
                        &self.brush,
                    ),
                    CursorShape::Underline => self.rt.FillRectangle(
                        &D2D_RECT_F {
                            top: r.bottom - bar,
                            ..r
                        },
                        &self.brush,
                    ),
                    CursorShape::Hidden => {}
                    CursorShape::Block | CursorShape::HollowBlock => {
                        let half = cell.stroke / 2.0;
                        let inner = D2D_RECT_F {
                            left: r.left + half,
                            top: r.top + half,
                            right: r.right - half,
                            bottom: r.bottom - half,
                        };
                        self.rt
                            .DrawRectangle(&inner, &self.brush, cell.stroke, None);
                    }
                }
            }
            for b in &fx.burns {
                let hot = sparks::heat_color(b.heat);
                if b.gather < 1.0 {
                    self.gathering(&self.rt, font, cell, b, x(b.col), y(b.row), hot);
                } else {
                    self.letter(&self.rt, font, cell, &b.ink, x(b.col), y(b.row), hot);
                }
            }
            for a in &fx.ashes {
                self.ash(font, cell, a, x(a.col), y(a.row));
            }
            self.rt.PopAxisAlignedClip();
            self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

            // The graph keeps no margin: it reaches the glass's edges.
            if let Some(sky) = sky {
                self.rt
                    .PushAxisAlignedClip(&screen, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                self.sky(gpu, sky, frame.background, header.accent, &screen);
                self.rt.PopAxisAlignedClip();
            }
            if let Some(s) = start {
                self.rt
                    .PushAxisAlignedClip(&screen, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                crate::new_tab::draw(&self.rt, &self.brush, gpu, s);
                self.rt.PopAxisAlignedClip();
            }
            self.glass(&screen, header);
            if let Some(bar) = &header.bar {
                self.tab_strip(gpu, bar, size.width, header.accent);
            }
            if let Some(p) = page {
                self.page_frame(gpu, p);
            }
            self.header(gpu, header);
            if let Some(f) = find {
                self.find_bar(gpu, f, &screen);
            }
            // Under the veil, so a pane that stepped back dims its light
            // with its glass. A failed bloom leaves the pane without its
            // glow, never without the pane.
            let glass = Glass {
                font,
                cell,
                screen: &screen,
                inner: &inner,
                rain,
                origin: (ox, oy),
                sky,
            };
            let _ = self.shine(&glass, fx);
            if veil > 0.0 {
                // Over the glass only: the plate and the name printed on it
                // stay, and the dimmer name already says the pane is not in
                // use.
                let bg = frame.background;
                self.brush.SetColor(&D2D1_COLOR_F {
                    a: veil.min(1.0),
                    ..color(bg)
                });
                self.rt
                    .FillRoundedRectangle(&rounded(&screen, SCREEN_RADIUS), &self.brush);
            }
            self.rt.EndDraw(None, None)
        }
    }

    /// The Arcane Sanctuary's graph on the glass: links as faint threads,
    /// files as dots in the ink of the text, notes and quests each in a
    /// colour of their own, the node under the mouse and its links lit in
    /// the project's colour, and the names under the dots.
    unsafe fn sky(&self, gpu: &Gpu, sky: &SkyFrame, bg: Rgb, accent: Color, room: &D2D_RECT_F) {
        let bg = Color::rgb(((bg.r as u32) << 16) | ((bg.g as u32) << 8) | bg.b as u32);
        let light = 0.2126 * bg.r + 0.7152 * bg.g + 0.0722 * bg.b > 0.5;
        let ink = Color::rgb(if light { 0x000000 } else { 0xFFFFFF });
        let kind_color = |k: Kind| match k {
            Kind::File => bg.mix(ink, 0.6),
            Kind::Note => theme::ACCENTS[4].0,
            Kind::Quest => theme::quest(),
            // The mind's passages in a cool blue, its code as files are.
            Kind::Dialogue => Color::rgb(0x7FB8E8).mix(bg, 0.15),
            Kind::Code => bg.mix(ink, 0.5),
        };
        let thread = bg.mix(ink, 0.3);
        // How far the far side sinks into the background, so the depth
        // reads without any shading.
        const FOG: f32 = 0.65;
        let mote = bg.mix(ink, 0.8);
        for m in &sky.motes {
            self.brush
                .SetColor(&render::color(mote.with_alpha(m.alpha)));
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2 {
                        X: m.at.0,
                        Y: m.at.1,
                    },
                    radiusX: m.r,
                    radiusY: m.r,
                },
                &self.brush,
            );
        }
        // The lit links last, so they lie over the rest.
        let (lit, unlit): (Vec<_>, Vec<_>) = sky.lines.iter().partition(|l| l.lit);
        for l in unlit.into_iter().chain(lit) {
            let (c, width) = if l.lit {
                (accent.with_alpha(0.85), 1.4)
            } else {
                let near = 1.0 - FOG * l.depth;
                (
                    thread.with_alpha((0.2 + 0.4 * l.strength) * near),
                    0.5 + 0.6 * near,
                )
            };
            self.brush.SetColor(&render::color(c));
            self.rt.DrawLine(
                Vector2 { X: l.a.0, Y: l.a.1 },
                Vector2 { X: l.b.0, Y: l.b.1 },
                &self.brush,
                width,
                None,
            );
        }
        let disc = |at: (f32, f32), r: f32, c: Color| {
            self.brush.SetColor(&render::color(c));
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2 { X: at.0, Y: at.1 },
                    radiusX: r,
                    radiusY: r,
                },
                &self.brush,
            );
        };
        for d in &sky.dots {
            let mut c = match (d.hovered, d.lit) {
                (true, _) => accent,
                (false, true) => kind_color(d.kind).mix(accent, 0.6),
                _ => kind_color(d.kind),
            };
            if let Some((rgb, strength)) = d.glow {
                if !d.hovered {
                    c = c.mix(Color::rgb(rgb).mix(ink, 0.25), strength.min(1.0));
                }
            }
            if !d.lit && d.glow.is_none() {
                c = c.mix(bg, FOG * d.depth);
            }
            if d.fade < 1.0 {
                c = c.with_alpha(d.fade.max(0.0));
            }
            disc(d.at, d.r, c);
        }
        for s in &sky.sparks {
            let c = Color::rgb(s.rgb);
            self.brush.SetColor(&render::color(c.with_alpha(0.7)));
            self.rt.DrawLine(
                Vector2 {
                    X: s.tail.0,
                    Y: s.tail.1,
                },
                Vector2 {
                    X: s.at.0,
                    Y: s.at.1,
                },
                &self.brush,
                1.6,
                None,
            );
            disc(s.at, 2.2, c.mix(ink, 0.4));
        }
        // A name is drawn over a halo of the background, so it reads over
        // the dots and threads behind it.
        let label = |text: &str, x: f32, y: f32, c: Color| {
            let wide: Vec<u16> = text.encode_utf16().collect();
            let at = |dx: f32, dy: f32, c: Color| {
                self.brush.SetColor(&render::color(c));
                self.rt.DrawText(
                    &wide,
                    &gpu.small_centre,
                    &D2D_RECT_F {
                        left: x - 300.0 + dx,
                        top: y + dy,
                        right: x + 300.0 + dx,
                        bottom: y + 20.0 + dy,
                    },
                    &self.brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            };
            let halo = bg.with_alpha(0.8);
            for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                at(dx, dy, halo);
            }
            at(0.0, 0.0, c);
        };
        for l in &sky.labels {
            let c = if l.hovered {
                ink.mix(bg, 0.05)
            } else {
                bg.mix(ink, 0.75)
            };
            label(&l.text, l.at.0, l.at.1, c);
        }
        if let Some(m) = &sky.message {
            let mid = (room.left + room.right) / 2.0;
            let y = (room.top + room.bottom) / 2.0 - 10.0;
            label(m, mid, y, bg.mix(ink, 0.55));
        }
    }

    /// The Arcane Sanctuary's light, into the light layer `to`: what an
    /// agent touched lately, as its dot burning in its session's colour,
    /// so a lit cluster blooms into one light, and each recall's spark as
    /// a streak with a hot head. Where it lit.
    unsafe fn sky_light(&self, to: &ID2D1RenderTarget, sky: &SkyFrame) -> Option<Rect> {
        let mut lit: Option<Rect> = None;
        let mut grow = |x: f32, y: f32, r: f32| {
            let b = Rect::new(x - r, y - r, 2.0 * r, 2.0 * r);
            lit = Some(match lit {
                None => b,
                Some(a) => {
                    let (l, t) = (a.x.min(b.x), a.y.min(b.y));
                    Rect::new(
                        l,
                        t,
                        a.right().max(b.right()) - l,
                        a.bottom().max(b.bottom()) - t,
                    )
                }
            });
        };
        let white = Color::rgb(0xFFFFFF);
        for d in &sky.dots {
            let Some((rgb, strength)) = d.glow else {
                continue;
            };
            let strength = strength.min(1.0) * d.fade.max(0.0);
            if strength <= 0.02 {
                continue;
            }
            let hot = particles::heat_color(Color::rgb(rgb), strength);
            self.point(to, d.at.0, d.at.1, d.r, hot.with_alpha(0.7 * strength));
            grow(d.at.0, d.at.1, d.r + 1.0);
        }
        for s in &sky.sparks {
            let c = Color::rgb(s.rgb);
            self.brush.SetColor(&render::color(c.with_alpha(0.6)));
            to.DrawLine(
                Vector2 {
                    X: s.tail.0,
                    Y: s.tail.1,
                },
                Vector2 {
                    X: s.at.0,
                    Y: s.at.1,
                },
                &self.brush,
                1.2,
                None,
            );
            self.point(to, s.at.0, s.at.1, 1.8, c.mix(white, 0.5));
            grow(s.at.0, s.at.1, 2.0);
            grow(s.tail.0, s.tail.1, 1.0);
        }
        lit
    }

    /// A browser pane's tabs, a row of keys on the plate above its glass
    /// as on a tape deck: the one shown latched down with its lamp lit in
    /// the project's colour, the rest standing up, then the new tab key.
    unsafe fn tab_strip(&self, gpu: &Gpu, bar: &Bar, width: f32, accent: Color) {
        let l = tab_layout(width, bar.tabs.len(), bar.tab, bar.tab_scroll);
        let top = SCREEN_TOP + TAB_KEY_TOP;
        let bottom = top + TAB_KEY_H;
        let glyph = |g: &str, left: f32, right: f32, ink: Color| {
            let g: Vec<u16> = g.encode_utf16().collect();
            self.brush.SetColor(&render::color(ink));
            self.rt.DrawText(
                &g,
                &gpu.icon_small,
                &D2D_RECT_F {
                    left,
                    top,
                    right,
                    bottom,
                },
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        };
        let offsets = match bar.carried {
            Some((from, dx)) => tab_offsets(&l, from, dx),
            None => vec![0.0; l.tabs.len()],
        };
        // The carried tab last, so it rides over the ones making way.
        let carried = bar
            .carried
            .map(|(from, _)| from)
            .filter(|&c| c < l.tabs.len());
        let order = (0..l.tabs.len())
            .filter(|&i| Some(i) != carried)
            .chain(carried);
        // Scrolled, the tabs past either end stop at the strip's edge and
        // at the new tab key, shadows and all.
        let cut = l.reach > 0.0;
        if cut {
            self.rt.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: l.view.0,
                    top: SCREEN_TOP,
                    right: l.view.1,
                    bottom: SCREEN_TOP + TABS_H + 8.0,
                },
                D2D1_ANTIALIAS_MODE_ALIASED,
            );
        }
        for i in order {
            let Some(name) = bar.tabs.get(i) else {
                continue;
            };
            let (left, right) = (l.tabs[i].0 + offsets[i], l.tabs[i].1 + offsets[i]);
            let shown = i == bar.tab;
            let over_cross = bar.hot == Some(Hot::Tab(TabHit::Close(i)));
            let over = over_cross || bar.hot == Some(Hot::Tab(TabHit::Tab(i)));
            let key = D2D_RECT_F {
                left,
                top,
                right,
                bottom,
            };
            if shown {
                self.latched_key(gpu, &key, TAB_RADIUS);
            } else {
                self.raised_key(gpu, &key, TAB_RADIUS);
            }
            let named = right - left >= TAB_NAMED;
            let mid = (top + bottom) / 2.0;
            let loading = bar.loading.get(i).copied().unwrap_or(false);
            // A loading tab cuts a rune where its lamp is, each tab its
            // own and a little after the one before it.
            let carve = |x: f32| {
                let drawn = bar.clock.map_or(1.0, |t| {
                    let t = t + std::time::Duration::from_millis(i as u64 * 300);
                    (crate::motion::cycle(t, TAB_CARVE) * 1.6).min(1.0)
                });
                let ink = accent.mix(Color::rgb(0xFFFFFF), 0.3);
                self.rune(i, (x, mid), TAB_RUNE_H, ink, drawn);
            };
            if named && loading {
                carve(left + 10.0);
            } else if named {
                let lit = shown.then_some(accent);
                self.tab_lamp(left + 10.0, mid, lit);
            }
            let cross = l.crosses[i].map(|c| c + offsets[i]);
            let mut text_left = left + if named { 19.0 } else { 6.0 };
            // A narrow key shows who works in it or its site's picture
            // alone, in its middle, and its name only when it has neither.
            let mut alone = false;
            if loading && !named {
                carve((left + right) / 2.0);
                alone = true;
            } else if let Some(b) = bar.badges.get(i).copied().flatten() {
                let x = if named {
                    text_left + BADGE_R
                } else {
                    (left + right) / 2.0
                };
                self.tab_badge(gpu, b, x, mid);
                text_left += 2.0 * BADGE_R + 5.0;
                alone = !named;
            } else if let Some(icon) = bar.icons.get(i).and_then(Option::as_ref) {
                let x = if named {
                    text_left
                } else {
                    (left + right - ICON) / 2.0
                };
                let y = mid - ICON / 2.0;
                let at = D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + ICON,
                    bottom: y + ICON,
                };
                favicon::draw(&self.rt, icon, at);
                text_left += ICON + 5.0;
                alone = !named;
            }
            let text_right = if alone {
                text_left
            } else {
                cross.unwrap_or(right - 4.0)
            };
            let name: Vec<u16> = name.encode_utf16().collect();
            self.brush.SetColor(&render::color(match (shown, over) {
                (true, _) => theme::text(),
                (false, true) => hot_ink(theme::text_dim()),
                (false, false) => theme::text_dim(),
            }));
            self.rt.DrawText(
                &name,
                &gpu.small,
                &D2D_RECT_F {
                    left: text_left,
                    top,
                    right: text_right.max(text_left),
                    bottom,
                },
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            if let Some(c) = cross {
                let ink = if over_cross {
                    // On a small disc, so it reads as a button of its own
                    // on the tab's key.
                    let strength = if bar.pressed { 0.24 } else { 0.13 };
                    self.brush
                        .SetColor(&render::color(theme::text().with_alpha(strength)));
                    self.rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: Vector2 {
                                X: c + TAB_CROSS / 2.0,
                                Y: (top + bottom) / 2.0,
                            },
                            radiusX: 7.5,
                            radiusY: 7.5,
                        },
                        &self.brush,
                    );
                    theme::text()
                } else if shown {
                    theme::text_dim()
                } else {
                    theme::text_dim().with_alpha(0.6)
                };
                glyph("\u{E711}", c, c + TAB_CROSS, ink);
            }
        }
        if cut {
            self.rt.PopAxisAlignedClip();
        }
        // Under the mouse a round key's sign brightens, and pressed it
        // sits level with the plate as a latched tab does.
        let round = |hit: TabHit, r: &D2D_RECT_F, sign: &str| {
            let over = bar.hot == Some(Hot::Tab(hit));
            if over && bar.pressed {
                self.latched_key(gpu, r, (r.right - r.left) / 2.0);
            } else {
                self.raised_key(gpu, r, (r.right - r.left) / 2.0);
            }
            let ink = if over {
                hot_ink(theme::text_dim())
            } else {
                theme::text_dim()
            };
            glyph(sign, r.left, r.right, ink);
        };
        // A round key, as the new session key on a cluster.
        let d = TAB_KEY_H - 1.0;
        let cx = l.new + TAB_NEW / 2.0;
        let new = D2D_RECT_F {
            left: cx - d / 2.0,
            top,
            right: cx + d / 2.0,
            bottom: top + d,
        };
        round(TabHit::New, &new, "\u{E710}");
        let cx = l.forge + TAB_NEW / 2.0;
        let forge = D2D_RECT_F {
            left: cx - d / 2.0,
            right: cx + d / 2.0,
            ..new
        };
        let files = crate::forge::bar::glyph(crate::forge::bar::Button::Files);
        round(TabHit::Forge, &forge, files);
    }

    /// A key standing off the plate: its shadow on the plate, its side
    /// showing under its face, the face lit from above and the light
    /// catching its top edge.
    unsafe fn raised_key(&self, gpu: &Gpu, r: &D2D_RECT_F, radius: f32) {
        let side = 2.5;
        let key = Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
        let shadow = Color::rgb(0).with_alpha(0.45);
        self.shading
            .cast(gpu, &self.rt, &key, radius, (0.0, side + 1.0), 6.0, shadow);
        self.brush
            .SetColor(&render::color(theme::surface().mix(Color::rgb(0), 0.6)));
        let below = D2D_RECT_F {
            top: r.top + side,
            bottom: r.bottom + side,
            ..*r
        };
        self.rt
            .FillRoundedRectangle(&rounded(&below, radius), &self.brush);
        // The face drawn a pixel down over a lighter copy leaves the lit
        // top edge.
        self.brush.SetColor(&render::color(
            theme::surface().mix(Color::rgb(0xFFFFFF), 0.12),
        ));
        self.rt
            .FillRoundedRectangle(&rounded(r, radius), &self.brush);
        self.face.SetStartPoint(Vector2 { X: 0.0, Y: r.top });
        self.face.SetEndPoint(Vector2 {
            X: 0.0,
            Y: r.bottom,
        });
        let face = D2D_RECT_F {
            top: r.top + 1.0,
            ..*r
        };
        self.rt
            .FillRoundedRectangle(&rounded(&face, radius - 0.5), &self.face);
    }

    /// A key latched in, level with the plate: the plate's shade falling
    /// in over its top edge and the plate's lit lip along its bottom, as
    /// round a bay.
    unsafe fn latched_key(&self, gpu: &Gpu, r: &D2D_RECT_F, radius: f32) {
        let lip = D2D_RECT_F {
            left: r.left - 0.5,
            top: r.top + 0.5,
            right: r.right + 0.5,
            bottom: r.bottom + 1.5,
        };
        self.brush
            .SetColor(&render::color(theme::engrave_light().fade(1.6)));
        self.rt
            .FillRoundedRectangle(&rounded(&lip, radius + 0.5), &self.brush);
        self.brush
            .SetColor(&render::color(theme::well().mix(theme::surface(), 0.15)));
        self.rt
            .FillRoundedRectangle(&rounded(r, radius), &self.brush);
        let key = Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
        let (near, far) = (theme::hollow_shade(), theme::hollow_light());
        self.shading
            .inner(gpu, &self.rt, &key, radius, (2.0, 6.0), near, far, 1.0);
        let edge = D2D_RECT_F {
            left: r.left + 0.5,
            top: r.top + 0.5,
            right: r.right - 0.5,
            bottom: r.bottom - 0.5,
        };
        self.brush.SetColor(&render::color(theme::engrave_dark()));
        self.rt
            .DrawRoundedRectangle(&rounded(&edge, radius - 0.5), &self.brush, 1.0, None);
    }

    /// One of the twelve runes of [`sparks::RUNES`], `h` tall and centred
    /// on `at`, `drawn` of its strokes cut so far in the order a hand
    /// would cut them.
    unsafe fn rune(&self, rune: usize, at: (f32, f32), h: f32, ink: Color, drawn: f32) {
        let strokes = sparks::RUNES[rune % sparks::RUNES.len()];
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
        self.brush.SetColor(&render::color(ink));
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
            self.rt.DrawLine(
                place(seg[0]),
                place(end),
                &self.brush,
                TAB_RUNE_STROKE,
                None,
            );
            left -= l;
        }
    }

    /// A tab's lamp at `(x, y)`: burning in `lit`, or dark glass in its
    /// housing.
    unsafe fn tab_lamp(&self, x: f32, y: f32, lit: Option<Color>) {
        let dot = |r: f32, c: Color| {
            self.brush.SetColor(&render::color(c));
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2 { X: x, Y: y },
                    radiusX: r,
                    radiusY: r,
                },
                &self.brush,
            );
        };
        match lit {
            Some(c) => {
                // Its glow is the bloom's: the lamp is light.
                let hot = c.mix(Color::rgb(0xFFFFFF), 0.3);
                dot(2.5, hot);
                self.lamps.borrow_mut().push((x, y, hot));
            }
            None => {
                dot(3.5, Color::rgb(0).with_alpha(0.55));
                dot(2.5, theme::lamp_off());
            }
        }
    }

    /// Which session's agent works in a tab: its initial, dark on a disc
    /// of the colour of what it is doing.
    unsafe fn tab_badge(&self, gpu: &Gpu, b: TabBadge, x: f32, y: f32) {
        self.brush.SetColor(&render::color(b.ink));
        self.rt.FillEllipse(
            &D2D1_ELLIPSE {
                point: Vector2 { X: x, Y: y },
                radiusX: BADGE_R,
                radiusY: BADGE_R,
            },
            &self.brush,
        );
        let mut letter = [0u16; 2];
        let letter = b.letter.encode_utf16(&mut letter);
        self.brush
            .SetColor(&render::color(theme::surface().mix(Color::rgb(0), 0.5)));
        self.rt.DrawText(
            letter,
            &gpu.badge,
            &D2D_RECT_F {
                left: x - BADGE_R,
                top: y - BADGE_R,
                right: x + BADGE_R,
                bottom: y + BADGE_R,
            },
            &self.brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    /// A stage in outline with its browser's part of it filled: the left
    /// third, the top half or the right third. Drawn, since the icon font
    /// has no dock on top. Solid when that is where the pane is.
    unsafe fn place_icon(&self, side: Side, at: f32, ink: Color, on: bool) {
        let (w, h) = (13.0, 10.0);
        let l = (at + (PLACE_W - w) / 2.0).round() + 0.5;
        let t = ((HEADER_H - h) / 2.0).round() + 0.5;
        let frame = D2D_RECT_F {
            left: l,
            top: t,
            right: l + w,
            bottom: t + h,
        };
        self.brush.SetColor(&render::color(ink));
        self.rt.DrawRectangle(&frame, &self.brush, 1.0, None);
        let part = match side {
            Side::Left => D2D_RECT_F {
                right: l + 5.0,
                ..frame
            },
            Side::Top => D2D_RECT_F {
                bottom: t + 4.0,
                ..frame
            },
            Side::Right => D2D_RECT_F {
                left: l + w - 5.0,
                ..frame
            },
        };
        let fill = if on { ink } else { ink.with_alpha(0.55) };
        self.brush.SetColor(&render::color(fill));
        self.rt.FillRectangle(&part, &self.brush);
    }

    /// A window in outline with a smaller one lifted out of its top right
    /// corner, for a browser that stands on its own. Solid when it does.
    unsafe fn pop_icon(&self, at: f32, ink: Color, on: bool) {
        let (w, h) = (13.0, 10.0);
        let l = (at + (PLACE_W - w) / 2.0).round() + 0.5;
        let t = ((HEADER_H - h) / 2.0).round() + 0.5;
        let frame = D2D_RECT_F {
            left: l,
            top: t + 3.0,
            right: l + w - 4.0,
            bottom: t + h,
        };
        let lifted = D2D_RECT_F {
            left: l + w - 7.0,
            top: t,
            right: l + w,
            bottom: t + 5.0,
        };
        self.brush.SetColor(&render::color(ink));
        self.rt.DrawRectangle(&frame, &self.brush, 1.0, None);
        let fill = if on { ink } else { ink.with_alpha(0.55) };
        self.brush.SetColor(&render::color(fill));
        self.rt.FillRectangle(&lifted, &self.brush);
    }

    /// A rim round a sized page, a grip in the middle of its right and
    /// bottom edges and one at the corner, and its size under it. The page
    /// is a window over the glass, so all of this is drawn round it.
    unsafe fn page_frame(&self, gpu: &Gpu, p: &PageFrame) {
        let [l, t, r, b] = p.page;
        let lit = if p.dragging {
            theme::text()
        } else {
            theme::text_dim()
        };
        self.brush
            .SetColor(&render::color(theme::text_dim().with_alpha(0.35)));
        self.rt.DrawRectangle(
            &D2D_RECT_F {
                left: l - 0.5,
                top: t - 0.5,
                right: r + 0.5,
                bottom: b + 0.5,
            },
            &self.brush,
            1.0,
            None,
        );
        self.brush.SetColor(&render::color(lit));
        let g = viewport::GRIP;
        let (mx, my) = ((l + r) / 2.0, (t + b) / 2.0);
        let bar = |rect: D2D_RECT_F| {
            self.rt
                .FillRoundedRectangle(&rounded(&rect, 1.5), &self.brush);
        };
        bar(D2D_RECT_F {
            left: r + g / 2.0 - 1.5,
            top: my - 12.0,
            right: r + g / 2.0 + 1.5,
            bottom: my + 12.0,
        });
        bar(D2D_RECT_F {
            left: mx - 12.0,
            top: b + g / 2.0 - 1.5,
            right: mx + 12.0,
            bottom: b + g / 2.0 + 1.5,
        });
        for step in [3.0, 7.0] {
            self.rt.DrawLine(
                Vector2 {
                    X: r + step,
                    Y: b + g - 2.0,
                },
                Vector2 {
                    X: r + g - 2.0,
                    Y: b + step,
                },
                &self.brush,
                1.5,
                None,
            );
        }
        let text: Vec<u16> = p.label.encode_utf16().collect();
        self.brush.SetColor(&render::color(lit));
        self.rt.DrawText(
            &text,
            &gpu.small_centre,
            &D2D_RECT_F {
                left: l - 100.0,
                top: b + g,
                right: r + 100.0,
                bottom: b + g + viewport::LABEL_H,
            },
            &self.brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    /// One letter of the grid's font, its cell's top left at `(x, y)`.
    #[allow(clippy::too_many_arguments)]
    unsafe fn letter(
        &self,
        to: &ID2D1RenderTarget,
        font: &Font,
        cell: &CellSize,
        ink: &Ink,
        x: f32,
        y: f32,
        c: Color,
    ) {
        if c.a <= 0.0 {
            return;
        }
        let faces = font.faces.borrow();
        let advance = cell.w;
        let run = DWRITE_GLYPH_RUN {
            fontFace: ManuallyDrop::new(Some(faces.faces[ink.style as usize & 3].clone())),
            fontEmSize: font.size.get(),
            glyphCount: 1,
            glyphIndices: &ink.glyph,
            glyphAdvances: &advance,
            glyphOffsets: std::ptr::null(),
            isSideways: false.into(),
            bidiLevel: 0,
        };
        self.brush.SetColor(&render::color(c));
        to.DrawGlyphRun(
            Vector2 {
                X: x,
                Y: y + cell.baseline,
            },
            &run,
            &self.brush,
            DWRITE_MEASURING_MODE_NATURAL,
        );
        let mut run = run;
        ManuallyDrop::drop(&mut run.fontFace);
    }

    /// A typed letter coming together: the slices a deleted one breaks
    /// into, settling back into its cell.
    #[allow(clippy::too_many_arguments)]
    unsafe fn gathering(
        &self,
        to: &ID2D1RenderTarget,
        font: &Font,
        cell: &CellSize,
        b: &Burn,
        x: f32,
        y: f32,
        c: Color,
    ) {
        let band = cell.h / sparks::SHARDS as f32;
        for s in 0..sparks::SHARDS {
            let (dx, dy, solid) = sparks::gather(b.seed, s, b.gather);
            let (sx, sy) = (x + dx * cell.w, y + dy * cell.h);
            let top = sy + s as f32 * band;
            to.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: sx - 1.0,
                    top,
                    right: sx + cell.w + 1.0,
                    bottom: top + band,
                },
                D2D1_ANTIALIAS_MODE_ALIASED,
            );
            self.letter(to, font, cell, &b.ink, sx, sy, c.with_alpha(c.a * solid));
            to.PopAxisAlignedClip();
        }
    }

    /// A deleted letter coming apart: cut into slices that lift away and
    /// burn out top first, from an ember's glow to grey.
    unsafe fn ash(&self, font: &Font, cell: &CellSize, a: &Ash, x: f32, y: f32) {
        let band = cell.h / sparks::SHARDS as f32;
        let ink = sparks::ash_color(a.t);
        for s in 0..sparks::SHARDS {
            let (dx, dy, left) = sparks::shard(a.seed, s, a.t);
            if left <= 0.01 {
                continue;
            }
            let (sx, sy) = (x + dx * cell.w, y + dy * cell.h);
            let top = sy + s as f32 * band;
            self.rt.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: sx - 1.0,
                    top,
                    right: sx + cell.w + 1.0,
                    bottom: top + band,
                },
                D2D1_ANTIALIAS_MODE_ALIASED,
            );
            self.letter(&self.rt, font, cell, &a.ink, sx, sy, ink.with_alpha(left));
            self.rt.PopAxisAlignedClip();
        }
    }

    /// A sharp round point of `c` on `to`; in the light layer the bloom
    /// gives it its glow.
    unsafe fn point(&self, to: &ID2D1RenderTarget, x: f32, y: f32, radius: f32, c: Color) {
        if c.a <= 0.0 {
            return;
        }
        self.brush.SetColor(&render::color(c));
        to.FillEllipse(
            &D2D1_ELLIPSE {
                point: Vector2 { X: x, Y: y },
                radiusX: radius,
                radiusY: radius,
            },
            &self.brush,
        );
    }

    /// What gives off light this frame, sharp into the pane's light layer,
    /// bloomed over the pane. Nothing when nothing shines, so a quiet pane
    /// costs no blur.
    unsafe fn shine(&self, g: &Glass, fx: &Fx) -> Result<()> {
        let lamps = std::mem::take(&mut *self.lamps.borrow_mut());
        let quiet = lamps.is_empty()
            && fx.burns.is_empty()
            && fx.ashes.is_empty()
            && g.rain.is_none()
            && g.sky
                .is_none_or(|s| s.sparks.is_empty() && s.dots.iter().all(|d| d.glow.is_none()));
        if quiet {
            return Ok(());
        }
        let layer = self.light.begin(&self.rt)?;
        let to: &ID2D1RenderTarget = &layer;
        let box_of = |r: &D2D_RECT_F| Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
        for &(x, y, c) in &lamps {
            self.point(to, x, y, 2.5, c.fade(0.6));
            self.light.lit(Rect::new(x - 3.0, y - 3.0, 6.0, 6.0));
        }
        if let Some(sky) = g.sky {
            to.PushAxisAlignedClip(g.screen, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            if let Some(r) = self.sky_light(to, sky) {
                self.light.lit(r);
            }
            to.PopAxisAlignedClip();
        }

        // What lights the text stays inside the grid's margin, as the
        // text does.
        to.PushAxisAlignedClip(g.inner, D2D1_ANTIALIAS_MODE_ALIASED);
        let (ox, oy) = g.origin;
        let (cw, ch) = (g.cell.w, g.cell.h);
        let at = |row: usize, col: usize| (ox + col as f32 * cw, oy + row as f32 * ch);
        if let Some((seed, t)) = g.rain {
            self.rain(to, g.font, g.cell, g.inner, seed, t, true);
            self.light.lit(box_of(g.inner));
        }
        for b in &fx.burns {
            // A typed letter settling, white hot as it lands: its heat as
            // light, so the bloom makes it burn.
            let hot = sparks::heat_color(b.heat);
            let hot = hot.with_alpha(hot.a * b.heat);
            let (x, y) = at(b.row, b.col);
            if b.gather < 1.0 {
                self.gathering(to, g.font, g.cell, b, x, y, hot);
            } else {
                self.letter(to, g.font, g.cell, &b.ink, x, y, hot);
            }
            self.light
                .lit(Rect::new(x - cw, y - ch, 3.0 * cw, 3.0 * ch));
        }
        for a in &fx.ashes {
            // A deleted letter's embers lifting off as it crumbles.
            let (x, y) = at(a.row, a.col);
            let (cx, cy) = (x + cw / 2.0, y + ch / 2.0);
            let embers = Burst::new(a.seed, 5, particles::Kind::Ember);
            let age = a.t * embers.span();
            let ember = sparks::heat_color(0.0).with_alpha(1.0);
            for i in 0..embers.count {
                if let Some(p) = embers.particle(i, age) {
                    let ink = particles::heat_color(ember, p.heat).fade(0.8 * p.alpha);
                    self.point(to, cx + p.x, cy + p.y, p.size * 0.8, ink);
                }
            }
            self.light.lit(Rect::new(cx - 16.0, cy - 24.0, 32.0, 32.0));
        }
        to.PopAxisAlignedClip();
        self.light.present(&self.rt, &Bloom::pane())
    }

    /// The plate round the glass and the glass itself, with the plate's lit
    /// lip along the glass's bottom edge where it is sunk in.
    /// The code falling down the glass at `t` seconds in the pattern of `seed`, dim enough that the
    /// text over it reads as if it were not there. Mirrored, as in the film,
    /// and drawn as one glyph run for each step of brightness.
    /// As `light`, only the falling heads, into the light layer `to`, so
    /// they glow as phosphor does.
    #[allow(clippy::too_many_arguments)]
    unsafe fn rain(
        &self,
        to: &ID2D1RenderTarget,
        font: &Font,
        cell: &CellSize,
        inner: &D2D_RECT_F,
        seed: u64,
        t: f32,
        light: bool,
    ) {
        const STEPS: usize = 6;
        // Dimmed again on top of the steps, so the text over it always reads
        // first.
        const STRENGTH: f32 = 0.85;
        let (face, glyphs) = font.rain_glyphs();
        if glyphs.is_empty() {
            return;
        }
        let (ox, oy) = grid_origin();
        let cols = ((inner.right - ox) / cell.w).ceil().max(0.0) as usize;
        let rows = ((inner.bottom - oy) / cell.h).ceil().max(0.0) as usize;
        let mut steps: [(Vec<u16>, Vec<DWRITE_GLYPH_OFFSET>); STEPS] = Default::default();
        for d in rain::drops(seed, cols, rows, t, glyphs.len()) {
            let step = ((d.light * STEPS as f32).ceil() as usize).clamp(1, STEPS) - 1;
            steps[step].0.push(glyphs[d.pick]);
            steps[step].1.push(DWRITE_GLYPH_OFFSET {
                advanceOffset: d.col as f32 * cell.w,
                ascenderOffset: -(d.row as f32 * cell.h),
            });
        }
        let mut kept = Matrix3x2::default();
        to.GetTransform(&mut kept);
        let mid = (inner.left + inner.right) / 2.0;
        let mirror = Matrix3x2 {
            M11: -1.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: 2.0 * mid,
            M32: 0.0,
        };
        to.SetTransform(&(mirror * kept));
        let p = theme::palette();
        for (i, (indices, offsets)) in steps.iter().enumerate() {
            if indices.is_empty() || light && i + 1 < STEPS {
                continue;
            }
            let level = (i + 1) as f32 / STEPS as f32;
            let ink = if light {
                p.term_cursor.with_alpha(0.35 * STRENGTH)
            } else if i + 1 == STEPS {
                p.term_cursor.with_alpha(0.3 * STRENGTH)
            } else {
                p.term_fg
                    .with_alpha((0.03 + 0.15 * level * level) * STRENGTH)
            };
            let advances = vec![0.0f32; indices.len()];
            let run = DWRITE_GLYPH_RUN {
                fontFace: ManuallyDrop::new(Some(face.clone())),
                fontEmSize: font.size.get(),
                glyphCount: indices.len() as u32,
                glyphIndices: indices.as_ptr(),
                glyphAdvances: advances.as_ptr(),
                glyphOffsets: offsets.as_ptr(),
                isSideways: false.into(),
                bidiLevel: 0,
            };
            self.brush.SetColor(&render::color(ink));
            to.DrawGlyphRun(
                Vector2 {
                    X: ox,
                    Y: oy + cell.baseline,
                },
                &run,
                &self.brush,
                DWRITE_MEASURING_MODE_NATURAL,
            );
            let mut run = run;
            ManuallyDrop::drop(&mut run.fontFace);
        }
        to.SetTransform(&kept);
    }

    unsafe fn bezel(
        &self,
        screen: &D2D_RECT_F,
        glass: Rgb,
        (offset, stage_h): (f32, f32),
        size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F,
    ) {
        self.plate.SetStartPoint(Vector2 { X: 0.0, Y: -offset });
        self.plate.SetEndPoint(Vector2 {
            X: 0.0,
            Y: stage_h - offset,
        });
        let all = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: size.width,
            bottom: size.height,
        };
        self.rt.FillRectangle(&all, &self.plate);
        self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        self.brush.SetColor(&color(glass));
        self.rt
            .FillRoundedRectangle(&rounded(screen, SCREEN_RADIUS), &self.brush);
    }

    /// The glass's rim, a hairline in the project's colour on the pane
    /// with the keyboard and nothing on the others, so the stage stays
    /// flat and the eye finds the one in use.
    unsafe fn glass(&self, screen: &D2D_RECT_F, header: &Header) {
        if !header.active || header.lifted {
            return;
        }
        let rim = header.accent.with_alpha(0.45);
        let edge = D2D_RECT_F {
            left: screen.left + 0.5,
            top: screen.top + 0.5,
            right: screen.right - 0.5,
            bottom: screen.bottom - 0.5,
        };
        self.brush.SetColor(&render::color(rim));
        self.rt
            .DrawRoundedRectangle(&rounded(&edge, SCREEN_RADIUS - 0.5), &self.brush, 1.0, None);
    }

    /// The session's name printed on the plate above the glass.
    unsafe fn header(&self, gpu: &Gpu, h: &Header) {
        let width = self.rt.GetSize().width;
        if h.lifted {
            // Round at the top with the pane, square where it meets the
            // glass.
            let band = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: width,
                bottom: HEADER_H,
            };
            self.rt
                .PushAxisAlignedClip(&band, D2D1_ANTIALIAS_MODE_ALIASED);
            self.brush
                .SetColor(&render::color(theme::working().with_alpha(0.22)));
            self.rt.FillRoundedRectangle(
                &rounded(
                    &D2D_RECT_F {
                        bottom: HEADER_H + PANE_RADIUS,
                        ..band
                    },
                    PANE_RADIUS,
                ),
                &self.brush,
            );
            self.rt.PopAxisAlignedClip();
        }
        let left = NAME_LEFT;
        let at = header_buttons(width, h.zoom.is_some(), h.close);
        let right = name_right(width, h.zoom.is_some(), h.close, h.places.is_some());
        let button = |glyph: &str, at: f32| {
            let glyph: Vec<u16> = glyph.encode_utf16().collect();
            self.brush.SetColor(&render::color(theme::text_dim()));
            self.rt.DrawText(
                &glyph,
                &gpu.icon_small,
                &D2D_RECT_F {
                    left: at,
                    top: 0.0,
                    right: at + HEADER_H,
                    bottom: HEADER_H,
                },
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        };
        if let Some(at) = at.close {
            button("\u{E711}", at);
        }
        // Full screen to zoom in, back to window to zoom out.
        if let (Some(at), Some(zoomed)) = (at.zoom, h.zoom) {
            button(if zoomed { "\u{E73F}" } else { "\u{E740}" }, at);
        }
        if let Some(dock) = h.places {
            let places = header_places(width, h.zoom.is_some(), h.close);
            for &(side, at) in &places {
                let on = dock == Some(side);
                let ink = if on {
                    h.accent.mix(theme::text(), 0.35)
                } else {
                    theme::text_dim()
                };
                self.place_icon(side, at, ink, on);
            }
        }
        if let Some(bar) = &h.bar {
            self.bar(
                gpu,
                bar,
                &bar_layout(width, h.zoom.is_some(), h.close),
                h.accent,
            );
            return;
        }
        let name: Vec<u16> = h.name.encode_utf16().collect();
        let name_w = name_width(gpu, h.name, right - left);
        let text = if h.active {
            theme::text()
        } else {
            theme::text_dim()
        };
        self.brush.SetColor(&render::color(text));
        self.rt.DrawText(
            &name,
            &gpu.title,
            &D2D_RECT_F {
                left,
                top: 0.0,
                right,
                bottom: HEADER_H,
            },
            &self.brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );
        let detail_left = left + name_w + 10.0;
        if !h.detail.is_empty() && detail_left < right {
            let detail: Vec<u16> = h.detail.encode_utf16().collect();
            self.brush.SetColor(&render::color(theme::text_dim()));
            self.rt.DrawText(
                &detail,
                &gpu.small,
                &D2D_RECT_F {
                    left: detail_left,
                    top: 0.0,
                    right,
                    bottom: HEADER_H,
                },
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// Back, forward and reload, dim when there is nowhere to go, the size
    /// button, lit when the page has a size, then the address in a sunk
    /// field, lit while it is typed in, with the page's zoom at its end.
    unsafe fn bar(&self, gpu: &Gpu, bar: &Bar, l: &BarLayout, accent: Color) {
        let button = |glyph: &str, at: f32, ink: Color| {
            let glyph: Vec<u16> = glyph.encode_utf16().collect();
            self.brush.SetColor(&render::color(ink));
            self.rt.DrawText(
                &glyph,
                &gpu.icon_small,
                &D2D_RECT_F {
                    left: at,
                    top: 0.0,
                    right: at + HEADER_H,
                    bottom: HEADER_H,
                },
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        };
        // A button that can do nothing now does not answer the mouse.
        let dim = |hit: BarHit, on: bool| match (on, bar.hot == Some(Hot::Bar(hit))) {
            (true, true) if bar.pressed => theme::text(),
            (true, true) => hot_ink(theme::text_dim()),
            (true, false) => theme::text_dim(),
            (false, _) => theme::text_dim().with_alpha(0.35),
        };
        // One already lit in the project's colour goes on to the text's.
        let lit = |hit: BarHit, on: bool| match (on, bar.hot == Some(Hot::Bar(hit))) {
            (true, false) => accent.mix(theme::text(), 0.35),
            (true, true) => accent.mix(theme::text(), 0.7),
            (false, _) => dim(hit, true),
        };
        button("\u{E72B}", l.back, dim(BarHit::Back, bar.back));
        button("\u{E72A}", l.forward, dim(BarHit::Forward, bar.forward));
        // A cross while the page loads: the button stops it.
        let reload = if bar.stops { "\u{E711}" } else { "\u{E72C}" };
        button(reload, l.reload, dim(BarHit::Reload, true));
        // A phone for a page at a size of its own, a screen for one that
        // fills the pane.
        let glyph = if bar.sized { "\u{E8EA}" } else { "\u{E7F4}" };
        button(glyph, l.size, lit(BarHit::Size, bar.sized));
        for &(side, at) in &l.places {
            let on = bar.dock == Some(side);
            self.place_icon(side, at, lit(BarHit::Place(side), on), on);
        }
        self.pop_icon(l.pop, lit(BarHit::Pop, bar.popped), bar.popped);
        // Ctrl+L still types an address over a file's tab.
        if let (Some(shown), None) = (bar.forge, bar.edit) {
            let hot = match bar.hot {
                Some(Hot::Forge(b)) => Some(b),
                _ => None,
            };
            self.forge_bar(gpu, shown, l, hot);
            return;
        }

        let field = D2D_RECT_F {
            left: l.field.0,
            top: BAR_MARGIN,
            right: l.field.1,
            bottom: HEADER_H - BAR_MARGIN,
        };
        if field.right - field.left < 2.0 * BAR_INSET {
            return;
        }
        let radius = (HEADER_H - 2.0 * BAR_MARGIN) / 2.0;
        self.brush.SetColor(&render::color(theme::well()));
        self.rt
            .FillRoundedRectangle(&rounded(&field, radius), &self.brush);
        let rim = if bar.edit.is_some() {
            theme::working().with_alpha(0.55)
        } else {
            theme::engrave_dark()
        };
        let edge = D2D_RECT_F {
            left: field.left + 0.5,
            top: field.top + 0.5,
            right: field.right - 0.5,
            bottom: field.bottom - 0.5,
        };
        self.brush.SetColor(&render::color(rim));
        self.rt
            .DrawRoundedRectangle(&rounded(&edge, radius - 0.5), &self.brush, 1.0, None);

        let left = field.left + BAR_INSET;
        let mut view = bar_view(l);
        // Typing hides the zoom, so the caret has the whole field.
        if let Some(z) = bar.zoom.filter(|_| bar.edit.is_none()) {
            if view > 2.0 * BAR_ZOOM_W {
                view -= BAR_ZOOM_W;
                let wide: Vec<u16> = format!("{z}%").encode_utf16().collect();
                self.brush.SetColor(&render::color(theme::text()));
                self.rt.DrawText(
                    &wide,
                    &gpu.small_right,
                    &D2D_RECT_F {
                        left: field.right - BAR_INSET - BAR_ZOOM_W,
                        top: 0.0,
                        right: field.right - BAR_INSET,
                        bottom: HEADER_H,
                    },
                    &self.brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
        self.rt.PushAxisAlignedClip(
            &D2D_RECT_F {
                left: left - 1.0,
                top: field.top,
                right: left + view + 1.0,
                bottom: field.bottom,
            },
            D2D1_ANTIALIAS_MODE_ALIASED,
        );
        let placeholder = bar.text.is_empty();
        let shown = if placeholder {
            BAR_PLACEHOLDER
        } else {
            bar.text
        };
        if let Ok(layout) = bar_text(gpu, shown) {
            let caret = bar
                .edit
                .filter(|_| !placeholder)
                .map(|e| render::caret_at(&layout, e.caret));
            let x = left - caret.map_or(0.0, |c| bar_scroll(c.x, view));
            if let Some(e) = bar.edit.filter(|_| !placeholder) {
                let (a, b) = e.selection;
                for r in render::range_rects(&layout, a, b - a) {
                    self.brush
                        .SetColor(&render::color(theme::working().with_alpha(0.4)));
                    self.rt.FillRectangle(
                        &D2D_RECT_F {
                            left: x + r.x,
                            top: r.y,
                            right: x + r.x + r.w.max(3.0),
                            bottom: r.y + r.h,
                        },
                        &self.brush,
                    );
                }
            }
            let ink = match (placeholder, bar.edit.is_some()) {
                (true, _) => theme::text_dim().with_alpha(0.55),
                (false, true) => theme::text(),
                (false, false) => theme::text_dim(),
            };
            self.brush.SetColor(&render::color(ink));
            self.rt.DrawTextLayout(
                Vector2 { X: x, Y: 0.0 },
                &layout,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
            let caret = match (bar.edit, caret) {
                (Some(_), Some(c)) => Some(x + c.x),
                (Some(_), None) => Some(left),
                _ => None,
            };
            if let Some(cx) = caret {
                let (left, right) = render::caret_edges(cx);
                self.brush.SetColor(&render::color(theme::text()));
                self.rt.FillRectangle(
                    &D2D_RECT_F {
                        left,
                        top: field.top + 4.0,
                        right,
                        bottom: field.bottom - 4.0,
                    },
                    &self.brush,
                );
            }
        }
        self.rt.PopAxisAlignedClip();
    }

    /// The Forge's bar in the address field's place: the file's name, then
    /// the Forge's buttons (`crate::forge::bar`).
    unsafe fn forge_bar(
        &self,
        gpu: &Gpu,
        shown: &crate::forge::bar::Shown,
        l: &BarLayout,
        hot: Option<crate::forge::bar::Button>,
    ) {
        let name = shown.name.as_str();
        let f = crate::forge::bar::layout(l.field, HEADER_H, &shown.buttons);
        let left = f.name.0 + BAR_INSET;
        if f.name.1 - left > 8.0 {
            if let Ok(layout) = bar_text(gpu, name) {
                self.rt.PushAxisAlignedClip(
                    &D2D_RECT_F {
                        left,
                        top: 0.0,
                        right: f.name.1,
                        bottom: HEADER_H,
                    },
                    D2D1_ANTIALIAS_MODE_ALIASED,
                );
                self.brush.SetColor(&render::color(theme::text()));
                self.rt.DrawTextLayout(
                    Vector2 { X: left, Y: 0.0 },
                    &layout,
                    &self.brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
                self.rt.PopAxisAlignedClip();
            }
        }
        for &(b, at) in &f.buttons {
            let ink = match (shown.lit.contains(&b), hot == Some(b)) {
                (true, false) => theme::working(),
                (true, true) => theme::working().mix(theme::text(), 0.4),
                (false, true) => hot_ink(theme::text_dim()),
                (false, false) => theme::text_dim(),
            };
            self.brush.SetColor(&render::color(ink));
            let glyph: Vec<u16> = crate::forge::bar::glyph(b).encode_utf16().collect();
            self.rt.DrawText(
                &glyph,
                &gpu.icon_small,
                &D2D_RECT_F {
                    left: at,
                    top: 0.0,
                    right: at + HEADER_H,
                    bottom: HEADER_H,
                },
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// The search bar, in the top right corner of the glass: a magnifier,
    /// the query with a caret after it, and what was found.
    unsafe fn find_bar(&self, gpu: &Gpu, f: &FindBar, screen: &D2D_RECT_F) {
        let right = screen.right - FIND_INSET;
        let bar = D2D_RECT_F {
            left: (right - FIND_W).max(screen.left + FIND_INSET),
            top: screen.top + FIND_INSET,
            right,
            bottom: screen.top + FIND_INSET + FIND_H,
        };
        self.brush
            .SetColor(&render::color(header_bg().mix(theme::working(), 0.12)));
        self.rt.FillRectangle(&bar, &self.brush);
        self.brush
            .SetColor(&render::color(theme::working().with_alpha(0.6)));
        let edge = D2D_RECT_F {
            left: bar.left + 0.5,
            top: bar.top + 0.5,
            right: bar.right - 0.5,
            bottom: bar.bottom - 0.5,
        };
        self.rt.DrawRectangle(&edge, &self.brush, 1.0, None);

        let text = |s: &str, format: &IDWriteTextFormat, color: Color, left: f32, right: f32| {
            let wide: Vec<u16> = s.encode_utf16().collect();
            self.brush.SetColor(&render::color(color));
            self.rt.DrawText(
                &wide,
                format,
                &D2D_RECT_F {
                    left,
                    top: bar.top,
                    right: right.max(left),
                    bottom: bar.bottom,
                },
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        };
        text(
            "\u{E721}",
            &gpu.icon_small,
            theme::text_dim(),
            bar.left,
            bar.left + FIND_H,
        );
        let left = bar.left + FIND_H;
        let right = bar.right - 10.0;
        text(f.status, &gpu.small_right, theme::text_dim(), left, right);
        text(f.query, &gpu.body, theme::text(), left, right);
        // The caret after the query, where the next character goes.
        let wide: Vec<u16> = f.query.encode_utf16().collect();
        let query_w = gpu
            .dw
            .CreateTextLayout(&wide, &gpu.body, (right - left).max(0.0), FIND_H)
            .and_then(|l| {
                let mut m = Default::default();
                l.GetMetrics(&mut m)
                    .map(|_| m.widthIncludingTrailingWhitespace)
            })
            .unwrap_or(0.0);
        let x = (left + query_w + 1.0).min(right);
        self.brush.SetColor(&render::color(theme::text()));
        self.rt.FillRectangle(
            &D2D_RECT_F {
                left: x,
                top: bar.top + 7.0,
                right: x + 1.5,
                bottom: bar.bottom - 7.0,
            },
            &self.brush,
        );
    }
}

// Styles index the face arrays directly.
const _: () = assert!(BOLD | ITALIC == 3);

fn rounded(r: &D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: *r,
        radiusX: radius,
        radiusY: radius,
    }
}

/// A top to bottom gradient through `colors`, evenly spaced, placed by
/// setting its start and end points when drawn.
unsafe fn gradient(
    rt: &ID2D1HwndRenderTarget,
    colors: &[Color],
) -> Result<ID2D1LinearGradientBrush> {
    let last = (colors.len().max(2) - 1) as f32;
    let stops: Vec<D2D1_GRADIENT_STOP> = colors
        .iter()
        .enumerate()
        .map(|(i, &c)| D2D1_GRADIENT_STOP {
            position: i as f32 / last,
            color: render::color(c),
        })
        .collect();
    let collection =
        rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    rt.CreateLinearGradientBrush(
        &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default(),
        None,
        &collection,
    )
}

fn color(c: Rgb) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r as f32 / 255.0,
        g: c.g as f32 / 255.0,
        b: c.b as f32 / 255.0,
        a: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_family_goes_first_and_the_defaults_stay_behind_it() {
        assert_eq!(families(None), ["Cascadia Mono", "Consolas"]);
        assert_eq!(families(Some("  ")), ["Cascadia Mono", "Consolas"]);
        assert_eq!(
            families(Some(" JetBrains Mono ")),
            ["JetBrains Mono", "Cascadia Mono", "Consolas"]
        );
        assert_eq!(families(Some("consolas")), ["consolas", "Cascadia Mono"]);
    }

    #[test]
    fn menu_names_sort_without_case_and_drop_vertical_twins() {
        let names = [
            "Consolas",
            "@MS Gothic",
            "cascadia Mono",
            "",
            "Consolas",
            "MS Gothic",
        ];
        assert_eq!(
            menu_names(names.iter().map(|n| n.to_string()).collect()),
            ["cascadia Mono", "Consolas", "MS Gothic"]
        );
    }

    #[test]
    fn a_header_name_stops_at_the_first_button_before_it() {
        let w = 400.0;
        assert_eq!(name_right(w, false, false, false), w - 8.0);
        assert_eq!(name_right(w, true, true, false), w - 2.0 * HEADER_H);
        assert_eq!(name_right(w, false, true, false), w - HEADER_H);
        let places = name_right(w, true, true, true);
        assert_eq!(places, header_places(w, true, true)[0].1 - 4.0);
        assert!(places < name_right(w, true, true, false));
    }

    #[test]
    fn header_buttons_sit_at_the_end_zoom_then_cross() {
        let end = 400.0 - BEZEL;
        let none = header_buttons(400.0, false, false);
        assert_eq!(none, Buttons::default());
        assert_eq!(none.start(400.0), end);
        let close = header_buttons(400.0, false, true);
        assert_eq!(close.close, Some(end - HEADER_H));
        assert_eq!(close.zoom, None);
        assert_eq!(
            header_buttons(400.0, true, false).zoom,
            Some(end - HEADER_H)
        );
        let all = header_buttons(400.0, true, true);
        assert_eq!(
            all,
            Buttons {
                zoom: Some(end - 2.0 * HEADER_H),
                close: Some(end - HEADER_H),
            }
        );
        assert_eq!(all.start(400.0), end - 2.0 * HEADER_H);
    }

    #[test]
    fn the_sanctuary_places_end_before_the_header_buttons() {
        let start = header_buttons(600.0, true, true).start(600.0);
        let places = header_places(600.0, true, true);
        assert_eq!(places[2].1 + PLACE_W, start - 4.0);
        assert_eq!(place_hit(&places, places[0].1), Some(Side::Left));
        assert_eq!(place_hit(&places, places[1].1 + 1.0), Some(Side::Top));
        assert_eq!(place_hit(&places, start - 4.0), None);
    }

    #[test]
    fn the_address_field_runs_from_the_buttons_to_the_cross() {
        let l = bar_layout(600.0, false, true);
        let close = header_buttons(600.0, false, true).close;
        assert_eq!(l.forward, l.back + HEADER_H);
        assert_eq!(l.reload, l.forward + HEADER_H);
        assert_eq!(l.size, l.reload + HEADER_H);
        assert!(l.places[0].1 >= l.size + HEADER_H);
        assert!(l.field.0 >= l.places[2].1 + PLACE_W);
        assert!(l.field.1 <= close.unwrap());
        let zoomed = bar_layout(600.0, true, true);
        assert_eq!(zoomed.field.1, l.field.1 - HEADER_H, "the zoom button");
        let narrow = bar_layout(50.0, true, true);
        assert_eq!(narrow.field.0, narrow.field.1, "no room is an empty field");
    }

    #[test]
    fn a_click_in_the_bar_finds_its_button_or_the_field() {
        let l = bar_layout(600.0, false, true);
        assert_eq!(bar_hit(&l, l.back + 1.0), Some(BarHit::Back));
        assert_eq!(bar_hit(&l, l.forward + 1.0), Some(BarHit::Forward));
        assert_eq!(bar_hit(&l, l.reload + HEADER_H - 1.0), Some(BarHit::Reload));
        assert_eq!(bar_hit(&l, l.size + 1.0), Some(BarHit::Size));
        for (side, at) in l.places {
            assert_eq!(bar_hit(&l, at + 1.0), Some(BarHit::Place(side)));
            assert_eq!(bar_hit(&l, at + PLACE_W - 1.0), Some(BarHit::Place(side)));
        }
        assert_eq!(l.places.map(|p| p.0), [Side::Left, Side::Top, Side::Right]);
        assert_eq!(bar_hit(&l, l.pop + 1.0), Some(BarHit::Pop));
        assert_eq!(bar_hit(&l, l.pop + PLACE_W - 1.0), Some(BarHit::Pop));
        assert_eq!(bar_hit(&l, l.field.0 + 50.0), Some(BarHit::Field));
        assert_eq!(bar_hit(&l, 2.0), None, "the lamp is for dragging");
        assert_eq!(bar_hit(&l, l.field.1 + 1.0), None);
    }

    #[test]
    fn the_address_scrolls_only_once_the_caret_runs_past_the_end() {
        assert_eq!(bar_scroll(40.0, 200.0), 0.0);
        assert_eq!(bar_scroll(300.0, 200.0), 102.0);
    }

    #[test]
    fn the_grid_sits_inside_the_glass_inside_the_bezel() {
        assert_eq!(grid_origin(), (BEZEL + PAD, HEADER_H + PAD));
        let (w, h) = grid_room(400.0, 300.0);
        assert_eq!(w, 400.0 - 2.0 * (BEZEL + PAD));
        // The header takes the top bezel's place, not room on top of it.
        assert_eq!(h, 300.0 - HEADER_H - PAD - BEZEL - PAD);
    }

    #[test]
    fn a_cell_rect_is_in_pixels_from_the_grid_origin() {
        let cell = CellSize {
            w: 8.0,
            h: 16.0,
            baseline: 12.0,
            underline: 14.0,
            strike: 8.0,
            stroke: 1.0,
        };
        let (ox, oy) = grid_origin();
        let r = cell_rect(&cell, 2, 3, 1.5);
        assert_eq!(r[0], ((ox + 24.0) * 1.5).round() as i32);
        assert_eq!(r[1], ((oy + 32.0) * 1.5).round() as i32);
        assert_eq!(r[2] - r[0], 12);
        assert_eq!(r[3] - r[1], 24);
    }

    #[test]
    fn a_tab_badge_shows_the_sessions_initial() {
        assert_eq!(badge_letter("fix the login"), 'F');
        assert_eq!(badge_letter("  #42 tabs"), '4');
        assert_eq!(badge_letter("ærø"), 'Æ');
        assert_eq!(badge_letter("!?"), '\u{2022}');
    }

    #[test]
    fn tabs_share_the_strip_once_they_no_longer_fit() {
        let wide = tab_layout(1000.0, 2, 0, 0.0);
        assert_eq!(wide.tabs[0].0, BEZEL + TAB_INSET);
        assert_eq!(wide.tabs[0].1 - wide.tabs[0].0, TAB_MAX - TAB_GAP);
        assert_eq!(wide.new, BEZEL + TAB_INSET + 2.0 * TAB_MAX);
        assert!(wide.crosses.iter().all(Option::is_some));
        assert_eq!(wide.reach, 0.0);

        // Still room for every cross: they share evenly.
        let some = tab_layout(1000.0, 8, 3, 0.0);
        let each = some.tabs[1].0 - some.tabs[0].0;
        assert!(each < TAB_MAX);
        assert!(some
            .tabs
            .iter()
            .all(|&(a, b)| (b - a + TAB_GAP - each).abs() < 0.01));
        assert!(some.crosses.iter().all(Option::is_some));
        assert!(some.forge + TAB_NEW <= 1000.0 - BEZEL - TAB_INSET + 0.01);

        let none = tab_layout(400.0, 0, 0, 0.0);
        assert!(none.tabs.is_empty());
        assert_eq!(none.new, BEZEL + TAB_INSET);
        assert_eq!(none.reach, 0.0);
    }

    #[test]
    fn the_shown_tab_keeps_its_cross_when_the_rest_grow_narrow() {
        let width = 600.0;
        for shown in [0, 4, 9] {
            let l = tab_layout(width, 10, shown, 0.0);
            assert_eq!(l.reach, 0.0, "ten tabs still fit");
            for (i, &(a, b)) in l.tabs.iter().enumerate() {
                assert_eq!(l.crosses[i].is_some(), i == shown, "tab {i}");
                if i == shown {
                    assert!((b - a - (TAB_SHOWN_MIN - TAB_GAP)).abs() < 0.01);
                } else {
                    assert!(b - a + TAB_GAP >= TAB_MIN - 0.01);
                    assert!(b - a < TAB_SHOWN_MIN - TAB_GAP);
                }
            }
            // No gap and no overlap, and the buttons right after the last.
            for pair in l.tabs.windows(2) {
                assert!((pair[1].0 - pair[0].1 - TAB_GAP).abs() < 0.01);
            }
            assert!((l.new - l.tabs[9].1 - TAB_GAP).abs() < 0.01);
            assert!(l.forge + TAB_NEW <= width + 0.01);
        }
        // A shown tab that is not there leaves every tab alike.
        let stale = tab_layout(width, 10, 10, 0.0);
        assert!(stale.crosses.iter().all(Option::is_none));
        // One tab alone has the strip, however little of it there is.
        let one = tab_layout(80.0, 1, 0, 0.0);
        assert_eq!(one.reach, 0.0);
        assert!(one.tabs[0].1 <= one.new);
    }

    #[test]
    fn more_tabs_than_fit_at_their_narrowest_scroll() {
        let width = 400.0;
        let room = width - 2.0 * (BEZEL + TAB_INSET) - 2.0 * TAB_NEW;
        let l = tab_layout(width, 20, 0, 0.0);
        let total = TAB_SHOWN_MIN + 19.0 * TAB_MIN;
        assert!((l.reach - (total - room)).abs() < 0.01);
        assert_eq!(l.scroll, 0.0);
        // No tab is ever narrower than the floor.
        assert!(l.tabs[1..]
            .iter()
            .all(|&(a, b)| (b - a + TAB_GAP - TAB_MIN).abs() < 0.01));
        // The buttons stay at the strip's end, where the tabs are cut off.
        assert!((l.new - (BEZEL + TAB_INSET + room)).abs() < 0.01);
        assert_eq!(l.view, (BEZEL + TAB_INSET, l.new));
        assert!(l.tabs[19].0 > l.view.1, "the last tab is out of view");

        // Scrolled, every tab is that much further left, and no further
        // than the last tab at the strip's end.
        let far = tab_layout(width, 20, 0, 10_000.0);
        assert_eq!(far.scroll, far.reach);
        assert!((far.tabs[0].0 - (l.tabs[0].0 - far.reach)).abs() < 0.01);
        assert!((far.tabs[19].1 + TAB_GAP - far.view.1).abs() < 0.01);
        assert_eq!(tab_layout(width, 20, 0, -50.0).scroll, 0.0);

        // A tab cut off by the new tab key is not clicked through it.
        let cut = l
            .tabs
            .iter()
            .position(|&(a, b)| a < l.view.1 && b > l.view.1);
        let cut = cut.expect("a tab straddles the end of the view");
        assert_eq!(tab_hit(&l, l.view.1 + 1.0), Some(TabHit::New));
        assert_eq!(tab_hit(&l, l.view.1 - 1.0), Some(TabHit::Tab(cut)));
        assert_eq!(tab_hit(&far, far.view.0 - 1.0), None);
    }

    #[test]
    fn the_shown_tab_is_scrolled_into_view_and_no_further() {
        let width = 400.0;
        // Already in view: the strip stays where it is.
        assert_eq!(tab_reveal(width, 20, 0, 0.0), 0.0);
        assert_eq!(tab_reveal(width, 20, 2, 0.0), 0.0);
        // Past the end: its right edge comes to the end of the view.
        let s = tab_reveal(width, 20, 15, 0.0);
        let l = tab_layout(width, 20, 15, s);
        assert!(s > 0.0);
        assert!((l.tabs[15].1 + TAB_GAP - l.view.1).abs() < 0.01);
        // Before the start: its left edge comes to the start.
        let back = tab_reveal(width, 20, 3, l.reach);
        let l = tab_layout(width, 20, 3, back);
        assert!((l.tabs[3].0 - l.view.0).abs() < 0.01);
        // The last tab shown is the furthest the strip goes.
        let end = tab_reveal(width, 20, 19, 0.0);
        assert!((end - tab_layout(width, 20, 19, 0.0).reach).abs() < 0.01);
        // Nothing to scroll while they fit, whatever it was before.
        assert_eq!(tab_reveal(1000.0, 3, 2, 80.0), 0.0);
    }

    #[test]
    fn the_wheel_scrolls_the_strip_between_its_ends() {
        let l = tab_layout(400.0, 20, 0, 0.0);
        assert_eq!(tab_wheel(&l, 1), 0.0, "already at the start");
        let down = tab_wheel(&l, -1);
        assert_eq!(down, 2.0 * TAB_MIN);
        assert_eq!(tab_wheel(&l, -100), l.reach);
        let l = tab_layout(400.0, 20, 0, down);
        assert_eq!(tab_wheel(&l, 1), 0.0);
        // Tabs that fit do not scroll.
        assert_eq!(tab_wheel(&tab_layout(1000.0, 3, 0, 0.0), -3), 0.0);
    }

    #[test]
    fn a_wider_shown_tab_is_carried_past_the_narrow_ones() {
        let l = tab_layout(600.0, 10, 2, 0.0);
        let own = l.tabs[2].1 - l.tabs[2].0 + TAB_GAP;
        let pass = l.tabs[1].0 - l.tabs[0].0;
        assert!(own > pass);
        // It drops a place on for each narrow tab its middle passes.
        assert_eq!(tab_slot(&l, 2, pass * 0.4), 2);
        assert_eq!(tab_slot(&l, 2, pass * 1.6), 4);
        assert_eq!(tab_slot(&l, 2, -pass * 5.0), 0);
        // The ones it passed move over by its own width, and it stops at
        // the last place.
        let off = tab_offsets(&l, 2, pass * 1.6);
        assert!((off[3] + own).abs() < 0.01 && (off[4] + own).abs() < 0.01);
        assert_eq!((off[1], off[5]), (0.0, 0.0));
        let held = tab_offsets(&l, 2, 5000.0);
        assert!((held[2] - 7.0 * pass).abs() < 0.01);
    }

    #[test]
    fn a_click_in_the_strip_finds_its_tab() {
        let l = tab_layout(1000.0, 3, 0, 0.0);
        assert_eq!(tab_hit(&l, l.tabs[1].0 + 1.0), Some(TabHit::Tab(1)));
        let cross = l.crosses[2].unwrap();
        assert_eq!(tab_hit(&l, cross + 1.0), Some(TabHit::Close(2)));
        assert_eq!(tab_hit(&l, l.new + 1.0), Some(TabHit::New));
        assert_eq!(tab_hit(&l, l.new + TAB_NEW + 1.0), Some(TabHit::Forge));
        assert_eq!(tab_hit(&l, l.forge + TAB_NEW + 1.0), None);
        assert_eq!(tab_hit(&l, l.tabs[0].0 - 1.0), None);
    }

    #[test]
    fn a_carried_tab_drops_where_its_middle_is() {
        let l = tab_layout(1000.0, 4, 1, 0.0);
        let step = l.tabs[1].0 - l.tabs[0].0;
        assert_eq!(tab_slot(&l, 1, 0.0), 1);
        assert_eq!(tab_slot(&l, 1, step * 0.4), 1);
        assert_eq!(tab_slot(&l, 1, step * 0.6), 2);
        assert_eq!(tab_slot(&l, 1, -step * 0.6), 0);
        assert_eq!(tab_slot(&l, 1, step * 10.0), 3);
        assert_eq!(tab_slot(&l, 1, -step * 10.0), 0);
        assert_eq!(tab_slot(&tab_layout(1000.0, 1, 0, 0.0), 0, 500.0), 0);
        assert_eq!(tab_slot(&tab_layout(1000.0, 0, 0, 0.0), 0, 500.0), 0);
    }

    #[test]
    fn the_tabs_between_make_way_for_the_carried_one() {
        let l = tab_layout(1000.0, 4, 0, 0.0);
        let step = l.tabs[1].0 - l.tabs[0].0;
        // Tab 0 carried past tabs 1 and 2: they each move a step left.
        assert_eq!(
            tab_offsets(&l, 0, step * 2.1),
            vec![step * 2.1, -step, -step, 0.0]
        );
        // Tab 3 carried back to the front: the rest move a step right.
        assert_eq!(
            tab_offsets(&l, 3, -step * 3.0),
            vec![step, step, step, -step * 3.0]
        );
        // Held past the end, it stays on the strip.
        assert_eq!(tab_offsets(&l, 2, step * 5.0), vec![0.0, 0.0, step, -step]);
        assert_eq!(tab_offsets(&l, 1, 0.0), vec![0.0; 4]);
    }
}
