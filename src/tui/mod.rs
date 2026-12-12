mod clipboard;
mod dnd;
mod drag;
mod draw;
mod images;
mod keys;
mod line;
mod menu;
pub(crate) mod ops;
mod preview;
mod sidebar;
mod state;
mod tabs;

pub use ops::{clipboard, edit};

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use crossterm::event::{
    self, Event, KeyCode, KeyEventKind, MouseButton, MouseEvent, MouseEventKind,
};

use self::dnd::Dnd;
use self::images::Images;
use self::keys::{Action, CopyWhat, Edit, Key, Lookup, Place};
use self::line::Line;
use self::preview::Previews;
use self::state::{Clip, Pane, Prompt, State, Visual};
use self::tabs::Tabs;
use crate::fs::{Entry, Kind, SortKey, archive};
use crate::render::highlight;
use crate::term::input::{FollowTheme, Input, Reader};
use crate::term::{self, Geometry, Resume, Screen};
use crate::ui::fmt;
use crate::view::Ctx;

pub struct Ui {
    geo: Geometry,
    images: Images,
    previews: Previews,
    summaries: preview::Summaries,
    per_row: usize,
    layout: Hit,
    crumbs: Vec<(u16, u16, PathBuf)>,
    tabs: Vec<(u16, u16)>,
    opening: Option<Opening>,
    dnd: Dnd,
    /// The selected item a press landed on: released there, it opens.
    pressed: Option<usize>,
    /// The item under the last left press: what a drag gesture carries.
    grabbed: Option<usize>,
    /// Toolbar and action-bar buttons from the last frame: (row, from, to, what).
    buttons: Vec<(u16, u16, u16, Tap)>,
    /// The row the tab bar is on.
    tab_row: u16,
    /// Select mode: a tap marks instead of opening, as on a phone.
    selecting: bool,
    /// The parent folder's listing for the Columns view.
    parent: Option<(PathBuf, bool, Vec<Entry>)>,
    /// How pictures reach the terminal, for the full-screen viewer.
    medium: crate::view::Medium,
    /// Where the pointer is (0-based row, col): buttons under it light up.
    hover: Option<(u16, u16)>,
    /// The keys of a chord typed so far (`g`, `,`); a popup lists what can follow.
    pending: Vec<Key>,
    help: Option<Help>,
    /// The spot card (Tab): everything about the file under the cursor.
    spot: bool,
    /// How far `J` and `K` scrolled the preview, and of which file.
    peek: (PathBuf, usize),
    /// The frecent-folder log for `z`, read when its prompt opens.
    jumps: Option<String>,
    /// Shell commands and searches running in the background report here.
    done_tx: Sender<Done>,
    done_rx: Receiver<Done>,
    /// Popups drawn this frame (row, col, rows, cols), 1-based: thumbnails
    /// under them are held back, since pictures sit above text.
    cover: Vec<(u16, u16, u16, u16)>,
    /// Whether the sidebar is wanted (it also needs a wide window), and what it lists.
    sidebar: bool,
    places: Option<Vec<sidebar::Section>>,
    /// The right-click menu, while it is open.
    menu: Option<menu::Menu>,
    /// Files being dragged inside the window, and select mode's sweep from this entry.
    drag: Option<drag::Drag>,
    sweep: Option<usize>,
    /// Where the left button went down, to tell a drag from a click.
    press_at: Option<(u16, u16)>,
    /// The entry under the pointer: it lights up.
    hovered: Option<usize>,
}

/// The help screen: every key, filterable.
#[derive(Default)]
pub struct Help {
    scroll: usize,
    query: Line,
    typing: bool,
}

/// Background work finished.
enum Done {
    Ran { dir: PathBuf, message: String },
    Found { dir: PathBuf, label: String, entries: Vec<Entry> },
}

impl Ui {
    fn new(geo: Geometry, medium: crate::view::Medium) -> Self {
        let (done_tx, done_rx) = channel();
        Ui {
            geo,
            images: Images::new(),
            previews: Previews::new(),
            summaries: preview::Summaries::new(),
            opening: None,
            per_row: 1,
            layout: Hit::None,
            crumbs: Vec::new(),
            tabs: Vec::new(),
            dnd: Dnd::default(),
            pressed: None,
            grabbed: None,
            buttons: Vec::new(),
            tab_row: 1,
            selecting: false,
            parent: None,
            medium,
            hover: None,
            pending: Vec::new(),
            help: None,
            spot: false,
            peek: (PathBuf::new(), 0),
            jumps: None,
            done_tx,
            done_rx,
            cover: Vec::new(),
            sidebar: true,
            places: None,
            menu: None,
            drag: None,
            sweep: None,
            press_at: None,
            hovered: None,
        }
    }

    /// Take what background work finished; true when the screen changed.
    fn finished(&mut self, state: &mut State, screen: &mut Screen) -> io::Result<bool> {
        let mut any = false;
        while let Ok(done) = self.done_rx.try_recv() {
            any = true;
            match done {
                Done::Ran { dir, message } => {
                    state.message = Some(message);
                    if state.dir == dir {
                        refresh(state, self, screen)?;
                    }
                }
                Done::Found { dir, label, entries } if state.dir == dir => {
                    state.message = Some(if entries.is_empty() {
                        format!("Nothing found for “{label}”")
                    } else {
                        format!("Found {} · Esc or h to go back", fmt::count(entries.len(), "item"))
                    });
                    if !entries.is_empty() {
                        state.found(label, entries);
                    }
                }
                Done::Found { .. } => {}
            }
        }
        Ok(any)
    }
}

/// What a toolbar or action-bar button does.
#[derive(Debug, Clone, PartialEq)]
pub enum Tap {
    Back,
    Forward,
    View(Pane),
    Sort(SortKey),
    Select,
    Done,
    Go(PathBuf),
    Act(Action),
    /// Yes or No to the prompt on the status row.
    Answer(bool),
    /// A row of the right-click menu.
    Menu(usize),
}

impl Ui {
    /// Turn drag and drop and bracketed paste on (or off, before handing the
    /// terminal to the reader, an editor, or the shell).
    fn interact(&mut self, screen: &mut Screen, on: bool) -> io::Result<()> {
        if on {
            self.dnd.start();
            screen.out.write_all(b"\x1b[?2004h")?;
        } else {
            self.dnd.stop();
            screen.out.write_all(b"\x1b[?2004l")?;
        }
        screen.out.write_all(&self.dnd.take_output())?;
        screen.out.flush()
    }

    /// Send what drag and drop has queued and bring its news to the screen;
    /// true when the screen should be redrawn.
    fn flush_dnd(&mut self, state: &mut State, screen: &mut Screen) -> io::Result<bool> {
        self.dnd.pump();
        let out = self.dnd.take_output();
        if !out.is_empty() {
            screen.out.write_all(&out)?;
            screen.out.flush()?;
        }
        let mut redraw = std::mem::take(&mut self.dnd.redraw);
        if self.dnd.message != state.message && self.dnd.message.is_some() {
            state.message = self.dnd.message.clone();
            redraw = true;
        }
        if std::mem::take(&mut self.dnd.changed) {
            refresh(state, self, screen)?;
            redraw = true;
        }
        Ok(redraw)
    }
}

