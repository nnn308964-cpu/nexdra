#!/usr/bin/env python3
"""Generates the design-token blocks in the shell and TypeScript sources from design/tokens.json.
   python3 scripts/gen_tokens.py          rewrite the blocks
   python3 scripts/gen_tokens.py --check  exit 1 when a block is out of date"""
import json, os, re, sys
root = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
t = json.load(open(os.path.join(root, "design", "tokens.json")))

def sh_block():
    l = ["# BEGIN GENERATED TOKENS (design/tokens.json; run scripts/gen_tokens.py)"]
    for k, v in t["sgr"].items():
        l.append("NX_SGR_%s='%s'" % (k.upper(), v))
    for k, v in t["label"].items():
        l.append("NX_LABEL_%s='%s'" % (k.upper(), v))
    l.append("# END GENERATED TOKENS")
    return "\n".join(l)

def ts_block():
    l = ["// BEGIN GENERATED TOKENS (design/tokens.json; run scripts/gen_tokens.py)", "const SGR: Record<Style, string> = {", '  "": "",']
    for k, v in t["sgr"].items():
        l.append('  %s: "\\x1b[%sm",' % (k, v))
    l += ["};", "// END GENERATED TOKENS"]
    return "\n".join(l)

targets = [("bootstrap/posix/diagnostics.sh", "# BEGIN GENERATED TOKENS", "# END GENERATED TOKENS", sh_block()),
           ("interfaces/cli_typescript/ui/cell_buffer.ts", "// BEGIN GENERATED TOKENS", "// END GENERATED TOKENS", ts_block())]
stale = []
for rel, b, e, block in targets:
    p = os.path.join(root, rel); s = open(p).read()
    m = re.search(re.escape(b) + r".*?" + re.escape(e), s, re.S)
    if not m: print("missing markers in", rel); sys.exit(2)
    if m.group(0) != block:
        stale.append(rel)
        if "--check" not in sys.argv: open(p, "w").write(s[:m.start()] + block + s[m.end():])
if "--check" in sys.argv and stale:
    print("design tokens out of date in:", ", ".join(stale), "(run python3 scripts/gen_tokens.py)"); sys.exit(1)
print("design tokens:", "up to date" if not stale or "--check" not in sys.argv and False else "rewritten" if stale else "up to date")
