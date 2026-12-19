#!/usr/bin/env python3
"""
Build fancy_terminal into a single program for Windows, macOS or Linux.

    python build.py                       # build for the OS you are on, with Nuitka (PyInstaller if Nuitka is missing)
    python build.py linux                 # name the target explicitly: windows | macos | linux
    python build.py --compiler pyinstaller
    python build.py --mode folder         # a folder instead of one file (Windows/Linux): fastest start, no unpacking
    python build.py --install             # pip-install whatever the build needs first
    python build.py --dry-run windows     # only print the commands (works for any target)

Nuitka and PyInstaller build for the OS they run on - they cannot cross-compile.
So `windows` must be built on Windows, `macos` on a Mac, `linux` on Linux (a CI matrix
with windows-latest / macos-latest / ubuntu-latest runners does exactly that).

Result: dist/<target>-<arch>/   e.g. dist/windows-x86_64/fancy_terminal.exe
                                     dist/macos-arm64/fancy_terminal.app
                                     dist/linux-x86_64/fancy_terminal

The built program carries its own Python (so `python script.py` works inside it on machines
without Python); see README.md.
"""
import re
import argparse, datetime, importlib, importlib.util, os, platform, shlex, shutil, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
TARGETS = ("windows", "macos", "linux")
ARCH = {"amd64": "x86_64", "x86_64": "x86_64", "x64": "x86_64", "arm64": "arm64", "aarch64": "arm64"}


def host_target():
    if sys.platform == "win32":  return "windows"
    if sys.platform == "darwin": return "macos"
    if sys.platform.startswith("linux"): return "linux"
    return None


def die(msg):
    print("\nbuild.py: " + msg, file=sys.stderr)
    sys.exit(1)


def say(msg):
    print("» " + msg, flush=True)


def have(module):
    try:
        return importlib.util.find_spec(module) is not None
    except (ImportError, ValueError):
        return False


def cmd_str(cmd):
    return subprocess.list2cmdline(cmd) if os.name == "nt" else " ".join(shlex.quote(c) for c in cmd)


def run(cmd, dry):
    print("\n$ " + cmd_str(cmd) + "\n", flush=True)
    if dry:
        return
    if subprocess.run(cmd, cwd=str(HERE)).returncode != 0:
        die("the compiler reported an error (see above).")


# ─────────────────────────────────────────────────────────────
#  Build requirements
# ─────────────────────────────────────────────────────────────
def check_requirements(a, target, compiler, icon_is_png):
    """-> nothing; installs (--install), warns or exits."""
    # (label, is_present(), pip name, required?, what it is for)
    reqs = [("PyQt6", lambda: have("PyQt6"), "PyQt6", True, "the GUI toolkit")]
    if compiler == "nuitka":
        reqs.append(("Nuitka", lambda: have("nuitka"), "nuitka", True, "the compiler"))
        if a.mode == "onefile" and target != "macos":
            reqs.append(("zstandard", lambda: have("zstandard"), "zstandard", False,
                         "compresses the onefile payload (the binary gets much bigger without it)"))
        if target == "linux":
            reqs.append(("patchelf", lambda: shutil.which("patchelf") is not None, "patchelf", True,
                         "Nuitka needs it on Linux"))
    else:
        reqs.append(("PyInstaller", lambda: have("PyInstaller"), "pyinstaller", True, "the packager"))
    for d in bundle_dists(a):
        reqs.append((d, lambda d=d: have(IMPORT_NAME.get(d, d.replace("-", "_"))), d, True, "bundled into the binary (--bundle)"))
    reqs.append(("psutil", lambda: have("psutil"), "psutil", False, "CPU / RAM bars in the startup banner"))
    if icon_is_png and target in ("windows", "macos"):
        reqs.append(("Pillow", lambda: have("PIL"), "Pillow", False,
                     "turns the PNG icon into %s" % (".ico" if target == "windows" else ".icns")))

    missing = [r for r in reqs if not r[1]()]
    if not missing:
        return
    need = [r for r in missing if r[3]]
    pip_names = [r[2] for r in (missing if a.install else need)]
    if a.install and pip_names:
        say("installing: " + " ".join(pip_names))
        if subprocess.run([sys.executable, "-m", "pip", "install", *pip_names]).returncode != 0:
            die("pip could not install the packages. In a virtual environment this just works:\n"
                "    python -m venv .venv && .venv/bin/python build.py --install      (Windows: .venv\\Scripts\\python)")
        importlib.invalidate_caches()
        missing = [r for r in reqs if not r[1]()]
        need = [r for r in missing if r[3]]
    if need:
        die("missing: " + ", ".join(r[0] for r in need) + "\n    pip install " + " ".join(r[2] for r in need)
            + "\n(or run this script again with --install)")
    for r in missing:
        print("  note: %s is not installed - %s.  (pip install %s)" % (r[0], r[4], r[2]))

    # tools that are not Python packages
    if compiler == "nuitka" and target in ("linux", "macos"):
        if not any(shutil.which(c) for c in ("gcc", "clang", "cc")):
            die("no C compiler found. " + ("Install one: sudo apt install gcc  (or your distribution's equivalent)"
                                           if target == "linux" else "Install the Xcode command line tools: xcode-select --install"))