/// A drag-and-drop message from the terminal.
fn dragged(cmd: term::input::Dnd, state: &mut State, ui: &mut Ui) {
    let (row, col) =
        (u16::try_from(cmd.y).unwrap_or(u16::MAX), u16::try_from(cmd.x).unwrap_or(u16::MAX));
    // A drag gesture is reported where the pointer is once it has moved far
    // enough; what it carries is the item the press landed on.
    let index = if cmd.t == b'o' {
        ui.pressed = None;
        // The terminal carries this drag itself, out of the window too.
        (ui.drag, ui.sweep) = (None, None);
        ui.grabbed.take()
    } else {
        ui.entry_at(row, col, state.scroll, state.len())
    };
    let at = index.and_then(|i| state.entries().nth(i)).map(|e| (e.path.clone(), e.is_dir()));
    let hovering = ui.dnd.hover.is_some();
    let here = dnd::Here { at, marked: &state.marked, dir: &state.dir };
    ui.dnd.handle(cmd, &here);
    if hovering && ui.dnd.hover.is_none() && ui.dnd.message.is_none() {
        state.message = None;
    }
}

/// Pasted text goes into the prompt being typed; otherwise it is files
/// dropped on a terminal without the protocol, which arrive as pasted paths.
fn pasted(text: &str, state: &mut State) {
    let line: String =
        text.lines().next().unwrap_or("").chars().filter(|c| !c.is_control()).collect();
    if let Some(mut prompt) = state.prompt.take() {
        if let Some(text) = prompt.line_mut() {
            text.insert_str(&line);
            live(&prompt, state);
            state.prompt = Some(prompt);
            return;
        }
        state.prompt = Some(prompt);
    }
    let paths: Vec<PathBuf> = dnd::pasted_paths(text).into_iter().filter(|p| p.exists()).collect();
    if !paths.is_empty() {
        state.prompt = Some(Prompt::Drop(paths));
    }
}

/// An archive being unpacked in the background, so a big one never freezes
/// the screen. It is entered when done, unless the user moved on.
struct Opening {
    archive: PathBuf,
    from: PathBuf,
    done: std::sync::mpsc::Receiver<io::Result<PathBuf>>,
}

impl Ui {
    /// Enter the archive once it is unpacked; true when the screen changed.
    fn opened(&mut self, state: &mut State) -> bool {
        let Some(opening) = &self.opening else { return false };
        let result = match opening.done.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(_) => Err(io::Error::other("unpacking stopped")),
        };
        let Opening { archive, from, .. } = self.opening.take().expect("checked above");
        if state.dir != from {
            state.message = None;
            return true;
        }
        state.message = match result.and_then(|root| state.entered(archive, root)) {
            Ok(()) => None,
            Err(e) => Some(e.to_string()),
        };
        true
    }
}

/// Where the last frame put things, for mouse hit-testing (0-based cells).
#[derive(Debug, Clone, Copy, Default)]
pub enum Hit {
    #[default]
    None,
    List {
        left: u16,
        width: u16,
        top: u16,
        height: u16,
    },
    /// Gallery's filmstrip: `count` thumbnails from entry `first`.
    Strip {
        top: u16,
        left: u16,
        tile: u16,
        pitch: u16,
        rows: u16,
        first: usize,
        count: usize,
    },
    Grid {
        top: u16,
        left: u16,
        tile: u16,
        pitch: u16,
        tile_h: u16,
        label_h: u16,
        per_row: usize,
    },
}

impl Ui {
    fn summary(&mut self, entry: &Entry, hidden: bool) -> String {
        self.summaries.get(entry, hidden)
    }

    fn crumb_at(&self, row: u16, col: u16) -> Option<PathBuf> {
        (row == draw::BAR - 1)
            .then(|| self.crumbs.iter().find(|(from, to, _)| (*from..*to).contains(&col)))
            .flatten()
            .map(|(.., path)| path.clone())
    }

    /// Note where the pointer is; true when that changes which button or
    /// crumb it is over, so the highlight has to move.
    fn point(&mut self, row: u16, col: u16) -> bool {
        let before = self.hot();
        self.hover = Some((row, col));
        before != self.hot()
    }

    fn hot(&self) -> Option<(u16, u16, u16)> {
        let (row, col) = self.hover?;
        let button =
            self.buttons.iter().find(|(r, from, to, _)| *r == row && (*from..*to).contains(&col));
        let crumb = (row == draw::BAR - 1)
            .then(|| self.crumbs.iter().find(|(from, to, _)| (*from..*to).contains(&col)))
            .flatten();
        button.map(|&(r, f, t, _)| (r, f, t)).or(crumb.map(|&(f, t, _)| (draw::BAR - 1, f, t)))
    }

    fn button_at(&self, row: u16, col: u16) -> Option<Tap> {
        let hit =
            self.buttons.iter().find(|(r, from, to, _)| *r == row && (*from..*to).contains(&col));
        hit.map(|(.., tap)| tap.clone())
    }

    fn tab_at(&self, row: u16, col: u16) -> Option<usize> {
        (row == self.tab_row)
            .then(|| self.tabs.iter().position(|(from, to)| (*from..*to).contains(&col)))?
    }

    fn entry_at(&self, row: u16, col: u16, scroll: usize, len: usize) -> Option<usize> {
        let index = match self.layout {
            Hit::List { left, width, top, height } => ((left..left + width).contains(&col)
                && (top..top + height).contains(&row))
            .then(|| scroll + usize::from(row - top)),
            Hit::Strip { top, left, tile, pitch, rows, first, count } => {
                let (y, x) = (row.checked_sub(top)?, col.checked_sub(left)?);
                let slot = usize::from(x / pitch);
                (y < rows && x % pitch < tile && slot < count).then_some(first + slot)
            }
            Hit::Grid { top, left, tile, pitch, tile_h, label_h, per_row } => {
                let (y, x) = (row.checked_sub(top)?, col.checked_sub(left)?);
                let slot = usize::from(x / pitch);
                (x % pitch < tile && y % tile_h < label_h && slot < per_row)
                    .then(|| (scroll + usize::from(y / tile_h)) * per_row + slot)
            }
            Hit::None => None,
        }?;
        (index < len).then_some(index)
    }
}

