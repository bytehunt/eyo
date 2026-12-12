//! Finder's sidebar: favourite folders, the places files live (the disk,
//! the Trash, mounted drives) and the folders visited most, each a click away.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use unicode_width::UnicodeWidthStr;

use super::{Tap, Ui};
use crate::ui::button::{self, Look};
use crate::ui::theme::{self, ansi};
use crate::ui::{fmt, icons};

/// Columns the sidebar takes, its edge included.
pub const WIDTH: u16 = 24;
/// Narrower windows keep their room for the files.
pub const MIN_COLS: u16 = 110;
/// How many of the most visited folders it lists.
const RECENT: usize = 5;

pub struct Place {
    pub label: String,
    /// A Nerd Font glyph, and a plain one for fonts without them.
    pub glyph: (char, char),
    pub path: PathBuf,
}

pub struct Section {
    pub title: &'static str,
    pub places: Vec<Place>,
}

/// Everything the sidebar lists, looked up once: folders that don't exist
/// on this machine are left out.
pub fn sections() -> Vec<Section> {
    let home = std::env::home_dir();
    let mut favorites = Vec::new();
    if let Some(home) = &home {
        favorites.push(place("Home", ('\u{f02dc}', '⌂'), home.clone()));
        let named: [(&str, &[&str], (char, char)); 6] = [
            ("Desktop", &["Desktop"], ('\u{f0379}', '▭')),
            ("Documents", &["Documents"], ('\u{f0219}', '▤')),
            ("Downloads", &["Downloads"], ('\u{f024d}', '↓')),
            ("Pictures", &["Pictures"], ('\u{f024f}', '▣')),
            ("Music", &["Music"], ('\u{f1359}', '♪')),
            ("Videos", &["Videos", "Movies"], ('\u{f0567}', '▶')),
        ];
        for (label, dirs, glyph) in named {
            if let Some(dir) = dirs.iter().map(|d| home.join(d)).find(|d| d.is_dir()) {
                favorites.push(place(label, glyph, dir));
            }
        }
    }

    let mut places = vec![place("Computer", ('\u{f02ca}', '◆'), PathBuf::from("/"))];
    if let Some(trash) = trash(home.as_deref()) {
        places.push(place("Trash", ('\u{f0a7a}', '♻'), trash));
    }
    places.extend(volumes().into_iter().map(|dir| {
        let label = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        place(&label, ('\u{f0553}', '⏏'), dir)
    }));

    let taken: Vec<PathBuf> = favorites.iter().chain(&places).map(|p| p.path.clone()).collect();
    let recent = recent(&taken)
        .into_iter()
        .map(|dir| {
            let label = dir
                .file_name()
                .map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into_owned());
            place(&label, ('\u{f0150}', '◷'), dir)
        })
        .collect();

    [("Favorites", favorites), ("Locations", places), ("Recent", recent)]
        .into_iter()
        .filter(|(_, places)| !places.is_empty())
        .map(|(title, places)| Section { title, places })
        .collect()
}

fn place(label: &str, glyph: (char, char), path: PathBuf) -> Place {
    Place { label: label.to_owned(), glyph, path }
}

/// Where trashed files go: the freedesktop folder, or macOS's.
fn trash(home: Option<&Path>) -> Option<PathBuf> {
    let home = home?;
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    [data.join("Trash/files"), home.join(".Trash")].into_iter().find(|p| p.is_dir())
}

/// Mounted drives: macOS's /Volumes (but not the system disk), and where
/// Linux desktops mount removable media.
fn volumes() -> Vec<PathBuf> {
    let user = std::env::var("USER").unwrap_or_default();
    let roots = [
        PathBuf::from("/Volumes"),
        Path::new("/run/media").join(&user),
        Path::new("/media").join(&user),
    ];
    let mut found: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| std::fs::read_dir(root).ok())
        .flatten()
        .filter_map(Result::ok)
        .map(|d| d.path())
        // macOS lists the startup disk as a link back to /.
        .filter(|p| p.is_dir() && !p.is_symlink())
        .collect();
    found.sort();
    found
}

/// The most visited folders from `eyo jump`'s log, not already listed.
fn recent(taken: &[PathBuf]) -> Vec<PathBuf> {
    let Ok(log) = crate::jump::load() else { return Vec::new() };
    let dirs = crate::jump::fold(&log);
    crate::jump::matches(&dirs, &[], crate::jump::now())
        .into_iter()
        .map(|hit| PathBuf::from(hit.dir.path))
        .filter(|p| !taken.contains(p) && p.is_dir())
        .take(RECENT)
        .collect()
}

/// Whether there is room for the sidebar, and it's wanted.
pub fn shown(ui: &Ui) -> bool {
    ui.sidebar && ui.geo.cols >= MIN_COLS
}

/// Draw it down the left from `top`, `body` rows tall. The folder we're in
/// is lit; every row is a button.
pub fn draw(
    out: &mut impl Write,
    ui: &mut Ui,
    here: &Path,
    (top, body): (u16, u16),
) -> io::Result<()> {
    let sections = ui.places.get_or_insert_with(sections);
    let (bold, subtle, reset) = (ansi::BOLD, ansi::subtle(), ansi::RESET);
    let inner = usize::from(WIDTH - 2);
    let mut rows: Vec<(String, Option<PathBuf>)> = Vec::new();
    for (i, section) in sections.iter().enumerate() {
        if i > 0 {
            rows.push((String::new(), None));
        }
        rows.push((format!(" {bold}{subtle}{}{reset}", section.title), None));
        for place in &section.places {
            rows.push((place.label.clone(), Some(place.path.clone())));
        }
    }
    let glyphs: Vec<(char, char)> =
        sections.iter().flat_map(|s| s.places.iter().map(|p| p.glyph)).collect();
    let mut glyph = glyphs.into_iter();

    let t = theme::get();
    let lit = ansi::selection();
    let mut buttons = Vec::new();
    for (n, (label, path)) in rows.into_iter().enumerate().take(usize::from(body)) {
        let row = top + n as u16;
        let Some(path) = path else {
            write!(out, "\x1b[{row};1H{label}")?;
            continue;
        };
        let (nerd, plain) = glyph.next().unwrap_or(('•', '•'));
        let mark = if icons::on() { nerd } else { plain };
        let current = path == here;
        // A place under a drag that would take the files lights up too.
        let target = ui.drag.as_ref().and_then(|d| d.over.as_ref()) == Some(&path);
        let hot = button::over(ui.hover, row - 1, 0, WIDTH - 1);
        let bg = if current || target {
            lit.clone()
        } else if hot {
            button::style(Look::Quiet, true)
        } else {
            String::new()
        };
        let (icon, text) = if current {
            (format!("{bold}{}", ansi::fg(t.blue)), format!("{bold}{}", ansi::fg(t.fg)))
        } else {
            (ansi::fg(t.blue), String::new())
        };
        let name = fmt::ellipsize(&label, inner.saturating_sub(5));
        let pad = inner.saturating_sub(4 + name.width());
        write!(
            out,
            "\x1b[{row};2H{bg}  {icon}{mark}{reset}{bg} {text}{name}{reset}{bg}{:pad$}{reset}",
            ""
        )?;
        buttons.push((row - 1, 0, WIDTH - 1, Tap::Go(path)));
    }
    ui.buttons.extend(buttons);
    // The edge between the sidebar and the files.
    let edge = WIDTH;
    for row in top..top + body {
        write!(out, "\x1b[{row};{edge}H{}│{reset}", ansi::DIM)?;
    }
    Ok(())
}
