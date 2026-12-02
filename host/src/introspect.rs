//! `nexdra-host memory <sub>` and `nexdra-host thinking <sub>`: read-only reports built from data that already exists on
//! disk (the memory store through the existing Memory Engine / lifecycle API, the retrieval log, the agent execution
//! trace and the context telemetry). Neither command starts a model or makes a network request, and neither writes
//! anything the model will see. Where a fact was not recorded the report says so; nothing is inferred or invented.
//! `thinking` shows observable decisions and, only when a provider supplied one, a short reasoning summary. It never shows
//! raw chain of thought (Nexdra does not collect it).

use nexdra_kernel::json::Value;
use nexdra_kernel::tracelog;
use nexdra_memory::lifecycle::MemoryView;
use nexdra_state::ctxintel::History;
use std::path::Path;

pub struct Args<'a> {
    pub sub: &'a str,
    pub rest: Vec<String>,
    pub conversation: Option<&'a str>,
    pub lang: &'a str,
    pub limit: usize,
}

#[derive(Clone, Copy)]
struct L(bool); // true = Arabic

impl L {
    fn t<'a>(&self, en: &'a str, ar: &'a str) -> &'a str {
        if self.0 {
            ar
        } else {
            en
        }
    }
}

pub fn lang_of(flag: Option<&str>) -> &'static str {
    let v = flag.map(String::from).or_else(|| std::env::var("NEXDRA_LANG").ok()).or_else(|| std::env::var("LANG").ok()).unwrap_or_default().to_lowercase();
    if v.starts_with("ar") {
        "ar"
    } else {
        "en"
    }
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}
fn n(v: &Value, k: &str) -> Option<u64> {
    match v.get(k) {
        Some(Value::Num(x)) if *x >= 0.0 => Some(*x as u64),
        _ => None,
    }
}
fn clip(t: &str, max: usize) -> String {
    let t = t.replace('\n', " ");
    if t.chars().count() <= max {
        t
    } else {
        t.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}
fn ago(ts: u64) -> String {
    let d = nexdra_state::ctxintel::now_ts().saturating_sub(ts);
    if d < 90 {
        format!("{}s", d)
    } else if d < 5400 {
        format!("{}m", d / 60)
    } else if d < 172_800 {
        format!("{}h", d / 3600)
    } else {
        format!("{}d", d / 86_400)
    }
}
fn ts_of(v: &Value) -> u64 {
    n(v, "ts").unwrap_or(0)
}
fn data(v: &Value) -> Value {
    v.get("data").cloned().unwrap_or(Value::Null)
}

// ------------------------------------------------------------------------------------------------ memory

fn memory_scopes(conv: &str) -> Vec<String> {
    vec!["global".into(), "project:default".into(), format!("conversation:{}", conv), "user:local".into()]
}

pub fn memory(state: &Path, a: &Args) -> Result<String, String> {
    let l = L(a.lang == "ar");
    let dir = state.join("memory2");
    let conv = a.conversation.map(String::from).or_else(|| tracelog::newest(&state.join("trace"), &["memory-retrievals"])).unwrap_or_else(|| "none".into());
    if !dir.exists() {
        return Ok(format!(
            "{}\n",
            l.t(
                "No memory yet. Nothing has been remembered in this state folder; the model decides what is worth keeping as you work.",
                "لا توجد ذاكرة بعد. لم يُحفظ شيء في مجلد الحالة هذا؛ النموذج يقرر ما يستحق الحفظ أثناء العمل."
            )
        ));
    }
    let scopes = nexdra_memory_tools::Scopes { project: "default".into(), conversation: conv.clone(), user: "local".into() };
    // Opens the existing Memory Engine (the same code the agent uses). A second process cannot open a store that a running
    // session holds; that is reported, not worked around.
    let mt = nexdra_memory_tools::MemoryTool::with_autonomy(&dir, scopes, 24_000, true).map_err(|e| {
        if e.to_lowercase().contains("lock") {
            format!(
                "{}: {}",
                l.t("the memory store is in use by a running Nexdra session; try again when it is idle", "مخزن الذاكرة مستخدم من جلسة Nexdra قيد التشغيل؛ أعد المحاولة عندما تكون خاملة"),
                e
            )
        } else {
            e
        }
    })?;
    let all = list_memories(&mt, &conv);
    match a.sub {
        "" | "overview" => Ok(mem_overview(&mt, &all, state, &conv, l)),
        "stats" => Ok(mem_stats(&mt, &all, l)),
        "search" => {
            let q = a.rest.join(" ");
            if q.trim().is_empty() {
                return Err(l.t("usage: /memory search <query>", "الاستخدام: /memory search <استعلام>").into());
            }
            mem_search(&mt, &q, a.limit, &conv, l)
        }
        "recent" => Ok(mem_recent(&all, a.limit, l)),
        "retrieved" => Ok(mem_retrieved(state, &conv, l)),
        "inspect" => mem_inspect(&mt, a.rest.first().map(|x| x.as_str()).unwrap_or(""), &conv, l),
        "sources" => mem_sources(&mt, &all, a.rest.first().map(|x| x.as_str()), &conv, a.limit, l),
        "health" => mem_health(&mt, &all, l),
        o => Err(format!("{} '{}'. /memory [stats|search <q>|recent|retrieved|inspect <id>|sources [id]|health]", l.t("unknown sub-command", "أمر فرعي غير معروف"), o)),
    }
}

fn list_memories(mt: &nexdra_memory_tools::MemoryTool, conv: &str) -> Vec<MemoryView> {
    let mut out = Vec::new();
    for sc in memory_scopes(conv) {
        let mut after: Option<String> = None;
        for _ in 0..40 {
            let Ok(batch) = mt.engine.in_namespace(&sc, after.as_deref(), 250) else { break };
            if batch.is_empty() {
                break;
            }
            after = batch.last().map(|r| r.id.clone());
            let more = batch.len() == 250;
            out.extend(batch.iter().filter(|r| r.kind == "memory" && !r.deleted).map(nexdra_memory::lifecycle::view_of));
            if !more {
                break;
            }
        }
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.updated));
    out
}