pub fn run(
    start: &Path,
    ctx: &Ctx,
    cwd_file: Option<&Path>,
    mut resume: Option<Resume>,
) -> io::Result<()> {
    highlight::warm_up();
    let mut tabs = Tabs::new(State::open(start, ctx.all)?);
    let mut screen = Screen::enter()?;
    let mut ui = Ui::new(Geometry::detect(), ctx.thumbs.medium);
    let mut follow = FollowTheme::default();
    let mut input = Reader::new();
    ui.interact(&mut screen, true)?;

    let cd = rayon::in_place_scope(|scope| -> io::Result<bool> {
        let mut frame = Vec::with_capacity(64 << 10);
        loop {
            frame.clear();
            draw::frame(&mut frame, &mut tabs, &mut ui, ctx, scope)?;
            if let Some(resume) = &mut resume {
                let (argv, cwd) = resume_command(tabs.current());
                resume.report(&mut frame, argv, &cwd)?;
            }
            screen.out.write_all(&frame)?;
            screen.out.flush()?;

            loop {
                // Bytes of our own to send keep the loop turning.
                let wait =
                    if ui.dnd.sending() { Duration::ZERO } else { Duration::from_millis(16) };
                if input.poll(wait)? {
                    // Take every event already waiting before drawing again:
                    // a held key moves the cursor at full speed, and frames
                    // never queue up behind it.
                    let started = std::time::Instant::now();
                    let mut redraw = false;
                    loop {
                        let event = input.read()?;
                        // Drag-and-drop data streams in without redrawing, and a
                        // moving pointer only redraws when it crosses a button.
                        redraw |= !matches!(
                            event,
                            Input::Dnd(_)
                                | Input::Event(Event::Mouse(MouseEvent {
                                    kind: MouseEventKind::Moved,
                                    ..
                                }))
                        );
                        if follow.handle(&event, &mut screen.out)? {
                            ui.images.reset(&mut screen.out)?;
                            ui.previews.invalidate();
                            ui.summaries.clear();
                        }
                        let quit = match event {
                            Input::Event(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                                handle(key, &mut tabs, &mut ui, &mut screen)?
                            }
                            Input::Event(Event::Mouse(m)) => {
                                redraw |= ui.point(m.row, m.column);
                                let here = tabs.current();
                                let hovered = ui.entry_at(m.row, m.column, here.scroll, here.len());
                                redraw |= std::mem::replace(&mut ui.hovered, hovered) != hovered;
                                mouse(m, &mut tabs, &mut ui, &mut screen)?
                            }
                            Input::Event(Event::Resize(..)) => {
                                // A window drag sends a burst of resizes: redraw
                                // once it settles, keeping whatever else came.
                                input.settle_resize(Duration::from_millis(40))?;
                                ui.images.hide(&mut screen.out)?;
                                ui.geo = Geometry::detect();
                                ui.previews.invalidate();
                                None
                            }
                            Input::Dnd(cmd) => {
                                dragged(cmd, tabs.current(), &mut ui);
                                None
                            }
                            Input::Paste(text) => {
                                pasted(&text, tabs.current());
                                None
                            }
                            Input::Event(_) => None,
                            Input::Theme(_) | Input::Colors(_) => None,
                        };
                        if let Some(cd) = quit {
                            return Ok(cd);
                        }
                        if started.elapsed() > Duration::from_millis(12)
                            || !input.poll(Duration::ZERO)?
                        {
                            break;
                        }
                    }
                    redraw |= ui.flush_dnd(tabs.current(), &mut screen)?;
                    if redraw {
                        break;
                    }
                    continue;
                }
                let images = ui.images.collect();
                let opened = ui.opened(tabs.current());
                let moved = ui.flush_dnd(tabs.current(), &mut screen)?;
                let done = ui.finished(tabs.current(), &mut screen)?;
                if ui.previews.collect() | ui.summaries.collect() | images | opened | moved | done {
                    break;
                }
            }
        }
    })?;

    ui.interact(&mut screen, false)?;
    if let Some(resume) = &mut resume {
        resume.clear(&mut screen.out)?;
    }
    drop(screen);
    if cd && let Some(file) = cwd_file {
        std::fs::write(file, tabs.current().dir.as_os_str().as_encoded_bytes())?;
    }
    Ok(())
}

/// `eyo open` reopened where we are now, for a terminal that restarts (OSC 7577).
fn resume_command(state: &State) -> (Vec<String>, PathBuf) {
    let dir = match state.inside() {
        Some((archive, _)) => archive.parent().unwrap_or(&state.dir),
        None => &state.dir,
    };
    let mut argv = vec![term::program(), "open".into()];
    if state.hidden {
        argv.push("-a".into());
    }
    argv.push(dir.to_string_lossy().into_owned());
    (argv, dir.to_path_buf())
}

/// Tap-friendly: a click selects, a click on the selection opens it (so a
/// double-click works, and so does a phone's single tap). A middle click opens
/// a folder in a new tab or closes a tab.
fn mouse(
    m: MouseEvent,
    tabs: &mut Tabs,
    ui: &mut Ui,
    screen: &mut Screen,
) -> io::Result<Option<bool>> {
    let (row, col) = (m.row, m.column);
    // An open menu takes the next click: on a row it runs it, anywhere else it closes.
    if ui.menu.is_some() {
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => match ui.button_at(row, col) {
                Some(tap @ Tap::Menu(_)) => return tapped(tap, tabs.current(), ui, screen),
                _ => ui.menu = None,
            },
            MouseEventKind::Down(_) | MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                ui.menu = None;
            }
            _ => {}
        }
        return Ok(None);
    }
    if let Some(help) = &mut ui.help {
        match m.kind {
            MouseEventKind::ScrollDown => help.scroll += 3,
            MouseEventKind::ScrollUp => help.scroll = help.scroll.saturating_sub(3),
            _ => {}
        }
        return Ok(None);
    }
    if m.kind == MouseEventKind::Down(MouseButton::Left)
        && let Some(tap) = ui.button_at(row, col)
    {
        tabs.current().message = None;
        return tapped(tap, tabs.current(), ui, screen);
    }
    if let Some(i) = ui.tab_at(row, col) {
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => tabs.select(i),
            MouseEventKind::Down(MouseButton::Middle) => drop(tabs.close(i)),
            _ => {}
        }
        return Ok(None);
    }
    let state = tabs.current();
    let hit = ui.entry_at(row, col, state.scroll, state.len());
    let step = match state.pane {
        Pane::Icons => ui.per_row as isize,
        Pane::Gallery => 1,
        Pane::List | Pane::Columns => 3,
    };
    match (m.kind, hit) {
        (MouseEventKind::ScrollDown, _) => state.step(step),
        (MouseEventKind::ScrollUp, _) => state.step(-step),
        (MouseEventKind::Down(MouseButton::Left), None) => {
            if let Some(target) = ui.crumb_at(row, col) {
                state.cd(target)?;
            }
        }
        // Shift-click takes in everything from the cursor; Ctrl-click adds
        // or drops one, as on a desktop.
        (MouseEventKind::Down(MouseButton::Left), Some(i))
            if m.modifiers.contains(event::KeyModifiers::SHIFT) =>
        {
            let from = state.cursor;
            drag::sweep(state, from, i);
        }
        (MouseEventKind::Down(MouseButton::Left), Some(i))
            if m.modifiers.contains(event::KeyModifiers::CONTROL) =>
        {
            state.cursor = i;
            state.toggle_mark();
        }
        // In select mode a tap marks, as in a phone's Files app, and a drag
        // sweeps over a range.
        (MouseEventKind::Down(MouseButton::Left), Some(i)) if ui.selecting => {
            state.cursor = i;
            state.toggle_mark();
            ui.sweep = Some(i);
        }
        // Open on release, so pressing and moving drags the item instead.
        (MouseEventKind::Down(MouseButton::Left), Some(i)) => {
            ui.pressed = (i == state.cursor).then_some(i);
            ui.grabbed = Some(i);
            ui.press_at = Some((row, col));
            state.cursor = i;
        }
        (MouseEventKind::Drag(MouseButton::Left), hit) => {
            ui.pressed = None;
            if let (Some(anchor), Some(to)) = (ui.sweep, hit) {
                drag::sweep(state, anchor, to);
            } else if let Some(drag) = &mut ui.drag {
                let mut drag = std::mem::take(drag);
                drag::follow(&mut drag, ui, state, &m);
                ui.drag = Some(drag);
            } else if let Some(g) = ui.grabbed
                && ui.press_at.is_some_and(|at| at != (row, col))
            {
                ui.drag = drag::start(state, g, &m);
                if let Some(mut drag) = ui.drag.take() {
                    drag::follow(&mut drag, ui, state, &m);
                    ui.drag = Some(drag);
                }
            }
        }
        (MouseEventKind::Drag(_) | MouseEventKind::Moved, _) => {
            ui.pressed = None;
            return Ok(None);
        }
        (MouseEventKind::Up(MouseButton::Left), _) if ui.drag.is_some() || ui.sweep.is_some() => {
            ui.sweep = None;
            (ui.pressed, ui.grabbed, ui.press_at) = (None, None, None);
            if let Some(result) = ui.drag.take().and_then(drag::finish) {
                report(state, result);
                refresh(state, ui, screen)?;
            }
            return Ok(None);
        }
        (MouseEventKind::Up(MouseButton::Left), Some(i)) if ui.pressed.take() == Some(i) => {
            ui.press_at = None;
            activate(state, ui, screen)?;
        }
        (MouseEventKind::Up(_), _) => {
            (ui.pressed, ui.press_at) = (None, None);
            return Ok(None);
        }
        (MouseEventKind::Down(MouseButton::Middle), Some(i)) => {
            state.cursor = i;
            if let Some(dir) = state.current().filter(|e| e.is_dir()).map(|e| e.path.clone()) {
                tabs.open(dir)?;
            }
        }
        (MouseEventKind::Down(MouseButton::Middle), None) => {
            if let Some(target) = ui.crumb_at(row, col) {
                tabs.open(target)?;
            }
        }
        // A right click opens the menu for what it landed on, or for the folder.
        (MouseEventKind::Down(MouseButton::Right), Some(i)) => {
            state.cursor = i;
            // Like Finder: on the selection the menu acts on all of it,
            // elsewhere just on what was clicked.
            let on_selection = state.current().is_some_and(|e| state.marked.contains(&e.path));
            if !on_selection {
                state.marked.clear();
            }
            ui.menu = menu::Menu::for_entry(state, (row + 2, col + 2));
        }
        (MouseEventKind::Down(MouseButton::Right), None) => {
            ui.menu = Some(menu::Menu::for_folder(state.hidden, (row + 2, col + 2)));
        }
        _ => return Ok(None),
    }
    tabs.current().message = None;
    Ok(None)
}

