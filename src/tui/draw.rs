use std::io::{self, Write};
use std::path::{Path, PathBuf};

use unicode_width::UnicodeWidthStr;

use super::images::Placement;
use super::keys::{self, Action, Linemode};
use super::preview;
use super::state::{Clip, Pane, Prompt, State};
use super::tabs::Tabs;
use super::{Hit, Tap, Ui, clipboard, sidebar};
use crate::fs::{Entry, Kind, SortKey};
use crate::ui::button::{self, Look};
use crate::ui::{ansi, fmt, icons};
use crate::view::Ctx;

const TILE: u16 = 14;
const GAP: u16 = 3;
const MIN_COLS: u16 = 30;
const MIN_ROWS: u16 = 10;
/// Narrower than this, the screen is laid out for a phone: one column,
/// compact toolbar, fewer table columns.
const NARROW: u16 = 60;
/// Rows of the phone dock: icons over labels.
const DOCK: u16 = 2;
/// The toolbar's row. Terminals that paint the edge rows' background out into
/// the window padding (Ghostty, Rex) would smear a filled button there, so
/// the first and last rows stay blank.
pub const BAR: u16 = 2;

pub fn frame<'s>(
    out: &mut Vec<u8>,
    tabs: &mut Tabs,
    ui: &mut Ui,
    ctx: &'s Ctx,
    scope: &rayon::Scope<'s>,
) -> io::Result<()> {
    let (w, h) = (ui.geo.cols, ui.geo.rows);
    let mut placements = Vec::new();
    ui.buttons.clear();
    ui.crumbs.clear();
    ui.tabs.clear();

    if w < MIN_COLS || h < MIN_ROWS {
        ui.layout = Hit::None;
        let message = "make the window a little bigger";
        let (row, col) = (h / 2 + 1, (w.saturating_sub(message.len() as u16) / 2).max(1));
        out.extend_from_slice(b"\x1b[?2026h\x1b[H\x1b[2J");
        ui.images.hide(out)?;
        write!(out, "\x1b[{row};{col}H{}{message}{}\x1b[?2026l", ansi::subtle(), ansi::RESET)?;
        return Ok(());
    }

    // Erase line by line: clearing the whole screen also wipes images in some
    // terminals, and the ones that did not move should stay.
    out.extend_from_slice(b"\x1b[?2026h");
    for row in 1..=h {
        write!(out, "\x1b[{row};1H\x1b[2K")?;
    }
    // A blank first row, then the toolbar and the tabs when there are several;
    // the status or action bar sits above a blank last row; the view gets the rest.
    let top = BAR + if tabs.len() > 1 { 2 } else { 1 };
    // On a phone the buttons live in a dock at the bottom, under the thumb and
    // away from the top edge, which the system keeps for its own gestures.
    let dock = if w < NARROW { DOCK } else { 0 };
    let foot = dock.max(1);
    let body = h.saturating_sub(top + foot);
    if tabs.len() > 1 {
        tab_bar(out, tabs, ui, w)?;
    }
    ui.images.begin();
    ui.previews.begin();
    let state = tabs.current();
    toolbar(out, state, ui, w)?;
    // Finder's sidebar on the left when the window is wide; the files get the rest.
    let area = if dock == 0 && sidebar::shown(ui) {
        sidebar::draw(out, ui, &state.dir, (top, body))?;
        (sidebar::WIDTH + 2, w - sidebar::WIDTH - 1)
    } else {
        (1, w)
    };
    let view = (area, top, body);
    match state.pane {
        Pane::Icons => grid(out, state, ui, ctx, scope, view, &mut placements)?,
        Pane::List => table(out, state, ui, ctx, scope, view, &mut placements)?,
        Pane::Columns => columns(out, state, ui, ctx, scope, view, &mut placements)?,
        Pane::Gallery => gallery(out, state, ui, ctx, scope, view, &mut placements)?,
    }
    bottom(out, state, ui, w, h - foot)?;
    if dock > 0 {
        dock_bar(out, state, ui, w, h)?;
    }

    // Popups go last, over everything; pictures under them wait until they close.
    ui.cover.clear();
    spot(out, state, ui, scope, (w, top, body))?;
    input(out, state, ui, w, top)?;
    which_key(out, ui, w, (top, body))?;
    help(out, ui, w, h)?;
    super::menu::dialog(out, state, ui)?;
    super::menu::draw(out, ui)?;
    super::drag::badge(out, ui)?;
    let cover = &ui.cover;
    placements.retain(|p| {
        !cover.iter().any(|&(row, col, rows, cols)| {
            p.row < row + rows && row < p.row + p.rows && p.col < col + cols && col < p.col + p.cols
        })
    });

    ui.images.show(out, &ctx.thumbs, &placements)?;
    out.extend_from_slice(b"\x1b[?2026l");
    Ok(())
}

/// A clickable label at a 1-based cell, lit up under the pointer; returns
/// its width.
fn button(
    out: &mut impl Write,
    ui: &mut Ui,
    (row, col): (u16, u16),
    label: &str,
    look: Look,
    tap: Tap,
) -> io::Result<u16> {
    let width = label.width() as u16;
    let style = button::style(look, button::over(ui.hover, row - 1, col - 1, col - 1 + width));
    write!(out, "\x1b[{row};{col}H{style}{label}{}", ansi::RESET)?;
    ui.buttons.push((row - 1, col - 1, col - 1 + width, tap));
    Ok(width)
}

/// Finder's toolbar: back and forward, where we are, then the view switcher,
/// sort, search and select. On a phone only the path stays up here; the
/// buttons move to the dock.
fn toolbar(out: &mut impl Write, state: &State, ui: &mut Ui, w: u16) -> io::Result<()> {
    if w < NARROW {
        return path(out, state, ui, (2, w.saturating_sub(1)));
    }
    let mut col = 1;
    // The sidebar switch, lit while it shows, where Finder keeps it.
    if w >= sidebar::MIN_COLS {
        let look = if ui.sidebar { Look::On } else { Look::Quiet };
        col += button(out, ui, (BAR, col), " ☰ ", look, Tap::Act(Action::Sidebar))? + 1;
    }
    for (label, back) in [(" ‹ ", true), (" › ", false)] {
        let look = if state.can_go(back) { Look::Quiet } else { Look::Off };
        let tap = if back { Tap::Back } else { Tap::Forward };
        col += button(out, ui, (BAR, col), label, look, tap)?;
    }
    let up = if state.dir.parent().is_some() { Look::Quiet } else { Look::Off };
    col += button(out, ui, (BAR, col), " ↑ ", up, Tap::Act(Action::Parent))?;

    // The right-hand cluster, measured first so the path gets what is left.
    // The views are one filled bar, like Finder's segmented control, with
    // the current one lit. Sort and search say what they do when there's room.
    let roomy = w >= 100;
    let mut right: Vec<(String, Look, Tap, u16)> = Pane::ALL
        .into_iter()
        .map(|pane| {
            let look = if pane == state.pane { Look::On } else { Look::Plain };
            // Words when there's room: the icons are tiny in most fonts.
            let label = if w >= 120 { pane.name() } else { pane.icon() };
            (format!(" {label} "), look, Tap::View(pane), 0)
        })
        .collect();
    if let Some(last) = right.last_mut() {
        last.3 = 2;
    }
    let sort = match state.order.key {
        SortKey::Name => "Name",
        SortKey::Time => "Date",
        SortKey::Size => "Size",
        SortKey::Ext => "Kind",
    };
    let (sort, search) =
        if roomy { (format!(" ⇅ {sort} "), " ⌕ Search ") } else { (" ⇅ ".into(), " ⌕ ") };
    let new = if roomy { " ＋ New " } else { " ＋ " };
    right.push((new.into(), Look::Quiet, Tap::Act(Action::Create), 1));
    right.push((sort, Look::Quiet, Tap::Act(Action::Sort), 1));
    right.push((search.into(), Look::Quiet, Tap::Act(Action::Filter), 1));
    let (select, look) =
        if ui.selecting { (" Done ", Look::On) } else { (" Select ", Look::Plain) };
    right.push((select.into(), look, Tap::Select, 0));
    let right_w: u16 = right.iter().map(|(l, .., gap)| l.width() as u16 + gap).sum();
    let start = w.saturating_sub(right_w);
    let mut x = start;
    for (label, look, tap, gap) in right {
        x += button(out, ui, (BAR, x), &label, look, tap)? + gap;
    }
    path(out, state, ui, (col + 1, start.saturating_sub(1)))
}

