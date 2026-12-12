//! The right-click menu and the yes-or-no dialogs: floating windows with
//! real buttons, driven by the pointer or the keys.

use std::io::{self, Write};

use unicode_width::UnicodeWidthStr;

use super::keys::{self, Action, CopyWhat};
use super::state::{Prompt, State};
use super::{Tap, Ui, clipboard};
use crate::fs::archive;
use crate::ui::button::{self, Look};
use crate::ui::{ansi, fmt};

/// One row of a menu: what it says, what it does, and whether it's the
/// dangerous kind (drawn in red). `None` rows are separators.
pub type Item = Option<(String, Action, bool)>;

pub struct Menu {
    /// Top-left cell, 1-based, where it was opened.
    pub at: (u16, u16),
    pub items: Vec<Item>,
    /// The row the keys have picked.
    pub pick: Option<usize>,
}

impl Menu {
    /// What can be done with the file under the cursor (or the selection).
    pub fn for_entry(state: &State, at: (u16, u16)) -> Option<Self> {
        let entry = state.current()?;
        let many = state.targets().len() > 1;
        let mut items = vec![item("Open", Action::Enter)];
        if entry.is_dir() {
            items.push(item("Open in New Tab", Action::NewTab));
        } else {
            items.push(item("Open With…", Action::OpenWith));
        }
        if archive::is_archive(&entry.path) {
            items.push(item("Extract Here", Action::Extract));
        }
        items.extend([
            None,
            item("Get Info", Action::Spot),
            item(if many { "Rename All…" } else { "Rename…" }, Action::Rename),
            None,
            item("Copy", Action::Yank),
            item("Cut", Action::Cut),
        ]);
        if clipboard::peek().is_some() {
            items.push(item("Paste", Action::Paste { force: false }));
        }
        items.extend([
            item("Copy Path", Action::Copy(CopyWhat::Path)),
            item("Copy Name", Action::Copy(CopyWhat::Name)),
            None,
            danger("Move to Trash", Action::Trash),
            danger("Delete Permanently…", Action::Delete),
        ]);
        Some(Self { at, items, pick: None })
    }

    /// What can be done in the folder itself, from a click on empty space.
    pub fn for_folder(hidden: bool, at: (u16, u16)) -> Self {
        let mut items = vec![item("New File or Folder…", Action::Create)];
        if clipboard::peek().is_some() {
            items.push(item("Paste", Action::Paste { force: false }));
        }
        items.extend([
            None,
            item(if hidden { "Hide Hidden Files" } else { "Show Hidden Files" }, Action::Hidden),
            item("Next View", Action::View),
            item("Sort By Next", Action::Sort),
            item("Select All", Action::MarkAll),
            None,
            item("Copy Folder Path", Action::Copy(CopyWhat::Dir)),
            item("Search Here…", Action::Search { content: false }),
            item("Reload", Action::Reload),
        ]);
        Self { at, items, pick: None }
    }

    /// Move the keyboard pick by `by` rows, over the separators.
    pub fn step(&mut self, by: isize) {
        let n = self.items.len() as isize;
        let mut at = self.pick.map_or(if by > 0 { -1 } else { n }, |p| p as isize);
        for _ in 0..n {
            at = (at + by).rem_euclid(n);
            if self.items[at as usize].is_some() {
                self.pick = Some(at as usize);
                return;
            }
        }
    }

    pub fn action(&self, i: usize) -> Option<Action> {
        self.items.get(i)?.as_ref().map(|(_, a, _)| *a)
    }
}

/// Draw the open menu where it was opened, kept on screen.
pub fn draw(out: &mut impl Write, ui: &mut Ui) -> io::Result<()> {
    let Some(menu) = &ui.menu else { return Ok(()) };
    let (subtle, red, bold, reset) =
        (ansi::subtle(), ansi::fg(crate::ui::theme::get().red), ansi::BOLD, ansi::RESET);
    let rows: Vec<(String, String, bool)> = menu
        .items
        .iter()
        .map(|item| match item {
            Some((label, action, danger)) => {
                let key = if *action == Action::Enter {
                    "↵".into()
                } else {
                    keys::hint(*action).unwrap_or_default()
                };
                (label.clone(), key, *danger)
            }
            None => (String::new(), String::new(), false),
        })
        .collect();
    let label_w = rows.iter().map(|(l, ..)| l.width()).max().unwrap_or(0);
    let key_w = rows.iter().map(|(_, k, _)| k.width()).max().unwrap_or(0);
    let inner = label_w + 4 + key_w;
    let width = inner as u16 + 4;
    let height = rows.len() as u16 + 2;
    let (cols, lines) = (ui.geo.cols, ui.geo.rows);
    let x = menu.at.1.min(cols.saturating_sub(width) + 1).max(1);
    // Below the pointer when it fits, else above it.
    let y = if menu.at.0 + height <= lines {
        menu.at.0
    } else {
        menu.at.0.saturating_sub(height).max(1)
    };
    let lit = ansi::selection();
    let mut buttons = Vec::new();
    let mut text = Vec::new();
    for (i, (label, key, danger)) in rows.iter().enumerate() {
        let row = y + 1 + i as u16;
        if label.is_empty() {
            text.push(format!("{subtle}{}{reset}", "─".repeat(inner)));
            continue;
        }
        let hot = button::over(ui.hover, row - 1, x, x + width - 2) || menu.pick == Some(i);
        let bg = if hot { lit.as_str() } else { "" };
        let fg = if *danger { red.as_str() } else { "" };
        let weight = if hot { bold } else { "" };
        let gap = inner - label.width() - key.width();
        text.push(format!("{bg}{weight}{fg}{label}{reset}{bg}{:gap$}{subtle}{key}{reset}", ""));
        buttons.push((row - 1, x, x + width - 2, Tap::Menu(i)));
    }
    super::draw::panel(out, ui, (x, y, width, height), ("", ""), &text)?;
    ui.buttons.extend(buttons);
    Ok(())
}

