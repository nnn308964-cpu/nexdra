"""External Prompt Manager (spec part XIV).

Prompts live in files, never in business logic. A prompt file has a small header and a body:

    ---
    id: tasks/planning
    version: 1.0.0
    agent: planner            (optional)
    variables: goal, context  (required template variables)
    description: ...          (optional)
    ---
    Body with {{goal}} and {{context}}.

Security rule: a prompt only controls what the model is TOLD. It cannot grant anything: the header
accepts no permission-related keys (unknown keys make the file invalid), and this module imports
nothing from the permission system. Rendering is plain substitution; values are never re-scanned.
"""
from __future__ import annotations

import hashlib
import os
import re
from dataclasses import dataclass
from typing import Dict, List, Optional

NAME_RE = re.compile(r"^[a-z0-9_-]+(/[a-z0-9_-]+)*$")
VAR_RE = re.compile(r"\{\{\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}\}")
HEADER_KEYS = {"id", "version", "agent", "variables", "description"}
MAX_PROMPT_BYTES = 256 * 1024

# Used only when a file is missing or invalid; reported as a problem, never silent.
FALLBACKS = {
    "system/main": "You are Nexdra, an assistant that follows the instructions and permissions given by the runtime. "
                   "Say so when you cannot do something. Do not claim to have done work you have not done.",
}


class PromptError(Exception):
    pass


@dataclass(frozen=True)
class Prompt:
    name: str
    version: str
    agent: str
    variables: tuple
    body: str
    sha256: str
    description: str = ""


@dataclass(frozen=True)
class Rendered:
    text: str
    name: str
    version: str
    sha256: str
    fallback: bool = False

    def metadata(self) -> dict:
        """Recorded with execution metadata so a run can be tied to the exact prompt text."""
        return {"prompt": self.name, "version": self.version, "sha256": self.sha256, "fallback": self.fallback}


def parse_prompt(name: str, raw: str) -> Prompt:
    if len(raw.encode("utf-8")) > MAX_PROMPT_BYTES:
        raise PromptError("prompt file is too large")
    lines = raw.replace("\r\n", "\n").split("\n")
    if not lines or lines[0].strip() != "---":
        raise PromptError("missing header (file must start with ---)")
    try:
        end = lines.index("---", 1)
    except ValueError:
        raise PromptError("header is not closed with ---") from None
    header = {}
    for ln in lines[1:end]:
        if not ln.strip():
            continue
        if ":" not in ln:
            raise PromptError(f"bad header line: {ln!r}")
        k, v = ln.split(":", 1)
        k = k.strip()
        if k not in HEADER_KEYS:
            raise PromptError(f"unknown header key '{k}' (prompts cannot declare anything but {sorted(HEADER_KEYS)})")
        header[k] = v.strip()
    if header.get("id") != name:
        raise PromptError(f"header id '{header.get('id')}' does not match file name '{name}'")
    if not header.get("version"):
        raise PromptError("header has no version")
    variables = tuple(v.strip() for v in header.get("variables", "").split(",") if v.strip())
    for v in variables:
        if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", v):
            raise PromptError(f"bad variable name '{v}'")
    body = "\n".join(lines[end + 1:]).strip("\n")
    used = set(VAR_RE.findall(body))
    undeclared = used - set(variables)
    if undeclared:
        raise PromptError(f"body uses undeclared variables: {sorted(undeclared)}")
    unused = set(variables) - used
    if unused:
        raise PromptError(f"declared variables never used: {sorted(unused)}")
    return Prompt(name, header["version"], header.get("agent", ""), variables, body,
                  hashlib.sha256(raw.encode("utf-8")).hexdigest(), header.get("description", ""))


class PromptManager:
    def __init__(self, root: str):
        self.root = os.path.realpath(root)
        self._prompts: Dict[str, Prompt] = {}
        self._stamps: Dict[str, tuple] = {}
        self.problems: List[str] = []

    def _path(self, name: str) -> str:
        if not NAME_RE.match(name):
            raise PromptError(f"invalid prompt name '{name}'")
        p = os.path.realpath(os.path.join(self.root, name + ".md"))
        if os.path.commonpath([p, self.root]) != self.root:
            raise PromptError("prompt path escapes the prompt directory")
        return p

    def _load_one(self, name: str) -> bool:
        try:
            path = self._path(name)
            st = os.stat(path)
            with open(path, "r", encoding="utf-8") as f:
                raw = f.read(MAX_PROMPT_BYTES + 1)
            self._prompts[name] = parse_prompt(name, raw)  # replaced only if valid: safe reload
            self._stamps[name] = (st.st_mtime_ns, st.st_size)
            return True
        except (OSError, UnicodeDecodeError, PromptError) as e:
            self.problems.append(f"{name}: {e}")
            return False

    def load_all(self) -> List[str]:
        """Scans the directory. Returns the problem list (also kept in `self.problems`)."""
        self.problems = []
        if not os.path.isdir(self.root):
            self.problems.append(f"prompt directory missing: {self.root}")
            return list(self.problems)
        for dirpath, _dirs, files in os.walk(self.root):
            for f in sorted(files):
                if f.endswith(".md"):
                    rel = os.path.relpath(os.path.join(dirpath, f), self.root)[:-3].replace(os.sep, "/")
                    self._load_one(rel)
        return list(self.problems)

    def reload_changed(self) -> List[str]:
        """Re-reads files whose mtime or size changed. An invalid edit keeps the previous good version."""
        self.problems = []
        changed = []
        for name in list(self._prompts):
            try:
                st = os.stat(self._path(name))
            except (OSError, PromptError):
                self.problems.append(f"{name}: file disappeared; keeping last loaded version")
                continue
            if (st.st_mtime_ns, st.st_size) != self._stamps.get(name):
                if self._load_one(name):
                    changed.append(name)
                else:
                    self._stamps[name] = (st.st_mtime_ns, st.st_size)  # do not retry until edited again
        return changed

    def names(self) -> List[str]:
        return sorted(self._prompts)

    def for_agent(self, agent: str) -> List[Prompt]:
        return [p for n, p in sorted(self._prompts.items()) if p.agent == agent]

    def get(self, name: str) -> Prompt:
        if name not in self._prompts:
            self._load_one(name) if NAME_RE.match(name) else None
        if name in self._prompts:
            return self._prompts[name]
        raise PromptError(f"prompt '{name}' is not available")

    def render(self, name: str, variables: Optional[Dict[str, object]] = None) -> Rendered:
        variables = variables or {}
        try:
            p = self.get(name)
        except PromptError:
            if name in FALLBACKS and not variables:
                self.problems.append(f"{name}: using built-in fallback instructions")
                text = FALLBACKS[name]
                return Rendered(text, name, "fallback", hashlib.sha256(text.encode()).hexdigest(), True)
            raise
        missing = [v for v in p.variables if v not in variables]
        extra = [v for v in variables if v not in p.variables]
        if missing:
            raise PromptError(f"prompt '{name}' needs variables {missing}")
        if extra:
            raise PromptError(f"prompt '{name}' does not declare variables {extra}")
        for k, v in variables.items():
            if not isinstance(v, (str, int, float)) or isinstance(v, bool):
                raise PromptError(f"variable '{k}' must be text or a number")
        text = VAR_RE.sub(lambda m: str(variables[m.group(1)]), p.body)  # single pass: values are not re-scanned
        return Rendered(text, p.name, p.version, p.sha256)