/// The phone dock: six equal buttons across the bottom, an icon over a label,
/// each answering a tap anywhere in its two rows.
fn dock_bar(out: &mut impl Write, state: &State, ui: &mut Ui, w: u16, h: u16) -> io::Result<()> {
    let (bold, subtle, accent, reset) = (ansi::BOLD, ansi::subtle(), ansi::accent(), ansi::RESET);
    let sort = match state.order.key {
        SortKey::Name => "Name",
        SortKey::Time => "Date",
        SortKey::Size => "Size",
        SortKey::Ext => "Kind",
    };
    let pane = state.pane;
    let (select_icon, select_label) =
        if ui.selecting { ("✓", "Done") } else { ("☐", "Select") };
    let items = [
        ("‹", ("Back", "Back"), Tap::Back, state.can_go(true), false),
        ("›", ("Forward", "Fwd"), Tap::Forward, state.can_go(false), false),
        (pane.icon(), (pane.name(), "View"), Tap::View(pane.next()), true, false),
        ("⇅", (sort, sort), Tap::Act(Action::Sort), true, false),
        ("⌕", ("Search", "Find"), Tap::Act(Action::Filter), true, false),
        (select_icon, (select_label, select_label), Tap::Select, true, ui.selecting),
    ];
    let band = ansi::stripe().unwrap_or_default();
    let selection = ansi::selection();
    let (icon_row, label_row) = (h - 1, h);
    for row in [icon_row, label_row] {
        write!(out, "\x1b[{row};1H{band}{:width$}{reset}", "", width = usize::from(w))?;
    }
    let n = items.len() as u16;
    for (i, (icon, label, tap, enabled, on)) in items.into_iter().enumerate() {
        let i = i as u16;
        let (from, to) = (i * w / n, (i + 1) * w / n);
        let width = usize::from(to - from);
        let hot = button::over(ui.hover, icon_row - 1, from, to)
            || button::over(ui.hover, label_row - 1, from, to);
        let lit;
        let bg = if enabled && hot {
            lit = button::style(if on { Look::On } else { Look::Plain }, true);
            lit.as_str()
        } else if on {
            selection.as_str()
        } else {
            band.as_str()
        };
        let fg = match (enabled, on) {
            (false, _) => subtle.clone(),
            (true, true) => format!("{bold}{accent}"),
            (true, false) => bold.to_owned(),
        };
        // The full word when it fits with a space to spare, else the short one.
        let (long, short) = label;
        let label = if long.width() < width { long } else { short };
        let label = fmt::ellipsize(label, width.saturating_sub(1));
        for (row, text, style) in [(icon_row, icon, &fg), (label_row, label.as_str(), &subtle)] {
            let pad = width.saturating_sub(text.width());
            let (l, r) = (pad / 2, pad - pad / 2);
            write!(
                out,
                "\x1b[{row};{}H{bg}{:l$}{style}{text}{reset}{bg}{:r$}{reset}",
                from + 1,
                "",
                ""
            )?;
            ui.buttons.push((row - 1, from, to, tap.clone()));
        }
    }
    Ok(())
}

/// Where we are, on row 1 between two columns: the clickable path, clipped
/// from the left, then the item count and the filter.
fn path(
    out: &mut impl Write,
    state: &State,
    ui: &mut Ui,
    (from, to): (u16, u16),
) -> io::Result<()> {
    let (bold, subtle, accent, reset) = (ansi::BOLD, ansi::subtle(), ansi::accent(), ansi::RESET);
    let mut filter = match &state.search {
        Some(query) => format!("  {accent}⌕ {query}{reset}"),
        None => String::new(),
    };
    if !state.filter.is_empty() {
        filter.push_str(&format!("  {accent}filter: {}{reset}", state.filter));
    }
    let count = if ui.geo.cols < NARROW { String::new() } else { fmt::count(state.len(), "item") };
    let room = usize::from(to.saturating_sub(from + 1))
        .saturating_sub(count.width() + 2 + fmt::visible_width(&filter));
    let mut crumbs = crumbs(state);
    let width = |c: &[(String, PathBuf)]| c.iter().map(|(l, _)| l.width() + 3).sum::<usize>();
    let clipped = width(&crumbs) > room;
    while crumbs.len() > 1 && width(&crumbs) + 2 > room {
        crumbs.remove(0);
    }
    let mut col = from;
    write!(out, "\x1b[{BAR};{col}H")?;
    if clipped {
        write!(out, "{subtle}… {reset}")?;
        col += 2;
    }
    let last = crumbs.len().saturating_sub(1);
    for (i, (label, path)) in crumbs.into_iter().enumerate() {
        let label = fmt::ellipsize(&label, room.saturating_sub(2).max(4));
        let end = col + label.width() as u16;
        let hot = button::over(ui.hover, BAR - 1, col - 1, end - 1);
        let style = match (hot, i == last) {
            (true, _) => format!("\x1b[4m{accent}{bold}"),
            (false, true) => bold.to_owned(),
            (false, false) => String::new(),
        };
        write!(out, "{style}{label}{reset}")?;
        ui.crumbs.push((col - 1, end - 1, path));
        col = end;
        if i < last {
            write!(out, "{subtle} › {reset}")?;
            col += 3;
        }
    }
    if !count.is_empty() {
        write!(out, "  {subtle}{count}{reset}")?;
    }
    write!(out, "{filter}")
}

/// Tabs share the second row evenly, so each is an easy target.
fn tab_bar(out: &mut impl Write, tabs: &Tabs, ui: &mut Ui, w: u16) -> io::Result<()> {
    let (bold, subtle, reset) = (ansi::BOLD, ansi::subtle(), ansi::RESET);
    let labels = tabs.labels();
    let each = (w.saturating_sub(2) / labels.len() as u16).max(4);
    ui.tab_row = BAR;
    for (i, label) in labels.iter().enumerate() {
        let x = 2 + i as u16 * each;
        let text = fmt::ellipsize(&format!("{} {label}", i + 1), usize::from(each - 2));
        let pad = usize::from(each).saturating_sub(text.width());
        let (lpad, rpad) = (pad / 2, pad - pad / 2);
        let style = if i == tabs.active() {
            format!("{}{bold}", ansi::selection())
        } else {
            subtle.clone()
        };
        write!(out, "\x1b[{};{x}H{style}{:lpad$}{text}{:rpad$}{reset}", BAR + 1, "", "")?;
        ui.tabs.push((x - 1, x - 1 + each));
    }
    Ok(())
}
fn crumbs(state: &State) -> Vec<(String, PathBuf)> {
    let (outer, inner) = match state.inside() {
        Some((archive, inner)) => (archive.parent().unwrap_or(&state.dir), Some((archive, inner))),
        None => (state.dir.as_path(), None),
    };
    let home = std::env::home_dir();
    let mut out = Vec::new();
    let mut path = PathBuf::new();
    for part in outer.components() {
        path.push(part);
        if home.as_deref() == Some(path.as_path()) {
            out = vec![("~".to_owned(), path.clone())];
        } else {
            let label = part.as_os_str().to_string_lossy();
            out.push((if label == "/" { "/".into() } else { label.into_owned() }, path.clone()));
        }
    }
    if let Some((archive, inner)) = inner
        && let Some((_, root)) = state.archives.last()
    {
        let name = archive.file_name().unwrap_or_default().to_string_lossy();
        out.push((format!("{name} ⊞"), root.clone()));
        let mut path = root.clone();
        for part in inner.components() {
            path.push(part);
            out.push((part.as_os_str().to_string_lossy().into_owned(), path.clone()));
        }
    }
    out
}

