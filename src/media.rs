//! Pictures and PDFs full screen, inside the terminal. A picture fills the
//! screen and ←/→ walks through the others in the folder; a PDF is its pages
//! one under another, scrolled like a long web page. Pages render in the
//! background with `pdftoppm` and are sent once: scrolling only tells the
//! terminal which slice of each page to show, so it costs no pixels.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use crate::fs::{Entry, Kind};
use crate::term::input::{Input, Reader};
use crate::term::{Geometry, Screen, kitty};
use crate::ui::button::{self, Look};
use crate::ui::fmt;
use crate::ui::theme::{self, ansi};
use crate::view::{Medium, Pixels, Thumbs};

/// Pages rendered at once.
const WORKERS: usize = 3;
/// Rows between two pages.
const GAP: usize = 1;
const NOTICE: Duration = Duration::from_secs(2);
/// The strip under a picture: each thumbnail's cells, the step between them.
const THUMB: (u16, u16) = (7, 3);
const PITCH: u16 = 9;
/// How long the slideshow shows each picture.
const SLIDE: Duration = Duration::from_secs(4);
/// A picture at a size in pixels.
type Key = (PathBuf, (u32, u32));

static PDFTOPPM: LazyLock<Option<PathBuf>> = LazyLock::new(|| which("pdftoppm"));
static PDFINFO: LazyLock<Option<PathBuf>> = LazyLock::new(|| which("pdfinfo"));

/// Whether `entry` can be shown here instead of in another app.
pub fn shows(entry: &Entry, medium: Medium) -> bool {
    medium != Medium::Off && matches!(entry.kind(), Kind::Image | Kind::Pdf)
}

/// Show `entries[start]`, with the rest a key away.
pub fn run(screen: &mut Screen, entries: &[Entry], start: usize, medium: Medium) -> io::Result<()> {
    let thumbs = Thumbs { cache: None, medium };
    let mut viewer = Viewer::new(entries, start.min(entries.len().saturating_sub(1)), &thumbs);
    kitty::free(&mut screen.out)?;
    let result = viewer.run(screen);
    kitty::free(&mut screen.out)?;
    screen.out.write_all(b"\x1b[2J")?;
    screen.out.flush()?;
    result
}

/// Where the picture goes: 1-based rows and columns.
#[derive(Clone, Copy)]
struct Area {
    top: u16,
    rows: u16,
    left: u16,
    cols: u16,
    /// A phone: a name on top, a dock of big buttons below.
    narrow: bool,
}

impl Area {
    fn new(geo: Geometry) -> Self {
        let narrow = geo.cols < 60 || geo.rows < 16;
        if narrow {
            let rows = geo.rows.saturating_sub(4).max(1);
            Self { top: 2, rows, left: 1, cols: geo.cols.max(1), narrow }
        } else {
            let rows = geo.rows.saturating_sub(4).max(1);
            Self { top: 3, rows, left: 3, cols: geo.cols.saturating_sub(4).max(1), narrow }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Act {
    Close,
    Prev,
    Next,
    /// Straight to this file, from the strip.
    Show(usize),
    /// Turn to the next picture by itself every few seconds, or stop.
    Slideshow,
    Scroll(f32),
    /// A screenful, in this direction.
    Screen(f32),
    Page(isize),
    Top,
    Bottom,
    Pan(i32),
    Zoom(f32),
    ZoomReset,
    FitWidth,
    FitPage,
    Open,
}

enum Slot {
    Pending,
    /// Pixels and their size; `false` while it is only the quick preview.
    Ready(Pixels, (u32, u32), bool),
    /// In the terminal under this id.
    Sent(u32, (u32, u32), bool),
    Failed,
}

enum Done {
    /// A thumbnail for the strip.
    Thumb(PathBuf, Pixels),
    Picture(Key, Option<(Vec<u8>, (u32, u32))>),
    /// A photo's own small preview, to show while it decodes.
    Preview(Key, Vec<u8>, (u32, u32)),
    Page(PathBuf, usize, u32, Option<Vec<u8>>),
}

struct Viewer<'a> {
    entries: &'a [Entry],
    index: usize,
    thumbs: &'a Thumbs,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    pictures: HashMap<Key, Slot>,
    /// The picture on screen: what it is and its image id.
    shown: Option<u32>,
    doc: Option<Doc>,
    buttons: Vec<(u16, u16, u16, Act)>,
    /// The pointer, 1-based: the button under it lights up.
    hover: Option<(u16, u16)>,
    notice: Option<(String, Instant)>,
    /// Quick previews replaced by the photo, to free once it is up.
    stale: Vec<u32>,
    /// A press in the picture: where it was last, and whether it dragged.
    press: Option<(u16, u16, bool)>,
    next_id: u32,
    clear: bool,
    /// The strip of thumbnails under a picture, by file, and the ids placed last time.
    strip: HashMap<PathBuf, Thumb>,
    strip_placed: Vec<u32>,
    /// When the slideshow last turned, while it runs.
    slideshow: Option<Instant>,
}

enum Thumb {
    Pending,
    Ready(Pixels),
    Sent(u32),
    Failed,
}

/// A PDF being read.
struct Doc {
    path: PathBuf,
    /// Each page's width and height, in points.
    pages: Vec<(f32, f32)>,
    zoom: f32,
    /// Rows scrolled, as drawn and as wanted; the next frame catches up.
    shown: f32,
    target: f32,
    pan: u32,
    pngs: HashMap<usize, (u32, Vec<u8>)>,
    pending: HashSet<(usize, u32)>,
    failed: HashSet<(usize, u32)>,
    sent: HashMap<usize, (u32, u32)>,
    placed: HashSet<usize>,
}

/// Where the pages sit at one width.
struct Layout {
    width: u32,
    heights: Vec<u32>,
    tops: Vec<usize>,
    rows: Vec<usize>,
    total: usize,
}

impl Doc {
    fn open(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            pages: pages(path),
            zoom: 1.0,
            shown: 0.0,
            target: 0.0,
            pan: 0,
            pngs: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            sent: HashMap::new(),
            placed: HashSet::new(),
        }
    }

    /// The width that reads well: the screen's, unless that makes a page
    /// much taller than the screen.
    fn fit(&self, a: Area, geo: Geometry) -> f32 {
        let (w, h) = geo.px(a.cols, a.rows);
        (w as f32).min(h as f32 * 1.25)
    }

    fn layout(&self, a: Area, geo: Geometry) -> Layout {
        let width = (self.fit(a, geo) * self.zoom).round().clamp(64.0, 6000.0) as u32;
        let cell_h = u32::from(geo.cell_h).max(1);
        let heights: Vec<u32> = self
            .pages
            .iter()
            .map(|&(w, h)| ((width as f32 * h / w.max(1.0)).round() as u32).max(1))
            .collect();
        let rows: Vec<usize> = heights.iter().map(|h| h.div_ceil(cell_h) as usize).collect();
        let mut tops = Vec::with_capacity(rows.len());
        let mut at = 0;
        for r in &rows {
            tops.push(at);
            at += r + GAP;
        }
        Layout { width, heights, tops, rows, total: at.saturating_sub(GAP) }
    }

    fn max_scroll(&self, lay: &Layout, a: Area) -> f32 {
        lay.total.saturating_sub(usize::from(a.rows)) as f32
    }

    /// The page being read: the one a third of the way down the screen.
    fn page_at(lay: &Layout, scroll: f32, a: Area) -> usize {
        let at = scroll as usize + usize::from(a.rows) / 3;
        lay.tops.iter().rposition(|&t| t <= at).unwrap_or(0)
    }

    /// Change the zoom, keeping the same place on screen.
    fn rezoom(&mut self, zoom: f32, a: Area, geo: Geometry) {
        let before = self.layout(a, geo);
        let at = if before.total == 0 { 0.0 } else { self.target / before.total as f32 };
        self.zoom = zoom.clamp(0.2, 5.0);
        let after = self.layout(a, geo);
        self.target = (at * after.total as f32).clamp(0.0, self.max_scroll(&after, a));
        self.shown = self.target;
        self.pan = 0;
    }

    fn gliding(&self) -> bool {
        (self.target - self.shown).abs() > 0.01
    }

    fn step(&mut self) -> bool {
        if !self.gliding() {
            return false;
        }
        self.shown = self.target;
        true
    }
}

impl<'a> Viewer<'a> {
    fn new(entries: &'a [Entry], index: usize, thumbs: &'a Thumbs) -> Self {
        let (tx, rx) = channel();
        let mut viewer = Self {
            entries,
            index,
            thumbs,
            tx,
            rx,
            pictures: HashMap::new(),
            shown: None,
            doc: None,
            buttons: Vec::new(),
            hover: None,
            notice: None,
            stale: Vec::new(),
            press: None,
            next_id: 0x2000_0000,
            clear: false,
            strip: HashMap::new(),
            strip_placed: Vec::new(),
            slideshow: None,
        };
        viewer.load();
        viewer
    }

