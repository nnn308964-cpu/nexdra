#!/usr/bin/env python3
"""Nexdra update system: a small, git-like updater for the harness itself. Standard library only.

It compares THREE versions of every system file, the way git merges do:

    base    what the last update (or the first adoption) installed        -> .nexdra-install/state.json
    local   what is on disk now
    remote  what the chosen GitHub repository contains

  remote == base                      nothing changed upstream
  remote != base and local == base    safe: add / update / delete the file
  remote != base and local != base    CONFLICT: you edited a system file; nothing is overwritten unless you say so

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


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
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
        if not merged["user_zones"]:
            merged["user_zones"] = ["local/**", ".nexdra-portable/**", ".nexdra-install/**", ".nexdra/**", "target/**", ".git/**", "node_modules/**"]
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
            h = hashlib.sha256()
            with self.z.open(info) as f:
                for chunk in iter(lambda: f.read(1 << 20), b""):
                    h.update(chunk)
            out[rel] = [h.hexdigest(), bool((info.external_attr >> 16) & 0o111)]
        return out

    def read(self, rel: str) -> bytes:
        with self.z.open(self.entries[rel]) as f:
            return f.read()

    def close(self) -> None:
        self.z.close()


# ---- the three-way plan ------------------------------------------------------------------------------------------

def make_plan(base: dict, local: dict, remote: dict) -> dict:
    """Classifies every system file. Pure: no disk access, so the rules are easy to test."""
    plan = {"add": [], "update": [], "delete": [], "conflict": [], "modified": [], "missing": [], "same": []}
    for p in sorted(set(base) | set(local) | set(remote)):
        b, l, r = (base.get(p) or [None])[0], (local.get(p) or [None])[0], (remote.get(p) or [None])[0]
        if r == b:
            if l != b and b is not None:
                (plan["missing"] if l is None else plan["modified"]).append(p)  # you changed or removed it; upstream did not
            continue
        if l == b:  # untouched locally, changed upstream: safe
            plan["add" if b is None else "delete" if r is None else "update"].append(p)
        elif l == r:
            plan["same"].append(p)  # you already have the new content
        else:
            plan["conflict"].append(p)
    return plan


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

    def describe(self) -> dict:
        return {"repo": self.repo, "ref": self.ref, "channel": self.channel, "api_base": self.api_base, "token_env": self.token_env}

    def _request(self, url: str, accept: str, timeout: float = 30.0):
        headers = {"Accept": accept, "User-Agent": "Nexdra-Updater/1", "X-GitHub-Api-Version": "2022-11-28"}
        token = os.environ.get(self.token_env or "NEXDRA_UPDATE_TOKEN", "")
        if token:
            headers["Authorization"] = "Bearer " + token
        opener = urllib.request.build_opener(_NoAuthOnRedirect())
        try:
            return opener.open(urllib.request.Request(url, headers=headers), timeout=timeout)
        except urllib.error.HTTPError as e:
            body = e.read(300).decode("utf-8", "replace")
            if e.code == 404:
                raise UpdateError("GitHub does not know %s (ref %s). Check the repository name and branch; a private repository needs a token in the variable %s. %s" % (self.repo, self.ref, self.token_env or "NEXDRA_UPDATE_TOKEN", body[:120]))
            if e.code in (401, 403) and "rate limit" in body.lower():
                raise UpdateError("GitHub's rate limit for anonymous requests is used up. Wait, or put a token in %s." % (self.token_env or "NEXDRA_UPDATE_TOKEN"))
            if e.code in (401, 403):
                raise UpdateError("GitHub refused the request (%d). A private repository needs a token in %s." % (e.code, self.token_env or "NEXDRA_UPDATE_TOKEN"))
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