/// One row of a file list: the mark, the icon, the name and, flush right,
/// `right` (already styled). `bg` is re-applied after every reset.
#[allow(clippy::too_many_arguments)]
fn entry_row<'s>(
    out: &mut impl Write,
    state: &State,
    ui: &mut Ui,
    ctx: &'s Ctx,
    scope: &rayon::Scope<'s>,
    (entry, i): (&Entry, usize),
    (row, x, width): (u16, u16, u16),
    bg: &str,
    right: &str,
    placements: &mut Vec<Placement>,
) -> io::Result<()> {
    // A folder under a drag that would receive the drop lights up, and so,
    // more softly, does the row under the pointer.
    let target = ui.dnd.hover.as_ref() == Some(&entry.path)
        || ui.drag.as_ref().and_then(|d| d.over.as_ref()) == Some(&entry.path);
    let selection = ansi::selection();
    let hover = hover_bg();
    let bg = if i == state.cursor || target {
        selection.as_str()
    } else if ui.hovered == Some(i) && ui.drag.is_none() {
        hover.as_str()
    } else {
        bg
    };
    let mark = if target {
        format!("{}{}⇣", ansi::BOLD, ansi::accent())
    } else if state.is_marked(i, &entry.path) {
        format!("{}▌", ansi::accent())
    } else if ui.selecting {
        format!("{}·", ansi::subtle())
    } else {
        " ".into()
    };
    let right_w = fmt::visible_width(right);
    let name = fmt::ellipsize(&entry.name, usize::from(width).saturating_sub(6 + right_w));
    let gap = usize::from(width).saturating_sub(4 + name.width() + right_w + 1);
    let reset = ansi::RESET;
    let right = right.replace(reset, &format!("{reset}{bg}"));
    write!(
        out,
        "\x1b[{row};{x}H{bg}{mark}{reset}{bg}   {}{name}{reset}{bg}{:gap$}{right} {reset}",
        fmt::name_style(entry),
        ""
    )?;
    row_icon(out, ui, (ctx, scope), entry, (row, x + 1), bg, placements)
}

/// Finder's column view: the parent folder, this folder, and a preview.
/// The parent goes first as the screen narrows, then the preview.
#[allow(clippy::too_many_arguments)]
fn columns<'s>(
    out: &mut impl Write,
    state: &mut State,
    ui: &mut Ui,
    ctx: &'s Ctx,
    scope: &rayon::Scope<'s>,
    ((x0, w), top, body): ((u16, u16), u16, u16),
    placements: &mut Vec<Placement>,
) -> io::Result<()> {
    let right = x0 + w; // one past the last column
    let at_root = state.archives.last().is_some_and(|(_, root)| *root == state.dir);
    let parent = state.dir.parent().filter(|_| w >= 100 && !at_root).map(PathBuf::from);
    let mut x = x0;
    if let Some(parent) = parent {
        let pw = (w * 18 / 100).clamp(16, 28);
        parent_column(out, state, ui, (ctx, scope), &parent, (x0, top, body, pw), placements)?;
        x = x0 + pw + 1;
    }
    let preview_shown = w >= NARROW;
    let width = if preview_shown {
        let share = if x > x0 { u32::from(w) * 30 / 100 } else { u32::from(w) * 38 / 100 };
        (share as u16).clamp(28, 64).min(right - x - 1)
    } else {
        right - x
    };
    ui.layout = Hit::List { left: x - 1, width, top: top - 1, height: body };
    state.follow(state.cursor, body.into());
    let state = &*state;
    for (i, entry) in state.entries().enumerate().skip(state.scroll).take(body.into()) {
        let row = top + (i - state.scroll) as u16;
        let summary = line_info(ui, state, entry);
        let right = format!("{}{summary}{}", ansi::subtle(), ansi::RESET);
        entry_row(out, state, ui, ctx, scope, (entry, i), (row, x, width), "", &right, placements)?;
    }
    if ui.dnd.hover.as_deref() == Some(state.dir.as_path()) {
        drop_card(out, state, (x, width), (top, body))?;
    }
    if !preview_shown {
        return Ok(());
    }
    let sep = x + width;
    for row in top..top + body {
        write!(out, "\x1b[{row};{sep}H{}│{}", ansi::DIM, ansi::RESET)?;
    }
    let px = sep + 2;
    preview(out, state, ui, ctx, scope, (px, top, right.saturating_sub(px + 1), body), placements)
}

/// The folder we came from, with this one highlighted; its folders are taps.
fn parent_column<'s>(
    out: &mut impl Write,
    state: &State,
    ui: &mut Ui,
    (ctx, scope): (&'s Ctx, &rayon::Scope<'s>),
    parent: &std::path::Path,
    (x0, top, body, width): (u16, u16, u16, u16),
    placements: &mut Vec<Placement>,
) -> io::Result<()> {
    let fresh =
        ui.parent.as_ref().is_some_and(|(p, hidden, _)| p == parent && *hidden == state.hidden);
    if !fresh {
        let mut entries = crate::fs::list(parent, true).unwrap_or_default();
        entries.retain(|e| state.hidden || !e.is_hidden());
        state.order.sort(&mut entries);
        ui.parent = Some((parent.to_path_buf(), state.hidden, entries));
    }
    let Some((_, _, entries)) = ui.parent.take() else { return Ok(()) };
    let here = entries.iter().position(|e| e.path == state.dir).unwrap_or(0);
    let first =
        here.saturating_sub(usize::from(body) / 2).min(entries.len().saturating_sub(body.into()));
    let (subtle, reset) = (ansi::subtle(), ansi::RESET);
    for (i, entry) in entries.iter().enumerate().skip(first).take(body.into()) {
        let row = top + (i - first) as u16;
        let is_dir = entry.is_dir();
        // Room for the icon, two cells wide, before the name.
        let name = fmt::ellipsize(&entry.name, usize::from(width).saturating_sub(7));
        let pad = usize::from(width).saturating_sub(name.width() + 6);
        let (bg, style) = if i == here {
            (ansi::selection(), ansi::BOLD.to_owned())
        } else if is_dir {
            (String::new(), fmt::name_style(entry))
        } else {
            (String::new(), subtle.clone())
        };
        let chevron = if is_dir { "›" } else { " " };
        write!(
            out,
            "\x1b[{row};{x0}H{bg}    {style}{name}{reset}{bg}{:pad$}{subtle}{chevron}{reset}{bg} {reset}",
            ""
        )?;
        row_icon(out, ui, (ctx, scope), entry, (row, x0 + 1), &bg, placements)?;
        if is_dir {
            ui.buttons.push((row - 1, x0 - 1, x0 - 1 + width, Tap::Go(entry.path.clone())));
        }
    }
    for row in top..top + body {
        write!(out, "\x1b[{row};{}H{}│{}", x0 + width, ansi::DIM, ansi::RESET)?;
    }
    ui.parent = Some((parent.to_path_buf(), state.hidden, entries));
    Ok(())
}