fn mem_line(v: &MemoryView, width: usize) -> String {
    format!("{}  [{}] {}  {}", v.id, v.scope, v.category, clip(&nexdra_memory_tools::redact(&v.text), width))
}

fn mem_overview(mt: &nexdra_memory_tools::MemoryTool, all: &[MemoryView], state: &Path, conv: &str, l: L) -> String {
    let mut o = format!("{}\n", l.t("MEMORY", "الذاكرة"));
    if all.is_empty() {
        o += &format!(
            "{}\n",
            l.t(
                "No active memories yet. Nothing is invented: the list fills only when the model (or you) saves something.",
                "لا توجد ذكريات نشطة بعد. لا شيء مُختلَق: تمتلئ القائمة فقط عندما يحفظ النموذج (أو أنت) شيئًا."
            )
        );
    } else {
        let mut sc: std::collections::BTreeMap<&str, usize> = Default::default();
        for m in all {
            *sc.entry(m.scope.as_str()).or_default() += 1;
        }
        o += &format!("{}: {}\n", l.t("Active memories", "الذكريات النشطة"), all.len());
        for (k, c) in sc {
            o += &format!("  {:<24} {}\n", k, c);
        }
    }
    let st = mt.engine.stats();
    o += &format!("{}: {} {}\n", l.t("Journal size", "حجم السجل"), st.get("journal_bytes").and_then(|x| x.as_i64()).unwrap_or(0), l.t("bytes", "بايت"));
    o += &format!("{}: {}\n", l.t("Retrievals recorded for this conversation", "عمليات الاسترجاع المسجلة لهذه المحادثة"), retrievals(state, conv).len());
    o += &format!(
        "{}\n",
        l.t("More: /memory stats | search <q> | recent | retrieved | inspect <id> | sources | health", "المزيد: /memory stats | search <q> | recent | retrieved | inspect <id> | sources | health")
    );
    o
}

fn mem_stats(mt: &nexdra_memory_tools::MemoryTool, all: &[MemoryView], l: L) -> String {
    let mut o = format!("{}\n", l.t("MEMORY STATS", "إحصاءات الذاكرة"));
    let by = |f: &dyn Fn(&MemoryView) -> String| {
        let mut m: std::collections::BTreeMap<String, usize> = Default::default();
        for v in all {
            *m.entry(f(v)).or_default() += 1;
        }
        m
    };
    o += &format!("{}: {}\n", l.t("Active memories", "الذكريات النشطة"), all.len());
    for (title, m) in [
        (l.t("By category", "حسب الفئة"), by(&|v| v.category.clone())),
        (l.t("By knowledge", "حسب المعرفة"), by(&|v| v.knowledge.label().to_string())),
        (l.t("By trust", "حسب الثقة"), by(&|v| v.trust.label().to_string())),
    ] {
        o += &format!("{}: {}\n", title, m.iter().map(|(k, c)| format!("{}={}", k, c)).collect::<Vec<_>>().join(", "));
    }
    let now = nexdra_memory::util::now_ms();
    o += &format!("{}: {}\n", l.t("Expired but still stored", "منتهية الصلاحية ولا تزال مخزنة"), all.iter().filter(|v| v.valid_until.map(|t| t < now).unwrap_or(false)).count());
    let st = mt.engine.stats();
    let g = |k: &str| st.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
    o += &format!("{}: records_written={} journal_bytes={} segments={} lexical_docs={}\n", l.t("Engine", "المحرك"), g("records_written"), g("journal_bytes"), g("journal_segments"), g("lexical_docs"));
    let models = st.get("models").and_then(|m| m.as_array()).map(|a| a.len()).unwrap_or(0);
    o += &format!("{}: {}\n", l.t("Embedding models", "نماذج التضمين"), if models == 0 { l.t("none (lexical search only)", "لا يوجد (بحث نصي فقط)").to_string() } else { models.to_string() });
    o
}

