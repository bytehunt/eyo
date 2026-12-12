//! Dragging inside the window, as in a desktop file manager: files dropped
//! on a folder (in the list, the sidebar, the path or the parent column)
//! move there, or are copied with Ctrl or Alt held; a drag in select mode
//! sweeps over a range of files instead.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crossterm::event::{KeyModifiers, MouseEvent};
use unicode_width::UnicodeWidthStr;

use super::state::{Clip, State};
use super::{Tap, Ui, ops};
use crate::ui::button::{self, Look};
use crate::ui::{ansi, fmt};

#[derive(Default)]
pub struct Drag {
    pub paths: Vec<PathBuf>,
    /// The folder under the pointer that would take them.
    pub over: Option<PathBuf>,
    /// Where the pointer is, 0-based.
    pub at: (u16, u16),
    pub copy: bool,
}

/// Start dragging what the press landed on: the whole selection when it is
/// part of it, else just that file.
pub fn start(state: &State, grabbed: usize, m: &MouseEvent) -> Option<Drag> {
    let entry = state.entries().nth(grabbed)?;
    let paths = if state.marked.contains(&entry.path) {
        state.marked.iter().cloned().collect()
    } else {
        vec![entry.path.clone()]
    };
    Some(Drag { paths, over: None, at: (m.row, m.column), copy: false })
}

/// Follow the pointer: what folder it is over, and whether it copies.
pub fn follow(drag: &mut Drag, ui: &Ui, state: &State, m: &MouseEvent) {
    drag.at = (m.row, m.column);
    drag.copy = m.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    let (row, col) = (m.row, m.column);
    let folder = ui
        .entry_at(row, col, state.scroll, state.len())
        .and_then(|i| state.entries().nth(i))
        .filter(|e| e.is_dir())
        .map(|e| e.path.clone())
        .or_else(|| match ui.button_at(row, col) {
            Some(Tap::Go(dir)) => Some(dir),
            _ => None,
        })
        .or_else(|| ui.crumb_at(row, col));
    // Not onto itself, nor into a folder it is already in.
    drag.over = folder
        .filter(|dir| !drag.paths.iter().any(|p| p == dir || p.parent() == Some(dir.as_path())));
}

/// Let go: move or copy into the folder under the pointer; what to tell.
pub fn finish(drag: Drag) -> Option<io::Result<String>> {
    let dir = drag.over?;
    let (clip, verb) = if drag.copy { (Clip::Copy, "Copied") } else { (Clip::Cut, "Moved") };
    Some(
        ops::paste(clip, &drag.paths, &dir)
            .map(|n| format!("{verb} {} to {}", fmt::count(n, "item"), name(&dir))),
    )
}

fn name(dir: &Path) -> String {
    dir.file_name().map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into())
}

/// A badge by the pointer saying what letting go will do.
pub fn badge(out: &mut impl Write, ui: &mut Ui) -> io::Result<()> {
    let Some(drag) = &ui.drag else { return Ok(()) };
    let n = fmt::count(drag.paths.len(), "item");
    let (text, look) = match &drag.over {
        Some(dir) if drag.copy => (format!(" ⧉ Copy {n} to {} ", name(dir)), Look::On),
        Some(dir) => (format!(" ⇣ Move {n} to {} ", name(dir)), Look::On),
        None => (format!(" ⇣ {n} "), Look::Plain),
    };
    let (cols, rows) = (ui.geo.cols, ui.geo.rows);
    let width = text.width() as u16;
    let row = (drag.at.0 + 2).min(rows.saturating_sub(1)).max(1);
    let col = (drag.at.1 + 3).min(cols.saturating_sub(width)).max(1);
    write!(out, "\x1b[{row};{col}H{}{text}{}", button::style(look, false), ansi::RESET)?;
    ui.cover.push((row, col, 1, width));
    Ok(())
}

/// Select mode's sweep: the files from `anchor` to `to`, and no others.
pub fn sweep(state: &mut State, anchor: usize, to: usize) {
    let (from, to) = (anchor.min(to), anchor.max(to));
    let paths: Vec<PathBuf> =
        state.entries().skip(from).take(to - from + 1).map(|e| e.path.clone()).collect();
    state.marked.clear();
    state.marked.extend(paths);
    state.cursor = to;
}
