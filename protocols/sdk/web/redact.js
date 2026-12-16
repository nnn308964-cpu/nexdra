// Removes secret-like text before anything the host or the model wrote is shown. Display-side defence in depth: the host keeps secrets out of
// events, and the bridge redacts command output; this covers model text, notices and errors. Mirrors redactSecrets in
// protocols/sdk/typescript/nexdra_commands.ts (a test checks that the two agree on the same samples).
const PATTERNS = [
  /\bBearer\s+[A-Za-z0-9._~+\/=-]{12,}/gi,
  /\b(sk|pk|rk)-[A-Za-z0-9_-]{16,}/g,
  /\bgh[pousr]_[A-Za-z0-9]{20,}/g,
  /\bgithub_pat_[A-Za-z0-9_]{20,}/g,
  /\bAIza[0-9A-Za-z_-]{30,}/g,
  /\bAKIA[0-9A-Z]{16}\b/g,
  /\bxox[abprs]-[A-Za-z0-9-]{10,}/g,
  /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(-----END [A-Z ]*PRIVATE KEY-----|$)/g,
  /\b(api[_-]?key|token|secret|password|passwd)(["']?\s*[:=]\s*["']?)[^\s"',;]{6,}/gi,
];
export function redact(text) {
  let s = String(text ?? "");
  for (const re of PATTERNS) s = s.replace(re, (m, a, b) => (typeof a === "string" && typeof b === "string" && /[:=]/.test(b) ? `${a}${b}[redacted]` : "[redacted]"));
  return s;
}
