//! yazi's keymap, as one table: lookup, the which-key popup and the help
//! screen all read it, so they never disagree.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::fs::SortKey;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linemode {
    /// Sizes and item counts, the default.
    Summary,
    Size,
    Perms,
    Modified,
    Owner,
    None,
}

impl Linemode {
    pub fn name(self) -> &'static str {
        match self {
            Linemode::Summary => "summary",
            Linemode::Size => "size",
            Linemode::Perms => "permissions",
            Linemode::Modified => "modified",
            Linemode::Owner => "owner",
            Linemode::None => "none",
        }
    }
}

/// What `c` copies to the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyWhat {
    Path,
    Dir,
    Name,
    Stem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Home,
    Config,
    Downloads,
    Tmp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    FullUp,
    FullDown,
    Top,
    Bottom,
    Parent,
    Back,
    Forward,
    Enter,
    Open,
    OpenWith,
    PeekUp,
    PeekDown,
    Hidden,
    Sidebar,
    View,
    /// Cycle the sort key (the toolbar's button).
    Sort,
    SortBy(SortKey, bool),
    Linemode(Linemode),
    Filter,
    Find {
        back: bool,
    },
    FindNext {
        back: bool,
    },
    Search {
        content: bool,
    },
    Jump,
    Fzf,
    Mark,
    MarkAll,
    Invert,
    Visual {
        unset: bool,
    },
    Yank,
    Cut,
    Paste {
        force: bool,
    },
    Unyank,
    Link {
        relative: bool,
    },
    Hardlink,
    Rename,
    Create,
    Trash,
    Delete,
    Copy(CopyWhat),
    Spot,
    Help,
    Shell {
        block: bool,
    },
    Suspend,
    Escape,
    Reload,
    Extract,
    Edit,
    Go(Place),
    Cd,
    Follow,
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    GoTab(usize),
    SwapTab(isize),
    Quit {
        cd: bool,
    },
}

impl Action {
    /// Moves the cursor only: visual mode keeps going through these.
    pub fn moves(self) -> bool {
        use Action::*;
        matches!(
            self,
            Up | Down
                | PageUp
                | PageDown
                | FullUp
                | FullDown
                | Top
                | Bottom
                | FindNext { .. }
                | PeekUp
                | PeekDown
                | Spot
                | Help
        )
    }
}

/// One key press: the code and the modifiers that matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key(pub KeyCode, pub KeyModifiers);

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;
const ALT: KeyModifiers = KeyModifiers::ALT;

const fn ch(c: char) -> Key {
    Key(KeyCode::Char(c), NONE)
}
const fn ctrl(c: char) -> Key {
    Key(KeyCode::Char(c), CTRL)
}
const fn code(c: KeyCode) -> Key {
    Key(c, NONE)
}

/// Shift is already in the letter (`G`), and terminals disagree on whether
/// they report it, so it is dropped; Ctrl letters are lowercased for the same reason.
pub fn key(event: KeyEvent) -> Key {
    let mut mods = event.modifiers & (CTRL | ALT | KeyModifiers::SHIFT);
    let code = match event.code {
        KeyCode::Char(c) if mods.contains(CTRL) => KeyCode::Char(c.to_ascii_lowercase()),
        c => c,
    };
    if matches!(code, KeyCode::Char(_) | KeyCode::BackTab) {
        mods.remove(KeyModifiers::SHIFT);
    }
    Key(code, mods)
}

