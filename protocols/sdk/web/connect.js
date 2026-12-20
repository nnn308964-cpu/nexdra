// Providers, models, secrets and attachments for the web interface. It builds typed requests for the bridge's /v1/settings/* and /v1/attachments
// routes; it never builds host command lines. A secret is read from a masked field, sent once, and the field is cleared: it is not kept in
// page state, storage, the conversation or the URL, and the bridge never returns it.
import { el, openDialog, confirmDialog, createSelect, toast, badge, emptyState } from "./ui.js";
import { icon } from "./icons.js";

export const PROVIDER_KINDS = ["gemini", "openrouter", "openai", "anthropic", "groq", "ollama-cloud", "cloudflare", "custom"];
const NAME = /^[A-Za-z0-9][A-Za-z0-9._-]{0,47}$/;
const MODEL = /^[A-Za-z0-9][A-Za-z0-9._:/@+-]{0,119}$/;
const ENVVAR = /^[A-Za-z_][A-Za-z0-9_]{0,63}$/;
export const valid = { name: (v) => NAME.test(v), model: (v) => MODEL.test(v), envvar: (v) => ENVVAR.test(v) };
/** "provider/model" or "model" -> {provider, model}; the provider part is everything before the first slash. */
export function splitModel(arg) { const i = arg.indexOf("/"); return i > 0 ? { provider: arg.slice(0, i), model: arg.slice(i + 1) } : { provider: "", model: arg }; }
/** True when the text looks binary (a NUL character, or many replacement characters from a failed UTF-8 decode). */
export function looksBinary(text) { return text.includes("\u0000") || (text.length > 0 && (text.match(/�/g) || []).length / text.length > 0.01); }
export const fmtBytes = (n) => (n < 1024 ? n + " B" : (n / 1024).toFixed(1) + " KB");