fn mem_search(mt: &nexdra_memory_tools::MemoryTool, q: &str, limit: usize, conv: &str, l: L) -> Result<String, String> {
    let scopes = memory_scopes(conv);
    let mut sr = nexdra_memory::hybrid::SearchRequest::new(q, &scopes.iter().map(|x| x.as_str()).collect::<Vec<_>>());
    sr.kinds = vec!["memory".into()];
    sr.limit = limit.clamp(1, 30);
    let r = nexdra_memory::hybrid::search(&mt.engine, &sr).map_err(|e| e.to_string())?;
    let mut o = format!("{} \"{}\"  ({}: {})\n", l.t("SEARCH", "بحث"), clip(q, 60), l.t("confidence", "الثقة"), r.confidence.label());
    let mut n_hits = 0;
    for h in &r.hits {
        if let Ok(v) = mt.life.get(&h.id, &scopes) {
            n_hits += 1;
            o += &format!("{}. {}\n", n_hits, mem_line(&v, 90));
        }
    }
    if n_hits == 0 {
        o += &format!("{}{}\n", l.t("No matching memory.", "لا توجد ذاكرة مطابقة."), r.empty_reason.as_ref().map(|x| format!(" ({})", x)).unwrap_or_default());
    }
    for f in &r.failures {
        o += &format!("! {}: {}\n", f.0.label(), f.1);
    }
    o += &format!(
        "{}\n",
        l.t("(A local lookup for you; nothing was sent to any model and it is not logged as a model retrieval.)", "(بحث محلي لك؛ لم يُرسل شيء إلى أي نموذج ولا يُسجَّل كاسترجاع للنموذج.)")
    );
    Ok(o)
}

fn mem_recent(all: &[MemoryView], limit: usize, l: L) -> String {
    let mut o = format!("{}\n", l.t("RECENT MEMORIES", "أحدث الذكريات"));
    if all.is_empty() {
        return o + l.t("No memories yet.\n", "لا توجد ذكريات بعد.\n");
    }
    for v in all.iter().take(limit.clamp(1, 30)) {
        o += &format!("{} ago  {}\n", ago(v.updated / 1000), mem_line(v, 80));
    }
    o
}

fn retrievals(state: &Path, conv: &str) -> Vec<Value> {
    tracelog::read(&state.join("trace").join("memory-retrievals.jsonl")).into_iter().filter(|v| s(v, "conversation") == conv).collect()
}