pub fn label(key: Key) -> String {
    let name = match key.0 {
        KeyCode::Char(' ') => "Space".into(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Up => "↑".into(),
        KeyCode::Down => "↓".into(),
        KeyCode::Left => "←".into(),
        KeyCode::Right => "→".into(),
        KeyCode::Enter => "Enter".into(),
        KeyCode::Esc => "Esc".into(),
        KeyCode::Tab => "Tab".into(),
        KeyCode::BackTab => "S-Tab".into(),
        KeyCode::Backspace => "Bksp".into(),
        KeyCode::Delete => "Del".into(),
        KeyCode::Home => "Home".into(),
        KeyCode::End => "End".into(),
        KeyCode::PageUp => "PgUp".into(),
        KeyCode::PageDown => "PgDn".into(),
        KeyCode::F(n) => format!("F{n}"),
        other => format!("{other:?}"),
    };
    if key.1.contains(CTRL) {
        format!("^{name}")
    } else if key.1.contains(ALT) {
        format!("M-{name}")
    } else {
        name
    }
}

/// A chord as it is typed: `gg`, `,M`, `g Space`.
pub fn chord(keys: &[Key]) -> String {
    let parts: Vec<String> = keys.iter().map(|&k| label(k)).collect();
    let sep = if parts.iter().all(|p| p.chars().count() == 1) { "" } else { " " };
    parts.join(sep)
}

pub struct Bind {
    pub keys: &'static [&'static [Key]],
    pub run: Action,
    /// Empty for binds the help screen leaves out (tabs 2 to 9).
    pub desc: &'static str,
}

const fn b(keys: &'static [&'static [Key]], run: Action, desc: &'static str) -> Bind {
    Bind { keys, run, desc }
}

pub struct Section {
    pub title: &'static str,
    pub binds: &'static [Bind],
}

use Action as A;
use KeyCode as K;