/// A toolbar or action-bar button.
fn tapped(
    tap: Tap,
    state: &mut State,
    ui: &mut Ui,
    screen: &mut Screen,
) -> io::Result<Option<bool>> {
    match tap {
        Tap::Back => state.go_back()?,
        Tap::Forward => state.go_forward()?,
        Tap::View(pane) => {
            state.message = (state.pane != pane).then(|| format!("{} view", pane.name()));
            state.pane = pane;
            state.scroll = 0;
        }
        Tap::Sort(key) => {
            if state.order.key == key {
                state.order.reverse = !state.order.reverse;
            } else {
                state.order.key = key;
                // Each key's natural order is Finder's: newest and biggest first.
                state.order.reverse = false;
            }
            state.arrange();
        }
        Tap::Select => {
            ui.selecting = !ui.selecting;
            if !ui.selecting {
                state.marked.clear();
            }
        }
        Tap::Done => {
            ui.selecting = false;
            state.marked.clear();
        }
        Tap::Go(dir) => state.cd(dir)?,
        Tap::Act(action) => return act(action, state, ui, screen),
        Tap::Menu(i) => {
            if let Some(action) = ui.menu.take().and_then(|m| m.action(i)) {
                return act(action, state, ui, screen);
            }
        }
        Tap::Answer(yes) => {
            if let Some(prompt) = state.prompt.take() {
                let code = if yes { event::KeyCode::Char('y') } else { event::KeyCode::Esc };
                let key = event::KeyEvent::new(code, event::KeyModifiers::NONE);
                prompted(prompt, key, state, ui, screen)?;
            }
        }
    }
    Ok(None)
}

/// Enter a folder or archive, edit text, or open anything else.
fn activate(state: &mut State, ui: &mut Ui, screen: &mut Screen) -> io::Result<()> {
    let Some(entry) = state.current().cloned() else { return Ok(()) };
    let result = if entry.is_dir() {
        state.cd(entry.path)
    } else if archive::is_archive(&entry.path) {
        state.message = Some(format!("Opening {}…", entry.name));
        let (tx, done) = std::sync::mpsc::channel();
        let path = entry.path.clone();
        std::thread::spawn(move || drop(tx.send(archive::unpacked(&path))));
        ui.opening = Some(Opening { archive: entry.path, from: state.dir.clone(), done });
        Ok(())
    } else if matches!(entry.kind(), Kind::Code | Kind::Prose | Kind::Empty) {
        ui.interact(screen, false)?;
        crate::viewer::run(screen, std::slice::from_ref(&entry))?;
        ui.interact(screen, true)?;
        return refresh(state, ui, screen);
    } else if crate::media::shows(&entry, ui.medium) {
        // Pictures and PDFs open full screen right here; ←/→ walks the others.
        let all: Vec<Entry> =
            state.entries().filter(|e| crate::media::shows(e, ui.medium)).cloned().collect();
        let start = all.iter().position(|e| e.path == entry.path).unwrap_or(0);
        ui.interact(screen, false)?;
        ui.images.hide(&mut screen.out)?;
        crate::media::run(screen, &all, start, ui.medium)?;
        ui.interact(screen, true)?;
        return refresh(state, ui, screen);
    } else if entry.kind() == Kind::Video && crate::video::plays(ui.medium) {
        ui.interact(screen, false)?;
        ui.images.hide(&mut screen.out)?;
        let played = crate::video::run(screen, &entry.path, ui.medium);
        ui.interact(screen, true)?;
        if let Err(e) = played {
            state.message = Some(format!("{}: {e}", entry.name));
        }
        return refresh(state, ui, screen);
    } else {
        ops::open(&entry.path).map(|()| state.message = Some(format!("Opened {}", entry.name)))
    };
    if let Err(e) = result {
        state.message = Some(e.to_string());
    }
    Ok(())
}

/// Returns `Some(cd)` to quit.
fn handle(
    key: event::KeyEvent,
    tabs: &mut Tabs,
    ui: &mut Ui,
    screen: &mut Screen,
) -> io::Result<Option<bool>> {
    let state = tabs.current();
    state.message = None;
    if let Some(menu) = &mut ui.menu {
        match keys::key(key).0 {
            KeyCode::Up | KeyCode::Char('k') => menu.step(-1),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => menu.step(1),
            KeyCode::Enter | KeyCode::Char('l') => {
                if let Some(i) = menu.pick {
                    return tapped(Tap::Menu(i), state, ui, screen);
                }
            }
            _ => ui.menu = None,
        }
        return Ok(None);
    }
    if let Some(prompt) = state.prompt.take() {
        prompted(prompt, key, state, ui, screen)?;
        return Ok(None);
    }
    if ui.help.is_some() {
        help_key(key, ui);
        return Ok(None);
    }
    let pressed = keys::key(key);
    if ui.spot && ui.pending.is_empty() && matches!(pressed.0, KeyCode::Esc | KeyCode::Char('q')) {
        ui.spot = false;
        return Ok(None);
    }
    ui.pending.push(pressed);
    let action = match keys::lookup(&ui.pending) {
        Lookup::More => return Ok(None),
        Lookup::Run(action) => action,
        Lookup::Nothing => {
            ui.pending.clear();
            return Ok(None);
        }
    };
    ui.pending.clear();

    // Visual mode lasts while the cursor moves; anything else takes the range
    // as the selection first, so `y`, `d` and friends act on it.
    let sideways = matches!(state.pane, Pane::Icons | Pane::Gallery)
        && matches!(action, Action::Left | Action::Right);
    if state.visual.is_some() && !action.moves() && !sideways {
        state.commit_visual();
        if matches!(action, Action::Visual { .. } | Action::Escape) {
            return Ok(None);
        }
    }
    match action {
        Action::NewTab => {
            let dir = state
                .current()
                .filter(|e| e.is_dir())
                .map_or(state.dir.clone(), |e| e.path.clone());
            tabs.open(dir)?;
        }
        Action::CloseTab => {
            if !tabs.close(tabs.active()) {
                return Ok(Some(true));
            }
        }
        Action::NextTab => tabs.cycle(1),
        Action::PrevTab => tabs.cycle(-1),
        Action::GoTab(i) => tabs.select(i),
        Action::SwapTab(by) => tabs.swap(by),
        _ => return act(action, tabs.current(), ui, screen),
    }
    Ok(None)
}

