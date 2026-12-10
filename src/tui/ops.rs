use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;

use super::state::Clip;

pub fn trash(paths: &[PathBuf]) -> Result<(), String> {
    trash::delete_all(paths).map_err(|e| e.to_string())
}

pub fn rename(from: &Path, name: &str) -> io::Result<PathBuf> {
    let to = from.with_file_name(name);
    if to.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{name} already exists")));
    }
    fs::rename(from, &to)?;
    Ok(to)
}

/// A trailing `/` makes a folder; anything else an empty file.
pub fn create(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let path = dir.join(name.trim_end_matches('/'));
    if name.ends_with('/') {
        fs::create_dir_all(&path)?;
    } else {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::File::create_new(&path)?;
    }
    Ok(path)
}

/// Copy or move into `dest`, never overwriting: clashes become
/// "name copy", "name copy 2", … like Finder.
pub fn paste(clip: Clip, sources: &[PathBuf], dest: &Path) -> io::Result<usize> {
    paste_over(clip, sources, dest, false)
}

/// `paste`, but with `force` a clash replaces what is there (yazi's `P`).
pub fn paste_over(clip: Clip, sources: &[PathBuf], dest: &Path, force: bool) -> io::Result<usize> {
    let inside = fs::canonicalize(dest)?;
    for src in sources {
        let Some(name) = src.file_name() else { continue };
        let real = fs::canonicalize(src).ok();
        // Copying a folder into itself would never end.
        if src.is_dir() && real.as_ref().is_some_and(|s| inside.starts_with(s)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("can't put {} inside itself", name.to_string_lossy()),
            ));
        }
        let target = dest.join(name);
        let there = fs::canonicalize(&target).ok();
        // Replacing a file with itself, or a folder holding the source, would lose it.
        let keeps_source = there.is_some_and(|t| real.as_ref().is_some_and(|s| s.starts_with(t)));
        let to = if force && !keeps_source {
            if target.symlink_metadata().is_ok() {
                remove(&target)?;
            }
            target
        } else {
            free_name(&target)
        };
        match clip {
            Clip::Copy => copy(src, &to)?,
            Clip::Cut => {
                if fs::rename(src, &to).is_err() {
                    copy(src, &to)?;
                    remove(src)?;
                }
            }
        }
    }
    Ok(sources.len())
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)
    } else if meta.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(from, to).map(drop)
    }
}

/// Delete for good, skipping the Trash (yazi's `D`).
pub fn delete(paths: &[PathBuf]) -> io::Result<()> {
    paths.iter().try_for_each(|p| remove(p))
}

/// Symlink each source into `dest`; `relative` links survive moving both together.
pub fn link(sources: &[PathBuf], dest: &Path, relative: bool) -> io::Result<usize> {
    for src in sources {
        let Some(name) = src.file_name() else { continue };
        let target = if relative { relative_to(src, dest)? } else { src.clone() };
        std::os::unix::fs::symlink(target, free_name(&dest.join(name)))?;
    }
    Ok(sources.len())
}

pub fn hardlink(sources: &[PathBuf], dest: &Path) -> io::Result<usize> {
    for src in sources {
        let Some(name) = src.file_name() else { continue };
        fs::hard_link(src, free_name(&dest.join(name)))?;
    }
    Ok(sources.len())
}

/// The way from folder `from` to `path`, through `..` where needed. The
/// folders are resolved, the file itself is not, so a link to a link stays one.
fn relative_to(path: &Path, from: &Path) -> io::Result<PathBuf> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let target = fs::canonicalize(parent)?.join(path.file_name().unwrap_or_default());
    let from = fs::canonicalize(from)?;
    let (target, from): (Vec<_>, Vec<_>) =
        (target.components().collect(), from.components().collect());
    let common = target.iter().zip(&from).take_while(|(a, b)| a == b).count();
    let mut out: PathBuf = from[common..].iter().map(|_| "..").collect();
    out.extend(&target[common..]);
    Ok(out)
}

/// What the bulk-rename file lists: names relative to `dir` when inside it.
pub fn bulk_names(dir: &Path, paths: &[PathBuf]) -> String {
    let mut text = String::new();
    for path in paths {
        text.push_str(&path.strip_prefix(dir).unwrap_or(path).to_string_lossy());
        text.push('\n');
    }
    text
}

