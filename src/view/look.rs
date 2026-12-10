use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;

use unicode_width::UnicodeWidthStr;

use super::{Ctx, MARGIN, summary};
use crate::fs::{self, Entry, Kind};
use crate::render::highlight::Highlighter;
use crate::ui::fmt;
use crate::ui::theme::{self, ansi};

const GUTTER: u16 = 4;
const INFO_W: u16 = 40;
const MIN_PREVIEW: u16 = 28;
const MAX_PREVIEW: u16 = 96;
const MAX_LINES: usize = 30;

pub fn paths(out: &mut impl Write, paths: &[PathBuf], ctx: &Ctx) -> io::Result<bool> {
    let mut ok = true;
    for path in paths {
        if let Err(e) = path.symlink_metadata() {
            eprintln!("eyo: {}", fs::explain(path, &e));
            ok = false;
            continue;
        }
        let name =
            path.file_name().map_or_else(|| fs::pretty(path), |n| n.to_string_lossy().into_owned());
        show(out, &Entry::new(path.clone(), name), ctx)?;
    }
    Ok(ok)
}

/// Where the preview and the info panel go; narrow terminals stack them.
struct Frame {
    preview: u16,
    info_col: usize,
    info_w: usize,
    beside: bool,
}

impl Frame {
    fn new(cols: u16) -> Self {
        let beside = cols >= INFO_W + GUTTER + MARGIN * 2 + MIN_PREVIEW;
        let preview = if beside {
            cols.saturating_sub(INFO_W + GUTTER + MARGIN * 2).min(MAX_PREVIEW)
        } else {
            cols.saturating_sub(MARGIN * 2)
        };
        let info_col = if beside { usize::from(MARGIN + preview + GUTTER) + 1 } else { left() };
        let info_w = usize::from(cols).saturating_sub(info_col + 1);
        Self { preview, info_col, info_w, beside }
    }
}

const fn left() -> usize {
    MARGIN as usize + 1
}

pub fn show(out: &mut impl Write, entry: &Entry, ctx: &Ctx) -> io::Result<()> {
    let frame = Frame::new(ctx.geo.cols);
    let info = info(entry, ctx.all, frame.info_w);
    writeln!(out)?;

    if matches!(entry.kind(), Kind::Code | Kind::Prose) {
        let text = text_box(entry, frame.preview.into())?;
        let height = if frame.beside { text.len().max(info.len()) } else { text.len() };
        for i in 0..height {
            write!(out, "\x1b[{}G{}", left(), text.get(i).map_or("", String::as_str))?;
            if frame.beside
                && let Some(line) = info.get(i)
            {
                write!(out, "\x1b[{}G{line}", frame.info_col)?;
            }
            writeln!(out, "{}", ansi::RESET)?;
        }
    } else {
        let rows = ctx.geo.rows_for(frame.preview, 0.62).clamp(6, 40);
        let pixels = ctx.thumbs.get(entry, ctx.geo.px(frame.preview, rows));
        let rows_n = usize::from(rows);
        let height = if frame.beside { rows_n.max(info.len()) } else { rows_n };

        write!(out, "{}\x1b[{height}A\x1b[{}G", "\n".repeat(height), left())?;
        ctx.thumbs.place(out, &pixels, frame.preview, rows)?;
        let top = rows_n.saturating_sub(info.len()) / 2;
        for r in 0..height {
            if frame.beside
                && let Some(line) = r.checked_sub(top).and_then(|i| info.get(i))
            {
                write!(out, "\x1b[{}G{line}{}", frame.info_col, ansi::RESET)?;
            }
            if r + 1 < height {
                write!(out, "\x1b[B")?;
            }
        }
        writeln!(out, "\r")?;
    }

    if !frame.beside {
        writeln!(out)?;
        for line in &info {
            writeln!(out, "\x1b[{}G{line}{}", left(), ansi::RESET)?;
        }
    }
    writeln!(out)?;
    out.flush()
}

/// The Get Info panel.
pub fn info(entry: &Entry, all: bool, width: usize) -> Vec<String> {
    let (subtle, bold, reset) = (ansi::subtle(), ansi::BOLD, ansi::RESET);
    let (title, subtitle) = titles(entry, all, width);
    let mut lines = vec![
        title,
        subtitle,
        String::new(),
        format!("{bold}{}Information{reset}", ansi::fg(theme::get().fg)),
    ];
    for (label, value) in fields(entry) {
        let value = fmt::ellipsize(&value, width.saturating_sub(13).max(8));
        lines.push(format!("{subtle}{label:>11}{reset}  {value}"));
    }
    lines
}

/// The name (with tag dots) and `kind · size`, styled.
pub fn titles(entry: &Entry, all: bool, width: usize) -> (String, String) {
    let (subtle, bold, reset) = (ansi::subtle(), ansi::BOLD, ansi::RESET);
    let (dots, dots_w) = fmt::tag_dots(&entry.tags(), reset);
    let name = fmt::ellipsize(&entry.name, width.saturating_sub(dots_w + 2).max(8));
    (
        format!("{dots}{bold}{}{name}{reset}", fmt::name_style(entry)),
        format!("{subtle}{} · {}{reset}", entry.kind_name(), summary(entry, all)),
    )
}

