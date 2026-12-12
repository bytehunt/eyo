//! Little icons, in the style of mini.icons: one Nerd Font Material Design
//! glyph per entry, tinted from a small palette the theme supplies. Text
//! only, so they cost nothing to draw.

use std::sync::OnceLock;

use crate::fs::{Entry, Kind};
use crate::ui::theme::{self, ansi};

static ON: OnceLock<bool> = OnceLock::new();

/// Decide once per run whether listings get icons.
pub fn init(on: bool) {
    let _ = ON.set(on);
}

pub fn on() -> bool {
    ON.get().copied().unwrap_or(false)
}

/// The coloured glyph and a space, or nothing with icons off.
pub fn of(entry: &Entry) -> String {
    if !on() {
        return String::new();
    }
    let (glyph, color) = glyph(entry);
    format!("{}{glyph}{} ", ansi::fg(color), ansi::RESET)
}

/// mini.icons' palette, mapped onto the theme's colours.
#[derive(Clone, Copy)]
enum Tint {
    Azure,
    Blue,
    Cyan,
    Green,
    Grey,
    Orange,
    Purple,
    Red,
    Yellow,
}

impl Tint {
    fn color(self) -> u32 {
        let t = theme::get();
        match self {
            Tint::Azure => t.cyan,
            Tint::Blue => t.blue,
            Tint::Cyan => t.cyan,
            Tint::Green => t.green,
            Tint::Grey => t.subtle,
            Tint::Orange => t.orange,
            Tint::Purple => t.purple,
            Tint::Red => t.red,
            Tint::Yellow => t.yellow,
        }
    }
}

/// The glyph and its colour for an entry, by name only: sniffing contents
/// would open every file, and a folder like /nix/store has tens of thousands.
pub fn glyph(entry: &Entry) -> (char, u32) {
    let (glyph, tint) = pick(entry);
    (glyph, tint.color())
}

fn folder_glyph(name: &str) -> (char, Tint) {
    use Tint::*;
    match name.to_ascii_lowercase().as_str() {
        ".git" => ('\u{f02a2}', Orange),
        ".github" => ('\u{f02a4}', Grey),
        ".config" => ('\u{f107b}', Grey),
        "node_modules" => ('\u{f0399}', Green),
        "desktop" => ('\u{f0379}', Azure),
        "documents" => ('\u{f0219}', Azure),
        "downloads" => ('\u{f024d}', Azure),
        "music" => ('\u{f1359}', Azure),
        "pictures" | "photos" => ('\u{f024f}', Azure),
        "videos" | "movies" => ('\u{f0567}', Azure),
        "src" | "lib" => ('\u{f0169}', Azure),
        "test" | "tests" => ('\u{f0668}', Azure),
        "home" => ('\u{f10b5}', Azure),
        _ => ('\u{f024b}', Azure),
    }
}