pub static KEYMAP: &[Section] = &[
    Section {
        title: "Navigation",
        binds: &[
            b(&[&[ch('k')], &[code(K::Up)]], A::Up, "Move up"),
            b(&[&[ch('j')], &[code(K::Down)]], A::Down, "Move down"),
            b(&[&[ch('h')], &[code(K::Backspace)]], A::Parent, "Go to the parent folder"),
            b(&[&[ch('l')], &[code(K::Enter)]], A::Enter, "Enter the folder, or open the file"),
            b(&[&[code(K::Left)]], A::Left, "Left (parent in lists)"),
            b(&[&[code(K::Right)]], A::Right, "Right (enter in lists)"),
            b(&[&[ch('H')], &[Key(K::Left, ALT)]], A::Back, "Back to the previous folder"),
            b(&[&[ch('L')], &[Key(K::Right, ALT)]], A::Forward, "Forward"),
            b(&[&[ctrl('u')]], A::PageUp, "Half a page up"),
            b(&[&[ctrl('d')]], A::PageDown, "Half a page down"),
            b(&[&[ctrl('b')], &[code(K::PageUp)]], A::FullUp, "A page up"),
            b(&[&[ctrl('f')], &[code(K::PageDown)]], A::FullDown, "A page down"),
            b(&[&[ch('g'), ch('g')], &[code(K::Home)]], A::Top, "Go to the top"),
            b(&[&[ch('G')], &[code(K::End)]], A::Bottom, "Go to the bottom"),
            b(&[&[ch('K')]], A::PeekUp, "Scroll the preview up"),
            b(&[&[ch('J')]], A::PeekDown, "Scroll the preview down"),
        ],
    },
    Section {
        title: "Selection",
        binds: &[
            b(&[&[ch(' ')]], A::Mark, "Select and move down"),
            b(&[&[ctrl('a')]], A::MarkAll, "Select all"),
            b(&[&[ctrl('r')]], A::Invert, "Invert the selection"),
            b(&[&[ch('v')]], A::Visual { unset: false }, "Visual mode: select a range"),
            b(&[&[ch('V')]], A::Visual { unset: true }, "Visual mode: unselect a range"),
            b(&[&[code(K::Esc)]], A::Escape, "Cancel selection, filter or search"),
        ],
    },
    Section {
        title: "Files",
        binds: &[
            b(&[&[ch('o')]], A::Open, "Open with the default app"),
            b(&[&[ch('O')]], A::OpenWith, "Open with…"),
            b(&[&[ch('E')]], A::Edit, "Edit in $EDITOR"),
            b(&[&[ch('e')]], A::Extract, "Extract the archive here"),
            b(&[&[code(K::Tab)]], A::Spot, "Spot: everything about the file"),
            b(&[&[ch('y')]], A::Yank, "Yank (copy)"),
            b(&[&[ch('x')]], A::Cut, "Cut"),
            b(&[&[ch('p')]], A::Paste { force: false }, "Paste"),
            b(&[&[ch('P')]], A::Paste { force: true }, "Paste, overwriting"),
            b(&[&[ch('Y')], &[ch('X')]], A::Unyank, "Cancel the yank"),
            b(&[&[ch('-')]], A::Link { relative: false }, "Symlink the yanked files (absolute)"),
            b(&[&[ch('_')]], A::Link { relative: true }, "Symlink the yanked files (relative)"),
            b(&[&[ctrl('-')]], A::Hardlink, "Hardlink the yanked files"),
            b(&[&[ch('a')]], A::Create, "Create a file (end with / for a folder)"),
            b(&[&[ch('r')]], A::Rename, "Rename (several at once in $EDITOR)"),
            b(&[&[ch('d')], &[code(K::Delete)]], A::Trash, "Move to the Trash"),
            b(&[&[ch('D')]], A::Delete, "Delete permanently"),
            b(&[&[ch(';')]], A::Shell { block: false }, "Run a shell command"),
            b(&[&[ch(':')]], A::Shell { block: true }, "Run a shell command and wait"),
            b(&[&[ch('.')]], A::Hidden, "Show or hide hidden files"),
            b(&[&[ch('b')]], A::Sidebar, "Show or hide the sidebar"),
            b(&[&[ch('\\')]], A::View, "Next view"),
            b(&[&[ch('R')]], A::Reload, "Reload"),
            b(&[&[ctrl('z')]], A::Suspend, "Suspend to the shell"),
        ],
    },
    Section {
        title: "Copy to clipboard",
        binds: &[
            b(&[&[ch('c'), ch('c')]], A::Copy(CopyWhat::Path), "Copy the path"),
            b(&[&[ch('c'), ch('d')]], A::Copy(CopyWhat::Dir), "Copy the folder's path"),
            b(&[&[ch('c'), ch('f')]], A::Copy(CopyWhat::Name), "Copy the name"),
            b(&[&[ch('c'), ch('n')]], A::Copy(CopyWhat::Stem), "Copy the name without extension"),
        ],
    },
    Section {
        title: "Find and search",
        binds: &[
            b(&[&[ch('f')]], A::Filter, "Filter this folder"),
            b(&[&[ch('/')]], A::Find { back: false }, "Find the next match"),
            b(&[&[ch('?')]], A::Find { back: true }, "Find the previous match"),
            b(&[&[ch('n')]], A::FindNext { back: false }, "Next match"),
            b(&[&[ch('N')]], A::FindNext { back: true }, "Previous match"),
            b(&[&[ch('s')]], A::Search { content: false }, "Search names below here"),
            b(&[&[ch('S')]], A::Search { content: true }, "Search contents below here"),
            b(&[&[ch('z')]], A::Jump, "Jump to a frecent folder"),
            b(&[&[ch('Z')]], A::Fzf, "Pick a file with fzf"),
        ],
    },
    Section {
        title: "Sort",
        binds: &[
            b(&[&[ch(','), ch('m')]], A::SortBy(SortKey::Time, false), "By modified time"),
            b(&[&[ch(','), ch('M')]], A::SortBy(SortKey::Time, true), "By modified time, reversed"),
            b(&[&[ch(','), ch('s')]], A::SortBy(SortKey::Size, false), "By size"),
            b(&[&[ch(','), ch('S')]], A::SortBy(SortKey::Size, true), "By size, reversed"),
            b(&[&[ch(','), ch('e')]], A::SortBy(SortKey::Ext, false), "By extension"),
            b(&[&[ch(','), ch('E')]], A::SortBy(SortKey::Ext, true), "By extension, reversed"),
            b(&[&[ch(','), ch('a')]], A::SortBy(SortKey::Name, false), "Alphabetically"),
            b(&[&[ch(','), ch('A')]], A::SortBy(SortKey::Name, true), "Alphabetically, reversed"),
            b(&[&[ch(','), ch('n')]], A::SortBy(SortKey::Name, false), "Naturally"),
            b(&[&[ch(','), ch('N')]], A::SortBy(SortKey::Name, true), "Naturally, reversed"),
        ],
    },
    Section {
        title: "Line mode",
        binds: &[
            b(&[&[ch('m'), ch('i')]], A::Linemode(Linemode::Summary), "Sizes and item counts"),
            b(&[&[ch('m'), ch('s')]], A::Linemode(Linemode::Size), "Size"),
            b(&[&[ch('m'), ch('p')]], A::Linemode(Linemode::Perms), "Permissions"),
            b(&[&[ch('m'), ch('m')]], A::Linemode(Linemode::Modified), "Modified time"),
            b(&[&[ch('m'), ch('o')]], A::Linemode(Linemode::Owner), "Owner"),
            b(&[&[ch('m'), ch('n')]], A::Linemode(Linemode::None), "Nothing"),
        ],
    },
    Section {
        title: "Go to",
        binds: &[
            b(&[&[ch('g'), ch('h')]], A::Go(Place::Home), "Home"),
            b(&[&[ch('g'), ch('c')]], A::Go(Place::Config), "~/.config"),
            b(&[&[ch('g'), ch('d')]], A::Go(Place::Downloads), "Downloads"),
            b(&[&[ch('g'), ch('t')]], A::Go(Place::Tmp), "The temp folder"),
            b(&[&[ch('g'), ch(' ')]], A::Cd, "Type a path"),
            b(&[&[ch('g'), ch('f')]], A::Follow, "Follow the symlink"),
        ],
    },
    Section {
        title: "Tabs",
        binds: &[
            b(&[&[ch('t')]], A::NewTab, "New tab"),
            b(&[&[ch('1')]], A::GoTab(0), "Switch to tab 1 … 9"),
            b(&[&[ch('2')]], A::GoTab(1), ""),
            b(&[&[ch('3')]], A::GoTab(2), ""),
            b(&[&[ch('4')]], A::GoTab(3), ""),
            b(&[&[ch('5')]], A::GoTab(4), ""),
            b(&[&[ch('6')]], A::GoTab(5), ""),
            b(&[&[ch('7')]], A::GoTab(6), ""),
            b(&[&[ch('8')]], A::GoTab(7), ""),
            b(&[&[ch('9')]], A::GoTab(8), ""),
            b(&[&[ch('[')]], A::PrevTab, "Previous tab"),
            b(&[&[ch(']')]], A::NextTab, "Next tab"),
            b(&[&[ch('{')]], A::SwapTab(-1), "Move the tab left"),
            b(&[&[ch('}')]], A::SwapTab(1), "Move the tab right"),
            b(&[&[ctrl('c')], &[ctrl('w')]], A::CloseTab, "Close the tab (quits on the last)"),
        ],
    },
    Section {
        title: "General",
        binds: &[
            b(&[&[ch('~')], &[code(K::F(1))]], A::Help, "Help"),
            b(&[&[ch('q')]], A::Quit { cd: true }, "Quit, and cd there"),
            b(&[&[ch('Q')]], A::Quit { cd: false }, "Quit"),
        ],
    },
];

