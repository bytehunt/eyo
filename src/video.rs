//! Videos played inside the terminal. ffmpeg decodes frames already scaled
//! to fit; each is sent as raw pixels (a temp file locally, zlib over SSH)
//! under one of two image ids in turn, so a new frame is up before the old
//! one goes and nothing flickers. ffplay plays the sound when it's there.
//! Frames that come late are dropped, so the picture keeps time.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind,
};

use crate::term::input::{Input, Reader};
use crate::term::{Geometry, Screen, kitty};
use crate::ui::button::{self, Look};
use crate::ui::fmt;
use crate::ui::theme::{self, ansi};
use crate::view::Medium;

static FFMPEG: LazyLock<Option<PathBuf>> = LazyLock::new(|| which("ffmpeg"));
static FFPLAY: LazyLock<Option<PathBuf>> = LazyLock::new(|| which("ffplay"));

fn which(bin: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(bin)).find(|p| p.is_file())
}

/// Whether videos can play here: ffmpeg installed and a graphics terminal.
pub fn plays(medium: Medium) -> bool {
    medium != Medium::Off && FFMPEG.is_some()
}

/// Play `path` full screen until closed.
pub fn run(screen: &mut Screen, path: &Path, medium: Medium) -> io::Result<()> {
    let probe = probe(path).ok_or_else(|| io::Error::other("not a video ffmpeg can read"))?;
    kitty::free(&mut screen.out)?;
    screen.out.write_all(b"\x1b[2J")?;
    let mut player = Player::new(path, probe, medium);
    let result = player.run(screen);
    player.audio.stop();
    kitty::free(&mut screen.out)?;
    screen.out.write_all(b"\x1b[2J")?;
    screen.out.flush()?;
    result
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Probe {
    w: u32,
    h: u32,
    fps: f64,
    /// Seconds; 0 when unknown (a live stream).
    duration: f64,
}

fn probe(path: &Path) -> Option<Probe> {
    let out = Command::new(FFMPEG.as_ref()?)
        .args(["-hide_banner", "-nostdin", "-i"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .ok()?;
    parse_probe(&String::from_utf8_lossy(&out.stderr))
}

/// What `ffmpeg -i` says about the first video stream and the length.
fn parse_probe(text: &str) -> Option<Probe> {
    let duration = text
        .split("Duration: ")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .and_then(|hms| {
            let mut secs = 0.0;
            for part in hms.trim().split(':') {
                secs = secs * 60.0 + part.parse::<f64>().ok()?;
            }
            Some(secs)
        })
        .unwrap_or(0.0);
    let line = text.lines().find(|l| l.contains("Video:"))?;
    let (w, h) = line.split([' ', ',']).find_map(|word| {
        let (w, h) = word.split_once('x')?;
        Some((w.parse::<u32>().ok().filter(|&w| w > 0)?, h.parse::<u32>().ok().filter(|&h| h > 0)?))
    })?;
    let rate = |unit: &str| {
        line.split(',').find_map(|part| part.trim().strip_suffix(unit)?.trim().parse::<f64>().ok())
    };
    let fps = rate(" fps").or_else(|| rate(" tbr")).filter(|f| *f > 0.0).unwrap_or(25.0);
    Some(Probe { w, h, fps, duration })
}

/// ffmpeg turning the file into raw frames from `start`, read on a thread.
struct Decoder {
    child: Child,
    frames: Receiver<Vec<u8>>,
    start: f64,
    fps: f64,
    /// Frames taken so far: the next one is at `start + next / fps`.
    next: u64,
}

impl Decoder {
    fn spawn(path: &Path, start: f64, (w, h): (u32, u32), fps: f64) -> io::Result<Self> {
        let tool = FFMPEG.as_ref().ok_or_else(|| io::Error::other("ffmpeg not installed"))?;
        let mut child = Command::new(tool)
            .args(["-nostdin", "-v", "quiet", "-ss", &format!("{start:.3}"), "-i"])
            .arg(path)
            .args(["-an", "-sn", "-vf"])
            .arg(format!("fps={fps},scale={w}:{h}:flags=bilinear"))
            .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut pipe = child.stdout.take().expect("piped stdout");
        let size = (w * h * 3) as usize;
        let (tx, frames) = sync_channel(3);
        std::thread::spawn(move || {
            loop {
                let mut frame = vec![0; size];
                if pipe.read_exact(&mut frame).is_err() || tx.send(frame).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, frames, start, fps, next: 0 })
    }

    fn time(&self) -> f64 {
        self.start + self.next as f64 / self.fps
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// ffplay with no window: the sound, from a given second.
#[derive(Default)]
struct Audio(Option<Child>);

impl Audio {
    fn start(&mut self, path: &Path, at: f64, volume: u8, speed: f64) {
        self.stop();
        let Some(tool) = FFPLAY.as_ref() else { return };
        let mut cmd = Command::new(tool);
        cmd.args(["-nodisp", "-autoexit", "-loglevel", "quiet", "-ss", &format!("{at:.3}")])
            .args(["-volume", &volume.to_string()]);
        // Faster or slower, at the same pitch.
        if speed != 1.0 {
            cmd.args(["-af", &format!("atempo={speed}")]);
        }
        self.0 = cmd
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Act {
    Toggle,
    Skip(f64),
    Seek(f64),
    Mute,
    /// Louder or quieter, in percent.
    Volume(i8),
    /// The next speed up (or down).
    Speed(bool),
    Close,
}

/// Where things go on screen, 1-based rows and columns.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Layout {
    /// The decoded frame's size in pixels.
    frame: (u32, u32),
    /// Its top-left cell and how many cells it covers.
    at: (u16, u16),
    cells: (u16, u16),
    /// The seek bar: its row and columns.
    bar: (u16, u16, u16),
    /// The buttons' row.
    dock: u16,
}

fn layout(geo: Geometry, p: Probe, medium: Medium) -> Layout {
    // Blank first and last rows (some terminals paint edge rows into the
    // window padding), a title, the picture, the seek bar, the buttons.
    let rows = geo.rows.max(8);
    let (top, bottom) = (3, rows.saturating_sub(4));
    let (cols, vrows) = (geo.cols.saturating_sub(4).max(1), bottom.saturating_sub(top) + 1);
    let (aw, ah) = geo.px(cols, vrows);
    let scale = (aw as f64 / p.w as f64).min(ah as f64 / p.h as f64);
    let (dw, dh) = ((p.w as f64 * scale).max(2.0), (p.h as f64 * scale).max(2.0));
    // Decode no bigger than shown, and smaller over the tty, where every
    // byte crosses the connection.
    let cap = if medium == Medium::File { 960.0 } else { 640.0 };
    let shrink = (cap / dw).min(1.0);
    let even = |v: f64| ((v * shrink) as u32 / 2 * 2).max(2);
    let frame = (even(dw), even(dh));
    let (cw, ch) = (f64::from(geo.cell_w.max(1)), f64::from(geo.cell_h.max(1)));
    let cells =
        (((dw / cw).round() as u16).clamp(1, cols), ((dh / ch).round() as u16).clamp(1, vrows));
    let at = (top + (vrows - cells.1) / 2, 3 + (cols - cells.0) / 2);
    Layout { frame, at, cells, bar: (rows - 2, 3, geo.cols.saturating_sub(2)), dock: rows - 1 }
}

struct Player<'a> {
    path: &'a Path,
    probe: Probe,
    medium: Medium,
    geo: Geometry,
    layout: Layout,
    fps: f64,
    decoder: Option<Decoder>,
    /// A frame read early, waiting for its time.
    pending: Option<Vec<u8>>,
    audio: Audio,
    muted: bool,
    volume: u8,
    /// How fast it plays: 1 is normal.
    speed: f64,
    /// The last key or pointer move: while playing, the controls hide after a while.
    active: Instant,
    /// The position at `since`, and whether the clock runs.
    base: f64,
    since: Instant,
    paused: bool,
    ended: bool,
    /// Frames shown and dropped since `window`: when the terminal can't keep
    /// up, the frame rate comes down so playback stays smooth.
    drawn: u32,
    dropped: u32,
    window: Instant,
    /// Which of the two image ids is on screen.
    shown: Option<u32>,
    hover: Option<(u16, u16)>,
    buttons: Vec<(u16, u16, u16, Act)>,
}

const IDS: [u32; 2] = [7_700_001, 7_700_002];

impl<'a> Player<'a> {
    fn new(path: &'a Path, probe: Probe, medium: Medium) -> Self {
        let geo = Geometry::detect();
        // Over the tty, fewer frames: each one is bytes on the wire.
        let fps = probe.fps.min(if medium == Medium::File { 24.0 } else { 15.0 });
        Self {
            path,
            probe,
            medium,
            geo,
            layout: layout(geo, probe, medium),
            fps,
            decoder: None,
            pending: None,
            audio: Audio::default(),
            muted: medium != Medium::File,
            volume: 100,
            speed: 1.0,
            active: Instant::now(),
            base: 0.0,
            since: Instant::now(),
            paused: false,
            ended: false,
            drawn: 0,
            dropped: 0,
            window: Instant::now(),
            shown: None,
            hover: None,
            buttons: Vec::new(),
        }
    }

    fn pos(&self) -> f64 {
        let at = if self.paused {
            self.base
        } else {
            self.base + self.since.elapsed().as_secs_f64() * self.speed
        };
        if self.probe.duration > 0.0 { at.min(self.probe.duration) } else { at }
    }

    /// The sound from `at`, unless paused or muted.
    fn sound(&mut self, at: f64) {
        if self.paused || self.muted {
            self.audio.stop();
        } else {
            self.audio.start(self.path, at, self.volume, self.speed);
        }
    }

    /// Start (again) from `at`: a new decoder, the sound from there too.
    fn seek(&mut self, at: f64) -> io::Result<()> {
        let end = if self.probe.duration > 0.0 { self.probe.duration - 0.05 } else { f64::MAX };
        let at = at.clamp(0.0, end.max(0.0));
        self.decoder = Some(Decoder::spawn(self.path, at, self.layout.frame, self.fps)?);
        self.pending = None;
        (self.base, self.since, self.ended) = (at, Instant::now(), false);
        self.sound(at);
        Ok(())
    }

    fn toggle(&mut self) -> io::Result<()> {
        if self.ended {
            self.paused = false;
            return self.seek(0.0);
        }
        let at = self.pos();
        self.paused = !self.paused;
        // Paused, the decoder simply blocks on its full pipe; the clock
        // and the sound pick up from here.
        (self.base, self.since) = (at, Instant::now());
        self.sound(at);
        Ok(())
    }

    fn run(&mut self, screen: &mut Screen) -> io::Result<()> {
        let mut input = Reader::new();
        self.seek(0.0)?;
        let mut chrome = Instant::now() - Duration::from_secs(1);
        let mut dirty = true;
        loop {
            if dirty || chrome.elapsed() >= Duration::from_millis(250) {
                self.chrome(&mut screen.out)?;
                screen.out.flush()?;
                (chrome, dirty) = (Instant::now(), false);
            }
            let wait = if self.paused || self.ended {
                Duration::from_millis(250)
            } else {
                self.frame(&mut screen.out)?
            };
            if !input.poll(wait)? {
                continue;
            }
            let Input::Event(event) = input.read()? else { continue };
            if matches!(event, Event::Key(_) | Event::Mouse(_)) {
                dirty |= self.hidden();
                self.active = Instant::now();
            }
            let act = match event {
                Event::Key(key) if key.kind != KeyEventKind::Release => key_act(key),
                Event::Mouse(m) => self.mouse(m, &mut dirty),
                Event::Resize(..) => {
                    input.settle_resize(Duration::from_millis(40))?;
                    self.geo = Geometry::detect();
                    self.layout = layout(self.geo, self.probe, self.medium);
                    kitty::free(&mut screen.out)?;
                    screen.out.write_all(b"\x1b[2J")?;
                    self.shown = None;
                    let at = self.pos();
                    self.seek(at)?;
                    dirty = true;
                    None
                }
                _ => None,
            };
            let Some(act) = act else { continue };
            dirty = true;
            match act {
                Act::Close => return Ok(()),
                Act::Toggle => self.toggle()?,
                Act::Skip(by) => {
                    let at = self.pos() + by;
                    self.seek(at)?;
                }
                Act::Seek(f) => self.seek(self.probe.duration * f)?,
                Act::Mute => {
                    self.muted = !self.muted;
                    let at = self.pos();
                    self.sound(at);
                }
                Act::Volume(by) => {
                    self.volume = self.volume.saturating_add_signed(by).min(100);
                    self.muted = self.volume == 0;
                    let at = self.pos();
                    self.sound(at);
                }
                Act::Speed(faster) => {
                    const SPEEDS: [f64; 5] = [0.5, 1.0, 1.25, 1.5, 2.0];
                    let now = SPEEDS.iter().position(|&s| s == self.speed).unwrap_or(1);
                    let next =
                        if faster { (now + 1) % SPEEDS.len() } else { now.saturating_sub(1) };
                    let at = self.pos();
                    (self.base, self.since, self.speed) = (at, Instant::now(), SPEEDS[next]);
                    self.sound(at);
                }
            }
        }
    }

    /// Show the frame that is due, if any; how long until the next one.
    fn frame(&mut self, out: &mut impl Write) -> io::Result<Duration> {
        let now = self.pos();
        self.adapt()?;
        let Some(dec) = self.decoder.as_mut() else { return Ok(Duration::from_millis(100)) };
        let step = 1.0 / dec.fps;
        loop {
            if self.pending.is_none() {
                match dec.frames.try_recv() {
                    Ok(f) => self.pending = Some(f),
                    Err(TryRecvError::Empty) => return Ok(Duration::from_millis(4)),
                    Err(TryRecvError::Disconnected) => {
                        // Out of frames: the end, held on the last picture.
                        self.ended = true;
                        (self.base, self.paused) = (now, true);
                        self.audio.stop();
                        return Ok(Duration::from_millis(100));
                    }
                }
            }
            let t = dec.time();
            if t > now {
                return Ok(Duration::from_secs_f64((t - now).min(0.1)));
            }
            let frame = self.pending.take().expect("a pending frame");
            dec.next += 1;
            // Late by more than a frame: skip it to catch up.
            if t < now - step * 1.5 {
                self.dropped += 1;
                continue;
            }
            let id = if self.shown == Some(IDS[0]) { IDS[1] } else { IDS[0] };
            let l = self.layout;
            out.write_all(b"\x1b[?2026h")?;
            write!(out, "\x1b[{};{}H", l.at.0, l.at.1)?;
            kitty::frame(out, id, &frame, l.frame, l.cells, self.medium == Medium::File)?;
            if let Some(old) = self.shown.replace(id) {
                kitty::delete(out, old)?;
            }
            self.drawn += 1;
            out.write_all(b"\x1b[?2026l")?;
            out.flush()?;
            return Ok(Duration::ZERO);
        }
    }

    /// Every two seconds: if more frames were dropped than shown, decode
    /// fewer from here on (the sound plays on undisturbed).
    fn adapt(&mut self) -> io::Result<()> {
        if self.window.elapsed() < Duration::from_secs(2) {
            return Ok(());
        }
        let behind = self.dropped > self.drawn && self.fps > 10.0;
        (self.drawn, self.dropped, self.window) = (0, 0, Instant::now());
        if behind {
            self.fps = (self.fps * 0.7).max(10.0);
            let at = self.pos();
            self.decoder = Some(Decoder::spawn(self.path, at, self.layout.frame, self.fps)?);
            self.pending = None;
        }
        Ok(())
    }

    /// While it plays untouched for a few seconds, the controls step aside,
    /// as in a browser; any key or pointer move brings them back.
    fn hidden(&self) -> bool {
        !self.paused && !self.ended && self.active.elapsed() >= Duration::from_secs(3)
    }

    /// The title, the seek bar (with the time under the pointer above it),
    /// the buttons and the time.
    fn chrome(&mut self, out: &mut impl Write) -> io::Result<()> {
        let t = theme::get();
        let (bold, subtle, reset) = (ansi::BOLD, ansi::subtle(), ansi::RESET);
        let l = self.layout;
        let cols = usize::from(self.geo.cols);
        let hidden = self.hidden();
        out.write_all(b"\x1b[?2026h")?;
        write!(out, "\x1b[2;1H\x1b[2K")?;
        if !hidden {
            let name =
                self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let size = format!("{}×{}", self.probe.w, self.probe.h);
            let title = fmt::ellipsize(&name, cols.saturating_sub(size.len() + 8));
            let tw = fmt::visible_width(&title) + 3 + size.len();
            write!(
                out,
                "\x1b[2;{}H{bold}{title}{reset}{subtle} · {size}{reset}",
                cols.saturating_sub(tw) / 2 + 1
            )?;
        }

        // The seek bar: played in the accent colour, a knob where we are.
        let (row, from, to) = l.bar;
        let width = usize::from(to.saturating_sub(from)) + 1;
        let pos = self.pos();
        let duration = self.probe.duration;
        let f = if duration > 0.0 { (pos / duration).clamp(0.0, 1.0) } else { 0.0 };
        let done = ((width as f64 * f).round() as usize).min(width.saturating_sub(1));
        let hot = button::over(self.hover, row, from, to + 1);
        let line = if hot { "━" } else { "─" };
        let played = if hidden { subtle.clone() } else { ansi::accent() };
        write!(
            out,
            "\x1b[{row};1H\x1b[2K\x1b[{row};{from}H{played}{}{}●{reset}{subtle}{}{reset}",
            line.repeat(done),
            ansi::fg(t.blue),
            line.repeat(width.saturating_sub(done + 1)),
        )?;
        // Over the bar, the time the pointer points at, in a little pill.
        let tip = row - 1;
        write!(out, "\x1b[{tip};1H\x1b[2K")?;
        if let Some((_, col)) = self.hover.filter(|_| hot && !hidden && duration > 0.0) {
            let at = f64::from(col.saturating_sub(from)) / f64::from((to - from).max(1));
            let label = format!(" {} ", clock(at.clamp(0.0, 1.0) * duration));
            let half = label.len() as u16 / 2;
            let x = col.saturating_sub(half).clamp(from, to.saturating_sub(label.len() as u16));
            write!(out, "\x1b[{tip};{x}H{}{label}{reset}", button::style(Look::On, false))?;
        }

        // Buttons on the left, the time on the right.
        self.buttons.clear();
        let row = l.dock;
        write!(out, "\x1b[{row};1H\x1b[2K")?;
        if hidden {
            return out.write_all(b"\x1b[?2026l");
        }
        let play = if self.ended {
            " ↻ Replay ".to_owned()
        } else if self.paused {
            " ▶ Play ".to_owned()
        } else {
            " ‖ Pause ".to_owned()
        };
        let mut items: Vec<(String, Act, Look, u16)> = vec![
            (" « 10s ".into(), Act::Skip(-10.0), Look::Plain, 1),
            (play, Act::Toggle, Look::On, 1),
            (" 10s » ".into(), Act::Skip(10.0), Look::Plain, 3),
        ];
        if FFPLAY.is_some() {
            let sound =
                if self.muted { " ♪ Muted ".into() } else { format!(" ♪ {}% ", self.volume) };
            items.push((sound, Act::Mute, Look::Plain, 0));
            items.push((" − ".into(), Act::Volume(-10), Look::Quiet, 0));
            items.push((" + ".into(), Act::Volume(10), Look::Quiet, 3));
        }
        let speed = if self.speed.fract() == 0.0 {
            format!(" {:.0}× ", self.speed)
        } else {
            format!(" {}× ", self.speed)
        };
        let look = if self.speed == 1.0 { Look::Plain } else { Look::On };
        items.push((speed, Act::Speed(true), look, 3));
        items.push((" ✕ Close ".into(), Act::Close, Look::Plain, 0));
        let mut x = 3u16;
        for (label, act, look, gap) in items {
            let w = fmt::visible_width(&label) as u16;
            if usize::from(x + w) + 16 > cols {
                break;
            }
            let style = button::style(look, button::over(self.hover, row, x, x + w));
            write!(out, "\x1b[{row};{x}H{style}{label}{reset}")?;
            self.buttons.push((row, x, x + w, act));
            x += w + gap;
        }
        let time = if duration > 0.0 {
            format!("{} / {}", clock(pos), clock(duration))
        } else {
            clock(pos)
        };
        let at = cols.saturating_sub(time.len() + 2) as u16 + 1;
        if at > x + 1 {
            write!(out, "\x1b[{row};{at}H{subtle}{time}{reset}")?;
        }
        out.write_all(b"\x1b[?2026l")
    }

    fn mouse(&mut self, m: MouseEvent, dirty: &mut bool) -> Option<Act> {
        let (row, col) = (m.row + 1, m.column + 1);
        let before = self.hot();
        self.hover = Some((row, col));
        *dirty |= before != self.hot();
        let (bar_row, from, to) = self.layout.bar;
        match m.kind {
            MouseEventKind::ScrollUp => Some(Act::Skip(5.0)),
            MouseEventKind::ScrollDown => Some(Act::Skip(-5.0)),
            MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Drag(MouseButton::Left)
                if row == bar_row && (from..=to).contains(&col) && self.probe.duration > 0.0 =>
            {
                let f = f64::from(col - from) / f64::from((to - from).max(1));
                Some(Act::Seek(f))
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(&(.., act)) =
                    self.buttons.iter().find(|&&(r, a, b, _)| r == row && (a..b).contains(&col))
                {
                    return Some(act);
                }
                // A click on the picture plays or pauses, as in a browser.
                let l = self.layout;
                let on_picture = (l.at.0..l.at.0 + l.cells.1).contains(&row)
                    && (l.at.1..l.at.1 + l.cells.0).contains(&col);
                on_picture.then_some(Act::Toggle)
            }
            _ => None,
        }
    }

    /// What the pointer is over, to know when the highlight moves.
    fn hot(&self) -> Option<(u16, u16)> {
        let (row, col) = self.hover?;
        let (bar_row, from, to) = self.layout.bar;
        if row == bar_row && (from..=to).contains(&col) {
            // Every cell: the time over the bar follows the pointer.
            return Some((row, col));
        }
        self.buttons
            .iter()
            .find(|&&(r, a, b, _)| r == row && (a..b).contains(&col))
            .map(|&(r, a, ..)| (r, a))
    }
}

fn key_act(KeyEvent { code, modifiers, .. }: KeyEvent) -> Option<Act> {
    let ctrl = modifiers.contains(crossterm::event::KeyModifiers::CONTROL);
    Some(match code {
        KeyCode::Char('q') | KeyCode::Esc => Act::Close,
        KeyCode::Char('c') if ctrl => Act::Close,
        KeyCode::Char(' ' | 'k' | 'p') => Act::Toggle,
        KeyCode::Left | KeyCode::Char('h' | 'j') => Act::Skip(-5.0),
        KeyCode::Right | KeyCode::Char('l') => Act::Skip(5.0),
        KeyCode::Down => Act::Skip(-30.0),
        KeyCode::Up => Act::Skip(30.0),
        KeyCode::Char('m') => Act::Mute,
        KeyCode::Char('+' | '=') => Act::Volume(10),
        KeyCode::Char('-' | '_') => Act::Volume(-10),
        KeyCode::Char('>' | '.') => Act::Speed(true),
        KeyCode::Char('<' | ',') => Act::Speed(false),
        // 0–9 jump to that tenth, as on video sites.
        KeyCode::Char(c @ '0'..='9') => Act::Seek(f64::from(c as u8 - b'0') / 10.0),
        _ => return None,
    })
}

/// `1:05`, `12:30`, `1:02:03`.
fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_ffmpeg_says() {
        let text = "Input #0, mov,mp4, from 'a.mp4':\n  Duration: 00:01:30.50, start: 0.0, bitrate: 1 kb/s\n  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(tv, bt709), 1920x1080 [SAR 1:1 DAR 16:9], 4000 kb/s, 29.97 fps, 29.97 tbr, 30k tbn (default)\n";
        let p = parse_probe(text).unwrap();
        assert_eq!((p.w, p.h), (1920, 1080));
        assert!((p.fps - 29.97).abs() < 1e-6);
        assert!((p.duration - 90.5).abs() < 1e-6);
        assert!(parse_probe("Duration: N/A\n  Stream #0:0: Audio: mp3").is_none());
    }

    #[test]
    fn fits_the_screen() {
        let geo = Geometry { cols: 120, rows: 40, cell_w: 10, cell_h: 20 };
        let p = Probe { w: 1920, h: 1080, fps: 30.0, duration: 10.0 };
        let l = layout(geo, p, Medium::File);
        assert_eq!(l.frame.0 % 2, 0);
        assert!(l.cells.0 <= 116 && l.at.0 >= 3 && l.at.0 + l.cells.1 <= 37);
        assert!(layout(geo, p, Medium::Direct).frame.0 <= 640);
    }

    #[test]
    fn clocks() {
        assert_eq!(clock(65.0), "1:05");
        assert_eq!(clock(3723.0), "1:02:03");
    }
}