fn pick(entry: &Entry) -> (char, Tint) {
    use Tint::*;
    if entry.is_dir() {
        return folder_glyph(&entry.name);
    }
    if entry.meta.is_none() {
        return ('\u{f0338}', Red);
    }
    if entry.symlink {
        return ('\u{f0337}', Cyan);
    }
    let name = entry.name.to_ascii_lowercase();
    let named = match name.as_str() {
        "cargo.toml" | "cargo.lock" => Some(('\u{f1617}', Orange)),
        "flake.nix" | "flake.lock" | "default.nix" | "shell.nix" => Some(('\u{f1105}', Azure)),
        "dockerfile" | "compose.yml" | "compose.yaml" | "docker-compose.yml" => {
            Some(('\u{f0868}', Blue))
        }
        "makefile" | "justfile" => Some(('\u{f0493}', Grey)),
        "license" | "license.md" | "licence" | "copying" => Some(('\u{f0124}', Cyan)),
        "readme" | "readme.md" => Some(('\u{f00ba}', Yellow)),
        ".gitignore" | ".gitattributes" | ".gitmodules" => Some(('\u{f02a2}', Orange)),
        ".envrc" | ".env" => Some(('\u{f0493}', Yellow)),
        "package.json" | "package-lock.json" => Some(('\u{f0399}', Green)),
        _ => None,
    };
    if let Some(found) = named {
        return found;
    }
    let by_ext = match entry.extension().as_str() {
        "rs" => ('\u{f1617}', Orange),
        "py" | "pyi" => ('\u{f0320}', Yellow),
        "js" | "mjs" | "cjs" => ('\u{f031e}', Yellow),
        "ts" | "mts" | "cts" => ('\u{f06e6}', Azure),
        "jsx" | "tsx" => ('\u{f0708}', Azure),
        "go" => ('\u{f07d3}', Azure),
        "c" | "h" => ('\u{f0671}', Blue),
        "cpp" | "cc" | "cxx" | "hpp" => ('\u{f0672}', Azure),
        "java" | "jar" => ('\u{f0b37}', Orange),
        "kt" | "kts" => ('\u{f1219}', Blue),
        "swift" => ('\u{f06e5}', Orange),
        "rb" => ('\u{f0d2d}', Red),
        "php" => ('\u{f031f}', Purple),
        "lua" => ('\u{f08b1}', Azure),
        "nix" => ('\u{f1105}', Azure),
        "hs" => ('\u{f0c92}', Purple),
        "sh" | "bash" | "zsh" | "fish" | "nu" => ('\u{f018d}', Grey),
        "md" | "markdown" | "mdx" => ('\u{f0354}', Grey),
        "json" | "jsonc" | "json5" => ('\u{f0626}', Yellow),
        "toml" | "ini" | "conf" | "cfg" => ('\u{f0493}', Orange),
        "yaml" | "yml" => ('\u{f0493}', Purple),
        "xml" => ('\u{f05c0}', Orange),
        "html" | "htm" => ('\u{f031d}', Orange),
        "css" => ('\u{f031c}', Purple),
        "scss" | "sass" => ('\u{f07ec}', Red),
        "vue" => ('\u{f0844}', Green),
        "svelte" => ('\u{f0708}', Orange),
        "sql" | "db" | "sqlite" => ('\u{f01bc}', Grey),
        "lock" => ('\u{f033e}', Grey),
        "txt" | "log" => ('\u{f0219}', Grey),
        "pdf" => ('\u{f0226}', Red),
        "doc" | "docx" | "odt" | "rtf" => ('\u{f022c}', Blue),
        "xls" | "xlsx" | "ods" | "csv" => ('\u{f021b}', Green),
        "ppt" | "pptx" | "odp" | "key" => ('\u{f0227}', Orange),
        "ipa" | "dmg" | "pkg" | "app" => ('\u{f0035}', Grey),
        "apk" => ('\u{f0032}', Green),
        "exe" | "msi" => ('\u{f05b3}', Blue),
        "iso" | "img" => ('\u{f02ca}', Grey),
        "pem" | "crt" | "cer" | "pub" | "gpg" | "asc" => ('\u{f0306}', Yellow),
        "svg" => ('\u{f0721}', Yellow),
        "ttf" | "otf" | "woff" | "woff2" => ('\u{f0b39}', Red),
        _ => ('\0', Grey),
    };
    if by_ext.0 != '\0' {
        return by_ext;
    }
    match Kind::by_extension(&entry.extension()) {
        Some(Kind::Image | Kind::Vector) => ('\u{f021f}', Purple),
        Some(Kind::Video) => ('\u{f022b}', Red),
        Some(Kind::Audio) => ('\u{f0225}', Cyan),
        Some(Kind::Pdf) => ('\u{f0226}', Red),
        Some(Kind::Archive) => ('\u{f05c4}', Green),
        Some(Kind::Code) => ('\u{f0168}', Grey),
        Some(Kind::Prose) => ('\u{f0219}', Grey),
        _ if entry.is_exec() => ('\u{f018d}', Green),
        _ => ('\u{f0214}', Grey),
    }
}