/// Finder's list view: a table whose column headers sort it. On a phone
/// only the name and size are left.
#[allow(clippy::too_many_arguments)]
fn table<'s>(
    out: &mut impl Write,
    state: &mut State,
    ui: &mut Ui,
    ctx: &'s Ctx,
    scope: &rayon::Scope<'s>,
    ((x0, w), top, body): ((u16, u16), u16, u16),
    placements: &mut Vec<Placement>,
) -> io::Result<()> {
    const DATE: usize = 20;
    const SIZE: usize = 11;
    const KIND: usize = 18;
    let (show_date, show_kind) = (w >= NARROW, w >= 90);
    let (bold, subtle, accent, reset) = (ansi::BOLD, ansi::subtle(), ansi::accent(), ansi::RESET);

    // The header: each title sorts by its column; again reverses.
    let arrow = if state.order.reverse { " ↑" } else { " ↓" };
    let title = |key: SortKey, name: &str| {
        let on = state.order.key == key;
        let text = format!("{name}{}", if on { arrow } else { "" });
        let style = if on { format!("{bold}{accent}") } else { format!("{bold}{subtle}") };
        (text, style)
    };
    let mut columns = Vec::new();
    let mut x = x0 - 1 + w.saturating_sub(1);
    if show_kind {
        x -= KIND as u16;
        columns.push((x, KIND, SortKey::Ext, "Kind"));
    }
    x -= SIZE as u16;
    columns.push((x, SIZE, SortKey::Size, "Size"));
    if show_date {
        x -= DATE as u16;
        columns.push((x, DATE, SortKey::Time, "Date Modified"));
    }
    let name_w = x.saturating_sub(x0);
    columns.push((x0, usize::from(name_w), SortKey::Name, "Name"));
    for &(cx, cw, key, name) in &columns {
        let (text, style) = title(key, name);
        let (label, col) = if key == SortKey::Size {
            // Sizes are flush right, and so is their title.
            let label = format!("{text:>width$}", width = cw - 2);
            (label, cx)
        } else if key == SortKey::Name {
            (format!("    {text}"), cx)
        } else {
            (text, cx)
        };
        // The whole column header is the target, not just its words, and
        // lights up under the pointer.
        let (from, to) = (col - 1, col - 1 + cw as u16);
        let hot = button::over(ui.hover, top - 1, from, to);
        let fill = if hot { button::style(Look::Quiet, true) } else { String::new() };
        let label = format!("{label:<width$}", width = cw.saturating_sub(1));
        write!(out, "\x1b[{top};{col}H{fill}{style}{label}{}", ansi::RESET)?;
        ui.buttons.push((top - 1, from, to, Tap::Sort(key)));
    }

    let rows = body.saturating_sub(1);
    ui.layout = Hit::List { left: x0 - 1, width: w, top, height: rows };
    state.follow(state.cursor, rows.into());
    let stripe = ansi::stripe().unwrap_or_default();
    let state = &*state;
    for (i, entry) in state.entries().enumerate().skip(state.scroll).take(rows.into()) {
        let row = top + 1 + (i - state.scroll) as u16;
        let mut right = String::new();
        if show_date {
            right += &format!(
                "{subtle}{:<DATE$}",
                fmt::ellipsize(&fmt::date(entry.modified()), DATE - 1)
            );
        }
        let size =
            if entry.is_dir() { ui.summary(entry, state.hidden) } else { fmt::size(entry.len()) };
        right +=
            &format!("{subtle}{:>width$}  ", fmt::ellipsize(&size, SIZE - 1), width = SIZE - 2);
        if show_kind {
            right += &format!("{subtle}{:<KIND$}", fmt::ellipsize(&entry.kind_name(), KIND - 1));
        }
        right += reset;
        let bg = if (i - state.scroll) % 2 == 1 { stripe.as_str() } else { "" };
        entry_row(
            out,
            state,
            ui,
            ctx,
            scope,
            (entry, i),
            (row, x0, w - 1),
            bg,
            &right,
            placements,
        )?;
    }
    if ui.dnd.hover.as_deref() == Some(state.dir.as_path()) {
        drop_card(out, state, (x0, w), (top + 1, rows))?;
    }
    Ok(())
}

/// Finder's gallery: the selection large, with its details, over a strip
/// of thumbnails to flick through.
#[allow(clippy::too_many_arguments)]
fn gallery<'s>(
    out: &mut impl Write,
    state: &mut State,
    ui: &mut Ui,
    ctx: &'s Ctx,
    scope: &rayon::Scope<'s>,
    ((x0, w), top, body): ((u16, u16), u16, u16),
    placements: &mut Vec<Placement>,
) -> io::Result<()> {
    let tile: u16 = if w >= 80 { 12 } else { 9 };
    let pitch = tile + 1;
    let img_rows = ui.geo.rows_for(tile, 0.75).clamp(2, if body >= 24 { 5 } else { 3 });
    let strip_h = img_rows + 1;
    let len = state.len();
    let count = usize::from(w.saturating_sub(1) / pitch).clamp(1, len.max(1));
    let first = state.cursor.saturating_sub(count / 2).min(len.saturating_sub(count));
    let strip_top = top + body.saturating_sub(strip_h);
    let left = x0 - 1 + (w + 1).saturating_sub(count as u16 * pitch) / 2 + 1;
    ui.layout =
        Hit::Strip { top: strip_top - 1, left: left - 1, tile, pitch, rows: strip_h, first, count };
    state.scroll = first;

    let px = ui.geo.px(tile, img_rows);
    let selection = ansi::selection();
    let (subtle, reset) = (ansi::subtle(), ansi::RESET);
    for (slot, entry) in
        state.entries().enumerate().skip(first).take(count).map(|(i, e)| (i - first, e))
    {
        let col = left + slot as u16 * pitch;
        if let Some(key) = ui.images.want(scope, &ctx.thumbs, entry, px) {
            placements.push(Placement { key, row: strip_top, col, cols: tile, rows: img_rows });
        }
        let i = first + slot;
        let marked = if state.is_marked(i, &entry.path) { "● " } else { "" };
        let label = fmt::ellipsize(&format!("{marked}{}", entry.name), usize::from(tile));
        let pad = usize::from(tile).saturating_sub(label.width());
        let (lpad, rpad) = (pad / 2, pad - pad / 2);
        let style =
            if i == state.cursor { format!("{selection}{}", ansi::BOLD) } else { subtle.clone() };
        write!(
            out,
            "\x1b[{};{col}H{style}{:lpad$}{label}{:rpad$}{reset}",
            strip_top + img_rows,
            "",
            ""
        )?;
    }
    if state.current().is_none() {
        let y = top + body / 3;
        return write!(
            out,
            "\x1b[{y};{}H{subtle}empty folder{reset}",
            x0 + w.saturating_sub(12) / 2
        );
    }
    let height = strip_top.saturating_sub(top + 1);
    // Details read best at a book's width, centred, however wide the window.
    let width = w.saturating_sub(4).min(80);
    let x = x0 + (w - width) / 2;
    preview(out, state, ui, ctx, scope, (x, top, width, height), placements)
}

