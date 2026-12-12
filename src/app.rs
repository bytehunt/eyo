use std::io::{self, BufWriter, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::cli::{
    Cli, Command, Display, Env, History, HistoryCommand, Jump, JumpCommand, Ports, ThemeArg,
    Transfer, When,
};
use crate::fs::{self, Cache, Group};
use crate::term::{self, Caps, Geometry, Plain};
use crate::ui::theme::{self, Mode, ansi};
use crate::view::{self, Ctx, Layout, Medium, Thumbs};
use crate::{jump, tui};

pub fn run(cli: &Cli) -> ExitCode {
    match execute(cli) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("eyo: {e}");
            ExitCode::from(2)
        }
    }
}

fn execute(cli: &Cli) -> io::Result<bool> {
    let tty = io::stdout().is_terminal();
    let Some(command) = &cli.command else { return ls(cli, tty) };
    let display = &cli.display;
    match command {
        Command::Env(env) => env_command(env).map(|()| true),
        Command::Jump(j) => jump(j, tty),
        Command::Ports(p) => ports(p, display, tty),
        Command::History(h) => history(h, tty),
        Command::Init(init) => crate::init::print(init).map(|()| true),
        Command::Schema => {
            writeln!(io::stdout().lock(), "{:#}", crate::cli::schema())?;
            Ok(true)
        }
        Command::Completions { shell } => {
            let mut cmd = <Cli as clap::CommandFactory>::command();
            clap_complete::generate(*shell, &mut cmd, "eyo", &mut io::stdout().lock());
            Ok(true)
        }
        Command::Open { dir, all, cwd_file } => {
            let resume = term::Resume::take();
            let start = match dir {
                Some(dir) => match dir.metadata() {
                    Ok(_) => dir.clone(),
                    Err(e) => match jumped(dir) {
                        Some(found) => found,
                        None => {
                            eprintln!("eyo: {}", fs::explain(dir, &e));
                            return Ok(false);
                        }
                    },
                },
                None => PathBuf::from("."),
            };
            icons_for(display, tty);
            let ctx = context(display, tty, false, *all);
            tui::run(&start, &ctx, cwd_file.as_deref(), resume)?;
            Ok(true)
        }
        Command::Look { paths } => {
            let ctx = context(display, tty, false, false);
            let mut out = writer(tty);
            let ok = view::look::paths(&mut out, paths, &ctx)?;
            out.flush()?;
            Ok(ok)
        }
        Command::Tree { paths, depth, all } => {
            icons_for(display, tty);
            let tree = view::tree::Tree::tool(*depth, *all);
            tool(display, tty, |out, _| view::tree::show(out, paths, tree))
        }
        Command::Du { paths } => {
            tool(display, tty, |out, ctx| view::du::show(out, paths, ctx.geo.cols))
        }
        Command::Stats { paths, all } => {
            tool(display, tty, |out, _| view::stats::show(out, paths, *all))
        }
        Command::Hex { paths } => tool(display, tty, |out, _| view::hex::paths(out, paths)),
    }
}

/// The default command: list folders, print files.
fn ls(cli: &Cli, tty: bool) -> io::Result<bool> {
    let ls = &cli.ls;
    if ls.json {
        let (groups, ok) = collect(ls);
        let mut out = BufWriter::with_capacity(1 << 16, io::stdout().lock());
        view::json::groups(&mut out, &groups, ls.all)?;
        out.flush()?;
        return Ok(ok);
    }
    let ctx = context(&cli.display, tty, ls.plain, ls.all);
    if cli.wants_cat() {
        return view::cat::paths(&ls.paths, &ctx, ls.paging);
    }
    // The default: a tree of icons and names (`-C` side by side), text only, quick on any machine.
    if tty && !ls.plain && !ls.list && !ls.grid && !ls.group && !ls.directory {
        icons_for(&cli.display, tty);
        let tree = view::tree::Tree {
            depth: (!ls.recursive).then_some(ls.level.max(1)),
            all: ls.all,
            ignored: false,
            order: ls.order(),
            bare: true,
            columns: ls.columns,
        };
        let mut out = writer(tty);
        let ok = view::tree::show(&mut out, &ls.paths, tree)?;
        out.flush()?;
        return Ok(ok);
    }
    let (groups, ok) = collect(ls);
    let layout = if ls.list {
        Layout::List
    } else if ctx.thumbs.medium == Medium::Off {
        Layout::Plain
    } else {
        Layout::Icons(ls.size.columns())
    };
    let mut out = writer(tty);
    view::groups(&mut out, groups, layout, ls.group, &ctx)?;
    out.flush()?;
    Ok(ok)
}