fn help_key(key: event::KeyEvent, ui: &mut Ui) {
    let Some(help) = &mut ui.help else { return };
    if help.typing {
        match keys::edit(key) {
            Some(Edit::Submit) => help.typing = false,
            Some(Edit::Cancel) => {
                help.typing = false;
                help.query = Line::default();
            }
            Some(edit) => {
                help.query.apply(edit);
                help.scroll = 0;
            }
            None => {}
        }
        return;
    }
    let Key(code, mods) = keys::key(key);
    let ctrl = mods.contains(event::KeyModifiers::CONTROL);
    match code {
        KeyCode::Char('d') if ctrl => help.scroll += 10,
        KeyCode::Char('u') if ctrl => help.scroll = help.scroll.saturating_sub(10),
        KeyCode::Char('j') | KeyCode::Down => help.scroll += 1,
        KeyCode::Char('k') | KeyCode::Up => help.scroll = help.scroll.saturating_sub(1),
        KeyCode::PageDown => help.scroll += 20,
        KeyCode::PageUp => help.scroll = help.scroll.saturating_sub(20),
        KeyCode::Char('g') | KeyCode::Home => help.scroll = 0,
        // Clamped to the last page when drawn.
        KeyCode::Char('G') | KeyCode::End => help.scroll = usize::MAX / 2,
        KeyCode::Char('/' | 'f') => help.typing = true,
        KeyCode::Esc if !help.query.text.is_empty() => help.query = Line::default(),
        KeyCode::Esc | KeyCode::Char('q' | '~') | KeyCode::F(1) => ui.help = None,
        _ => {}
    }
}

fn act(
    action: Action,
    state: &mut State,
    ui: &mut Ui,
    screen: &mut Screen,
) -> io::Result<Option<bool>> {
    let page = isize::try_from(ui.geo.rows.saturating_sub(3)).unwrap_or(1).max(1);
    let row = ui.per_row as isize;
    let grid = state.pane == Pane::Icons;
    let strip = state.pane == Pane::Gallery;

    match action {
        Action::Quit { cd } => return Ok(Some(cd)),
        Action::Down => state.step(if grid { row } else { 1 }),
        Action::Up => state.step(if grid { -row } else { -1 }),
        Action::Right if grid || strip => state.step(1),
        Action::Left if grid || strip => state.step(-1),
        Action::Back => state.go_back()?,
        Action::Forward => state.go_forward()?,
        Action::PageDown => state.step(page / 2),
        Action::PageUp => state.step(-page / 2),
        Action::FullDown => state.step(page),
        Action::FullUp => state.step(-page),
        Action::Top => state.cursor = 0,
        Action::Bottom => state.cursor = state.len().saturating_sub(1),
        Action::PeekDown | Action::PeekUp => {
            if let Some(path) = state.current().map(|e| e.path.clone()) {
                let at = if ui.peek.0 == path { ui.peek.1 } else { 0 };
                let at = if action == Action::PeekDown { at + 5 } else { at.saturating_sub(5) };
                ui.peek = (path, at);
            }
        }
        Action::Parent | Action::Left => state.up()?,
        Action::Enter | Action::Right => activate(state, ui, screen)?,
        Action::Edit => {
            if let Some(path) = state.current().filter(|e| !e.is_dir()).map(|e| e.path.clone()) {
                ui.interact(screen, false)?;
                screen.suspend(|| ops::edit(&path, None))?;
                ui.interact(screen, true)?;
                refresh(state, ui, screen)?;
            }
        }
        Action::Extract => {
            if let Some(entry) = state.current().filter(|e| archive::is_archive(&e.path)) {
                let result = archive::unpack(&entry.path, &state.dir);
                refresh(state, ui, screen)?;
                let name = result
                    .as_ref()
                    .ok()
                    .and_then(|s| s.path.file_name())
                    .map(|n| n.to_string_lossy().into_owned());
                if let Some(name) = &name {
                    state.focus(name);
                }
                report(
                    state,
                    result.map(|s| {
                        format!(
                            "Extracted {} to {}",
                            fmt::count(s.files, "file"),
                            name.unwrap_or_default()
                        )
                    }),
                );
            }
        }
        Action::Open => {
            if let Some(entry) = state.current() {
                let name = entry.name.clone();
                report(state, ops::open(&entry.path.clone()).map(|()| format!("Opened {name}")));
            }
        }
        Action::OpenWith if state.current().is_some() => {
            state.prompt = Some(Prompt::OpenWith(Line::default()));
        }
        Action::Sidebar => {
            ui.sidebar = !ui.sidebar;
            if ui.sidebar && !sidebar::shown(ui) {
                state.message = Some("The sidebar needs a wider window".into());
            }
        }
        Action::Hidden => {
            state.hidden = !state.hidden;
            state.arrange();
            ui.summaries.clear();
            state.message = Some(
                if state.hidden { "Showing hidden files" } else { "Hiding hidden files" }.into(),
            );
        }
        Action::View => {
            state.pane = state.pane.next();
            state.scroll = 0;
            state.message = Some(format!("{} view", state.pane.name()));
        }
        Action::Sort => state.cycle_sort(),
        Action::SortBy(key, reverse) => {
            state.sort_by(key, reverse);
            let by = match key {
                SortKey::Name => "name",
                SortKey::Time => "modified time",
                SortKey::Size => "size",
                SortKey::Ext => "extension",
            };
            let how = if reverse { ", reversed" } else { "" };
            state.message = Some(format!("Sorted by {by}{how}"));
        }
        Action::Linemode(mode) => {
            state.linemode = mode;
            state.message = Some(format!("Showing {}", mode.name()));
        }
        Action::Filter => state.prompt = Some(Prompt::Filter(Line::new(state.filter.clone()))),
        Action::Find { back } => {
            state.prompt = Some(Prompt::Find { line: Line::default(), back, from: state.cursor });
        }
        Action::FindNext { back } => match state.find.clone() {
            Some((query, went_back)) => {
                if !state.find(&query, state.cursor, back != went_back, true) {
                    state.message = Some(format!("No match for “{query}”"));
                }
            }
            None => state.message = Some("Nothing to repeat: find with / first".into()),
        },
        Action::Search { content } => {
            state.prompt = Some(Prompt::Search { line: Line::default(), content });
        }
        Action::Jump => {
            ui.jumps = crate::jump::load().ok();
            state.prompt = Some(Prompt::Jump(Line::default()));
        }
        Action::Fzf => fzf(state, ui, screen)?,
        Action::Mark => {
            state.toggle_mark();
            state.step(1);
        }
        Action::MarkAll => state.mark_all(),
        Action::Invert => state.invert(),
        Action::Visual { unset } if state.len() > 0 => {
            state.visual = Some(Visual { anchor: state.cursor, unset });
        }
        Action::Yank | Action::Cut => {
            let items = state.targets();
            let clip = if action == Action::Cut { Clip::Cut } else { Clip::Copy };
            let verb = if clip == Clip::Cut { "Cut" } else { "Yanked" };
            let message = format!("{verb} {}", fmt::count(items.len(), "item"));
            report(state, clipboard::store(clip, &items).map(|()| message));
            state.marked.clear();
        }
        Action::Paste { force } => {
            if let Some((clip, items)) = clipboard::load() {
                let result = ops::paste_over(clip, &items, &state.dir, force);
                if clip == Clip::Cut && result.is_ok() {
                    clipboard::clear();
                }
                report(state, result.map(|n| format!("Pasted {}", fmt::count(n, "item"))));
                refresh(state, ui, screen)?;
            }
        }
        Action::Unyank => {
            clipboard::clear();
            state.message = Some("Cleared the clipboard".into());
        }
        Action::Link { .. } | Action::Hardlink => {
            let Some((_, items)) = clipboard::load() else {
                state.message = Some("Nothing yanked to link to".into());
                return Ok(None);
            };
            let result = match action {
                Action::Link { relative } => ops::link(&items, &state.dir, relative),
                _ => ops::hardlink(&items, &state.dir),
            };
            report(state, result.map(|n| format!("Linked {}", fmt::count(n, "item"))));
            refresh(state, ui, screen)?;
        }
        Action::Rename if state.marked.len() > 1 => bulk_rename(state, ui, screen)?,
        Action::Rename => {
            if let Some(entry) = state.current() {
                let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
                state.prompt = Some(Prompt::Rename(Line::before_ext(&name, entry.is_dir())));
            }
        }
        Action::Create => state.prompt = Some(Prompt::Create(Line::default())),
        Action::Trash if !state.targets().is_empty() => state.prompt = Some(Prompt::Trash),
        Action::Delete if !state.targets().is_empty() => state.prompt = Some(Prompt::Delete),
        Action::Copy(what) => {
            let texts: Vec<String> = state
                .targets()
                .iter()
                .filter_map(|p| match what {
                    CopyWhat::Path => Some(p.display().to_string()),
                    CopyWhat::Dir => p.parent().map(|d| d.display().to_string()),
                    CopyWhat::Name => p.file_name().map(|n| n.to_string_lossy().into_owned()),
                    CopyWhat::Stem => p.file_stem().map(|n| n.to_string_lossy().into_owned()),
                })
                .collect();
            if !texts.is_empty() {
                screen.out.write_all(ops::clipboard(&texts.join("\n")).as_bytes())?;
                let noun = match what {
                    CopyWhat::Path => "path",
                    CopyWhat::Dir => "folder path",
                    CopyWhat::Name | CopyWhat::Stem => "name",
                };
                let what = match texts.as_slice() {
                    [one] => format!("“{one}”"),
                    _ => fmt::count(texts.len(), noun),
                };
                state.message = Some(format!("Copied {what} to the clipboard"));
            }
        }
        Action::Spot => ui.spot = !ui.spot,
        Action::Help => ui.help = Some(Help::default()),
        Action::Shell { block } => {
            state.prompt = Some(Prompt::Shell { line: Line::default(), block });
        }
        Action::Suspend => {
            ui.interact(screen, false)?;
            ui.images.hide(&mut screen.out)?;
            let me = rustix::process::getpid();
            screen.suspend(|| {
                rustix::process::kill_process(me, rustix::process::Signal::TSTP)
                    .map_err(io::Error::from)
            })?;
            ui.interact(screen, true)?;
            ui.geo = Geometry::detect();
            refresh(state, ui, screen)?;
        }
        // One layer at a time, like yazi: the selection, then the filter,
        // then search results.
        Action::Escape => {
            ui.spot = false;
            if ui.selecting || !state.marked.is_empty() {
                ui.selecting = false;
                state.marked.clear();
            } else if !state.filter.is_empty() {
                state.filter.clear();
                state.arrange();
            } else {
                state.leave_search();
            }
        }
        Action::Reload => refresh(state, ui, screen)?,
        Action::Go(place) => {
            let home = std::env::home_dir();
            let env = |var| std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute());
            let target = match place {
                Place::Home => home,
                Place::Config => env("XDG_CONFIG_HOME").or(home.map(|h| h.join(".config"))),
                Place::Downloads => env("XDG_DOWNLOAD_DIR").or(home.map(|h| h.join("Downloads"))),
                Place::Tmp => Some(std::env::temp_dir()),
            };
            match target {
                Some(dir) => reveal(state, &dir),
                None => state.message = Some("no home folder".into()),
            }
        }
        Action::Cd => state.prompt = Some(Prompt::Cd(Line::default())),
        Action::Follow => match state.current().filter(|e| e.symlink).map(|e| e.path.clone()) {
            Some(link) => match std::fs::canonicalize(&link) {
                Ok(target) => reveal(state, &target),
                Err(e) => state.message = Some(crate::fs::explain(&link, &e)),
            },
            None => state.message = Some("Not a symlink".into()),
        },
        Action::OpenWith
        | Action::Visual { .. }
        | Action::Trash
        | Action::Delete
        | Action::NewTab
        | Action::CloseTab
        | Action::NextTab
        | Action::PrevTab
        | Action::GoTab(_)
        | Action::SwapTab(_) => {}
    }
    Ok(None)
}

