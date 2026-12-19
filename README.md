# ✦ fancy_terminal

A frameless, neon-styled desktop terminal for Windows (works on macOS/Linux too) — built with Python + PyQt6. Not a wrapper around cmd/PowerShell, but a custom command runner with a proper shell feel: tabs, history, aliases, working `cd`, Linux-style file tools, ASCII system stats on startup, and a voxel shockwave that fires from the last word every time you hit Enter.

```
  ╔═╗╔═╗╔╗╔╔═╗╦ ╦ ╔╦╗╔═╗╦═╗╔╦╗╦╔╗╔╔═╗╦
  ╠╣ ╠═╣║║║║  ╚╦╝  ║ ╠═╣╠╦╝║║║║║║║╠═╣║
  ╚  ╩ ╩╝╚╝╚═╝ ╩   ╩ ╚═╝╩╚═╩ ╩╩╝╚╝╩ ╩╩═╝
```

<!-- Replace with an actual screenshot: assets/screenshot.png -->
<p align="center">
  <img src="assets/screenshot.png" alt="fancy_terminal screenshot" width="820">
</p>

---

## Features

### Visual
- **Frameless, rounded window** — custom title bar with drag-to-move, invisible resize zone on every edge, neon minimize / maximize / close buttons.
- **Voxel shockwave** — a 2D pixel-grid pulse fires from the center of the last word on every Enter. Sharp bright wavefront, exponential wake, dims continuously as it expands, then fades out.
- **Typewriter output** — every line types itself in, character by character. Adaptive speed: slow and readable for short output, instantly flushed for big dumps (`dir /s`, `npm install`, etc.).
- **ANSI color support** — real color parsing for `git status`, `npm --help`, `ls --color` and friends. Non-SGR escape sequences are stripped so output stays clean.
- **Glowing input** — subtle pulsing cyan border while focused.
- **Startup system banner** — greeting, OS / Python / host / cwd, plus ASCII progress bars for CPU, GPU and RAM usage.

