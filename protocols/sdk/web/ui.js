// Reusable interface components built on semantic elements (button, ul/li, dialog roles) with the keyboard and screen-reader behaviour
// that the browser's own widgets would have given: focus trap and restore for dialogs, a listbox for choices, a live toast stack.
// No window.alert / confirm / prompt anywhere; no native <select>.
import { icon } from "./icons.js";

/** el("div", {class:"x", onclick: fn, "aria-label": "y"}, child, "text", ...) */
export function el(tag, props, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k === "class") e.className = v;
    else if (k === "dataset") Object.assign(e.dataset, v);
    else if (k.startsWith("on") && typeof v === "function") e.addEventListener(k.slice(2), v);
    else if (k === "text") e.textContent = v;
    else e.setAttribute(k, v === true ? "" : v);
  }
  for (const k of kids.flat()) if (k !== null && k !== undefined && k !== false) e.append(k.nodeType ? k : document.createTextNode(String(k)));
  return e;
}
export function iconButton(name, label, onclick, cls = "") {
  return el("button", { type: "button", class: "icon-btn " + cls, "aria-label": label, "data-tip": label, onclick }, icon(name));
}

// ---------- dialog: modal, focus trapped, focus restored, Escape closes unless it is busy ----------
const FOCUSABLE = 'a[href],button:not([disabled]),input:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';
let dialogDepth = 0;
export function openDialog({ title, body, actions = [], wide = false, dismissable = true, onClose, labelledBy }) {
  const opener = document.activeElement;
  const h = el("h2", { class: "dlg-title", id: "dlg-t" + ++dialogDepth, text: title });
  const box = el("div", { class: "dlg-box" + (wide ? " wide" : ""), role: "dialog", "aria-modal": "true", "aria-labelledby": labelledBy || h.id, tabindex: "-1" }, h, el("div", { class: "dlg-body" }, body));
  const foot = el("div", { class: "dlg-actions" });
  box.append(foot);
  const root = el("div", { class: "dlg-root" }, box);
  let closed = false, busy = false;
  const api = {
    box, foot, body: box.querySelector(".dlg-body"),
    setBusy(b) { busy = b; for (const x of foot.querySelectorAll("button")) x.disabled = b; },
    close(result) {
      if (closed) return; closed = true; root.remove(); document.removeEventListener("keydown", onKey, true);
      if (dialogDepth > 0) dialogDepth--;
      if (opener && opener.isConnected && typeof opener.focus === "function") opener.focus();
      if (onClose) onClose(result);
    },
  };
  const onKey = (e) => {
    if (!root.isConnected) return;
    if ([...document.querySelectorAll(".dlg-root")].pop() !== root) return; // only the top dialog reacts to keys
    if (e.key === "Escape" && dismissable && !busy) { e.stopPropagation(); api.close(); return; }
    if (e.key !== "Tab") return;
    const f = [...box.querySelectorAll(FOCUSABLE)].filter((x) => x.offsetParent !== null || x === document.activeElement);
    if (!f.length) { e.preventDefault(); box.focus(); return; }
    const first = f[0], last = f[f.length - 1];
    if (e.shiftKey && (document.activeElement === first || document.activeElement === box)) { e.preventDefault(); last.focus(); }
    else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
  };
  for (const a of actions) {
    foot.append(el("button", { type: "button", class: "btn " + (a.kind || ""), onclick: () => a.onclick(api), ...(a.id ? { id: a.id } : {}) }, a.label));
  }
  root.addEventListener("mousedown", (e) => { if (e.target === root && dismissable && !busy) api.close(); });
  document.addEventListener("keydown", onKey, true);
  document.body.append(root);
  const first = box.querySelector("[autofocus]") || box.querySelector("input,textarea") || foot.querySelector("button:last-child") || box;
  first.focus();
  return api;
}

