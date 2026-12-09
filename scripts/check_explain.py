#!/usr/bin/env python3
"""CI check for docs/explain: every page has a title, a Summary and a Commands line; every command a page names exists in
docs/COMMANDS.md; pages stay small; INDEX.md is current. Exit code 0 only when all of that holds."""
import importlib.util
import os
import re
import sys


def _load_generator():
    """Loads scripts/gen_explain.py by path (the software-bill-of-materials check treats an `import` of a sibling script as a third-party
    package, so the generator is loaded explicitly instead)."""
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "gen_explain.py")
    spec = importlib.util.spec_from_file_location("gen_explain", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


gen_explain = _load_generator()

MAX_PAGE_TOKENS = 700
MAX_INDEX_TOKENS = 1500


def commands_doc():
    with open(os.path.join(gen_explain.ROOT, "docs", "COMMANDS.md"), encoding="utf-8") as f:
        return f.read()


def main():
    problems = []
    doc = commands_doc()
    ps = gen_explain.pages()
    if not ps:
        problems.append("docs/explain has no pages")
    for p in ps:
        f = p["file"]
        if not p["title"] or p["title"] != p["slug"]:
            problems.append("{0}: the first line must be '# {1}'".format(f, p["slug"]))
        if not p["summary"]:
            problems.append("{0}: no 'Summary:' line".format(f))
        if not p["commands"]:
            problems.append("{0}: no 'Commands:' line".format(f))
        if p["tokens"] > MAX_PAGE_TOKENS:
            problems.append("{0}: about {1} tokens, more than {2}".format(f, p["tokens"], MAX_PAGE_TOKENS))
        for c in re.findall(r"nexdra\s+([a-z][a-z-]*)", p["commands"]):
            # The command must be documented as `nexdra <command>` (a table row or a list) in COMMANDS.md.
            if not re.search(r"`nexdra {0}[ `\[]".format(re.escape(c)), doc) and not re.search(r"`nexdra {0}`".format(re.escape(c)), doc):
                problems.append("{0}: 'nexdra {1}' is not documented in docs/COMMANDS.md".format(f, c))
    index_tokens = gen_explain.tokens(gen_explain.render(ps)) if ps else 0
    if index_tokens > MAX_INDEX_TOKENS:
        problems.append("INDEX.md is about {0} tokens, more than {1}".format(index_tokens, MAX_INDEX_TOKENS))
    if ps and gen_explain.main(["--check"]) != 0:
        problems.append("INDEX.md is stale")
    for p in problems:
        print("explain: " + p)
    print("explain files: {0} page(s), {1}".format(len(ps), "OK" if not problems else "{0} problem(s)".format(len(problems))))
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