/// The renames the edited list asks for, checked before anything moves:
/// one line per file, no empty names, no two files given the same name, and
/// nothing overwritten that isn't itself being renamed.
pub fn bulk_plan(
    dir: &Path,
    paths: &[PathBuf],
    edited: &str,
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let mut lines: Vec<&str> = edited.lines().map(|l| l.trim_end_matches('\r')).collect();
    while lines.last() == Some(&"") && lines.len() > paths.len() {
        lines.pop();
    }
    if lines.len() != paths.len() {
        return Err(format!(
            "{} names for {}: nothing renamed",
            lines.len(),
            crate::ui::fmt::count(paths.len(), "file")
        ));
    }
    let mut plan = Vec::new();
    let mut taken = std::collections::HashSet::new();
    for (from, line) in paths.iter().zip(lines) {
        if line.is_empty() {
            return Err("an empty name: nothing renamed".into());
        }
        let to = dir.join(line);
        if !taken.insert(to.clone()) {
            return Err(format!("two files named {line}: nothing renamed"));
        }
        if to != *from {
            plan.push((from.clone(), to));
        }
    }
    let moving: std::collections::HashSet<&PathBuf> = plan.iter().map(|(from, _)| from).collect();
    if let Some((_, to)) =
        plan.iter().find(|(_, to)| to.symlink_metadata().is_ok() && !moving.contains(to))
    {
        let name = to.strip_prefix(dir).unwrap_or(to).display();
        return Err(format!("{name} already exists: nothing renamed"));
    }
    Ok(plan)
}

/// Carry out a plan through temporary names, so swaps and cycles work; a
/// failure puts back what it can.
pub fn bulk_apply(plan: &[(PathBuf, PathBuf)]) -> io::Result<usize> {
    let mut staged: Vec<(PathBuf, &Path, &Path)> = Vec::new();
    let undo = |staged: &[(PathBuf, &Path, &Path)]| {
        for (tmp, _, from) in staged {
            let _ = fs::rename(tmp, from);
        }
    };
    for (i, (from, to)) in plan.iter().enumerate() {
        let tmp = from.with_file_name(format!(".eyo-rename-{}-{i}", std::process::id()));
        if let Err(e) = fs::rename(from, &tmp) {
            undo(&staged);
            return Err(e);
        }
        staged.push((tmp, to, from));
    }
    for (done, (tmp, to, _)) in staged.iter().enumerate() {
        let moved = match to.parent() {
            Some(parent) => fs::create_dir_all(parent).and_then(|()| fs::rename(tmp, to)),
            None => fs::rename(tmp, to),
        };
        if let Err(e) = moved {
            undo(&staged[done..]);
            return Err(e);
        }
    }
    Ok(plan.len())
}

/// `cmd` run by `sh` in `cwd`, with the selected files as `$@` (yazi's `;` and `:`).
pub fn shell(cmd: &str, cwd: &Path, files: &[PathBuf]) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(cmd).arg("sh").args(files).current_dir(cwd);
    command
}

/// Files below `dir` whose names contain `query` (smart case), as entries
/// named by their path from `dir`.
pub fn search_names(dir: &Path, query: &str, hidden: bool) -> Vec<crate::fs::Entry> {
    let matches = smart_case(query);
    crate::fs::walk::walker(dir, hidden)
        .build()
        .filter_map(Result::ok)
        .filter(|d| d.depth() > 0 && matches(&d.file_name().to_string_lossy()))
        .take(SEARCH_LIMIT)
        .map(|d| found(dir, d.into_path()))
        .collect()
}