fn ids_of(v: &Value, k: &str) -> Vec<String> {
    v.get(k).and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|i| i.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn mem_retrieved(state: &Path, conv: &str, l: L) -> String {
    let all = retrievals(state, conv);
    let mut o = format!("{}\n", l.t("MEMORY RETRIEVED FOR THE CURRENT REQUEST", "الذاكرة المسترجعة للطلب الحالي"));
    // "Current request" = since the last run started in this conversation's trace, when the trace knows it.
    let tr = tracelog::read(&tracelog::file_for(&state.join("trace"), conv));
    let since = tr.iter().filter(|v| s(v, "kind") == "agent.run.started").map(ts_of).max();
    let cur: Vec<&Value> = all.iter().filter(|v| since.map(|t| ts_of(v) >= t).unwrap_or(true)).collect();
    if cur.is_empty() {
        o += &format!(
            "{}\n",
            l.t(
                "No memory was retrieved during the most recent request: the model did not search or load memory, so none was added to its context.",
                "لم تُسترجع أي ذاكرة أثناء أحدث طلب: لم يبحث النموذج في الذاكرة أو يحمّلها، فلم يُضف شيء إلى سياقه."
            )
        );
        if !all.is_empty() {
            o += &format!("{}: {}.\n", l.t("Retrievals from earlier requests in this conversation", "عمليات استرجاع من طلبات أسبق في هذه المحادثة"), all.len());
        }
        return o;
    }
    let skip = cur.len().saturating_sub(12);
    for v in cur.iter().skip(skip) {
        let (ret, dropped) = (ids_of(v, "returned_ids"), ids_of(v, "dropped_ids"));
        o += &format!("{} ago  {}  \"{}\"\n", ago(ts_of(v)), s(v, "action"), clip(&s(v, "query"), 50));
        o += &format!("    {}: {}\n", l.t("returned to the model", "أُعيدت إلى النموذج"), if ret.is_empty() { "-".into() } else { ret.join(", ") });
        if !dropped.is_empty() {
            o += &format!("    {}: {}\n", l.t("found but cut by the budget (NOT given to the model)", "وُجدت لكن قُطعت بسبب الميزانية (لم تُعطَ للنموذج)"), dropped.join(", "));
        }
        if let Some(note) = v.get("note").filter(|x| !matches!(x, Value::Null)) {
            let sf = s(note, "sufficiency");
            if !sf.is_empty() {
                o += &format!("    {}: {}\n", l.t("sufficiency", "الكفاية"), sf);
            }
        }
    }
    o += &format!(
        "{}\n",
        l.t(
            "Returned = placed in the model's context as a tool result. Whether the model relied on it is not observable and is not claimed.",
            "المُعادة = وُضعت في سياق النموذج كنتيجة أداة. لا يمكن رصد ما إذا اعتمد عليها النموذج ولا ندّعي ذلك."
        )
    );
    o
}

fn mem_inspect(mt: &nexdra_memory_tools::MemoryTool, id: &str, conv: &str, l: L) -> Result<String, String> {
    if id.is_empty() {
        return Err(l.t("usage: /memory inspect <id>", "الاستخدام: /memory inspect <المعرّف>").into());
    }
    let sc = memory_scopes(conv);
    let v = mt.life.get(id, &sc).map_err(|e| format!("{}: {}", l.t("cannot inspect", "تعذّر الفحص"), e))?;
    let mut o = format!("{} {}\n", l.t("MEMORY", "ذاكرة"), v.id);
    let expires = v.valid_until.map(|t| format!("{} ({})", t / 1000, if t < nexdra_memory::util::now_ms() { "expired" } else { "valid" })).unwrap_or_else(|| l.t("never", "أبدًا").to_string());
    for (k, val) in [
        (l.t("Scope", "النطاق"), v.scope.clone()),
        (l.t("Category", "الفئة"), v.category.clone()),
        (l.t("Text", "النص"), nexdra_memory_tools::redact(&v.text)),
        (l.t("Knowledge", "المعرفة"), v.knowledge.label().to_string()),
        (l.t("Trust", "الثقة"), v.trust.label().to_string()),
        (l.t("Confidence", "درجة الثقة"), format!("{:.2}", v.confidence)),
        (l.t("Importance", "الأهمية"), format!("{:.2}", v.importance)),
        (l.t("Version", "الإصدار"), v.ver.to_string()),
        (l.t("State", "الحالة"), v.state.clone()),
        (l.t("Updated", "آخر تحديث"), format!("{} ago", ago(v.updated / 1000))),
        (l.t("Expires", "تنتهي"), expires),
        (l.t("Sources", "المصادر"), if v.source_refs.is_empty() { l.t("none recorded", "لا يوجد مسجَّل").into() } else { v.source_refs.join(", ") }),
        (l.t("Derived from", "مشتقة من"), if v.derived_from.is_empty() { "-".into() } else { v.derived_from.join(", ") }),
    ] {
        o += &format!("{:<14} {}\n", k, clip(&val, 400));
    }
    if let Ok(lines) = mt.life.trace(id, &sc) {
        o += &format!("{}:\n", l.t("History", "السجل"));
        for t in lines.iter().take(12) {
            o += &format!("  - {}\n", clip(&nexdra_memory_tools::redact(t), 110));
        }
    }
    Ok(o)
}

fn mem_sources(mt: &nexdra_memory_tools::MemoryTool, all: &[MemoryView], id: Option<&str>, conv: &str, limit: usize, l: L) -> Result<String, String> {
    let mut o = format!("{}\n", l.t("MEMORY SOURCES (provenance)", "مصادر الذاكرة (المنشأ)"));
    let picked: Vec<MemoryView> = match id {
        Some(i) => vec![mt.life.get(i, &memory_scopes(conv)).map_err(|e| e.to_string())?],
        None => all.iter().take(limit.clamp(1, 20)).cloned().collect(),
    };
    if picked.is_empty() {
        return Ok(o + l.t("No memories, so no sources.\n", "لا ذكريات، إذن لا مصادر.\n"));
    }
    for v in &picked {
        o += &format!(
            "{}  ({}, {})\n    {}: {}\n",
            v.id,
            v.trust.label(),
            v.knowledge.label(),
            l.t("from", "من"),
            if v.source_refs.is_empty() { l.t("no source recorded", "لا مصدر مسجَّل").to_string() } else { v.source_refs.join(", ") }
        );
        if !v.derived_from.is_empty() {
            o += &format!("    {}: {}\n", l.t("derived from", "مشتقة من"), v.derived_from.join(", "));
        }
    }
    Ok(o)
}

fn mem_health(mt: &nexdra_memory_tools::MemoryTool, all: &[MemoryView], l: L) -> Result<String, String> {
    let mut o = format!("{}\n", l.t("MEMORY HEALTH", "صحة الذاكرة"));
    let v = mt.engine.verify().map_err(|e| e.to_string())?;
    o += &format!("{}: {}\n", l.t("Integrity check", "فحص السلامة"), if v.ok() { l.t("OK", "سليم") } else { l.t("PROBLEMS FOUND", "توجد مشكلات") });
    o += &format!(
        "  journal {}  (damage {})\n  catalog {}\n  lexical index {}\n  orphan relations {}\n",
        if v.store_ok { "ok" } else { "BAD" },
        v.store_damage,
        if v.catalog.ok() { "ok" } else { "BAD" },
        if v.lexical_bad.is_empty() { "ok".to_string() } else { format!("BAD: {}", v.lexical_bad.join(",")) },
        v.orphan_relations
    );
    for (m, bad, cov) in &v.vector_models {
        o += &format!("  vectors {}: bad={} coverage={:.0}%\n", m, bad, cov * 100.0);
    }
    let now = nexdra_memory::util::now_ms();
    let expired = all.iter().filter(|x| x.valid_until.map(|t| t < now).unwrap_or(false)).count();
    let nosrc = all.iter().filter(|x| x.source_refs.is_empty()).count();
    let low = all.iter().filter(|x| x.confidence < 0.4).count();
    o += &format!("{}: {} expired, {} without a source, {} low-confidence (<0.40)\n", l.t("Quality", "الجودة"), expired, nosrc, low);
    let pending = mt.life.pending(&memory_scopes("none"), 50).map(|p| p.len()).unwrap_or(0);
    o += &format!("{}: {}\n", l.t("Proposals awaiting approval", "مقترحات بانتظار الموافقة"), pending);
    Ok(o)
}

// ------------------------------------------------------------------------------------------------ thinking

struct Run {
    id: String,
    lines: Vec<Value>,
}

fn load_runs(state: &Path, conv: &str) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for v in tracelog::read(&tracelog::file_for(&state.join("trace"), conv)) {
        if s(&v, "kind") == "agent.run.started" || runs.is_empty() {
            runs.push(Run { id: s(&v, "run_id"), lines: Vec::new() });
        }
        runs.last_mut().unwrap().lines.push(v);
    }
    runs
}