/// A card over the list while files hover above it: where they will land.
fn drop_card(
    out: &mut impl Write,
    state: &State,
    (x0, width): (u16, u16),
    (top, body): (u16, u16),
) -> io::Result<()> {
    let name =
        state.dir.file_name().map_or_else(|| "/".into(), |n| n.to_string_lossy().into_owned());
    let label = format!(
        "⇣  Drop to copy into {}",
        fmt::ellipsize(&name, usize::from(width).saturating_sub(26))
    );
    let inner = (label.width() as u16 + 4).min(width.saturating_sub(2));
    let x = x0 + (width.saturating_sub(inner + 2)) / 2;
    let y = top + body.saturating_sub(5) / 2;
    let (accent, bg, bold, reset) = (ansi::accent(), ansi::selection(), ansi::BOLD, ansi::RESET);
    let rule = "─".repeat(usize::from(inner));
    let pad = usize::from(inner).saturating_sub(label.width() + 2);
    let blank = " ".repeat(usize::from(inner));
    write!(out, "\x1b[{y};{x}H{bg}{accent}╭{rule}╮{reset}")?;
    write!(out, "\x1b[{};{x}H{bg}{accent}│{blank}│{reset}", y + 1)?;
    write!(
        out,
        "\x1b[{};{x}H{bg}{accent}│  {bold}{label}{reset}{bg}{:pad$}{accent}│{reset}",
        y + 2,
        ""
    )?;
    write!(out, "\x1b[{};{x}H{bg}{accent}│{blank}│{reset}", y + 3)?;
    write!(out, "\x1b[{};{x}H{bg}{accent}╰{rule}╯{reset}", y + 4)
}

#[allow(clippy::too_many_arguments)]
fn grid<'s>(
    out: &mut impl Write,
    state: &mut State,
    ui: &mut Ui,
    ctx: &'s Ctx,
    scope: &rayon::Scope<'s>,
    ((x0, w), top, body): ((u16, u16), u16, u16),
    placements: &mut Vec<Placement>,
) -> io::Result<()> {
    let geo = ui.geo;
    // Smaller tiles on a phone, so two or three fit across.
    let (tile, gap) = if geo.cols < NARROW { (10, 2) } else { (TILE, GAP) };
    let img_rows = geo.rows_for(tile, 0.82).max(2);
    let tile_h = img_rows + 3;
    let per_row = usize::from(((w.saturating_sub(2) + gap) / (tile + gap)).max(1));
    let visible_rows = usize::from((body / tile_h).max(1));
    ui.per_row = per_row;
    ui.layout = Hit::Grid {
        top: top - 1,
        left: x0 + 1,
        tile,
        pitch: tile + gap,
        tile_h,
        label_h: img_rows + 2,
        per_row,
    };
    state.follow(state.cursor / per_row, visible_rows);

    let px = geo.px(tile, img_rows);
    let selection = ansi::selection();
    let first = state.scroll * per_row;
    for (i, entry) in state.entries().enumerate().skip(first).take(visible_rows * per_row) {
        let slot = i - first;
        let row = top + (slot / per_row) as u16 * tile_h;
        let col = x0 + 2 + (slot % per_row) as u16 * (tile + gap);
        if let Some(key) = ui.images.want(scope, &ctx.thumbs, entry, px) {
            placements.push(Placement { key, row, col, cols: tile, rows: img_rows });
        }

        let marked = state.is_marked(i, &entry.path);
        let label = format!("{}{}", if marked { "● " } else { "" }, entry.name);
        let label = fmt::ellipsize(&label, tile.into());
        let pad = usize::from(tile).saturating_sub(label.width());
        let (lpad, rpad) = (pad / 2, pad - pad / 2);
        let target = ui.drag.as_ref().and_then(|d| d.over.as_ref()) == Some(&entry.path);
        let hover = hover_bg();
        let bg = if i == state.cursor || target {
            selection.as_str()
        } else if ui.hovered == Some(i) {
            hover.as_str()
        } else {
            ""
        };
        write!(
            out,
            "\x1b[{};{col}H{bg}{:lpad$}{}{label}{}{bg}{:rpad$}{}",
            row + img_rows,
            "",
            fmt::name_style(entry),
            ansi::RESET,
            "",
            ansi::RESET
        )?;
        let summary = fmt::ellipsize(&ui.summary(entry, state.hidden), tile.into());
        let indent = usize::from(tile).saturating_sub(summary.width()) / 2;
        write!(
            out,
            "\x1b[{};{}H{}{summary}{}",
            row + img_rows + 1,
            usize::from(col) + indent,
            ansi::subtle(),
            ansi::RESET
        )?;
    }
    Ok(())
}

fn preview<'s>(
    out: &mut impl Write,
    state: &State,
    ui: &mut Ui,
    ctx: &'s Ctx,
    scope: &rayon::Scope<'s>,
    (x, y, width, height): (u16, u16, u16, u16),
    placements: &mut Vec<Placement>,
) -> io::Result<()> {
    if width < 8 || height < 2 {
        return Ok(());
    }
    let Some(entry) = state.current() else {
        return write!(out, "\x1b[{y};{x}H{}nothing here{}", ansi::subtle(), ansi::RESET);
    };
    let hero = preview::hero_rows(height);
    let thumb_px = ui.geo.px(width, hero);

    // Build the neighbours too, so the next step of the cursor is instant.
    for i in [state.cursor + 1, state.cursor.wrapping_sub(1), state.cursor + 2] {
        if let Some(next) = state.entries().nth(i) {
            ui.previews.want(scope, next, width, height, state.hidden, 0);
            if !preview::is_textual(next) {
                ui.images.want(scope, &ctx.thumbs, next, thumb_px);
            }
        }
    }

    let skip = if ui.peek.0 == entry.path { ui.peek.1 } else { 0 };
    let Some(found) = ui.previews.want(scope, entry, width, height, state.hidden, skip) else {
        // Still building: the name and kind, which are already known.
        let summary = ui.summary(entry, state.hidden);
        let lines = [
            format!("{}{}{}{}", ansi::BOLD, fmt::name_style(entry), entry.name, ansi::RESET),
            format!("{}{} · {summary}{}", ansi::subtle(), entry.kind_name(), ansi::RESET),
        ];
        return centered(out, &lines, x, y + 1, width);
    };
    if skip > found.skipped {
        ui.peek.1 = found.skipped;
    }

    // The top: a thumbnail, or a card with the code or the folder's contents.
    let textual = preview::is_textual(entry);
    // Two title rows, a gap, "Information" and the rows; just the titles if cramped.
    let table_rows = found.fields.len() as u16 + 2;
    let info_rows = if height >= table_rows + 14 { table_rows + 2 } else { 2 };
    let top = if textual {
        let room = height.saturating_sub(info_rows + 1).max(3);
        let lines = found.body.len().min(usize::from(room - 2)) as u16;
        card(out, &found.body[..usize::from(lines)], x, y, width)?;
        lines + 2
    } else {
        if let Some(key) = ui.images.want(scope, &ctx.thumbs, entry, thumb_px) {
            placements.push(Placement { key, row: y, col: x, cols: width, rows: hero });
        }
        hero
    };

    // Below: the name and kind centred under it, then Information.
    let mut row = y + top + 1;
    centered(out, &found.titles, x, row, width)?;
    if info_rows <= 2 {
        return Ok(());
    }
    row += 3;
    let (bold, subtle, reset) = (ansi::BOLD, ansi::subtle(), ansi::RESET);
    write!(out, "\x1b[{row};{x}H{bold}Information{reset}")?;
    // Finder's layout: the label on the left, the value flush right.
    for (label, value) in &found.fields {
        row += 1;
        if row >= y + height {
            break;
        }
        let room = usize::from(width).saturating_sub(label.len() + 2);
        let value = fmt::ellipsize(value, room);
        let col = x + width.saturating_sub(value.width() as u16);
        write!(out, "\x1b[{row};{x}H{subtle}{label}{reset}\x1b[{row};{col}H{value}")?;
    }
    Ok(())
}