    fn entry(&self) -> &Entry {
        &self.entries[self.index]
    }

    fn load(&mut self) {
        // Leaving a PDF takes its pages off; pictures stay sent, so turning
        // back to one is instant.
        self.clear = self.doc.is_some();
        let entry = self.entry();
        self.doc = (entry.kind() == Kind::Pdf).then(|| Doc::open(&entry.path));
    }

    /// Where the picture goes: the screen less the bars, and less the strip
    /// of thumbnails when there are several pictures and the room for it.
    fn area(&self, geo: Geometry) -> Area {
        let mut a = Area::new(geo);
        if self.has_strip(a) {
            a.rows -= THUMB.1 + 2;
        }
        a
    }

    fn has_strip(&self, a: Area) -> bool {
        !a.narrow && self.doc.is_none() && self.entries.len() > 1 && a.rows >= 18
    }

    fn id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1).max(0x2000_0000);
        self.next_id
    }

    fn run(&mut self, screen: &mut Screen) -> io::Result<()> {
        let mut input = Reader::new();
        let mut dirty = true;
        let mut geo = Geometry::detect();
        let mut frame = Vec::with_capacity(16 << 10);
        loop {
            dirty |= self.collect();
            if let Some(doc) = &mut self.doc {
                dirty |= doc.step();
            }
            if dirty {
                frame.clear();
                self.draw(&mut frame, geo)?;
                screen.out.write_all(&frame)?;
                screen.out.flush()?;
                dirty = false;
            }
            let busy = self.doc.as_ref().is_some_and(Doc::gliding)
                || self.notice.as_ref().is_some_and(|(_, at)| at.elapsed() < NOTICE);
            let waiting = self.loading();
            let wait = if busy {
                Duration::from_millis(100)
            } else if waiting {
                Duration::from_millis(80)
            } else {
                Duration::from_millis(500)
            };
            // The slideshow turns by itself, and waits no longer than its next turn.
            let wait = match self.slideshow {
                Some(at) if at.elapsed() >= SLIDE => {
                    self.act(Act::Next, geo);
                    self.slideshow = Some(Instant::now());
                    dirty = true;
                    continue;
                }
                Some(at) => wait.min(SLIDE - at.elapsed()),
                None => wait,
            };
            if !input.poll(wait)? {
                dirty |= busy
                    || waiting
                    || self.notice.take_if(|(_, at)| at.elapsed() >= NOTICE).is_some();
                continue;
            }
            let Input::Event(event) = input.read()? else { continue };
            let act = match event {
                Event::Key(key) if key.kind != KeyEventKind::Release => self.key(key),
                // A moving pointer only redraws when it crosses a button.
                Event::Mouse(m) if m.kind == MouseEventKind::Moved => {
                    if !self.point(m.row + 1, m.column + 1) {
                        continue;
                    }
                    None
                }
                Event::Mouse(m) => {
                    self.point(m.row + 1, m.column + 1);
                    self.mouse(m)
                }
                Event::Resize(..) => {
                    input.settle_resize(Duration::from_millis(40))?;
                    geo = Geometry::detect();
                    self.clear = true;
                    None
                }
                _ => None,
            };
            dirty = true;
            if let Some(act) = act
                && self.act(act, geo)
            {
                return Ok(());
            }
        }
    }

    /// Take finished renders; true if any arrived.
    fn collect(&mut self) -> bool {
        let mut any = false;
        while let Ok(done) = self.rx.try_recv() {
            any = true;
            match done {
                Done::Picture(key, png) => {
                    if let Some(slot) = self.pictures.get_mut(&key) {
                        if let Slot::Sent(id, _, false) = slot {
                            self.stale.push(*id);
                        }
                        *slot = png.map_or(Slot::Failed, |(png, size)| {
                            Slot::Ready(Pixels::Fresh(png), size, true)
                        });
                    }
                }
                Done::Preview(key, png, size) => {
                    if let Some(slot @ Slot::Pending) = self.pictures.get_mut(&key) {
                        *slot = Slot::Ready(Pixels::Fresh(png), size, false);
                    }
                }
                Done::Thumb(path, pixels) => {
                    let thumb = match pixels {
                        Pixels::None => Thumb::Failed,
                        pixels => Thumb::Ready(pixels),
                    };
                    self.strip.insert(path, thumb);
                }
                Done::Page(path, page, width, png) => {
                    let Some(doc) = self.doc.as_mut().filter(|d| d.path == path) else { continue };
                    doc.pending.remove(&(page, width));
                    match png {
                        Some(png) => drop(doc.pngs.insert(page, (width, png))),
                        None => drop(doc.failed.insert((page, width))),
                    }
                }
            }
        }
        any
    }

    fn loading(&self) -> bool {
        self.doc.as_ref().map_or_else(
            || {
                self.pictures.values().any(|s| {
                    matches!(s, Slot::Pending | Slot::Ready(_, _, false) | Slot::Sent(_, _, false))
                })
            },
            |d| !d.pending.is_empty(),
        )
    }

    fn key(&mut self, key: KeyEvent) -> Option<Act> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let doc = self.doc.is_some();
        Some(match key.code {
            KeyCode::Char('c' | 'd' | 'u') if ctrl => match key.code {
                KeyCode::Char('c') => Act::Close,
                KeyCode::Char('d') => Act::Screen(0.5),
                _ => Act::Screen(-0.5),
            },
            KeyCode::Char('q') | KeyCode::Esc | KeyCode::Backspace => Act::Close,
            KeyCode::Left | KeyCode::Char('[') => Act::Prev,
            KeyCode::Right | KeyCode::Char(']') => Act::Next,
            KeyCode::Char('h') if doc => Act::Pan(-4),
            KeyCode::Char('l') if doc => Act::Pan(4),
            KeyCode::Char('h' | 'k' | 'p') | KeyCode::Up | KeyCode::PageUp if !doc => Act::Prev,
            KeyCode::Char('l' | 'j' | 'n' | ' ') | KeyCode::Down | KeyCode::PageDown if !doc => {
                Act::Next
            }
            KeyCode::Char('j') | KeyCode::Down => Act::Scroll(3.0),
            KeyCode::Char('k') | KeyCode::Up => Act::Scroll(-3.0),
            KeyCode::Char(' ' | 'f') | KeyCode::PageDown => Act::Screen(1.0),
            KeyCode::Char('b') | KeyCode::PageUp => Act::Screen(-1.0),
            KeyCode::Char('J' | 'n') => Act::Page(1),
            KeyCode::Char('K' | 'p') => Act::Page(-1),
            KeyCode::Char('g') | KeyCode::Home => Act::Top,
            KeyCode::Char('G') | KeyCode::End => Act::Bottom,
            KeyCode::Char('+' | '=') => Act::Zoom(1.25),
            KeyCode::Char('-' | '_') => Act::Zoom(0.8),
            KeyCode::Char('0') => Act::ZoomReset,
            KeyCode::Char('w') => Act::FitWidth,
            KeyCode::Char('z') => Act::FitPage,
            KeyCode::Char('o') | KeyCode::Enter => Act::Open,
            KeyCode::Char('s') if !doc => Act::Slideshow,
            _ => return None,
        })
    }

    /// Note where the pointer is (1-based); true when it moved onto or off a
    /// button.
    fn point(&mut self, row: u16, col: u16) -> bool {
        let hot = |v: &Self| {
            v.buttons.iter().position(|&(r, from, to, _)| button::over(v.hover, r, from, to))
        };
        let before = hot(self);
        self.hover = Some((row, col));
        before != hot(self)
    }

    fn mouse(&mut self, m: MouseEvent) -> Option<Act> {
        let (row, col) = (m.row + 1, m.column + 1);
        let geo = Geometry::detect();
        let a = self.area(geo);
        match m.kind {
            MouseEventKind::ScrollDown if self.doc.is_some() => Some(Act::Scroll(3.0)),
            MouseEventKind::ScrollUp if self.doc.is_some() => Some(Act::Scroll(-3.0)),
            MouseEventKind::ScrollDown => Some(Act::Next),
            MouseEventKind::ScrollUp => Some(Act::Prev),
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(&(_, _, _, act)) = self
                    .buttons
                    .iter()
                    .find(|(r, from, to, _)| *r == row && (*from..*to).contains(&col))
                {
                    return Some(act);
                }
                self.press = Some((row, col, false));
                None
            }
            // A finger or a held button drags the pages along.
            MouseEventKind::Drag(MouseButton::Left) => {
                let (last, _, _) = self.press?;
                self.press = Some((row, col, true));
                let by = f32::from(last) - f32::from(row);
                (by != 0.0 && self.doc.is_some()).then_some(Act::Scroll(by))
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let (_, _, dragged) = self.press.take()?;
                if dragged || row < a.top || row >= a.top + a.rows {
                    return None;
                }
                // Tap the sides to turn, like a photo app; a PDF on a phone
                // turns a screen with a tap low or high.
                let third = a.cols / 3;
                if self.doc.is_none() {
                    if col < a.left + third {
                        return Some(Act::Prev);
                    }
                    if col >= a.left + a.cols - third {
                        return Some(Act::Next);
                    }
                    return None;
                }
                let down = row - a.top;
                if !a.narrow {
                    None
                } else if down >= a.rows * 3 / 5 {
                    Some(Act::Screen(0.85))
                } else if down < a.rows / 4 {
                    Some(Act::Screen(-0.85))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Do `act`; true to close.
    fn act(&mut self, act: Act, geo: Geometry) -> bool {
        let a = self.area(geo);
        match act {
            Act::Close => return true,
            Act::Prev | Act::Next => {
                if self.entries.len() > 1 {
                    let by = if act == Act::Next { 1 } else { -1 };
                    let n = self.entries.len() as isize;
                    self.index = (self.index as isize + by).rem_euclid(n) as usize;
                    self.load();
                }
            }
            Act::Show(i) => {
                if i != self.index && i < self.entries.len() {
                    self.index = i;
                    self.load();
                }
            }
            Act::Slideshow => {
                self.slideshow = match self.slideshow {
                    Some(_) => None,
                    None => Some(Instant::now()),
                };
            }
            Act::Open => {
                let entry = self.entry();
                self.notice = Some(match crate::tui::ops::open(&entry.path) {
                    Ok(()) => (format!("Opened {} in its app", entry.name), Instant::now()),
                    Err(e) => (crate::fs::explain(&entry.path, &e), Instant::now()),
                });
            }
            _ => {}
        }
        let Some(doc) = &mut self.doc else { return false };
        let lay = doc.layout(a, geo);
        let max = doc.max_scroll(&lay, a);
        let screen = f32::from(a.rows.saturating_sub(2).max(1));
        let target = match act {
            Act::Scroll(by) => doc.target + by,
            Act::Screen(by) => doc.target + by * screen,
            Act::Page(by) => {
                let now = Doc::page_at(&lay, doc.target, a);
                let page = (now as isize + by).clamp(0, lay.tops.len() as isize - 1) as usize;
                lay.tops.get(page).copied().unwrap_or(0) as f32
            }
            Act::Top => 0.0,
            Act::Bottom => max,
            Act::Pan(by) => {
                let page_cols = lay.width.div_ceil(u32::from(geo.cell_w).max(1));
                let room = page_cols.saturating_sub(u32::from(a.cols));
                doc.pan = doc.pan.saturating_add_signed(by).min(room);
                if room == 0 {
                    // Nothing to pan: h and l turn instead.
                    return self.act(if by < 0 { Act::Prev } else { Act::Next }, geo);
                }
                doc.target
            }
            Act::Zoom(by) => {
                doc.rezoom(doc.zoom * by, a, geo);
                doc.target
            }
            Act::ZoomReset => {
                doc.rezoom(1.0, a, geo);
                doc.target
            }
            Act::FitWidth | Act::FitPage => {
                let (w, h) = geo.px(a.cols, a.rows);
                let page = Doc::page_at(&lay, doc.target, a);
                let (pw, ph) = doc.pages.get(page).copied().unwrap_or((612.0, 792.0));
                let width = if act == Act::FitWidth { w as f32 } else { h as f32 * pw / ph };
                let zoom = width / doc.fit(a, geo);
                doc.rezoom(zoom, a, geo);
                if act == Act::FitPage {
                    let lay = doc.layout(a, geo);
                    doc.target = lay.tops[page] as f32;
                    doc.shown = doc.target;
                }
                doc.target
            }
            _ => doc.target,
        };
        doc.target = target.clamp(0.0, max);
        false
    }

    fn draw(&mut self, out: &mut Vec<u8>, geo: Geometry) -> io::Result<()> {
        let a = self.area(geo);
        out.extend_from_slice(b"\x1b[?2026h");
        if std::mem::take(&mut self.clear) {
            kitty::free(out)?;
            self.shown = None;
            self.pictures.retain(|_, s| !matches!(s, Slot::Sent(..)));
            if let Some(doc) = &mut self.doc {
                doc.sent.clear();
                doc.placed.clear();
            }
            self.strip.retain(|_, s| !matches!(s, Thumb::Sent(_)));
            self.strip_placed.clear();
        }
        for r in 1..=geo.rows {
            write!(out, "\x1b[{r};1H\x1b[2K")?;
        }
        self.buttons.clear();
        let detail =
            if self.doc.is_some() { self.pdf(out, a, geo)? } else { self.picture(out, a, geo)? };
        self.strip(out, a, geo)?;
        self.header(out, a, geo)?;
        self.footer(out, a, geo, &detail)?;
        out.extend_from_slice(b"\x1b[?2026l");
        Ok(())
    }

    fn header(&self, out: &mut Vec<u8>, a: Area, geo: Geometry) -> io::Result<()> {
        let entry = self.entry();
        let (bold, subtle, reset) = (ansi::BOLD, ansi::subtle(), ansi::RESET);
        let count = if self.entries.len() > 1 {
            format!("{} / {}", self.index + 1, self.entries.len())
        } else {
            String::new()
        };
        let mut about = vec![entry.kind_name().to_string(), fmt::size(entry.len())];
        match &self.doc {
            Some(doc) => about.push(fmt::count(doc.pages.len(), "page")),
            None => {
                if let Ok((w, h)) = image::image_dimensions(&entry.path) {
                    about.push(format!("{w} × {h}"));
                }
            }
        }
        let cols = usize::from(geo.cols);
        let pad = if a.narrow { 1 } else { 2 };
        let right_w = count.chars().count();
        let room = cols.saturating_sub(pad * 2 + right_w + 2);
        let name = fmt::ellipsize(&entry.name, room);
        let about = about.join(" · ");
        let about_room = room.saturating_sub(fmt::visible_width(&name) + 3);
        write!(out, "\x1b[1;{}H{bold}{}{name}{reset}", pad + 1, ansi::fg(theme::get().fg))?;
        if !a.narrow && about_room > 8 {
            write!(out, "   {subtle}{}{reset}", fmt::ellipsize(&about, about_room))?;
        }
        if !count.is_empty() {
            write!(
                out,
                "\x1b[1;{}H{subtle}{count}{reset}",
                cols.saturating_sub(pad + right_w) + 1
            )?;
        }
        Ok(())
    }

    /// The bottom: a line of keys on a computer, a dock of buttons on a phone.
    fn footer(
        &mut self,
        out: &mut Vec<u8>,
        a: Area,
        geo: Geometry,
        detail: &str,
    ) -> io::Result<()> {
        let (subtle, reset) = (ansi::subtle(), ansi::RESET);
        let many = self.entries.len() > 1;
        let doc = self.doc.is_some();
        let notice = self.notice.as_ref().filter(|(_, at)| at.elapsed() < NOTICE);
        let detail = match notice {
            Some((text, _)) => format!("{}{text}{reset}", ansi::accent()),
            None => format!("{subtle}{detail}{reset}"),
        };
        let cols = geo.cols;
        if a.narrow {
            let info_row = geo.rows.saturating_sub(2).max(1);
            let w = fmt::visible_width(&detail) as u16;
            write!(out, "\x1b[{info_row};{}H{detail}", cols.saturating_sub(w) / 2 + 1)?;
            let mut dock: Vec<(&str, Act)> = Vec::new();
            if many {
                dock.push(("‹", Act::Prev));
            }
            if doc {
                dock.extend([("−", Act::Zoom(0.8)), ("+", Act::Zoom(1.25))]);
            }
            dock.extend([("↗", Act::Open), ("✕", Act::Close)]);
            if many {
                dock.push(("›", Act::Next));
            }
            // Off the last row, whose background some terminals paint into
            // the window padding.
            let row = geo.rows.saturating_sub(1).max(1);
            let slot = (cols / dock.len() as u16).max(1);
            for (i, (label, act)) in dock.into_iter().enumerate() {
                let from = i as u16 * slot + 1;
                let width = slot.clamp(3, 7);
                let at = from + slot.saturating_sub(width) / 2;
                let side = usize::from(width.saturating_sub(1) / 2);
                let after = usize::from(width).saturating_sub(side + 1);
                let hot = button::over(self.hover, row, from, from + slot);
                let look = if act == Act::Close { Look::Danger } else { Look::Plain };
                write!(
                    out,
                    "\x1b[{row};{at}H{}{}{label}{}{reset}",
                    button::style(look, hot),
                    " ".repeat(side),
                    " ".repeat(after)
                )?;
                self.buttons.push((row, from, from + slot, act));
            }
            return Ok(());
        }

        // A computer: a bar of buttons, like a photo app's, and the details
        // (which picture, which page) on the right.
        let row = geo.rows.saturating_sub(1).max(1);
        let mut items: Vec<(String, Act, Look, u16)> = Vec::new();
        if many {
            items.push((" ‹ Prev ".into(), Act::Prev, Look::Plain, 1));
            items.push((" Next › ".into(), Act::Next, Look::Plain, 3));
        }
        if let Some(doc) = &self.doc {
            let zoom = format!(" {:.0}% ", doc.zoom * 100.0);
            items.push((" − ".into(), Act::Zoom(0.8), Look::Quiet, 0));
            items.push((zoom, Act::ZoomReset, Look::Plain, 0));
            items.push((" + ".into(), Act::Zoom(1.25), Look::Quiet, 2));
            items.push((" Fit Width ".into(), Act::FitWidth, Look::Plain, 1));
            items.push((" Fit Page ".into(), Act::FitPage, Look::Plain, 3));
        } else if many {
            let (label, look) = if self.slideshow.is_some() {
                (" ‖ Stop Slideshow ", Look::On)
            } else {
                (" ▶ Slideshow ", Look::Plain)
            };
            items.push((label.into(), Act::Slideshow, look, 3));
        }
        items.push((" ↗ Open in App ".into(), Act::Open, Look::Plain, 1));
        items.push((" ✕ Close ".into(), Act::Close, Look::Plain, 0));
        let right_w = fmt::visible_width(&detail) as u16;
        let mut col = 3u16;
        for (label, act, look, gap) in items {
            let w = fmt::visible_width(&label) as u16;
            if col + w + right_w + 4 > cols {
                break;
            }
            let style = button::style(look, button::over(self.hover, row, col, col + w));
            write!(out, "\x1b[{row};{col}H{style}{label}{reset}")?;
            self.buttons.push((row, col, col + w, act));
            col += w + gap;
        }
        write!(out, "\x1b[{row};{}H{detail}", cols.saturating_sub(right_w + 2) + 1)?;
        Ok(())
    }

    /// Thumbnails of the pictures around this one under it, the current one
    /// underlined; a click shows that one.
    fn strip(&mut self, out: &mut Vec<u8>, a: Area, geo: Geometry) -> io::Result<()> {
        let mut placed = Vec::new();
        if self.has_strip(Area::new(geo)) && self.doc.is_none() {
            let n = self.entries.len();
            let count = usize::from((a.cols / PITCH).max(1)).min(n);
            let first = self.index.saturating_sub(count / 2).min(n - count);
            let left = a.left + (a.cols.saturating_sub(count as u16 * PITCH)) / 2 + 1;
            let top = a.top + a.rows + 1;
            let px = geo.px(THUMB.0, THUMB.1);
            let (accent, subtle, reset) = (ansi::accent(), ansi::subtle(), ansi::RESET);
            for slot in 0..count {
                let i = first + slot;
                let entry = &self.entries[i];
                let col = left + slot as u16 * PITCH;
                if !self.strip.contains_key(&entry.path) {
                    self.strip.insert(entry.path.clone(), Thumb::Pending);
                    let (tx, entry, medium) = (self.tx.clone(), entry.clone(), self.thumbs.medium);
                    std::thread::spawn(move || {
                        let thumbs = Thumbs { cache: crate::fs::Cache::open(), medium };
                        let pixels = thumbs.get(&entry, px);
                        let _ = tx.send(Done::Thumb(entry.path, pixels));
                    });
                }
                if matches!(self.strip.get(&entry.path), Some(Thumb::Ready(_))) {
                    let Some(Thumb::Ready(pixels)) = self.strip.remove(&entry.path) else {
                        unreachable!()
                    };
                    let id = self.id();
                    self.thumbs.upload(out, id, &pixels)?;
                    self.strip.insert(entry.path.clone(), Thumb::Sent(id));
                }
                match self.strip.get(&entry.path) {
                    Some(&Thumb::Sent(id)) => {
                        write!(out, "\x1b[{top};{col}H")?;
                        kitty::put(out, id, None, Some(THUMB))?;
                        placed.push(id);
                    }
                    _ => {
                        let mid = top + THUMB.1 / 2;
                        write!(out, "\x1b[{mid};{}H{subtle}·{reset}", col + THUMB.0 / 2)?;
                    }
                }
                // The current one underlined; every row of a thumbnail is a button.
                let mark = top + THUMB.1;
                if i == self.index {
                    let bar = "━".repeat(usize::from(THUMB.0));
                    write!(out, "\x1b[{mark};{col}H{accent}{bar}{reset}")?;
                }
                for row in top..=mark {
                    self.buttons.push((row, col, col + THUMB.0, Act::Show(i)));
                }
            }
        }
        for id in self.strip_placed.iter().filter(|id| !placed.contains(id)) {
            kitty::unplace(out, *id)?;
        }
        self.strip_placed = placed;
        Ok(())
    }

    /// The picture, fitted to the screen; returns what the footer says.
    fn picture(&mut self, out: &mut Vec<u8>, a: Area, geo: Geometry) -> io::Result<String> {
        let px = geo.px(a.cols, a.rows);
        let key = (self.entry().path.clone(), px);
        let near: Vec<usize> = if self.entries.len() > 1 {
            let n = self.entries.len();
            vec![self.index, (self.index + 1) % n, (self.index + n - 1) % n]
        } else {
            vec![self.index]
        };
        let wanted: Vec<Key> = near.iter().map(|&i| (self.entries[i].path.clone(), px)).collect();
        let gone: Vec<u32> = self
            .pictures
            .iter()
            .filter(|(k, _)| !wanted.contains(k))
            .filter_map(|(_, s)| if let Slot::Sent(id, ..) = s { Some(*id) } else { None })
            .collect();
        for id in gone {
            kitty::delete(out, id)?;
        }
        self.pictures.retain(|k, _| wanted.contains(k));
        // The one on screen and its neighbours, so turning is instant.
        for k in &wanted {
            if self.pictures.contains_key(k) {
                continue;
            }
            // A PNG the terminal can read itself needs no work from us at all.
            if let Some(size) = direct(&k.0, self.thumbs.medium) {
                self.pictures
                    .insert(k.clone(), Slot::Ready(Pixels::Cached(k.0.clone()), size, true));
                continue;
            }
            self.pictures.insert(k.clone(), Slot::Pending);
            let (tx, k) = (self.tx.clone(), k.clone());
            std::thread::spawn(move || {
                if let Some((png, size)) = crate::render::quick_preview(&k.0) {
                    let _ = tx.send(Done::Preview(k.clone(), png, size));
                }
                let png = crate::render::picture(&k.0, k.1.0, k.1.1).ok();
                let _ = tx.send(Done::Picture(k, png));
            });
        }

        // Everything rendered goes to the terminal now, so turning only moves it.
        for k in &wanted {
            if !matches!(self.pictures.get(k), Some(Slot::Ready(..))) {
                continue;
            }
            let Some(Slot::Ready(pixels, size, sharp)) = self.pictures.remove(k) else {
                unreachable!()
            };
            let id = self.id();
            self.thumbs.upload(out, id, &pixels)?;
            self.pictures.insert(k.clone(), Slot::Sent(id, size, sharp));
        }
        let mid = a.top + a.rows / 2;
        let current = self.pictures.get(&key);
        if let Some(old) =
            self.shown.take_if(|old| !matches!(current, Some(Slot::Sent(id, ..)) if id == old))
        {
            kitty::unplace(out, old)?;
        }
        match current {
            Some(&Slot::Sent(id, (w, h), sharp)) => {
                self.shown = Some(id);
                // Centred to the pixel; scaled down by the terminal only when
                // the file was sent as it is.
                let (cw, ch) = (u32::from(geo.cell_w).max(1), u32::from(geo.cell_h).max(1));
                // The quick preview is blown up to the size the photo will have.
                let fit = (px.0 as f32 / w as f32).min(px.1 as f32 / h as f32);
                let scale = if sharp { fit.min(1.0) } else { fit };
                let (dw, dh) =
                    ((w as f32 * scale).round() as u32, (h as f32 * scale).round() as u32);
                let (ox, oy) = ((px.0.saturating_sub(dw)) / 2, (px.1.saturating_sub(dh)) / 2);
                let cells = (scale != 1.0).then(|| {
                    (
                        ((dw as f32 / cw as f32).round() as u16).max(1),
                        ((dh as f32 / ch as f32).round() as u16).max(1),
                    )
                });
                write!(out, "\x1b[{};{}H", a.top + (oy / ch) as u16, a.left + (ox / cw) as u16)?;
                kitty::put_at(out, id, (ox % cw, oy % ch), cells)?;
            }
            Some(Slot::Failed) => {
                let text = "Can't draw this picture · o opens it in its app";
                centre(out, mid, a, &format!("{}{text}{}", ansi::subtle(), ansi::RESET))?;
            }
            _ => {
                let text = "Loading…";
                centre(out, mid, a, &format!("{}{text}{}", ansi::subtle(), ansi::RESET))?;
            }
        }
        for id in self.stale.drain(..) {
            kitty::delete(out, id)?;
        }
        Ok(match self.entries.len() {
            n if n > 1 && !a.narrow => format!("{} of {n}", self.index + 1),
            _ => String::new(),
        })
    }

    /// The pages in view, rendered or on their way; returns the footer text.
    fn pdf(&mut self, out: &mut Vec<u8>, a: Area, geo: Geometry) -> io::Result<String> {
        let Some(doc) = self.doc.as_mut() else { return Ok(String::new()) };
        let lay = doc.layout(a, geo);
        let width = lay.width;
        let (cell_w, cell_h) = (u32::from(geo.cell_w).max(1), u32::from(geo.cell_h).max(1));
        let scroll = doc.shown.round().max(0.0) as usize;
        let end = scroll + usize::from(a.rows);
        let page_cols = width.div_ceil(cell_w);
        let room = page_cols.saturating_sub(u32::from(a.cols));
        doc.pan = doc.pan.min(room);
        let reading = Doc::page_at(&lay, doc.shown, a);

        // Pages far from here give their pixels back.
        let far: Vec<usize> =
            doc.sent.keys().copied().filter(|&p| p.abs_diff(reading) > 4).collect();
        for p in far {
            if let Some((id, _)) = doc.sent.remove(&p) {
                kitty::delete(out, id)?;
            }
            doc.placed.remove(&p);
        }
        doc.pngs.retain(|&p, (w, _)| *w == width && p.abs_diff(reading) <= 8);

        let mut wanted = Vec::new();
        for i in 0..lay.tops.len() {
            let (top, rows) = (lay.tops[i], lay.rows[i]);
            if top + rows <= scroll || top >= end {
                if doc.placed.remove(&i)
                    && let Some(&(id, _)) = doc.sent.get(&i)
                {
                    kitty::unplace(out, id)?;
                }
                continue;
            }
            wanted.push(i);
            let first = top.max(scroll);
            let last = (top + rows).min(end);
            let row = a.top + (first - scroll) as u16;
            let fits = room == 0;
            let col =
                if fits { a.left + (u32::from(a.cols) - page_cols) as u16 / 2 } else { a.left };
            let shown_cols = page_cols.min(u32::from(a.cols)) as u16;

            // Send it if it is rendered at this width and not up yet.
            let up = doc.sent.get(&i).is_some_and(|&(_, w)| w == width);
            if !up && let Some((w, png)) = doc.pngs.get(&i).filter(|(w, _)| *w == width) {
                let png = Pixels::Fresh(png.clone());
                let w = *w;
                if let Some((old, _)) = doc.sent.remove(&i) {
                    kitty::delete(out, old)?;
                }
                self.next_id = self.next_id.wrapping_add(1).max(0x2000_0000);
                let id = self.next_id;
                self.thumbs.upload(out, id, &png)?;
                doc.sent.insert(i, (id, w));
            }
            // A sheet of paper under every page: it shows until the page lands,
            // and while the terminal is still decoding a fresh one.
            let paper = ansi::tint(theme::get().fg, 0.07);
            let blank = " ".repeat(usize::from(shown_cols));
            for r in first..last {
                let at = a.top + (r - scroll) as u16;
                write!(out, "\x1b[{at};{col}H{paper}{blank}{}", ansi::RESET)?;
            }
            match doc.sent.get(&i) {
                Some(&(id, w)) if w == width => {
                    let y = (first - top) as u32 * cell_h;
                    let h = ((last - first) as u32 * cell_h).min(lay.heights[i].saturating_sub(y));
                    let x = if fits { 0 } else { doc.pan * cell_w };
                    let w = (u32::from(shown_cols) * cell_w).min(width.saturating_sub(x));
                    write!(out, "\x1b[{row};{col}H")?;
                    kitty::put(out, id, Some((x, y, w, h)), None)?;
                    doc.placed.insert(i);
                }
                _ => {
                    // The page number on the paper, until the page lands.
                    if doc.placed.remove(&i)
                        && let Some(&(id, _)) = doc.sent.get(&i)
                    {
                        kitty::unplace(out, id)?;
                    }
                    let failed = doc.failed.contains(&(i, width));
                    let label = if failed {
                        format!("page {} couldn't be drawn", i + 1)
                    } else {
                        format!("page {}…", i + 1)
                    };
                    let mid = (top + rows / 2).clamp(first, last - 1);
                    let lw = label.chars().count() as u16;
                    write!(
                        out,
                        "\x1b[{};{}H{paper}{}{label}{}",
                        a.top + (mid - scroll) as u16,
                        col + shown_cols.saturating_sub(lw) / 2,
                        ansi::subtle(),
                        ansi::RESET
                    )?;
                }
            }
        }

        // Render what is on screen first, then the next pages and the one before.
        if let (Some(&first), Some(&last)) = (wanted.first(), wanted.last()) {
            wanted.extend([last + 1, last + 2, first.wrapping_sub(1)]);
        }
        for i in wanted {
            if doc.pending.len() >= WORKERS {
                break;
            }
            if i >= lay.tops.len()
                || doc.pngs.get(&i).is_some_and(|(w, _)| *w == width)
                || doc.sent.get(&i).is_some_and(|&(_, w)| w == width)
                || doc.pending.contains(&(i, width))
                || doc.failed.contains(&(i, width))
            {
                continue;
            }
            doc.pending.insert((i, width));
            let (tx, path) = (self.tx.clone(), doc.path.clone());
            std::thread::spawn(move || {
                let png = render_page(&path, i + 1, width);
                let _ = tx.send(Done::Page(path, i, width, png));
            });
        }

        let n = lay.tops.len();
        let fraction = if lay.total <= usize::from(a.rows) {
            1.0
        } else {
            doc.shown as f64 / doc.max_scroll(&lay, a).max(1.0) as f64
        };
        let zoom = (doc.zoom * 100.0).round();
        Ok(if a.narrow {
            format!("{} / {n}  ·  {zoom}%", reading + 1)
        } else {
            format!(
                "page {} of {n}  {}  {zoom}%",
                reading + 1,
                fmt::bar(fraction, 12).replace(' ', "─")
            )
        })
    }
}

/// A PNG the terminal can read from disk as it is, and its size.
fn direct(path: &Path, medium: Medium) -> Option<(u32, u32)> {
    use std::io::Read as _;
    if medium != Medium::File {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > 48 << 20 {
        return None;
    }
    let mut magic = [0; 8];
    file.read_exact(&mut magic).ok()?;
    (magic == *b"\x89PNG\r\n\x1a\n").then(|| image::image_dimensions(path).ok()).flatten()
}

fn centre(out: &mut Vec<u8>, row: u16, a: Area, text: &str) -> io::Result<()> {
    let w = fmt::visible_width(text) as u16;
    write!(out, "\x1b[{row};{}H{text}", a.left + a.cols.saturating_sub(w) / 2)
}

/// One page as a PNG `width` pixels wide: poppler when it is there, else
/// eyo's own renderer.
fn render_page(path: &Path, page: usize, width: u32) -> Option<Vec<u8>> {
    let Some(tool) = PDFTOPPM.as_ref() else {
        return crate::render::pdf::page(path, page, width);
    };
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stem = std::env::temp_dir().join(format!("eyo-page-{}-{n}", std::process::id()));
    let page = page.to_string();
    let ok = Command::new(tool)
        .args(["-f", &page, "-l", &page, "-singlefile", "-png", "-scale-to-x"])
        .arg(width.to_string())
        .args(["-scale-to-y", "-1"])
        .arg(path)
        .arg(&stem)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let file = stem.with_extension("png");
    let png = ok.then(|| std::fs::read(&file).ok()).flatten();
    let _ = std::fs::remove_file(&file);
    png
}

/// Every page's size in points, from `pdfinfo`; without it, a count of the
/// page objects, all letter size.
fn pages(path: &Path) -> Vec<(f32, f32)> {
    let listed = PDFINFO.as_ref().and_then(|tool| {
        let out = Command::new(tool)
            .args(["-f", "1", "-l", "100000"])
            .arg(path)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let pages = page_sizes(&String::from_utf8_lossy(&out.stdout));
        (!pages.is_empty()).then_some(pages)
    });
    listed.or_else(|| crate::render::pdf::sizes(path)).unwrap_or_else(|| {
        let bytes = std::fs::read(path).unwrap_or_default();
        let n = count_pages(&bytes).max(1);
        vec![(612.0, 792.0); n]
    })
}

/// `Page    3 size: 612 x 792 pts (letter)` and `Page    3 rot:  90` lines.
fn page_sizes(info: &str) -> Vec<(f32, f32)> {
    let mut sizes: Vec<(f32, f32)> = Vec::new();
    for line in info.lines() {
        let Some(rest) = line.strip_prefix("Page") else { continue };
        let rest = rest.trim_start();
        let Some((n, rest)) = rest.split_once(' ') else { continue };
        let Ok(n) = n.parse::<usize>() else { continue };
        let rest = rest.trim_start();
        if let Some(size) = rest.strip_prefix("size:") {
            let mut parts = size.split_whitespace();
            let w = parts.next().and_then(|w| w.parse().ok());
            let h = parts.nth(1).and_then(|h| h.parse().ok());
            if let (Some(w), Some(h)) = (w, h) {
                if sizes.len() < n {
                    sizes.resize(n, (w, h));
                }
                sizes[n - 1] = (w, h);
            }
        } else if let Some(rot) = rest.strip_prefix("rot:")
            && matches!(rot.trim().parse::<i32>(), Ok(90 | 270))
            && let Some(size) = sizes.get_mut(n - 1)
        {
            *size = (size.1, size.0);
        }
    }
    sizes
}

/// `/Type /Page` objects, not `/Type /Pages`.
fn count_pages(pdf: &[u8]) -> usize {
    let mut n = 0;
    for (i, w) in pdf.windows(5).enumerate() {
        if w != b"/Type" {
            continue;
        }
        let rest = &pdf[i + 5..];
        let rest = &rest[rest.iter().take_while(|b| b.is_ascii_whitespace()).count()..];
        if rest.starts_with(b"/Page") && !rest[5..].first().is_some_and(u8::is_ascii_alphanumeric) {
            n += 1;
        }
    }
    n
}

fn which(bin: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join(bin)).find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_page_sizes_and_turns() {
        let info = "Pages:          3\nPage    1 size: 612 x 792 pts (letter)\nPage    1 rot:  0\n\
                    Page    2 size: 595.28 x 841.89 pts (A4)\nPage    2 rot:  90\n\
                    Page    3 size: 612 x 792 pts (letter)\n";
        let sizes = page_sizes(info);
        assert_eq!(sizes.len(), 3);
        assert_eq!(sizes[0], (612.0, 792.0));
        assert_eq!(sizes[1], (841.89, 595.28), "a turned page is wide");
    }

    #[test]
    fn counts_pages_not_the_page_tree() {
        let pdf =
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] >> << /Type /Page >> <</Type/Page/Parent 2 0 R>>";
        assert_eq!(count_pages(pdf), 2);
    }

    #[test]
    fn phones_get_a_dock() {
        let phone = Area::new(Geometry { cols: 44, rows: 30, cell_w: 10, cell_h: 20 });
        assert!(phone.narrow);
        assert_eq!(phone.top + phone.rows, 28, "the dock sits on the two rows above a blank one");
        let desk = Area::new(Geometry { cols: 160, rows: 50, cell_w: 10, cell_h: 20 });
        assert!(!desk.narrow);
    }

    #[test]
    fn pages_stack_with_a_gap() {
        let mut doc = Doc::open(Path::new("/nonexistent.pdf"));
        doc.pages = vec![(100.0, 200.0); 3];
        let geo = Geometry { cols: 104, rows: 54, cell_w: 10, cell_h: 20 };
        let a = Area::new(geo);
        let lay = doc.layout(a, geo);
        assert_eq!(lay.width, 1000);
        assert_eq!(lay.rows, vec![100; 3]);
        assert_eq!(lay.tops, vec![0, 101, 202]);
        assert_eq!(Doc::page_at(&lay, 101.0, a), 1);
    }
}