/// Files below `dir` whose contents contain `query`: ripgrep when it is
/// installed, else a plain walk that skips binaries and huge files.
pub fn search_contents(dir: &Path, query: &str, hidden: bool) -> Vec<crate::fs::Entry> {
    let mut rg = Command::new("rg");
    rg.args(["--files-with-matches", "--smart-case", "--fixed-strings", "--no-messages"]);
    if hidden {
        rg.arg("-uu");
    }
    rg.arg("--").arg(query).current_dir(dir).stdin(Stdio::null()).stderr(Stdio::null());
    if let Ok(out) = rg.output() {
        return String::from_utf8_lossy(&out.stdout)
            .lines()
            .take(SEARCH_LIMIT)
            .map(|line| found(dir, dir.join(line)))
            .collect();
    }
    let matches = smart_case(query);
    crate::fs::walk::walker(dir, hidden)
        .build()
        .filter_map(Result::ok)
        .filter(|d| d.file_type().is_some_and(|t| t.is_file()))
        .filter(|d| d.metadata().is_ok_and(|m| m.len() <= 8 << 20))
        .filter(|d| {
            fs::read(d.path()).is_ok_and(|bytes| {
                !bytes[..bytes.len().min(8 << 10)].contains(&0)
                    && matches(&String::from_utf8_lossy(&bytes))
            })
        })
        .take(SEARCH_LIMIT)
        .map(|d| found(dir, d.into_path()))
        .collect()
}

const SEARCH_LIMIT: usize = 2000;

fn found(dir: &Path, path: PathBuf) -> crate::fs::Entry {
    let name = path.strip_prefix(dir).unwrap_or(&path).to_string_lossy().into_owned();
    crate::fs::Entry::new(path, name)
}

/// Lower-case queries match any case; one capital makes it exact.
fn smart_case(query: &str) -> impl Fn(&str) -> bool + use<> {
    let sensitive = query.chars().any(char::is_uppercase);
    let query = if sensitive { query.to_owned() } else { query.to_lowercase() };
    move |text| {
        if sensitive { text.contains(&query) } else { text.to_lowercase().contains(&query) }
    }
}