/// Lines centred in a column `width` wide.
fn centered(out: &mut impl Write, lines: &[String], x: u16, y: u16, width: u16) -> io::Result<()> {
    for (i, line) in lines.iter().enumerate() {
        let w = fmt::visible_width(line) as u16;
        let col = x + width.saturating_sub(w) / 2;
        write!(out, "\x1b[{};{col}H{line}{}", y + i as u16, ansi::RESET)?;
    }
    Ok(())
}

/// A rounded card around `lines`, like a document page in Finder's preview.
fn card(out: &mut impl Write, lines: &[String], x: u16, y: u16, width: u16) -> io::Result<()> {
    let (muted, reset) = (ansi::fg(crate::ui::theme::get().muted), ansi::RESET);
    let rule = "─".repeat(usize::from(width.saturating_sub(2)));
    let right = x + width.saturating_sub(1);
    write!(out, "\x1b[{y};{x}H{muted}╭{rule}╮{reset}")?;
    for (i, line) in lines.iter().enumerate() {
        let row = y + 1 + i as u16;
        write!(
            out,
            "\x1b[{row};{x}H{muted}│{reset} {line}{reset}\x1b[{row};{right}H{muted}│{reset}"
        )?;
    }
    let bottom = y + 1 + lines.len() as u16;
    write!(out, "\x1b[{bottom};{x}H{muted}╰{rule}╯{reset}")
}

/// The last row: a prompt, a message, the actions for a selection, or the
/// status of the item under the cursor.
fn bottom(out: &mut impl Write, state: &State, ui: &mut Ui, w: u16, h: u16) -> io::Result<()> {
    let (subtle, accent, reset) = (ansi::subtle(), ansi::accent(), ansi::RESET);
    write!(out, "\x1b[{h};2H")?;
    let room = usize::from(w).saturating_sub(12);
    match &state.prompt {
        Some(Prompt::Filter(line)) => {
            return write!(out, "{accent}Filter:{reset} {}", line.draw(room));
        }
        Some(Prompt::Find { line, back, .. }) => {
            let mark = if *back { '?' } else { '/' };
            return write!(out, "{accent}{mark}{reset}{}", line.draw(room));
        }
        // The questions are asked in a dialog over the view.
        Some(Prompt::Trash | Prompt::Delete | Prompt::Drop(_)) => {
            return write!(out, "{subtle}y to go ahead · Esc to cancel{reset}");
        }
        _ => {}
    }
    if let Some(message) = &state.message {
        return write!(out, "{accent}{}{reset}", fmt::ellipsize(message, room + 8));
    }
    if (ui.selecting || !state.marked.is_empty()) && state.visual.is_none() {
        return actions(out, state, ui, w, h);
    }

    let narrow = w < NARROW;
    let mut right: Vec<(String, Option<Tap>)> = Vec::new();
    if let Some((clip, items)) = clipboard::peek() {
        let verb = if clip == Clip::Cut { "Move" } else { "Paste" };
        right.push((
            format!(" {verb} {} ", fmt::count(items, "item")),
            Some(Tap::Act(Action::Paste { force: false })),
        ));
    }
    if !narrow {
        if state.hidden {
            right.push(("hidden shown".into(), None));
        }
        if let Some(free) = available(&state.dir) {
            right.push((format!("{} available", fmt::size(free)), None));
        }
    }
    right.push((format!("{}/{}", (state.cursor + 1).min(state.len()), state.len()), None));
    let right_w: usize =
        right.iter().map(|(t, _)| t.width()).sum::<usize>() + 3 * (right.len() - 1);
    let mut x = w.saturating_sub(right_w as u16 + 1);
    // yazi's mode on the left: normal, or the visual range being (un)selected.
    let mut from = 2;
    if !narrow {
        let (mode, look) = match state.visual {
            Some(v) if v.unset => (" UNSET ", Look::Danger),
            Some(_) => (" VISUAL ", Look::On),
            None if !state.marked.is_empty() => (" SELECT ", Look::On),
            None => (" NORMAL ", Look::Plain),
        };
        write!(out, "{}{mode}{reset} ", button::style(look, false))?;
        from += mode.width() as u16 + 1;
        if let Some(v) = state.visual {
            let n = v.anchor.abs_diff(state.cursor) + 1;
            write!(out, "{accent}{} {reset}", fmt::count(n, "item"))?;
            from += fmt::count(n, "item").width() as u16 + 1;
        }
    }
    let left = state.current().map(|e| details(e, narrow)).unwrap_or_default();
    let left = fmt::ellipsize(&left, usize::from(x.saturating_sub(from + 1)));
    write!(out, "{subtle}{left}{reset}")?;
    for (i, (text, tap)) in right.into_iter().enumerate() {
        if i > 0 {
            write!(out, "\x1b[{h};{x}H{subtle} · {reset}")?;
            x += 3;
        }
        x += match tap {
            Some(tap) => button(out, ui, (h, x), &text, Look::Plain, tap)?,
            None => {
                write!(out, "\x1b[{h};{x}H{subtle}{text}{reset}")?;
                text.width() as u16
            }
        };
    }
    Ok(())
}

/// What the Columns view shows right of each name (yazi's line mode).
fn line_info(ui: &mut Ui, state: &State, entry: &Entry) -> String {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    match state.linemode {
        Linemode::Summary => ui.summary(entry, state.hidden),
        Linemode::Size if entry.is_dir() => ui.summary(entry, state.hidden),
        Linemode::Size => fmt::size(entry.len()),
        Linemode::Perms => entry
            .meta
            .as_ref()
            .map(|m| fmt::permissions(m.permissions().mode()))
            .unwrap_or_default(),
        Linemode::Modified => fmt::date(entry.modified()),
        Linemode::Owner => entry
            .meta
            .as_ref()
            .map(|m| crate::view::look::owner(m.uid(), m.gid()))
            .unwrap_or_default(),
        Linemode::None => String::new(),
    }
}

/// A floating window, like yazi's: a thin rounded border in the accent
/// colour over the terminal's own background, `title` set into the top edge
/// and `footer` into the bottom. `(x, y)` is its top-left cell and
/// `(width, height)` include the border.
pub(super) fn panel(
    out: &mut impl Write,
    ui: &mut Ui,
    (x, y, width, height): (u16, u16, u16, u16),
    (title, footer): (&str, &str),
    lines: &[String],
) -> io::Result<()> {
    const BG: &str = "\x1b[49m";
    let (edge, subtle, reset) = (ansi::accent(), ansi::subtle(), ansi::RESET);
    let inner = usize::from(width.saturating_sub(2));
    let edge_text = |text: &str| {
        let text = clip(text, inner.saturating_sub(4));
        if text.is_empty() {
            return ("─".repeat(inner), String::new());
        }
        let rule = "─".repeat(inner.saturating_sub(fmt::visible_width(&text) + 1));
        // One rule cell is kept back, to set the footer off from its corner.
        (rule, format!("{reset}{BG}{subtle}{text}{reset}{BG}{edge}"))
    };
    let (rule, title) = edge_text(title);
    let tail = if title.is_empty() { "" } else { "─" };
    write!(out, "\x1b[{y};{x}H{BG}{edge}╭{title}{rule}{tail}╮{reset}")?;
    for row in 1..height.saturating_sub(1) {
        let line = lines.get(usize::from(row - 1)).map_or("", String::as_str);
        let text = clip(line, inner.saturating_sub(2));
        let pad = inner.saturating_sub(2 + fmt::visible_width(&text));
        let text = text.replace(reset, &format!("{reset}{BG}"));
        write!(
            out,
            "\x1b[{};{x}H{BG}{edge}│{reset}{BG} {text}{:pad$} {edge}│{reset}",
            y + row,
            ""
        )?;
    }
    let (rule, footer) = edge_text(footer);
    let bottom = y + height.saturating_sub(1);
    let tail = if footer.is_empty() { "" } else { "─" };
    write!(out, "\x1b[{bottom};{x}H{BG}{edge}╰{rule}{footer}{tail}╯{reset}")?;
    ui.cover.push((y, x, height, width));
    Ok(())
}

