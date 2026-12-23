// Settings the web interface may change, each as ONE fixed host call built here from validated fields.
// No client text becomes a host option name: every value is checked against a strict pattern and placed after a flag this file chooses.
// Secret values travel only on the host's standard input and are never returned, logged or echoed.
// Nothing here grants authority (no rules, trust, allow, approve): those stay with the person at the host.

export const PROVIDER_KINDS = ["gemini", "openrouter", "openai", "anthropic", "groq", "ollama-cloud", "cloudflare", "custom"] as const;
const NAME = /^[A-Za-z0-9][A-Za-z0-9._-]{0,47}$/;
const MODEL = /^[A-Za-z0-9][A-Za-z0-9._:\/@+-]{0,119}$/;
const ENVVAR = /^[A-Za-z_][A-Za-z0-9_]{0,63}$/;
const ACCOUNT = /^[A-Za-z0-9]{8,64}$/;
const MAX_SECRET = 8000;

export const MEMORY_FILE = "@MEMORY_FILE@"; // the bridge swaps this for a private temporary file holding `file`, and deletes it afterwards
export const MEMORY_REPORTS = ["stats", "search", "recent", "retrieved", "inspect", "sources", "health"];
const ID = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/;
const SCOPES = ["user", "project", "episodic"];
// ---- Workspace OS (the host's `wos` command: ONE JSON request on stdin, run as the person) ----
export const WOS_READ = ["status", "types", "get", "list", "relations", "dependents", "events", "grants", "providers", "revisions", "read_content", "check_file", "duplicates", "plan_get", "search", "collection_members", "inbox_list", "health", "portfolio", "attention", "context", "resume", "handover", "sync_status", "resolve", "check_design", "gc_blobs", "simulate", "mode_get"];
export const WOS_WRITE = ["create_project", "create_object", "update", "link", "unlink", "define_type", "grant_add", "grant_revoke", "import_file", "reference_file", "create_content", "replace_content", "restore_revision", "rename_file", "move_file", "copy_file", "trash_file", "restore_file", "export_file", "plan_create", "plan_execute", "plan_undo", "plan_cancel", "collection_create", "collection_add", "collection_remove", "inbox_capture", "inbox_suggest", "inbox_file", "rule_create", "watch", "backup_create", "plan_approve", "resolve_conflict", "rule_enable", "purge_file", "gc_delete", "sync_now", "sync_secret_create", "sync_secret_import", "backup_verify", "backup_snapshot", "mode_set", "backup_restore"];
const MAX_WOS = 1_500_000;
export type SettingsCall = { args: string[]; stdin?: string; file?: string; readOnly?: boolean } | { error: string };
const str = (v: unknown): v is string => typeof v === "string";