fn binds() -> impl Iterator<Item = &'static Bind> {
    KEYMAP.iter().flat_map(|s| s.binds)
}

/// The first keys bound to `action`, as menus show them beside it.
pub fn hint(action: Action) -> Option<String> {
    binds().find(|b| b.run == action).and_then(|b| b.keys.first()).map(|k| chord(k))
}

pub enum Lookup {
    Run(Action),
    /// A chord has started: wait for the next key.
    More,
    Nothing,
}

pub fn lookup(typed: &[Key]) -> Lookup {
    let mut more = false;
    for bind in binds() {
        for &keys in bind.keys {
            if keys == typed {
                return Lookup::Run(bind.run);
            }
            more |= keys.len() > typed.len() && keys.starts_with(typed);
        }
    }
    if more { Lookup::More } else { Lookup::Nothing }
}

/// The section a chord belongs to (`g` is "Go to"), for the popup's title.
pub fn section(typed: &[Key]) -> Option<&'static str> {
    let count = |s: &Section| {
        s.binds
            .iter()
            .filter(|b| b.keys.iter().any(|k| k.len() > typed.len() && k.starts_with(typed)))
            .count()
    };
    KEYMAP.iter().filter(|s| count(s) > 0).max_by_key(|s| count(s)).map(|s| s.title)
}