/// The Information rows: dates, dimensions or lines, permissions, owner, where.
pub fn fields(entry: &Entry) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let mut row = |label: &'static str, value: String| rows.push((label, value));

    if let Some(meta) = &entry.meta {
        if let Ok(time) = meta.created() {
            row("Created", fmt::date_long(time));
        }
        row("Modified", fmt::date_long(entry.modified()));
        if let Ok(time) = meta.accessed() {
            row("Opened", fmt::date_long(time));
        }
        match entry.kind() {
            Kind::Image => {
                if let Ok((w, h)) = image::image_dimensions(&entry.path) {
                    row("Dimensions", format!("{w} × {h}"));
                }
            }
            Kind::Code | Kind::Prose => {
                if let Some((lines, words)) = count_text(entry) {
                    row("Lines", lines.to_string());
                    row("Words", words.to_string());
                }
            }
            _ => {}
        }
        let mode = meta.permissions().mode();
        row("Permissions", format!("{}  {:o}", fmt::permissions(mode), mode & 0o7777));
        row("Owner", owner(meta.uid(), meta.gid()));
    }
    if entry.symlink
        && let Ok(target) = std::fs::read_link(&entry.path)
    {
        row("Original", target.display().to_string());
    }
    if let Some(parent) = std::path::absolute(&entry.path).ok().as_deref().and_then(|p| p.parent())
    {
        row("Where", fs::pretty(parent));
    }
    if let tags @ [_, ..] = entry.tags().as_slice() {
        row("Tags", tags.join(", "));
    }
    rows
}

fn read_head(entry: &Entry, limit: u64) -> io::Result<String> {
    let mut buf = Vec::new();
    File::open(&entry.path)?.take(limit).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn count_text(entry: &Entry) -> Option<(usize, usize)> {
    let text = read_head(entry, 4 << 20).ok()?;
    Some((text.lines().count(), text.split_whitespace().count()))
}

/// Highlighted source in a rounded, numbered box.
fn text_box(entry: &Entry, width: usize) -> io::Result<Vec<String>> {
    let text = read_head(entry, 256 << 10)?;
    let total = text.lines().count();
    let shown = total.min(MAX_LINES);

    let t = theme::get();
    let (edge, reset) = (ansi::fg(t.muted), ansi::RESET);
    let number_w = shown.to_string().len().max(2);
    let inner = width.saturating_sub(4);
    let code_w = inner.saturating_sub(number_w + 2);

    let title = fmt::ellipsize(&entry.name, inner.saturating_sub(4));
    let rule = "─".repeat(inner.saturating_sub(title.width() + 1));
    let mut out =
        vec![format!("{edge}╭─ {reset}{}{title}{reset}{edge} {rule}╮{reset}", ansi::BOLD)];

    let mut hl = Highlighter::new(&entry.path, &text);
    for (i, line) in text.lines().take(shown).enumerate() {
        let (code, used) = hl.cut(line, code_w);
        let pad = code_w.saturating_sub(used);
        out.push(format!(
            "{edge}│{reset} {edge}{:>number_w$}{reset}  {code}{reset}{:pad$} {edge}│{reset}",
            i + 1,
            ""
        ));
    }

    let footer = if total > shown {
        format!(" {shown} of {total} lines ")
    } else {
        format!(" {total} lines ")
    };
    let rule = "─".repeat(inner.saturating_sub(footer.width()));
    out.push(format!("{edge}╰{rule}{reset}{}{footer}{reset}{edge}─╯{reset}", ansi::subtle()));
    Ok(out)
}

/// `pwn · users`, from /etc/passwd and /etc/group; the numbers if unknown.
pub fn owner(uid: u32, gid: u32) -> String {
    use std::collections::HashMap;
    use std::sync::LazyLock;
    fn names(file: &str) -> HashMap<u32, String> {
        std::fs::read_to_string(file)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut fields = line.split(':');
                let name = fields.next()?;
                Some((fields.nth(1)?.parse().ok()?, name.to_owned()))
            })
            .collect()
    }
    static USERS: LazyLock<HashMap<u32, String>> = LazyLock::new(|| names("/etc/passwd"));
    static GROUPS: LazyLock<HashMap<u32, String>> = LazyLock::new(|| names("/etc/group"));
    let name =
        |map: &HashMap<u32, String>, id: u32| map.get(&id).cloned().unwrap_or(id.to_string());
    if gid == u32::MAX {
        return name(&USERS, uid);
    }
    format!("{} · {}", name(&USERS, uid), name(&GROUPS, gid))
}

/// Just the user's name, for the list view's Owner column.
pub fn user(uid: u32) -> String {
    owner(uid, u32::MAX)
}