/// A key drawn as a small keycap, in the theme's accent.
fn keycap(label: &str) -> String {
    format!("{} {label} {}", button::style(Look::On, false), ansi::RESET)
}

/// Text prompts float in a box under the toolbar; filter, find and the
/// yes-or-no questions stay on the status row.
fn input(out: &mut impl Write, state: &State, ui: &mut Ui, w: u16, top: u16) -> io::Result<()> {
    let Some(prompt) = &state.prompt else { return Ok(()) };
    let files = || {
        let n = state.targets().len();
        format!("$@ is {}, $1 the first", fmt::count(n, "selected file"))
    };
    let (title, hint): (String, String) = match prompt {
        Prompt::Rename(_) => ("Rename".into(), "Enter renames · Esc cancels".into()),
        Prompt::Create(_) => ("New file".into(), "end with / to make a folder".into()),
        Prompt::Shell { block: false, .. } => ("Shell".into(), files()),
        Prompt::Shell { block: true, .. } => ("Shell, then wait".into(), files()),
        Prompt::OpenWith(_) => ("Open with".into(), "the selected files go last".into()),
        Prompt::Cd(_) => ("Go to".into(), "Tab completes · ~ is home".into()),
        Prompt::Jump(line) => {
            let best = ui
                .jumps
                .as_deref()
                .filter(|_| !line.text.is_empty())
                .and_then(|log| super::jump_to(log, &line.text, &state.dir));
            let hint = match best {
                Some(dir) => format!("→ {}", crate::fs::pretty(Path::new(&dir))),
                None if line.text.is_empty() => "type part of a folder's name".into(),
                None => "no match".into(),
            };
            ("Jump".into(), hint)
        }
        Prompt::Search { content, .. } => {
            let what = if *content { "Search contents" } else { "Search names" };
            (what.into(), format!("below {}", crate::fs::pretty(&state.dir)))
        }
        _ => return Ok(()),
    };
    let Some(line) = prompt.line() else { return Ok(()) };
    // Right under the file it is about, as wide as its row; else under the toolbar.
    let (x, y, width) = match anchor(state, ui) {
        Some((row, col, cols)) => {
            let width = cols.clamp(36.min(w), 72.min(w));
            let x = col.min(w.saturating_sub(width) + 1).max(1);
            let below = row + 3 < ui.geo.rows;
            (x, if below { row + 1 } else { row.saturating_sub(3).max(top + 1) }, width)
        }
        None => {
            let width = w.saturating_sub(4).min(64);
            ((w - width) / 2 + 1, top + 1, width)
        }
    };
    let inner = usize::from(width).saturating_sub(4);
    let hint = fmt::ellipsize(&hint, inner.saturating_sub(4));
    panel(out, ui, (x, y, width, 3), (&format!("{title}:"), &hint), &[line.draw(inner)])
}

/// After the first key of a chord: what can follow, like yazi's which-key.
/// After the first key of a chord: a card in the middle of the view with
/// what can follow, each key a keycap beside what it does.
fn which_key(out: &mut impl Write, ui: &mut Ui, w: u16, (top, body): (u16, u16)) -> io::Result<()> {
    if ui.pending.is_empty() {
        return Ok(());
    }
    let next = keys::next(&ui.pending);
    let key_w = next.iter().map(|(k, _)| keys::label(*k).width()).max().unwrap_or(1) + 2;
    let desc_w = next.iter().map(|(_, d)| d.width()).max().unwrap_or(0);
    let gutter = 4;
    let cell_w = key_w + 2 + desc_w;
    // Two columns once a list gets long, if the window has room for them.
    let fits = usize::from(w.saturating_sub(8)) / (cell_w + gutter);
    let columns = if next.len() > 6 { fits.clamp(1, 2) } else { 1 };
    let rows = next.len().div_ceil(columns);
    let mut lines = vec![String::new()];
    for r in 0..rows {
        let mut line = " ".to_owned();
        // Down the columns first, so a key and its capital (,m ,M) sit together.
        for c in 0..columns {
            let Some((key, desc)) = next.get(c * rows + r) else { continue };
            let label = keys::label(*key);
            let pad = key_w - (label.width() + 2);
            let gap = if c > 0 { gutter } else { 0 };
            let fill = desc_w - desc.width();
            line.push_str(&format!("{:gap$}{:pad$}{}  {desc}{:fill$}", "", "", keycap(&label), ""));
        }
        lines.push(line);
    }
    lines.push(String::new());

    let content = columns * cell_w + (columns - 1) * gutter;
    let width = (content as u16 + 6).max(24).min(w.saturating_sub(2));
    let height = (lines.len() as u16 + 2).min(body);
    let x = (w - width) / 2 + 1;
    let y = top + body.saturating_sub(height) / 2;
    let chord = keycap(&keys::chord(&ui.pending));
    let title = match keys::section(&ui.pending) {
        Some(section) => format!("{chord} {section}"),
        None => chord,
    };
    panel(out, ui, (x, y, width, height), (&title, "Esc cancels"), &lines)
}

/// The spot card (Tab): everything known about the file, over the view.
fn spot<'s>(
    out: &mut impl Write,
    state: &State,
    ui: &mut Ui,
    scope: &rayon::Scope<'s>,
    (w, top, body): (u16, u16, u16),
) -> io::Result<()> {
    if !ui.spot {
        return Ok(());
    }
    let Some(entry) = state.current() else { return Ok(()) };
    let (subtle, bold, reset) = (ansi::subtle(), ansi::BOLD, ansi::RESET);
    let mut fields = vec![
        ("Kind", entry.kind_name().to_string()),
        (
            "Size",
            if entry.is_dir() { ui.summary(entry, state.hidden) } else { fmt::size(entry.len()) },
        ),
        ("Path", entry.path.display().to_string()),
    ];
    match ui.previews.want(scope, entry, 40, 8, state.hidden, 0) {
        Some(found) => fields.extend(found.fields.iter().cloned()),
        None => fields.push(("", "…".into())),
    }
    let width = w.saturating_sub(4).min(76);
    let room = usize::from(width).saturating_sub(4);
    let label_w = fields.iter().map(|(l, _)| l.len()).max().unwrap_or(0);
    let name = fmt::ellipsize(&entry.name, room);
    let mut lines = vec![format!("{bold}{}{name}{reset}", fmt::name_style(entry)), String::new()];
    for (label, value) in fields {
        let value = fmt::ellipsize(&value, room.saturating_sub(label_w + 2));
        lines.push(format!("{subtle}{label:<label_w$}{reset}  {value}"));
    }
    lines.push(String::new());
    let height = (lines.len() as u16 + 2).min(body);
    let x = (w - width) / 2 + 1;
    let y = top + body.saturating_sub(height) / 3;
    panel(out, ui, (x, y, width, height), ("Spot", "Tab or Esc closes · j k move"), &lines)
}

