#!/usr/bin/env python3
"""Nexdra update system: one command router over Git and snapshot update engines. Python standard library only.

It compares THREE versions of every system file, the way git merges do:

    base    what the last update (or the first adoption) installed        -> .nexdra-install/state.json
    local   what is on disk now
    remote  what the chosen GitHub repository contains

  remote == base                      nothing changed upstream
  remote != base and local == base    safe: add / update / delete the file
  remote != base and local != base    CONFLICT: you edited a system file; the update is refused
  local != base (any remote)          you edited or deleted a system file: the update is refused until you undo it, move it to local/
                                      or your own fork, detach, or pass --discard-changes (backed up first)

Git checkouts use a clean, verified fast-forward; portable and standalone installs use the existing three-way snapshot engine.
Only SYSTEM files are managed. User zones (see update/ownership.json: local/, .nexdra-portable/, target/, ...) and everything
outside the install folder (configuration and data directories, your projects) are never overwritten or deleted.

Both engines verify their result and keep a recovery record; `rollback` and `recover` are routed by installation type.
Git is required only for Git checkouts; snapshot installs use no Git dependency. Nothing is downloaded unless you run a command that says so.

Run `python update/nexdra_update.py help` for the commands.
"""
import argparse
import fnmatch
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
FORMAT = 1
HASH_SCHEME = "sha256-text-lf-v1"  # how file hashes are computed; a record made with another scheme cannot be compared
STATE_NAME = ".nexdra-install"
MAX_DOWNLOAD = 300 * 1024 * 1024
MAX_FILES = 30000
MAX_FILE = 100 * 1024 * 1024
MAX_UNPACKED = 800 * 1024 * 1024
KEEP_BACKUPS = 5
MIN_KEEP_BACKUPS = 1
MAX_KEEP_BACKUPS = 50
GIT_STATE_FILE = "git-updates.json"
GIT_JOURNAL_FILE = "git-journal.json"
INSTALLATION_TYPES = ("GIT_CHECKOUT", "PORTABLE_INSTALL", "STANDALONE_INSTALL", "UNKNOWN", "CONFLICTED_INSTALL")
REPO_RE = re.compile(r"^[A-Za-z0-9_.-]{1,100}/[A-Za-z0-9_.-]{1,100}$")
REF_RE = re.compile(r"^[A-Za-z0-9._/-]{1,200}$")
SHA_RE = re.compile(r"^[0-9a-f]{40}$")
IS_WINDOWS = os.name == "nt"


class InstallationDetector:
    """Conservative install classification. A Git marker is validated as a real checkout, including `.git` worktree files."""

    @staticmethod
    def detect(root: str) -> dict:
        root = os.path.realpath(os.path.abspath(root))
        identity = os.path.isfile(os.path.join(root, "VERSION")) and os.path.isfile(os.path.join(root, "update", "ownership.json"))
        ownership = read_json(os.path.join(root, "update", "ownership.json"), {}) or {}
        state_dir = os.path.join(root, STATE_NAME)
        if os.path.islink(state_dir):
            return {"type": "CONFLICTED_INSTALL", "root": root, "reason": "%s is a symbolic link; updater state must be a real directory" % STATE_NAME}
        if identity and (not isinstance(ownership, dict) or not isinstance(ownership.get("user_zones"), list)):
            return {"type": "CONFLICTED_INSTALL", "root": root, "reason": "update/ownership.json is not a valid ownership profile"}

        git_marker = os.path.lexists(os.path.join(root, ".git"))
        git = shutil.which("git")
        if git_marker:
            if not identity:
                return {"type": "CONFLICTED_INSTALL", "root": root, "reason": "Git metadata exists, but this folder does not contain a Nexdra VERSION and ownership profile"}
            if not git:
                return {"type": "CONFLICTED_INSTALL", "root": root, "reason": "Git metadata exists but Git is not available to validate it"}
            try:
                p = subprocess.run([git, "-C", root, "rev-parse", "--show-toplevel"], capture_output=True, text=True, timeout=10)
            except (OSError, subprocess.SubprocessError) as e:
                return {"type": "CONFLICTED_INSTALL", "root": root, "reason": "Git metadata could not be validated (%s)" % e}
            if p.returncode != 0:
                return {"type": "CONFLICTED_INSTALL", "root": root, "reason": "the .git entry is not a valid working tree"}
            top = os.path.realpath(os.path.abspath(p.stdout.strip()))
            if os.path.normcase(top) != os.path.normcase(root):
                return {"type": "CONFLICTED_INSTALL", "root": root, "reason": "Git resolves to a different root (%s); refusing to update a nested or wrong folder" % top}
            return {"type": "GIT_CHECKOUT", "root": root, "git": git}

        if identity:
            portable = os.path.exists(os.path.join(root, ".nexdra-portable"))
            # A valid parent checkout means this could be an accidental subdirectory target. Fail closed rather than mixing engines.
            if git:
                try:
                    p = subprocess.run([git, "-C", root, "rev-parse", "--show-toplevel"], capture_output=True, text=True, timeout=10)
                    if p.returncode == 0:
                        top = os.path.realpath(os.path.abspath(p.stdout.strip()))
                        if os.path.normcase(top) != os.path.normcase(root):
                            return {"type": "CONFLICTED_INSTALL", "root": root, "reason": "this Nexdra folder is nested inside another Git working tree (%s)" % top}
                except (OSError, subprocess.SubprocessError):
                    pass
            return {"type": "PORTABLE_INSTALL" if portable else "STANDALONE_INSTALL", "root": root}
        return {"type": "UNKNOWN", "root": root, "reason": "missing Nexdra VERSION or update/ownership.json; no update engine was selected"}


class UpdateError(Exception):
    """A problem the person can act on. The message says what happened and what to do."""


# ---- small helpers -----------------------------------------------------------------------------------------------

def now() -> int:
    return int(time.time())


def _is_text(head: bytes) -> bool:
    return b"\x00" not in head


def hash_bytes(data: bytes) -> str:
    """SHA-256 of a file's content. Text files are hashed with Windows line endings read as Unix ones, so a copy whose line endings
    were converted (a git checkout on Windows, an editor) is not mistaken for an edited file. Binary files are hashed as they are."""
    if _is_text(data[:8192]):
        data = data.replace(b"\r\n", b"\n")
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: str) -> str:
    with open(path, "rb") as f:
        head = f.read(8192)
        if _is_text(head):
            return hash_bytes(head + f.read())
        h = hashlib.sha256(head)
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
        return h.hexdigest()


def write_json(path: str, obj) -> None:
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".tmp%d" % os.getpid()
    with open(tmp, "w", encoding="utf-8", newline="\n") as f:
        json.dump(obj, f, indent=2, sort_keys=True)
        f.write("\n")
    os.replace(tmp, path)


