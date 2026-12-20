// Window manager: floating, movable, resizable windows with minimise / maximise / close, edge snapping, a taskbar and keyboard
// alternatives for every pointer gesture. It is presentation only: a window is a frame around content that the caller renders.
// Layout (position, size, maximised) is remembered per window id in this browser (local storage); content is never stored.
import { el } from "./ui.js";
import { icon } from "./icons.js";

const KEY = "nexdra_wm";
const MIN_W = 320, MIN_H = 200, STEP = 24, SNAP_EDGE = 8;

/** Keeps a window reachable: it may leave the screen only by a margin, never entirely, and never becomes tiny or larger than the screen. */
export function clampRect(r, b) {
  const w = Math.min(Math.max(r.w, MIN_W), Math.max(b.w, MIN_W)), h = Math.min(Math.max(r.h, MIN_H), Math.max(b.h, MIN_H));
  return { w, h, x: Math.min(Math.max(r.x, 48 - w), Math.max(b.w - 48, 0)), y: Math.min(Math.max(r.y, 0), Math.max(b.h - 40, 0)) };
}
/** Where a window snaps when released at the screen edge: left half, right half, or maximised (top). null = no snap. */
export function snapFor(px, py, b) {
  if (py <= SNAP_EDGE) return "max";
  if (px <= SNAP_EDGE) return { x: 0, y: 0, w: Math.floor(b.w / 2), h: b.h };
  if (px >= b.w - SNAP_EDGE) return { x: Math.ceil(b.w / 2), y: 0, w: Math.floor(b.w / 2), h: b.h };
  return null;
}