/// Every key, by section, over the whole screen.
fn help(out: &mut impl Write, ui: &mut Ui, w: u16, h: u16) -> io::Result<()> {
    let Some(help) = &ui.help else { return Ok(()) };
    let (subtle, accent, bold, reset) = (ansi::subtle(), ansi::accent(), ansi::BOLD, ansi::RESET);
    let query = help.query.text.to_lowercase();
    let mut rows = Vec::new();
    for section in keys::KEYMAP {
        let mut binds = Vec::new();
        for bind in section.binds.iter().filter(|b| !b.desc.is_empty()) {
            let keys: Vec<String> = bind.keys.iter().map(|k| keys::chord(k)).collect();
            let keys = keys.join(" ");
            if query.is_empty()
                || keys.to_lowercase().contains(&query)
                || bind.desc.to_lowercase().contains(&query)
            {
                binds.push(format!("  {accent}{keys:<16}{reset} {}", bind.desc));
            }
        }
        if !binds.is_empty() {
            if !rows.is_empty() {
                rows.push(String::new());
            }
            rows.push(format!("{bold}{}{reset}", section.title));
            rows.extend(binds);
        }
    }
    let width = w.saturating_sub(4).min(72);
    let height = h.saturating_sub(4).max(6);
    let room = usize::from(height).saturating_sub(4);
    let last = rows.len().saturating_sub(room);
    let scroll = help.scroll.min(last);
    let footer = if help.typing {
        format!("{accent}/{reset}{}", help.query.draw(usize::from(width) - 8))
    } else if !help.query.text.is_empty() {
        format!("{subtle}filtered by “{}” · Esc clears{reset}", help.query.text)
    } else {
        let at = (scroll * 100).checked_div(last).map(|p| format!(" · {p}%")).unwrap_or_default();
        format!("{subtle}j k scroll · / filter · Esc closes{at}{reset}")
    };
    let mut lines: Vec<String> = rows.into_iter().skip(scroll).take(room).collect();
    lines.resize(room, String::new());
    if let Some(help) = &mut ui.help {
        help.scroll = scroll;
    }
    let x = (w - width) / 2 + 1;
    panel(out, ui, (x, 2, width, height), ("Keys", &footer), &lines)
}

/// What to do with the selection, as buttons big enough for a thumb. The
/// least important go first when the row is short.
fn actions(out: &mut impl Write, state: &State, ui: &mut Ui, w: u16, h: u16) -> io::Result<()> {
    let n = state.marked.len();
    let (subtle, reset) = (ansi::subtle(), ansi::RESET);
    let mut wanted: Vec<(&str, Action)> = vec![(" Copy ", Action::Yank), (" Cut ", Action::Cut)];
    if clipboard::peek().is_some() {
        wanted.push((" Paste ", Action::Paste { force: false }));
    }
    if n == 1 {
        wanted.push((" Rename ", Action::Rename));
    }
    wanted.push((" Trash ", Action::Trash));
    wanted.push((" All ", Action::MarkAll));
    let done = if ui.selecting { " Done " } else { " Clear " };
    let count = if n == 0 { "Tap items to select".to_owned() } else { format!("{n} selected") };
    let width = |list: &[(&str, Action)]| list.iter().map(|(l, _)| l.width() + 1).sum::<usize>();
    let room = usize::from(w).saturating_sub(done.width() + 3);
    // Drop All, then Rename, then Paste, until the buttons fit.
    for drop in [" All ", " Rename ", " Paste "] {
        if width(&wanted) <= room {
            break;
        }
        wanted.retain(|(l, _)| *l != drop);
    }

    let mut x = 2;
    x += button(out, ui, (h, x), done, Look::On, Tap::Done)? + 1;
    let start = w.saturating_sub(width(&wanted) as u16);
    if usize::from(start.saturating_sub(x)) > count.width() + 1 {
        write!(out, "\x1b[{h};{}H{subtle}{count}{reset}", x + 1)?;
    }
    let mut x = start;
    for (label, action) in wanted {
        let look = if action == Action::Trash { Look::Danger } else { Look::Plain };
        x += button(out, ui, (h, x), label, look, Tap::Act(action))? + 1;
    }
    Ok(())
}

/// Free space on the disk holding `dir`, like Finder's status bar.
fn available(dir: &std::path::Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(dir).ok()?;
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

fn details(entry: &Entry, short: bool) -> String {
    use std::os::unix::fs::PermissionsExt;
    if short {
        return format!("{}  {}", entry.kind_name(), fmt::size(entry.len()));
    }
    let perms =
        entry.meta.as_ref().map(|m| fmt::permissions(m.permissions().mode())).unwrap_or_default();
    format!(
        "{perms}  {}  {}  {}",
        entry.kind_name(),
        fmt::size(entry.len()),
        fmt::date(entry.modified())
    )
}

/// Cut styled text at `max` columns from the right, keeping its escape
/// sequences whole (`fmt::ellipsize` is for plain names).
fn clip(text: &str, max: usize) -> String {
    if fmt::visible_width(text) <= max {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut used = 0;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            out.push(c);
            for c in chars.by_ref() {
                out.push(c);
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        let w = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + w + 1 > max {
            break;
        }
        used += w;
        out.push(c);
    }
    out.push('…');
    out.push_str(ansi::RESET);
    out
}

/// A row's little icon: the real thing for pictures, videos and PDFs, a
/// glyph in mini.icons' style for the rest (crisper at this size), or a
/// thumbnail for everything when the font has no icons.
fn row_icon<'s>(
    out: &mut impl Write,
    ui: &mut Ui,
    (ctx, scope): (&'s Ctx, &rayon::Scope<'s>),
    entry: &Entry,
    (row, col): (u16, u16),
    bg: &str,
    placements: &mut Vec<Placement>,
) -> io::Result<()> {
    let visual = matches!(entry.kind(), Kind::Image | Kind::Vector | Kind::Video | Kind::Pdf);
    if icons::on() && !visual {
        let (glyph, color) = icons::glyph(entry);
        return write!(out, "\x1b[{row};{col}H{bg}{}{glyph}{}", ansi::fg(color), ansi::RESET);
    }
    if let Some(key) = ui.images.want(scope, &ctx.thumbs, entry, ui.geo.px(2, 1)) {
        placements.push(Placement { key, row, col, cols: 2, rows: 1 });
    }
    Ok(())
}

/// The row or tile under the pointer: the background nudged towards the accent.
fn hover_bg() -> String {
    ansi::tint(crate::ui::theme::get().blue, 0.1)
}

/// Where the file under the cursor is drawn: its last row, first column and
/// width (1-based), for popups that belong to it, like rename.
fn anchor(state: &State, ui: &Ui) -> Option<(u16, u16, u16)> {
    let cursor = state.cursor;
    match ui.layout {
        Hit::List { left, width, top, height } => {
            let at = u16::try_from(cursor.checked_sub(state.scroll)?).ok()?;
            (at < height).then_some((top + 1 + at, left + 3, width.saturating_sub(2)))
        }
        Hit::Grid { top, left, tile, pitch, tile_h, per_row, .. } => {
            let slot = cursor.checked_sub(state.scroll * per_row)?;
            let (r, c) = (u16::try_from(slot / per_row).ok()?, (slot % per_row) as u16);
            let row = top + 1 + r * tile_h + tile_h - 1;
            (row < ui.geo.rows).then_some((row, left + 1 + c * pitch, tile.max(36)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_styled_text_on_the_right() {
        let styled = format!("{}key{} a long description", ansi::BOLD, ansi::RESET);
        let cut = clip(&styled, 10);
        assert_eq!(fmt::visible_width(&cut), 10);
        assert!(cut.starts_with(ansi::BOLD) && cut.contains("key"));
        assert_eq!(clip("short", 10), "short");
    }
}