def read_json(path: str, default=None):
    try:
        with open(path, encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return default


def config_dir(env=None) -> str:
    """Same lookup order as the host and the CLI."""
    env = os.environ if env is None else env
    if env.get("NEXDRA_CONFIG_DIR"):
        return env["NEXDRA_CONFIG_DIR"]
    if env.get("XDG_CONFIG_HOME"):
        return os.path.join(env["XDG_CONFIG_HOME"], "nexdra")
    return os.path.join(env.get("HOME") or os.path.expanduser("~"), ".config", "nexdra")


def matches(rel: str, patterns) -> bool:
    """Path patterns: `dir/**` (a folder and everything in it), `**/dir/**` (such a folder at any depth), `*.ext` or `name` (any depth, by file name), or a full path."""
    for pat in patterns:
        if pat.startswith("**/") and pat.endswith("/**"):  # a folder with this name at any depth
            seg = pat[3:-3]
            if rel.startswith(seg + "/") or ("/" + seg + "/") in ("/" + rel):
                return True
        elif pat.endswith("/**"):
            base = pat[:-3]
            if rel == base or rel.startswith(base + "/"):
                return True
        elif "/" not in pat:
            if fnmatch.fnmatch(rel.rsplit("/", 1)[-1], pat):
                return True
        elif fnmatch.fnmatch(rel, pat):
            return True
    return False


def safe_rel(name: str) -> str:
    """An archive entry name as a safe relative path, or raise. No absolute paths, no `..`, no drive letters, no NUL."""
    if not name or "\x00" in name or "\\" in name or name.startswith("/") or re.match(r"^[A-Za-z]:", name):
        raise UpdateError("the download contains an unsafe path: %r" % name)
    parts = name.split("/")
    if any(p in ("", ".", "..") for p in parts):
        raise UpdateError("the download contains an unsafe path: %r" % name)
    return "/".join(parts)


def parse_version(text: str):
    """(major, minor, patch, pre) for sorting; pre-releases sort before the final release."""
    m = re.match(r"^\s*v?(\d+)\.(\d+)\.(\d+)(?:[-.]?([0-9A-Za-z.-]+))?\s*$", text or "")
    if not m:
        return None
    pre = m.group(4)
    return (int(m.group(1)), int(m.group(2)), int(m.group(3)), (0, pre) if pre else (1, ""))


# ---- policy ------------------------------------------------------------------------------------------------------

class Policy:
    def __init__(self, data: dict):
        self.user_zones = list(data.get("user_zones", []))
        self.not_installed = list(data.get("not_installed", []))
        self.rebuild = list(data.get("rebuild_triggers", []))

    @classmethod
    def load(cls, *paths) -> "Policy":
        merged = {"user_zones": [], "not_installed": [], "rebuild_triggers": []}
        for p in paths:
            d = read_json(p, {}) or {}
            for k in merged:
                for v in d.get(k, []):
                    if v not in merged[k]:
                        merged[k].append(v)
        if not merged["rebuild_triggers"]:
            merged["rebuild_triggers"] = ["*.rs", "Cargo.toml", "Cargo.lock"]
        if not merged["user_zones"]:
            merged["user_zones"] = ["local/**", ".nexdra-portable/**", ".nexdra-install/**", ".nexdra/**", "target/**", ".git/**", "**/node_modules/**", "**/__pycache__/**", "*.pyc", "*.local", ".env"]
        return cls(merged)

    def is_user(self, rel: str) -> bool:
        return matches(rel, self.user_zones)

    def is_managed(self, rel: str) -> bool:
        return not self.is_user(rel) and not matches(rel, self.not_installed)


# ---- trees -------------------------------------------------------------------------------------------------------

def walk_tree(root: str, policy: Policy) -> dict:
    """{relative path: [sha256, executable]} for the system files on disk. User zones, links and special files are skipped."""
    out = {}
    for d, dirs, files in os.walk(root):
        rel_d = os.path.relpath(d, root).replace(os.sep, "/")
        rel_d = "" if rel_d == "." else rel_d
        dirs[:] = [x for x in dirs if not policy.is_user((rel_d + "/" + x).lstrip("/") + "/x")]
        for f in files:
            rel = (rel_d + "/" + f).lstrip("/")
            if not policy.is_managed(rel):
                continue
            p = os.path.join(d, f)
            try:
                st = os.lstat(p)
            except OSError:
                continue
            if not stat.S_ISREG(st.st_mode):
                continue
            out[rel] = [sha256_file(p), bool(st.st_mode & 0o111)]
    return out


class Archive:
    """A downloaded repository snapshot (a zip), read safely. `files()` yields (path, bytes-reader info) lazily."""

    def __init__(self, path: str, policy: Policy):
        self.path = path
        self.policy = policy
        try:
            self.z = zipfile.ZipFile(path)
        except (zipfile.BadZipFile, OSError) as e:
            raise UpdateError("the download is not a valid archive (%s)" % e)
        infos = [i for i in self.z.infolist() if not i.is_dir()]
        if len(infos) > MAX_FILES:
            raise UpdateError("the archive has too many files (%d)" % len(infos))
        if sum(i.file_size for i in infos) > MAX_UNPACKED or any(i.file_size > MAX_FILE for i in infos):
            raise UpdateError("the archive is larger than the limits allow")
        names = [i.filename for i in infos]
        # GitHub archives wrap everything in one folder named owner-repo-sha; strip it when every entry has it.
        top = {n.split("/", 1)[0] for n in names}
        self.prefix = (top.pop() + "/") if len(top) == 1 and all("/" in n for n in names) else ""
        self.entries = {}
        seen_lower = {}
        for i in infos:
            rel = safe_rel(i.filename[len(self.prefix):] if self.prefix else i.filename)
            if (i.external_attr >> 16) & 0o170000 == 0o120000:
                continue  # a symbolic link in the archive is never created
            low = rel.lower()
            if low in seen_lower and seen_lower[low] != rel:
                raise UpdateError("the archive has two paths that differ only by letter case: %s and %s" % (seen_lower[low], rel))
            seen_lower[low] = rel
            self.entries[rel] = i

    def tree(self) -> dict:
        out = {}
        for rel, info in self.entries.items():
            if not self.policy.is_managed(rel):
                continue
            out[rel] = [hash_bytes(self.read(rel)), bool((info.external_attr >> 16) & 0o111)]
        return out

    def read(self, rel: str) -> bytes:
        with self.z.open(self.entries[rel]) as f:
            return f.read()

    def close(self) -> None:
        self.z.close()


# ---- the three-way plan ------------------------------------------------------------------------------------------

CHECK_MODE = os.name != "nt"  # the executable bit is part of a file's identity where the system has one


def same_entry(a, b, check_mode: bool = None) -> bool:
    """Two `[sha256, executable]` entries are the same file. A missing file equals only a missing file."""
    if a is None or b is None:
        return a is None and b is None
    mode = CHECK_MODE if check_mode is None else check_mode
    return a[0] == b[0] and (not mode or bool(a[1]) == bool(b[1]))


def make_plan(base: dict, local: dict, remote: dict, check_mode: bool = None) -> dict:
    """Classifies every system file. Pure: no disk access, so the rules are easy to test.

    add / update / delete   changed upstream, untouched here: safe to apply
    conflict                changed upstream AND here
    modified / missing      changed or removed HERE although upstream did not touch it: also blocks an update (see Install.apply)
    same                    you already have the new content"""
    eq = lambda x, y: same_entry(x, y, check_mode)  # noqa: E731
    plan = {"add": [], "update": [], "delete": [], "conflict": [], "modified": [], "missing": [], "same": []}
    for p in sorted(set(base) | set(local) | set(remote)):
        b, l, r = base.get(p), local.get(p), remote.get(p)
        if eq(r, b):
            if not eq(l, b) and b is not None:
                (plan["missing"] if l is None else plan["modified"]).append(p)
            continue
        if eq(l, b):  # untouched locally, changed upstream: safe
            plan["add" if b is None else "delete" if r is None else "update"].append(p)
        elif eq(l, r):
            plan["same"].append(p)  # you already have the new content
        else:
            plan["conflict"].append(p)
    return plan


def blocked_message(plan: dict) -> str:
    """What the person is told when an update is refused because system files were changed here. It names every file kind and every way out."""
    def listing(label, files):
        return ["  %-26s %s" % (label, f) for f in files[:12]] + (["  %-26s ... and %d more" % (label, len(files) - 12)] if len(files) > 12 else [])
    n = len(plan["modified"]) + len(plan["missing"]) + len(plan["conflict"])
    lines = ["UPDATE REFUSED. %d Nexdra system file(s) were changed on this computer, so nothing was updated." % n,
             "Nexdra's own files are not meant to be edited or deleted when you use the update system (see docs/UPDATES.md).", ""]
    lines += listing("edited:", plan["modified"]) + listing("deleted:", plan["missing"]) + listing("edited here AND upstream:", plan["conflict"])
    lines += ["", "Choose one:",
              "  1. Undo your changes, then update:   nexdra update restore --all     (then run update apply again)",
              "  2. Keep your changes the right way:  move them to local/ or into your own fork, then `nexdra update source set you/fork`",
              "  3. Stop updating this install:       nexdra update detach",
              "  4. Discard your changes and update:  nexdra update apply --discard-changes   (a backup is made first; `update rollback` brings them back)"]
    return "\n".join(lines)


def summarize(plan: dict) -> str:
    parts = ["%d to add" % len(plan["add"]), "%d to update" % len(plan["update"]), "%d to delete" % len(plan["delete"])]
    if plan["conflict"]:
        parts.append("%d CONFLICT(S)" % len(plan["conflict"]))
    return ", ".join(parts)


# ---- where updates come from -------------------------------------------------------------------------------------

def _loopback(host: str) -> bool:
    return host in ("localhost", "127.0.0.1", "::1")


class _NoAuthOnRedirect(urllib.request.HTTPRedirectHandler):
    """The token goes to the host the person configured and never follows a redirect to another host."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        new = super().redirect_request(req, fp, code, msg, headers, newurl)
        if new is not None and urllib.parse.urlparse(newurl).netloc != urllib.parse.urlparse(req.full_url).netloc:
            new.headers.pop("Authorization", None)
            new.unredirected_hdrs.pop("Authorization", None)
        return new


# ---- GitHub rate limits: say WHEN it works again, remember it, and send nothing until then ---------------------------------

RATE_FILE = "rate_limit.json"
RATE_MARGIN = 5            # seconds added after the reset, so a clock that runs a little fast does not retry too early
RATE_FALLBACK = {"primary": 3600, "secondary": 90}   # used (and labelled as an estimate) when GitHub gave no usable time
RATE_MAX_WAIT = 2 * 3600   # a reset further away than this is not believed: GitHub's windows are an hour


class RateLimited(UpdateError):
    """GitHub told us to wait. `state` is what is stored on disk: kind, limit, remaining, reset_at, estimated."""

    def __init__(self, state: dict, message: str):
        super().__init__(message)
        self.state = state


def _int_header(headers, name: str):
    try:
        v = headers.get(name) if headers is not None else None
        return int(str(v).strip()) if v is not None and str(v).strip() != "" else None
    except (ValueError, TypeError):
        return None


def _retry_after(headers, at: int):
    """Seconds from the Retry-After header (a number of seconds or an HTTP date); None when absent or unusable."""
    raw = headers.get("Retry-After") if headers is not None else None
    if raw is None:
        return None
    raw = str(raw).strip()
    if raw.isdigit():
        return int(raw)
    try:
        from email.utils import parsedate_to_datetime
        return max(0, int(parsedate_to_datetime(raw).timestamp()) - at)
    except (TypeError, ValueError, OverflowError):
        return None


def classify_http_error(code: int, headers, body: str, at: int = None) -> dict:
    """What a failed GitHub answer means. Returns {"kind": primary|secondary|auth|forbidden|server|other, ...}; for the two rate limits also
    limit, remaining, reset_at (when it may be tried again, margin included) and estimated (True when GitHub gave no usable time).
    Not every 403 or 429 is a rate limit: a 403 without a rate-limit sign is a refusal, a 401 is a bad token."""
    at = now() if at is None else at
    low = (body or "").lower()
    remaining = _int_header(headers, "X-RateLimit-Remaining")
    secondary = "secondary rate limit" in low or "abuse detection" in low or (code == 429 and "rate limit" not in low and remaining != 0)
    primary = remaining == 0 or ("rate limit" in low and not secondary)
    if code in (403, 429) and (secondary or primary or code == 429):
        kind = "secondary" if secondary else "primary"
        out = {"kind": kind, "limit": _int_header(headers, "X-RateLimit-Limit"), "remaining": remaining if remaining is not None else 0}
        wait = _retry_after(headers, at)
        reset = _int_header(headers, "X-RateLimit-Reset")
        estimated = False
        if wait is not None and 0 <= wait <= RATE_MAX_WAIT:
            when = at + wait
        elif kind == "primary" and reset is not None and at - 60 <= reset <= at + RATE_MAX_WAIT:
            when = max(reset, at)
        else:
            when, estimated = at + RATE_FALLBACK[kind], True
        out.update({"reset_at": when + RATE_MARGIN, "estimated": estimated, "recorded_at": at})
        return out
    if code == 401:
        return {"kind": "auth"}
    if code == 403:
        return {"kind": "forbidden"}
    if code >= 500:
        return {"kind": "server"}
    return {"kind": "other"}


def load_rate_state(path: str, at: int = None):
    """The stored rate-limit state while it still applies; an expired, damaged or implausible one is deleted and gives None."""
    at = now() if at is None else at
    st = read_json(path)
    if not isinstance(st, dict):
        if os.path.exists(path):
            _drop(path)
        return None
    try:
        reset = int(st["reset_at"])
    except (KeyError, ValueError, TypeError):
        _drop(path)
        return None
    if reset <= at or reset > at + RATE_MAX_WAIT + 600:
        _drop(path)
        return None
    return st


def _drop(path: str) -> None:
    try:
        os.remove(path)
    except OSError:
        pass


def _span(seconds: int) -> str:
    s = max(0, int(seconds))
    if s < 60:
        return "%d second%s" % (s, "" if s == 1 else "s")
    m = (s + 59) // 60
    if m < 60:
        return "%d minute%s" % (m, "" if m == 1 else "s")
    h, m = divmod(m, 60)
    return "%d hour%s%s" % (h, "" if h == 1 else "s", (" %d minute%s" % (m, "" if m == 1 else "s")) if m else "")


def rate_limit_text(st: dict, at: int = None) -> str:
    """The message for a person: what happened, when it works again (counted from the stored time), and what Nexdra will do."""
    at = now() if at is None else at
    reset = int(st["reset_at"])
    when = time.localtime(reset)
    stamp = time.strftime("%H:%M", when) + ("" if time.strftime("%Y-%m-%d", when) == time.strftime("%Y-%m-%d", time.localtime(at)) else time.strftime(" on %Y-%m-%d", when))
    lim = st.get("limit")
    est = " (an estimate: GitHub gave no reset time)" if st.get("estimated") else ""
    L = ["GitHub API Rate Limit", "",
         "Status: Rate limited (%s limit)" % st.get("kind", "primary"),
         "Limit: %s" % ("%d requests/hour" % lim if isinstance(lim, int) and lim > 0 else "unknown"),
         "Remaining: %s" % (st.get("remaining") if st.get("remaining") is not None else "unknown"), "",
         "Retry available in: %s%s" % (_span(reset - at), est),
         "Reset time: %s (local time)" % stamp, "",
         "Automatic retry: scheduled. No request goes to GitHub before that time; the first check after it goes through by itself (`update retry`).",
         "More requests per hour: put a token in %s." % (st.get("token_env") or "NEXDRA_UPDATE_TOKEN")]
    return "\n".join(L)


class Source:
    """A GitHub repository (or compatible API) to take updates from. Settings: repo `owner/name`, `ref` (branch, tag or commit),
    `channel` (`branch` follows the ref; `release` follows the newest GitHub release), `api_base`, and the NAME of an
    environment variable holding a token for a private repository (the token itself is never stored)."""

    def __init__(self, repo: str, ref: str = "main", channel: str = "branch", api_base: str = "https://api.github.com", token_env: str = ""):
        if not REPO_RE.match(repo or "") or ".." in repo:
            raise UpdateError("the repository must look like owner/name (got %r)" % repo)
        if not REF_RE.match(ref or "") or ".." in ref:
            raise UpdateError("the branch, tag or commit contains characters that are not allowed (got %r)" % ref)
        if channel not in ("branch", "release"):
            raise UpdateError("channel must be 'branch' or 'release'")
        u = urllib.parse.urlparse(api_base)
        if not (u.scheme == "https" or (u.scheme == "http" and _loopback(u.hostname or ""))) or not u.netloc:
            raise UpdateError("the API address must be https (http only for localhost): %r" % api_base)
        if token_env and not re.match(r"^[A-Z_][A-Z0-9_]*$", token_env):
            raise UpdateError("token_env is the NAME of an environment variable, such as NEXDRA_UPDATE_TOKEN")
        self.repo, self.ref, self.channel, self.api_base, self.token_env = repo, ref, channel, api_base.rstrip("/"), token_env
        self.rate_file = None  # where a rate limit is remembered (set by the commands; unset: nothing is stored or gated)

    def _token(self) -> str:
        return os.environ.get(self.token_env or "NEXDRA_UPDATE_TOKEN", "")

    def rate_state(self, at: int = None):
        """The stored rate limit when it applies to this source and this kind of access (with or without a token), else None."""
        if not self.rate_file:
            return None
        st = load_rate_state(self.rate_file, at)
        if st and st.get("api_base") == self.api_base and bool(st.get("authenticated")) == bool(self._token()):
            return st
        return None

    def describe(self) -> dict:
        return {"repo": self.repo, "ref": self.ref, "channel": self.channel, "api_base": self.api_base, "token_env": self.token_env}

    def _request(self, url: str, accept: str, timeout: float = 30.0):
        headers = {"Accept": accept, "User-Agent": "Nexdra-Updater/1", "X-GitHub-Api-Version": "2022-11-28"}
        token = self._token()
        if token:
            headers["Authorization"] = "Bearer " + token
        waiting = self.rate_state()
        if waiting:  # still inside a known wait: no request is made at all
            raise RateLimited(waiting, rate_limit_text(waiting))
        opener = urllib.request.build_opener(_NoAuthOnRedirect())
        try:
            return opener.open(urllib.request.Request(url, headers=headers), timeout=timeout)
        except urllib.error.HTTPError as e:
            body = e.read(300).decode("utf-8", "replace")
            tok = self.token_env or "NEXDRA_UPDATE_TOKEN"
            if e.code == 404:
                raise UpdateError("GitHub does not know %s (ref %s). Check the repository name and branch; a private repository needs a token in the variable %s. %s" % (self.repo, self.ref, tok, body[:120]))
            c = classify_http_error(e.code, e.headers, body)
            if c["kind"] in ("primary", "secondary"):
                c.update({"api_base": self.api_base, "authenticated": bool(token), "token_env": tok})
                if self.rate_file:
                    try:
                        write_json(self.rate_file, c)
                    except OSError:
                        pass  # not remembered across restarts, but this run still reports it
                raise RateLimited(c, rate_limit_text(c))
            if c["kind"] == "auth":
                raise UpdateError("GitHub did not accept the token in %s (401). Check that it is valid and has not expired." % tok)
            if c["kind"] == "forbidden":
                raise UpdateError("GitHub refused the request (403), and it is not a rate limit. A private repository needs a token in %s." % tok)
            if c["kind"] == "server":
                raise UpdateError("GitHub had a problem on its side (%d). Nothing was changed; try again in a few minutes." % e.code)
            raise UpdateError("GitHub answered %d: %s" % (e.code, body[:150]))
        except (urllib.error.URLError, OSError) as e:
            raise UpdateError("cannot reach %s (%s). Check the network; nothing was changed." % (self.api_base, getattr(e, "reason", e)))

    def _json(self, path: str):
        with self._request(self.api_base + path, "application/vnd.github+json") as r:
            try:
                return json.loads(r.read(2_000_000).decode("utf-8"))
            except ValueError:
                raise UpdateError("GitHub's answer was not understood")

    def resolve(self) -> dict:
        """What the source offers now: {sha, ref, tag?}."""
        ref = self.ref
        tag = ""
        if self.channel == "release":
            rel = self._json("/repos/%s/releases/latest" % self.repo)
            tag = str(rel.get("tag_name") or "")
            if not tag:
                raise UpdateError("the repository has no published release; use channel 'branch'")
            ref = tag
        c = self._json("/repos/%s/commits/%s" % (self.repo, urllib.parse.quote(ref, safe="")))
        sha = str(c.get("sha") or "")
        if not SHA_RE.match(sha):
            raise UpdateError("GitHub did not return a commit for %s" % ref)
        return {"sha": sha, "ref": ref, "tag": tag}

    def remote_version(self, sha: str) -> str:
        try:
            with self._request("%s/repos/%s/contents/VERSION?ref=%s" % (self.api_base, self.repo, sha), "application/vnd.github.raw") as r:
                return r.read(200).decode("utf-8", "replace").strip()
        except RateLimited:
            raise
        except UpdateError:
            return ""

    def download(self, sha: str, dest: str) -> None:
        """Downloads the snapshot of exactly this commit to `dest` (checked against the size limit while it streams)."""
        url = "%s/repos/%s/zipball/%s" % (self.api_base, self.repo, sha)
        tmp = dest + ".part"
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        total = 0
        with self._request(url, "application/vnd.github+json", 60.0) as r, open(tmp, "wb") as out:
            while True:
                chunk = r.read(1 << 18)
                if not chunk:
                    break
                total += len(chunk)
                if total > MAX_DOWNLOAD:
                    out.close()
                    os.remove(tmp)
                    raise UpdateError("the download is larger than %d MB; refusing it" % (MAX_DOWNLOAD >> 20))
                out.write(chunk)
        os.replace(tmp, dest)


def load_source(root: str, cfg: str, overrides: dict = None) -> Source:
    """Settings, strongest first: command-line overrides, the person's own `<config>/update.json`, the install's update/source.json."""
    data = dict(read_json(os.path.join(root, "update", "source.json"), {}) or {})
    data.update({k: v for k, v in (read_json(os.path.join(cfg, "update.json"), {}) or {}).items() if k in ("repo", "ref", "channel", "api_base", "token_env")})
    data.update({k: v for k, v in (overrides or {}).items() if v})
    return Source(data.get("repo", ""), data.get("ref", "main"), data.get("channel", "branch"), data.get("api_base", "https://api.github.com"), data.get("token_env", ""))


# ---- signatures (optional, Ed25519 through the OpenSSL 3 command-line tool) ------------------------------------------

SIGNATURE_FILE = "update/signature.json"


def tree_digest(tree: dict) -> str:
    """One SHA-256 over the whole set of system files: every `path<TAB>hash` line, sorted. The signature file itself is left out."""
    lines = ["%s\t%s" % (p, tree[p][0]) for p in sorted(tree) if p != SIGNATURE_FILE]
    return hashlib.sha256(("\n".join(lines) + "\n").encode("utf-8")).hexdigest()


def _openssl() -> str:
    return os.environ.get("NEXDRA_OPENSSL") or "openssl"


def _run_openssl(args: list, input_bytes: bytes = None) -> bytes:
    import subprocess
    try:
        r = subprocess.run([_openssl()] + args, input=input_bytes, capture_output=True, timeout=30)
    except (OSError, subprocess.SubprocessError) as e:
        raise UpdateError("cannot run OpenSSL 3 (%s). Install it (Termux: pkg install openssl-tool) or remove the trusted keys." % e)
    if r.returncode != 0:
        raise UpdateError("OpenSSL failed: %s" % (r.stderr.decode("utf-8", "replace").strip().splitlines() or ["?"])[0][:200])
    return r.stdout


def trusted_keys(root: str, cfg: str) -> list:
    """Public keys whose signatures are accepted: the install's own `update/trusted_keys/*.pem` plus your `<config>/update_keys/*.pem`
    (for a fork you sign yourself)."""
    out = []
    for d in (os.path.join(root, "update", "trusted_keys"), os.path.join(cfg, "update_keys")):
        if os.path.isdir(d):
            out += [os.path.join(d, f) for f in sorted(os.listdir(d)) if f.endswith(".pem")]
    return out


def verify_signature(archive: Archive, remote: dict, keys: list, require: bool) -> dict:
    """Checks the snapshot against the trusted keys. Returns {"status": "valid"|"unsigned"|"not_checked", ...} or raises when the
    signature is wrong, missing while required, or cannot be checked while keys are configured (fail closed)."""
    import base64
    if SIGNATURE_FILE not in archive.entries:
        if keys or require:
            raise UpdateError("this snapshot is NOT signed, but signatures are required here (%s). Nothing was changed." % ("trusted keys are configured" if keys else "require_signature is on"))
        return {"status": "unsigned", "note": "the snapshot carries no signature; it is trusted only as far as GitHub's HTTPS and the commit"}
    if not keys:
        if require:
            raise UpdateError("signatures are required but no trusted key is installed (update/trusted_keys/ or <config>/update_keys/)")
        return {"status": "not_checked", "note": "the snapshot is signed but no trusted key is configured, so the signature was not checked"}
    try:
        sig = json.loads(archive.read(SIGNATURE_FILE).decode("utf-8"))
        want, raw = str(sig["tree_sha256"]), base64.b64decode(sig["signature"])
    except (ValueError, KeyError, TypeError):
        raise UpdateError("the snapshot's signature file is malformed. Nothing was changed.")
    got = tree_digest(remote)
    if got != want:
        raise UpdateError("the snapshot does not match its signature (files were changed after signing). Nothing was changed.")
    tmp = tempfile.mkdtemp(prefix="nx-sig-")
    try:
        df, sf = os.path.join(tmp, "data"), os.path.join(tmp, "sig")
        open(df, "wb").write(want.encode("ascii"))
        open(sf, "wb").write(raw)
        for k in keys:
            try:
                _run_openssl(["pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", k, "-in", df, "-sigfile", sf])
                return {"status": "valid", "key": os.path.basename(k), "tree_sha256": want}
            except UpdateError as e:
                if "cannot run" in str(e):
                    raise
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    raise UpdateError("the snapshot's signature is not from any trusted key. Nothing was changed.")


def cmd_keygen(inst, args) -> dict:
    """Maintainer: creates an Ed25519 key pair (PREFIX-private.pem stays secret; PREFIX-public.pem goes into update/trusted_keys/)."""
    prefix = args.out
    priv, pub = prefix + "-private.pem", prefix + "-public.pem"
    if os.path.exists(priv) or os.path.exists(pub):
        raise UpdateError("%s or %s already exists; refusing to overwrite a key" % (priv, pub))
    _run_openssl(["genpkey", "-algorithm", "ed25519", "-out", priv])
    try:
        os.chmod(priv, 0o600)
    except OSError:
        pass
    _run_openssl(["pkey", "-in", priv, "-pubout", "-out", pub])
    return {"private": priv, "public": pub, "note": "Keep the private key secret and out of the repository. Commit the public key to update/trusted_keys/."}


def cmd_sign(inst, args) -> dict:
    """Maintainer: signs the current system files (run on a clean checkout of the commit you release) into update/signature.json."""
    import base64
    tree = walk_tree(inst.root, inst.policy)
    digest = tree_digest(tree)
    tmp = tempfile.mkdtemp(prefix="nx-sign-")  # a real file: OpenSSL cannot sign Ed25519 from a pipe (it must read the input twice)
    try:
        df = os.path.join(tmp, "d")
        with open(df, "wb") as f:
            f.write(digest.encode("ascii"))
        sig = _run_openssl(["pkeyutl", "-sign", "-rawin", "-inkey", args.key, "-in", df])
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    out = os.path.join(inst.root, *SIGNATURE_FILE.split("/"))
    write_json(out, {"format": 1, "algorithm": "ed25519", "tree_sha256": digest, "signature": base64.b64encode(sig).decode("ascii"), "files": len(tree)})
    return {"signed": SIGNATURE_FILE, "tree_sha256": digest, "files": len(tree), "note": "Commit update/signature.json together with the files it covers; any later change to a system file invalidates it."}


# ---- update mode -------------------------------------------------------------------------------------------------

UPDATER_VERSION = 3
MODE_FILE = "update-mode.json"
MODE_FRESH_SECONDS = 1800  # a marker older than this is stale: its process is gone


class NullUI:
    def phase(self, name: str) -> None:
        pass

    def progress(self, done: int, total: int) -> None:
        pass


class UpdateMode:
    """The harness is in UPDATE MODE from the first step of an update until the last. A marker file tells every other part of Nexdra
    (the host, the terminal interface) not to start new requests; this class also draws the update screen. Leaving the mode (normally,
    on an error, or on Ctrl-C) removes the marker."""

    def __init__(self, inst: "Install", ui_enabled: bool, title: str = "NEXDRA UPDATE MODE"):
        self.inst, self.enabled, self.title = inst, ui_enabled, title
        self.file = os.path.join(inst.dir, MODE_FILE)
        self.phases, self.current, self.started = [], "", time.time()
        self.tty = sys.stdout.isatty()
        self.width = max(30, min(shutil.get_terminal_size((70, 20)).columns - 2, 70))
        self.line_open = False
        self.failed = False
        self.done_n, self.total_n, self.last_write, self.last_note = 0, 0, 0.0, 0.0
        self.screen = None  # the full-screen explanation, when it is showing (the screen then replaces the printed lines)

    def __enter__(self):
        os.makedirs(self.inst.dir, exist_ok=True)
        self._write_marker("starting")
        if self.enabled:
            bar = "=" * self.width
            print("%s\n %s\n %s\n %s\n%s" % (bar, self.title, "Do not close this window or turn the device off.", "Nexdra accepts no new requests until this ends.", bar))
        return self

    def __exit__(self, *exc):
        self._close_line()
        try:
            os.remove(self.file)
        except OSError:
            pass
        if self.failed and self.enabled:
            bar = "=" * self.width
            print("%s\n %s\n %s\n%s" % (bar, "UPDATE MODE ENDED: the update did NOT complete.", "Your files are as they were. Nexdra accepts requests again.", bar))
        return False

    def _close_line(self):
        if self.line_open:
            print()
            self.line_open = False

    # the interface the updater uses
    def phase(self, name: str) -> None:
        self._close_line()
        if self.current and self.enabled and not self.screen:
            print("  [ok] %s" % self.current)
        self.current = name
        self.done_n = self.total_n = 0
        self._write_marker(name)  # also refreshes the marker's age
        if self.screen:
            self.screen.phase, self.screen.done, self.screen.total = name, 0, 0
        elif self.enabled:
            print("  [..] %s" % name)

    def _write_marker(self, phase: str = None) -> None:
        """The marker carries the phase and the progress, so another Nexdra window can show the same bar."""
        write_json(self.file, {"pid": os.getpid(), "started": now(), "phase": phase or self.current, "done": self.done_n, "total": self.total_n, "version": self.inst.version()})
        self.last_write = time.time()

    def touch(self) -> None:
        """Keeps the marker fresh during a long step (a build) without printing anything."""
        if time.time() - self.last_write > 5:
            self._write_marker()

    def note_line(self, text: str) -> None:
        """A status line that is redrawn in place on a terminal and printed rarely otherwise (for a build's output)."""
        if self.screen:
            self.screen.phase = "%s: %s" % (self.current, text)
            return
        if not self.enabled:
            return
        if self.tty:
            sys.stdout.write("\r" + "       " + text[: self.width - 8].ljust(self.width - 8))
            sys.stdout.flush()
            self.line_open = True
        elif time.time() - self.last_note > 20:
            print("       " + text)
            self.last_note = time.time()

    def progress(self, done: int, total: int) -> None:
        self.done_n, self.total_n = done, total
        if self.screen:
            self.screen.done, self.screen.total = done, total
        if time.time() - self.last_write > 0.4 or done >= total:
            self._write_marker()
        if self.screen or not self.enabled or not self.tty:
            return
        n = max(self.width - 22, 10)
        filled = int(n * done / max(total, 1))
        sys.stdout.write("\r       [%s%s] %3d%%  %d/%d " % ("#" * filled, "-" * (n - filled), int(100 * done / max(total, 1)), done, total))
        sys.stdout.flush()
        self.line_open = True

    def note(self, text: str) -> None:
        if self.enabled:
            self._close_line()
            print("  " + text)

    def finish(self, lines: list) -> None:
        self._close_line()
        if self.enabled:
            if self.current:
                print("  [ok] %s" % self.current)
            bar = "=" * self.width
            print("%s\n %s  (%.0fs)\n%s" % (bar, "UPDATE MODE ENDED", time.time() - self.started, bar))
            for l in lines:
                print(l)


def update_mode_active(root: str) -> dict:
    """The marker of a running update, or None. A marker counts only while it is fresh (it is refreshed at every step) and either its
    process is alive or it was written in the last two minutes; otherwise it is the leftover of a crash and is ignored."""
    f = os.path.join(root, STATE_NAME, MODE_FILE)
    m = read_json(f)
    if not m:
        return None
    try:
        age = time.time() - os.path.getmtime(f)
    except OSError:
        return None
    if age > MODE_FRESH_SECONDS or (not _pid_alive(int(m.get("pid", 0) or 0)) and age > 120):
        return None
    return m


# ---- the updater checks itself -----------------------------------------------------------------------------------

def selftest() -> dict:
    """Quick checks of the updater's own logic, including a whole mini update (adopt, apply, verify, rollback) in a temporary folder.
    No network, nothing outside the temporary folder. Used before a new updater is allowed to do an update."""
    import io
    checks = []

    def check(name, fn):
        try:
            ok = bool(fn())
            checks.append({"name": name, "ok": ok})
        except Exception as e:  # noqa: BLE001 - a failing check is a result, not a crash
            checks.append({"name": name, "ok": False, "error": "%s: %s" % (type(e).__name__, e)})

    check("line endings do not change a hash", lambda: hash_bytes(b"a\r\nb") == hash_bytes(b"a\nb"))
    check("unsafe paths are refused", lambda: _raises(lambda: safe_rel("../x")) and _raises(lambda: safe_rel("/x")))
    check("the three-way rules", lambda: make_plan({"a": ["1", False]}, {"a": ["1", False]}, {"a": ["2", False]}, False)["update"] == ["a"])
    check("an edited file blocks", lambda: make_plan({"a": ["1", False]}, {"a": ["9", False]}, {"a": ["1", False]}, False)["modified"] == ["a"])
    check("zones", lambda: Policy.load().is_user("local/x") and Policy.load().is_managed("kernel/a.rs"))
    check("versions", lambda: parse_version("0.2.0") > parse_version("0.1.0"))

    def mini():
        tmp = tempfile.mkdtemp(prefix="nx-selftest-")
        try:
            root = os.path.join(tmp, "i")
            os.makedirs(root)
            for name, data in (("VERSION", "0.1.0\n"), ("a.txt", "one\n")):
                with open(os.path.join(root, name), "w", newline="") as f:
                    f.write(data)
            inst = Install(root, os.path.join(tmp, "cfg"))
            st = inst.state()
            zp = os.path.join(tmp, "u.zip")
            with zipfile.ZipFile(zp, "w") as z:
                z.writestr("p/VERSION", "0.2.0\n")
                z.writestr("p/a.txt", "two\n")
                z.writestr("p/b.txt", "new\n")
                z.writestr("p/updates/0.2.0/OVERVIEW.md", "# 0.2.0\n\nSelf-test release notes: they only need to explain something, which this text does well enough.\n")
            a = Archive(zp, inst.policy)
            try:
                res = inst.apply(a, st, {"sha": "", "ref": "selftest", "repo": ""})
            finally:
                a.close()
            ok = res["applied"] and inst.version() == "0.2.0" and os.path.exists(os.path.join(root, "b.txt"))
            inst.rollback()
            return ok and inst.version() == "0.1.0" and not os.path.exists(os.path.join(root, "b.txt"))
        finally:
            shutil.rmtree(tmp, ignore_errors=True)
    check("a whole mini update and rollback", mini)
    return {"ok": all(c["ok"] for c in checks), "updater_version": UPDATER_VERSION, "checks": checks}


def _raises(fn) -> bool:
    try:
        fn()
    except UpdateError:
        return True
    return False


def run_selftest(root: str):
    """Runs the self-test of the updater that is now in `root` (a separate process: the NEW code, not the one running). (ok, reason)"""
    import subprocess
    script = os.path.join(root, "update", "nexdra_update.py")
    try:
        r = subprocess.run([sys.executable, script, "--root", root, "--json", "selftest"], capture_output=True, text=True, timeout=120)
    except (OSError, subprocess.SubprocessError) as e:
        return False, "cannot run it: %s" % e
    try:
        out = json.loads((r.stdout.strip().splitlines() or ["{}"])[-1])
    except ValueError:
        return False, (r.stderr or r.stdout or "no answer").strip()[:200]
    if r.returncode == 0 and out.get("ok"):
        return True, ""
    failed = [c["name"] for c in out.get("checks", []) if not c.get("ok")]
    return False, "failed: " + ", ".join(failed or ["?"])


# ---- reading old records -----------------------------------------------------------------------------------------

def migrate_state(st: dict) -> dict:
    """Brings a record written by an older updater up to the current format. Each step is small and only adds what the new code needs;
    nothing is removed, so a newer record is never made unreadable for an older updater by accident."""
    fmt = int(st.get("format", 0) or 0)
    if fmt < 1:  # format 0 (before the update system was released): no flags, no scheme
        st.setdefault("detached", False)
        st.setdefault("protected", False)
        st.setdefault("history", [])
        st.setdefault("hash_scheme", HASH_SCHEME)
        st["format"] = 1
    return st


# ---- the explanation every update must carry ---------------------------------------------------------------------

NOTES_DIR = "updates"
MIN_NOTES_CHARS = 80
MAX_NOTES_BYTES = 300 * 1024


def notes_prefix(version: str) -> str:
    return "%s/%s/" % (NOTES_DIR, version)


def _order_notes(names: list, prefix: str) -> list:
    first = prefix + "OVERVIEW.md"
    return [first] + sorted(n for n in names if n != first)


FILES_LIST = "manifests/files.sha256"


def parse_files_list(text: str):
    """The release's distribution list: lines `<64 lowercase hex><two spaces><path>`; the legacy ` *path` of a binary-mode sha256sum is read the
    same way. Returns (entries, problems); a line that is neither is a syntax problem, never a 'missing file'."""
    entries, problems = [], []
    for n, line in enumerate(text.replace(chr(13) + chr(10), chr(10)).split(chr(10)), 1):
        if not line.strip() or line.startswith("#"):
            continue
        h, sep, rest = line.partition(" ")
        if rest.startswith(" "):
            path = rest[1:]
        elif rest.startswith("*"):
            path = rest[1:]
        else:
            problems.append("line %d is not 'hash, two spaces, path'" % n)
            continue
        if len(h) != 64 or any(c not in "0123456789abcdef" for c in h):
            problems.append("line %d: the hash is not 64 lowercase hex digits" % n)
            continue
        try:
            path = safe_rel(path)
        except UpdateError:
            problems.append("line %d: unsafe path %r" % (n, path))
            continue
        entries.append((h, path))
    return entries, problems


def list_problems(text: str, read) -> list:
    """Checks a distribution list against the bytes `read(path)` returns (None = absent). The hashes are those of the list, never recomputed."""
    entries, problems = parse_files_list(text)
    for h, path in entries:
        data = read(path)
        if data is None:
            problems.append("listed but absent: " + path)
        elif hashlib.sha256(data).hexdigest() != h:
            problems.append("does not match its published SHA-256: " + path)
    return problems


def read_notes(archive: "Archive", version: str) -> list:
    """The explanation that comes with an update: every `updates/<version>/*.md` of the snapshot, OVERVIEW.md first, as [(file name, text)].
    An update WITHOUT this folder, or with an empty OVERVIEW.md, is refused: nobody should install changes nobody explained."""
    prefix = notes_prefix(version)
    names = [n for n in archive.entries if n.startswith(prefix) and n.endswith(".md") and "/" not in n[len(prefix):]]
    first = prefix + "OVERVIEW.md"
    problem = ""
    if first not in names:
        problem = "the file %sOVERVIEW.md is missing" % prefix
    else:
        text = archive.read(first).decode("utf-8", "replace")
        if len("".join(text.split())) < MIN_NOTES_CHARS:
            problem = "%sOVERVIEW.md is empty or too short to explain anything" % prefix
    if problem:
        raise UpdateError("UPDATE REFUSED. This update (version %s) comes with no explanation: %s.\n"
                          "Every Nexdra update must explain itself, in front of you, while it installs. Nothing was changed.\n"
                          "If this is your own fork, add updates/%s/OVERVIEW.md to it (see docs/UPDATES.md, 'What every update must contain')." % (version, problem, version))
    out, total = [], 0
    for n in _order_notes(names, prefix):
        data = archive.read(n)
        total += len(data)
        if total > MAX_NOTES_BYTES:
            raise UpdateError("the explanation folder updates/%s/ is larger than %d KB; it must stay readable" % (version, MAX_NOTES_BYTES // 1024))
        out.append((n[len(prefix):], data.decode("utf-8", "replace")))
    return out


def installed_notes(root: str, version: str) -> list:
    """The explanation of the installed version, read from disk (for `nexdra update notes`)."""
    d = os.path.join(root, NOTES_DIR, version)
    if not os.path.isdir(d):
        return []
    names = sorted(f for f in os.listdir(d) if f.endswith(".md"))
    if "OVERVIEW.md" in names:
        names.remove("OVERVIEW.md")
        names.insert(0, "OVERVIEW.md")
    out = []
    for f in names:
        with open(os.path.join(d, f), encoding="utf-8", errors="replace") as fh:
            out.append((f, fh.read()))
    return out


def notes_plain_text(notes: list) -> str:
    return "\n\n".join(("---- %s ----\n%s" % (n, t.strip())) if i else t.strip() for i, (n, t) in enumerate(notes))


# ---- the update screen: the explanation, scrollable, while the update installs --------------------------------------

def wrap_notes(notes: list, width: int) -> list:
    """The notes as screen lines of at most `width` columns: Markdown headings kept as lines starting with '#', blank lines kept,
    long lines wrapped, a rule between files. Pure, so it is tested without a terminal."""
    import textwrap
    out = []
    width = max(20, width)
    for i, (name, text) in enumerate(notes):
        if i:
            out += ["", "-" * min(width, 40) + " " + name, ""]
        for raw in text.replace("\r\n", "\n").split("\n"):
            if not raw.strip():
                out.append("")
                continue
            indent = len(raw) - len(raw.lstrip(" "))
            bullet = raw.lstrip().startswith(("- ", "* ", "+ ")) or (raw.lstrip()[:2].rstrip(".").isdigit() and ". " in raw.lstrip()[:5])
            sub = " " * (indent + (2 if bullet else 0))
            out += textwrap.wrap(raw.rstrip(), width=width, subsequent_indent=sub, initial_indent="", break_long_words=True, replace_whitespace=False) or [""]
    return out


class ScreenState:
    """Everything the update screen shows; the worker thread changes it, the screen thread draws it."""

    def __init__(self, title: str, notes_lines: list):
        self.title, self.lines = title, notes_lines
        self.scroll = 0
        self.phase, self.done, self.total = "starting", 0, 0
        self.status = "running"  # running | done | failed
        self.message = ""


def render_screen(st: ScreenState, cols: int, rows: int) -> list:
    """The whole screen as a list of exactly `rows` strings of at most `cols` columns (plain text; the caller adds colours).
    Top: title. Middle: the explanation, scrollable. Bottom: phase, progress bar and the keys."""
    cols, rows = max(30, cols), max(8, rows)
    body_h = rows - 6
    top = [st.title[:cols], "=" * cols]
    max_scroll = max(0, len(st.lines) - body_h)
    st.scroll = max(0, min(st.scroll, max_scroll))
    window = st.lines[st.scroll: st.scroll + body_h]
    window += [""] * (body_h - len(window))
    if len(st.lines) > body_h:
        pos = "%d-%d of %d" % (st.scroll + 1, min(st.scroll + body_h, len(st.lines)), len(st.lines))
        up = "^" if st.scroll > 0 else " "
        dn = "v" if st.scroll < max_scroll else " "
    else:
        pos, up, dn = "", " ", " "
    window = [(" " + l)[: cols - 2] for l in window]
    if window:
        window[0] = window[0].ljust(cols - 2)[: cols - 2] + up + " "
        window[-1] = window[-1].ljust(cols - 2)[: cols - 2] + dn + " "
    n = max(cols - 38, 10)  # room left for "  1-18 of 60"
    if st.total > 0:
        filled = int(n * min(st.done, st.total) / st.total)
        bar = "[%s%s] %3d%%" % ("#" * filled, "-" * (n - filled), int(100 * min(st.done, st.total) / st.total))
    else:
        bar = "[%s] working" % ("." * n)
    state = {"running": st.phase, "done": "FINISHED. " + (st.message or "The update is installed."), "failed": "STOPPED. " + (st.message or "The update did not complete.")}[st.status]
    if st.status == "running":
        hint = "Scroll: Up/Down PgUp/PgDn Home/End.  Do not close this window."
    else:
        hint = "Enter: continue.   Keep reading: Up/Down PgUp/PgDn Home/End."
    foot = ["-" * cols, (" " + state)[:cols], (" " + bar + ("   " + pos if pos else ""))[:cols], (" " + hint)[:cols]]
    return top + window + foot + [""] * max(0, rows - len(top) - len(window) - len(foot))


def apply_key(st: ScreenState, key: str, body_h: int) -> bool:
    """Changes the scroll position for one key. Returns True when the person pressed Enter on a finished screen."""
    page = max(1, body_h - 1)
    if key == "up":
        st.scroll -= 1
    elif key == "down":
        st.scroll += 1
    elif key == "pgup":
        st.scroll -= page
    elif key == "pgdn":
        st.scroll += page
    elif key == "home":
        st.scroll = 0
    elif key == "end":
        st.scroll = len(st.lines)
    elif key == "enter":
        return st.status != "running"
    st.scroll = max(0, min(st.scroll, max(0, len(st.lines) - body_h)))
    return False


class KeyReader:
    """Non-blocking keys for the update screen: arrows, PageUp/PageDown, Home/End, Enter. Works on Windows (msvcrt) and POSIX (termios)."""

    def __init__(self):
        self.old = None

    def __enter__(self):
        if os.name != "nt":
            import termios
            import tty
            self.fd = sys.stdin.fileno()
            self.old = termios.tcgetattr(self.fd)
            tty.setcbreak(self.fd)
        return self

    def __exit__(self, *a):
        if os.name != "nt" and self.old is not None:
            import termios
            termios.tcsetattr(self.fd, termios.TCSADRAIN, self.old)

    def read(self, timeout: float = 0.12):
        if os.name == "nt":
            import msvcrt
            end = time.time() + timeout
            while time.time() < end:
                if msvcrt.kbhit():
                    c = msvcrt.getwch()
                    if c in ("\x00", "\xe0"):
                        return {"H": "up", "P": "down", "I": "pgup", "Q": "pgdn", "G": "home", "O": "end"}.get(msvcrt.getwch())
                    return "enter" if c in ("\r", "\n") else None
                time.sleep(0.01)
            return None
        import select
        r, _, _ = select.select([sys.stdin], [], [], timeout)
        if not r:
            return None
        c = os.read(self.fd, 1).decode("utf-8", "ignore")
        if c in ("\r", "\n"):
            return "enter"
        if c != "\x1b":
            return None
        seq = ""
        while select.select([sys.stdin], [], [], 0.03)[0] and len(seq) < 4:
            seq += os.read(self.fd, 1).decode("utf-8", "ignore")
            if seq[-1:].isalpha() or seq[-1:] == "~":
                break
        return {"[A": "up", "[B": "down", "[5~": "pgup", "[6~": "pgdn", "[H": "home", "[F": "end", "OA": "up", "OB": "down", "OH": "home", "OF": "end", "[1~": "home", "[4~": "end"}.get(seq)


class NotesScreen:
    """Shows the explanation full-screen, scrollable, while `work` (the update) runs in a worker thread; the screen stays after it
    finishes until the person presses Enter. `keys` and `out` are injectable so the whole flow is tested without a terminal."""

    def __init__(self, title: str, notes: list, keys=None, out=None, size=None):
        self.title, self.notes = title, notes
        self.keys, self.out = keys, out or sys.stdout
        self.size = size or (lambda: shutil.get_terminal_size((80, 24)))
        self.state = None

    def _draw(self, last: list) -> list:
        sz = self.size()
        cols, rows = max(30, sz.columns), max(8, sz.lines)
        if self.state.lines is None or getattr(self, "_w", None) != cols:
            self._w = cols
            self.state.lines = wrap_notes(self.notes, cols - 5)
        lines = render_screen(self.state, cols, rows)
        for i, l in enumerate(lines):
            if i >= len(last) or last[i] != l:
                self.out.write("\x1b[%d;1H%s\x1b[K" % (i + 1, l))
        self.out.flush()
        return lines

    def run(self, work, mode: "UpdateMode"):
        """Runs `work()` and returns its result (or raises its exception) after the person has pressed Enter."""
        import threading
        st = self.state = ScreenState(self.title, None)
        box = {}

        def target():
            try:
                box["result"] = work()
            except BaseException as e:  # noqa: BLE001 - handed to the main thread below
                box["error"] = e

        mode.screen = st
        reader = self.keys if self.keys is not None else KeyReader()
        self.out.write("\x1b[?1049h\x1b[?25l")  # the alternate screen: the terminal's own scrollback is untouched
        t = threading.Thread(target=target, daemon=True)
        t.start()
        last, finished_at = [], None
        try:
            with reader:
                while True:
                    body_h = max(8, self.size().lines) - 6
                    if not t.is_alive() and st.status == "running":
                        st.status = "failed" if "error" in box else "done"
                        st.message = ("%s" % box["error"]).splitlines()[0][:200] if "error" in box else ""
                        finished_at = time.time()
                        if "error" in box:
                            st.scroll = 0
                    last = self._draw(last)
                    key = reader.read(0.12)
                    if key and apply_key(st, key, body_h):
                        break
                    if key is None and finished_at is not None and getattr(reader, "auto_continue", False):
                        break
        finally:
            self.out.write("\x1b[?25h\x1b[?1049l")
            self.out.flush()
            mode.screen = None
        t.join()
        if "error" in box:
            raise box["error"]
        return box["result"]


# ---- an install --------------------------------------------------------------------------------------------------

class Install:
    """The installed folder and the record of what the updater put there (`.nexdra-install/`)."""

    def __init__(self, root: str, cfg: str = None):
        self.root = os.path.abspath(root)
        self.cfg = cfg or config_dir()
        self.dir = os.path.join(self.root, STATE_NAME)
        self.state_file = os.path.join(self.dir, "state.json")
        self.policy = Policy.load(os.path.join(self.root, "update", "ownership.json"))

    # -- paths and state
    def path(self, rel: str) -> str:
        return os.path.join(self.root, *rel.split("/"))

    def safe_install_path(self, rel: str) -> str:
        """Resolve a managed file only if every existing parent is a real directory and the leaf is a regular file."""
        rel = safe_rel(rel)
        parts = rel.split("/")
        current = self.root
        for index, part in enumerate(parts):
            current = os.path.join(current, part)
            if not os.path.lexists(current):
                return os.path.join(self.root, *parts)
            try:
                st = os.lstat(current)
            except OSError as e:
                raise UpdateError("cannot safely inspect managed path %s (%s); update refused" % (rel, e))
            if index < len(parts) - 1:
                if not stat.S_ISDIR(st.st_mode) or stat.S_ISLNK(st.st_mode):
                    raise UpdateError("managed path %s has a symlink or non-directory parent; update refused" % rel)
            elif not stat.S_ISREG(st.st_mode):
                raise UpdateError("managed path %s is not a regular file; update refused" % rel)
        return current

    @staticmethod
    def file_entry(path: str):
        try:
            st = os.lstat(path)
        except FileNotFoundError:
            return None
        if not stat.S_ISREG(st.st_mode):
            raise UpdateError("refusing to read a symlink or special file as an update file: %s" % path)
        return [sha256_file(path), bool(st.st_mode & 0o111)]

    @staticmethod
    def file_matches(path: str, entry) -> bool:
        if not isinstance(entry, list) or len(entry) < 2:
            return False
        actual = Install.file_entry(path)
        return actual is not None and same_entry(actual, entry)

    def version(self) -> str:
        try:
            with open(os.path.join(self.root, "VERSION"), encoding="utf-8") as f:
                return f.read().strip()
        except OSError:
            return ""

    def load_state(self):
        st = read_json(self.state_file)
        if st is not None:
            st = migrate_state(st)
        if st is not None and st.get("hash_scheme", HASH_SCHEME) != HASH_SCHEME:
            raise UpdateError("the update record in %s was made with a different hashing scheme (%s). Delete %s to adopt the install again; nothing else is affected." % (self.dir, st.get("hash_scheme"), self.state_file))
        if st is not None and st.get("seal") and st["seal"] != self.seal_of(st):
            raise UpdateError("the update record %s was edited or damaged (its checksum does not match), so it cannot be trusted. "
                              "Delete it to start again: the files on disk then become the new baseline, and any change made so far is accepted as original." % self.state_file)
        if st is not None and st.get("format") != FORMAT:
            raise UpdateError("the update record in %s was written by a different format; run `update recover` or remove the folder to adopt again" % self.dir)
        return st

    @staticmethod
    def seal_of(st: dict) -> str:
        body = json.dumps({"files": st.get("files", {}), "installed": st.get("installed", {})}, sort_keys=True, separators=(",", ":"))
        return hashlib.sha256(body.encode("utf-8")).hexdigest()

    def save_state(self, st: dict) -> None:
        st["seal"] = self.seal_of(st)  # makes an edited record visible; it is a check against accidents and casual edits, not a lock
        write_json(self.state_file, st)

    def adopt(self, note: str = "first use") -> dict:
        """Records what is on disk now as the base. Done once, the first time an update command runs: the install is trusted to
        be unmodified at that moment. Anything changed before then is not known to be yours and could be overwritten by an
        update (it is always backed up first)."""
        tree = walk_tree(self.root, self.policy)
        st = {"format": FORMAT, "hash_scheme": HASH_SCHEME, "adopted": True, "adopted_note": note, "detached": False, "protected": False,
              "installed": {"version": self.version(), "sha": "", "ref": "", "repo": "", "at": now()},
              "files": tree, "history": []}
        self.save_state(st)
        return st

    def state(self, adopt: bool = True) -> dict:
        st = self.load_state()
        if st is None:
            if not adopt:
                raise UpdateError("this install has no update record yet; run `update status` once to adopt it")
            st = self.adopt()
        return st

    # -- lock and journal
    def lock(self):
        if os.path.lexists(self.dir):
            state_st = os.lstat(self.dir)
            if not stat.S_ISDIR(state_st.st_mode):
                raise UpdateError("updater state path %s is not a real directory; refusing to follow it" % self.dir)
        os.makedirs(self.dir, exist_ok=True)
        state_st = os.lstat(self.dir)
        if not stat.S_ISDIR(state_st.st_mode):
            raise UpdateError("updater state path %s is not a real directory; refusing to follow it" % self.dir)
        lock = os.path.join(self.dir, "lock")
        try:
            fd = os.open(lock, os.O_CREAT | os.O_EXCL | os.O_WRONLY)
        except FileExistsError:
            info = read_json(lock, {}) or {}
            age = now() - int(info.get("at", 0) or 0)
            if age > 3600 or not _pid_alive(int(info.get("pid", 0) or 0)):
                os.remove(lock)  # a crashed update left it behind
                return self.lock()
            raise UpdateError("another update is running (process %s). Wait for it to finish." % info.get("pid"))
        with os.fdopen(fd, "w") as f:
            json.dump({"pid": os.getpid(), "at": now()}, f)
        return lock

    def unlock(self, lock: str) -> None:
        try:
            os.remove(lock)
        except OSError:
            pass

    def pending_journal(self):
        j = read_json(os.path.join(self.dir, "journal.json"))
        return j if j and j.get("status") == "applying" else None

    # -- looking at the disk
    def local_tree(self) -> dict:
        return walk_tree(self.root, self.policy)

    def require_signature(self) -> bool:
        return bool((read_json(os.path.join(self.cfg, "update.json"), {}) or {}).get("require_signature"))

    def is_git_checkout(self) -> bool:
        return self.installation_type() in ("GIT_CHECKOUT", "CONFLICTED_INSTALL")

    def detect_installation(self) -> dict:
        return InstallationDetector.detect(self.root)

    def installation_type(self) -> str:
        return self.detect_installation()["type"]

    def status(self) -> dict:
        st = self.state()
        local = self.local_tree()
        base = st["files"]
        modified = sorted(p for p in base if p in local and not same_entry(local[p], base[p]))
        missing = sorted(p for p in base if p not in local)
        extra = sorted(p for p in local if p not in base)
        return {"installed": st["installed"], "version": self.version(), "detached": st.get("detached", False), "protected": st.get("protected", False),
                "git_checkout": self.is_git_checkout(), "tracked": len(base), "modified": modified, "missing": missing, "extra": extra,
                "pending_recovery": bool(self.pending_journal()), "history": st.get("history", [])[-5:], "root": self.root,
                "last_check": read_json(os.path.join(self.dir, "last_check.json"))}

    # -- fetching
    def fetch(self, source: Source, sha: str, local_zip: str = None) -> str:
        """The archive for `sha`: from `local_zip` (offline update), the cache, or a download."""
        if local_zip:
            if not os.path.isfile(local_zip):
                raise UpdateError("no such file: %s" % local_zip)
            return local_zip
        cache = os.path.join(self.dir, "cache", sha + ".zip")
        if os.path.isfile(cache):
            sidecar = cache + ".sha256"
            expected = ""
            try:
                with open(sidecar, encoding="ascii") as f:
                    expected = f.read().strip()
            except OSError:
                pass  # legacy caches without a digest may be read, but cleanup will preserve them
            if expected and (not re.fullmatch(r"[0-9a-f]{64}", expected) or sha256_file(cache) != expected):
                raise UpdateError("the cached snapshot %s was modified or damaged; it was preserved. Remove it yourself if you want to download it again" % os.path.basename(cache))
            return cache
        source.download(sha, cache)
        try:
            with open(cache + ".sha256", "w", encoding="ascii", newline="\n") as f:
                f.write(sha256_file(cache) + "\n")
        except OSError:
            pass  # lack of a sidecar only means this cache is preserved by garbage collection
        return cache

    def plan_for(self, st: dict, archive: Archive):
        remote = archive.tree()
        if "VERSION" not in remote:
            raise UpdateError("the download has no VERSION file; it is not a Nexdra snapshot. Nothing was changed.")
        policy = Policy.load(os.path.join(self.root, "update", "ownership.json"))
        if "update/ownership.json" in archive.entries:
            with tempfile.NamedTemporaryFile("wb", suffix=".json", delete=False) as t:
                t.write(archive.read("update/ownership.json"))
            try:
                policy = Policy.load(os.path.join(self.root, "update", "ownership.json"), t.name)  # union: new protections apply, none are lost
            finally:
                os.remove(t.name)
        self.policy = policy
        remote = {p: v for p, v in remote.items() if policy.is_managed(p)}
        local = self.local_tree()
        return make_plan(st["files"], local, remote), remote, local

    # -- the update itself
    def prepare(self, archive: Archive, st: dict, on_conflict: str = "abort", allow_downgrade: bool = False, only_prefix: str = None) -> dict:
        """Every check that must pass before anything is written. Returns the plan and what would be applied; raises when the update
        must not go ahead (bad signature, downgrade, or any system file changed here)."""
        plan, remote, local = self.plan_for(st, archive)
        sig = verify_signature(archive, remote, trusted_keys(self.root, self.cfg), self.require_signature())
        new_version = archive.read("VERSION").decode("utf-8", "replace").strip()
        notes = read_notes(archive, new_version)  # an update that does not explain itself is refused
        if FILES_LIST in archive.entries:  # a release whose own list does not match its own files is refused before anything is written
            bad = list_problems(archive.read(FILES_LIST).decode("utf-8", "replace"), lambda p: archive.read(p) if p in archive.entries else None)
            if bad:
                raise UpdateError("UPDATE REFUSED: the release's %s does not match the files in the release (%d problem(s): %s). Nothing was changed. "
                                  "This is a defect of the release, not of your installation." % (FILES_LIST, len(bad), "; ".join(bad[:3])))
        old_v, new_v = parse_version(self.version()), parse_version(new_version)
        if old_v and new_v and new_v < old_v and not allow_downgrade:
            raise UpdateError("the source has version %s, older than the installed %s. Use --allow-downgrade if you really mean it." % (new_version, self.version()))
        if (plan["conflict"] or plan["modified"] or plan["missing"]) and on_conflict == "abort":
            raise UpdateError(blocked_message(plan))
        todo = {"add": list(plan["add"]), "update": list(plan["update"]), "delete": list(plan["delete"])}
        if on_conflict == "overwrite":  # the person chose to discard every local change: each such file takes the new snapshot's content
            todo["update"] += [p for p in plan["conflict"] + plan["modified"] if p in remote]
            todo["delete"] += [p for p in plan["conflict"] if p not in remote]
            todo["add"] += [p for p in plan["missing"] if p in remote]
        if only_prefix:
            todo = {k: [p for p in v if p.startswith(only_prefix)] for k, v in todo.items()}
        for rel in sorted(set(todo["add"] + todo["update"] + todo["delete"])):
            self.safe_install_path(rel)
        return {"plan": plan, "remote": remote, "sig": sig, "new_version": new_version, "todo": todo, "notes": notes}

    def apply(self, archive: Archive, st: dict, meta: dict, on_conflict: str = "abort", dry_run: bool = False, allow_downgrade: bool = False,
              ui=None, only_prefix: str = None) -> dict:
        """Applies the snapshot. `only_prefix` limits it to files under that folder (used to update the updater first); the installed
        version and commit are then left as they were, because the update as a whole is not finished."""
        kind = self.installation_type()
        if kind in ("GIT_CHECKOUT", "CONFLICTED_INSTALL"):
            raise UpdateError("the snapshot engine cannot write to this Git or conflicted installation; use the detected Git engine or resolve the folder conflict first")
        ui = ui or NullUI()
        ui.phase("Checking what changes")
        prep = self.prepare(archive, st, on_conflict, allow_downgrade, only_prefix)
        plan, remote, sig, new_version, todo = prep["plan"], prep["remote"], prep["sig"], prep["new_version"], prep["todo"]
        stage = bool(only_prefix)
        result = {"plan": {k: v for k, v in plan.items()}, "summary": summarize(plan), "from": self.version(), "to": new_version, "applied": False, "dry_run": dry_run,
                  "signature": sig, "kept_local": [], "stage": "updater" if stage else "full",
                  "updater_changes": any(p == UPDATER_CODE for k in ("add", "update", "delete") for p in plan[k])}
        if dry_run:
            return result
        affected = sorted(set(todo["add"] + todo["update"] + todo["delete"]))
        if affected:
            backup_bytes = 0
            for rel in todo["update"] + todo["delete"]:
                path = self.safe_install_path(rel)
                if self.file_entry(path) is not None:
                    backup_bytes += os.lstat(path).st_size
            staged_bytes = sum(archive.entries[rel].file_size for rel in todo["add"] + todo["update"] if rel in archive.entries)
            required_bytes = backup_bytes + staged_bytes + 16 * 1024 * 1024
            try:
                free_bytes = shutil.disk_usage(self.root).free
            except OSError as e:
                raise UpdateError("could not check free space before the snapshot update (%s); no files were changed" % e)
            if free_bytes < required_bytes:
                raise UpdateError("not enough free space for a safe snapshot update (need about %d MiB including backups and reserve; have %d MiB); no files were changed" %
                                  ((required_bytes + (1024 * 1024 - 1)) // (1024 * 1024), free_bytes // (1024 * 1024)))
        tag = (meta.get("sha") or "local")[:7]
        if tag != "local" and not re.fullmatch(r"[0-9a-f]{1,7}", tag):
            tag = "local"
        uid_base = time.strftime("%Y%m%d-%H%M%S", time.gmtime()) + "-" + tag
        uid = uid_base + ("-updater" if stage else "")
        affected = sorted(set(todo["add"] + todo["update"] + todo["delete"]))
        actual_before = {rel: self.file_entry(self.safe_install_path(rel)) for rel in affected}
        target_entries = {rel: remote[rel] for rel in todo["add"] + todo["update"] if rel in remote}
        backups_root = os.path.join(self.dir, "backups")
        if os.path.lexists(backups_root) and not self._cleanup_dir_safe(backups_root):
            raise UpdateError("the updater backup directory is a symlink or unsafe path; no snapshot files were changed")
        os.makedirs(backups_root, exist_ok=True)
        bdir = os.path.join(backups_root, uid)
        collision = 0
        while os.path.lexists(bdir):
            collision += 1
            if collision > 0xffff:
                raise UpdateError("could not allocate a unique snapshot transaction ID; no snapshot files were changed")
            uid = uid_base + ("-%04x" % collision) + ("-updater" if stage else "")
            bdir = os.path.join(backups_root, uid)
        files_dir = os.path.join(bdir, "files")
        os.makedirs(files_dir, exist_ok=True)
        if not self._cleanup_dir_safe(files_dir):
            raise UpdateError("the updater backup path is unsafe; no snapshot files were changed")
        missing_before = [rel for rel in todo["update"] + todo["delete"] if actual_before[rel] is None and rel in st.get("files", {})]
        journal = {"id": uid, "status": "applying", "todo": todo, "actual_before": actual_before,
                   "target": target_entries, "missing_before": missing_before, "started": now()}
        write_json(os.path.join(bdir, "state-before.json"), st)
        write_json(os.path.join(self.dir, "journal.json"), journal)
        added_dirs = set()
        backed_up = []
        total = len(todo["add"]) + len(todo["update"]) + len(todo["delete"])
        try:
            ui.phase("Backing up the files that will change")
            keep = todo["update"] + todo["delete"]
            for i, rel in enumerate(keep, 1):
                src = self.safe_install_path(rel)
                if actual_before[rel] is not None:  # backup FIRST, then change
                    dst = os.path.join(files_dir, *rel.split("/"))
                    os.makedirs(os.path.dirname(dst), exist_ok=True)
                    shutil.copy2(src, dst)
                    if not self.file_matches(dst, actual_before[rel]):
                        raise OSError("backup verification failed for %s; the installed copy was left unchanged" % rel)
                    backed_up.append(rel)
                ui.progress(i, max(len(keep), 1))
            ui.phase("Installing the new files")
            done = 0
            for rel in todo["add"] + todo["update"]:
                self._write_file(rel, archive.read(rel), remote[rel][1], st.get("protected", False))
                done += 1
                ui.progress(done, max(total, 1))
            for rel in todo["delete"]:
                p = self.safe_install_path(rel)
                if actual_before[rel] is not None:
                    self._remove_file(p)
                    added_dirs.add(os.path.dirname(p))
                done += 1
                ui.progress(done, max(total, 1))
        except Exception:
            self._rollback_dir(bdir, st)  # a failure half-way puts everything back
            raise
        for d in sorted(added_dirs, key=len, reverse=True):  # remove folders the delete left empty (never user zones, never the root)
            try:
                while d != self.root and d.startswith(self.root) and not os.listdir(d):
                    os.rmdir(d)
                    d = os.path.dirname(d)
            except OSError:
                pass
        new_files = dict(st["files"])
        for p in todo["add"] + todo["update"]:
            new_files[p] = remote[p]
        for p in todo["delete"]:
            new_files.pop(p, None)
        if not stage:
            for p in plan["same"]:
                new_files[p] = remote[p]
        st_new = dict(st)
        st_new["files"] = new_files
        if not stage:
            st_new["installed"] = {"version": new_version, "sha": meta.get("sha", ""), "ref": meta.get("ref", ""), "repo": meta.get("repo", ""), "at": now()}
        st_new["history"] = (st.get("history", []) + [{"id": uid, "from": result["from"], "to": new_version if not stage else result["from"], "sha": meta.get("sha", ""), "at": now(),
                                                       "changed": total, "stage": result["stage"]}])[-50:]
        backup_meta = {"id": uid, "todo": todo, "backed_up": backed_up, "missing_before": missing_before,
                       "actual_before": actual_before, "target": target_entries,
                       "from": result["from"], "to": new_version, "added": todo["add"], "created_ns": time.time_ns()}
        backup_meta["seal"] = hashlib.sha256(json.dumps(backup_meta, sort_keys=True, separators=(",", ":")).encode("utf-8")).hexdigest()
        write_json(os.path.join(bdir, "meta.json"), backup_meta)
        self.save_state(st_new)
        if not stage:
            ui.phase("Checking that everything is in place")
            problem = self.health_check(new_files, new_version, bool(result["updater_changes"]))
            if problem:
                self._rollback_dir(bdir, st)  # the new version does not hold together: it is undone, not left half-working
                raise UpdateError("the update was UNDONE because the check afterwards failed: %s. Your files are as they were." % problem)
        journal["status"] = "done"
        write_json(os.path.join(self.dir, "journal.json"), journal)
        changed = todo["add"] + todo["update"] + todo["delete"]
        needs_rebuild = any(matches(p, self.policy.rebuild) for p in changed)
        result.update({"applied": True, "backup": uid, "changed": len(changed), "needs_rebuild": needs_rebuild, "needs_restart": True, "changelog": _changelog_top(archive)})
        if not stage:
            write_json(os.path.join(self.dir, "pending.json"), {"id": uid, "version": new_version, "rebuild": needs_rebuild, "restart": True, "at": now()})
        return result

    def health_check(self, expected: dict, version: str, updater_changed: bool) -> str:
        """After an update: every system file is what the record says, VERSION is the new one, the policy files parse, and (if the updater
        itself changed) the new updater passes its own self-test. Returns the problem, or an empty string."""
        local = self.local_tree()
        bad = [p for p in expected if not same_entry(local.get(p), expected[p])]
        if bad:
            return "%d file(s) are not what was written (%s)" % (len(bad), ", ".join(bad[:3]))
        if self.version() != version:
            return "VERSION says %s, expected %s" % (self.version(), version)
        if FILES_LIST in expected and os.path.isfile(self.path(FILES_LIST)):
            def disk(rel):
                try:
                    with open(self.path(rel), "rb") as f:
                        return f.read()
                except OSError:
                    return None
            bad = list_problems(disk(FILES_LIST).decode("utf-8", "replace"), disk)
            if bad:
                return "the installed files do not match the release's %s (%s)" % (FILES_LIST, "; ".join(bad[:3]))
        for rel in ("update/ownership.json", "update/source.json"):
            if os.path.exists(self.path(rel)) and read_json(self.path(rel)) is None:
                return "%s is not valid JSON" % rel
        if updater_changed and os.path.isfile(self.path(UPDATER_CODE)):
            ok, why = run_selftest(self.root)
            if not ok:
                return "the new updater failed its self-test (%s)" % why
        return ""

    def pending(self):
        """Work the last update left for the person (rebuild, restart), or None. `rebuild` clears by itself once the runtime binary is
        newer than the update; the restart reminder is cleared the first time Nexdra starts afterwards (`pending --ack`) or by `update done`."""
        p = read_json(os.path.join(self.dir, "pending.json"))
        if not p:
            return None
        host = os.path.join(self.root, "target", "release", "nexdra-host")
        for cand in (host, host + ".exe"):
            if p.get("rebuild") and os.path.isfile(cand) and os.path.getmtime(cand) > p.get("at", 0):
                p["rebuild"] = False  # the binary is newer than the update: it was rebuilt
        return p

    def _write_file(self, rel: str, data: bytes, executable: bool, protect: bool) -> None:
        p = self.safe_install_path(rel)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        tmp = p + ".nx-new"
        with open(tmp, "wb") as f:
            f.write(data)
        mode = 0o755 if executable else 0o644
        os.chmod(tmp, mode & (~0o222 if protect else 0o777))
        try:
            self._replace_file_atomically(tmp, p)
        finally:
            if os.path.lexists(tmp):
                try:
                    self._remove_file(tmp)
                except OSError:
                    pass

    @staticmethod
    def _replace_file_atomically(source: str, destination: str) -> None:
        """On Windows, clear a read-only target just for replace; restore its mode if replace fails."""
        prior_mode = None
        if IS_WINDOWS and os.path.lexists(destination):
            prior_mode = os.stat(destination).st_mode
            if not prior_mode & stat.S_IWRITE:
                os.chmod(destination, prior_mode | stat.S_IWRITE)
        try:
            os.replace(source, destination)
        except OSError:
            if prior_mode is not None and not prior_mode & stat.S_IWRITE:
                try:
                    os.chmod(destination, prior_mode)
                except OSError as e:
                    raise UpdateError("file replacement failed and the destination's read-only mode could not be restored (%s)" % e)
            raise

    @staticmethod
    def _remove_file(path: str) -> None:
        if IS_WINDOWS and os.path.lexists(path):
            try:
                os.chmod(path, os.stat(path).st_mode | stat.S_IWRITE)
            except OSError:
                pass
        os.remove(path)

    def cleanup_policy(self) -> dict:
        cfg = read_json(os.path.join(self.cfg, "update.json"), {}) or {}
        cleanup = cfg.get("cleanup", {}) if isinstance(cfg, dict) else {}
        keep = cleanup.get("keep_backups", KEEP_BACKUPS) if isinstance(cleanup, dict) else KEEP_BACKUPS
        try:
            keep = int(keep)
        except (ValueError, TypeError):
            raise UpdateError("cleanup.keep_backups in update.json must be an integer from %d to %d" % (MIN_KEEP_BACKUPS, MAX_KEEP_BACKUPS))
        if not MIN_KEEP_BACKUPS <= keep <= MAX_KEEP_BACKUPS:
            raise UpdateError("cleanup.keep_backups in update.json must be from %d to %d" % (MIN_KEEP_BACKUPS, MAX_KEEP_BACKUPS))
        return {"keep_backups": keep, "default_keep_backups": KEEP_BACKUPS, "minimum_keep_backups": MIN_KEEP_BACKUPS,
                "maximum_keep_backups": MAX_KEEP_BACKUPS, "auto_cleanup_after_success": True,
                "managed_paths": [".nexdra-install/backups/", ".nexdra-install/cache/", ".nexdra-install/cleanup-trash/"],
                "never_delete": ["user zones", "unknown files", "modified or unowned system files", ".git objects/refs", "updater-stage rollback backups", "the last retained rollback backup"]}

    @staticmethod
    def _cleanup_tree_size(path: str) -> tuple:
        """Return (bytes, safe, file_count) without following links or special files."""
        size, count = 0, 0
        try:
            root_st = os.lstat(path)
            if not stat.S_ISDIR(root_st.st_mode):
                return 0, False, 0
            for base, dirs, files in os.walk(path, followlinks=False):
                for name in list(dirs):
                    p = os.path.join(base, name)
                    st = os.lstat(p)
                    if not stat.S_ISDIR(st.st_mode):
                        return size, False, count
                for name in files:
                    p = os.path.join(base, name)
                    st = os.lstat(p)
                    if not stat.S_ISREG(st.st_mode):
                        return size, False, count
                    size += st.st_size
                    count += 1
            return size, True, count
        except OSError:
            return size, False, count

    def _cleanup_dir_safe(self, path: str) -> bool:
        """Require every existing component below the updater-state root to be a real directory, never a symlink."""
        state_root, path = os.path.abspath(self.dir), os.path.abspath(path)
        try:
            if os.path.commonpath((state_root, path)) != state_root:
                return False
        except ValueError:
            return False
        current = state_root
        parts = os.path.relpath(path, state_root).split(os.sep)
        for component in [""] + ([] if parts == ["."] else parts):
            if component:
                current = os.path.join(current, component)
            try:
                st = os.lstat(current)
            except FileNotFoundError:
                return True
            except OSError:
                return False
            if not stat.S_ISDIR(st.st_mode):
                return False
            try:
                if os.path.commonpath((os.path.realpath(state_root), os.path.realpath(current))) != os.path.realpath(state_root):
                    return False
            except ValueError:
                return False
        return True

    def _cleanup_remove_tree(self, path: str, expected_parent: str) -> int:
        """Remove an updater-owned tree without following a symlink or crossing its expected parent."""
        if not self._cleanup_dir_safe(expected_parent) or os.path.dirname(os.path.abspath(path)) != os.path.abspath(expected_parent):
            raise OSError("cleanup directory escaped its managed parent")
        size, safe, _ = self._cleanup_tree_size(path)
        if not safe or os.path.islink(path):
            raise OSError("cleanup tree contains a symlink or special file; preserved")
        shutil.rmtree(path)
        return size

    @staticmethod
    def _backup_id_valid(uid: str) -> bool:
        return bool(re.match(r"^\d{8}-\d{6}-(?:[0-9a-f]{1,7}|local)(?:-[0-9a-f]{4})?(?:-updater)?$", uid or ""))

    def _backup_is_prunable(self, path: str, uid: str) -> tuple:
        """Only prune new-format, complete backups whose copied files still match their sealed before-state."""
        before = read_json(os.path.join(path, "state-before.json"))
        meta = read_json(os.path.join(path, "meta.json"))
        if not isinstance(before, dict) or not isinstance(meta, dict) or meta.get("id") != uid:
            return False, "backup metadata is invalid; preserved"
        if not isinstance(before.get("files"), dict) or not isinstance(meta.get("todo"), dict):
            return False, "backup metadata is incomplete; preserved"
        if "backed_up" not in meta or not isinstance(meta.get("backed_up"), list) or not isinstance(meta.get("missing_before"), list):
            return False, "legacy backup has no completeness record; preserved"
        if not before.get("seal") or before.get("seal") != self.seal_of(before):
            return False, "backup before-state checksum is invalid; preserved"
        meta_body = {k: v for k, v in meta.items() if k != "seal"}
        meta_seal = hashlib.sha256(json.dumps(meta_body, sort_keys=True, separators=(",", ":")).encode("utf-8")).hexdigest()
        if not re.fullmatch(r"[0-9a-f]{64}", str(meta.get("seal", ""))) or meta["seal"] != meta_seal:
            return False, "backup metadata checksum is invalid; preserved"
        try:
            expected = set(meta["todo"].get("update", []) + meta["todo"].get("delete", []))
            backed_up = [safe_rel(x) for x in meta["backed_up"]]
            missing_before = [safe_rel(x) for x in meta["missing_before"]]
        except (TypeError, UpdateError):
            return False, "backup path metadata is invalid; preserved"
        if (len(backed_up) != len(set(backed_up)) or len(missing_before) != len(set(missing_before)) or
                set(backed_up) & set(missing_before) or not set(backed_up + missing_before).issubset(expected) or
                set(backed_up + missing_before) != expected.intersection(before["files"])):
            return False, "backup contents do not match the recorded update plan; preserved"
        files_root = os.path.join(path, "files")
        actual = set()
        if os.path.lexists(files_root):
            size, safe, _ = self._cleanup_tree_size(files_root)
            if not safe:
                return False, "backup contains a symlink or special file; preserved"
            for base, _, files in os.walk(files_root, followlinks=False):
                for name in files:
                    actual.add(os.path.relpath(os.path.join(base, name), files_root).replace(os.sep, "/"))
        if actual != set(backed_up):
            return False, "backup is incomplete or has unrecorded files; preserved"
        for rel in backed_up:
            entry = before["files"].get(rel)
            file_path = os.path.join(files_root, *rel.split("/"))
            try:
                st = os.lstat(file_path)
                if not stat.S_ISREG(st.st_mode) or not isinstance(entry, list) or len(entry) < 2:
                    return False, "backup file metadata is invalid; preserved"
                if sha256_file(file_path) != entry[0] or bool(st.st_mode & 0o111) != bool(entry[1]):
                    return False, "a rollback file was modified; preserved"
            except OSError:
                return False, "a rollback file is missing; preserved"
        return True, ""

    def cleanup(self, dry_run: bool = False, verbose: bool = False, keep_backups: int = None, transaction_id: str = "",
                previous_version: str = "", new_version: str = "") -> dict:
        """Prune only updater-owned cache entries and backups beyond retention, after a committed update; never sweep install files."""
        policy = self.cleanup_policy()
        keep = policy["keep_backups"] if keep_backups is None else int(keep_backups)
        if not MIN_KEEP_BACKUPS <= keep <= MAX_KEEP_BACKUPS:
            raise UpdateError("--keep-backups must be from %d to %d" % (MIN_KEEP_BACKUPS, MAX_KEEP_BACKUPS))
        if self.pending_journal():
            raise UpdateError("cleanup is blocked while an update transaction is incomplete; run `update recover` first")

        backups_root = os.path.join(self.dir, "backups")
        cache_root = os.path.join(self.dir, "cache")
        trash_root = os.path.join(self.dir, "cleanup-trash")
        if not self._cleanup_dir_safe(self.dir):
            raise UpdateError("the updater state directory or one of its parents is not a real directory; cleanup refused")
        unsafe_roots = {name: path for name, path in (("backups", backups_root), ("cache", cache_root), ("cleanup-trash", trash_root))
                        if os.path.lexists(path) and not self._cleanup_dir_safe(path)}
        journal_path = os.path.join(self.dir, "cleanup-journal.json")
        report_path = os.path.join(self.dir, "cleanup.json")
        scanned, eligible, excluded, candidates = 0, [], [], []
        total_known_backups = 0

        for name, path in unsafe_roots.items():
            excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": "managed cleanup root is a symlink or escapes updater state; preserved"})

        if "backups" not in unsafe_roots and os.path.isdir(backups_root):
            for uid in sorted(os.listdir(backups_root)):
                path = os.path.join(backups_root, uid)
                scanned += 1
                if not self._backup_id_valid(uid):
                    excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": "unknown backup name; preserved"})
                    continue
                if os.path.islink(path) or not os.path.isdir(path):
                    excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": "not a regular updater backup directory; preserved"})
                    continue
                if not os.path.isfile(os.path.join(path, "state-before.json")) or not os.path.isfile(os.path.join(path, "meta.json")):
                    excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": "backup metadata is incomplete; preserved"})
                    continue
                valid_backup, reason = self._backup_is_prunable(path, uid)
                if not valid_backup:
                    excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": reason})
                    continue
                size, safe, nfiles = self._cleanup_tree_size(path)
                scanned += nfiles
                if not safe:
                    excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": "contains a symlink or special file; preserved"})
                    continue
                if uid.endswith("-updater"):
                    excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": "updater-stage restore point is rollback-critical; preserved"})
                    continue
                try:
                    meta = read_json(os.path.join(path, "meta.json"), {}) or {}
                    created_ns = meta.get("created_ns")
                    if not isinstance(created_ns, int) or created_ns < 0:
                        created_ns = os.stat(path).st_mtime_ns
                except OSError:
                    created_ns = 0
                eligible.append((uid, path, size, created_ns))
            total_known_backups = len(eligible)

        # Use recorded creation time, not lexical ID order. The just-completed transaction is always retained.
        eligible.sort(key=lambda item: (item[3], item[0]))
        retained = eligible[-keep:]
        retained_ids = {item[0] for item in retained}
        current = next((item for item in eligible if transaction_id and item[0] == transaction_id), None)
        if current and current[0] not in retained_ids:
            if retained:
                retained_ids.remove(retained[0][0])
            retained_ids.add(current[0])
        for uid, path, size, _ in eligible:
            if uid in retained_ids:
                continue
            candidates.append({"kind": "backup", "path": path, "relative": os.path.relpath(path, self.dir).replace(os.sep, "/"), "id": uid, "bytes": size})

        cache_meta_candidates = set()
        if "cache" not in unsafe_roots and os.path.isdir(cache_root):
            for name in sorted(os.listdir(cache_root)):
                path = os.path.join(cache_root, name)
                scanned += 1
                valid_zip = bool(SHA_RE.match(name[:-4])) and name.endswith(".zip")
                valid_part = bool(re.match(r"^[0-9a-f]{40}\.zip\.part$", name))
                if name.endswith(".zip.sha256") and SHA_RE.match(name[:-11]):
                    continue  # handled together with its verified archive
                if not (valid_zip or valid_part):
                    excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": "not a recognized updater cache name; preserved"})
                    continue
                try:
                    st = os.lstat(path)
                except OSError:
                    continue
                if not stat.S_ISREG(st.st_mode):
                    excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": "cache entry is not a regular file; preserved"})
                    continue
                if valid_part and now() - int(st.st_mtime) < 3600:
                    excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": "partial download is less than one hour old; preserved"})
                    continue
                if valid_zip:
                    sidecar = path + ".sha256"
                    try:
                        meta_st = os.lstat(sidecar)
                        if not stat.S_ISREG(meta_st.st_mode):
                            raise OSError("integrity record is not a regular file")
                        with open(sidecar, encoding="ascii") as f:
                            digest = f.read().strip()
                    except OSError:
                        excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": "cache has no integrity record; preserved"})
                        continue
                    if not stat.S_ISREG(meta_st.st_mode) or not re.fullmatch(r"[0-9a-f]{64}", digest) or sha256_file(path) != digest:
                        excluded.append({"path": os.path.relpath(path, self.root).replace(os.sep, "/"), "reason": "cache was modified or its integrity record is invalid; preserved"})
                        continue
                    candidates.append({"kind": "cache", "path": path, "relative": os.path.relpath(path, self.dir).replace(os.sep, "/"), "id": name, "bytes": st.st_size})
                    cache_meta_candidates.add(name + ".sha256")
                    candidates.append({"kind": "cache_meta", "path": sidecar, "relative": os.path.relpath(sidecar, self.dir).replace(os.sep, "/"), "id": name + ".sha256", "bytes": meta_st.st_size})
                else:
                    candidates.append({"kind": "cache", "path": path, "relative": os.path.relpath(path, self.dir).replace(os.sep, "/"), "id": name, "bytes": st.st_size})
            for name in sorted(set(os.listdir(cache_root))):
                if name.endswith(".zip.sha256") and SHA_RE.match(name[:-11]) and name not in cache_meta_candidates:
                    excluded.append({"path": os.path.relpath(os.path.join(cache_root, name), self.root).replace(os.sep, "/"), "reason": "orphan or unverified cache integrity record; preserved"})

        # A cleanup interrupted after atomically moving a backup into cleanup-trash must finish deleting only that already-approved item.
        prior = read_json(journal_path, {}) or {}
        active = prior.get("active") if prior.get("status") == "applying" else None
        resumed_deleted = []
        if dry_run and active:
            excluded.append({"path": active.get("relative", "cleanup-journal"), "reason": "an interrupted cleanup item needs recovery; preview did not modify it"})
            active = None
        if active:
            rel = active.get("relative", "")
            if rel.startswith("backups/") and self._backup_id_valid(active.get("id", "")):
                moved = os.path.join(trash_root, active["id"])
                original = os.path.join(backups_root, active["id"])
                if os.path.lexists(moved):
                    try:
                        removed_bytes = self._cleanup_remove_tree(moved, trash_root)
                        resumed_deleted.append({"path": rel, "kind": "backup", "bytes": int(active.get("bytes", removed_bytes)), "resumed": True})
                    except OSError as e:
                        raise UpdateError("could not resume cleanup of old backup %s (%s); it remains isolated in cleanup-trash" % (active["id"], e))
                elif os.path.lexists(original):
                    # The rename did not happen; it remains a valid retained backup, so leave it alone and re-plan below.
                    pass
                else:
                    resumed_deleted.append({"path": rel, "kind": "backup", "bytes": int(active.get("bytes", 0)), "resumed": True})
            elif rel.startswith("cache/") and re.match(r"^([0-9a-f]{40}\.zip|[0-9a-f]{40}\.zip\.part|[0-9a-f]{40}\.zip\.sha256)$", active.get("id", "")):
                if not self._cleanup_dir_safe(cache_root):
                    raise UpdateError("the interrupted cache cleanup root is a symlink or external path; preserved")
                path = os.path.join(cache_root, active["id"])
                item_id = active["id"]
                if item_id.endswith(".zip"):
                    sidecar = path + ".sha256"
                    try:
                        with open(sidecar, encoding="ascii") as f:
                            digest = f.read().strip()
                        safe = os.path.isfile(path) and not os.path.islink(path) and re.fullmatch(r"[0-9a-f]{64}", digest) and sha256_file(path) == digest
                    except OSError:
                        safe = False
                elif item_id.endswith(".zip.sha256"):
                    archive = path[:-7]
                    safe = not os.path.lexists(archive) and os.path.isfile(path) and not os.path.islink(path)
                else:
                    safe = os.path.isfile(path) and not os.path.islink(path) and now() - int(os.path.getmtime(path)) >= 3600
                if os.path.lexists(path) and safe:
                    try:
                        os.remove(path)
                    except OSError as e:
                        raise UpdateError("could not resume cache cleanup (%s): %s" % (active["id"], e))
                elif os.path.lexists(path):
                    raise UpdateError("the interrupted cache cleanup item changed; it was preserved")
                else:
                    archive_absent = not item_id.endswith(".zip.sha256") or not os.path.lexists(path[:-7])
                    if archive_absent:
                        resumed_deleted.append({"path": rel, "kind": "cache", "bytes": int(active.get("bytes", 0)), "resumed": True})

        report = {"at": now(), "transaction_id": transaction_id, "previous_version": previous_version, "new_version": new_version,
                  "scanned": scanned, "deleted": [], "excluded_count": len(excluded), "excluded": excluded if verbose else excluded[:25],
                  "excluded_details_truncated": (not verbose and len(excluded) > 25), "bytes_freed": 0, "failed": [], "status": "SUCCESS",
                  "keep_backups": keep, "valid_backups_before": total_known_backups,
                  "candidates": [{"path": c["relative"], "kind": c["kind"], "bytes": c["bytes"]} for c in candidates], "dry_run": bool(dry_run)}
        report["deleted"].extend(resumed_deleted)
        report["bytes_freed"] += sum(x["bytes"] for x in resumed_deleted)
        report["candidate_count"] = len(candidates)
        report["candidate_bytes"] = sum(c["bytes"] for c in candidates)
        if dry_run:
            report["status"] = "PREVIEW"
            return report

        os.makedirs(self.dir, exist_ok=True)
        if "cleanup-trash" in unsafe_roots:
            raise UpdateError("cleanup-trash is not a safe updater-owned directory; no cleanup was started")
        os.makedirs(trash_root, exist_ok=True)
        if not self._cleanup_dir_safe(trash_root):
            raise UpdateError("cleanup-trash changed into a symlink or external path; no cleanup was started")
        journal = {"status": "applying", "at": now(), "transaction_id": transaction_id, "pending": [c["relative"] for c in candidates], "active": None}
        write_json(journal_path, journal)
        for idx, candidate in enumerate(candidates):
            journal["active"] = {"kind": candidate["kind"], "relative": candidate["relative"], "id": candidate["id"], "bytes": candidate["bytes"]}
            journal["pending"] = [c["relative"] for c in candidates[idx:]]
            write_json(journal_path, journal)
            try:
                if candidate["kind"] == "backup":
                    src, moved = candidate["path"], os.path.join(trash_root, candidate["id"])
                    # Validate again immediately before mutation to defend against path swaps and symlinks.
                    if os.path.islink(src) or not os.path.isdir(src) or not self._backup_id_valid(candidate["id"]):
                        raise OSError("backup path changed or is not safe")
                    valid, reason = self._backup_is_prunable(src, candidate["id"])
                    if not valid:
                        raise OSError(reason)
                    if os.path.lexists(moved):
                        if not self._cleanup_dir_safe(trash_root) or os.path.islink(moved) or not os.path.isdir(moved):
                            raise OSError("cleanup-trash entry is not a safe regular directory")
                        self._cleanup_remove_tree(moved, trash_root)
                    if os.path.lexists(src):
                        if not self._cleanup_dir_safe(backups_root) or not self._cleanup_dir_safe(trash_root):
                            raise OSError("a managed cleanup root changed or became a symlink")
                        os.replace(src, moved)
                        valid, reason = self._backup_is_prunable(moved, candidate["id"])
                        if not valid:
                            os.replace(moved, src)
                            raise OSError(reason)
                        self._cleanup_remove_tree(moved, trash_root)
                else:
                    p = candidate["path"]
                    if os.path.lexists(p):
                        if not self._cleanup_dir_safe(cache_root):
                            raise OSError("the cache root changed or became a symlink")
                        st = os.lstat(p)
                        if not stat.S_ISREG(st.st_mode) or not re.match(r"^([0-9a-f]{40}\.zip|[0-9a-f]{40}\.zip\.part|[0-9a-f]{40}\.zip\.sha256)$", candidate["id"]):
                            raise OSError("cache path changed or is not safe")
                        if candidate["kind"] == "cache" and candidate["id"].endswith(".zip"):
                            with open(p + ".sha256", encoding="ascii") as f:
                                digest = f.read().strip()
                            if not re.fullmatch(r"[0-9a-f]{64}", digest) or sha256_file(p) != digest:
                                raise OSError("cache was modified after cleanup planning")
                        if candidate["kind"] == "cache_meta" and os.path.lexists(p[:-7]):
                            raise OSError("cache archive remains, so its integrity record must be preserved")
                        if candidate["kind"] == "cache" and candidate["id"].endswith(".zip.part") and now() - int(st.st_mtime) < 3600:
                            raise OSError("partial download became active during cleanup planning; preserved")
                        os.remove(p)
                report["deleted"].append({"path": candidate["relative"], "kind": candidate["kind"], "bytes": candidate["bytes"]})
                report["bytes_freed"] += candidate["bytes"]
            except OSError as e:
                report["failed"].append({"path": candidate["relative"], "reason": str(e)})
                report["status"] = "PARTIAL"
                break
        journal["status"] = "done" if not report["failed"] else "partial"
        journal["active"] = None
        journal["finished_at"] = now()
        write_json(journal_path, journal)
        for d in (cache_root, trash_root):
            try:
                os.rmdir(d)
            except OSError:
                pass
        try:
            write_json(report_path, report)
        except OSError as e:
            report["status"] = "PARTIAL"
            report["failed"].append({"path": "cleanup.json", "reason": str(e)})
        return report

    def backups(self) -> list:
        root = os.path.join(self.dir, "backups")
        return sorted(os.listdir(root)) if os.path.isdir(root) else []

    def _rollback_dir(self, bdir: str, st_before: dict) -> dict:
        journal = read_json(os.path.join(self.dir, "journal.json"), {}) or {}
        meta_path = os.path.join(bdir, "meta.json")
        meta = read_json(meta_path)
        if os.path.lexists(meta_path) and not isinstance(meta, dict):
            raise UpdateError("the snapshot backup metadata is invalid; no files were changed")
        backup_id = os.path.basename(os.path.abspath(bdir))
        if isinstance(meta, dict):
            transaction = meta
        elif journal.get("status") == "applying" and journal.get("id") == backup_id:
            transaction = journal  # before meta.json is written, the matching active journal is the recovery record
        else:
            raise UpdateError("the snapshot backup metadata is missing; no files were changed")
        if transaction is meta and any(key in meta for key in ("actual_before", "target", "backed_up", "created_ns")):
            meta_body = {k: v for k, v in meta.items() if k != "seal"}
            expected_seal = hashlib.sha256(json.dumps(meta_body, sort_keys=True, separators=(",", ":")).encode("utf-8")).hexdigest()
            if not re.fullmatch(r"[0-9a-f]{64}", str(meta.get("seal", ""))) or meta["seal"] != expected_seal:
                raise UpdateError("the snapshot backup metadata checksum is invalid; no files were changed")
        todo = transaction.get("todo") or journal.get("todo") or {}
        if not isinstance(st_before, dict) or not isinstance(st_before.get("files"), dict):
            raise UpdateError("the snapshot restore point is invalid; no files were changed")
        if st_before.get("seal") and st_before["seal"] != self.seal_of(st_before):
            raise UpdateError("the snapshot restore point checksum is invalid; no files were changed")
        if not isinstance(todo, dict) or any(not isinstance(todo.get(k, []), list) for k in ("add", "update", "delete")):
            raise UpdateError("the snapshot recovery journal has an invalid file plan; no files were changed")
        actual_before = transaction.get("actual_before", journal.get("actual_before", {}))
        targets = transaction.get("target", journal.get("target", {}))
        if not isinstance(actual_before, dict) or not isinstance(targets, dict):
            raise UpdateError("the snapshot recovery journal has invalid file hashes; no files were changed")
        files_dir = os.path.join(bdir, "files")
        if not self._cleanup_dir_safe(bdir):
            raise UpdateError("the snapshot backup directory is unsafe; no files were changed")
        actions, seen = [], set()
        if os.path.lexists(files_dir) and not self._cleanup_dir_safe(files_dir):
            raise UpdateError("the snapshot backup files directory is unsafe; no files were changed")
        update_paths = set(todo.get("update", []))
        restore_paths = todo.get("update", []) + todo.get("delete", []) + todo.get("add", [])
        for raw in restore_paths:
            try:
                rel = safe_rel(raw)
            except (TypeError, UpdateError):
                raise UpdateError("the snapshot recovery journal contains an unsafe path; no files were changed")
            if rel in seen:
                continue
            seen.add(rel)
            dst = self.safe_install_path(rel)
            current = self.file_entry(dst)
            expected = actual_before.get(rel, st_before["files"].get(rel))
            target = targets.get(rel)
            backup = os.path.join(files_dir, *rel.split("/"))
            parent = files_dir
            backup_present = True
            for part in rel.split("/")[:-1]:
                parent = os.path.join(parent, part)
                if not os.path.lexists(parent):
                    backup_present = False
                    break
                parent_st = os.lstat(parent)
                if not stat.S_ISDIR(parent_st.st_mode) or stat.S_ISLNK(parent_st.st_mode):
                    raise UpdateError("snapshot backup for %s has a symlink or unsafe parent; no files were changed" % rel)
            if backup_present and os.path.lexists(backup):
                backup_st = os.lstat(backup)
                if not stat.S_ISREG(backup_st.st_mode) or expected is None or not self.file_matches(backup, expected):
                    if expected is not None and current is not None and same_entry(current, expected):
                        continue  # the interrupted copy is invalid, but the installed original is still intact
                    raise UpdateError("snapshot backup for %s is incomplete or does not match its recorded pre-update hash; no files were changed" % rel)
                actions.append(("restore", rel, backup, dst, expected))
                continue
            if expected is not None:
                if current is not None and same_entry(current, expected):
                    continue  # interrupted while preparing the backup: the original file was never changed
                raise UpdateError("snapshot backup for %s is missing and the installed file no longer matches its pre-update hash; no files were changed" % rel)
            if current is None:
                continue
            if rel in update_paths or rel in todo.get("add", []):
                if isinstance(target, list) and same_entry(current, target):
                    actions.append(("remove", rel, "", dst, None))
                    continue
                raise UpdateError("the installed file %s differs from both the pre-update and target hashes; it was preserved" % rel)
            # A path that was absent before a delete must not be removed if another file appeared there.
        restored = removed = 0
        for action, rel, backup, dst, expected in actions:
            if action == "restore":
                os.makedirs(os.path.dirname(dst), exist_ok=True)
                fd, temporary = tempfile.mkstemp(prefix=".nx-restore-", dir=os.path.dirname(dst))
                os.close(fd)
                try:
                    shutil.copy2(backup, temporary)
                    if not self.file_matches(temporary, expected):
                        raise UpdateError("snapshot backup for %s changed during restore; no further files were changed" % rel)
                    self._replace_file_atomically(temporary, dst)
                finally:
                    try:
                        self._remove_file(temporary)
                    except OSError:
                        pass
                restored += 1
            else:
                self._remove_file(dst)
                removed += 1
        self.save_state(st_before)
        journal["status"] = "rolled_back"
        write_json(os.path.join(self.dir, "journal.json"), journal)
        return {"restored": restored, "removed": removed}

    def rollback(self, backup_id: str = "") -> dict:
        ids = self.backups()
        if not ids:
            raise UpdateError("there is no backup to roll back to")
        uid = backup_id or ids[-1]
        if uid not in ids:
            raise UpdateError("no backup named %s (have: %s)" % (uid, ", ".join(ids)))
        bdir = os.path.join(self.dir, "backups", uid)
        if not self._cleanup_dir_safe(bdir):
            raise UpdateError("the backup %s is not a safe updater-owned directory; no files were changed" % uid)
        before = read_json(os.path.join(bdir, "state-before.json"))
        if before is None:
            raise UpdateError("the backup %s is incomplete" % uid)
        out = self._rollback_dir(bdir, before)
        out["backup"] = uid
        return out


class GitEngine:
    """Git backend for valid Nexdra working trees. It never uses reset --hard or git clean."""

    def __init__(self, inst: Install):
        self.inst = inst
        self.root = inst.root
        self.git = shutil.which("git")
        self.state_path = os.path.join(inst.dir, GIT_STATE_FILE)
        self.journal_path = os.path.join(inst.dir, GIT_JOURNAL_FILE)

    def run(self, args: list, input_bytes: bytes = None, allow_fail: bool = False, timeout: int = 120, extra_env: dict = None):
        if not self.git:
            raise UpdateError("Git is not installed or not on PATH; this checkout cannot be updated safely")
        env = dict(os.environ, GIT_TERMINAL_PROMPT="0")
        if extra_env:
            env.update(extra_env)
        try:
            r = subprocess.run([self.git, "-C", self.root] + list(args), input=input_bytes, capture_output=True, timeout=timeout, env=env)
        except (OSError, subprocess.SubprocessError) as e:
            if allow_fail:
                return None
            raise UpdateError("Git could not run %s (%s)" % (args[0] if args else "command", e))
        if r.returncode and not allow_fail:
            msg = r.stderr.decode("utf-8", "replace").strip().splitlines()
            raise UpdateError("Git %s failed: %s" % (args[0] if args else "command", (msg[0] if msg else "exit %d" % r.returncode)[:240]))
        return r

    @staticmethod
    def _text(result) -> str:
        return result.stdout.decode("utf-8", "replace").strip()

    def _assert_checkout(self) -> dict:
        detected = self.inst.detect_installation()
        if detected["type"] == "CONFLICTED_INSTALL":
            raise UpdateError("installation is conflicted: %s. No update engine was selected; inspect the folder and use `--root` for the actual Nexdra install." % detected.get("reason", "unknown conflict"))
        if detected["type"] != "GIT_CHECKOUT":
            raise UpdateError("the Git updater requires a valid Nexdra Git checkout (detected %s); no files were changed" % detected["type"])
        return detected

    def _branch(self) -> dict:
        self._assert_checkout()
        head = self._text(self.run(["rev-parse", "--verify", "HEAD"]))
        if not SHA_RE.match(head):
            raise UpdateError("Git did not report a valid HEAD commit")
        branch_r = self.run(["symbolic-ref", "--quiet", "--short", "HEAD"], allow_fail=True)
        branch = self._text(branch_r) if branch_r and branch_r.returncode == 0 else ""
        status = self._text(self.run(["status", "--porcelain=v1", "--untracked-files=all"]))
        changes = [line[3:] if len(line) > 3 else line for line in status.splitlines() if line.strip()]
        upstream_r = self.run(["rev-parse", "--symbolic-full-name", "@{upstream}"], allow_fail=True) if branch else None
        upstream = self._text(upstream_r) if upstream_r and upstream_r.returncode == 0 else ""
        return {"head": head, "branch": branch, "detached": not bool(branch), "dirty": bool(changes), "changes": changes, "upstream": upstream}

    def _remote_config(self, branch: str, upstream: str) -> dict:
        if not branch:
            raise UpdateError("HEAD is detached. Switch to a branch with an upstream before updating")
        if not upstream.startswith("refs/remotes/") or upstream.count("/") < 3:
            raise UpdateError("this branch has no remote-tracking upstream. Set one with `git branch --set-upstream-to` before updating")
        remote_r = self.run(["config", "--get", "branch.%s.remote" % branch], allow_fail=True)
        merge_r = self.run(["config", "--get", "branch.%s.merge" % branch], allow_fail=True)
        remote = self._text(remote_r) if remote_r and remote_r.returncode == 0 else ""
        merge_ref = self._text(merge_r) if merge_r and merge_r.returncode == 0 else ""
        if not remote or remote == "." or not merge_ref.startswith("refs/heads/") or ".." in merge_ref:
            raise UpdateError("the Git branch's upstream configuration is missing or unsafe; check `git branch -vv` and `git remote -v`")
        ref_check = self.run(["check-ref-format", merge_ref], allow_fail=True)
        if not ref_check or ref_check.returncode != 0:
            raise UpdateError("the configured upstream branch name is invalid")
        url_r = self.run(["config", "--get-all", "remote.%s.url" % remote], allow_fail=True)
        urls = [u.strip() for u in self._text(url_r).splitlines()] if url_r and url_r.returncode == 0 else []
        if len(urls) != 1:
            raise UpdateError("the configured Git remote must have exactly one HTTPS URL; no files were changed")
        parsed = urllib.parse.urlparse(urls[0])
        if parsed.scheme != "https" or not parsed.hostname or parsed.username or parsed.password or parsed.query or parsed.fragment:
            raise UpdateError("the configured Git remote must be a credential-free HTTPS URL; no files were changed")
        tracking = upstream
        if tracking.startswith("refs/remotes/%s/" % remote):
            pass
        else:
            raise UpdateError("the branch's upstream does not match its configured remote; inspect the Git branch configuration")
        return {"remote": remote, "merge_ref": merge_ref, "upstream_ref": tracking, "host": parsed.hostname, "repo_path": parsed.path.strip("/").removesuffix(".git")}

    def inspect(self) -> dict:
        b = self._branch()
        out = {"installation_type": "GIT_CHECKOUT", "engine": "git", "branch": b["branch"], "detached": b["detached"], "head": b["head"],
               "version": self.inst.version(), "dirty": b["dirty"], "local_changes": len(b["changes"]), "changed_paths": b["changes"],
               "upstream": b["upstream"], "pending_recovery": bool((read_json(self.journal_path, {}) or {}).get("status") == "applying"),
               "last_transaction": (read_json(self.state_path, {}) or {}).get("transactions", [])[-1:]}
        if b["branch"] and b["upstream"]:
            try:
                r = self._remote_config(b["branch"], b["upstream"])
                out["remote"] = r["remote"]
                out["source_host"] = r["host"]
                out["repo_path"] = r["repo_path"]
            except UpdateError as e:
                out["source_problem"] = str(e)
        else:
            out["source_problem"] = "detached HEAD" if b["detached"] else "no remote-tracking upstream"
        return out

    def _target_policy(self, target: str) -> Policy:
        """Use the union of installed and target ownership zones; a newer policy may add protection, never remove it."""
        r = self.run(["show", target + ":update/ownership.json"], allow_fail=True)
        if not r or r.returncode != 0:
            raise UpdateError("the target commit has no readable update/ownership.json; refusing Git update")
        try:
            data = json.loads(r.stdout.decode("utf-8"))
            if not isinstance(data, dict) or not isinstance(data.get("user_zones"), list):
                raise ValueError("missing user_zones")
        except (ValueError, UnicodeError) as e:
            raise UpdateError("the target ownership policy is invalid (%s); refusing Git update" % e)
        with tempfile.NamedTemporaryFile("wb", suffix=".json", delete=False) as t:
            t.write(r.stdout)
            temp = t.name
        try:
            return Policy.load(os.path.join(self.root, "update", "ownership.json"), temp)
        finally:
            os.remove(temp)

    def _preflight_target(self, b: dict, source: dict) -> dict:
        if self.inst.pending_journal():
            raise UpdateError("a snapshot update transaction is incomplete; run `update recover` first")
        if (read_json(self.journal_path, {}) or {}).get("status") == "applying":
            raise UpdateError("a Git update was interrupted; run `update recover` first")
        if self.inst.require_signature() or trusted_keys(self.root, self.inst.cfg):
            raise UpdateError("this install requires snapshot signatures, which the Git engine does not verify. Nothing was changed; use a signed snapshot install or remove the signature requirement deliberately")
        fetch_refspec = "+%s:%s" % (source["merge_ref"], source["upstream_ref"])
        try:
            self.run(["fetch", "--no-tags", "--quiet", source["remote"], fetch_refspec], timeout=600)
        except UpdateError as e:
            raise UpdateError("could not fetch the configured Git upstream (%s). The working tree was not changed" % str(e)[:180])
        target = self._text(self.run(["rev-parse", "--verify", source["upstream_ref"]]))
        if not SHA_RE.match(target):
            raise UpdateError("the Git upstream did not resolve to a commit")
        counts = self._text(self.run(["rev-list", "--left-right", "--count", b["head"] + "..." + target])).split()
        ahead, behind = (int(counts[0]), int(counts[1])) if len(counts) == 2 else (0, 0)
        if ahead and behind:
            raise UpdateError("the local branch and its upstream have diverged (%d local and %d upstream commit(s)); refusing to rewrite or merge local history" % (ahead, behind))
        if ahead:
            raise UpdateError("the local branch is %d commit(s) ahead of its upstream; publish or preserve those commits before updating" % ahead)
        if behind:
            ancestor = self.run(["merge-base", "--is-ancestor", b["head"], target], allow_fail=True)
            if not ancestor or ancestor.returncode != 0:
                raise UpdateError("the upstream is not a fast-forward from the installed commit; update refused")
        target_version_r = self.run(["show", target + ":VERSION"], allow_fail=True)
        if not target_version_r or target_version_r.returncode != 0:
            raise UpdateError("the Git target has no readable VERSION file")
        target_version = self._text(target_version_r)
        if not parse_version(target_version):
            raise UpdateError("the Git target has an invalid VERSION value")
        notes_r = self.run(["show", "%s:updates/%s/OVERVIEW.md" % (target, target_version)], allow_fail=True)
        if not notes_r or notes_r.returncode != 0:
            raise UpdateError("the Git target has no updates/%s/OVERVIEW.md; refusing an unexplained update" % target_version)
        notes_text = notes_r.stdout.decode("utf-8", "replace")
        if len("".join(notes_text.split())) < MIN_NOTES_CHARS:
            raise UpdateError("updates/%s/OVERVIEW.md is too short to explain the update; refusing to apply" % target_version)
        target_policy = self._target_policy(target)
        paths_r = self.run(["diff", "--name-only", "-z", "--no-renames", b["head"], target, "--"])
        changed_raw = [p for p in paths_r.stdout.split(b"\0") if p]
        changed = [os.fsdecode(p) for p in changed_raw]
        protected = [p for p in changed if target_policy.is_user(p)]
        if protected:
            raise UpdateError("the Git update changes %d path(s) in protected user-owned zones (%s); refusing to overwrite local/user data" % (len(protected), ", ".join(protected[:6])))
        if changed_raw:
            changed_set = set(changed_raw)
            unsafe = []
            tree = self.run(["ls-tree", "-r", "-z", target]).stdout
            for entry in tree.split(b"\0"):
                if not entry or b"\t" not in entry:
                    continue
                header, path = entry.split(b"\t", 1)
                mode = header.split(b" ", 1)[0]
                if path in changed_set and mode in (b"120000", b"160000"):
                    unsafe.append(os.fsdecode(path))
            if unsafe:
                raise UpdateError("the Git target changes %d path(s) to symbolic links or submodules (%s); refusing unsafe filesystem entries" %
                                  (len(unsafe), ", ".join(unsafe[:6])))
        return {"target": target, "target_version": target_version, "notes": [("OVERVIEW.md", notes_text)], "ahead": ahead, "behind": behind, "changed_paths": changed,
                "policy": target_policy, "remote": source["remote"], "upstream": source["upstream_ref"], "merge_ref": source["merge_ref"]}

    def check(self) -> dict:
        b = self._branch()
        source = self._remote_config(b["branch"], b["upstream"])
        target = self._preflight_target(b, source)
        rv, iv = parse_version(target["target_version"]), parse_version(self.inst.version())
        available = bool(target["behind"])
        return {"available": available, "newer_version": bool(rv and iv and rv > iv), "installed_version": self.inst.version(), "remote_version": target["target_version"],
                "installed_sha": b["head"], "remote_sha": target["target"], "ahead": target["ahead"], "behind": target["behind"],
                "local_changes": len(b["changes"]), "blocked": bool(b["changes"]), "dirty": bool(b["changes"]), "branch": b["branch"],
                "remote": source["remote"], "upstream": source["upstream_ref"], "source_host": source["host"], "changed_paths": target["changed_paths"],
                "repo_path": source["repo_path"],
                "notes": target["notes"], "installation_type": "GIT_CHECKOUT", "engine": "git", "checked_at": now()}

    def diff(self) -> dict:
        d = self.check()
        plan = {"add": [], "update": [], "delete": [], "conflict": [], "modified": [], "missing": [], "same": []}
        if d["available"]:
            r = self.run(["diff", "--name-status", "--no-renames", d["installed_sha"], d["remote_sha"], "--"])
            for line in self._text(r).splitlines():
                cols = line.split("\t", 1)
                if len(cols) != 2:
                    continue
                status, path = cols
                (plan["add"] if status.startswith("A") else plan["delete"] if status.startswith("D") else plan["update"]).append(path)
        plan["local_changes"] = self._branch()["changes"]
        return {"from": d["installed_version"], "to": d["remote_version"], "from_sha": d["installed_sha"], "to_sha": d["remote_sha"],
                "plan": plan, "summary": "%d commit(s), %d path(s)" % (d["behind"], len(d["changed_paths"])), "installation_type": "GIT_CHECKOUT",
                "engine": "git", "signature": {"status": "not_checked", "note": "Git commits are fetched over HTTPS; Git commit signatures are not currently verified"},
                "notes": d["notes"], "notes_error": ""}

    def _state(self) -> dict:
        state = read_json(self.state_path)
        if state is None and not os.path.exists(self.state_path):
            state = {"format": 1, "transactions": []}
        if not isinstance(state, dict) or state.get("format") != 1 or not isinstance(state.get("transactions", []), list):
            raise UpdateError("the Git update record is invalid; inspect %s and preserve a copy before recovery" % self.state_path)
        state.setdefault("transactions", [])
        return state

    def _write_transaction(self, tx: dict) -> None:
        state = self._state()
        txs = [x for x in state["transactions"] if x.get("id") != tx.get("id")]
        txs.append(tx)
        state.update({"format": 1, "transactions": txs[-50:]})
        write_json(self.state_path, state)

    def _hooks_disabled_env(self):
        path = tempfile.mkdtemp(prefix="nx-git-hooks-")
        return path, {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "core.hooksPath", "GIT_CONFIG_VALUE_0": path}

    def _verify_target(self, target: str, expected_version: str) -> str:
        b = self._branch()
        if b["head"] != target:
            return "HEAD is %s, expected %s" % (b["head"], target)
        if b["dirty"]:
            return "the working tree is not clean after the fast-forward (%s)" % ", ".join(b["changes"][:5])
        if self.inst.version() != expected_version:
            return "VERSION says %s, expected %s" % (self.inst.version(), expected_version)
        if not read_json(os.path.join(self.root, "update", "ownership.json")):
            return "update/ownership.json is missing or invalid"
        manifest_path = os.path.join(self.root, FILES_LIST)
        if os.path.isfile(manifest_path):
            try:
                with open(manifest_path, "rb") as f:
                    bad = list_problems(f.read().decode("utf-8", "replace"), lambda rel: open(self.inst.path(rel), "rb").read() if os.path.isfile(self.inst.path(rel)) else None)
            except OSError as e:
                return "could not verify %s (%s)" % (FILES_LIST, e)
            if bad:
                return "the target distribution manifest check failed (%s)" % "; ".join(bad[:3])
        if os.path.isfile(self.inst.path(UPDATER_CODE)):
            ok, why = run_selftest(self.root)
            if not ok:
                return "the updated updater failed its self-test (%s)" % why
        return ""

    def apply(self, args, ui=None) -> dict:
        lock = self.inst.lock()
        try:
            return self._apply_locked(args, ui)
        finally:
            self.inst.unlock(lock)

    def _apply_locked(self, args, ui=None) -> dict:
        ui = ui or NullUI()
        ui.phase("Checking Git source and local files")
        if getattr(args, "from_zip", None):
            raise UpdateError("--from-zip uses the snapshot engine and is not allowed inside a Git checkout; use `update apply` to keep one engine per install")
        if getattr(args, "discard_changes", False) or getattr(args, "on_conflict", "abort") != "abort":
            raise UpdateError("Git updates never discard or merge local changes automatically; commit/stash your work yourself and retry")
        b = self._branch()
        if b["dirty"]:
            raise UpdateError("Git update blocked: the working tree or index contains local changes (%s). Commit or preserve them yourself; Nexdra will not stash, overwrite, or clean them" % ", ".join(b["changes"][:8]))
        source = self._remote_config(b["branch"], b["upstream"])
        plan = self._preflight_target(b, source)
        result = {"engine": "git", "installation_type": "GIT_CHECKOUT", "from": self.inst.version(), "to": plan["target_version"],
                  "from_sha": b["head"], "to_sha": plan["target"], "changed": len(plan["changed_paths"]), "changed_paths": plan["changed_paths"],
                  "dry_run": bool(getattr(args, "dry_run", False)), "applied": False, "backup": "", "health": "not_run"}
        if args.dry_run:
            result["available"] = bool(plan["behind"])
            return result
        if not plan["behind"]:
            result.update({"available": False, "health": "verified", "note": "already up to date"})
            return result
        disk = shutil.disk_usage(self.root)
        if disk.free < 16 * 1024 * 1024:
            raise UpdateError("less than 16 MiB of free space is available; refusing to start a Git update")
        uid = time.strftime("%Y%m%d-%H%M%S", time.gmtime()) + "-" + plan["target"][:7]
        backup_ref = "refs/nexdra/update-backups/" + uid
        started = now()
        tx = {"id": uid, "status": "applying", "engine": "git", "branch": b["branch"], "branch_ref": "refs/heads/" + b["branch"], "before": b["head"],
              "target": plan["target"], "before_version": self.inst.version(), "target_version": plan["target_version"], "backup_ref": backup_ref,
              "started": started, "at": started, "from": self.inst.version(), "to": plan["target_version"],
              "changed_paths": plan["changed_paths"], "changed": len(plan["changed_paths"])}
        hooks_dir = None
        try:
            # Recheck under lock; never apply a plan against a changed branch or dirty worktree.
            current = self._branch()
            if current["head"] != b["head"] or current["dirty"]:
                raise UpdateError("the Git checkout changed after preflight; no update was applied")
            ui.phase("Creating a Git restore point")
            self.run(["update-ref", backup_ref, b["head"]])
            write_json(self.journal_path, tx)
            hooks_dir, hooks_env = self._hooks_disabled_env()
            ui.phase("Applying a fast-forward update")
            self.run(["merge", "--ff-only", "--no-overwrite-ignore", "--no-edit", plan["target"]], timeout=1200, extra_env=hooks_env)
            ui.phase("Verifying the updated files and updater")
            problem = self._verify_target(plan["target"], plan["target_version"])
            if problem:
                restore = self.run(["reset", "--merge", b["head"]], allow_fail=True, timeout=300)
                tx.update({"status": "rolled_back" if restore and restore.returncode == 0 else "recovery_required", "error": problem, "finished": now()})
                write_json(self.journal_path, tx)
                self._write_transaction(tx)
                raise UpdateError("the Git update failed post-update verification (%s). %s" % (problem, "The previous commit was restored." if restore and restore.returncode == 0 else "Run `update recover`; local work has been preserved."))
            tx.update({"status": "done", "finished": now(), "changed_paths": plan["changed_paths"]})
            write_json(self.journal_path, tx)
            self._write_transaction(tx)
            result.update({"applied": True, "available": True, "health": "verified", "backup": uid, "needs_restart": True,
                           "needs_rebuild": any(plan["policy"].is_managed(p) and matches(p, plan["policy"].rebuild) for p in plan["changed_paths"]),
                           "signature": {"status": "not_checked"}, "notes": plan["notes"]})
            write_json(os.path.join(self.inst.dir, "pending.json"), {"id": uid, "version": plan["target_version"], "rebuild": result["needs_rebuild"], "restart": True, "at": now()})
            changelog = os.path.join(self.root, "CHANGELOG.md")
            if os.path.isfile(changelog):
                with open(changelog, encoding="utf-8", errors="replace") as f:
                    result["changelog"] = _changelog_text_top(f.read())
            return result
        except UpdateError as e:
            if tx.get("status") == "applying":
                tx.update({"status": "recovery_required", "error": str(e)[:240], "finished": now()})
                try:
                    write_json(self.journal_path, tx)
                except OSError:
                    pass
                raise UpdateError("%s. The Git transaction journal is preserved; run `update recover` before retrying" % e)
            raise
        except Exception as e:
            # A merge may have been interrupted before its ref update; `reset --merge` is safe and refuses conflicting local edits.
            tx.update({"status": "recovery_required", "error": str(e)[:240], "finished": now()})
            try:
                write_json(self.journal_path, tx)
            except OSError:
                pass
            raise UpdateError("Git update stopped (%s). No hard reset or clean was used; inspect `git status`, then run `update recover`" % e)
        finally:
            if hooks_dir:
                shutil.rmtree(hooks_dir, ignore_errors=True)

    def rollback(self, backup_id: str = "") -> dict:
        lock = self.inst.lock()
        try:
            journal_state = read_json(self.journal_path, {}) or {}
            if journal_state.get("status") in ("applying", "recovery_required"):
                raise UpdateError("a Git transaction is incomplete; run `update recover` before rollback")
            if self.inst.pending_journal():
                raise UpdateError("a snapshot transaction is incomplete; run `update recover` before rollback")
            txs = self._state()["transactions"]
            candidates = [t for t in txs if t.get("status") == "done" and not t.get("rolled_back")]
            if backup_id:
                candidates = [t for t in candidates if t.get("id") == backup_id]
            if not candidates:
                raise UpdateError("there is no completed Git update available to roll back")
            tx = candidates[-1]
            b = self._branch()
            if b["dirty"]:
                raise UpdateError("Git rollback blocked because the checkout has local changes (%s); preserve them before retrying" % ", ".join(b["changes"][:8]))
            if b["head"] != tx.get("target"):
                raise UpdateError("Git rollback is available only while HEAD is still the exact update commit (%s); current HEAD is %s" % (tx.get("target", "?"), b["head"]))
            branch_ref = tx.get("branch_ref", "")
            if not branch_ref.startswith("refs/heads/") or self._text(self.run(["symbolic-ref", "--quiet", "HEAD"])) != branch_ref:
                raise UpdateError("the current branch differs from the branch that was updated; refusing rollback")
            expected_tree = self._text(self.run(["rev-parse", tx["before"] + "^{tree}"]))
            journal = {"operation": "rollback", "status": "applying", "id": tx["id"], "branch_ref": branch_ref,
                       "before": tx["target"], "target": tx["before"], "target_version": tx.get("before_version", ""),
                       "expected_tree": expected_tree, "started": now()}
            write_json(self.journal_path, journal)
            try:
                # No local edits exist, and the intent is durable before Git changes the index or worktree.
                self.run(["reset", "--merge", tx["before"]], timeout=600)
                final = self._branch()
                if final["head"] != tx["before"] or final["dirty"] or not self._verify_tree_only(expected_tree):
                    raise UpdateError("Git did not restore the exact previous tree")
            except Exception as e:
                journal.update({"status": "recovery_required", "error": str(e)[:240], "finished": now()})
                write_json(self.journal_path, journal)
                raise UpdateError("Git rollback stopped (%s); its intent is journaled. Run `update recover` before retrying" % e)
            new_tx = dict(tx)
            new_tx.update({"rolled_back": True, "rollback_to": tx["before"], "rollback_at": now()})
            self._write_transaction(new_tx)
            journal.update({"status": "rolled_back", "finished": now()})
            write_json(self.journal_path, journal)
            return {"engine": "git", "backup": tx["id"], "previous_commit": tx["target"], "restored_tree": tx["before"],
                    "rollback_commit": "", "restored_commit": tx["before"], "restored": len(tx.get("changed_paths", [])), "removed": 0, "health": "verified"}
        finally:
            self.inst.unlock(lock)

    def recover(self) -> dict:
        lock = self.inst.lock()
        try:
            return self._recover_locked()
        finally:
            self.inst.unlock(lock)

    def _recover_locked(self) -> dict:
        tx = read_json(self.journal_path, {}) or {}
        if tx.get("operation") == "rollback" and tx.get("status") in ("applying", "recovery_required"):
            if not all(SHA_RE.match(str(tx.get(k, ""))) for k in ("before", "target", "expected_tree")):
                raise UpdateError("the Git rollback recovery journal is incomplete; preserve it and inspect `git status` manually")
            branch_ref = tx.get("branch_ref", "")
            if not branch_ref.startswith("refs/heads/") or self._text(self.run(["symbolic-ref", "--quiet", "HEAD"])) != branch_ref:
                raise UpdateError("the Git branch changed since rollback began; preserve files and inspect the journal manually")
            current = self._branch()
            if current["head"] == tx["target"] and not current["dirty"] and self._verify_tree_only(tx["expected_tree"]):
                state = self._state()
                orig = next((x for x in state["transactions"] if x.get("id") == tx["id"]), None)
                if not orig:
                    raise UpdateError("the Git rollback journal references a missing update transaction")
                orig.update({"rolled_back": True, "rollback_to": tx["target"], "rollback_at": now()})
                self._write_transaction(orig)
                tx.update({"status": "rolled_back", "finished": now(), "recovered_as": "completed"})
                write_json(self.journal_path, tx)
                return {"engine": "git", "recovered": True, "completed": True, "note": "the interrupted Git rollback had restored and verified the previous tree; its transaction record is now complete"}
            if current["head"] == tx["before"]:
                if current["dirty"]:
                    # Restore the pre-rollback commit; --merge refuses to overwrite conflicting edits made after interruption.
                    reset = self.run(["reset", "--merge", tx["before"]], allow_fail=True, timeout=600)
                    if not reset or reset.returncode != 0:
                        raise UpdateError("Git could not safely undo the interrupted rollback (%s); local work is preserved" % ", ".join(current["changes"][:8]))
                tx.update({"status": "rolled_back", "finished": now(), "recovered_as": "aborted"})
                write_json(self.journal_path, tx)
                return {"engine": "git", "recovered": True, "completed": False, "note": "the interrupted rollback was safely aborted; the update remains installed and available to roll back again"}
            raise UpdateError("Git is neither at the pre-rollback commit nor at the restored commit; no files were changed, inspect `git status` manually")
        if tx.get("status") != "applying" and tx.get("status") != "recovery_required":
            return {"engine": "git", "recovered": False, "note": "nothing to restore: no interrupted Git update"}
        if not SHA_RE.match(str(tx.get("before", ""))) or not SHA_RE.match(str(tx.get("target", ""))):
            raise UpdateError("the Git recovery journal is incomplete; preserve .nexdra-install/git-journal.json and inspect `git status` manually")
        b = self._branch()
        if b["dirty"]:
            # Git's --merge reset restores transaction files but aborts rather than overwriting conflicting local edits.
            r = self.run(["reset", "--merge", tx["before"]], allow_fail=True, timeout=300)
            if not r or r.returncode != 0:
                raise UpdateError("Git recovery found local changes it could not safely restore (%s). No hard reset or clean was used; preserve the files and resolve `git status` manually" % ", ".join(b["changes"][:8]))
        now_b = self._branch()
        if now_b["head"] != tx["before"]:
            if now_b["head"] == tx["target"] and not now_b["dirty"]:
                problem = self._verify_target(tx["target"], tx.get("target_version", ""))
                if not problem:
                    tx.update({"status": "done", "finished": now(), "recovered_as": "completed"})
                    write_json(self.journal_path, tx)
                    self._write_transaction(tx)
                    return {"engine": "git", "recovered": True, "completed": True, "note": "the Git fast-forward had completed and passed health checks; its journal is now complete"}
            r = self.run(["reset", "--merge", tx["before"]], allow_fail=True, timeout=300)
            if not r or r.returncode != 0:
                raise UpdateError("Git could not safely return to the previous commit; local work is preserved. Inspect `git status` and the recovery journal")
        final = self._branch()
        if final["head"] != tx["before"] or final["dirty"]:
            raise UpdateError("Git recovery did not restore the exact pre-update commit; inspect `git status` manually")
        tx.update({"status": "rolled_back", "finished": now(), "recovered_as": "rolled_back"})
        write_json(self.journal_path, tx)
        self._write_transaction(tx)
        return {"engine": "git", "recovered": True, "restored": len(tx.get("changed_paths", [])), "removed": 0,
                "note": "the interrupted Git update was safely returned to its previous commit"}

    def _verify_tree_only(self, expected_tree: str) -> bool:
        b = self._branch()
        actual = self._text(self.run(["rev-parse", "HEAD^{tree}"]))
        return not b["dirty"] and actual == expected_tree


def _pid_alive(pid: int) -> bool:
    if pid <= 0:
        return False
    try:
        os.kill(pid, 0)
        return True
    except PermissionError:
        return True
    except OSError:
        return False


def _changelog_top(archive: Archive) -> str:
    """The newest section of the new CHANGELOG, so the person sees what changed without leaving the terminal."""
    if "CHANGELOG.md" not in archive.entries:
        return ""
    return _changelog_text_top(archive.read("CHANGELOG.md").decode("utf-8", "replace"))


def _changelog_text_top(text: str) -> str:
    parts = re.split(r"^## ", text, flags=re.M)
    return ("## " + parts[1]).strip()[:2500] if len(parts) > 1 else ""


# ---- commands ----------------------------------------------------------------------------------------------------

def _overrides(args) -> dict:
    return {"repo": getattr(args, "repo", None), "ref": getattr(args, "ref", None), "channel": getattr(args, "channel", None)}


def _source(inst: Install, args) -> Source:
    src = load_source(inst.root, inst.cfg, _overrides(args))
    src.rate_file = os.path.join(inst.dir, RATE_FILE)
    return src


def _require_install_kind(inst: Install, allowed: tuple) -> str:
    detected = inst.detect_installation()
    kind = detected["type"]
    if kind not in allowed:
        reason = detected.get("reason", "")
        if kind == "UNKNOWN":
            raise UpdateError("this folder is not clearly a Nexdra installation (%s); no update engine was selected" % reason)
        if kind == "CONFLICTED_INSTALL":
            raise UpdateError("installation is conflicted (%s); no update engine was selected. Inspect the folder and pass the correct `--root`" % reason)
        raise UpdateError("this command is not supported by the %s update engine" % kind)
    return kind


def _refuse_if_blocked(inst: Install, st: dict, allow_git: bool = False) -> None:
    if inst.pending_journal():
        raise UpdateError("an earlier update stopped half-way. Run `update recover` first (it restores the files it had changed).")
    if st.get("detached"):
        raise UpdateError("updates are switched off for this install because you chose to keep your own changes (`update detach`).\n"
                          "To update again: `update source set <your fork>` if your changes live in a fork, then `update attach`.")
    kind = inst.installation_type()
    if kind in ("GIT_CHECKOUT", "CONFLICTED_INSTALL"):
        raise UpdateError("the snapshot engine cannot update this Git or conflicted installation; the update router must select the safe Git engine or stop on the conflict")
    if kind == "UNKNOWN":
        raise UpdateError("this folder is not clearly a Nexdra installation; no update engine was selected (%s)" % inst.detect_installation().get("reason", "missing project markers"))


def cmd_status(inst: Install, args) -> dict:
    detected = inst.detect_installation()
    if detected["type"] == "UNKNOWN" or detected["type"] == "CONFLICTED_INSTALL":
        return {"installation_type": detected["type"], "reason": detected.get("reason", ""), "version": inst.version(), "root": inst.root,
                "git_checkout": False, "pending_recovery": False, "update_mode": update_mode_active(inst.root), "updater_version": UPDATER_VERSION}
    if detected["type"] == "GIT_CHECKOUT":
        out = GitEngine(inst).inspect()
        remote_repo = out.get("repo_path", "").lower()
        official = official_repository(inst.root)
        out.update({"source": {"repo": out.get("remote", "?"), "ref": out.get("upstream", ""), "channel": "branch"},
                    "installed": {"version": out.get("version", ""), "sha": out.get("head", ""), "repo": out.get("remote", ""), "ref": out.get("branch", "")},
                    "version": out.get("version", ""), "tracked": 0, "modified": out.get("changed_paths", []), "missing": [], "extra": [],
                    "detached": out.get("detached", False), "protected": False, "git_checkout": True, "history": (read_json(os.path.join(inst.dir, GIT_STATE_FILE), {}) or {}).get("transactions", [])[-5:],
                    "pending": inst.pending(), "update_mode": update_mode_active(inst.root), "updater_version": UPDATER_VERSION,
                    "official_repo": official, "official_source": bool(official) and remote_repo == official.lower(),
                    "last_check": read_json(os.path.join(inst.dir, "last_check.json"))})
        out["pending_recovery"] = out.get("pending_recovery") or (read_json(os.path.join(inst.dir, GIT_JOURNAL_FILE), {}) or {}).get("status") in ("applying", "recovery_required")
        return out
    out = inst.status()
    out["source"] = _source(inst, args).describe()
    out["pending"] = inst.pending()
    out["update_mode"] = update_mode_active(inst.root)
    out["updater_version"] = UPDATER_VERSION
    out["rate_limit"] = _source(inst, args).rate_state()  # None when GitHub is not making us wait; read from disk, no request
    official = official_repository(inst.root)
    out["official_repo"] = official
    out["official_source"] = bool(official) and out["source"].get("repo", "").lower() == official.lower()
    return out


def official_repository(root: str) -> str:
    """The only official repository, as release.conf states it (empty when the file is missing)."""
    try:
        with open(os.path.join(root, "release.conf"), encoding="utf-8") as f:
            for line in f:
                if line.startswith("repository="):
                    return line.split("=", 1)[1].strip()
    except OSError:
        pass
    return ""


def cmd_retry(inst: Install, args) -> dict:
    """Checks again, but only when the stored wait is over; before that nothing is sent to GitHub and the time left is shown."""
    if inst.installation_type() == "GIT_CHECKOUT":
        return cmd_check(inst, argparse.Namespace(**{**vars(args), "max_age": None}))
    waiting = _source(inst, args).rate_state()
    if waiting:
        return {"waiting": True, "rate_limit": waiting}
    out = cmd_check(inst, argparse.Namespace(**{**vars(args), "max_age": None}))
    out["waiting"] = False
    return out


def cmd_check(inst: Install, args) -> dict:
    kind = _require_install_kind(inst, ("GIT_CHECKOUT", "PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    if kind == "GIT_CHECKOUT":
        lock = inst.lock()
        try:
            out = GitEngine(inst).check()
            write_json(os.path.join(inst.dir, "last_check.json"), out)
            return out
        finally:
            inst.unlock(lock)
    st = inst.state()
    max_age = getattr(args, "max_age", None)
    last = read_json(os.path.join(inst.dir, "last_check.json"))
    if max_age and last and now() - int(last.get("checked_at", 0)) < max_age and last.get("installed_version") == inst.version():
        last["cached"] = True  # asked recently: no network request
        return last
    src = _source(inst, args)
    info = src.resolve()
    remote_version = src.remote_version(info["sha"])
    installed_sha = st["installed"].get("sha", "")
    rv, iv = parse_version(remote_version), parse_version(inst.version())
    if installed_sha:
        available = installed_sha != info["sha"]
    else:
        available = None  # adopted install: the commit it came from is unknown; `diff` says exactly what differs
    s = inst.status()
    changes = len(s["modified"]) + len(s["missing"])
    out = {"available": available, "local_changes": changes, "blocked": changes > 0, "installed_version": inst.version(), "installed_sha": installed_sha, "remote_version": remote_version, "remote_sha": info["sha"],
           "ref": info["ref"], "tag": info["tag"], "source": src.describe(), "newer_version": bool(rv and iv and rv > iv), "checked_at": now()}
    write_json(os.path.join(inst.dir, "last_check.json"), out)
    return out


def _with_archive(inst: Install, args, st: dict, fn):
    """Resolves the source, fetches and opens the snapshot, runs `fn(archive, meta)`, and always closes it."""
    zp = getattr(args, "from_zip", None)
    src = None if zp else _source(inst, args)  # an offline update needs no repository settings at all
    if zp:
        meta = {"sha": "", "ref": "file:" + os.path.basename(zp), "repo": ""}
        path = inst.fetch(src, "", zp)
    else:
        info = src.resolve()
        meta = {"sha": info["sha"], "ref": info["ref"], "repo": src.repo}
        path = inst.fetch(src, info["sha"])
    archive = Archive(path, Policy.load(os.path.join(inst.root, "update", "ownership.json")))
    try:
        return fn(archive, meta)
    finally:
        archive.close()


def cmd_diff(inst: Install, args) -> dict:
    kind = _require_install_kind(inst, ("GIT_CHECKOUT", "PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    if kind == "GIT_CHECKOUT":
        lock = inst.lock()
        try:
            return GitEngine(inst).diff()
        finally:
            inst.unlock(lock)
    lock = inst.lock()
    try:
        st = inst.state()
        if inst.pending_journal():
            raise UpdateError("an earlier update stopped half-way. Run `update recover` first.")

        def run(archive, meta):
            plan, remote, local = inst.plan_for(st, archive)
            v = archive.read("VERSION").decode("utf-8", "replace").strip() if "VERSION" in archive.entries else ""
            try:
                sig = verify_signature(archive, remote, trusted_keys(inst.root, inst.cfg), inst.require_signature())
            except UpdateError as e:
                sig = {"status": "invalid", "error": str(e)}
            try:
                explained = [n for n, _ in read_notes(archive, v)]
                notes_error = ""
            except UpdateError as e:
                explained, notes_error = [], str(e).splitlines()[0]
            return {"notes": explained, "notes_error": notes_error, "plan": plan, "summary": summarize(plan), "to": v, "from": inst.version(), "sha": meta["sha"], "signature": sig}
        return _with_archive(inst, args, st, run)
    finally:
        inst.unlock(lock)


# ---- after the update: rebuild what changed, then open Nexdra ----------------------------------------------------

RUN_PROCESS = None  # tests replace this; None means subprocess
IS_WINDOWS = os.name == "nt"


def _interactive() -> bool:
    return sys.stdin.isatty() and sys.stdout.isatty()


def after_update_settings(inst: "Install", args) -> dict:
    """Whether to rebuild and whether to open Nexdra when an update ends. Both default to ON; the person's own `<config>/update.json`
    (`"after_update": {"rebuild": false, "start": false}`) and the flags `--no-rebuild` / `--no-start` turn them off."""
    mine = ((read_json(os.path.join(inst.cfg, "update.json"), {}) or {}).get("after_update") or {})
    return {"rebuild": bool(mine.get("rebuild", True)) and not getattr(args, "no_rebuild", False),
            "start": bool(mine.get("start", True)) and not getattr(args, "no_start", False)}


def launch_command(root: str, osname: str = None) -> list:
    """The command that opens Nexdra from this install. On Linux, macOS and Termux that is the package launcher, which hands over to the
    Bootloader: the Bootloader notices that the source changed, rebuilds with its own progress board and then starts Nexdra. On Windows
    (which has no Bootloader) the terminal interface is started directly with Node."""
    osname = osname or ("nt" if IS_WINDOWS else "posix")
    if osname == "nt":
        return ["node", os.path.join(root, "interfaces", "cli_typescript", "nexdra.ts")]
    return ["sh", os.path.join(root, "nexdra")]


def build_runtime(inst: "Install", ui) -> dict:
    """Windows only (the Bootloader does this on the other systems): `cargo build --release -p nexdra-host`, with a live count of what is
    being compiled. The update mode marker is refreshed while it runs. Returns {"ok": bool, ...}; a failed build never undoes the update."""
    import subprocess
    cargo = os.environ.get("NEXDRA_CARGO") or shutil.which("cargo")
    if not cargo:
        return {"ok": False, "why": "cargo (Rust) is not installed or not on PATH, so the runtime could not be rebuilt. Install Rust, then run: cargo build --release -p nexdra-host"}
    ui.phase("Rebuilding the runtime (this can take several minutes)")
    env = dict(os.environ, CARGO_TERM_COLOR="never")
    tail, compiled = [], 0
    try:
        p = subprocess.Popen([cargo, "build", "--release", "-p", "nexdra-host"], cwd=inst.root, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                             encoding="utf-8", errors="replace", env=env)
        for line in p.stdout:
            tail = (tail + [line.rstrip()])[-25:]
            if line.lstrip().startswith("Compiling"):
                compiled += 1
                ui.note_line("compiling %s  (%d done)" % (line.split()[1] if len(line.split()) > 1 else "", compiled))
            ui.touch()
        code = p.wait()
    except KeyboardInterrupt:
        p.kill()
        raise
    except OSError as e:
        return {"ok": False, "why": "could not start cargo: %s" % e}
    if code != 0:
        return {"ok": False, "why": "the build failed (cargo exit %d). The update itself is installed; fix the problem and run: cargo build --release -p nexdra-host" % code, "tail": tail[-12:]}
    return {"ok": True, "crates": compiled}


def finish_after_update(inst: "Install", res: dict, args, ui) -> dict:
    """Runs inside update mode, after the files and the health check. Rebuilds on Windows when source changed. On the other systems the
    Bootloader rebuilds when Nexdra is opened, so this only records that it will. Adds `rebuild` and `will_start` to the result."""
    res["rebuild"] = {"needed": bool(res.get("needs_rebuild")), "by": "none"}
    if not getattr(args, "auto_after", False):  # only the command line does this; library callers and tests never build or launch anything
        res["will_start"] = False
        return res
    s = after_update_settings(inst, args)
    if res.get("needs_rebuild") and s["rebuild"]:
        if IS_WINDOWS:
            r = build_runtime(inst, ui)
            res["rebuild"].update({"by": "cargo", **r})
            if r["ok"]:
                try:
                    os.remove(os.path.join(inst.dir, "pending.json"))
                except OSError:
                    pass
        else:
            res["rebuild"]["by"] = "bootloader"  # `sh nexdra` rebuilds a stale runtime before it starts
    interactive = _interactive() and not getattr(args, "json_output", False)
    failed = res["rebuild"].get("by") == "cargo" and not res["rebuild"].get("ok")
    res["will_start"] = bool(s["start"] and interactive and not failed and not getattr(args, "handoff", False))
    return res


def open_nexdra(inst: "Install") -> int:
    """Opens the updated Nexdra in this terminal (the update has already ended). Returns its exit code."""
    import subprocess
    cmd = launch_command(inst.root)
    runner = RUN_PROCESS or subprocess.call
    try:
        return int(runner(cmd, cwd=inst.root))
    except OSError as e:
        print("Could not open Nexdra automatically (%s). Start it yourself." % e)
        return 1


UPDATER_CODE = "update/nexdra_update.py"


def _child_flags(args, on_conflict: str) -> list:
    f = ["--on-conflict", on_conflict]
    if args.allow_downgrade:
        f.append("--allow-downgrade")
    return f


def _two_stage(inst: Install, archive: Archive, st: dict, meta: dict, args, on_conflict: str, ui) -> dict:
    """The snapshot contains a new updater. The OLD updater must not apply a new release with old rules, so it (1) installs only the
    update system's own files, (2) lets the NEW code prove itself with its self-test, (3) hands the rest of the update to the new code in a
    separate process. If step 2 or 3 fails, step 1 is undone: the old updater is back and nothing else was touched."""
    import subprocess
    ui.phase("Updating the update system itself first")
    s1 = inst.apply(archive, st, meta, on_conflict, False, args.allow_downgrade, ui, only_prefix="update/")
    ok, why = run_selftest(inst.root)
    if not ok:
        inst.rollback(s1["backup"])
        raise UpdateError("the new update system failed its self-test (%s), so it was NOT used and the previous one is back. Nothing else was changed." % why)
    ui.phase("Handing over to the new update system")
    script = os.path.join(inst.root, "update", "nexdra_update.py")
    cmd = [sys.executable, script, "--root", inst.root, "--json", "apply", "--handoff", "--from-zip", archive.path, "--meta-sha", meta.get("sha", ""), "--meta-ref", meta.get("ref", ""),
           "--meta-repo", meta.get("repo", "")] + _child_flags(args, on_conflict)
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=3600)
        out = json.loads((r.stdout.strip().splitlines() or ["{}"])[-1])
    except (OSError, subprocess.SubprocessError, ValueError) as e:
        out, r = {"error": "the new update system gave no usable answer (%s)" % e}, None
    if (r is not None and r.returncode != 0) or out.get("error") or not out.get("applied"):
        inst.rollback(s1["backup"])
        raise UpdateError("the new update system could not finish the update (%s). The previous update system was restored and nothing else was changed." % (out.get("error") or "no result"))
    out["updater_updated_first"] = True
    return out


def cmd_apply(inst: Install, args) -> dict:
    kind = _require_install_kind(inst, ("GIT_CHECKOUT", "PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    if kind == "GIT_CHECKOUT":
        if getattr(args, "handoff", False):
            raise UpdateError("snapshot self-update hand-off cannot run in a Git checkout")
        mode = None
        try:
            if not getattr(args, "dry_run", False):
                mode = UpdateMode(inst, bool(getattr(args, "ui", False))).__enter__()
            engine = GitEngine(inst)
            res = engine.apply(args, mode or NullUI())
            if res.get("applied"):
                finish_after_update(inst, res, args, mode or NullUI())
                cleanup_lock = None
                try:
                    cleanup_lock = inst.lock()
                    res["cleanup"] = inst.cleanup(transaction_id=res.get("backup", ""), previous_version=res.get("from", ""), new_version=res.get("to", ""))
                except Exception as e:
                    res["cleanup"] = {"status": "PARTIAL", "failed": [{"path": "cleanup", "reason": str(e)}], "bytes_freed": 0}
                finally:
                    if cleanup_lock:
                        inst.unlock(cleanup_lock)
            if mode:
                mode.finish([])
            return res
        except BaseException:
            if mode:
                mode.failed = True
            raise
        finally:
            if mode:
                mode.__exit__(None, None, None)

    handoff = getattr(args, "handoff", False)
    on_conflict = "overwrite" if getattr(args, "discard_changes", False) else args.on_conflict
    lock = None if handoff else inst.lock()  # in a hand-over the parent process holds the lock and the update mode
    mode = None
    try:
        st = inst.state()
        _refuse_if_blocked(inst, st, getattr(args, "allow_git", False))
        if not args.dry_run and not handoff:
            mode = UpdateMode(inst, bool(getattr(args, "ui", False))).__enter__()
        ui = mode or NullUI()

        def run(archive, meta):
            if handoff:
                meta = {"sha": getattr(args, "meta_sha", "") or "", "ref": getattr(args, "meta_ref", "") or "", "repo": getattr(args, "meta_repo", "") or ""}
            if args.dry_run or handoff:
                return inst.apply(archive, st, meta, on_conflict, args.dry_run, args.allow_downgrade, ui)
            prep = inst.prepare(archive, st, on_conflict, args.allow_downgrade)  # every refusal happens here, before anything is written

            def work():
                if any(p == UPDATER_CODE for k in ("add", "update", "delete") for p in prep["todo"][k]):
                    res = _two_stage(inst, archive, st, meta, args, on_conflict, ui)
                else:
                    res = inst.apply(archive, st, meta, on_conflict, args.dry_run, args.allow_downgrade, ui)
                if res.get("applied"):
                    finish_after_update(inst, res, args, ui)  # may rebuild (Windows); decides whether Nexdra is opened afterwards
                return res
            if mode and mode.enabled and _interactive() and not getattr(args, "no_pager", False):
                # The explanation fills the screen, scrollable, while the update installs. It stays until you press Enter.
                title = "NEXDRA UPDATE MODE   %s -> %s   (do not close this window)" % (inst.version(), prep["new_version"])
                return NotesScreen(title, prep["notes"]).run(work, mode)
            if mode and mode.enabled:
                print("ABOUT THIS UPDATE (version %s)\n%s\n%s\n" % (prep["new_version"], "=" * 40, notes_plain_text(prep["notes"])))
            return work()
        res = _with_archive(inst, args, st, run)
        if res.get("applied") and not handoff:
            try:
                res["cleanup"] = inst.cleanup(transaction_id=res.get("backup", ""), previous_version=res.get("from", ""), new_version=res.get("to", ""))
            except Exception as e:
                res["cleanup"] = {"status": "PARTIAL", "failed": [{"path": "cleanup", "reason": str(e)}], "bytes_freed": 0}
        if mode:
            mode.finish([])
        return res
    except BaseException as e:
        if mode:
            mode.failed = True
        raise e
    finally:
        if mode:
            mode.__exit__(None, None, None)
        if lock:
            inst.unlock(lock)


def cmd_selftest(inst: Install, args) -> dict:
    return selftest()


def cmd_pending(inst: Install, args) -> dict:
    """What the last update still asks of the person. With --ack (used when Nexdra starts) a pure restart reminder is cleared, because
    this start IS the restart."""
    p = inst.pending()
    if p and getattr(args, "ack", False) and not p.get("rebuild"):
        try:
            os.remove(os.path.join(inst.dir, "pending.json"))
        except OSError:
            pass
    return {"pending": p}


def cmd_done(inst: Install, args) -> dict:
    try:
        os.remove(os.path.join(inst.dir, "pending.json"))
    except OSError:
        pass
    return {"done": True, "note": "The follow-up reminder was cleared."}


def cmd_rollback(inst: Install, args) -> dict:
    kind = _require_install_kind(inst, ("GIT_CHECKOUT", "PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    if kind == "GIT_CHECKOUT":
        return GitEngine(inst).rollback(getattr(args, "id", None) or "")
    lock = inst.lock()
    try:
        inst.state()
        return inst.rollback(args.id or "")
    finally:
        inst.unlock(lock)


def cmd_recover(inst: Install, args) -> dict:
    marker = os.path.join(inst.dir, MODE_FILE)
    cleared = False
    if os.path.exists(marker):
        info = read_json(marker, {}) or {}
        pid = int(info.get("pid", 0) or 0)
        if pid and pid != os.getpid() and _pid_alive(pid) and time.time() - os.path.getmtime(marker) < MODE_FRESH_SECONDS:
            raise UpdateError("an update is running right now (process %d). Wait for it to end; do not interrupt it." % pid)
        os.remove(marker)  # update mode left over from a crash
        cleared = True
    kind = _require_install_kind(inst, ("GIT_CHECKOUT", "PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    if kind == "GIT_CHECKOUT":
        out = GitEngine(inst).recover()
        out["mode_cleared"] = cleared
        return out
    j = inst.pending_journal()
    if not j:
        return {"recovered": False, "mode_cleared": cleared, "note": "nothing to restore: no update was interrupted" + ("; the leftover update-mode marker was removed, so Nexdra accepts requests again" if cleared else "")}
    lock = inst.lock()
    try:
        bdir = os.path.join(inst.dir, "backups", j["id"])
        if not inst._cleanup_dir_safe(bdir):
            raise UpdateError("the interrupted update's backup directory is unsafe; no files were changed")
        before = read_json(os.path.join(bdir, "state-before.json"))
        if before is None:
            raise UpdateError("the interrupted update left no backup record (%s). Files may be mixed; reinstall or run `update apply --on-conflict overwrite`." % j["id"])
        out = inst._rollback_dir(bdir, before)
        out["recovered"] = True
        return out
    finally:
        inst.unlock(lock)


def cmd_verify(inst: Install, args) -> dict:
    kind = _require_install_kind(inst, ("GIT_CHECKOUT", "PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    if kind == "GIT_CHECKOUT":
        b = GitEngine(inst)._branch()
        return {"installation_type": "GIT_CHECKOUT", "engine": "git", "clean": not b["dirty"], "tracked": len(GitEngine(inst).run(["ls-files", "-z"]).stdout.split(b"\0")) - 1,
                "modified": b["changes"], "missing": [], "root": inst.root}
    s = inst.status()
    s["clean"] = not s["modified"] and not s["missing"]
    return s


def cmd_restore(inst: Install, args) -> dict:
    _require_install_kind(inst, ("PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    lock = inst.lock()
    try:
        st = inst.state()
        local = inst.local_tree()
        base = st["files"]
        wanted = sorted(p for p in base if not same_entry(local.get(p), base[p])) if args.all else [p.replace("\\", "/") for p in args.paths]
        for p in wanted:
            if p not in base:
                raise UpdateError("%s is not a system file that the updater tracks" % p)
        if not wanted:
            return {"restored": [], "note": "nothing to restore: every system file matches what was installed"}
        got, left = [], []
        sha = st["installed"].get("sha", "")
        archive = None
        latest = None
        try:
            for p in wanted:
                data = None
                for b in reversed(inst.backups()):  # a backup holds the file as it was before an update
                    bp = os.path.join(inst.dir, "backups", b, "files", *p.split("/"))
                    if os.path.isfile(bp) and sha256_file(bp) == base[p][0]:
                        data = open(bp, "rb").read()
                        break
                if data is None and sha:
                    if archive is None:
                        archive = Archive(inst.fetch(_source(inst, args), sha), inst.policy)
                    if p in archive.entries and hash_bytes(archive.read(p)) == base[p][0]:
                        data = archive.read(p)
                if data is None and not sha:
                    # An adopted install does not know its commit, but the file is restorable whenever upstream still has the very
                    # same content (the common case: you edited a file upstream did not change).
                    if latest is None:
                        src = _source(inst, args)
                        latest = Archive(inst.fetch(src, src.resolve()["sha"]), inst.policy)
                    if p in latest.entries and hash_bytes(latest.read(p)) == base[p][0]:
                        data = latest.read(p)
                if data is None:
                    left.append(p)
                    continue
                inst._write_file(p, data, base[p][1], st.get("protected", False))
                got.append(p)
        finally:
            if archive is not None:
                archive.close()
            if latest is not None:
                latest.close()
        out = {"restored": got, "not_restorable": left}
        if left:
            out["note"] = "no copy of the original was available for some files (upstream has changed them since). `update apply --discard-changes` replaces them with the new version."
        return out
    finally:
        inst.unlock(lock)


def cmd_source(inst: Install, args) -> dict:
    if inst.installation_type() == "GIT_CHECKOUT":
        git_status = GitEngine(inst).inspect()
        if args.action == "show":
            return {"effective": {"repo": git_status.get("repo_path") or git_status.get("remote", ""), "ref": git_status.get("upstream", ""), "channel": "branch"},
                    "your_override": {}, "default": {}, "file": "", "note": "Git checkouts follow the current branch's configured upstream; use Git to change it."}
        raise UpdateError("`update source` configures snapshot installs; Git checkouts follow their Git remote and branch upstream")
    user_file = os.path.join(inst.cfg, "update.json")
    if args.action == "show":
        eff = load_source(inst.root, inst.cfg).describe()
        return {"effective": eff, "your_override": read_json(user_file, {}) or {}, "default": read_json(os.path.join(inst.root, "update", "source.json"), {}), "file": user_file}
    if args.action == "reset":
        if os.path.exists(user_file):
            os.remove(user_file)
        return {"reset": True, "effective": load_source(inst.root, inst.cfg).describe()}
    if args.action == "set":
        if not args.value:
            raise UpdateError("usage: update source set <owner/name> [--ref BRANCH] [--channel branch|release] [--api-base URL] [--token-env NAME]")
        cur = read_json(user_file, {}) or {}
        cur.update({"repo": args.value})
        for k, v in (("ref", args.ref), ("channel", args.channel), ("api_base", args.api_base), ("token_env", args.token_env)):
            if v:
                cur[k] = v
        if getattr(args, "require_signature", None):
            cur["require_signature"] = args.require_signature == "on"
        load_source(inst.root, inst.cfg, cur)  # validates every field before anything is written
        write_json(user_file, cur)
        return {"set": True, "effective": load_source(inst.root, inst.cfg).describe(), "file": user_file,
                "next": "Run `update diff` to see what this repository would change before applying anything."}
    raise UpdateError("usage: update source show|set|reset")


def cmd_notify(inst: Install, args) -> dict:
    """Opt in or out of ONE small check when Nexdra starts (at most every 12 hours). It only prints a line; it never installs."""
    f = os.path.join(inst.cfg, "update.json")
    cur = read_json(f, {}) or {}
    if args.action in ("on", "off"):
        cur["check_on_start"] = args.action == "on"
        write_json(f, cur)
    return {"check_on_start": bool(cur.get("check_on_start")), "note": "When on, starting Nexdra makes one request to GitHub (at most every 12 hours) and prints a line if a newer version exists. Nothing is downloaded or installed."}


def cmd_notes(inst: Install, args) -> dict:
    """The explanation that came with the installed version (or `--version X`), read from disk."""
    v = getattr(args, "version", None) or inst.version()
    n = installed_notes(inst.root, v)
    return {"version": v, "notes": n, "note": "" if n else "this install has no updates/%s/ folder" % v}


def cmd_detach(inst: Install, args) -> dict:
    _require_install_kind(inst, ("PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    st = inst.state()
    st["detached"] = True
    inst.save_state(st)
    return {"detached": True, "note": "Updates are off. Your changes stay as they are. `update attach` turns them on again."}


def cmd_attach(inst: Install, args) -> dict:
    _require_install_kind(inst, ("PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    st = inst.state()
    s = inst.status()
    if (s["modified"] or s["missing"]) and not args.adopt_local:
        raise UpdateError("%d system file(s) differ from what was installed (%s). Restore them (`update restore --all`), point `update source` at the fork that contains them, "
                          "or accept them as the new starting point with `update attach --adopt-local`." % (len(s["modified"]) + len(s["missing"]), ", ".join((s["modified"] + s["missing"])[:5])))
    if args.adopt_local:
        st["files"] = inst.local_tree()
        st["installed"]["version"] = inst.version()
        st["installed"]["sha"] = ""
    st["detached"] = False
    inst.save_state(st)
    return {"attached": True, "adopted_local": bool(args.adopt_local)}


def cmd_protect(inst: Install, args) -> dict:
    _require_install_kind(inst, ("PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    st = inst.state()
    on = args.cmd == "protect"
    n = 0
    for p in st["files"]:
        fp = inst.path(p)
        if os.path.isfile(fp):
            mode = os.stat(fp).st_mode
            os.chmod(fp, mode & ~0o222 if on else mode | 0o200)
            n += 1
    st["protected"] = on
    inst.save_state(st)
    return {"protected": on, "files": n, "note": "System files are read-only now; edits fail instead of silently blocking updates." if on else "System files are writable again."}


def cmd_history(inst: Install, args) -> dict:
    kind = _require_install_kind(inst, ("GIT_CHECKOUT", "PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    if kind == "GIT_CHECKOUT":
        s = GitEngine(inst)._state()
        return {"history": s["transactions"], "backups": inst.backups(), "engine": "git"}
    return {"history": inst.state()["history"], "backups": inst.backups()}


def cmd_cleanup(inst: Install, args) -> dict:
    """Safely prune only updater-owned caches and old, complete backups; never sweep distribution or user files."""
    kind = _require_install_kind(inst, ("GIT_CHECKOUT", "PORTABLE_INSTALL", "STANDALONE_INSTALL"))
    if getattr(args, "policy", False):
        return {"policy": inst.cleanup_policy(), "installation_type": kind}
    if getattr(args, "status", False):
        report = read_json(os.path.join(inst.dir, "cleanup.json"))
        return {"report": report, "note": "no cleanup report has been recorded" if report is None else "most recent cleanup report", "installation_type": kind}
    if kind == "GIT_CHECKOUT" and (read_json(os.path.join(inst.dir, GIT_JOURNAL_FILE), {}) or {}).get("status") in ("applying", "recovery_required"):
        raise UpdateError("cleanup is blocked while a Git update is incomplete; run `update recover` first")
    if inst.pending_journal():
        raise UpdateError("cleanup is blocked while an update transaction is incomplete; run `update recover` first")
    dry_run = bool(getattr(args, "dry_run", False))
    requested_keep = getattr(args, "keep_backups", None)
    if requested_keep is not None:
        try:
            requested_keep = int(requested_keep)
        except (TypeError, ValueError):
            raise UpdateError("--keep-backups must be an integer from %d to %d" % (MIN_KEEP_BACKUPS, MAX_KEEP_BACKUPS))
        if not MIN_KEEP_BACKUPS <= requested_keep <= MAX_KEEP_BACKUPS:
            raise UpdateError("--keep-backups must be from %d to %d" % (MIN_KEEP_BACKUPS, MAX_KEEP_BACKUPS))
    lock = inst.lock()
    try:
        if kind == "GIT_CHECKOUT" and (read_json(os.path.join(inst.dir, GIT_JOURNAL_FILE), {}) or {}).get("status") in ("applying", "recovery_required"):
            raise UpdateError("cleanup is blocked while a Git update is incomplete; run `update recover` first")
        if inst.pending_journal():
            raise UpdateError("cleanup is blocked while an update transaction is incomplete; run `update recover` first")
        if requested_keep is not None and not dry_run:
            cfg_path = os.path.join(inst.cfg, "update.json")
            cfg = read_json(cfg_path, {}) or {}
            if not isinstance(cfg, dict):
                raise UpdateError("the update settings file is not a JSON object; cleanup policy was not changed")
            cleanup_cfg = cfg.setdefault("cleanup", {})
            if not isinstance(cleanup_cfg, dict):
                raise UpdateError("the cleanup setting in update.json is invalid; policy was not changed")
            cleanup_cfg["keep_backups"] = requested_keep
            write_json(cfg_path, cfg)
        report = inst.cleanup(dry_run=dry_run, verbose=bool(getattr(args, "verbose", False)), keep_backups=requested_keep,
                              transaction_id=getattr(args, "transaction_id", ""), previous_version=inst.version(), new_version=inst.version())
        report["installation_type"] = kind
        report["git_history_preserved"] = kind == "GIT_CHECKOUT"
        return report
    finally:
        inst.unlock(lock)


COMMANDS = {"status": cmd_status, "check": cmd_check, "diff": cmd_diff, "apply": cmd_apply, "rollback": cmd_rollback, "recover": cmd_recover, "verify": cmd_verify,
            "restore": cmd_restore, "source": cmd_source, "detach": cmd_detach, "attach": cmd_attach, "protect": cmd_protect, "unprotect": cmd_protect, "history": cmd_history, "cleanup": cmd_cleanup, "keygen": cmd_keygen, "sign": cmd_sign, "retry": cmd_retry, "notify": cmd_notify, "selftest": cmd_selftest, "pending": cmd_pending, "done": cmd_done, "notes": cmd_notes}


def render(cmd: str, d: dict) -> str:
    L = []
    if cmd == "status":
        if d.get("installation_type") == "GIT_CHECKOUT":
            L.append("Nexdra %s   Git checkout on %s" % (d.get("version") or "?", d.get("branch") or "detached HEAD"))
            L.append("commit %s   upstream %s   remote %s" % ((d.get("head") or "?")[:10], d.get("upstream") or "not configured", d.get("remote") or "not configured"))
            L.append("working tree: %s (%d changed path(s))" % ("DIRTY; apply is blocked" if d.get("dirty") else "clean", d.get("local_changes", 0)))
            if d.get("source_problem"):
                L.append("update source problem: %s" % d["source_problem"])
            if d.get("pending_recovery"):
                L.append("An update stopped half-way: run `update recover`.")
            if d.get("pending"):
                L.append("AFTER THE LAST UPDATE: restart Nexdra%s." % (" and rebuild the runtime" if d["pending"].get("rebuild") else ""))
            if d.get("last_check"):
                L.append("last check: %s" % ("update available" if d["last_check"].get("available") else "up to date"))
            return "\n".join(L)
        if d.get("installation_type") in ("UNKNOWN", "CONFLICTED_INSTALL"):
            L.append("No update engine selected: %s" % d.get("installation_type"))
            L.append("Root: %s" % d.get("root", "?"))
            L.append(d.get("reason") or "The folder does not have the required Nexdra install markers.")
            return "\n".join(L)
        i = d["installed"]
        L.append("Nexdra %s   source %s (%s)" % (d["version"], d["source"]["repo"], d["source"]["ref"] if d["source"]["channel"] == "branch" else "latest release"))
        if d.get("official_repo") and not d.get("official_source"):
            L.append("UNOFFICIAL SOURCE: updates come from %s, not from the only official repository %s." % (d["source"]["repo"], d["official_repo"]))
        L.append("installed from commit %s" % (i["sha"][:10] if i.get("sha") else "unknown (adopted as found)"))
        L.append("system files tracked: %d   updates: %s   read-only protection: %s" % (d["tracked"], "OFF (detached)" if d["detached"] else "on", "on" if d["protected"] else "off"))
        if d.get("update_mode"):
            L.append("UPDATE MODE is active (an update is running; Nexdra accepts no requests until it ends). If none is running: `update recover`.")
        pend = d.get("pending")
        if pend:
            L.append("AFTER THE LAST UPDATE (%s): %s%s" % (pend.get("version"), "rebuild the runtime (Bootloader: rebuild), then " if pend.get("rebuild") else "", "restart Nexdra. `update done` clears this reminder."))
        if d["pending_recovery"]:
            L.append("An update stopped half-way: run `update recover`.")
        if d["modified"] or d["missing"]:
            L.append("UPDATES ARE BLOCKED: system files were changed here (%d edited, %d deleted):" % (len(d["modified"]), len(d["missing"])))
            L += ["  modified  " + p for p in d["modified"][:20]] + ["  missing   " + p for p in d["missing"][:20]]
            L.append("  Undo them (`update restore --all`), move them to local/ or your own fork, or stop updating (`update detach`).")
        else:
            L.append("System files match what was installed.")
        if d["extra"]:
            L.append("%d extra file(s) outside your zones (not touched): %s%s" % (len(d["extra"]), ", ".join(d["extra"][:4]), " ..." if len(d["extra"]) > 4 else ""))
        c = d.get("last_check")
        if c:
            L.append("last check: %s" % ("update available" if c.get("available") else "up to date" if c.get("available") is False else "run `update diff` to compare"))
        if d.get("rate_limit"):
            L += ["", rate_limit_text(d["rate_limit"])]
    elif cmd == "retry":
        if d.get("waiting"):
            L.append(rate_limit_text(d["rate_limit"]))
        else:
            return render("check", d)
    elif cmd == "check":
        L.append("installed: %s   upstream: %s (commit %s)" % (d["installed_version"], d["remote_version"] or "?", d["remote_sha"][:10]))
        if d.get("blocked"):
            L.append("WARNING: %d local change(s) were found; `update apply` will refuse until the Git checkout is clean." % d["local_changes"] if d.get("engine") == "git" else "WARNING: %d system file(s) were changed here, so `update apply` will refuse until they are restored (`update status` lists them)." % d["local_changes"])
        L.append("UPDATE AVAILABLE. `update diff` shows what changes; `update apply` installs it." if d["available"] else
                 "Up to date." if d["available"] is False else "The commit this install came from is unknown, so `update diff` is the way to see what differs.")
    elif cmd == "diff":
        p = d["plan"]
        sg = d.get("signature") or {}
        L.append("%s  ->  %s   (%s)" % (d["from"], d["to"], d["summary"]))
        for k, label in (("add", "new      "), ("update", "changed  "), ("delete", "removed  "), ("conflict", "CONFLICT "), ("modified", "yours (upstream unchanged) ")):
            for f in p[k][:25]:
                L.append("  %s%s" % (label, f))
            if len(p[k]) > 25:
                L.append("  ... %d more %s" % (len(p[k]) - 25, k))
        if not any(p[k] for k in ("add", "update", "delete", "conflict")):
            L.append("Nothing to update.")
        if p.get("local_changes"):
            L.append("Local Git changes (apply is blocked): %s" % ", ".join(p["local_changes"][:10]))
        L.append("signature: %s" % (("valid (%s)" % sg.get("key")) if sg.get("status") == "valid" else sg.get("error") or sg.get("note") or sg.get("status", "?")))
        L.append("explanation: %s" % (", ".join(d["notes"]) if d.get("notes") else "MISSING: `update apply` will refuse (%s)" % d.get("notes_error", "")))
    elif cmd == "apply":
        if d.get("engine") == "git":
            if d.get("dry_run"):
                L.append("Git dry run: %s -> %s, %s. No checkout files were changed." % (d["from"], d["to"], d["changed"]))
            elif d.get("applied"):
                L.append("Updated Git checkout %s -> %s (%d path(s)); health check: %s." % (d["from"], d["to"], d["changed"], d.get("health", "?")))
                L.append("Restore point: %s. Undo with `nexdra update rollback --id %s`." % (d.get("backup"), d.get("backup")))
                if d.get("cleanup"):
                    L.append("Garbage collection: %s (%d bytes freed)." % (d["cleanup"].get("status", "?"), d["cleanup"].get("bytes_freed", 0)))
            else:
                L.append(d.get("note") or "The Git checkout is already up to date.")
        elif d.get("dry_run"):
            L.append("Dry run: %s -> %s, %s. Nothing was changed." % (d["from"], d["to"], d["summary"]))
            if d.get("updater_changes"):
                L.append("This update includes a new update system: it would be installed and tested first, then used for the rest.")
        elif d.get("applied"):
            L.append("")
            L.append("Updated %s -> %s (%d file(s) changed). Signature: %s." % (d["from"], d["to"], d["changed"], (d.get("signature") or {}).get("status", "?")))
            if d.get("updater_updated_first"):
                L.append("The update system itself was updated first and passed its self-test before it did the rest.")
            L.append("Backup: %s" % d["backup"])
            L.append("")
            L.append("WHAT HAPPENS NEXT")
            rb = d.get("rebuild") or {}
            L.append("  1. Update mode has ended: Nexdra accepts requests again.")
            L.append("  2. Restart every OTHER Nexdra window that is open: it still runs the old code.")
            n = 3
            if d.get("needs_rebuild"):
                if rb.get("by") == "cargo" and rb.get("ok"):
                    L.append("  %d. The runtime was REBUILT for you (%d crate(s))." % (n, rb.get("crates", 0)))
                elif rb.get("by") == "cargo":
                    L.append("  %d. The runtime could NOT be rebuilt: %s" % (n, rb.get("why", "")))
                    L += ["       " + t for t in rb.get("tail", [])[-6:]]
                elif rb.get("by") == "bootloader":
                    L.append("  %d. The runtime must be rebuilt (source files changed). Opening Nexdra does it: the Bootloader rebuilds first, then starts." % n)
                else:
                    L.append("  %d. REBUILD the runtime before using it (source files changed): Bootloader `rebuild`, or: cargo build --release -p nexdra-host" % n)
                L.append("     Nexdra reminds you at every start until it is rebuilt.")
                n += 1
            L.append("  %d. To undo this update: nexdra update rollback" % n)
            if d.get("changelog"):
                L.append("")
                L.append("What's new:")
                L.append(d["changelog"])
    elif cmd == "rollback":
        L.append("Rolled back %s: %d file(s) restored, %d added file(s) removed." % (d["backup"], d["restored"], d["removed"]))
    elif cmd == "recover":
        L.append(d.get("note") or "Recovered: %d file(s) restored, %d removed." % (d["restored"], d["removed"]))
    elif cmd == "verify":
        L.append("All %d system files match." % d["tracked"] if d["clean"] else "%d modified, %d missing system file(s): %s" % (len(d["modified"]), len(d["missing"]), ", ".join((d["modified"] + d["missing"])[:8])))
    elif cmd == "restore":
        L.append("Restored %d file(s)." % len(d["restored"]))
        if d.get("note"):
            L.append(d["note"])
    elif cmd == "source":
        if "effective" in d:
            e = d["effective"]
            L.append("Updates come from %s  ref %s  channel %s" % (e["repo"], e["ref"], e["channel"]))
            if d.get("your_override"):
                L.append("(your override in %s)" % d["file"])
            if d.get("next"):
                L.append(d["next"])
    elif cmd == "notes":
        L.append(notes_plain_text(d["notes"]) if d["notes"] else d.get("note", ""))
    elif cmd == "selftest":
        L.append("self-test of the update system (version %d): %s" % (d["updater_version"], "all %d checks passed" % len(d["checks"]) if d["ok"] else "FAILED"))
        L += ["  FAILED: %s %s" % (c["name"], c.get("error", "")) for c in d["checks"] if not c["ok"]]
    elif cmd == "pending":
        p = d.get("pending")
        L.append("Nothing is waiting." if not p else "After the update to %s: %srestart Nexdra." % (p.get("version"), "rebuild the runtime, then " if p.get("rebuild") else ""))
    elif cmd == "notify":
        L.append("Update notice at start: %s. %s" % ("ON" if d["check_on_start"] else "off", d["note"]))
    elif cmd in ("keygen", "sign"):
        L.append(d.get("note", ""))
        L += ["  %s: %s" % (k, v) for k, v in d.items() if k in ("private", "public", "signed", "tree_sha256", "files")]
    elif cmd == "history":
        if d.get("engine") == "git":
            L += ["%s  %s -> %s  (%d path(s), %s)" % (time.strftime("%Y-%m-%d %H:%M", time.localtime(h.get("finished", h.get("started", 0)))), h.get("before_version", "?"), h.get("target_version", "?"), len(h.get("changed_paths", [])), h.get("status", "?")) for h in d["history"]]
        else:
            L += ["%s  %s -> %s  (%d file(s))" % (time.strftime("%Y-%m-%d %H:%M", time.localtime(h["at"])), h["from"], h["to"], h["changed"]) for h in d["history"]]
        if not d.get("history"):
            L.append("No updates installed yet.")
    elif cmd == "cleanup":
        if "policy" in d:
            L.append("Cleanup policy: keep %d backups (range %d-%d)." % (d["policy"]["keep_backups"], d["policy"]["minimum_keep_backups"], d["policy"]["maximum_keep_backups"]))
            L.append("Managed: %s" % ", ".join(d["policy"]["managed_paths"]))
            L.append("Never delete: %s" % ", ".join(d["policy"]["never_delete"]))
        elif "report" in d:
            L.append(d.get("note", ""))
            if d.get("report"):
                L.append("Last cleanup: %s; %d item(s) removed, %d bytes freed." % (d["report"].get("status", "?"), len(d["report"].get("deleted", [])), d["report"].get("bytes_freed", 0)))
        else:
            L.append("Cleanup %s: %d candidate(s), %d bytes; retained %d complete backup(s)." % (d.get("status", "?"), d.get("candidate_count", 0), d.get("candidate_bytes", 0), d.get("keep_backups", 0)))
            L += ["  would remove %s (%d bytes)" % (x["path"], x["bytes"]) for x in d.get("candidates", [])[:20]]
            L += ["  removed %s (%d bytes)" % (x["path"], x["bytes"]) for x in d.get("deleted", [])[:20]]
            L += ["  preserved %s: %s" % (x["path"], x["reason"]) for x in d.get("excluded", [])[:12]]
            L += ["  failed %s: %s" % (x["path"], x["reason"]) for x in d.get("failed", [])]
    else:
        L.append(d.get("note") or json.dumps(d))
    return "\n".join(L)


def build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(prog="nexdra update", description="Update Nexdra through its Git or snapshot engine, selected from the installation type.")
    ap.add_argument("--root", default=os.path.abspath(os.path.join(HERE, "..")), help="the Nexdra install folder")
    ap.add_argument("--json", action="store_true", help="print the result as JSON")
    sub = ap.add_subparsers(dest="cmd")
    for name in COMMANDS:
        sp = sub.add_parser(name)
        if name in ("status", "check", "diff", "apply", "restore", "retry"):
            sp.add_argument("--repo")
            sp.add_argument("--ref")
            sp.add_argument("--channel", choices=["branch", "release"])
        if name == "check":
            sp.add_argument("--max-age", type=int, help="reuse the last answer if it is younger than this many seconds (no network)")
        if name == "notes":
            sp.add_argument("--version", help="show the explanation of this version instead of the installed one")
        if name == "apply":
            sp.add_argument("--no-pager", action="store_true", help="print the explanation instead of the full-screen scrollable view")
        if name == "pending":
            sp.add_argument("--ack", action="store_true", help="used at start-up: a pure restart reminder is cleared")
        if name == "notify":
            sp.add_argument("action", nargs="?", default="show", choices=["show", "on", "off"])
        if name in ("diff", "apply"):
            sp.add_argument("--from-zip", help="update from a downloaded zip file instead of the network")
        if name == "apply":
            sp.add_argument("--on-conflict", choices=["abort", "overwrite"], default="abort")
            sp.add_argument("--discard-changes", action="store_true", help="throw away your changes to system files (backed up first) and update")
            sp.add_argument("--dry-run", action="store_true")
            sp.add_argument("--allow-downgrade", action="store_true")
            sp.add_argument("--allow-git", action="store_true", help=argparse.SUPPRESS)  # legacy flag; it never bypasses installation routing
            sp.add_argument("--no-rebuild", action="store_true", help="do not rebuild the runtime after the update")
            sp.add_argument("--no-start", action="store_true", help="do not open Nexdra after the update")
            sp.add_argument("--handoff", action="store_true", help=argparse.SUPPRESS)
            sp.add_argument("--meta-sha", default="", help=argparse.SUPPRESS)
            sp.add_argument("--meta-ref", default="", help=argparse.SUPPRESS)
            sp.add_argument("--meta-repo", default="", help=argparse.SUPPRESS)
        if name == "rollback":
            sp.add_argument("--id")
        if name == "restore":
            sp.add_argument("paths", nargs="*")
            sp.add_argument("--all", action="store_true")
        if name == "source":
            sp.add_argument("action", nargs="?", default="show", choices=["show", "set", "reset"])
            sp.add_argument("value", nargs="?")
            sp.add_argument("--ref")
            sp.add_argument("--channel", choices=["branch", "release"])
            sp.add_argument("--api-base")
            sp.add_argument("--token-env")
            sp.add_argument("--require-signature", choices=["on", "off"])
        if name == "keygen":
            sp.add_argument("--out", required=True, help="path prefix for the key pair, e.g. keys/release")
        if name == "sign":
            sp.add_argument("--key", required=True, help="the private key (PEM) to sign with")
        if name == "attach":
            sp.add_argument("--adopt-local", action="store_true")
        if name == "cleanup":
            sp.add_argument("--dry-run", action="store_true", help="preview safe cache/backup cleanup without deleting anything")
            sp.add_argument("--verbose", action="store_true", help="include exclusion details in the cleanup report")
            sp.add_argument("--status", action="store_true", help="show the most recent cleanup report")
            sp.add_argument("--policy", action="store_true", help="show cleanup policy and protected paths")
            sp.add_argument("--keep-backups", type=int, help="retain this many rollback backups (1-50); saved unless --dry-run")
    return ap


def main(argv=None) -> int:
    args = build_parser().parse_args(argv)
    if not args.cmd:
        print(__doc__)
        return 0
    inst = Install(args.root)
    args.ui = not args.json  # the update-mode screen is for people; --json callers get one JSON line
    args.json_output = args.json
    args.auto_after = True  # the command line rebuilds and opens Nexdra after an update (unless told not to)
    try:
        res = COMMANDS[args.cmd](inst, args)
        code = 1 if (args.cmd == "verify" and not res.get("clean")) or (args.cmd == "selftest" and not res.get("ok")) else 0
    except UpdateError as e:
        extra = {"rate_limit": e.state} if isinstance(e, RateLimited) else {}
        print(json.dumps(dict(error=str(e), **extra)) if args.json else ("" if isinstance(e, RateLimited) else "error: ") + str(e))
        return 2
    except zipfile.BadZipFile as e:
        print("error: the download is not a valid archive (%s)" % e)
        return 2
    print(json.dumps(res) if args.json else render(args.cmd, res))
    if args.cmd == "apply" and res.get("applied") and not args.json and not getattr(args, "handoff", False):
        if res.get("will_start"):
            print("Opening the updated Nexdra...")
            return open_nexdra(inst)
        if sys.stdin.isatty() and sys.stdout.isatty():
            try:
                input("Press Enter to return. ")
            except (EOFError, KeyboardInterrupt):
                pass
    return code


if __name__ == "__main__":
    sys.exit(main())