### Functional
- **Tab completion** — commands *and* file paths, case-insensitive, cached PATH scan.
- **History** — ↑ / ↓ navigation, `!!` / `!n` / `!-n` expansion, **Ctrl+R** incremental reverse search.
- **Shell builtins** — `cd`, `pwd`, `history`, `alias`, `export`, `unset`, `echo`, `clear`, `exit`, `demo`.
- **Linux tools on Windows** — `ls`, `cat`, `touch`, `mkdir`, `rmdir`, `rm`, `cp`, `mv`, `which`/`type`, `whoami`, `uname`, `env`, `date`, `df`, `du`, `head`, `tail`, `wc`, `grep`, `find`, `tree`.
- **Wildcards** — `ls *.py`, `cat *.txt`.
- **Path convenience** — `cd` accepts quotes, mixed slashes, `~`, and shortcuts `..`, `...`, `~`, `-`.
- **Ctrl+C** interrupts a running command without closing the app.
- **Exit-code + duration** footer after every shell command (`[exit 0] · 0.34s`).
- **Runs Python scripts anywhere** — `python`, `python3`, `py` and a bare `script.py` work in the terminal. The compiled binary carries its own Python, so no Python install is needed on the machine (a newer Python on the machine is used instead). See [Running Python scripts](#running-python-scripts).
- **Build script** — `python build.py` builds the binary for Windows, macOS or Linux (Nuitka or PyInstaller).

---

## Requirements

- **Python 3.9+**
- **PyQt6**

These are only needed to run the `.py` or to build it. The compiled binary needs nothing installed.

Optional (for live CPU / GPU / RAM stats in the startup banner):

- **`psutil`** — CPU + RAM (any OS)
- **`gputil`** — NVIDIA GPU via `nvidia-smi` (falls back to `pynvml`, then to Windows `Get-Counter` for AMD/Intel)

If the optional packages are missing, the banner simply shows `n/a` for those bars. Everything else works.

---

## Install

```bash
git clone https://github.com/<your-user>/fancy_terminal.git
cd fancy_terminal

# (recommended) virtual environment
python -m venv .venv
# Windows
.venv\Scripts\activate
# macOS / Linux
source .venv/bin/activate

# core
pip install PyQt6

# optional system stats
pip install psutil gputil
```

On Windows you may need to use `py` instead of `python`.

---

## Run

```bash
python fancy_terminal.py
```

If Python isn't on your PATH:

```powershell
py fancy_terminal.py
```

The window opens frameless, with the ASCII logo drawn instantly and the greeting typing out below it.

---

## Usage

Just type. Hit **Enter** to run. Every command either matches a builtin, a Linux-tool shim, or falls through to a real shell (`shell=True`, so pipes, redirection, and `&&` work natively).

### Example

```
λ ls -la
drwxr-xr-x         0  Desktop/
-rw-r--r--      2048  notes.txt
-rw-r--r--   1048576  fancy_terminal.py

λ cd "C:\Users\Me\My Folder"
λ pwd
C:\Users\Me\My Folder

λ grep TODO *.py
fancy_terminal.py:42:# TODO: add PTY support

λ tree -L 2
.
├── assets/
│   └── screenshot.png
├── fancy_terminal.py
└── README.md

1 directory, 3 files
```

### Keyboard shortcuts

| Key | Action |
|-----|--------|
| `Tab` | Complete command / path (case-insensitive) |
| `↑` / `↓` | Navigate history |
| `Ctrl+R` | Reverse-search history (press again to cycle) |
| `Ctrl+C` | Interrupt running command |
| `Ctrl+L` | Clear screen |
| `Ctrl+U` | Clear current line |
| `Ctrl+W` | Delete word backwards |
| `Ctrl+K` | Delete to end of line |
| `Ctrl+D` | Exit (only when input is empty) |
| Drag title bar | Move window |
| Drag window edge | Resize (invisible ~16 px grab zone) |
| Double-click title bar | Toggle maximize |

---

## Running Python scripts

`python`, `python3` and `py` work inside the terminal, and so does typing a script on its own:

```
λ python tool.py --verbose
λ py -3 tool.py                       # the -3 / -3.12 version selector is accepted and ignored
λ tool.py                             # same as: python tool.py   (no file association / exec bit needed)
λ python -c "print(2**100)"
λ python -m http.server 8000
λ python                              # interactive prompt: Enter sends a line, Ctrl+D leaves
λ cat data.txt | python filter.py > out.txt     # pipes, redirects, && go through the normal shell
```

`input()` works (Enter sends the line to the script), `Ctrl+C` stops it, exit codes and tracebacks look like the real thing.

### Which Python answers

| How you run Fancy Terminal | `python` is … |
|---|---|
| from source (`python fancy_terminal.py`) | the Python of the machine. A name the machine lacks (e.g. `python` on a distro that only has `python3`, or the Windows Store stub) points at the interpreter running the terminal. |
| compiled, machine has no Python | the **built-in** Python: the binary itself in Python mode. |
| compiled, machine has the same or an older Python | the **built-in** one, so a script behaves the same everywhere. |
| compiled, machine has a **newer** Python | the **machine's** Python. `python`, `python3` and `py` are each decided by their own version. |

The startup banner says which one you get, e.g. `3.13.1 · host (newer than built-in 3.12.4)` or `3.12.4 · built-in (host has 3.11.9)`.

### The built-in Python

- The standard library is bundled as far as the build could see it. The list lives in `_bundle_hints()` in `fancy_terminal.py` (json, re, sqlite3, ssl, asyncio, http, urllib, xml, email, unittest, multiprocessing …). Missing a module? Add it there, or build with `--include-package=NAME` (Nuitka) / `--hidden-import NAME` (PyInstaller).
- **No pip, no venv, no tkinter.** For third-party packages that are pure Python, copy them into a `pylibs` folder next to the binary or into `~/.fancy_terminal/pylibs` (on a machine that has Python: `pip install --target pylibs requests`). `PYTHONPATH` (`export PYTHONPATH=…`) works as well. A script that hits a missing module prints a hint with the folder.
- Packages with compiled parts (numpy, …) have to be built for the exact Python of the binary, so they are not an option. Use a newer Python on the machine for those.
- A script that starts Python again should use `sys.executable` (that works, also with `multiprocessing`). `subprocess.run(["python", …])` finds the built-in Python on Linux/macOS; on Windows only with `shell=True`, because there the `python` helper is a `.cmd` file.
- Windows: a `.bat` file that runs `python x.py` has to write `call python x.py`, or the batch file ends after that line.
- `python -m MODULE` works for modules found on disk (current folder, `pylibs`). Standard-library modules run with `-m` in PyInstaller builds; Nuitka compiles them and keeps no source to re-run, so there `-m` only works for those that have a `main()` function (e.g. `json.tool`), and `python -m http.server` is not available (use `python -c` with the module instead).
- Every `python …` starts the binary once more. With `build.py` and Nuitka the binary unpacks into a cache folder once, so these starts are quick; `--mode folder` avoids unpacking altogether.

---

## Built-in commands

| Command | Effect |
|---|---|
| `help` / `?` | Show command overview |
| `cd [dir]` | Change directory (persists, accepts quotes, `~`, `/` or `\`) |
| `pwd` | Print current directory |
| `history` | Numbered command history |
| `alias` | List aliases |
| `alias name=value` | Define alias (e.g. `alias gs=git status`) |
| `export K=V` | Set environment variable |
| `unset K` | Remove environment variable |
| `echo …` | Print arguments |
| `demo` | Showcase the animated progress bars |
| `clear` | Clear output |
| `exit` | Quit |

### Shortcuts

| Input | Effect |
|---|---|
| `..` | `cd ..` |
| `...` | `cd ../..` |
| `~` | Go home |
| `-` | `cd -` (previous directory) |
| `!!` | Re-run last command |
| `!n` | Re-run the n-th command |
| `!-n` | Re-run the command n steps back |

---

## Customization

### Colors & palette

All colors live in `FancyTerminal.__init__` and inline stylesheets. The accent colors are:

- **cyan** `#00d9c8` — prompt, echo, success
- **violet** `#8060d0` — errors, aliases, secondary emphasis
- **steel** `#b8c8d4` — default text
- **dim** `#6f8898` — muted meta text

Replace them with a search-and-replace in the file.

### Ripple tuning

`VoxelRipple` class attributes:

```python
class VoxelRipple(QWidget):
    BLUR_SCALE     = 2      # 1 = sharp pixels, 4 = very soft
    WAKE_DECAY     = 0.55   # higher = longer glowing wake
    WAKE_STRENGTH  = 0.65   # brighter interior
    EDGE_SHARPNESS = 1.6    # tighter bright wavefront
    EDGE_BOOST     = 0.55   # how much extra at the rim
    WAVE_VARIANCE  = 0.10   # per-voxel texture (0 = smooth)
    TRAVEL_DIM     = 0.65   # dims as it reaches the edge
    FADE_RATE      = 0.06
```

| Want | Change |
|---|---|
| Solid glowing sphere | `WAKE_DECAY=0.9`, `WAKE_STRENGTH=0.85`, `EDGE_BOOST=0.35` |
| Comet / shockwave | `WAKE_DECAY=0.25`, `EDGE_SHARPNESS=3.0` |
| Sharp pixel grid | `BLUR_SCALE=1` |
| Organic scatter | `WAVE_VARIANCE=0.3` |

### Adding your own builtin

1. Define a method `_cmd_foo(self, args)` inside `FancyTerminal`.
2. Register it in `_try_linux_builtin`:

```python
fns = {
    ...
    'foo': self._cmd_foo,
}
```

The method receives a list of arguments (already split respecting quotes) and should return `True` to indicate it handled the command.

### Adding an alias automatically

Edit the default dict in `__init__`:

```python
self._aliases = {
    'll': 'ls -la',
    'la': 'ls -a',
    'l':  'ls',
    'gs': 'git status',   # your addition
}
```

---

## Known limitations

- **No PTY** — full-screen and TTY-only programs (`ssh`, `vim`, `top`, `nano`, password prompts) don't work. The app runs each command through `subprocess.Popen(shell=True)` without a pseudo-terminal, so child processes see a pipe, not a TTY. Line-based programs do work (Enter feeds stdin), including the `python` prompt — without arrow-key line editing or history. `QTermWidget` or a `pyte` + `pywinpty` stack would be the upgrade path.
- **Single command at a time** — while a command is running, sending another queues it. `Ctrl+C` interrupts.
- **Windows-only for GPU fallback** — the `Get-Counter` PowerShell probe is Windows-specific. On Linux/macOS the code relies on `gputil`/`pynvml`.
- **No scrollback cap** — very long outputs (millions of lines) will grow memory. Wrap the typewriter in a ring buffer if you need to cap it.

---

## How it works

A single file, ~1200 lines. Highlights:

| Component | Role |
|---|---|
| `FancyTerminal` (QWidget) | Main window: layout, resize logic, keyboard, command dispatch |
| `TitleBar` + `WinButton` | Custom frameless chrome |
| `VoxelRipple` | Full-window overlay that draws the ripple |
| `GlowInput` | Pulsing focus border |
| `Typewriter` | Queue + adaptive drain rate, groups same-color runs |
| `ShellWorker` (QThread) | Runs commands without blocking the UI, supports kill |
| `SmoothBar` / `ProgressGroup` | Bottom horizontal progress bars |
| `parse_ansi` | SGR → hex color conversion, strips other escapes |
| `_py_cli` / `_early_dispatch` | The built-in `python`: runs before PyQt6 is imported when the binary is started as `<binary> --fancy-py …` |
| `_setup_python_shims` | Puts `python` / `python3` / `py` helpers on the terminal's PATH and decides built-in vs. the machine's Python |
| `build.py` | Builds the binary for the current OS with Nuitka or PyInstaller |

The ripple is rendered at 1/2 resolution into a `QImage` and upscaled with `SmoothPixmapTransform`, so it stays soft at any window size and cheap to paint.

---

## Building

```bash
python build.py                    # for the OS you are on (Nuitka; PyInstaller if Nuitka isn't installed)
python build.py --install          # pip-installs what the build needs first
python build.py linux              # name the target: windows | macos | linux
python build.py --compiler pyinstaller
python build.py --mode folder      # a folder instead of one file: no unpacking at start
python build.py --dry-run windows  # just print the compiler commands
```

Nuitka and PyInstaller **cannot cross-compile**: build for Windows on Windows, for macOS on a Mac, for Linux on Linux (on a CI service: one job each on `windows-latest`, `macos-latest`, `ubuntu-latest`). The result lands in `dist/<target>-<arch>/`, e.g. `dist/windows-x86_64/fancy_terminal.exe`, `dist/macos-arm64/fancy_terminal.app`, `dist/linux-x86_64/fancy_terminal`.

Options worth knowing: `--icon FILE` (default `fancy_icon.png` next to `build.py`; a PNG is converted to `.ico` / `.icns` when Pillow is installed), `--console hide` (Windows), `--no-cache`, `--clean`, `--jobs N`. `python build.py --help` lists all.

Machine needs: Linux — a C compiler (`gcc`); macOS — Xcode command line tools (`xcode-select --install`); Windows — nothing (Nuitka offers to fetch a compiler).

The first Nuitka build compiles part of the standard library into the binary and takes a while; later builds are faster.

### By hand

```bash
# Nuitka (4.x; older versions: --standalone --onefile instead of --mode=onefile)
python -m nuitka --mode=onefile --enable-plugin=pyqt6 --windows-console-mode=disable \
       --no-deployment-flag=self-execution --noinclude-unittest-mode=allow --include-module=unittest.mock \
       --include-data-files=fancy_icon.png=fancy_icon.png fancy_terminal.py

# PyInstaller (use ':' instead of ';' in --add-data on macOS / Linux)
pyinstaller --onefile --windowed --add-data "fancy_icon.png;." fancy_terminal.py
```

The standard library for the built-in Python is picked up from `_bundle_hints()` in `fancy_terminal.py`, so no extra flags are needed for it. `--no-deployment-flag=self-execution` is required with newer Nuitka: the built-in Python is the binary starting itself again, which Nuitka otherwise aborts. Don't combine `--nofollow-import-to=psutil` with `--include-package=psutil` (Nuitka then leaves psutil out and the banner shows `n/a` for CPU and RAM).

---

## Roadmap

- [ ] PTY support (interactive programs)
- [ ] Split panes / tabs
- [ ] Persistent settings (`~/.fancy_terminal.json`)
- [ ] Theme switcher
- [ ] Drag-and-drop file into terminal → inserts path
- [ ] `Ctrl+Shift+C/V` for copy/paste on any OS

---

## License

MIT — see [LICENSE](LICENSE).

---

## Credits

Built with **PyQt6**. Inspired by iTerm2, Windows Terminal, and the pixel-grid aesthetic of early demoscene intros.