/// Show `path`: a folder is entered, anything else is selected in its folder.
fn reveal(state: &mut State, path: &Path) {
    let (dir, name) = if path.is_dir() {
        (path.to_path_buf(), None)
    } else {
        let Some(parent) = path.parent() else { return };
        (parent.to_path_buf(), path.file_name().map(|n| n.to_string_lossy().into_owned()))
    };
    match state.cd(dir.clone()) {
        Ok(()) => {
            if let Some(name) = name {
                state.focus(&name);
            }
        }
        Err(e) => state.message = Some(crate::fs::explain(&dir, &e)),
    }
}

/// `r` with several selected: their names in `$EDITOR`, one per line.
fn bulk_rename(state: &mut State, ui: &mut Ui, screen: &mut Screen) -> io::Result<()> {
    let paths = state.targets();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let file = std::env::temp_dir().join(format!("eyo-rename-{}-{stamp}.txt", std::process::id()));
    {
        // create_new: never write through a link someone left at this name.
        let mut out = std::fs::File::create_new(&file)?;
        out.write_all(ops::bulk_names(&state.dir, &paths).as_bytes())?;
    }
    ui.interact(screen, false)?;
    ui.images.hide(&mut screen.out)?;
    let edited = screen.suspend(|| ops::edit(&file, None));
    ui.interact(screen, true)?;
    let text = edited.and_then(|()| std::fs::read_to_string(&file));
    let _ = std::fs::remove_file(&file);
    state.message = Some(match text.map(|t| ops::bulk_plan(&state.dir, &paths, &t)) {
        Err(e) => e.to_string(),
        Ok(Err(why)) => why,
        Ok(Ok(plan)) if plan.is_empty() => "Nothing renamed".into(),
        Ok(Ok(plan)) => match ops::bulk_apply(&plan) {
            Ok(n) => {
                for (from, to) in &plan {
                    state.renamed(from, to.clone());
                }
                state.marked.clear();
                format!("Renamed {}", fmt::count(n, "item"))
            }
            Err(e) => e.to_string(),
        },
    });
    refresh(state, ui, screen)
}

