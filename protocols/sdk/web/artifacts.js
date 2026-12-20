// Artifacts: the code, pages and documents the assistant wrote into the conversation, opened in their own windows.
// This is a view over text that is already on the page (fenced code blocks of assistant messages). It adds no endpoint and no tool;
// it is not the core's "artifact" (stored tool output that the agent re-reads with the `artifact` tool).
import { el } from "./ui.js";
import { icon } from "./icons.js";
import { renderMarkdown } from "./md.js";

const EXT = { html: "html", markdown: "md", md: "md", css: "css", javascript: "js", js: "js", typescript: "ts", ts: "ts", json: "json", python: "py", py: "py", rust: "rs", rs: "rs", go: "go", java: "java", c: "c", cpp: "cpp", bash: "sh", sh: "sh", shell: "sh", yaml: "yml", yml: "yml", toml: "toml", sql: "sql", xml: "xml", svg: "svg", text: "txt", txt: "txt" };
export const MIN_LINES = 6;

/** Describes one code block. Returns null when it is too small to be worth a window (a snippet stays in the message). */
export function describeBlock(lang, text, index) {
  const l = String(lang || "").toLowerCase().replace(/[^a-z0-9+#-]/g, "");
  const lines = String(text).replace(/\n$/, "").split("\n").length;
  const kind = l === "html" || l === "svg" ? "page" : l === "markdown" || l === "md" ? "document" : "code";
  if (kind === "code" && lines < MIN_LINES) return null;
  const ext = EXT[l] || "txt";
  const first = (String(text).split("\n").find((x) => x.trim()) || "").trim();
  const m = /([A-Za-z0-9_.\/-]+\.[A-Za-z0-9]{1,6})\b/.exec(/^(\/\/|#|<!--|\/\*|--)/.test(first) ? first : ""); // a leading "// path/to/file.ext" comment names the file
  const name = m ? m[1].split("/").pop() : `artifact-${index + 1}.${ext}`;
  return { index, lang: l || "text", kind, lines, name, ext, text: String(text).replace(/\n$/, "") };
}

/** The artifacts of the assistant's messages currently on the page, in reading order. */
export function collect(root) {
  const out = [];
  for (const pre of root.querySelectorAll(".msg.assistant pre, .turn pre")) {
    if (pre.closest(".fview, .cmdcard, .mem")) continue;
    const code = pre.querySelector("code") || pre, cls = [...code.classList, ...pre.classList].find((c) => c.startsWith("language-"));
    const d = describeBlock(cls ? cls.slice(9) : pre.dataset.lang, [...(code.childNodes)].filter((n) => !(n.nodeType === 1 && n.matches && n.matches(".copy-code"))).map((n) => n.textContent).join(""), out.length);
    if (d) out.push(d);
  }
  return out;
}

/** Fills `body` with a viewer for text: Preview/Source tabs for pages and documents, copy and download. */
export function renderViewer(body, { name, kind, text, ext, L, toast }) {
  body.textContent = "";
  const view = el("div", { class: "art-view" });
  const src = () => el("pre", { class: "art-src", tabindex: "0", text });
  const preview = () => {
    if (kind === "page") { const fr = el("iframe", { sandbox: "", title: name, class: "art-frame" }); fr.srcdoc = text; return fr; } // no scripts, no network, no top navigation
    const d = el("div", { class: "art-doc bubble" }); d.innerHTML = renderMarkdown(text); return d;
  };
  const show = (mode) => { view.textContent = ""; view.append(mode === "preview" ? preview() : src()); for (const b of tabs.children) b.setAttribute("aria-pressed", String(b.dataset.m === mode)); };
  const tabs = el("div", { class: "art-tabs", role: "group", "aria-label": L("artView") });
  if (kind !== "code") for (const m of ["preview", "source"]) tabs.append(el("button", { type: "button", class: "btn", "data-m": m, onclick: () => show(m) }, L(m === "preview" ? "artPreview" : "artSource")));
  const copy = el("button", { type: "button", class: "btn", onclick: async () => { try { await navigator.clipboard.writeText(text); toast(L("copied")); } catch { toast(L("copyFail"), "error"); } } }, icon("files", 14), L("copyCode"));
  const dl = el("button", { type: "button", class: "btn", onclick: () => { const a = el("a", { href: URL.createObjectURL(new Blob([text], { type: "text/plain;charset=utf-8" })), download: name }); a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 4000); } }, icon("zip", 14), L("artDownload"));
  body.append(el("div", { class: "art-bar" }, tabs, el("span", { class: "sp" }), copy, dl), view);
  show(kind === "code" ? "source" : "preview");
}

/** The Artifacts window: a list of what is on the page; choosing one opens a viewer window. */
export function openArtifacts({ wm, L, toast, root }) {
  return wm.open({ id: "artifacts", title: L("artTitle"), icon: "files", width: 420, height: 380, render: (body, win) => {
    const paint = () => {
      const items = collect(root); body.textContent = "";
      if (!items.length) { body.append(el("p", { class: "note art-empty", text: L("artEmpty") })); return; }
      body.append(el("p", { class: "note", text: L("artIntro") }), el("div", { class: "art-list" }, items.map((a) => el("button", { type: "button", class: "art-row", onclick: () => openOne(a) },
        el("span", { class: "nm", dir: "ltr", text: a.name }), el("span", { class: "meta", text: L("art_" + a.kind) + " · " + L("artLines", { n: a.lines }) })))));
    };
    paint();
    let t = 0; const mo = new MutationObserver(() => { clearTimeout(t); t = setTimeout(() => { if (win.open) paint(); else mo.disconnect(); }, 400); }); mo.observe(root, { childList: true, subtree: true, characterData: true });
  } });
  function openOne(a) { openText({ wm, L, toast, id: "art-" + a.name + "-" + a.index, ...a }); }
}
/** Opens text (an artifact or a project file) in a viewer window. */
export function openText({ wm, L, toast, id, name, kind, text, ext }) {
  return wm.open({ id, title: name, icon: "files", width: 640, height: 460, render: (body) => renderViewer(body, { name, kind, text, ext, L, toast }) });
}