/// What `-d` and `-R` ask for, as groups to list.
fn collect(ls: &crate::cli::Ls) -> (Vec<Group>, bool) {
    if ls.directory {
        Group::themselves(&ls.paths, ls.order())
    } else if ls.recursive {
        Group::collect(&Group::below(&ls.paths, ls.all), ls.all, ls.order())
    } else {
        Group::collect(&ls.paths, ls.all, ls.order())
    }
}

/// The small tools: buffered output, plain in a pipe.
fn tool(
    display: &Display,
    tty: bool,
    f: impl FnOnce(&mut BufWriter<Box<dyn Write>>, &Ctx) -> io::Result<bool>,
) -> io::Result<bool> {
    let ctx = context(display, tty, false, false);
    let mut out = writer(tty);
    let ok = f(&mut out, &ctx)?;
    out.flush()?;
    Ok(ok)
}

/// `--icons`, else `$EYO_ICONS`; `auto` means on a terminal.
fn icons_for(display: &Display, tty: bool) {
    use clap::ValueEnum;
    let env = std::env::var("EYO_ICONS").ok().and_then(|v| When::from_str(&v, true).ok());
    let when = if display.icons == When::Auto { env.unwrap_or(When::Auto) } else { display.icons };
    crate::ui::icons::init(match when {
        When::Always => true,
        When::Never => false,
        When::Auto => tty,
    });
}

/// Probe the terminal once and fix the theme.
fn context(display: &Display, tty: bool, plain: bool, all: bool) -> Ctx {
    let caps = probe(display.graphics, tty && !plain);
    theme::init(mode(display.theme, caps), colors(caps));
    let medium = medium(display.transfer, caps);
    let cache = (!display.no_cache && medium != Medium::Off).then(Cache::open).flatten();
    Ctx { geo: Geometry::detect(), thumbs: Thumbs { cache, medium }, all, tty }
}

/// The direnv side of eyo, which never touches the terminal.
fn env_command(env: &Env) -> io::Result<()> {
    use crate::env::{self, nix};
    let print = |rc: PathBuf| writeln!(io::stdout().lock(), "{}", rc.display());
    match env {
        Env::Hook { shell } => env::hook(*shell),
        Env::Allow { path } => env::allow(path),
        Env::Deny { path } => env::deny(path),
        Env::Reload { path } => env::reload(path),
        Env::Diff { shell, visit } => {
            if *visit && let Err(e) = jump::visit() {
                eprintln!("eyo: jump: {e}");
            }
            env::diff(*shell)
        }
        Env::Dump => env::dump(),
        Env::UseFlake { reference } => nix::env(&nix::Source::Flake(reference)).and_then(print),
        Env::UseNix { file } => nix::env(&nix::Source::File(file)).and_then(print),
    }
}