/** `route` is the path after /v1/settings/. The caller adds --state/--config and must pass `stdin` to the host without logging it. */
export function settingsCall(route: string, b: Record<string, unknown>): SettingsCall {
  const need = (cond: boolean, msg: string): SettingsCall | null => (cond ? null : { error: msg });
  switch (route) {
    case "providers": return { args: ["provider", "list"], readOnly: true };
    case "secrets": return { args: ["secrets", "list"], readOnly: true };
    case "model": {
      if (b.confirm !== true) return { error: "confirm: true is required to change the selected model" };
      if (!str(b.provider) || !NAME.test(b.provider)) return { error: "provider must be a configured provider name" };
      if (!str(b.model) || !MODEL.test(b.model)) return { error: "model must be a model id (letters, digits and . _ : / @ + -)" };
      return { args: ["model", "select", "--provider", b.provider, "--model", b.model, ...(b.noTools === true ? ["--no-tools"] : [])] };
    }
    case "provider": {
      if (b.confirm !== true) return { error: "confirm: true is required to add a provider" };
      if (!str(b.kind) || !(PROVIDER_KINDS as readonly string[]).includes(b.kind)) return { error: "unknown provider kind" };
      const name = str(b.name) && b.name ? b.name : b.kind;
      const bad = need(NAME.test(name), "name may use letters, digits, . _ - (max 48)"); if (bad) return bad;
      const args = ["provider", "add", "--name", name, "--kind", b.kind];
      if (b.kind === "cloudflare") { const e = need(str(b.accountId) && ACCOUNT.test(b.accountId), "a Cloudflare account id is required"); if (e) return e; args.push("--account-id", b.accountId as string); }
      if (b.baseUrl !== undefined && b.baseUrl !== "") {
        if (!str(b.baseUrl) || b.baseUrl.length > 300 || !/^https?:\/\/[^\s]+$/.test(b.baseUrl)) return { error: "baseUrl must be an http(s) address" };
        args.push("--base-url", b.baseUrl);
      } else if (b.kind === "custom") return { error: "a custom provider needs a baseUrl" };
      if (b.keyEnv !== undefined && b.keyEnv !== "") {
        if (!str(b.keyEnv) || !ENVVAR.test(b.keyEnv)) return { error: "keyEnv must be an environment variable NAME, not the key" };
        return { args: [...args, "--key-env", b.keyEnv] };
      }
      if (!str(b.key) || !b.key.trim() || b.key.length > MAX_SECRET || /[\r\n\0]/.test(b.key)) return { error: "send key (one line) or keyEnv (a variable name)" };
      return { args: [...args, "--key-stdin"], stdin: b.key + "\n" };
    }
    case "provider/remove": {
      if (b.confirm !== true) return { error: "confirm: true is required to remove a provider" };
      if (!str(b.name) || !NAME.test(b.name)) return { error: "name must be a provider name" };
      return { args: ["provider", "remove", "--name", b.name] };
    }
    case "secret": {
      if (b.confirm !== true) return { error: "confirm: true is required to store a secret" };
      if (!str(b.alias) || !NAME.test(b.alias)) return { error: "alias may use letters, digits, . _ - (max 48)" };
      if (!str(b.value) || !b.value || b.value.length > MAX_SECRET || /\0/.test(b.value)) return { error: "value is required (max 8000 characters)" };
      return { args: ["secrets", "set", b.alias], stdin: b.value.replace(/[\r\n]+$/, "") };
    }
    case "secret/revoke": {
      if (b.confirm !== true) return { error: "confirm: true is required to revoke a secret" };
      if (!str(b.alias) || !NAME.test(b.alias)) return { error: "alias must be a secret alias" };
      return { args: ["secrets", "revoke", b.alias] };
    }
    // ---- persistent memory (the host's `usermem` and `memory` commands) ----
    case "memory/status": return { args: ["usermem", "status"], readOnly: true };
    case "memory/list": {
      if (b.scope !== undefined && !(str(b.scope) && SCOPES.includes(b.scope))) return { error: "scope must be user, project or episodic" };
      return { args: ["usermem", "list", ...(b.scope ? ["--scope", b.scope as string] : [])], readOnly: true };
    }
    case "memory/export": return { args: ["usermem", "export"], readOnly: true };
    case "memory/report": {
      if (!str(b.sub) || !MEMORY_REPORTS.includes(b.sub)) return { error: "sub must be one of " + MEMORY_REPORTS.join(", ") };
      const words = str(b.q) ? b.q.replace(/\0/g, "").split(/\s+/).filter(Boolean).slice(0, 12) : [];
      if (words.some((w) => w.length > 80 || w.startsWith("-"))) return { error: "the query may not contain options or very long words" };
      if (b.sub === "inspect" && !(words.length === 1 && ID.test(words[0]))) return { error: "inspect needs one id" };
      return { args: ["memory", b.sub, ...words], readOnly: true };
    }
    case "memory/add": {
      if (b.confirm !== true) return { error: "confirm: true is required to save a memory" };
      if (!str(b.text) || !b.text.trim() || b.text.length > 4000 || b.text.includes("\0")) return { error: "text is required (up to 4000 characters)" };
      return { args: ["usermem", "add", "--text", b.text.trim()] };
    }
    case "memory/update": {
      if (b.confirm !== true) return { error: "confirm: true is required to change a memory" };
      if (!str(b.id) || !ID.test(b.id)) return { error: "id must be a memory id" };
      if (!str(b.text) || !b.text.trim() || b.text.length > 4000 || b.text.includes("\0")) return { error: "text is required (up to 4000 characters)" };
      return { args: ["usermem", "update", "--id", b.id, "--text", b.text.trim()] };
    }
    case "memory/forget": {
      if (b.confirm !== true) return { error: "confirm: true is required to forget a memory" };
      if (!str(b.id) || !ID.test(b.id)) return { error: "id must be a memory id" };
      return { args: ["usermem", "forget", "--id", b.id] };
    }
    case "memory/enable": {
      if (b.confirm !== true || typeof b.on !== "boolean") return { error: "send {on: true|false, confirm: true}" };
      return { args: ["usermem", b.on ? "on" : "off"] };
    }
    case "memory/clear": {
      if (b.confirm !== "CLEAR") return { error: 'send {"confirm":"CLEAR"} to erase every saved memory (it cannot be undone)' };
      return { args: ["usermem", "clear", "--confirm"] };
    }
    case "memory/import": {
      if (b.confirm !== true) return { error: "confirm: true is required to import memories" };
      if (!str(b.data) || !b.data.trim()) return { error: "data is required (a memory export)" };
      return { args: ["usermem", "import", "--file", MEMORY_FILE, ...(b.overwrite === true ? ["--confirm"] : [])], file: b.data };
    }
    // ---- AI Permissions screen (the host's `permissions-screen`, `lockdown` and `permissions-cancel` commands; person-only, never a chat operation) ----
    case "permissions": return { args: ["permissions-screen"], readOnly: true };
    case "permissions/lockdown": {
      if (b.confirm !== true) return { error: "confirm: true is required to change Emergency Lockdown" };
      if (typeof b.on !== "boolean") return { error: "on must be true or false" };
      return { args: ["lockdown", b.on ? "on" : "off"] };
    }
    case "permissions/cancel": {
      if (b.confirm !== true) return { error: "confirm: true is required to withdraw a prepared action" };
      if (!str(b.id) || !ID.test(b.id)) return { error: "id must be the id of a waiting action" };
      return { args: ["permissions-cancel", "--id", b.id] };
    }
    case "wos": {
      if (!str(b.action)) return { error: "action is required" };
      const read = WOS_READ.includes(b.action);
      if (!read && !WOS_WRITE.includes(b.action)) return { error: "unknown workspace action" };
      if (!read && b.confirm !== true) return { error: "confirm: true is required to change the workspace" };
      const { confirm: _c, ...rest } = b;
      const body = JSON.stringify(rest);
      if (body.length > MAX_WOS) return { error: "the request is too large" };
      return { args: ["wos"], stdin: body, readOnly: read };
    }
    default: return { error: "unknown setting" };
  }
}
export const SETTINGS_ROUTES = ["providers", "secrets", "model", "provider", "provider/remove", "secret", "secret/revoke", "memory/status", "memory/list", "memory/export", "memory/report", "memory/add", "memory/update", "memory/forget", "memory/enable", "memory/clear", "memory/import", "wos", "permissions", "permissions/lockdown", "permissions/cancel"];