/// `Z`: pick anything below here with fzf.
fn fzf(state: &mut State, ui: &mut Ui, screen: &mut Screen) -> io::Result<()> {
    ui.interact(screen, false)?;
    ui.images.hide(&mut screen.out)?;
    let dir = state.dir.clone();
    let mut picked = None;
    let ran = screen.suspend(|| {
        let out = Command::new("fzf")
            .current_dir(&dir)
            .stdin(Stdio::inherit())
            .stderr(Stdio::inherit())
            .output()?;
        picked =
            out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned());
        Ok(())
    });
    ui.interact(screen, true)?;
    match ran {
        Ok(()) => {
            if let Some(path) = picked.filter(|p| !p.is_empty()) {
                reveal(state, &dir.join(path));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            state.message = Some("Z needs fzf, which isn't installed".into());
        }
        Err(e) => state.message = Some(e.to_string()),
    }
    refresh(state, ui, screen)
}

/// What typing does before Enter: the filter narrows, find moves the cursor.
fn live(prompt: &Prompt, state: &mut State) {
    match prompt {
        Prompt::Filter(line) => {
            state.filter.clone_from(&line.text);
            state.arrange();
        }
        Prompt::Find { line, back, from } if !state.find(&line.text, *from, *back, true) => {
            state.cursor = (*from).min(state.len().saturating_sub(1));
        }
        _ => {}
    }
}

fn prompted(
    mut prompt: Prompt,
    key: event::KeyEvent,
    state: &mut State,
    ui: &mut Ui,
    screen: &mut Screen,
) -> io::Result<()> {
    if prompt.line().is_none() {
        return answered(prompt, key, state, ui, screen);
    }
    let Some(edit) = keys::edit(key) else {
        state.prompt = Some(prompt);
        return Ok(());
    };
    match edit {
        Edit::Submit => return submit(prompt, state, ui, screen),
        Edit::Cancel => {
            match prompt {
                Prompt::Filter(_) => {
                    state.filter.clear();
                    state.arrange();
                }
                Prompt::Find { from, .. } => state.cursor = from.min(state.len().saturating_sub(1)),
                _ => {}
            }
            ui.jumps = None;
            return Ok(());
        }
        Edit::Complete => {
            if let Prompt::Cd(line) = &mut prompt {
                complete(line, &state.dir);
            }
        }
        edit => {
            if prompt.line_mut().is_some_and(|l| l.apply(edit)) {
                live(&prompt, state);
            }
        }
    }
    state.prompt = Some(prompt);
    Ok(())
}

/// The yes-or-no questions: `y` goes ahead, anything else cancels.
fn answered(
    prompt: Prompt,
    key: event::KeyEvent,
    state: &mut State,
    ui: &mut Ui,
    screen: &mut Screen,
) -> io::Result<()> {
    let edit = keys::edit(key);
    let yes = matches!(edit, Some(Edit::Insert('y' | 'Y')));
    match prompt {
        Prompt::Trash if yes || edit == Some(Edit::Submit) => {
            let targets = state.targets();
            let n = targets.len();
            report(
                state,
                ops::trash(&targets)
                    .map(|()| format!("Moved {} to the Trash", fmt::count(n, "item")))
                    .map_err(io::Error::other),
            );
            state.marked.clear();
            refresh(state, ui, screen)?;
        }
        Prompt::Delete if yes => {
            let targets = state.targets();
            let n = targets.len();
            report(
                state,
                ops::delete(&targets).map(|()| format!("Deleted {}", fmt::count(n, "item"))),
            );
            state.marked.clear();
            refresh(state, ui, screen)?;
        }
        Prompt::Drop(paths) if yes || edit == Some(Edit::Submit) => {
            let dir = state.dir.clone();
            report(
                state,
                ops::paste(Clip::Copy, &paths, &dir)
                    .map(|n| format!("Copied {} here", fmt::count(n, "item"))),
            );
            refresh(state, ui, screen)?;
        }
        _ => {}
    }
    Ok(())
}

fn submit(prompt: Prompt, state: &mut State, ui: &mut Ui, screen: &mut Screen) -> io::Result<()> {
    match prompt {
        Prompt::Filter(_) => {}
        Prompt::Find { line, back, .. } => {
            if !line.text.is_empty() {
                state.find = Some((line.text, back));
            }
        }
        Prompt::Rename(line) => {
            let Some(path) = state.current().map(|e| e.path.clone()) else { return Ok(()) };
            match ops::rename(&path, &line.text) {
                Ok(to) => {
                    state.renamed(&path, to.clone());
                    refresh(state, ui, screen)?;
                    focus_path(state, &to);
                }
                Err(e) => state.message = Some(e.to_string()),
            }
        }
        Prompt::Create(line) => match ops::create(&state.dir, &line.text) {
            Ok(path) => {
                refresh(state, ui, screen)?;
                focus_path(state, &path);
            }
            Err(e) => state.message = Some(e.to_string()),
        },
        Prompt::Shell { line, .. } | Prompt::OpenWith(line) if line.text.trim().is_empty() => {}
        Prompt::Shell { line, block: true } => {
            let (dir, files) = (state.dir.clone(), state.targets());
            ui.interact(screen, false)?;
            ui.images.hide(&mut screen.out)?;
            let ran = screen.suspend(|| {
                let status = ops::shell(&line.text, &dir, &files).status()?;
                let code = status.code().map_or_else(|| "killed".into(), |c| format!("exit {c}"));
                print!("\n\x1b[2m[{code}] press Enter to go back to eyo\x1b[0m");
                io::stdout().flush()?;
                let mut tty = term::open_tty()?;
                let mut byte = [0u8];
                while tty.read(&mut byte)? == 1 && !matches!(byte[0], b'\n' | b'\r') {}
                Ok(())
            });
            ui.interact(screen, true)?;
            if let Err(e) = ran {
                state.message = Some(e.to_string());
            }
            state.marked.clear();
            refresh(state, ui, screen)?;
        }
        Prompt::Shell { line, block: false } => {
            let (dir, files) = (state.dir.clone(), state.targets());
            let mut command = ops::shell(&line.text, &dir, &files);
            command.stdin(Stdio::null());
            let tx = ui.done_tx.clone();
            let cmd = line.text.clone();
            std::thread::spawn(move || {
                let last = |bytes: &[u8]| {
                    String::from_utf8_lossy(bytes)
                        .lines()
                        .rfind(|l| !l.trim().is_empty())
                        .map(|l| l.trim().to_owned())
                };
                let message = match command.output() {
                    Ok(out) if out.status.success() => match last(&out.stdout) {
                        Some(line) => format!("✓ {cmd} · {line}"),
                        None => format!("✓ {cmd}"),
                    },
                    Ok(out) => {
                        let why = last(&out.stderr).unwrap_or_else(|| out.status.to_string());
                        format!("✗ {cmd} · {why}")
                    }
                    Err(e) => format!("✗ {cmd} · {e}"),
                };
                let _ = tx.send(Done::Ran { dir, message });
            });
            state.message = Some(format!("Running {}…", line.text));
            state.marked.clear();
        }
        Prompt::OpenWith(line) => {
            let files = state.targets();
            let run = format!("{} \"$@\"", line.text.trim());
            let spawned = ops::shell(&run, &state.dir, &files)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            report(
                state,
                spawned.map(|_| {
                    format!("Opened {} with {}", fmt::count(files.len(), "item"), line.text.trim())
                }),
            );
        }
        Prompt::Cd(line) => {
            let text = line.text.trim();
            if !text.is_empty() {
                let path = expand(text, &state.dir);
                if path.exists() {
                    reveal(state, &path);
                } else {
                    state.message = Some(format!("No such folder: {text}"));
                }
            }
        }
        Prompt::Jump(line) => {
            let target = ui.jumps.take().and_then(|log| jump_to(&log, &line.text, &state.dir));
            match target {
                Some(dir) => reveal(state, Path::new(&dir)),
                None => state.message = Some(format!("No folder matches “{}”", line.text)),
            }
        }
        Prompt::Search { line, content } => {
            let query = line.text;
            if !query.is_empty() {
                let (tx, dir, hidden) = (ui.done_tx.clone(), state.dir.clone(), state.hidden);
                state.message = Some(format!("Searching for “{query}”…"));
                std::thread::spawn(move || {
                    let entries = if content {
                        ops::search_contents(&dir, &query, hidden)
                    } else {
                        ops::search_names(&dir, &query, hidden)
                    };
                    let label = if content { format!("{query} in contents") } else { query };
                    let _ = tx.send(Done::Found { dir, label, entries });
                });
            }
        }
        Prompt::Trash | Prompt::Delete | Prompt::Drop(_) => {}
    }
    Ok(())
}

