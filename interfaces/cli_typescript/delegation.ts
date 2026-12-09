// Session delegation by ordinary language: "you may create, edit and run build commands in this project for the whole session, don't ask me".
//
// Recognition is by fixed rules on the person's OWN typed line (Arabic and English); no model is involved and nothing the model or a tool
// says can trigger it. A recognised line never takes effect by itself: the interface shows the exact categories and the folder and asks for
// a yes. What it grants is small and bounded: Read, Write, Delete and Execute inside the current workspace, for this running session only
// (never stored, never inherited by a new session). Network, installs, secrets, external effects and administration always keep asking.
// An instruction that does not name what is allowed (or says nothing about the session or about not asking) is NOT a grant.

export type Delegation = { kind: "grant"; categories: string[]; broad: boolean } | { kind: "revoke"; categories: string[] | "all" };

const WORD = (alts: string[]) => new RegExp(`(?:^|[^\p{L}])(?:${alts.join("|")})(?=$|[^\p{L}])`, "iu");

/** A matcher for English whole words and Arabic stems (Arabic attaches prefixes: وتعدل, بتعديل, فتحذف), so Arabic is matched inside words. */
type Matcher = { test: (s: string) => boolean };
const m = (en: string[], ar: string[]): Matcher => {
  const re = WORD(en);
  return { test: (s) => re.test(s) || ar.some((a) => s.includes(a)) };
};

const CATEGORY_WORDS: Record<string, Matcher> = {
  WRITE: m(["create", "creating", "edit", "editing", "modify", "modifying", "write", "writing", "change", "changing", "update"], ["إنشاء", "انشاء", "تنشئ", "تنشي", "تعدل", "تعديل", "اكتب", "تكتب", "كتابة", "تغير", "تغيير", "تحديث", "تحدث"]),
  READ: m(["read", "reading", "inspect", "view"], ["تقرأ", "اقرأ", "قراءة", "تفحص"]),
  DELETE: m(["delete", "deleting", "remove", "removing", "erase"], ["تحذف", "احذف", "حذف", "تمسح", "امسح", "إزالة", "ازالة"]),
  EXECUTE: m(["run", "running", "execute", "executing", "build", "builds", "test", "tests"], ["تشغل", "شغل", "تشغيل", "تنفذ", "نفذ", "تنفيذ", "تبني", "ابني", "بناء", "الاختبار", "اختبر"]),
};

const ALLOW = m(["you are allowed", "you're allowed", "you may", "you can", "you have permission", "i allow you", "i authorize you", "i give you permission", "permission to", "allowed to"], ["مسموح", "أسمح", "اسمح", "أعطيك الإذن", "اعطيك الاذن", "الإذن", "الاذن", "تقدر", "يحق لك", "صلاحية"]);
const SESSION = m(["session", "this conversation", "this chat", "for now", "until i say", "throughout", "don't ask", "do not ask", "without asking", "no need to ask"], ["الجلسة", "هذه المحادثة", "طول ", "طوال", "حتى أقول", "ما تسأل", "لا تسأل", "دون سؤال", "دون الرجوع", "من غير ما"]);
const BROAD = m(["whatever is necessary", "whatever it takes", "everything necessary", "everything needed", "all that is needed"], ["كل ما يلزم", "كل اللازم", "ما يلزم", "اللي يلزم", "كل ما تحتاجه", "اللي تحتاجه"]);
const REVOKE = m(["revoke", "withdraw", "take back", "stop all", "remove permission", "no longer allowed"], ["سحبت", "اسحب", "سحب", "الغي", "ألغ", "إلغاء", "الغاء", "أوقف الصلاحيات", "وقف الصلاحيات"]);
const NEGATED = /(do not|don't|never|not allowed)|ممنوع|غير مسموح/iu;
const ONLY_READ = m(["only reading", "only use reading", "only allowed to use reading", "reading tools only", "only reading tools", "read only", "read-only"], ["فقط القراءة", "قراءة فقط", "للقراءة فقط"]);

/** What a typed line asks for, or null when it is an ordinary message. Pure; never throws. */
export function recognizeDelegation(raw: string): Delegation | null {
  const line = raw.trim();
  if (line.length < 8 || line.length > 400 || line.includes("```") || line.startsWith("/")) return null;
  const cats = Object.entries(CATEGORY_WORDS).filter(([, re]) => re.test(line)).map(([c]) => c);
  if (REVOKE.test(line)) {
    // "withdraw permission to delete files", "stop all temporary powers", "الغي الصلاحيات"
    const all = /\b(all|everything|temporary powers)\b|كل\s|جميع|الصلاحيات/iu.test(line) && cats.length === 0;
    if (all || cats.length === 0) return /permission|power|صلاح/iu.test(line) ? { kind: "revoke", categories: "all" } : null;
    return { kind: "revoke", categories: cats };
  }
  if (ONLY_READ.test(line)) return { kind: "revoke", categories: ["WRITE", "DELETE", "EXECUTE"] };
  if (NEGATED.test(line) && !SESSION.test(line)) return null;
  // A grant needs the three parts: an allowance, a statement that it lasts for the session / needs no asking, and either what is allowed or
  // an explicit "whatever is necessary". Anything vaguer ("do what you think is appropriate") is an ordinary message.
  if (!ALLOW.test(line) || !SESSION.test(line)) return null;
  if (cats.length > 0) return { kind: "grant", categories: orderCats(cats), broad: false };
  if (BROAD.test(line)) return { kind: "grant", categories: ["READ", "WRITE", "EXECUTE"], broad: true };
  return null;
}

const ORDER = ["READ", "WRITE", "DELETE", "EXECUTE"];
const orderCats = (c: string[]) => ORDER.filter((x) => c.includes(x));

/** The categories a delegation may ever hold. */
export const DELEGABLE = ORDER;

export type DelegationState = { categories: string[]; workspace: string; since: string };

/** The state after applying a recognised, CONFIRMED delegation to the current one. */
export function applyDelegation(cur: DelegationState | undefined, d: Delegation, workspace: string, now = new Date().toISOString()): DelegationState | undefined {
  if (d.kind === "grant") {
    const base = cur && cur.workspace === workspace ? cur.categories : [];
    return { categories: orderCats([...new Set([...base, ...d.categories])]), workspace, since: cur && cur.workspace === workspace ? cur.since : now };
  }
  if (!cur) return undefined;
  if (d.categories === "all") return undefined;
  const left = cur.categories.filter((c) => !(d.categories as string[]).includes(c));
  return left.length ? { ...cur, categories: left } : undefined;
}

/** The text that shows what a delegation is, for the confirmation and for the status. */
export function describeDelegation(c: string[], workspace: string): string[] {
  const nice: Record<string, string> = { READ: "read files", WRITE: "create and change files", DELETE: "delete files", EXECUTE: "run commands (build and test included)" };
  return [`  Allowed:  ${c.map((x) => nice[x] ?? x).join(", ")}`, `  Where:    ${workspace} (this folder only)`, "  Lasts:    this session only; a new session starts without it", "  Still asks: network access, installing, secrets, anything outside this folder"];
}