struct StepView {
    step: u64,
    model: String,
    input: Option<u64>,
    output: Option<u64>,
    cached: Option<u64>,
    reported: bool,
    finish: String,
    asked: Vec<String>,
    summary: Option<String>,
    results: Vec<(String, String)>,
    events: Vec<String>,
}

fn steps_of(run: &Run) -> Vec<StepView> {
    let mut out: Vec<StepView> = Vec::new();
    let mut cur_step: u64 = 0;
    for v in &run.lines {
        let d = data(v);
        let kind = s(v, "kind");
        if let Some(st) = n(&d, "step") {
            cur_step = st;
        }
        if kind == "agent.step.started" || (kind == "agent.model.responded" && out.iter().all(|x| x.step != cur_step)) {
            out.push(StepView {
                step: cur_step,
                model: String::new(),
                input: None,
                output: None,
                cached: None,
                reported: false,
                finish: String::new(),
                asked: vec![],
                summary: None,
                results: vec![],
                events: vec![],
            });
        }
        let Some(sv) = out.iter_mut().find(|x| x.step == cur_step) else { continue };
        match kind.as_str() {
            "agent.model.responded" => {
                sv.model = s(&d, "model");
                sv.reported = d.get("usage_reported").and_then(|x| x.as_bool()).unwrap_or(false);
                if sv.reported {
                    sv.input = n(&d, "input_tokens");
                    sv.output = n(&d, "output_tokens");
                    sv.cached = n(&d, "cached_tokens");
                }
                sv.finish = s(&d, "finish_reason");
                sv.asked = d.get("tool_names").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect()).unwrap_or_default();
                sv.summary = d.get("reasoning_summary").and_then(|x| x.as_str()).map(String::from);
            }
            "agent.tool.result" => sv.results.push((s(&d, "tool"), s(&d, "status"))),
            "agent.plan.rejected" | "agent.plan.required" | "agent.plan.deviation" | "agent.tool.not_loaded" | "agent.tool.repeat_blocked" | "agent.causality.refused" | "agent.model.empty_reply" => {
                let tool = s(&d, "tool");
                sv.events.push(kind.trim_start_matches("agent.").to_string() + &if tool.is_empty() { String::new() } else { format!(" ({})", tool) })
            }
            _ => {}
        }
    }
    out
}

fn finished(run: &Run) -> Option<Value> {
    run.lines.iter().rev().find(|v| s(v, "kind") == "agent.run.finished").map(data)
}

pub fn thinking(state: &Path, a: &Args) -> Result<String, String> {
    let l = L(a.lang == "ar");
    let tdir = state.join("trace");
    let conv = a.conversation.map(String::from).or_else(|| tracelog::newest(&tdir, &["memory-retrievals"])).or_else(|| History::new(state).latest_conversation());
    let Some(conv) = conv else {
        return Ok(format!(
            "{}\n",
            l.t(
                "Nothing to show yet: no request has run in this state folder. After the first request, /thinking shows what the agent actually did (steps, tools, plan, tokens).",
                "لا شيء لعرضه بعد: لم يُشغَّل أي طلب في مجلد الحالة هذا. بعد أول طلب سيعرض /thinking ما فعله الوكيل فعليًا (الخطوات، الأدوات، الخطة، الرموز)."
            )
        ));
    };
    let runs = load_runs(state, &conv);
    if runs.is_empty() && a.sub != "context" {
        return Ok(format!(
            "{}\n",
            l.t(
                "No execution trace recorded for this conversation (it may have expired, or no agent run happened here).",
                "لا يوجد تتبع تنفيذ مسجَّل لهذه المحادثة (ربما انتهت صلاحيته أو لم يجرِ أي تشغيل للوكيل هنا)."
            )
        ));
    }
    let run = runs.last();
    let need = || run.ok_or_else(|| "no run".to_string());
    match a.sub {
        "" | "overview" => Ok(th_overview(need()?, &runs, l)),
        "summary" => Ok(th_summary(need()?, l)),
        "plan" => Ok(th_plan(need()?, l)),
        "steps" => Ok(th_steps(need()?, l)),
        "tools" => Ok(th_tools(need()?, l)),
        "context" => Ok(th_context(state, &conv, run, l)),
        "tokens" => Ok(th_tokens(state, &conv, need()?, l)),
        "history" => Ok(th_history(&runs, a.limit, l)),
        o => Err(format!("{} '{}'. /thinking [summary|plan|steps|tools|context|tokens|history]", l.t("unknown sub-command", "أمر فرعي غير معروف"), o)),
    }
}

