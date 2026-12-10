use std::collections::HashSet;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use crate::fs::{self, Entry, Kind, Order, SortKey, archive};
use crate::render::highlight::Highlighter;
use crate::ui::fmt;
use crate::ui::theme::{self, ansi};
use crate::view::look;

type Key = (PathBuf, u16, u16, bool, usize);

/// Everything the preview pane shows for one entry, built off the main thread.
pub struct Preview {
    /// The top of the pane: code, or what is inside a folder or archive.
    /// Empty for images and other files shown as a thumbnail.
    pub body: Vec<String>,
    /// The name and `kind · size`, styled.
    pub titles: [String; 2],
    /// The Information rows, Finder style.
    pub fields: Vec<(&'static str, String)>,
    /// Lines skipped at the top of `body` (`J` and `K`), after clamping to the end.
    pub skipped: usize,
}

/// Previews built in the background and kept, so moving the cursor never
/// waits on a disk read, a highlighter or an archive listing.
pub struct Previews {
    ready: HashMap<Key, Option<Arc<Preview>>>,
    generation: u64,
    /// What the last frame asked for; queued builds no longer wanted are skipped.
    wanted: Arc<Mutex<HashSet<Key>>>,
    tx: Sender<(u64, Key, Option<Preview>)>,
    rx: Receiver<(u64, Key, Option<Preview>)>,
}

impl Previews {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self { ready: HashMap::new(), generation: 0, wanted: Arc::default(), tx, rx }
    }

    /// A new frame: only what it asks for is still worth building.
    pub fn begin(&mut self) {
        self.wanted.lock().expect("never poisoned").clear();
    }

    /// The preview if it is ready; otherwise start building it.
    pub fn want<'s>(
        &mut self,
        scope: &rayon::Scope<'s>,
        entry: &Entry,
        width: u16,
        height: u16,
        hidden: bool,
        skip: usize,
    ) -> Option<Arc<Preview>> {
        let key = (entry.path.clone(), width, height, hidden, skip);
        self.wanted.lock().expect("never poisoned").insert(key.clone());
        if let Some(ready) = self.ready.get(&key) {
            return ready.clone();
        }
        if self.ready.len() > 512 {
            self.ready.retain(|_, p| p.is_none());
        }
        self.ready.insert(key.clone(), None);
        let (tx, entry, generation) = (self.tx.clone(), entry.clone(), self.generation);
        let wanted = self.wanted.clone();
        scope.spawn(move |_| {
            let still = wanted.lock().expect("never poisoned").contains(&key);
            let preview = still.then(|| build(&entry, width.into(), height.into(), hidden, skip));
            let _ = tx.send((generation, key, preview));
        });
        None
    }

    /// Take finished previews; true if any arrived.
    pub fn collect(&mut self) -> bool {
        let mut any = false;
        while let Ok((generation, key, preview)) = self.rx.try_recv() {
            match preview {
                Some(p) if generation == self.generation => {
                    self.ready.insert(key, Some(Arc::new(p)));
                    any = true;
                }
                // Skipped: built again if it comes back into view.
                None if generation == self.generation => {
                    self.ready.remove(&key);
                }
                _ => {}
            }
        }
        any
    }

    /// Forget everything, after files changed or the pane resized.
    pub fn invalidate(&mut self) {
        self.generation += 1;
        self.ready.clear();
    }
}

/// Rows the thumbnail gets in a pane `height` tall; fixed per height, so
/// thumbnails rendered ahead of time fit when the cursor arrives.
pub fn hero_rows(height: u16) -> u16 {
    (height * 11 / 20).max(4).min(height)
}

fn build(entry: &Entry, width: usize, height: usize, hidden: bool, skip: usize) -> Preview {
    let inner = width.saturating_sub(4);
    let (body, skipped) = match entry.kind() {
        Kind::Folder => folder(entry, inner, height, hidden, skip),
        _ if archive::is_archive(&entry.path) => (archive(entry, inner, height), 0),
        Kind::Code | Kind::Prose | Kind::Empty => text(entry, inner, height, skip),
        _ => (Vec::new(), 0),
    };
    let (title, subtitle) = look::titles(entry, hidden, width);
    Preview { body, titles: [title, subtitle], fields: look::fields(entry), skipped }
}

pub fn is_textual(entry: &Entry) -> bool {
    matches!(entry.kind(), Kind::Folder | Kind::Code | Kind::Prose | Kind::Empty)
        || archive::is_archive(&entry.path)
}

fn text(entry: &Entry, width: usize, height: usize, skip: usize) -> (Vec<String>, usize) {
    let mut buf = Vec::with_capacity(16 << 10);
    if File::open(&entry.path).and_then(|f| f.take(128 << 10).read_to_end(&mut buf)).is_err() {
        return (vec![format!("{}cannot read{}", ansi::DIM, ansi::RESET)], 0);
    }
    if buf.is_empty() {
        return (vec![format!("{}empty file{}", ansi::subtle(), ansi::RESET)], 0);
    }
    let text = String::from_utf8_lossy(&buf);
    let skip = skip.min(text.lines().count().saturating_sub(1));
    let muted = ansi::fg(theme::get().muted);
    let number_w = (skip + height).to_string().len();
    let mut hl = Highlighter::new(&entry.path, &text);
    let code_w = width.saturating_sub(number_w + 2);
    let lines = text
        .lines()
        .take(skip + height)
        .enumerate()
        .filter_map(|(i, line)| {
            // Skipped lines still go through the highlighter, which carries
            // state (strings, comments) from one line to the next.
            let (code, _) = hl.cut(line, code_w);
            (i >= skip).then(|| {
                format!("{muted}{:>number_w$}{}  {code}{}", i + 1, ansi::RESET, ansi::RESET)
            })
        })
        .collect();
    (lines, skip)
}