/// What can follow `typed`, for the which-key popup.
pub fn next(typed: &[Key]) -> Vec<(Key, &'static str)> {
    binds()
        .flat_map(|b| b.keys.iter().map(move |k| (k, b.desc)))
        .filter(|(k, _)| k.len() == typed.len() + 1 && k.starts_with(typed))
        .map(|(k, desc)| (k[typed.len()], desc))
        .collect()
}

/// Line editing inside a prompt, readline style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Insert(char),
    Backspace,
    Delete,
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    KillWord,
    KillStart,
    KillEnd,
    Complete,
    Submit,
    Cancel,
}

pub fn edit(event: KeyEvent) -> Option<Edit> {
    let Key(code, mods) = key(event);
    let (ctrl, alt) = (mods.contains(CTRL), mods.contains(ALT));
    Some(match code {
        KeyCode::Char('c' | 'g') if ctrl => Edit::Cancel,
        KeyCode::Char('a') if ctrl => Edit::Home,
        KeyCode::Char('e') if ctrl => Edit::End,
        KeyCode::Char('b') if ctrl => Edit::Left,
        KeyCode::Char('f') if ctrl => Edit::Right,
        KeyCode::Char('h') if ctrl => Edit::Backspace,
        KeyCode::Char('d') if ctrl => Edit::Delete,
        KeyCode::Char('w') if ctrl => Edit::KillWord,
        KeyCode::Char('u') if ctrl => Edit::KillStart,
        KeyCode::Char('k') if ctrl => Edit::KillEnd,
        KeyCode::Char('j' | 'm') if ctrl => Edit::Submit,
        KeyCode::Char('b') if alt => Edit::WordLeft,
        KeyCode::Char('f') if alt => Edit::WordRight,
        KeyCode::Backspace if alt || ctrl => Edit::KillWord,
        KeyCode::Left if alt || ctrl => Edit::WordLeft,
        KeyCode::Right if alt || ctrl => Edit::WordRight,
        KeyCode::Char(_) if ctrl || alt => return None,
        KeyCode::Char(c) => Edit::Insert(c),
        KeyCode::Backspace => Edit::Backspace,
        KeyCode::Delete => Edit::Delete,
        KeyCode::Left => Edit::Left,
        KeyCode::Right => Edit::Right,
        KeyCode::Home => Edit::Home,
        KeyCode::End => Edit::End,
        KeyCode::Tab => Edit::Complete,
        KeyCode::Enter => Edit::Submit,
        KeyCode::Esc => Edit::Cancel,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_bind_hides_another() {
        let all: Vec<&[Key]> = binds().flat_map(|b| b.keys.iter().copied()).collect();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert!(
                    !a.starts_with(b) && !b.starts_with(a),
                    "{} and {} clash",
                    chord(a),
                    chord(b)
                );
            }
        }
    }

    #[test]
    fn chords_wait_for_their_second_key() {
        assert!(matches!(lookup(&[ch('g')]), Lookup::More));
        assert!(matches!(lookup(&[ch('g'), ch('g')]), Lookup::Run(Action::Top)));
        assert!(matches!(lookup(&[ch('g'), ch('Q')]), Lookup::Nothing));
        assert!(matches!(lookup(&[ch('j')]), Lookup::Run(Action::Down)));
        assert!(next(&[ch(',')]).iter().any(|(k, _)| *k == ch('M')));
        assert_eq!(chord(&[ch('g'), ch(' ')]), "g Space");
        assert_eq!(chord(&[ch(','), ch('m')]), ",m");
        assert_eq!(section(&[ch('g')]), Some("Go to"), "gg alone doesn't make it Navigation");
        assert_eq!(section(&[ch(',')]), Some("Sort"));
    }

    #[test]
    fn shift_is_in_the_letter() {
        let shifted = KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT);
        assert_eq!(key(shifted), ch('G'));
        let ctrl_upper = KeyEvent::new(KeyCode::Char('D'), CTRL | KeyModifiers::SHIFT);
        assert_eq!(key(ctrl_upper), ctrl('d'));
    }
}