fn sum_tokens(sv: &[StepView]) -> (Option<u64>, Option<u64>, usize) {
    let rep: Vec<&StepView> = sv.iter().filter(|x| x.reported).collect();
    if rep.is_empty() {
        return (None, None, 0);
    }
    (Some(rep.iter().filter_map(|x| x.input).sum()), Some(rep.iter().filter_map(|x| x.output).sum()), rep.len())
}

fn outcome_of(run: &Run, l: L) -> String {
    finished(run).map(|d| s(&d, "outcome")).filter(|x| !x.is_empty()).unwrap_or_else(|| l.t("not finished (still running, or the process ended)", "لم ينتهِ (قيد التشغيل أو انتهت العملية)").to_string())
}

fn th_overview(run: &Run, runs: &[Run], l: L) -> String {
    let sv = steps_of(run);
    let tools: usize = sv.iter().map(|x| x.results.len()).sum();
    let (ti, to, nrep) = sum_tokens(&sv);
    let has_summary = sv.iter().any(|x| x.summary.is_some());
    let has_plan = run.lines.iter().any(|v| s(v, "kind").starts_with("plan."));
    let mut o = format!("{}\n", l.t("THINKING — latest request", "التفكير — أحدث طلب"));
    o += &format!("{}: {}\n", l.t("Outcome", "النتيجة"), outcome_of(run, l));
    o += &format!("{}: {}   {}: {}\n", l.t("Model steps", "خطوات النموذج"), sv.len(), l.t("Tool calls", "استدعاءات الأدوات"), tools);
    let tok = match (ti, to) {
        (Some(i), Some(x)) => format!(
            "in {} / out {}{}",
            i,
            x,
            if nrep < sv.len() { format!("  ({} {} {} {})", nrep, l.t("of", "من"), sv.len(), l.t("steps reported usage", "خطوات أبلغت الاستهلاك")) } else { String::new() }
        ),
        _ => l.t("unavailable (the provider reported no usage)", "غير متاح (لم يبلّغ المزوّد عن الاستهلاك)").to_string(),
    };
    o += &format!("{}: {}\n", l.t("Tokens (provider-reported)", "الرموز (من المزوّد)"), tok);
    o += &format!(
        "{}: {}\n",
        l.t("Plan", "الخطة"),
        if has_plan {
            l.t("submitted (see /thinking plan)", "قُدمت (انظر /thinking plan)")
        } else {
            l.t("none recorded (not required, or not submitted)", "لا يوجد مسجَّل (غير مطلوبة أو لم تُقدَّم)")
        }
    );
    o += &format!(
        "{}: {}\n",
        l.t("Reasoning summary", "ملخص الاستدلال"),
        if has_summary {
            l.t("provided by the provider (see /thinking summary)", "قدّمه المزوّد (انظر /thinking summary)")
        } else {
            l.t("not provided by this provider; /thinking summary shows the observed decision trace instead", "لم يقدمه هذا المزوّد؛ يعرض /thinking summary تتبّع القرارات المرصود بدلًا منه")
        }
    );
    o += &format!("{}: {}\n", l.t("Earlier requests kept", "طلبات أسبق محفوظة"), runs.len().saturating_sub(1));
    o += &format!("{}\n", l.t("Local report: no model request was made to produce it.", "تقرير محلي: لم يُرسل أي طلب إلى نموذج لإنتاجه."));
    o
}

fn th_summary(run: &Run, l: L) -> String {
    let sv = steps_of(run);
    let mut o = format!("{}\n", l.t("REASONING SUMMARY", "ملخص الاستدلال"));
    if sv.iter().any(|x| x.summary.is_some()) {
        o += &format!("{}\n", l.t("Provider-supplied summaries (not raw reasoning):", "ملخصات قدّمها المزوّد (وليست الاستدلال الخام):"));
        for x in sv.iter().filter(|x| x.summary.is_some()) {
            o += &format!("  {} {}: {}\n", l.t("step", "الخطوة"), x.step, x.summary.as_deref().unwrap_or(""));
        }
        o += &format!("{}\n", l.t("Observed decisions:", "القرارات المرصودة:"));
    } else {
        o += &format!(
            "{}\n",
            l.t(
                "This provider did not supply a reasoning summary, so none is shown. Nexdra does not collect or show raw hidden reasoning. What was observed:",
                "لم يقدّم هذا المزوّد ملخص استدلال، لذلك لا يُعرض شيء. لا يجمع Nexdra الاستدلال الخفي الخام ولا يعرضه. ما رُصد:"
            )
        );
    }
    for x in &sv {
        let what = if !x.asked.is_empty() {
            format!("{} {}", l.t("requested tools:", "طلب أدوات:"), x.asked.join(", "))
        } else if x.finish == "length" {
            l.t("reply cut at the output limit", "قُطع الرد عند حد المخرجات").into()
        } else if x.finish.is_empty() {
            l.t("no reply recorded", "لا رد مسجَّل").into()
        } else {
            l.t("answered directly (no tools)", "أجاب مباشرة (دون أدوات)").to_string()
        };
        o += &format!("  {} {}: {}{}\n", l.t("step", "الخطوة"), x.step, what, if x.events.is_empty() { String::new() } else { format!("  [{}]", x.events.join("; ")) });
    }
    o
}