fn jump(j: &Jump, tty: bool) -> io::Result<bool> {
    match &j.command {
        Some(JumpCommand::Add { paths }) => return jump::add(paths).map(|()| true),
        Some(JumpCommand::Forget { paths }) => return jump::forget(paths).map(|()| true),
        None => {}
    }
    let text = jump::load()?;
    let dirs = jump::fold(&text);
    let now = jump::now();
    let mut stdout = io::stdout().lock();
    if j.interactive {
        picker_theme();
        let Some(path) = jump::pick::run(&dirs, &j.keywords, now)? else { return Ok(false) };
        writeln!(stdout, "{path}")?;
        // Not under `zi`: a program can't move its shell, so say what can.
        if stdout.is_terminal() {
            let shell = std::env::var("SHELL").unwrap_or_default();
            let shell = shell.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("zsh");
            eprintln!(
                "{}to go there, use zi: eval \"$(eyo init {shell})\" sets it up{}",
                ansi::subtle(),
                ansi::RESET
            );
        }
        return Ok(true);
    }
    let hits = jump::matches(&dirs, &j.keywords, now);
    if j.list || j.json {
        let hits: Vec<_> =
            jump::top_tier(hits).into_iter().filter(|h| jump::exists(h.dir.path)).collect();
        drop(stdout);
        let mut out = writer(tty);
        theme::init(theme::mode_from_env().unwrap_or(Mode::Dark), theme::Colors::default());
        let (subtle, bold, reset) = (ansi::subtle(), ansi::BOLD, ansi::RESET);
        for h in &hits {
            if j.json {
                let visited = i64::try_from(h.dir.last)
                    .ok()
                    .and_then(|s| jiff::Timestamp::from_second(s).ok())
                    .map(|t| t.to_string());
                let record = serde_json::json!({
                    "path": h.dir.path, "score": h.score, "rank": h.dir.rank, "visited": visited,
                });
                writeln!(out, "{record}")?;
            } else {
                let pretty = fs::pretty(Path::new(h.dir.path));
                let (parent, name) =
                    pretty.rsplit_once('/').map_or(("", pretty.as_str()), |(p, n)| (p, n));
                let sep = if parent.is_empty() && !pretty.contains('/') { "" } else { "/" };
                let score = h.score.clamp(0.0, 9999.0);
                writeln!(
                    out,
                    "{subtle}{score:>6.1}{reset}  {subtle}{parent}{sep}{reset}{bold}{name}{reset}"
                )?;
            }
        }
        out.flush()?;
        return Ok(!hits.is_empty());
    }
    match jump::best(&hits) {
        Some(hit) => {
            writeln!(stdout, "{}", hit.dir.path)?;
            Ok(true)
        }
        None => {
            let what = if j.keywords.is_empty() {
                "no folders yet: cd around and eyo learns them".to_owned()
            } else {
                format!("no folder matches {:?}", j.keywords.join(" "))
            };
            eprintln!("eyo: {what}");
            Ok(false)
        }
    }
}

fn ports(p: &Ports, display: &Display, tty: bool) -> io::Result<bool> {
    if p.kill {
        return crate::ports::kill(&p.ports, p.force);
    }
    if p.json {
        let mut out = BufWriter::new(io::stdout().lock());
        let ok = crate::ports::json(&mut out, &p.ports)?;
        out.flush()?;
        return Ok(ok);
    }
    let ctx = context(display, tty, false, false);
    if p.list || !tty || !io::stdin().is_terminal() {
        let mut out = writer(tty);
        let ok = crate::ports::list(&mut out, &p.ports)?;
        out.flush()?;
        return Ok(ok);
    }
    crate::ports::run(&p.ports, &ctx)?;
    Ok(true)
}

/// `eyo open proj` with no `proj` here: the folder `z proj` would go to.
fn jumped(word: &Path) -> Option<PathBuf> {
    let word = word.to_str().filter(|w| !w.contains('/'))?;
    let text = jump::load().ok()?;
    let dirs = jump::fold(&text);
    let hits = jump::matches(&dirs, &[word.to_owned()], jump::now());
    jump::best(&hits).map(|h| PathBuf::from(h.dir.path))
}

/// Buffered stdout; escape sequences are stripped when it is not a terminal.
fn writer(tty: bool) -> BufWriter<Box<dyn Write>> {
    let stdout = io::stdout().lock();
    let sink: Box<dyn Write> = if tty { Box::new(stdout) } else { Box::new(Plain::new(stdout)) };
    BufWriter::with_capacity(1 << 16, sink)
}