/** deps: { api, L, redact, onChange } */
export function createConnect(deps) {
  const { api, L, redact } = deps;
  const field = (label, input, hint) => el("label", { class: "dlg-section" }, el("span", { class: "lbl", text: label }), input, hint ? el("p", { class: "note", text: hint }) : null);
  const text = (ph, extra = {}) => el("input", { type: "text", class: "field", autocomplete: "off", spellcheck: "false", dir: "ltr", placeholder: ph || "", ...extra });
  const secretInput = (label) => el("input", { type: "password", class: "field", autocomplete: "new-password", spellcheck: "false", dir: "ltr", "aria-label": label, "data-1p-ignore": "true", "data-lpignore": "true" });
  const err = () => el("p", { class: "status-line bad", role: "alert", hidden: true });
  const show = (n, m) => { n.hidden = !m; n.textContent = m || ""; };

  async function listProviders() { const j = await api("/v1/settings/providers"); return Array.isArray(j.output && j.output.providers) ? j.output.providers : []; }
  async function listSecrets() { const j = await api("/v1/settings/secrets"); return String((j.output && j.output.text) || "").split("\n").map((s) => s.trim()).filter((s) => s && !s.startsWith("(") && !/^No secrets/i.test(s)); }

  async function addProviderDialog(after) {
    const kind = createSelect({ label: L("provKind"), value: "openrouter", options: PROVIDER_KINDS.map((k) => ({ value: k, label: k })), onChange: sync });
    const name = text("openrouter"), url = text("https://…"), acct = text("account id"), env = text("GEMINI_API_KEY"), key = secretInput(L("provKey"));
    const how = createSelect({ label: L("provKeyHow"), value: "paste", options: [{ value: "paste", label: L("provPaste") }, { value: "env", label: L("provEnv") }], onChange: sync });
    const e = err();
    const rows = { acct: field(L("provAccount"), acct), url: field(L("provUrl"), url, L("provUrlHint")), key: field(L("provKey"), key, L("provKeyHint")), env: field(L("provEnvName"), env, L("provEnvHint")) };
    function sync() { rows.acct.hidden = kind.get() !== "cloudflare"; rows.url.hidden = kind.get() === "cloudflare"; rows.key.hidden = how.get() !== "paste"; rows.env.hidden = how.get() !== "env"; }
    const dlg = openDialog({ title: L("provAddTitle"), body: [el("p", { class: "dlg-text", text: L("provAddIntro") }), field(L("provKind"), kind), field(L("provName"), name, L("provNameHint")), rows.acct, rows.url, field(L("provKeyHow"), how), rows.key, rows.env, e],
      actions: [{ label: L("cancel"), onclick: (d) => { key.value = ""; d.close(); } }, { label: L("provAdd"), kind: "primary", onclick: async (d) => {
        const k = kind.get(), body = { confirm: true, kind: k, name: name.value.trim() || k };
        if (!valid.name(body.name)) return show(e, L("provBadName"));
        if (k === "cloudflare") body.accountId = acct.value.trim(); else if (url.value.trim()) body.baseUrl = url.value.trim();
        if (k === "custom" && !body.baseUrl) return show(e, L("provNeedUrl"));
        if (how.get() === "env") { if (!valid.envvar(env.value.trim())) return show(e, L("provBadEnv")); body.keyEnv = env.value.trim(); }
        else { if (!key.value.trim()) return show(e, L("provNeedKey")); body.key = key.value; }
        d.setBusy(true); show(e, "");
        try { await api("/v1/settings/provider", body); key.value = ""; body.key = ""; toast(L("provAdded", { name: body.name }), "info"); d.close(true); if (after) after(); }
        catch (x) { show(e, L("cmdFailed") + ": " + redact(x.message)); } finally { key.value = ""; d.setBusy(false); }
      } }] });
    sync(); return dlg;
  }

  async function modelDialog(prefill) {
    let providers = [];
    try { providers = await listProviders(); } catch (x) { return toast(L("cmdFailed") + ": " + redact(x.message), "error"); }
    if (!providers.length) return noProviders();
    const pre = prefill ? splitModel(prefill) : { provider: "", model: "" };
    const sel = providers.find((p) => p.selected) || providers[0];
    const prov = createSelect({ label: L("ovProvider"), value: providers.some((p) => p.name === pre.provider) ? pre.provider : sel.name, options: providers.map((p) => ({ value: p.name, label: p.name + (p.selected ? " ✓" : "") })) });
    const model = text("model id", { value: pre.model || "" }), e = err();
    return openDialog({ title: L("modelTitle"), body: [el("p", { class: "dlg-text", text: L("modelIntro") }), field(L("ovProvider"), prov), field(L("ovModel"), model), e],
      actions: [{ label: L("cancel"), onclick: (d) => d.close() }, { label: L("modelApply"), kind: "primary", onclick: async (d) => {
        const m = model.value.trim(); if (!valid.model(m)) return show(e, L("modelBad"));
        d.setBusy(true); show(e, "");
        try { await api("/v1/settings/model", { confirm: true, provider: prov.get(), model: m }); toast(L("modelSet", { m: prov.get() + "/" + m }), "info"); d.close(true); if (deps.onChange) deps.onChange(); }
        catch (x) { show(e, L("cmdFailed") + ": " + redact(x.message)); d.setBusy(false); }
      } }] });
  }
  function noProviders() {
    return openDialog({ title: L("modelTitle"), body: [el("p", { class: "dlg-text", text: L("noProviders") })], actions: [{ label: L("cancel"), onclick: (d) => d.close() }, { label: L("provAdd"), kind: "primary", onclick: (d) => { d.close(); addProviderDialog(deps.onChange); } }] });
  }

  async function providersDialog() {
    const list = el("div", {});
    const dlg = openDialog({ title: L("provTitle"), body: [list], wide: true, actions: [{ label: L("modelTitle"), onclick: () => { dlg.close(); modelDialog(""); } }, { label: L("provAddTitle"), onclick: () => { dlg.close(); addProviderDialog(() => { if (deps.onChange) deps.onChange(); providersDialog(); }); } }, { label: L("close"), kind: "primary", onclick: (d) => d.close() }] });
    async function paint() {
      list.textContent = "";
      let ps; try { ps = await listProviders(); } catch (x) { return void list.append(el("p", { class: "status-line bad", text: L("cmdFailed") + ": " + redact(x.message) })); }
      if (!ps.length) return void list.append(emptyState(L("noProviders")));
      for (const p of ps) list.append(el("div", { class: "list-card" }, el("span", { class: "nm", text: p.name + (p.selected ? "  ✓" : "") }), el("span", { class: "ds", text: `${p.kind} · ${p.base_url || ""}` }),
        el("span", {}, badge(p.key === "stored" || p.key === "env" ? "ok" : "warn", L("provKeyState", { s: String(p.key) })), " ",
          el("button", { type: "button", class: "btn danger", onclick: async () => { if (await confirmDialog({ title: L("provRemoveTitle"), message: L("provRemoveMsg", { name: p.name }), confirmLabel: L("provRemove"), cancelLabel: L("cancel"), danger: true })) { try { await api("/v1/settings/provider/remove", { confirm: true, name: p.name }); toast(L("provRemoved", { name: p.name }), "info"); if (deps.onChange) deps.onChange(); paint(); } catch (x) { toast(L("cmdFailed") + ": " + redact(x.message), "error"); } } } }, L("provRemove")))));
    }
    paint(); return dlg;
  }

  async function secretsDialog() {
    const list = el("div", {}), alias = text("GITHUB_TOKEN"), value = secretInput(L("secValue")), e = err();
    async function paint() {
      list.textContent = "";
      let al; try { al = await listSecrets(); } catch (x) { return void list.append(el("p", { class: "status-line bad", text: L("cmdFailed") + ": " + redact(x.message) })); }
      if (!al.length) return void list.append(el("p", { class: "note", text: L("secNone") }));
      for (const a of al) list.append(el("div", { class: "list-card" }, el("span", { class: "nm", text: a }), el("span", { class: "ds", text: L("secHidden") }),
        el("button", { type: "button", class: "btn danger", onclick: async () => { if (await confirmDialog({ title: L("secRevokeTitle"), message: L("secRevokeMsg", { a }), confirmLabel: L("secRevoke"), cancelLabel: L("cancel"), danger: true })) { try { await api("/v1/settings/secret/revoke", { confirm: true, alias: a }); toast(L("secRevoked", { a }), "info"); paint(); } catch (x) { toast(L("cmdFailed") + ": " + redact(x.message), "error"); } } } }, L("secRevoke"))));
    }
    const dlg = openDialog({ title: L("secTitle"), wide: true, body: [el("p", { class: "dlg-text", text: L("secIntro") }), list, el("div", { class: "cat-h", text: L("secAdd") }), field(L("secAlias"), alias, L("secAliasHint")), field(L("secValue"), value, L("secValueHint")), e],
      actions: [{ label: L("close"), onclick: (d) => { value.value = ""; d.close(); } }, { label: L("secStore"), kind: "primary", onclick: async (d) => {
        if (!valid.name(alias.value.trim())) return show(e, L("provBadName"));
        if (!value.value) return show(e, L("secNeedValue"));
        d.setBusy(true); show(e, "");
        try { await api("/v1/settings/secret", { confirm: true, alias: alias.value.trim(), value: value.value }); toast(L("secStored", { a: alias.value.trim() }), "info"); alias.value = ""; paint(); }
        catch (x) { show(e, L("cmdFailed") + ": " + redact(x.message)); } finally { value.value = ""; d.setBusy(false); }
      } }] });
    paint(); return dlg;
  }
  return { providersDialog, addProviderDialog, modelDialog, secretsDialog };
}