/// The yes-or-no questions as a window in the middle, with its buttons:
/// Cancel, and the thing itself.
pub fn dialog(out: &mut impl Write, state: &State, ui: &mut Ui) -> io::Result<()> {
    let (title, question, yes, look) = match &state.prompt {
        Some(Prompt::Trash) => {
            let n = state.targets().len();
            let q = format!("Move {} to the Trash?", fmt::count(n, "item"));
            ("Move to Trash", q, "Move to Trash", Look::On)
        }
        Some(Prompt::Delete) => {
            let n = state.targets().len();
            let q = format!("Delete {} for good?", fmt::count(n, "item"));
            ("Delete", q, "Delete", Look::Danger)
        }
        Some(Prompt::Drop(paths)) => {
            let q = format!("Copy {} dropped here?", fmt::count(paths.len(), "item"));
            ("Drop", q, "Copy Here", Look::On)
        }
        _ => return Ok(()),
    };
    let names: Vec<String> = match &state.prompt {
        Some(Prompt::Drop(paths)) => paths
            .iter()
            .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
            .collect(),
        _ => state
            .targets()
            .iter()
            .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
            .collect(),
    };
    let (bold, subtle, reset) = (ansi::BOLD, ansi::subtle(), ansi::RESET);
    let (w, h) = (ui.geo.cols, ui.geo.rows);
    let width = w.saturating_sub(4).min(56);
    let inner = usize::from(width).saturating_sub(4);
    let mut lines = vec![String::new(), format!("{bold}{question}{reset}")];
    for name in names.iter().take(3) {
        lines.push(format!("{subtle}  {}{reset}", fmt::ellipsize(name, inner - 2)));
    }
    if names.len() > 3 {
        lines.push(format!("{subtle}  and {} more{reset}", names.len() - 3));
    }
    if matches!(state.prompt, Some(Prompt::Delete)) {
        lines.push(String::new());
        lines.push(format!("{subtle}This can't be undone.{reset}"));
    }
    lines.push(String::new());
    lines.push(String::new()); // the buttons' row
    let height = lines.len() as u16 + 2;
    let x = (w - width) / 2 + 1;
    let y = (h.saturating_sub(height)) / 2 + 1;
    super::draw::panel(
        out,
        ui,
        (x, y, width, height),
        (
            title,
            if look == Look::Danger {
                "y deletes · Esc cancels"
            } else {
                "Enter or y · Esc cancels"
            },
        ),
        &lines,
    )?;

    // The buttons, right-aligned like a desktop dialog's.
    let row = y + height - 2;
    let (no, yes) = (" Cancel ".to_owned(), format!(" {yes} "));
    let right = x + width - 2;
    let yes_x = right - yes.width() as u16;
    let no_x = yes_x - 2 - no.width() as u16;
    for (label, col, look, tap) in
        [(&no, no_x, Look::Plain, Tap::Answer(false)), (&yes, yes_x, look, Tap::Answer(true))]
    {
        let end = col - 1 + label.width() as u16;
        let style = button::style(look, button::over(ui.hover, row - 1, col - 1, end));
        write!(out, "\x1b[{row};{col}H{style}{label}{reset}")?;
        ui.buttons.push((row - 1, col - 1, end, tap));
    }
    Ok(())
}

fn item(label: &str, action: Action) -> Item {
    Some((label.into(), action, false))
}

/// A row that destroys something, drawn in red.
fn danger(label: &str, action: Action) -> Item {
    Some((label.into(), action, true))
}

#[cfg(test)]
mod tests {
    use super::{Action, Menu, item};

    #[test]
    fn keys_skip_the_separators_and_wrap() {
        let mut menu = Menu {
            at: (1, 1),
            items: vec![item("a", Action::Open), None, item("b", Action::Rename)],
            pick: None,
        };
        menu.step(1);
        assert_eq!(menu.pick, Some(0));
        menu.step(1);
        assert_eq!(menu.pick, Some(2));
        menu.step(1);
        assert_eq!(menu.pick, Some(0));
        menu.step(-1);
        assert_eq!(menu.action(menu.pick.unwrap()), Some(Action::Rename));
    }
}