fn plan_steps(run: &Run) -> (Vec<(String, String, String)>, bool) {
    let mut revised = false;
    let mut out = Vec::new();
    for v in &run.lines {
        let k = s(v, "kind");
        if k == "plan.submitted" || k == "plan.revised" {
            revised |= k == "plan.revised";
            out.clear();
            let d = data(v);
            for st in d.get("steps").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
                let desc = ["description", "title", "goal", "purpose"].iter().map(|k| s(&st, k)).find(|x| !x.is_empty()).unwrap_or_default();
                out.push((s(&st, "id"), s(&st, "tool"), desc));
            }
        }
    }
    (out, revised)
}

fn th_plan(run: &Run, l: L) -> String {
    let (steps, revised) = plan_steps(run);
    let mut o = format!("{}\n", l.t("PLAN", "الخطة"));
    if steps.is_empty() {
        return o + l.t(
            "No plan was recorded for the latest request. Plans are required only for requests that change things; a read-only request legitimately has none.\n",
            "لم تُسجَّل خطة لأحدث طلب. الخطط مطلوبة فقط للطلبات التي تغيّر أشياء؛ الطلب القرائي لا خطة له بشكل طبيعي.\n",
        );
    }
    let executed: Vec<String> = steps_of(run).iter().flat_map(|x| x.results.iter().map(|r| r.0.clone())).collect();
    o += &format!("{}{}\n", l.t("Planned steps (as submitted by the model", "الخطوات المخططة (كما قدّمها النموذج"), if revised { l.t(", revised):", "، بعد المراجعة):") } else { "):" });
    for (id, tool, desc) in &steps {
        let ran = executed.iter().filter(|t| *t == tool).count();
        let st = if ran > 0 { format!("{} {}x", l.t("tool executed", "نُفّذت الأداة"), ran) } else { l.t("tool not executed", "لم تُنفَّذ الأداة").to_string() };
        o += &format!("  {} {} {}  — {}\n", id, tool, clip(desc, 60), st);
    }
    if let Some(d) = run.lines.iter().rev().find(|v| s(v, "kind") == "agent.plan.state").map(data) {
        o += &format!("{}: {}\n", l.t("Steps still unverified", "خطوات لم يُتحقق منها"), n(&d, "unverified").unwrap_or(0));
    }
    let dev = run.lines.iter().filter(|v| s(v, "kind") == "agent.plan.deviation").count();
    if dev > 0 {
        o += &format!("{}: {}\n", l.t("Calls outside the plan", "استدعاءات خارج الخطة"), dev);
    }
    o += &format!(
        "{}\n",
        l.t(
            "“Executed” means the tool ran at least once; whether the step's goal was achieved is shown by verification, not assumed.",
            "«نُفّذت» تعني أن الأداة عملت مرة على الأقل؛ تحقق الهدف يظهر بالتحقق وليس مفترضًا."
        )
    );
    o
}

fn th_steps(run: &Run, l: L) -> String {
    let mut o = format!("{}\n", l.t("STEPS", "الخطوات"));
    for x in steps_of(run) {
        let tok = if x.reported { format!("in {} out {}", x.input.unwrap_or(0), x.output.unwrap_or(0)) } else { l.t("tokens: unavailable", "الرموز: غير متاحة").to_string() };
        o += &format!("{} {}  {}  {}\n", l.t("Step", "الخطوة"), x.step, x.model, tok);
        if !x.asked.is_empty() {
            o += &format!("   {}: {}\n", l.t("asked for", "طلب"), x.asked.join(", "));
        }
        for (t, st) in &x.results {
            o += &format!("   {} -> {}\n", t, st);
        }
        for e in &x.events {
            o += &format!("   ! {}\n", e);
        }
    }
    o
}

fn th_tools(run: &Run, l: L) -> String {
    let mut by: std::collections::BTreeMap<String, std::collections::BTreeMap<String, usize>> = Default::default();
    let mut blocked: Vec<String> = Vec::new();
    for x in steps_of(run) {
        for (t, st) in x.results {
            *by.entry(t).or_default().entry(st).or_default() += 1;
        }
        blocked.extend(x.events);
    }
    let mut o = format!("{}\n", l.t("TOOLS (executed)", "الأدوات (المنفّذة)"));
    if by.is_empty() {
        o += l.t("No tool was called in the latest request.\n", "لم تُستدعَ أي أداة في أحدث طلب.\n");
    }
    for (t, m) in by {
        o += &format!("  {:<24} {}\n", t, m.iter().map(|(k, c)| format!("{}={}", k, c)).collect::<Vec<_>>().join(" "));
    }
    if !blocked.is_empty() {
        o += &format!("{}: {}\n", l.t("Refused or blocked", "مرفوضة أو محجوبة"), blocked.join("; "));
    }
    o += &format!("{}\n", l.t("Durations and arguments are not recorded.", "المدد والوسائط غير مسجَّلة."));
    o
}