fn probe(flag: When, interactive: bool) -> Caps {
    match (graphics(flag), interactive) {
        (When::Never, _) | (When::Auto, false) => Caps::default(),
        (When::Auto, true) => term::probe(),
        (When::Always, interactive) => {
            Caps { graphics: true, ..if interactive { term::probe() } else { Caps::default() } }
        }
    }
}

/// `--graphics`, else `$EYO_GRAPHICS`; dumb terminals and CI never get probed,
/// so nothing ever waits on a reply that will not come.
fn graphics(flag: When) -> When {
    use clap::ValueEnum;
    let env = |k| std::env::var(k).ok().filter(|v| !v.is_empty());
    if flag != When::Auto {
        return flag;
    }
    if let Some(w) = env("EYO_GRAPHICS").and_then(|v| When::from_str(&v, true).ok()) {
        return w;
    }
    if env("TERM").as_deref() == Some("dumb") || env("CI").is_some() {
        return When::Never;
    }
    When::Auto
}

fn colors(caps: Caps) -> theme::Colors {
    theme::Colors {
        background: caps.background,
        foreground: caps.foreground,
        palette: caps.palette,
    }
}

/// The pickers draw on the terminal even with stdout captured (Ctrl+R,
/// `zi`), so they ask it for its colours themselves.
fn picker_theme() {
    let caps = if graphics(When::Auto) == When::Never { Caps::default() } else { term::probe() };
    theme::init(mode(ThemeArg::Auto, caps), colors(caps));
}

fn mode(theme: ThemeArg, caps: Caps) -> Mode {
    match theme {
        ThemeArg::Dark => Mode::Dark,
        ThemeArg::Light => Mode::Light,
        ThemeArg::Auto => {
            caps.background.map(theme::mode_for).or_else(theme::mode_from_env).unwrap_or(Mode::Dark)
        }
    }
}

fn medium(transfer: Transfer, caps: Caps) -> Medium {
    match transfer {
        _ if !caps.graphics => Medium::Off,
        Transfer::Direct => Medium::Direct,
        Transfer::Auto if !caps.files => Medium::Direct,
        Transfer::File | Transfer::Auto => Medium::File,
    }
}

fn history(h: &History, tty: bool) -> io::Result<bool> {
    use crate::history;
    if let Some(HistoryCommand::Add { exit, took, session, dir, command }) = &h.command {
        let command = command.join(" ");
        let run = history::Add { command: &command, exit: *exit, took: *took, session, dir };
        return history::add(&run).map(|()| true);
    }
    let text = history::load()?;
    let runs = history::parse(&text);
    let pick = !h.list && !h.json && io::stdin().is_terminal() && term::tty_available();
    if pick {
        picker_theme();
        let Some((command, run)) = history::pick::run(&runs, &h.query, &h.session)? else {
            return Ok(false);
        };
        let mut out = io::stdout().lock();
        if h.widget {
            writeln!(out, "{}", if run { "run" } else { "edit" })?;
        }
        writeln!(out, "{command}")?;
        return Ok(true);
    }
    let words: Vec<String> = h.query.split_whitespace().map(str::to_owned).collect();
    let entries = history::entries(&runs, history::Scope::All, "", "");
    let mut out = writer(tty);
    let mut shown = 0;
    for e in entries.iter().filter(|e| history::score(&words, &e.last.command).is_some()) {
        if shown == h.limit {
            break;
        }
        shown += 1;
        if h.json {
            let time = (e.last.time > 0)
                .then(|| i64::try_from(e.last.time).ok())
                .flatten()
                .and_then(|s| jiff::Timestamp::from_second(s).ok())
                .map(|t| t.to_string());
            let record = serde_json::json!({
                "command": e.last.command, "exit": e.last.exit, "took_ms": e.last.took,
                "dir": e.last.dir, "runs": e.count, "time": time,
            });
            writeln!(out, "{record}")?;
        } else {
            writeln!(out, "{}", e.last.command)?;
        }
    }
    out.flush()?;
    Ok(shown > 0)
}
