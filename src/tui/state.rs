use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};

use super::keys::Linemode;
use super::line::Line;
use crate::fs::{self, Entry, Order, SortKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Icons,
    List,
    Columns,
    Gallery,
}

impl Pane {
    pub const ALL: [Pane; 4] = [Pane::Icons, Pane::List, Pane::Columns, Pane::Gallery];

    pub fn icon(self) -> &'static str {
        match self {
            Pane::Icons => "⊞",
            Pane::List => "☰",
            Pane::Columns => "▥",
            Pane::Gallery => "▭",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Pane::Icons => "Icons",
            Pane::List => "List",
            Pane::Columns => "Columns",
            Pane::Gallery => "Gallery",
        }
    }

    pub fn next(self) -> Pane {
        let i = Pane::ALL.iter().position(|&p| p == self).unwrap_or(0);
        Pane::ALL[(i + 1) % Pane::ALL.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clip {
    Copy,
    Cut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompt {
    Filter(Line),
    /// Jump to names as they are typed; `from` is where the cursor started.
    Find {
        line: Line,
        back: bool,
        from: usize,
    },
    Rename(Line),
    Create(Line),
    Shell {
        line: Line,
        block: bool,
    },
    OpenWith(Line),
    Cd(Line),
    Jump(Line),
    Search {
        line: Line,
        content: bool,
    },
    Trash,
    Delete,
    /// Files dropped as pasted paths: copy them here?
    Drop(Vec<PathBuf>),
}

impl Prompt {
    pub fn line(&self) -> Option<&Line> {
        match self {
            Prompt::Filter(l)
            | Prompt::Find { line: l, .. }
            | Prompt::Rename(l)
            | Prompt::Create(l)
            | Prompt::Shell { line: l, .. }
            | Prompt::OpenWith(l)
            | Prompt::Cd(l)
            | Prompt::Jump(l)
            | Prompt::Search { line: l, .. } => Some(l),
            Prompt::Trash | Prompt::Delete | Prompt::Drop(_) => None,
        }
    }

    pub fn line_mut(&mut self) -> Option<&mut Line> {
        match self {
            Prompt::Filter(l)
            | Prompt::Find { line: l, .. }
            | Prompt::Rename(l)
            | Prompt::Create(l)
            | Prompt::Shell { line: l, .. }
            | Prompt::OpenWith(l)
            | Prompt::Cd(l)
            | Prompt::Jump(l)
            | Prompt::Search { line: l, .. } => Some(l),
            Prompt::Trash | Prompt::Delete | Prompt::Drop(_) => None,
        }
    }
}

/// Visual mode: everything between `anchor` and the cursor is (un)selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Visual {
    pub anchor: usize,
    pub unset: bool,
}

pub struct State {
    pub dir: PathBuf,
    entries: Vec<Entry>,
    visible: Vec<usize>,
    pub cursor: usize,
    pub scroll: usize,
    pub hidden: bool,
    pub order: Order,
    pub pane: Pane,
    pub filter: String,
    pub marked: BTreeSet<PathBuf>,
    pub prompt: Option<Prompt>,
    pub message: Option<String>,
    pub visual: Option<Visual>,
    /// Showing search results instead of the folder: what was searched for.
    pub search: Option<String>,
    /// The last find, for `n` and `N`: the text and whether it went backwards.
    pub find: Option<(String, bool)>,
    pub linemode: Linemode,
    /// Archives we are browsing inside: (archive file, unpacked root).
    pub archives: Vec<(PathBuf, PathBuf)>,
    /// Where the cursor was in each directory we left.
    trail: HashMap<PathBuf, String>,
    /// Folders to go back and forward to, like a browser.
    back: Vec<PathBuf>,
    ahead: Vec<PathBuf>,
}

impl State {
    pub fn open(path: &Path, hidden: bool) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        let (dir, focus) = if path.is_dir() {
            (path, None)
        } else {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            (path.parent().map_or_else(|| PathBuf::from("/"), Path::to_path_buf), name)
        };
        let mut state = Self {
            dir: PathBuf::new(),
            entries: Vec::new(),
            visible: Vec::new(),
            cursor: 0,
            scroll: 0,
            hidden,
            order: Order { key: SortKey::Name, reverse: false },
            pane: Pane::Columns,
            filter: String::new(),
            marked: BTreeSet::new(),
            prompt: None,
            message: None,
            visual: None,
            search: None,
            find: None,
            linemode: Linemode::Summary,
            archives: Vec::new(),
            trail: HashMap::new(),
            back: Vec::new(),
            ahead: Vec::new(),
        };
        state.cd(dir)?;
        if let Some(name) = focus {
            state.focus(&name);
        }
        Ok(state)
    }

    pub fn cd(&mut self, dir: PathBuf) -> io::Result<()> {
        let entries = fs::list(&dir, true)?;
        if let Some(current) = self.current() {
            self.trail.insert(self.dir.clone(), current.name.clone());
        }
        self.archives.retain(|(_, root)| dir.starts_with(root));
        if !self.dir.as_os_str().is_empty() && self.dir != dir {
            self.back.push(self.dir.clone());
            if self.back.len() > 200 {
                self.back.remove(0);
            }
            self.ahead.clear();
        }
        self.dir = dir;
        self.entries = entries;
        self.visible.clear();
        self.filter.clear();
        self.search = None;
        self.visual = None;
        self.cursor = 0;
        self.scroll = 0;
        self.arrange();
        if let Some(name) = self.trail.get(&self.dir).cloned() {
            self.focus(&name);
        }
        Ok(())
    }

    /// The folder before this one, like a browser's back button.
    pub fn go_back(&mut self) -> io::Result<()> {
        self.travel(true)
    }

    pub fn go_forward(&mut self) -> io::Result<()> {
        self.travel(false)
    }

    pub fn can_go(&self, back: bool) -> bool {
        if back { !self.back.is_empty() } else { !self.ahead.is_empty() }
    }

    fn travel(&mut self, back: bool) -> io::Result<()> {
        let stack = if back { &mut self.back } else { &mut self.ahead };
        let Some(dir) = stack.pop() else { return Ok(()) };
        // `cd` records a plain visit; put both stacks back as travel leaves them.
        let (mut back_stack, mut ahead_stack) =
            (std::mem::take(&mut self.back), std::mem::take(&mut self.ahead));
        let here = self.dir.clone();
        let result = self.cd(dir);
        if result.is_ok() {
            if back { ahead_stack.push(here) } else { back_stack.push(here) }
        }
        (self.back, self.ahead) = (back_stack, ahead_stack);
        result
    }

    /// Browse an archive as a folder, once it is unpacked into the cache.
    pub fn entered(&mut self, archive: PathBuf, root: PathBuf) -> io::Result<()> {
        self.cd(root.clone())?;
        self.archives.push((archive, root));
        Ok(())
    }

    /// Up one level; from an archive's top, back to where the archive lives;
    /// from search results, back to the folder.
    pub fn up(&mut self) -> io::Result<()> {
        if self.leave_search() {
            return Ok(());
        }
        let (target, focus) = match self.archives.last() {
            Some((archive, root)) if *root == self.dir => {
                (archive.parent().map(Path::to_path_buf), archive.file_name())
            }
            _ => (self.dir.parent().map(Path::to_path_buf), self.dir.file_name()),
        };
        let focus = focus.map(|n| n.to_string_lossy().into_owned());
        if let Some(target) = target {
            self.cd(target)?;
            if let Some(name) = focus {
                self.focus(&name);
            }
        }
        Ok(())
    }

    /// The archive we're inside and the path within it, for display.
    pub fn inside(&self) -> Option<(&Path, &Path)> {
        let (archive, root) = self.archives.last()?;
        Some((archive, self.dir.strip_prefix(root).ok()?))
    }

    /// Show search results in place of the folder's entries.
    pub fn found(&mut self, label: String, entries: Vec<Entry>) {
        if let Some(current) = self.current().filter(|_| self.search.is_none()) {
            self.trail.insert(self.dir.clone(), current.name.clone());
        }
        self.entries = entries;
        self.search = Some(label);
        self.visual = None;
        self.filter.clear();
        self.scroll = 0;
        self.arrange();
        self.cursor = 0;
    }

    /// Back from search results to the folder; false when not searching.
    pub fn leave_search(&mut self) -> bool {
        if self.search.take().is_none() {
            return false;
        }
        let focus = self.current().map(|e| e.path.clone());
        self.reload();
        match focus.filter(|p| p.parent() == Some(self.dir.as_path())) {
            Some(path) => self.focus(&path.file_name().unwrap_or_default().to_string_lossy()),
            None => {
                if let Some(name) = self.trail.get(&self.dir).cloned() {
                    self.focus(&name);
                }
            }
        }
        true
    }

    /// A file was renamed: search results don't come from the folder, so
    /// they are patched rather than re-read.
    pub fn renamed(&mut self, from: &Path, to: PathBuf) {
        if self.search.is_none() {
            return;
        }
        if let Some(e) = self.entries.iter_mut().find(|e| e.path == from) {
            let name = match to.strip_prefix(&self.dir) {
                Ok(rel) => rel.to_string_lossy().into_owned(),
                Err(_) => to.to_string_lossy().into_owned(),
            };
            *e = Entry::new(to, name);
        }
    }

    /// Re-read the directory, keeping the cursor on the same name.
    pub fn reload(&mut self) {
        let name = self.current().map(|e| e.name.clone());
        if self.search.is_some() {
            let entries = std::mem::take(&mut self.entries);
            self.entries = entries
                .into_iter()
                .filter(|e| e.path.symlink_metadata().is_ok())
                .map(|e| Entry::new(e.path, e.name))
                .collect();
        } else if let Ok(entries) = fs::list(&self.dir, true) {
            self.entries = entries;
        }
        self.marked.retain(|p| p.exists());
        self.arrange();
        if let Some(name) = name {
            self.focus(&name);
        }
    }

    /// Sort, then apply the hidden flag and filter.
    pub fn arrange(&mut self) {
        let name = self.current().map(|e| e.name.clone());
        self.order.sort(&mut self.entries);
        let needle = self.filter.to_lowercase();
        self.visible = (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                (self.hidden || !e.is_hidden()) && e.name.to_lowercase().contains(&needle)
            })
            .collect();
        match name {
            Some(name) => self.focus(&name),
            None => self.cursor = 0,
        }
        self.cursor = self.cursor.min(self.len().saturating_sub(1));
        if let Some(v) = &mut self.visual {
            v.anchor = v.anchor.min(self.visible.len().saturating_sub(1));
        }
    }

    /// Is entry `i` (at `path`) selected, counting a visual range in progress?
    pub fn is_marked(&self, i: usize, path: &Path) -> bool {
        match self.visual {
            Some(v) if self.in_range(v, i) => !v.unset,
            _ => self.marked.contains(path),
        }
    }

    fn in_range(&self, v: Visual, i: usize) -> bool {
        (v.anchor.min(self.cursor)..=v.anchor.max(self.cursor)).contains(&i)
    }

    /// Leave visual mode, keeping what its range selected.
    pub fn commit_visual(&mut self) {
        let Some(v) = self.visual.take() else { return };
        let (a, b) = (v.anchor.min(self.cursor), v.anchor.max(self.cursor));
        let paths: Vec<PathBuf> =
            self.entries().skip(a).take(b + 1 - a).map(|e| e.path.clone()).collect();
        for path in paths {
            if v.unset {
                self.marked.remove(&path);
            } else {
                self.marked.insert(path);
            }
        }
    }

    pub fn invert(&mut self) {
        let all: Vec<PathBuf> = self.entries().map(|e| e.path.clone()).collect();
        for path in all {
            if !self.marked.remove(&path) {
                self.marked.insert(path);
            }
        }
    }

    /// Move to the next name containing `query` (smart case), starting at
    /// `from` itself unless `skip`; false when nothing matches.
    pub fn find(&mut self, query: &str, from: usize, back: bool, skip: bool) -> bool {
        let n = self.len();
        if n == 0 || query.is_empty() {
            return false;
        }
        let sensitive = query.chars().any(char::is_uppercase);
        let query = if sensitive { query.to_owned() } else { query.to_lowercase() };
        let start = usize::from(skip);
        let from = from.min(n - 1);
        for offset in start..start + n {
            let i = if back { (from + n * 2 - offset) % n } else { (from + offset) % n };
            let name = &self.entries[self.visible[i]].name;
            let hit = if sensitive {
                name.contains(&query)
            } else {
                name.to_lowercase().contains(&query)
            };
            if hit {
                self.cursor = i;
                return true;
            }
        }
        false
    }

    pub fn focus(&mut self, name: &str) {
        if let Some(i) = self.visible.iter().position(|&i| self.entries[i].name == name) {
            self.cursor = i;
        }
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = &Entry> + Clone {
        self.visible.iter().map(|&i| &self.entries[i])
    }

    pub fn len(&self) -> usize {
        self.visible.len()
    }

    pub fn current(&self) -> Option<&Entry> {
        // `get` twice: while entries are being replaced, `visible` may still
        // point into the old list.
        self.visible.get(self.cursor).and_then(|&i| self.entries.get(i))
    }

    pub fn step(&mut self, by: isize) {
        let last = self.len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(by).min(last);
    }

    /// Keep the cursor's row within a window of `height` rows.
    pub fn follow(&mut self, row: usize, height: usize) {
        if row < self.scroll {
            self.scroll = row;
        } else if row >= self.scroll + height {
            self.scroll = row + 1 - height;
        }
    }

    /// Marked paths, or the current one.
    pub fn targets(&self) -> Vec<PathBuf> {
        if self.marked.is_empty() {
            self.current().map(|e| e.path.clone()).into_iter().collect()
        } else {
            self.marked.iter().cloned().collect()
        }
    }

    pub fn toggle_mark(&mut self) {
        if let Some(path) = self.current().map(|e| e.path.clone())
            && !self.marked.remove(&path)
        {
            self.marked.insert(path);
        }
    }

    pub fn mark_all(&mut self) {
        let all: BTreeSet<PathBuf> = self.entries().map(|e| e.path.clone()).collect();
        self.marked = if self.marked == all { BTreeSet::new() } else { all };
    }

    pub fn sort_by(&mut self, key: SortKey, reverse: bool) {
        self.order = Order { key, reverse };
        self.arrange();
    }

    pub fn cycle_sort(&mut self) {
        self.order.key = match self.order.key {
            SortKey::Name => SortKey::Time,
            SortKey::Time => SortKey::Size,
            SortKey::Size => SortKey::Ext,
            SortKey::Ext => SortKey::Name,
        };
        self.arrange();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("eyo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["alpha/inner", "beta"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in ["notes.md", ".secret", "img10.png", "img2.png"] {
            std::fs::write(root.join(file), "x").unwrap();
        }
        root
    }

    #[test]
    fn navigates_like_finder() {
        let root = tree("finder");
        let mut state = State::open(&root, false).unwrap();
        let names: Vec<_> = state.entries().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["alpha", "beta", "img2.png", "img10.png", "notes.md"]);

        state.hidden = true;
        state.arrange();
        assert_eq!(state.len(), 6);

        state.filter = "img".into();
        state.arrange();
        assert_eq!(state.len(), 2);
        state.filter.clear();
        state.arrange();

        state.focus("alpha");
        state.cd(root.join("alpha")).unwrap();
        assert_eq!(state.current().unwrap().name, "inner");
        state.up().unwrap();
        assert_eq!(state.dir, root);
        assert_eq!(state.current().unwrap().name, "alpha", "cursor returns to the folder we left");

        state.toggle_mark();
        state.step(1);
        state.toggle_mark();
        assert_eq!(state.targets().len(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn visual_mode_selects_a_range() {
        let root = tree("visual");
        let mut state = State::open(&root, false).unwrap();
        state.cursor = 1;
        state.visual = Some(Visual { anchor: 1, unset: false });
        state.step(1);
        assert!(state.is_marked(1, &root.join("beta")));
        assert!(!state.is_marked(0, &root.join("alpha")));
        state.commit_visual();
        assert_eq!(state.marked.len(), 2, "beta and img2.png");
        state.visual = Some(Visual { anchor: state.cursor, unset: true });
        state.commit_visual();
        assert_eq!(state.marked.len(), 1);
        state.invert();
        assert_eq!(state.marked.len(), 4);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn finds_names_and_wraps() {
        let root = tree("find");
        let mut state = State::open(&root, false).unwrap();
        assert!(state.find("img", 0, false, false));
        assert_eq!(state.current().unwrap().name, "img2.png");
        assert!(state.find("img", state.cursor, false, true));
        assert_eq!(state.current().unwrap().name, "img10.png");
        assert!(state.find("img", state.cursor, false, true));
        assert_eq!(state.current().unwrap().name, "img2.png", "wraps around");
        assert!(state.find("a", state.cursor, true, true));
        assert_eq!(state.current().unwrap().name, "beta", "backwards");
        assert!(!state.find("IMG", 0, false, false), "upper case is case-sensitive");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn search_results_replace_the_listing() {
        let root = tree("search");
        let mut state = State::open(&root, false).unwrap();
        let inner = root.join("alpha/inner");
        state.found("in".into(), vec![Entry::new(inner, "alpha/inner".into())]);
        assert_eq!(state.len(), 1);
        state.up().unwrap();
        assert_eq!((state.dir.as_path(), state.len()), (root.as_path(), 5), "back to the folder");
        assert!(state.search.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn goes_back_and_forward_like_a_browser() {
        let root = tree("history");
        let mut state = State::open(&root, false).unwrap();
        assert!(!state.can_go(true) && !state.can_go(false));
        state.cd(root.join("alpha")).unwrap();
        state.cd(root.join("alpha/inner")).unwrap();
        state.go_back().unwrap();
        assert_eq!(state.dir, root.join("alpha"));
        state.go_back().unwrap();
        assert_eq!(state.dir, root);
        assert!(!state.can_go(true));
        state.go_forward().unwrap();
        assert_eq!(state.dir, root.join("alpha"));
        // Going somewhere new forgets the way forward.
        state.cd(root.join("beta")).unwrap();
        assert!(!state.can_go(false));
        state.go_back().unwrap();
        assert_eq!(state.dir, root.join("alpha"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