fn th_context(state: &Path, conv: &str, run: Option<&Run>, l: L) -> String {
    let mut o = format!("{}\n", l.t("CONTEXT USED", "السياق المستخدم"));
    let snaps = History::new(state).load(conv);
    let rid = run.map(|r| r.id.clone()).unwrap_or_default();
    let cur: Vec<_> = snaps.iter().filter(|x| x.run_id == rid).collect();
    let pick = if cur.is_empty() { snaps.last().into_iter().collect::<Vec<_>>() } else { cur };
    if let Some(last) = pick.last() {
        o += &format!("{}: {} (step {})\n", l.t("Last request sent to the model", "آخر طلب أُرسل إلى النموذج"), last.model, last.step);
        let mut groups: std::collections::BTreeMap<String, u64> = Default::default();
        for it in &last.items {
            *groups.entry(it.group.clone()).or_default() += it.tokens;
        }
        for (g, t) in groups {
            o += &format!("  {:<14} ~{} {}\n", g, t, l.t("tokens (estimated)", "رمز (تقديري)"));
        }
        o += &format!("  {}: {}\n", l.t("Provider-reported input", "الإدخال المُبلَّغ من المزوّد"), last.provider_input.map(|x| x.to_string()).unwrap_or_else(|| l.t("unavailable", "غير متاح").into()));
        o += &format!("{}\n", l.t("Full breakdown: /context", "التفصيل الكامل: /context"));
    } else {
        o += &format!("{}\n", l.t("No context telemetry recorded for this conversation.", "لا توجد قياسات سياق مسجَّلة لهذه المحادثة."));
    }
    let since = run.and_then(|r| r.lines.first()).map(ts_of).unwrap_or(0);
    let (mut ret, mut dr) = (0usize, 0usize);
    for v in retrievals(state, conv).into_iter().filter(|v| ts_of(v) >= since) {
        ret += ids_of(&v, "returned_ids").len();
        dr += ids_of(&v, "dropped_ids").len();
    }
    o += &format!(
        "{}: {} {}, {} {}\n",
        l.t("Memory this request", "الذاكرة في هذا الطلب"),
        ret,
        l.t("returned to the model", "أُعيدت إلى النموذج"),
        dr,
        l.t("found but cut by budget", "وُجدت لكن قُطعت بالميزانية")
    );
    o += &format!("{}\n", l.t("Details: /memory retrieved", "التفاصيل: /memory retrieved"));
    o
}

fn th_tokens(state: &Path, conv: &str, run: &Run, l: L) -> String {
    let sv = steps_of(run);
    let est: std::collections::HashMap<u64, u64> = History::new(state).load(conv).iter().filter(|x| x.run_id == run.id).map(|x| (x.step, x.estimated_total())).collect();
    let mut o = format!("{}\n", l.t("TOKENS", "الرموز"));
    o += &format!("{:<6}{:>12}{:>12}{:>10}{:>14}\n", l.t("step", "خطوة"), "in(prov)", "out(prov)", "cached", l.t("est.in(ours)", "تقدير"));
    let f = |v: Option<u64>| v.map(|n| n.to_string()).unwrap_or_else(|| "n/a".into());
    for x in &sv {
        o += &format!("{:<6}{:>12}{:>12}{:>10}{:>14}\n", x.step, f(x.input), f(x.output), f(x.cached), est.get(&x.step).map(|e| format!("~{}", e)).unwrap_or_else(|| "n/a".into()));
    }
    let (ti, to, nrep) = sum_tokens(&sv);
    o += &match (ti, to) {
        (Some(i), Some(x)) => format!("{}: in {} / out {}  ({} {} {} {})\n", l.t("Provider-reported total", "إجمالي المُبلَّغ من المزوّد"), i, x, nrep, l.t("of", "من"), sv.len(), l.t("steps", "خطوات")),
        _ => format!("{}\n", l.t("No provider usage was reported for this request; only our estimates (~) exist.", "لم يُبلّغ المزوّد عن أي استهلاك لهذا الطلب؛ توجد فقط تقديراتنا (~).")),
    };
    o += &format!(
        "{}\n",
        l.t(
            "n/a = not reported/recorded. ~ = Nexdra's estimate, not a provider count. Reasoning tokens are not broken out: no provider adapter reports them separately.",
            "n/a = غير مُبلَّغ/غير مسجَّل. ~ = تقدير Nexdra وليس عدّ المزوّد. رموز الاستدلال غير مفصولة: لا يبلّغ أي مهايئ مزوّد عنها منفصلة."
        )
    );
    o
}

fn th_history(runs: &[Run], limit: usize, l: L) -> String {
    let mut o = format!("{}\n", l.t("REQUEST HISTORY (this conversation, bounded)", "سجل الطلبات (هذه المحادثة، محدود)"));
    for r in runs.iter().rev().take(limit.clamp(1, 20)) {
        let sv = steps_of(r);
        let (ti, to, _) = sum_tokens(&sv);
        let tok = match (ti, to) {
            (Some(i), Some(x)) => format!("tok {}/{}", i, x),
            _ => "tok n/a".into(),
        };
        o += &format!(
            "{} ago  {}  {} {}  {} {}  {}\n",
            ago(r.lines.first().map(ts_of).unwrap_or(0)),
            outcome_of(r, l),
            sv.len(),
            l.t("steps", "خطوات"),
            sv.iter().map(|x| x.results.len()).sum::<usize>(),
            l.t("tools", "أدوات"),
            tok
        );
    }
    o += &format!("{}\n", l.t("Execution traces are kept for 14 days and at most 40 conversations.", "تُحفظ آثار التنفيذ 14 يومًا وبحد أقصى 40 محادثة."));
    o
}
