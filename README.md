# ✦ fancy_terminal

A frameless, neon-styled desktop terminal for Windows, Linux and macOS, written in Rust.
Not a wrapper around cmd or PowerShell: its own window, its own renderer, a proper shell feel
(history, completion, working `cd`, Linux-style file tools, system stats on startup) and a voxel
shockwave that fires from the last word every time you hit Enter.

```
  ╔═╗╔═╗╔╗╔╔═╗╦ ╦ ╔╦╗╔═╗╦═╗╔╦╗╦╔╗╔╔═╗╦
  ╠╣ ╠═╣║║║║  ╚╦╝  ║ ║╣ ╠╦╝║║║║║║║╠═╣║
  ╚  ╩ ╩╝╚╝╚═╝ ╩   ╩ ╚═╝╩╚═╩ ╩╩╝╚╝╩ ╩╩═╝
```

<img width="737" height="513" alt="image" src="https://github.com/user-attachments/assets/6c7605e9-ac12-435c-8165-d353d79af26c" />

## Download

Take a file from the **Releases** page, unpack it and start `fancy_terminal`. There are builds for
Windows (x64), Linux (x64) and Intel Macs; none for Apple Silicon yet.

| File | Contents |
|---|---|
| `fancy_terminal-<system>` | the terminal, a few MB |
| `fancy_terminal-<system>-with-python` | the same plus Python with pip, PyQt6 and common packages; works offline |

The builds are not signed. Windows SmartScreen may ask (*More info → Run anyway*); on macOS
right-click the app and choose *Open*.

## Build it yourself

```bash
cargo build --release      # target/release/fancy_terminal
cargo test
```

Needs a current stable Rust (1.95 or newer). Nothing else: no Python, no Qt.

## Features

- **Frameless, rounded window** with its own title bar, resize zones, shadow and glows
- **Voxel shockwave** on every Enter, red-tinted after a failed command
- **Typewriter output** that speeds up for large dumps
- **ANSI colours**, box drawing and braille characters
- Grey **suggestions** from history (Tab, → or End accepts) and **Tab completion** for commands and paths (Shift+Tab completes even when a suggestion is shown)
- **History**: ↑ / ↓ (matches what you typed), Ctrl+R search, `!!` `!n` `!-n`
- **Builtins**: `cd` `pwd` `history` `alias` `export` `unset` `echo` `clear` `exit` `demo` `help`
- **Linux tools on Windows**: `ls cat touch mkdir rmdir rm cp mv which whoami uname env date df du head tail wc grep find tree`, also inside pipes
- **Exit code and duration** after commands, Ctrl+C stops the whole process tree
- Running programs can be answered: Enter sends a line, Ctrl+D closes input

### Keys and mouse

| | |
|---|---|
| Ctrl+C | copy the selection, otherwise stop the command |
| Ctrl+V / right click / middle click | paste (right click copies if something is selected) |
| Ctrl+A Z Y U W K | select all, undo, redo, clear line, delete word, delete to end |
| Ctrl+L | clear screen |
| Ctrl+`+` `-` `0` | zoom |
| PgUp / PgDn / wheel | scroll |
| drag, double click, triple click | select text, a word, a line |
| drop a file on the window | insert its path |

## Python

`python`, `python3`, `py`, `pip` and a bare `script.py` work.

1. If the machine has a Python, it is used.
2. If not, a portable CPython 3.13 ([python-build-standalone](https://github.com/astral-sh/python-build-standalone))
   is downloaded on first use (about 30 MB, SHA-256 checked) into `~/.fancy_terminal`.
3. A `python` folder next to the program (the *with-python* download) is used without any download.

`pyruntime auto|host|builtin|download` switches. When a script run with this Python imports a
missing module, the terminal shows the PyPI project and asks before installing it.

| Variable | Meaning |
|---|---|
| `FANCY_PYTHON` | `auto` (default), `host` or `builtin` |
| `FANCY_AUTOINSTALL` | `ask` (default), `yes` or `no` |
| `FANCY_PYTHON_MIRROR` | another place to download Python from |
| `FANCY_PYPI` | another package index for the install question |
| `FANCY_FONT` | path to a monospace `.ttf` |

## What differs from the Python version 1.x

- The window is drawn by the program itself instead of Qt. It uses Cascadia Mono, JetBrains Mono,
  Consolas or another installed monospace font, with DejaVu Sans Mono built in as a fallback.
- Python is no longer compiled into the executable (see above).
- On Linux, rounded corners and the shadow need an X11 desktop with a compositor; on Wayland or
  without one the window is square. macOS keeps its own window buttons.
- `build.py` is replaced by `cargo build --release`.

## Releasing

Set `version` in `Cargo.toml`, run `cargo build` (updates `Cargo.lock`), commit and push. Then either
open **Actions → Build Fancy Terminal → Run workflow** and tick *release*, or push a tag `v<version>`.

## License

MIT, see [LICENSE](LICENSE). The built-in font has its own licence in
[assets/DejaVuSansMono.LICENSE.txt](assets/DejaVuSansMono.LICENSE.txt).