fn focus_path(state: &mut State, path: &Path) {
    let found = state.entries().position(|e| e.path == path);
    if let Some(i) = found {
        state.cursor = i;
    }
}

/// `~` is home; anything relative starts at `dir`.
fn expand(text: &str, dir: &Path) -> PathBuf {
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            let home = std::env::home_dir().unwrap_or_default();
            home.join(rest.trim_start_matches('/'))
        }
        _ => dir.join(text),
    }
}

/// Tab in the go-to prompt: complete the last part as far as the folder allows.
fn complete(line: &mut Line, dir: &Path) {
    let text = line.text.clone();
    let (head, part) = match text.rfind('/') {
        Some(i) => (&text[..=i], &text[i + 1..]),
        None => ("", text.as_str()),
    };
    let base = if head.is_empty() { dir.to_path_buf() } else { expand(head, dir) };
    let Ok(read) = std::fs::read_dir(&base) else { return };
    let mut names: Vec<(String, bool)> = read
        .filter_map(Result::ok)
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().is_dir()))
        .filter(|(n, _)| n.starts_with(part) && (part.starts_with('.') || !n.starts_with('.')))
        .collect();
    names.sort();
    let Some((first, _)) = names.first() else { return };
    let common = names.iter().fold(first.clone(), |acc, (n, _)| {
        acc.chars().zip(n.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a).collect()
    });
    let slash = if names.len() == 1 && names[0].1 { "/" } else { "" };
    line.set(format!("{head}{common}{slash}"));
}

/// The best frecent folder for `query`, not counting where we are.
pub(crate) fn jump_to(log: &str, query: &str, here: &Path) -> Option<String> {
    let dirs = crate::jump::fold(log);
    let keywords: Vec<String> = query.split_whitespace().map(str::to_owned).collect();
    crate::jump::matches(&dirs, &keywords, crate::jump::now())
        .into_iter()
        .map(|h| h.dir.path)
        .find(|p| Path::new(p) != here && crate::jump::exists(p))
        .map(str::to_owned)
}

fn report(state: &mut State, result: io::Result<String>) {
    state.message = Some(result.unwrap_or_else(|e| e.to_string()));
}

/// Files changed on disk: re-read and drop stale pixels.
fn refresh(state: &mut State, ui: &mut Ui, screen: &mut Screen) -> io::Result<()> {
    state.reload();
    ui.summaries.clear();
    ui.parent = None;
    ui.previews.invalidate();
    ui.images.reset(&mut screen.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ui(layout: Hit) -> Ui {
        let geo = Geometry { cols: 100, rows: 30, cell_w: 10, cell_h: 20 };
        Ui {
            buttons: vec![(0, 0, 3, Tap::Back)],
            tab_row: draw::BAR,
            per_row: 4,
            layout,
            crumbs: vec![(1, 2, PathBuf::from("/home")), (5, 9, PathBuf::from("/home/me"))],
            ..Ui::new(geo, crate::view::Medium::Off)
        }
    }

    #[test]
    fn completes_paths_and_expands_home() {
        let dir = std::env::temp_dir().join(format!("eyo-complete-{}", std::process::id()));
        for sub in ["projects/eyo", "projects/eyot", "pictures"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let mut line = Line::new("pro");
        complete(&mut line, &dir);
        assert_eq!(line.text, "projects/");
        line.insert_str("e");
        complete(&mut line, &dir);
        assert_eq!(line.text, "projects/eyo", "stops where the names part");
        let home = std::env::home_dir().unwrap();
        assert_eq!(expand("~/x", &dir), home.join("x"));
        assert_eq!(expand("~", &dir), home);
        assert_eq!(expand("a/b", &dir), dir.join("a/b"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn list_clicks() {
        let ui = ui(Hit::List { left: 0, width: 38, top: 1, height: 20 });
        assert_eq!(ui.entry_at(1, 5, 0, 50), Some(0));
        assert_eq!(ui.entry_at(4, 5, 10, 50), Some(13));
        assert_eq!(ui.entry_at(4, 60, 0, 50), None, "preview pane is not a row");
        assert_eq!(ui.entry_at(4, 5, 0, 2), None, "past the last entry");
        assert_eq!(ui.crumb_at(draw::BAR - 1, 6), Some(PathBuf::from("/home/me")));
        assert_eq!(ui.crumb_at(draw::BAR - 1, 3), None, "the separator is not a crumb");
        let ui = Ui { tabs: vec![(60, 70), (70, 78)], ..ui };
        assert_eq!(ui.tab_at(draw::BAR, 72), Some(1));
        assert_eq!(ui.tab_at(draw::BAR - 1, 72), None, "tabs live on their own row");
        assert_eq!(ui.button_at(0, 1), Some(Tap::Back));
    }

    #[test]
    fn grid_clicks() {
        let layout =
            Hit::Grid { top: 1, left: 2, tile: 14, pitch: 17, tile_h: 10, label_h: 9, per_row: 4 };
        let ui = ui(layout);
        assert_eq!(ui.entry_at(1, 2, 0, 50), Some(0));
        assert_eq!(ui.entry_at(1, 20, 0, 50), Some(1));
        assert_eq!(ui.entry_at(11, 2, 0, 50), Some(4));
        assert_eq!(ui.entry_at(1, 17, 0, 50), None, "the gap between tiles");
        assert_eq!(ui.entry_at(11, 2, 1, 50), Some(8), "scrolled one row");
    }

    #[test]
    fn strip_clicks() {
        let layout =
            Hit::Strip { top: 20, left: 4, tile: 9, pitch: 10, rows: 4, first: 7, count: 5 };
        let ui = ui(layout);
        assert_eq!(ui.entry_at(20, 4, 0, 50), Some(7));
        assert_eq!(ui.entry_at(23, 25, 0, 50), Some(9));
        assert_eq!(ui.entry_at(20, 13, 0, 50), None, "the gap between thumbnails");
        assert_eq!(ui.entry_at(19, 4, 0, 50), None, "above the strip is the preview");
        assert_eq!(ui.entry_at(20, 60, 0, 50), None, "past the last thumbnail");
    }

    #[test]
    fn views_cycle_through_all_four() {
        let mut pane = Pane::Columns;
        let seen: Vec<Pane> = (0..4)
            .map(|_| {
                let now = pane;
                pane = pane.next();
                now
            })
            .collect();
        assert_eq!(seen, [Pane::Columns, Pane::Gallery, Pane::Icons, Pane::List]);
        assert_eq!(pane, Pane::Columns);
    }
}