export function createWM({ host, bar, L }) {
  const wins = new Map();
  let z = 10, active = null, seed = 0;
  const small = () => window.matchMedia("(max-width: 860px)").matches;
  const bounds = () => ({ w: host.clientWidth, h: host.clientHeight });
  const readSaved = () => { try { return JSON.parse(localStorage.getItem(KEY) || "{}") || {}; } catch { return {}; } };
  const save = () => { try { const o = readSaved(); for (const [id, w] of wins) o[id] = { ...w.r, max: w.max }; localStorage.setItem(KEY, JSON.stringify(o)); } catch { /* storage may be unavailable */ } };

  function place(w) {
    const s = w.node.style; const b = bounds();
    w.node.classList.toggle("max", w.max || small());
    if (w.max || small()) { s.left = s.top = "0"; s.width = b.w + "px"; s.height = b.h + "px"; return; }
    w.r = clampRect(w.r, b); s.left = w.r.x + "px"; s.top = w.r.y + "px"; s.width = w.r.w + "px"; s.height = w.r.h + "px";
  }
  function paintBar() {
    bar.textContent = ""; bar.hidden = wins.size === 0; document.body.classList.toggle("has-wm", wins.size > 0);
    for (const [id, w] of wins) {
      const b = el("button", { type: "button", class: "tb-item" + (id === active && !w.min ? " on" : "") + (w.min ? " min" : ""), "aria-pressed": String(id === active && !w.min), title: w.title, onclick: () => { if (w.min) restore(id); else if (id === active) minimize(id); else focus(id); } },
        icon(w.icon || "files", 15), el("span", { class: "tb-t", text: w.title }));
      bar.append(b);
    }
  }
  function focus(id) {
    const w = wins.get(id); if (!w) return;
    if (w.min) return restore(id);
    active = id; w.node.style.zIndex = String(++z);
    for (const [k, o] of wins) o.node.classList.toggle("active", k === id);
    paintBar();
  }
  function minimize(id) { const w = wins.get(id); if (!w) return; w.min = true; w.node.hidden = true; if (active === id) { active = [...wins].filter(([, o]) => !o.min).map(([k]) => k).pop() || null; if (active) focus(active); } paintBar(); }
  function restore(id) { const w = wins.get(id); if (!w) return; w.min = false; w.node.hidden = false; place(w); focus(id); w.node.querySelector(".win-t").focus(); }
  function toggleMax(id) { const w = wins.get(id); if (!w) return; w.max = !w.max; place(w); save(); const b = w.node.querySelector(".win-max"); b.setAttribute("aria-label", L(w.max ? "wmRestore" : "wmMaximize")); b.title = b.getAttribute("aria-label"); }
  function close(id) { const w = wins.get(id); if (!w) return; wins.delete(id); w.node.remove(); try { w.onClose && w.onClose(); } catch { /* the window is gone either way */ } if (active === id) { active = [...wins.keys()].pop() || null; if (active) focus(active); } save(); paintBar(); }

  function drag(w, e) {
    if (small() || w.max || e.button !== 0 || e.target.closest("button")) return;
    const sx = e.clientX, sy = e.clientY, o = { ...w.r }; const t = e.currentTarget; t.setPointerCapture(e.pointerId); w.node.classList.add("moving");
    const mv = (ev) => { w.r = clampRect({ ...o, x: o.x + ev.clientX - sx, y: o.y + ev.clientY - sy }, bounds()); place(w); };
    const up = (ev) => {
      t.removeEventListener("pointermove", mv); t.removeEventListener("pointerup", up); t.removeEventListener("pointercancel", up); w.node.classList.remove("moving");
      const s = ev.type === "pointerup" ? snapFor(ev.clientX, ev.clientY, bounds()) : null;
      if (s === "max") { w.restoreR = o; w.max = true; } else if (s) { w.restoreR = o; w.r = s; }
      place(w); save();
    };
    t.addEventListener("pointermove", mv); t.addEventListener("pointerup", up); t.addEventListener("pointercancel", up);
  }
  function resize(w, dir, e) {
    if (small() || w.max || e.button !== 0) return; e.preventDefault();
    const sx = e.clientX, sy = e.clientY, o = { ...w.r }; const t = e.currentTarget; t.setPointerCapture(e.pointerId);
    const mv = (ev) => {
      const dx = ev.clientX - sx, dy = ev.clientY - sy; let { x, y, w: ww, h } = o;
      if (dir.includes("e")) ww = o.w + dx; if (dir.includes("s")) h = o.h + dy;
      if (dir.includes("w")) { ww = Math.max(MIN_W, o.w - dx); x = o.x + o.w - ww; } if (dir.includes("n")) { h = Math.max(MIN_H, o.h - dy); y = o.y + o.h - h; }
      w.r = clampRect({ x, y, w: ww, h }, bounds()); place(w);
    };
    const up = () => { t.removeEventListener("pointermove", mv); t.removeEventListener("pointerup", up); t.removeEventListener("pointercancel", up); save(); };
    t.addEventListener("pointermove", mv); t.addEventListener("pointerup", up); t.addEventListener("pointercancel", up);
  }
  /** Arrow keys move the focused title bar; Shift+arrows resize; Enter toggles maximise (the keyboard way to do everything the mouse does). */
  function keys(w, id, e) {
    if (e.target !== e.currentTarget) return;
    const d = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key];
    if (e.key === "Enter") { e.preventDefault(); toggleMax(id); return; }
    if (!d || small() || w.max) return; e.preventDefault();
    w.r = e.shiftKey ? { ...w.r, w: w.r.w + d[0] * STEP, h: w.r.h + d[1] * STEP } : { ...w.r, x: w.r.x + d[0] * STEP, y: w.r.y + d[1] * STEP };
    place(w); save();
  }

  /** Opens a window (or brings the existing one with this id forward). `render(body, win)` fills the content. Returns a handle. */
  function open({ id, title, icon: ic = "files", render, width = 560, height = 420, onClose }) {
    if (wins.has(id)) { const w = wins.get(id); if (w.min) restore(id); else focus(id); return handle(id); }
    const b = bounds(), saved = readSaved()[id], n = seed++ % 8;
    const r = clampRect(saved ? { x: saved.x, y: saved.y, w: saved.w, h: saved.h } : { x: Math.max(24, Math.round((b.w - width) / 2)) + n * 26, y: 56 + n * 26, w: width, h: height }, b);
    const titleId = "wt-" + id.replace(/[^a-z0-9]/gi, "");
    const body = el("div", { class: "win-b" });
    const tEl = el("span", { class: "win-title", id: titleId, text: title });
    const tbar = el("div", { class: "win-t", tabindex: "0", "aria-label": title + ". " + L("wmHint") },
      icon(ic, 15), tEl,
      el("button", { type: "button", class: "win-btn", "aria-label": L("wmMinimize"), title: L("wmMinimize"), onclick: () => minimize(id) }, icon("minus", 14)),
      el("button", { type: "button", class: "win-btn win-max", "aria-label": L("wmMaximize"), title: L("wmMaximize"), onclick: () => toggleMax(id) }, icon("square", 13)),
      el("button", { type: "button", class: "win-btn win-x", "aria-label": L("close"), title: L("close"), onclick: () => close(id) }, icon("close", 14)));
    const node = el("div", { class: "win", role: "dialog", "aria-modal": "false", "aria-labelledby": titleId, tabindex: "-1" }, tbar, body);
    const w = { node, r, title, icon: ic, max: !!(saved && saved.max), min: false, onClose, titleEl: tEl };
    wins.set(id, w);
    for (const dir of ["n", "s", "e", "w", "ne", "nw", "se", "sw"]) node.append(el("div", { class: "win-rs " + dir, "aria-hidden": "true", onpointerdown: (e) => resize(w, dir, e) }));
    node.addEventListener("pointerdown", () => focus(id), true);
    tbar.addEventListener("pointerdown", (e) => drag(w, e));
    tbar.addEventListener("dblclick", (e) => { if (!e.target.closest("button")) toggleMax(id); });
    tbar.addEventListener("keydown", (e) => keys(w, id, e));
    node.addEventListener("keydown", (e) => { if (e.key === "Escape" && !e.defaultPrevented && !e.target.closest("[role=listbox],input,textarea")) { e.stopPropagation(); close(id); } });
    host.append(node); place(w); focus(id); render(body, handle(id)); tbar.focus();
    return handle(id);
  }
  const handle = (id) => ({ id, close: () => close(id), focus: () => focus(id), setTitle: (t) => { const w = wins.get(id); if (w) { w.title = t; w.titleEl.textContent = t; paintBar(); } }, get open() { return wins.has(id); } });
  window.addEventListener("resize", () => { for (const w of wins.values()) place(w); });
  return { open, close, focus, minimize, restore, has: (id) => wins.has(id), get count() { return wins.size; } };
}