// ---------- attachments: text files only, saved by the bridge exactly as sent ----------
/** Longer text than this is sent as an attached file instead of message text (1,000 characters, the same as the terminal's default in attachments.ts). */
export const LONG_TEXT_CHARS = 1000;
export const isLongText = (t) => String(t).length > LONG_TEXT_CHARS;

export function createAttachments(deps) {
  const { api, L, onChange } = deps;
  const items = []; // {name, filename, chars, bytes, reference}
  const readText = (file) => new Promise((res, rej) => { const r = new FileReader(); r.onerror = () => rej(new Error(L("attReadFail"))); r.onload = () => res(String(r.result)); r.readAsText(file); });
  async function add(files) {
    for (const f of files) {
      try {
        const text = await readText(f);
        if (!text.trim()) throw new Error(L("attEmpty", { f: f.name }));
        if (looksBinary(text)) throw new Error(L("attBinary", { f: f.name }));
        const j = await api("/v1/attachments", { filename: f.name, text });
        if (!items.some((i) => i.name === j.name)) items.push({ name: j.name, filename: f.name, chars: j.chars, bytes: j.bytes, reference: j.reference });
      } catch (e) { toast(e.message, "error"); }
    }
    onChange();
  }
  let seq = 0;
  /** Attach text as a file (pasted or typed text that is too long for the message). Returns the stored file name, or "" on failure. */
  async function addText(text, base = "pasted-text") {
    const before = items.length; await add([new File([text], `${base}-${++seq}.txt`, { type: "text/plain" })]);
    if (items.length <= before) return "";
    const it = items[items.length - 1]; it.filename = it.name; onChange(); // show the stored name (pasted-content-001.txt), the one the agent will read
    return it.name;
  }
  const remove = (name) => { const i = items.findIndex((x) => x.name === name); if (i >= 0) items.splice(i, 1); onChange(); };
  /** The message to send and the attachment names, then forgets them (the files stay in the state folder, like the terminal's). */
  function take(prompt) { const names = items.map((i) => i.name); const refs = items.map((i) => i.reference); items.length = 0; onChange(); return { prompt: refs.length ? prompt + "\n\n" + refs.join("\n") : prompt, names }; }
  function chips() {
    return items.map((i) => el("span", { class: "chip att", title: i.filename }, icon("files", 13), el("span", { class: "nm", text: i.filename }), el("span", { class: "sz", text: fmtBytes(i.bytes) }),
      el("button", { type: "button", class: "chip-x", "aria-label": L("attRemove", { f: i.filename }), onclick: () => remove(i.name) }, icon("close", 12))));
  }
  return { add, addText, take, chips, get count() { return items.length; }, clear() { items.length = 0; onChange(); } };
}