/** A confirmation: resolves true only when the person presses the confirm button (and, if `typed` is given, typed that exact word). */
export function confirmDialog({ title, message, confirmLabel, cancelLabel, danger = false, typed = "", extra }) {
  return new Promise((resolve) => {
    let input = null;
    const body = el("div", {}, el("p", { class: "dlg-text", text: message }), extra || null);
    if (typed) { input = el("input", { type: "text", class: "field", autocomplete: "off", dir: "ltr", "aria-label": typed, placeholder: typed }); body.append(input); }
    let settled = false;
    const done = (v, api) => { if (settled) return; settled = true; resolve(v); api.close(); };
    const dlg = openDialog({
      title, body, onClose: () => { if (!settled) { settled = true; resolve(false); } },
      actions: [
        { label: cancelLabel, onclick: (api) => done(false, api) },
        { label: confirmLabel, kind: danger ? "danger-solid" : "primary", id: "dlg-confirm", onclick: (api) => { if (typed && input.value.trim() !== typed) { input.focus(); return; } done(true, api); } },
      ],
    });
    if (typed) { const b = dlg.foot.querySelector("#dlg-confirm"); b.disabled = true; input.addEventListener("input", () => { b.disabled = input.value.trim() !== typed; }); }
    else if (danger) dlg.foot.querySelector("button:first-child").focus(); // a destructive action never has focus by default
  });
}

// ---------- listbox select (replaces the native <select>) ----------
export function createSelect({ label, options, value, onChange }) {
  let current = value, open = false, active = 0;
  const id = "sel" + Math.random().toString(36).slice(2, 8);
  const btn = el("button", { type: "button", class: "select-btn", role: "combobox", "aria-haspopup": "listbox", "aria-expanded": "false", "aria-controls": id + "-l", "aria-label": label });
  const list = el("ul", { class: "select-list", role: "listbox", id: id + "-l", tabindex: "-1", hidden: true, "aria-label": label });
  const wrap = el("div", { class: "select" }, btn, list);
  const text = () => options.find((o) => o.value === current)?.label ?? "";
  const paint = () => {
    btn.textContent = ""; btn.append(el("span", { class: "select-val", text: text() }), icon("chevron", 14));
    list.textContent = "";
    options.forEach((o, i) => list.append(el("li", { role: "option", id: `${id}-o${i}`, "aria-selected": String(o.value === current), class: "opt" + (i === active ? " active" : "") + (o.value === current ? " on" : ""), onmousedown: (e) => { e.preventDefault(); pick(i); } }, o.label, o.value === current ? icon("check", 14) : null)));
    btn.setAttribute("aria-activedescendant", open ? `${id}-o${active}` : "");
  };
  const setOpen = (b) => { open = b; list.hidden = !b; btn.setAttribute("aria-expanded", String(b)); if (b) active = Math.max(0, options.findIndex((o) => o.value === current)); paint(); };
  const pick = (i) => { current = options[i].value; setOpen(false); paint(); btn.focus(); if (onChange) onChange(current); };
  btn.addEventListener("click", () => setOpen(!open));
  btn.addEventListener("blur", () => setTimeout(() => open && setOpen(false), 120));
  btn.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); if (!open) return setOpen(true); active = (active + (e.key === "ArrowDown" ? 1 : -1) + options.length) % options.length; paint(); }
    else if ((e.key === "Enter" || e.key === " ") && open) { e.preventDefault(); pick(active); }
    else if (e.key === "Escape" && open) { e.preventDefault(); e.stopPropagation(); setOpen(false); }
    else if (e.key === "Home" && open) { e.preventDefault(); active = 0; paint(); }
    else if (e.key === "End" && open) { e.preventDefault(); active = options.length - 1; paint(); }
  });
  paint();
  wrap.get = () => current;
  wrap.set = (v) => { current = v; paint(); };
  return wrap;
}

// ---------- toasts ----------
let toastHost = null;
export function toast(text, kind = "info", ms = 3600) {
  if (!toastHost) { toastHost = el("div", { class: "toasts", role: "status", "aria-live": "polite" }); document.body.append(toastHost); }
  const t = el("div", { class: "toast-item " + kind }, icon(kind === "error" ? "alert" : kind === "ok" ? "check" : "dot", 16), el("span", { text }));
  toastHost.append(t);
  while (toastHost.children.length > 4) toastHost.firstChild.remove();
  setTimeout(() => t.remove(), kind === "error" ? Math.max(ms, 6000) : ms);
}

/** A status badge: always icon + text, never colour alone. */
export function badge(kind, label) {
  const ic = { ok: "check", run: "loader", warn: "alert", bad: "alert", mute: "dot", wait: "clock", stop: "ban" }[kind] || "dot";
  return el("span", { class: "badge " + kind }, icon(ic, 12), label);
}

export function emptyState(title, hint) { return el("div", { class: "empty" }, el("strong", { text: title }), hint ? el("span", { text: hint }) : null); }
