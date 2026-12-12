<div align="center">

# eyo

**`ls` · `bat` · yazi · zoxide · direnv · fzf Ctrl+R: one fast binary, real previews.**

[![Rust 1.100](https://img.shields.io/badge/rust-1.100-orange?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Nix flake](https://img.shields.io/badge/nix-flake-5277C3?logo=nixos&logoColor=white)](#-install)
[![Kitty graphics](https://img.shields.io/badge/kitty-graphics-blueviolet)](https://sw.kovidgoyal.net/kitty/graphics-protocol/)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

<img src="assets/manager.gif" alt="eyo open: moving through files with live previews, then switching between the Gallery, Icons, List and Columns views" width="860">

</div>

Thumbnails of images, PDF pages, video frames, code and folders, right in your terminal. Works anywhere that speaks the
[kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/) (kitty, Ghostty, WezTerm, Konsole, Rex)
and falls back to clean text everywhere else.

```sh
nix run github:pwnwriter/lsx -- open
```

## ✨ What's inside

| Command          | Replaces          | You get                                                             |
| :--------------- | :---------------- | :------------------------------------------------------------------ |
| `eyo`            | `ls`, eza         | A tree of Nerd Font icons, names and git marks; `-L 2` goes deeper, `-C` puts names side by side |
| `eyo -g`         | Finder            | A grid of real thumbnails: images, PDF pages, video frames            |
| `eyo -l` · `-G`  | `ls -l`           | Icons, sizes, kinds, dates, permissions and owner · grouped by kind |
| `eyo file.rs`    | `bat`, `less`     | Highlighted source with git change bars in a full-screen reader     |
| `cmd \| eyo`      | `bat`, `cat`      | Whatever is piped in: text highlighted, pictures, PDFs, videos shown |
| `eyo look FILE`  | Quick Look        | A big preview with a Get Info panel                                 |
| `eyo open`       | yazi, ranger      | A file manager with previews, tabs, drag and drop (even over SSH)   |
| `eyo jump`       | zoxide            | Frecent folders; imports zoxide's database                          |
| `eyo history`    | fzf Ctrl+R, atuin | History with where each command ran, if it worked and how long      |
| `eyo ports`      | `lsof -i`, btop   | What listens on each port, live; inspect, stop, kill                |
| `eyo env`        | direnv            | `.envrc` loading with cached Nix shells                             |
| `eyo tree` · `du` · `stats` · `hex` | tree, dust, tokei, hexyl | The little tools, same theme            |
| `eyo --json`     | parsing `ls`      | One JSON object per file                                            |

<p align="center">
  <img src="assets/grid.png" alt="eyo -g: a grid with folder icons and thumbnails of a video, photos, a PDF page, code and an archive" width="900">
</p>

Your `ls` habits work: `-lah`, `-ltr`, `-lS`, `-X`, `-A`, `-1`, `-R`, `-d`, `-F`. Sizes are always human-readable, so
`-h` is accepted and `--help` prints help.

## 🚀 Setup

```sh
eval "$(eyo init zsh)"      # bash: eyo init bash · fish: eyo init fish | source
```

| You type  | What happens                                                    |
| :-------- | :-------------------------------------------------------------- |
| `cd proj` | its `.envrc` loads, and the visit is remembered                 |
| `z proj`  | jump to the best match, from anywhere (`zi` to pick from a list) |
| `l`       | the file manager; quit with `q` and you're in that folder       |
| `Ctrl+R`  | search history with status, folder and time                     |

> [!TIP]
> Rename or drop any of them: `--cmd j`, `--open y`, `--cmd none`, `--no-env`, `--no-history`.

## 🗂 File manager · `eyo open`

<p align="center">
  <img src="assets/views.png" alt="The four views of eyo open: Columns, Gallery, Icons and List" width="900">
</p>

- **Four views**: Icons, List, Columns and Gallery, with a Finder-style preview and info panel.
- **Pictures, PDFs and videos full screen**, inside the terminal: flip through photos, scroll PDFs like a web page, play videos with sound and a seek bar (needs ffmpeg).
- **Archives are folders**: browse a zip or tarball with thumbnails, `e` to extract.
- **Drag and drop**, even over SSH: drag a file from a server onto your desktop or an AI chat.
- **Like a desktop app**: a sidebar of favourite folders, drives and recent places; a right-click menu on every file; dialogs with real buttons.
- **Mouse everywhere**: drag files onto a folder or the sidebar to move them (Ctrl or Alt copies), Shift-click and Ctrl-click to select, rows light up under the pointer.
- **Tabs**, a clipboard shared between sessions, touch-friendly on phones.
- **Phones**: a thumb-sized dock, one-column views and tap-to-select.

<details>
<summary><b>Keys</b></summary>

yazi's keymap. Press `~` for all of them, and the first key of a chord (`g`, `c`, `,`, `m`) shows what can follow.

| Keys                                 | Action                                                  |
| :----------------------------------- | :------------------------------------------------------ |
| `j` `k` · `h` `l` · `H` `L`          | move · up, open · back, forward                         |
| `gg` `G` · `^u` `^d` · `^b` `^f`     | top, bottom · half page · full page                     |
| `K` `J`                              | scroll the preview                                      |
| `Space` `v` `V` `^a` `^r` `Esc`      | select, visual select, visual unselect, all, invert, cancel |
| `y` `x` `p` `P` · `Y`                | yank, cut, paste, paste overwriting · cancel the yank   |
| `-` `_` `^-`                         | symlink (absolute, relative), hardlink the yanked files |
| `a` `r` `d` `D`                      | create, rename (several at once in `$EDITOR`), trash, delete |
| `o` `O` `E` `e` `Tab`                | open with app, open with…, edit, extract, file info     |
| `;` `:`                              | shell command, shell command and wait                   |
| `f` · `/` `?` `n` `N`                | filter · find next, previous                            |
| `s` `S` · `z` `Z`                    | search names, contents · jump to a frecent folder, fzf  |
| `cc` `cd` `cf` `cn`                  | copy path, folder, name, name without extension         |
| `,m` `,s` `,e` `,a` (capital: reversed) | sort by modified, size, extension, name              |
| `mi` `ms` `mp` `mm` `mo` `mn`        | line mode: summary, size, permissions, modified, owner, none |
| `gh` `gc` `gd` `gt` `g Space` `gf`   | go home, config, downloads, temp, type a path, follow a symlink |
| `.` `\` `b` `R` `^z`                 | hidden files, next view, sidebar, reload, suspend       |
| `t` `1`…`9` `[` `]` `{` `}` `^c`     | new tab, switch, previous, next, move, close            |
| `q` `Q` · `~`                        | quit and cd, quit · help                                |

**Full-screen pictures and PDFs:** `←` `→` next file · `s` slideshow · `j` `k` `Space` scroll · `J` `K` page · `+` `-` `w` `z` zoom ·
`o` open in app · `q` back

**Videos:** `Space` play or pause · `←` `→` 5 s · `↑` `↓` 30 s · `0`…`9` jump · `m` sound · `+` `-` volume · `<` `>` speed · click the bar to seek

</details>

<p align="center">
  <img src="assets/phone.png" alt="eyo open on a phone-sized terminal with a dock along the bottom" width="820">
</p>

## 📖 Reader · `eyo file.rs`

<p align="center">
  <img src="assets/viewer.png" alt="eyo viewer.rs: highlighted Rust in eyo's own reader" width="860">
</p>

bat's grammars and themes, git change bars, search, and huge files open instantly. **Drag over lines and they're
copied**, without line numbers. Small files print inline; in a pipe it's plain `cat`.

## 🔎 History · `Ctrl+R`

Every command is noted with **where it ran, whether it worked and how long it took**.

- Commands coloured like your shell, the letters you typed highlighted.
- A green or red dot per row, plus folder and age: `✗ exit 1 · 4.3s · 14 runs · ~/proj/api`.
- `Enter` runs it, `→` puts it on the line to edit, `Tab` switches **All · Here · Session**.
- Reads your zsh, bash or fish history file as it grows, so nothing typed before setup is missing.

```sh
eyo history -l -q docker    # or --json for scripts
```

## 🧭 Jump · `eyo jump`

zoxide's ranking, a bit faster, and it brings your zoxide history along.

```sh
z pr src     # ~/code/project/src
z dwnl       # abbreviations and small typos work
zi           # pick as you type
```

## 🔌 Ports · `eyo ports`

A live, btop-style view of every listening port: the program, its folder and git branch, CPU, memory and clients.
`Enter` inspects, `x` stops, `X` kills, `o` opens in the browser.

```sh
eyo ports 3000 --kill
eyo ports --json | jq 'select(.public)'
```

## 🧰 Small tools

<table>
<tr>
<td width="40%" align="center"><img src="assets/tree.png" alt="eyo tree"><br><code>eyo tree</code></td>
<td width="60%" align="center"><img src="assets/du.png" alt="eyo du"><br><code>eyo du</code></td>
</tr>
<tr>
<td align="center"><img src="assets/stats.png" alt="eyo stats"><br><code>eyo stats</code></td>
<td align="center"><img src="assets/hex.png" alt="eyo hex"><br><code>eyo hex</code></td>
</tr>
</table>

## 🌱 direnv, built in

Your `.envrc` files keep working, and folders you allowed in direnv stay allowed. `use flake` and `use nix` are cached
like nix-direnv: a new shell loads in about **0.1 s**.

```sh
eyo env allow    # approve (writes `use flake` if there's only a flake.nix)
eyo env reload   # rebuild the cached shell
```

## 🤖 For scripts and agents

```sh
eyo --json src | jq -r 'select(.git == "modified") | .path'
```

- Piped output never contains escape codes. `eyo schema` describes every command, flag and JSON field.
- [`skills/eyo/SKILL.md`](skills/eyo/SKILL.md) teaches Claude Code to use eyo.
- Colours come from your terminal's theme (its background, text and palette); any that would be hard to read fall back to eyo's own.
- Icons are Nerd Font glyphs (`--icons never` or `EYO_ICONS=never` without one).
- `EYO_GRAPHICS=never` skips terminal detection.

## ❄️ Install

```sh
nix profile install github:pwnwriter/lsx
cargo install --git https://github.com/pwnwriter/lsx   # needs poppler + ffmpegthumbnailer for PDF/video thumbnails
```

Or grab a binary from [Releases](https://github.com/pwnwriter/lsx/releases): Linux (x86_64, arm64) and macOS (Apple
Silicon, Intel). The `-musl` builds are fully static and run on any Linux, but are slower on big folders.

<details>
<summary><b>Home Manager</b></summary>

```nix
{
  inputs.eyo.url = "github:pwnwriter/lsx";
  imports = [ inputs.eyo.homeModules.default ];

  programs.eyo = {
    enable = true;
    envHook = true;       # replaces direnv
    jumpCommand = "z";    # replaces zoxide
    cdFunction = "l";
    history = true;       # replaces fzf's Ctrl+R (loads after fzf, so the key is eyo's)
    # historyFile = "$HOME/.zsh_history";  # defaults to programs.zsh.history.path
    lsAliases = false;
    agentSkill = false;
  };
}
```

The modules install `packages.bin`, the prebuilt release binary for your system (16 MB, nothing to compile); set `package = eyo.packages.${system}.default` to build from source. Also `nixosModules.default` and `overlays.default`. The source `minimal` package skips poppler and ffmpeg (57 MB vs 365 MB).

</details>

## License

[MIT](LICENSE)