fn remove(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

pub fn free_name(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (1..)
        .map(|n| match n {
            1 => path.with_file_name(format!("{stem} copy{ext}")),
            n => path.with_file_name(format!("{stem} copy {n}{ext}")),
        })
        .find(|p| !p.exists())
        .expect("an unbounded search finds a free name")
}

/// Open with the desktop's default app, detached.
pub fn open(path: &Path) -> io::Result<()> {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    Command::new(opener)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

/// Run `$VISUAL`/`$EDITOR` in the foreground.
pub fn edit(path: &Path, line: Option<usize>) -> io::Result<()> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or("vi");
    let mut command = Command::new(program);
    command.args(parts).args(at_line(program, path, line));
    command.status().map(drop)
}

/// The arguments that open `path` at `line` (1-based), in the spelling the
/// editor understands; an editor we don't know just gets the path.
fn at_line(program: &str, path: &Path, line: Option<usize>) -> Vec<std::ffi::OsString> {
    let name = Path::new(program).file_name().and_then(|n| n.to_str()).unwrap_or(program);
    let Some(line) = line.filter(|&l| l > 1) else { return vec![path.into()] };
    let joined = |sep: &str| {
        let mut arg = path.as_os_str().to_owned();
        arg.push(format!("{sep}{line}"));
        arg
    };
    match name {
        "vi" | "vim" | "nvim" | "gvim" | "nano" | "emacs" | "emacsclient" | "micro" | "kak"
        | "mg" | "joe" | "ne" => vec![format!("+{line}").into(), path.into()],
        "hx" | "helix" | "zed" | "subl" => vec![joined(":")],
        "code" | "codium" | "cursor" => vec!["--goto".into(), joined(":")],
        _ => vec![path.into()],
    }
}

/// Put `text` on the system clipboard through the terminal (OSC 52).
pub fn clipboard(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", B64.encode(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finder_style_copies() {
        let dir = std::env::temp_dir().join(format!("eyo-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        fs::write(&file, "x").unwrap();
        assert_eq!(free_name(&file), dir.join("a copy.txt"));
        fs::write(dir.join("a copy.txt"), "x").unwrap();
        assert_eq!(free_name(&file), dir.join("a copy 2.txt"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn never_copies_a_folder_into_itself() {
        let dir = std::env::temp_dir().join(format!("eyo-self-{}", std::process::id()));
        fs::create_dir_all(dir.join("inner")).unwrap();
        assert!(paste(Clip::Copy, std::slice::from_ref(&dir), &dir.join("inner")).is_err());
        assert!(paste(Clip::Cut, std::slice::from_ref(&dir), &dir).is_err());
        assert!(dir.join("inner").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bulk_renames_swap_and_refuse_clashes() {
        let dir = std::env::temp_dir().join(format!("eyo-ops-bulk-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for (name, body) in [("a", "A"), ("b", "B"), ("c", "C")] {
            fs::write(dir.join(name), body).unwrap();
        }
        let paths = [dir.join("a"), dir.join("b")];
        assert_eq!(bulk_names(&dir, &paths), "a\nb\n");
        let plan = bulk_plan(&dir, &paths, "b\na\n").unwrap();
        assert_eq!(bulk_apply(&plan).unwrap(), 2);
        assert_eq!(fs::read_to_string(dir.join("a")).unwrap(), "B", "swapped");
        assert!(bulk_plan(&dir, &paths, "a\n").is_err(), "a line went missing");
        assert!(bulk_plan(&dir, &paths, "x\nx\n").is_err(), "two files, one name");
        assert!(bulk_plan(&dir, &paths, "c\nb\n").is_err(), "c is not being renamed");
        assert!(bulk_plan(&dir, &paths, "a\nb\n").unwrap().is_empty(), "nothing changed");
        let plan = bulk_plan(&dir, &paths, "a\nsub/b2\n").unwrap();
        bulk_apply(&plan).unwrap();
        assert!(dir.join("sub/b2").exists(), "new folders are made");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn links_and_forced_pastes() {
        let dir = std::env::temp_dir().join(format!("eyo-ops-links-{}", std::process::id()));
        fs::create_dir_all(dir.join("in/deep")).unwrap();
        fs::write(dir.join("in/f"), "new").unwrap();
        assert_eq!(
            relative_to(&dir.join("in/f"), &dir.join("in/deep")).unwrap(),
            Path::new("../f")
        );
        link(&[dir.join("in/f")], &dir, true).unwrap();
        assert_eq!(fs::read_link(dir.join("f")).unwrap(), Path::new("in/f"));
        fs::remove_file(dir.join("f")).unwrap();

        fs::write(dir.join("f"), "old").unwrap();
        paste_over(Clip::Copy, &[dir.join("in/f")], &dir, true).unwrap();
        assert_eq!(fs::read_to_string(dir.join("f")).unwrap(), "new", "overwritten");
        paste_over(Clip::Copy, &[dir.join("f")], &dir, true).unwrap();
        assert!(dir.join("f").exists() && dir.join("f copy").exists(), "never onto itself");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn searches_names_with_smart_case() {
        let dir = std::env::temp_dir().join(format!("eyo-ops-search-{}", std::process::id()));
        fs::create_dir_all(dir.join("x/y")).unwrap();
        fs::write(dir.join("x/y/Notes.md"), "hello world").unwrap();
        fs::write(dir.join("notes.txt"), "bye").unwrap();
        let names = |q| -> Vec<String> {
            let mut v: Vec<_> = search_names(&dir, q, false).into_iter().map(|e| e.name).collect();
            v.sort();
            v
        };
        assert_eq!(names("notes"), ["notes.txt", "x/y/Notes.md"]);
        assert_eq!(names("Notes"), ["x/y/Notes.md"]);
        let hits: Vec<_> =
            search_contents(&dir, "world", false).into_iter().map(|e| e.name).collect();
        assert_eq!(hits, ["x/y/Notes.md"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn opens_editors_at_the_line() {
        let p = Path::new("/x/a.rs");
        let args = |program, line| -> Vec<String> {
            at_line(program, p, line).iter().map(|a| a.to_string_lossy().into_owned()).collect()
        };
        assert_eq!(args("nvim", Some(42)), ["+42", "/x/a.rs"]);
        assert_eq!(args("/usr/bin/vim", Some(42)), ["+42", "/x/a.rs"]);
        assert_eq!(args("hx", Some(42)), ["/x/a.rs:42"]);
        assert_eq!(args("code", Some(42)), ["--goto", "/x/a.rs:42"]);
        assert_eq!(args("someeditor", Some(42)), ["/x/a.rs"], "unknown editors get the path");
        assert_eq!(args("nvim", Some(1)), ["/x/a.rs"], "line 1 needs nothing");
    }
}
