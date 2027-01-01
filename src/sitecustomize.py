# Written by Fancy Terminal for its built-in (portable) Python only.
# A module that a script imports but that is not installed is offered from PyPI.
#   FANCY_AUTOINSTALL = ask (default) | yes | no
import os
import sys

_AUTO = "FANCY_AUTOINSTALL"
_IMPORT_TO_DIST = {
    "cv2": "opencv-python", "PIL": "pillow", "yaml": "pyyaml", "sklearn": "scikit-learn",
    "skimage": "scikit-image", "bs4": "beautifulsoup4", "dateutil": "python-dateutil", "serial": "pyserial",
    "OpenSSL": "pyopenssl", "Crypto": "pycryptodome", "attr": "attrs", "dotenv": "python-dotenv",
    "jwt": "pyjwt", "magic": "python-magic", "docx": "python-docx", "pptx": "python-pptx",
    "git": "gitpython", "zmq": "pyzmq", "usb": "pyusb", "win32api": "pywin32", "win32com": "pywin32",
    "win32gui": "pywin32", "pythoncom": "pywin32", "mpl_toolkits": "matplotlib", "Xlib": "python-xlib",
    "gi": "pygobject", "fitz": "pymupdf", "slugify": "python-slugify", "socks": "pysocks",
    "psycopg2": "psycopg2-binary", "MySQLdb": "mysqlclient", "ruamel": "ruamel.yaml",
    "pkg_resources": "setuptools", "google": None,
}
_NEVER = {"tkinter", "readline", "curses", "msvcrt", "winreg", "pwd", "grp", "fcntl", "termios",
          "resource", "posix", "nt", "_winapi", "__main__", "sitecustomize", "usercustomize"}


class _AutoInstall:
    """Last entry of sys.meta_path."""

    def __init__(self):
        self.tried = set()

    @staticmethod
    def _from_user_code():
        # True when the import is in the script itself (or a module next to it), not in a
        # library that probes for optional modules inside try/except.
        f = sys._getframe(2)
        while f is not None and ("importlib" in f.f_code.co_filename or f.f_code.co_filename.startswith("<frozen")):
            f = f.f_back
        if f is None:
            return False
        if f.f_globals.get("__name__") in ("__main__", "__mp_main__"):
            return True
        fn = os.path.abspath(f.f_code.co_filename)
        if "site-packages" in fn or "dist-packages" in fn or os.sep + "pylibs" + os.sep in fn:
            return False
        here = os.path.abspath(sys.path[0] or os.getcwd()) if sys.path else os.getcwd()
        return fn.startswith(here + os.sep)

    def find_spec(self, fullname, path=None, target=None):
        mode = os.environ.get(_AUTO, "ask").strip().lower()
        if (mode in ("no", "0", "off", "false", "never") or "." in fullname or fullname.startswith("_")
                or fullname in self.tried or fullname in _NEVER
                or fullname in getattr(sys, "stdlib_module_names", ())):
            return None
        if not self._from_user_code():
            return None
        self.tried.add(fullname)
        dist = _IMPORT_TO_DIST.get(fullname, fullname)
        if not dist:
            return None
        import json
        import urllib.parse
        import urllib.request
        base = os.environ.get("FANCY_PYPI", "https://pypi.org").rstrip("/")
        try:
            url = "%s/pypi/%s/json" % (base, urllib.parse.quote(dist))
            with urllib.request.urlopen(url, timeout=30) as r:
                data = json.load(r)
        except Exception:
            return None  # unknown name or offline: behave as if this hook was not there
        info = data["info"]
        if mode not in ("yes", "1", "on", "true", "always"):
            releases = data.get("releases") or {}
            first = min((f.get("upload_time", "9") for fs in releases.values() for f in fs), default="?")[:7]
            sys.stderr.write(
                "\nfancy: this script imports '%s', which is not installed.\n"
                "       PyPI project: %s %s · %d releases · first upload %s\n       %s\n"
                "       Install it?  [y]es / [N]o / [a]lways  "
                % (fullname, info["name"], info["version"], len(releases), first, (info.get("summary") or "")[:100]))
            sys.stderr.flush()
            try:
                answer = (sys.stdin.readline() or "").strip().lower()
            except Exception:
                answer = ""
            if answer in ("a", "always"):
                os.environ[_AUTO] = "yes"
            elif answer not in ("y", "yes"):
                sys.stderr.write("       skipped.\n")
                return None
        else:
            sys.stderr.write("\nfancy: installing '%s' from PyPI (%s=yes)\n" % (info["name"], _AUTO))
        sys.stderr.flush()
        import importlib
        import subprocess
        if subprocess.call([sys.executable, "-m", "pip", "install", "--disable-pip-version-check", dist],
                           stdout=sys.stderr.fileno()) != 0:
            sys.stderr.write("fancy: could not install '%s'\n" % dist)
            return None
        import site
        user = site.getusersitepackages()
        if os.path.isdir(user) and user not in sys.path:
            sys.path.append(user)
        importlib.invalidate_caches()
        return importlib.machinery.PathFinder.find_spec(fullname)


def _install():
    home = os.environ.get("FANCY_PY_HOME")
    # only in the built-in runtime: the machine's own Python is left alone
    if home and os.path.normcase(os.path.realpath(sys.base_prefix)) == os.path.normcase(os.path.realpath(home)):
        import importlib.machinery  # noqa: F401  (used in find_spec)
        sys.meta_path.append(_AutoInstall())


_install()