fn folder(
    entry: &Entry,
    width: usize,
    height: usize,
    hidden: bool,
    skip: usize,
) -> (Vec<String>, usize) {
    let Ok(mut children) = fs::list(&entry.path, hidden) else {
        return (vec![format!("{}no access{}", ansi::DIM, ansi::RESET)], 0);
    };
    if children.is_empty() {
        return (vec![format!("{}empty folder{}", ansi::subtle(), ansi::RESET)], 0);
    }
    Order { key: SortKey::Name, reverse: false }.sort(&mut children);
    let skip = skip.min(children.len().saturating_sub(1));
    let children = &children[skip..];
    let more = children.len().saturating_sub(height);
    let mut lines: Vec<String> = children
        .iter()
        .take(if more > 0 { height - 1 } else { height })
        .map(|child| {
            let icon = if child.is_dir() { "▸" } else { " " };
            let name = fmt::ellipsize(&child.name, width.saturating_sub(2));
            format!("{}{icon} {}{name}{}", ansi::subtle(), fmt::name_style(child), ansi::RESET)
        })
        .collect();
    if more > 0 {
        lines.push(format!("{}  … {more} more{}", ansi::subtle(), ansi::RESET));
    }
    (lines, skip)
}

/// What's inside, top level first, without unpacking anything.
fn archive(entry: &Entry, width: usize, height: usize) -> Vec<String> {
    let (subtle, reset) = (ansi::subtle(), ansi::RESET);
    let items = match archive::list(&entry.path, 50_000) {
        Ok(items) if !items.is_empty() => items,
        Ok(_) => return vec![format!("{subtle}empty archive{reset}")],
        Err(e) => return vec![format!("{subtle}can't read archive: {e}{reset}")],
    };
    let files = items.iter().filter(|i| !i.dir).count();
    let bytes: u64 = items.iter().map(|i| i.size).sum();

    // A lone top folder ("project-1.0/") is the common case: look inside it.
    let tops = |strip: &str| -> BTreeMap<String, (bool, u64, usize)> {
        let mut tops = BTreeMap::new();
        for item in &items {
            let rest = item.path.strip_prefix(strip).unwrap_or(&item.path).trim_start_matches("./");
            let (head, nested) = match rest.split_once('/') {
                Some((head, tail)) => (head, !tail.is_empty()),
                None if !rest.is_empty() => (rest, false),
                None => continue,
            };
            let slot = tops.entry(head.to_owned()).or_insert((false, 0, 0));
            slot.0 |= nested || item.dir;
            slot.1 += item.size;
            slot.2 += usize::from(nested);
        }
        tops
    };
    let mut prefix = String::new();
    let mut level = tops("");
    if level.len() == 1
        && let Some((name, (true, _, _))) = level.iter().next()
    {
        prefix = format!("{name}/");
        level = tops(&prefix);
    }

    let mut lines = vec![
        format!("{subtle}{} · {} unpacked{reset}", fmt::count(files, "file"), fmt::size(bytes)),
        if prefix.is_empty() { String::new() } else { format!("{subtle}in {prefix}{reset}") },
    ];
    let mut rows: Vec<_> = level.into_iter().collect();
    rows.sort_by(|(a, (da, ..)), (b, (db, ..))| db.cmp(da).then_with(|| fs::natural(a, b)));
    let room = height.saturating_sub(lines.len());
    let more = rows.len().saturating_sub(room);
    let folder = ansi::folder();
    for (name, (dir, size, count)) in rows.iter().take(if more > 0 { room - 1 } else { room }) {
        let meta = if *dir { fmt::count(*count, "item") } else { fmt::size(*size) };
        let name = fmt::ellipsize(name, width.saturating_sub(meta.len() + 4));
        let gap = width.saturating_sub(name.chars().count() + meta.len() + 3);
        let (icon, style) = if *dir { ("▸", folder.as_str()) } else { (" ", "") };
        lines.push(format!(
            "{subtle}{icon}{reset} {style}{name}{reset}{:gap$}{subtle}{meta}{reset}",
            ""
        ));
    }
    if more > 0 {
        lines.push(format!("{subtle}  … {more} more{reset}"));
    }
    lines
}

/// `kind · size` lines' sizes: a folder's item count is read in the
/// background, since one folder on a slow or protected disk (iCloud, a
/// macOS privacy prompt, a network mount) would otherwise stall every frame.
pub struct Summaries {
    ready: HashMap<PathBuf, Option<String>>,
    tx: Sender<(PathBuf, String)>,
    rx: Receiver<(PathBuf, String)>,
}

impl Summaries {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self { ready: HashMap::new(), tx, rx }
    }

    /// The summary, or `…` while a folder is still being counted.
    pub fn get(&mut self, entry: &Entry, hidden: bool) -> String {
        if !entry.is_dir() {
            return crate::view::summary(entry, hidden);
        }
        match self.ready.get(&entry.path) {
            Some(Some(s)) => s.clone(),
            Some(None) => "…".into(),
            None => {
                self.ready.insert(entry.path.clone(), None);
                let (tx, entry) = (self.tx.clone(), entry.clone());
                rayon::spawn(move || {
                    let _ = tx.send((entry.path.clone(), crate::view::summary(&entry, hidden)));
                });
                "…".into()
            }
        }
    }

    /// Take finished counts; true if any arrived.
    pub fn collect(&mut self) -> bool {
        let mut any = false;
        while let Ok((path, s)) = self.rx.try_recv() {
            self.ready.insert(path, Some(s));
            any = true;
        }
        any
    }

    pub fn clear(&mut self) {
        self.ready.clear();
    }
}