# ─────────────────────────────────────────────────────────────
#  Icon
# ─────────────────────────────────────────────────────────────
def prepare_icon(icon, target, workdir, dry):
    """-> (png for the running window or None, native icon for the executable or None)"""
    if not icon:
        return None, None
    icon = Path(icon)
    ext = icon.suffix.lower()
    png = None
    if ext == ".png":
        # the program looks for "fancy_icon.png" next to itself, whatever the source file is called
        png = workdir / "fancy_icon.png"
        if not dry:
            workdir.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(icon, png)
    if target == "linux":
        return png, None
    want = ".ico" if target == "windows" else ".icns"
    if ext == want:
        return None, icon
    if ext != ".png":
        print("  note: icon %s is neither .png nor %s - not embedded." % (icon.name, want))
        return None, None
    out = workdir / ("fancy_icon" + want)
    if dry:
        return png, out
    try:
        from PIL import Image
        workdir.mkdir(parents=True, exist_ok=True)
        img = Image.open(icon).convert("RGBA")
        side = max(img.size)                                  # square canvas, so nothing gets squeezed
        sq = Image.new("RGBA", (side, side), (0, 0, 0, 0))
        sq.paste(img, ((side - img.width) // 2, (side - img.height) // 2))
        if want == ".ico":
            sq.save(out, format="ICO", sizes=[(s, s) for s in (16, 24, 32, 48, 64, 128, 256) if s <= max(side, 16)])
        else:
            sq.resize((1024, 1024), Image.LANCZOS).save(out, format="ICNS")
        return png, out
    except Exception as e:                                    # a broken icon must not stop a build
        print("  note: could not convert the icon (%s) - building without an executable icon." % e)
        return png, None


# ─────────────────────────────────────────────────────────────
#  Nuitka
# ─────────────────────────────────────────────────────────────
def qt_modules(a):
    """--qt-modules 'QtMultimedia, svg' -> ['PyQt6.QtMultimedia', 'PyQt6.QtSvg'] (names checked)."""
    out = []
    for raw in a.qt_modules.replace(";", ",").split(","):
        n = raw.strip()
        if not n:
            continue
        if n.lower() in ("none", "-"):
            continue
        if n.lower() == "all":                                          # every module of the installed PyQt6
            try:
                import PyQt6
                found = sorted({f.name.split(".")[0] for d in PyQt6.__path__ for f in Path(d).iterdir()
                                if f.name.startswith("Qt") and f.suffix in (".so", ".pyd")})
            except Exception:
                found = []
            for m in found:
                if "PyQt6." + m not in out:
                    out.append("PyQt6." + m)
            continue
        n = n[len("PyQt6."):] if n.startswith("PyQt6.") else n
        n = n if n.startswith("Qt") else "Qt" + n[:1].upper() + n[1:]
        if not n.isidentifier():
            die("not a PyQt6 module name: %r" % raw)
        if "PyQt6." + n not in out:
            out.append("PyQt6." + n)
    return out


BUNDLE_PRESETS = {
    # small, popular, work offline in the built-in Python.  Anything else can be fetched at run time:
    # `python -m pip install NAME` (or the prompt a script's missing import brings up).
    "light": ["requests", "pyyaml", "python-dateutil", "six", "packaging", "attrs", "click", "colorama", "rich",
              "tqdm", "typing-extensions", "jinja2", "pytz"],
    "common": ["light", "pillow", "numpy"],
}
IMPORT_NAME = {"pyyaml": "yaml", "python-dateutil": "dateutil", "attrs": "attr", "pillow": "PIL",
               "typing-extensions": "typing_extensions", "beautifulsoup4": "bs4", "scikit-learn": "sklearn",
               "opencv-python": "cv2", "python-dotenv": "dotenv", "pyserial": "serial", "pycryptodome": "Crypto"}


def bundle_dists(a):
    """--bundle 'light,numpy' -> ['requests', ..., 'numpy'] (presets expanded, order kept, no duplicates)."""
    out = []

    def add(n):
        n = n.strip().lower().replace("_", "-")
        if not n or n in ("none", "-"):
            return
        if n in BUNDLE_PRESETS:
            for m in BUNDLE_PRESETS[n]:
                add(m)
        elif n not in out:
            out.append(n)
    for raw in a.bundle.replace(";", ",").split(","):
        add(raw)
    return out


def bundle_imports(dists):
    """Import names to bundle: the requested packages and everything they really depend on on THIS machine.
    Dependencies whose environment marker is false here (e.g. importlib-metadata; python_version < "3.8"),
    extras, and anything not installed or not importable are left out - the compiler aborts on a missing package."""
    import importlib.util
    norm = lambda n: re.sub(r"[-_.]+", "-", n).lower()
    requested = {norm(d) for d in dists}
    names, seen, todo = [], set(), list(dists)
    try:
        import importlib.metadata as md
        tops = md.packages_distributions()                       # import name -> [dist names]
    except Exception:
        md, tops = None, {}
    by_dist = {}
    for imp, ds in tops.items():
        for d in ds:
            by_dist.setdefault(norm(d), []).append(imp)
    try:
        from packaging.requirements import Requirement
    except Exception:
        Requirement = None

    def wanted(req):                                             # -> dependency name, or None if it doesn't apply here
        try:
            if Requirement:
                r = Requirement(req)
                return r.name if r.marker is None or r.marker.evaluate({"extra": ""}) else None
        except Exception:
            pass
        m = re.match(r"\s*([A-Za-z0-9][A-Za-z0-9._-]*)", req)
        return m.group(1) if m and ";" not in req else None

    def importable(i):
        try:
            return importlib.util.find_spec(i) is not None
        except Exception:
            return False
    while todo:
        d = norm(todo.pop(0))
        if d in seen:
            continue
        seen.add(d)
        installed = False
        if md:
            try:
                md.distribution(d); installed = True
            except Exception:
                pass
        if not installed and d not in requested:
            continue                                             # an optional/unneeded dependency that isn't here
        imps = by_dist.get(d) or [IMPORT_NAME.get(d, d.replace("-", "_"))]
        for i in imps:
            if i.startswith("_") or i in names:
                continue
            if installed and not importable(i):
                continue
            names.append(i)
        if installed:
            try:
                for r in md.requires(d) or []:
                    dep = wanted(r)
                    if dep:
                        todo.append(dep)
            except Exception:
                pass
    return names


# Big optional libraries that small packages merely *probe* for (tqdm -> numpy, urllib3 -> cryptography, ...).
# A compiler follows such imports and drags tens of MB in; they are left out unless asked for with --bundle.
HEAVY_OPTIONAL = ("numpy", "scipy", "pandas", "matplotlib", "cryptography", "OpenSSL", "IPython", "PIL", "pytest")


def heavy_excluded(a):
    wanted = set(bundle_imports(bundle_dists(a))) | {m.split(".")[1] for m in qt_modules(a)}
    return [m for m in HEAVY_OPTIONAL if m not in wanted]


def nuitka_help():
    try:
        return subprocess.run([sys.executable, "-m", "nuitka", "--help"], capture_output=True, text=True,
                              timeout=120).stdout
    except Exception:
        return ""


def nuitka_command(a, target, png, native, builddir, stamp):
    text = nuitka_help() or "--mode=COMPILATION_MODE {CACHE_DIR}"        # dry run without Nuitka: newest syntax
    folder = a.mode == "folder" or target == "macos"
    cmd = [sys.executable, "-m", "nuitka"]
    if "--mode=COMPILATION_MODE" in text:                                # Nuitka >= 2.5
        # Nuitka >= 4.4 refuses --mode=standalone together with --macos-create-app-bundle ("deprecated options that
        # specify mode"); for an .app it has its own mode, app-dist (= standalone folder inside an app bundle).
        app_mode = target == "macos" and "app-dist" in text
        cmd.append("--mode=app-dist" if app_mode else "--mode=standalone" if folder else "--mode=onefile")
    else:
        cmd += ["--standalone"] + ([] if folder else ["--onefile"])
    cmd += ["--enable-plugin=pyqt6", "--assume-yes-for-downloads", "--output-dir=" + str(builddir / "nuitka")]
    cmd += ["--include-module=" + m for m in qt_modules(a)]            # e.g. PyQt6.QtMultimedia for scripts run by the built-in Python
    cmd += ["--include-package=" + n for n in bundle_imports(bundle_dists(a))]
    cmd += ["--nofollow-import-to=" + m for m in heavy_excluded(a)]
    for m in bundle_imports(bundle_dists(a)):                           # test suites of big packages (numpy's alone take
        if m in ("numpy", "PIL", "pandas", "scipy", "matplotlib"):      # many minutes); NOT e.g. jinja2.tests, which is real code
            cmd += ["--nofollow-import-to=%s.tests" % m, "--nofollow-import-to=%s.*.tests" % m]
    if "PyQt6.QtMultimedia" in qt_modules(a):                          # without its backend plugin QMediaPlayer says "Not available"
        cmd.append("--include-qt-plugins=multimedia")
    # psutil (optional, for the banner) is picked up by itself when installed. Don't combine
    # --include-package with --nofollow-import-to for it: Nuitka then refuses to include it at all.
    if "--no-deployment-flag" in text:
        # The built-in python is this binary started again (`<binary> --fancy-py -c ...`, or a script calling
        # sys.executable). Newer Nuitka aborts such self-execution unless told it is intended.
        cmd.append("--no-deployment-flag=self-execution")
    if "--noinclude-unittest-mode" in text:                              # fancy_terminal lists unittest on purpose
        cmd.append("--noinclude-unittest-mode=allow")                    # (scripts run by the built-in python may use it)
        cmd.append("--include-module=unittest.mock")
    if png:
        cmd.append("--include-data-files=%s=%s" % (png, "fancy_icon.png"))   # the window icon, loaded at runtime
    if a.jobs:
        cmd.append("--jobs=%d" % a.jobs)

    if target == "windows":
        cmd.append("--windows-console-mode=" + a.console)
        if native:
            cmd.append("--windows-icon-from-ico=%s" % native)
        cmd += ["--product-name=Fancy Terminal", "--file-version=" + stamp, "--product-version=" + stamp]
    elif target == "macos":
        if not (target == "macos" and "--mode=app-dist" in cmd):
            cmd.append("--macos-create-app-bundle")
        if native:
            cmd.append("--macos-app-icon=%s" % native)

    if not folder and not a.no_cache:
        # Every `python script.py` inside the terminal starts this same binary again. Unpacking it into a
        # cache folder (instead of a fresh temp folder each time) makes those starts instant.
        # The build stamp is part of the path, so a new build never reuses an old unpack folder.
        token = "{CACHE_DIR}" if "{CACHE_DIR}" in text else "%CACHE_DIR%" if "%CACHE_DIR%" in text else None
        if token:
            cmd.append("--onefile-tempdir-spec=%s/fancy_terminal/%s" % (token, stamp))
        else:
            print("  note: this Nuitka has no onefile cache folder option; script starts will unpack every time.")
    cmd.append(str(a.source))
    return cmd


def nuitka_artifact(builddir, stem, target, folder):
    out = builddir / "nuitka"
    if target == "macos":     names = [stem + ".app"]
    elif folder:              names = [stem + ".dist"]
    else:                     names = [stem + ".exe", stem + ".bin", stem]
    for n in names:
        if (out / n).exists():
            return out / n
    if target == "macos":
        for p in sorted(out.glob("*.app")):                              # whatever bundle name Nuitka chose
            return p
    die("Nuitka finished but I can't find its result in %s (looked for %s)." % (out, ", ".join(names)))


# ─────────────────────────────────────────────────────────────
#  PyInstaller
# ─────────────────────────────────────────────────────────────
def pyinstaller_command(a, target, png, native, builddir, stem):
    folder = a.mode == "folder" or target == "macos"       # onefile + .app is deprecated by PyInstaller
    cmd = [sys.executable, "-m", "PyInstaller", "--noconfirm", "--clean", "--name", stem,
           "--distpath", str(builddir / "pyinstaller-dist"), "--workpath", str(builddir / "pyinstaller-work"),
           "--specpath", str(builddir), "--onedir" if folder else "--onefile"]
    if target == "macos" or (target == "windows" and a.console == "disable"):
        cmd.append("--windowed")
    elif target == "windows":
        cmd.append("--console")
    if native and target != "linux":
        cmd += ["--icon", str(native)]
    if png:
        cmd += ["--add-data", "%s%s." % (png, os.pathsep)]
    for m in qt_modules(a):
        cmd += ["--hidden-import", m]
    for n in bundle_imports(bundle_dists(a)):
        cmd += ["--collect-submodules", n]
    for m in heavy_excluded(a):
        cmd += ["--exclude-module", m]
    cmd.append(str(a.source))
    return cmd


def pyinstaller_artifact(builddir, stem, target, folder):
    out = builddir / "pyinstaller-dist"
    names = [stem + ".app"] if target == "macos" else [stem] if folder else [stem + ".exe", stem]
    for n in names:
        if (out / n).exists():
            return out / n
    die("PyInstaller finished but I can't find its result in %s (looked for %s)." % (out, ", ".join(names)))


# ─────────────────────────────────────────────────────────────
def main():
    ap = argparse.ArgumentParser(description="Build fancy_terminal for windows, macos or linux.",
                                 formatter_class=argparse.ArgumentDefaultsHelpFormatter)
    ap.add_argument("target", nargs="?", choices=TARGETS, help="default: the OS you are running on")
    ap.add_argument("--compiler", choices=("auto", "nuitka", "pyinstaller"), default="auto",
                    help="auto = Nuitka if installed, else PyInstaller")
    ap.add_argument("--mode", choices=("onefile", "folder"), default="onefile",
                    help="one executable, or a folder (macOS always produces a .app bundle)")
    ap.add_argument("--source", type=Path, default=HERE / "fancy_terminal.py")
    ap.add_argument("--icon", type=Path, default=None, help="default: fancy_icon.png next to build.py, if present")
    ap.add_argument("--out", type=Path, default=HERE / "dist")
    ap.add_argument("--console", choices=("disable", "hide", "attach", "force"), default="disable",
                    help="Windows only: console window behaviour of the executable")
    ap.add_argument("--qt-modules", default="all", metavar="LIST",
                    help="PyQt6 modules to bundle for scripts run by the built-in Python: 'all' (default), a list such "
                         "as QtMultimedia,QtSvg, or 'none' (the terminal itself only needs QtCore, QtGui, QtWidgets; "
                         "every module adds size)")
    ap.add_argument("--bundle", default="common", metavar="LIST",
                    help="Python packages to build into the binary so they work offline in the built-in Python (default: common; 'none' = no packages): "
                         "presets 'light' (requests, PyYAML, dateutil, click, rich, tqdm, ...) and 'common' (light + "
                         "Pillow + numpy), and/or package names, e.g. light,pandas. They must be installed here "
                         "(--install does that). Everything else is fetched on demand at run time.")
    ap.add_argument("--jobs", type=int, default=0, help="Nuitka: parallel C compiler jobs (default: all cores)")
    ap.add_argument("--install", action=argparse.BooleanOptionalAction, default=True,
                    help="pip-install missing build requirements, bundle packages and optional extras (default; --no-install to only report them)")
    ap.add_argument("--no-cache", action="store_true", help="Nuitka onefile: unpack to a temp folder on every start")
    ap.add_argument("--clean", action="store_true", help="delete the build folder first")
    ap.add_argument("--dry-run", action="store_true", help="only print what would be run")
    a = ap.parse_args()

    if sys.version_info < (3, 9):
        die("Python 3.9 or newer is needed (you have %s)." % platform.python_version())
    host = host_target()
    target = a.target or host
    if target is None:
        die("unsupported platform: " + sys.platform)
    if target != host and not a.dry_run:
        die("this machine runs %s, so it can only build for %s.\n"
            "Nuitka and PyInstaller cannot cross-compile: run `python build.py %s` on a %s machine\n"
            "(or on a CI runner: windows-latest / macos-latest / ubuntu-latest).  --dry-run shows the commands anyway."
            % (host, host, target, target))
    if not a.source.is_file():
        die("source file not found: %s" % a.source)
    a.source = a.source.resolve()
    stem = a.source.stem

    compiler = a.compiler
    if compiler == "auto":
        compiler = "nuitka" if (have("nuitka") or a.install or a.dry_run) else "pyinstaller" if have("PyInstaller") else "nuitka"
    icon = a.icon or (HERE / "fancy_icon.png" if (HERE / "fancy_icon.png").is_file() else None)
    if icon and not Path(icon).is_file():
        die("icon not found: %s" % icon)
    folder = a.mode == "folder" or target == "macos"

    arch = ARCH.get(platform.machine().lower(), platform.machine().lower() or "unknown")
    builddir = HERE / "build"
    final_dir = a.out / ("%s-%s" % (target, arch))
    now = datetime.datetime.now()       # 4 numeric parts, each < 65536: valid as a Windows file version, unique per second
    stamp = "%d.%d.%d.%d" % (now.year - 2000, now.month * 100 + now.day, now.hour * 100 + now.minute, now.second)

    say("target: %s-%s   compiler: %s   mode: %s" % (target, arch, compiler, "app bundle" if target == "macos" else a.mode))
    if not a.dry_run:
        check_requirements(a, target, compiler, bool(icon) and Path(icon).suffix.lower() == ".png")
    if a.clean and builddir.exists() and not a.dry_run:
        shutil.rmtree(builddir)
    png, native = prepare_icon(icon, target, builddir / "icon", a.dry_run)

    if compiler == "nuitka":
        cmd = nuitka_command(a, target, png, native, builddir, stamp)
    else:
        cmd = pyinstaller_command(a, target, png, native, builddir, stem)
    if target == "windows" and compiler == "nuitka" and a.console == "disable":
        say("note: console mode 'disable' (no console window). If `python x.py` shows no output on some machine, "
            "rebuild with --console hide.")
    run(cmd, a.dry_run)
    if a.dry_run:
        say("dry run: nothing was built")
        return

    produced = (nuitka_artifact if compiler == "nuitka" else pyinstaller_artifact)(builddir, stem, target, folder)
    final_dir.mkdir(parents=True, exist_ok=True)
    if produced.suffix in (".dist",) or (produced.is_dir() and not produced.name.endswith(".app")):
        dest = final_dir / stem                                   # folder build: .../fancy_terminal/fancy_terminal(.exe)
    elif produced.is_dir():
        dest = final_dir / produced.name                          # .app bundle
    else:
        dest = final_dir / (stem + (".exe" if target == "windows" else ""))
    if dest.exists():
        shutil.rmtree(dest) if dest.is_dir() else dest.unlink()
    shutil.copytree(produced, dest, symlinks=True) if produced.is_dir() else shutil.copy2(produced, dest)
    size = sum(f.stat().st_size for f in dest.rglob("*") if f.is_file()) if dest.is_dir() else dest.stat().st_size
    say("done: %s  (%.0f MB)" % (dest, size / 1048576))
    print("\nTry it: start it and type   python -c \"print('it works')\"   - no Python is needed on the machine.")
    if target == "macos":
        print("Gatekeeper may ask on first start of an unsigned app: right-click -> Open.")


if __name__ == "__main__":
    main()
