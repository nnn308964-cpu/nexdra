#!/usr/bin/env python3
"""Nexdra update system: a small, git-like updater for the harness itself. Standard library only.

It compares THREE versions of every system file, the way git merges do:

    base    what the last update (or the first adoption) installed        -> .nexdra-install/state.json
    local   what is on disk now
    remote  what the chosen GitHub repository contains

  remote == base                      nothing changed upstream
  remote != base and local == base    safe: add / update / delete the file
  remote != base and local != base    CONFLICT: you edited a system file; the update is refused
  local != base (any remote)          you edited or deleted a system file: the update is refused until you undo it, move it to local/
                                      or your own fork, detach, or pass --discard-changes (backed up first)

Only SYSTEM files are managed. User zones (see update/ownership.json: local/, .nexdra-portable/, target/, ...) and everything
outside the install folder (configuration and data directories, your projects) are never read, changed or deleted.

Every change is staged, verified, backed up first and journaled, so `rollback` and crash `recover` always work.
No third-party code, no git needed, and nothing is downloaded unless you run a command that says so.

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
REPO_RE = re.compile(r"^[A-Za-z0-9_.-]{1,100}/[A-Za-z0-9_.-]{1,100}$")
REF_RE = re.compile(r"^[A-Za-z0-9._/-]{1,200}$")
SHA_RE = re.compile(r"^[0-9a-f]{40}$")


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
        os.makedirs(self.dir, exist_ok=True)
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
        return os.path.isdir(os.path.join(self.root, ".git"))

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
            return cache
        source.download(sha, cache)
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
        return {"plan": plan, "remote": remote, "sig": sig, "new_version": new_version, "todo": todo, "notes": notes}

    def apply(self, archive: Archive, st: dict, meta: dict, on_conflict: str = "abort", dry_run: bool = False, allow_downgrade: bool = False,
              ui=None, only_prefix: str = None) -> dict:
        """Applies the snapshot. `only_prefix` limits it to files under that folder (used to update the updater first); the installed
        version and commit are then left as they were, because the update as a whole is not finished."""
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
        uid = time.strftime("%Y%m%d-%H%M%S", time.gmtime()) + "-" + (meta.get("sha") or "local")[:7] + ("-updater" if stage else "")
        bdir = os.path.join(self.dir, "backups", uid)
        files_dir = os.path.join(bdir, "files")
        os.makedirs(files_dir, exist_ok=True)
        journal = {"id": uid, "status": "applying", "todo": todo, "started": now()}
        write_json(os.path.join(self.dir, "journal.json"), journal)
        write_json(os.path.join(bdir, "state-before.json"), st)
        added_dirs = set()
        total = len(todo["add"]) + len(todo["update"]) + len(todo["delete"])
        try:
            ui.phase("Backing up the files that will change")
            keep = todo["update"] + todo["delete"]
            for i, rel in enumerate(keep, 1):
                src = self.path(rel)
                if os.path.isfile(src):  # backup FIRST, then change
                    dst = os.path.join(files_dir, *rel.split("/"))
                    os.makedirs(os.path.dirname(dst), exist_ok=True)
                    shutil.copy2(src, dst)
                ui.progress(i, max(len(keep), 1))
            ui.phase("Installing the new files")
            done = 0
            for rel in todo["add"] + todo["update"]:
                self._write_file(rel, archive.read(rel), remote[rel][1], st.get("protected", False))
                done += 1
                ui.progress(done, max(total, 1))
            for rel in todo["delete"]:
                p = self.path(rel)
                if os.path.isfile(p):
                    os.chmod(p, os.stat(p).st_mode | 0o200)
                    os.remove(p)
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
        write_json(os.path.join(bdir, "meta.json"), {"id": uid, "todo": todo, "from": result["from"], "to": new_version, "added": todo["add"]})
        self.save_state(st_new)
        if not stage:
            ui.phase("Checking that everything is in place")
            problem = self.health_check(new_files, new_version, bool(result["updater_changes"]))
            if problem:
                self._rollback_dir(bdir, st)  # the new version does not hold together: it is undone, not left half-working
                raise UpdateError("the update was UNDONE because the check afterwards failed: %s. Your files are as they were." % problem)
        journal["status"] = "done"
        write_json(os.path.join(self.dir, "journal.json"), journal)
        self._prune_backups()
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
        p = self.path(rel)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        if os.path.exists(p):
            os.chmod(p, os.stat(p).st_mode | 0o200)
        tmp = p + ".nx-new"
        with open(tmp, "wb") as f:
            f.write(data)
        mode = 0o755 if executable else 0o644
        os.chmod(tmp, mode & (~0o222 if protect else 0o777))
        os.replace(tmp, p)

    def _prune_backups(self) -> None:
        root = os.path.join(self.dir, "backups")
        if os.path.isdir(root):
            for old in sorted(os.listdir(root))[:-KEEP_BACKUPS]:
                shutil.rmtree(os.path.join(root, old), ignore_errors=True)

    def backups(self) -> list:
        root = os.path.join(self.dir, "backups")
        return sorted(os.listdir(root)) if os.path.isdir(root) else []

    def _rollback_dir(self, bdir: str, st_before: dict) -> dict:
        journal = read_json(os.path.join(self.dir, "journal.json"), {}) or {}
        meta = read_json(os.path.join(bdir, "meta.json"))
        todo = (meta or journal).get("todo") or {}
        files_dir = os.path.join(bdir, "files")
        restored, removed = 0, 0
        for rel in todo.get("update", []) + todo.get("delete", []):
            b = os.path.join(files_dir, *rel.split("/"))
            dst = self.path(rel)
            if os.path.isfile(b):
                os.makedirs(os.path.dirname(dst), exist_ok=True)
                if os.path.exists(dst):
                    os.chmod(dst, os.stat(dst).st_mode | 0o200)
                shutil.copy2(b, dst)
                restored += 1
            elif rel in todo.get("update", []) and os.path.isfile(dst):
                # written by this update although it did not exist before (a file you had deleted): undo means it is gone again
                os.chmod(dst, os.stat(dst).st_mode | 0o200)
                os.remove(dst)
                removed += 1
        for rel in todo.get("add", []):
            p = self.path(rel)
            if os.path.isfile(p):
                os.chmod(p, os.stat(p).st_mode | 0o200)
                os.remove(p)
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
        before = read_json(os.path.join(bdir, "state-before.json"))
        if before is None:
            raise UpdateError("the backup %s is incomplete" % uid)
        out = self._rollback_dir(bdir, before)
        out["backup"] = uid
        return out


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
    text = archive.read("CHANGELOG.md").decode("utf-8", "replace")
    parts = re.split(r"^## ", text, flags=re.M)
    return ("## " + parts[1]).strip()[:2500] if len(parts) > 1 else ""


# ---- commands ----------------------------------------------------------------------------------------------------

def _overrides(args) -> dict:
    return {"repo": getattr(args, "repo", None), "ref": getattr(args, "ref", None), "channel": getattr(args, "channel", None)}


def _source(inst: Install, args) -> Source:
    src = load_source(inst.root, inst.cfg, _overrides(args))
    src.rate_file = os.path.join(inst.dir, RATE_FILE)
    return src


def _refuse_if_blocked(inst: Install, st: dict, allow_git: bool = False) -> None:
    if inst.pending_journal():
        raise UpdateError("an earlier update stopped half-way. Run `update recover` first (it restores the files it had changed).")
    if st.get("detached"):
        raise UpdateError("updates are switched off for this install because you chose to keep your own changes (`update detach`).\n"
                          "To update again: `update source set <your fork>` if your changes live in a fork, then `update attach`.")
    if inst.is_git_checkout() and not allow_git:
        raise UpdateError("this folder is a git checkout. Update it with git (git pull); the Nexdra updater is for installs that are not git checkouts.\n"
                          "Use --allow-git only if you know the two will not fight over the same files.")


def cmd_status(inst: Install, args) -> dict:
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
    waiting = _source(inst, args).rate_state()
    if waiting:
        return {"waiting": True, "rate_limit": waiting}
    out = cmd_check(inst, argparse.Namespace(**{**vars(args), "max_age": None}))
    out["waiting"] = False
    return out


def cmd_check(inst: Install, args) -> dict:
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
    if getattr(args, "allow_git", False):
        f.append("--allow-git")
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
    st = inst.state()
    _refuse_if_blocked(inst, st, getattr(args, "allow_git", False))
    handoff = getattr(args, "handoff", False)
    on_conflict = "overwrite" if getattr(args, "discard_changes", False) else args.on_conflict
    lock = None if handoff else inst.lock()  # in a hand-over the parent process holds the lock and the update mode
    mode = None
    try:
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
            cache = os.path.join(inst.dir, "cache")
            if os.path.isdir(cache):
                shutil.rmtree(cache, ignore_errors=True)  # the snapshot is not needed any more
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
    inst.state()
    lock = inst.lock()
    try:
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
    j = inst.pending_journal()
    if not j:
        return {"recovered": False, "mode_cleared": cleared, "note": "nothing to restore: no update was interrupted" + ("; the leftover update-mode marker was removed, so Nexdra accepts requests again" if cleared else "")}
    lock = inst.lock()
    try:
        bdir = os.path.join(inst.dir, "backups", j["id"])
        before = read_json(os.path.join(bdir, "state-before.json"))
        if before is None:
            raise UpdateError("the interrupted update left no backup record (%s). Files may be mixed; reinstall or run `update apply --on-conflict overwrite`." % j["id"])
        out = inst._rollback_dir(bdir, before)
        out["recovered"] = True
        return out
    finally:
        inst.unlock(lock)


def cmd_verify(inst: Install, args) -> dict:
    s = inst.status()
    s["clean"] = not s["modified"] and not s["missing"]
    return s


def cmd_restore(inst: Install, args) -> dict:
    st = inst.state()
    lock = inst.lock()
    try:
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
    st = inst.state()
    st["detached"] = True
    inst.save_state(st)
    return {"detached": True, "note": "Updates are off. Your changes stay as they are. `update attach` turns them on again."}


def cmd_attach(inst: Install, args) -> dict:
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
    return {"history": inst.state()["history"], "backups": inst.backups()}


COMMANDS = {"status": cmd_status, "check": cmd_check, "diff": cmd_diff, "apply": cmd_apply, "rollback": cmd_rollback, "recover": cmd_recover, "verify": cmd_verify,
            "restore": cmd_restore, "source": cmd_source, "detach": cmd_detach, "attach": cmd_attach, "protect": cmd_protect, "unprotect": cmd_protect, "history": cmd_history, "keygen": cmd_keygen, "sign": cmd_sign, "retry": cmd_retry, "notify": cmd_notify, "selftest": cmd_selftest, "pending": cmd_pending, "done": cmd_done, "notes": cmd_notes}


def render(cmd: str, d: dict) -> str:
    L = []
    if cmd == "status":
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
        if d["git_checkout"]:
            L.append("NOTE: this is a git checkout; update it with git.")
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
            L.append("WARNING: %d system file(s) were changed here, so `update apply` will refuse until they are restored (`update status` lists them)." % d["local_changes"])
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
        L.append("signature: %s" % (("valid (%s)" % sg.get("key")) if sg.get("status") == "valid" else sg.get("error") or sg.get("note") or sg.get("status", "?")))
        L.append("explanation: %s" % (", ".join(d["notes"]) if d.get("notes") else "MISSING: `update apply` will refuse (%s)" % d.get("notes_error", "")))
    elif cmd == "apply":
        if d.get("dry_run"):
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
        L += ["%s  %s -> %s  (%d file(s))" % (time.strftime("%Y-%m-%d %H:%M", time.localtime(h["at"])), h["from"], h["to"], h["changed"]) for h in d["history"]] or ["No updates installed yet."]
    else:
        L.append(d.get("note") or json.dumps(d))
    return "\n".join(L)


def build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(prog="nexdra update", description="Update the Nexdra harness from GitHub without git. System files only; your files are never touched.")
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
            sp.add_argument("--allow-git", action="store_true")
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
