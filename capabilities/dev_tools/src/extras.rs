//! Scheduling (schedule_create/list/delete/due), agent mailbox (message_send/message_read/agent_list) and ask_user.
//! Schedules and messages are JSON files under the state directory. Nothing here runs a command by itself: a schedule
//! only records WHAT is due and WHEN; whoever drives the session (the host or a person) acts on `schedule_due`.

use crate::search::{platforms, schema};
use nexdra_kernel::json::{self, Value};
use nexdra_kernel::permissions::Grant;
use nexdra_tool_runtime::{Classification, ExecContext, Executor, Need, Tool, ToolError, ToolSpec};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}
fn bad<T>(m: impl Into<String>) -> Result<T, ToolError> {
    Err(ToolError::Failed(m.into()))
}
fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------------------------------------------------------------- cron

/// A five-field cron expression (minute hour day-of-month month day-of-week), evaluated in UTC.
#[derive(Debug, Clone, PartialEq)]
pub struct Cron {
    min: [bool; 60],
    hour: [bool; 24],
    dom: [bool; 32],
    mon: [bool; 13],
    dow: [bool; 7],
    dom_star: bool,
    dow_star: bool,
}

fn field(text: &str, lo: usize, hi: usize, out: &mut [bool], names: &[&str], name_base: usize) -> Result<bool, String> {
    let num = |t: &str| -> Result<usize, String> {
        if let Some(i) = names.iter().position(|n| n.eq_ignore_ascii_case(t)) {
            return Ok(i + name_base);
        }
        t.parse::<usize>().map_err(|_| format!("'{}' is not a number", t))
    };
    let mut star = false;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, st)) => (r, st.parse::<usize>().map_err(|_| format!("bad step '{}'", st))?),
            None => (part, 1),
        };
        if step == 0 {
            return Err("step must be at least 1".into());
        }
        let (a, b) = if range == "*" {
            star = star || step == 1;
            (lo, hi)
        } else if let Some((x, y)) = range.split_once('-') {
            (num(x)?, num(y)?)
        } else {
            let x = num(range)?;
            if part.contains('/') {
                (x, hi)
            } else {
                (x, x)
            }
        };
        if a < lo || b > hi || a > b {
            return Err(format!("'{}' is outside {}-{}", part, lo, hi));
        }
        let mut v = a;
        while v <= b {
            out[v] = true;
            v += step;
        }
    }
    Ok(star)
}

impl Cron {
    pub fn parse(expr: &str) -> Result<Cron, String> {
        let f: Vec<&str> = expr.split_whitespace().collect();
        if f.len() != 5 {
            return Err("a cron expression has five fields: minute hour day-of-month month day-of-week".into());
        }
        let mut c = Cron { min: [false; 60], hour: [false; 24], dom: [false; 32], mon: [false; 13], dow: [false; 7], dom_star: false, dow_star: false };
        let e = |n: &str, r: String| format!("{} field: {}", n, r);
        field(f[0], 0, 59, &mut c.min, &[], 0).map_err(|r| e("minute", r))?;
        field(f[1], 0, 23, &mut c.hour, &[], 0).map_err(|r| e("hour", r))?;
        c.dom_star = field(f[2], 1, 31, &mut c.dom, &[], 0).map_err(|r| e("day-of-month", r))?;
        field(f[3], 1, 12, &mut c.mon, &["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"], 1).map_err(|r| e("month", r))?;
        let mut d = [false; 8];
        c.dow_star = field(f[4], 0, 7, &mut d, &["sun", "mon", "tue", "wed", "thu", "fri", "sat"], 0).map_err(|r| e("day-of-week", r))?;
        for i in 0..7 {
            c.dow[i] = d[i] || (i == 0 && d[7]);
        }
        Ok(c)
    }
    fn matches(&self, t: i64) -> bool {
        let (y, m, d) = civil(t.div_euclid(86400));
        let _ = y;
        let (mi, h) = ((t.rem_euclid(3600) / 60) as usize, (t.rem_euclid(86400) / 3600) as usize);
        let dow = ((t.div_euclid(86400) + 4).rem_euclid(7)) as usize;
        let day_ok = match (self.dom_star, self.dow_star) {
            (false, false) => self.dom[d as usize] || self.dow[dow], // classic cron: either one
            _ => self.dom[d as usize] && self.dow[dow],
        };
        self.min[mi] && self.hour[h] && self.mon[m as usize] && day_ok
    }
    /// The first matching minute strictly after `after` (epoch seconds), searching at most four years ahead.
    pub fn next_after(&self, after: i64) -> Option<i64> {
        let mut t = (after.div_euclid(60) + 1) * 60;
        let limit = t + 4 * 366 * 86400;
        while t < limit {
            let (_, m, d) = civil(t.div_euclid(86400));
            if !self.mon[m as usize] {
                t = (t.div_euclid(86400) + 1) * 86400; // skip the rest of the day (month cannot match)
                let _ = d;
                continue;
            }
            if self.matches(t) {
                return Some(t);
            }
            t += 60;
        }
        None
    }
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

// ---------------------------------------------------------------- JSON file store

struct File {
    path: PathBuf,
    lock: Mutex<()>,
}
impl File {
    fn load(&self) -> Result<Value, ToolError> {
        match fs::read_to_string(&self.path) {
            Ok(t) => json::parse(&t).map_err(|e| ToolError::Failed(format!("{} is corrupt: {}", self.path.display(), e.msg))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Value::obj().with("next_id", Value::Num(1.0)).with("items", Value::Arr(vec![]))),
            Err(e) => bad(format!("cannot read {}: {}", self.path.display(), e)),
        }
    }
    fn save(&self, doc: &Value) -> Result<(), ToolError> {
        if let Some(d) = self.path.parent() {
            fs::create_dir_all(d).map_err(|e| ToolError::Failed(format!("cannot create state dir: {}", e)))?;
        }
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, json::to_string(doc)).and_then(|_| fs::rename(&tmp, &self.path)).map_err(|e| ToolError::Failed(format!("cannot save: {}", e)))
    }
}
fn items(doc: &Value) -> Vec<Value> {
    doc.get("items").and_then(|i| i.as_array()).cloned().unwrap_or_default()
}
fn next_id(doc: &Value) -> i64 {
    doc.get("next_id").and_then(|n| n.as_i64()).unwrap_or(1).max(1)
}
fn doc(next: i64, items: Vec<Value>) -> Value {
    Value::obj().with("next_id", Value::Num(next as f64)).with("items", Value::Arr(items))
}

fn spec(id: &str, name: &str, desc: &str, props: &str, required: &str, class: Classification) -> ToolSpec {
    ToolSpec {
        id: id.into(),
        name: name.into(),
        description: desc.into(),
        version: "1.0.0".into(),
        input_schema: schema(&format!(r#"{{"type":"object","required":[{}],"additionalProperties":false,"properties":{{{}}}}}"#, required, props)),
        output_schema: schema(r#"{"type":"object"}"#),
        permissions: vec![],
        platforms: platforms(),
        timeout: Duration::from_secs(10),
        classification: class,
    }
}

// ---------------------------------------------------------------- generic tool shell

type Run = Box<dyn Fn(&Value) -> Result<Value, ToolError> + Send + Sync>;
type Check = Box<dyn Fn(&Value) -> Result<(), String> + Send + Sync>;

struct FnTool {
    spec: ToolSpec,
    skill: &'static str,
    check: Check,
    run: Run,
}
impl Tool for FnTool {
    fn skill(&self) -> Option<nexdra_tool_runtime::catalog::ToolSkill> {
        Some(nexdra_tool_runtime::catalog::ToolSkill { version: "1.0.0".into(), tool_version: "1.0.0".into(), body: self.skill.to_string() })
    }
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn needs(&self, input: &Value) -> Result<Vec<Need>, String> {
        (self.check)(input).map(|_| vec![])
    }
    fn execute(&self, _c: &ExecContext, _g: &[Grant], input: &Value) -> Result<Value, ToolError> {
        (self.run)(input)
    }
}
fn reg(exec: &Executor, spec: ToolSpec, skill: &'static str, check: Check, run: Run) -> Result<(), String> {
    exec.register(Arc::new(FnTool { spec, skill, check, run }))
}
fn need(k: &'static str) -> Check {
    Box::new(move |i| if s(i, k).map(|x| !x.trim().is_empty()).unwrap_or(false) { Ok(()) } else { Err(format!("missing {}", k)) })
}

// ---------------------------------------------------------------- schedules and mailbox

pub fn register_state_tools(exec: &Executor, state_dir: &std::path::Path) -> Result<(), String> {
    let sched = Arc::new(File { path: state_dir.join("schedules.json"), lock: Mutex::new(()) });
    let mail = Arc::new(File { path: state_dir.join("mailbox.json"), lock: Mutex::new(()) });
    let sk_sched = include_str!("../skills/schedule.md");
    let sk_mail = include_str!("../skills/mailbox.md");

    let f = sched.clone();
    reg(
        exec,
        spec(
            "schedule_create",
            "CronCreate",
            "Record a prompt to run on a cron schedule (UTC) or once at a time.",
            r#""cron":{"type":"string","minLength":9,"maxLength":200},"prompt":{"type":"string","minLength":1,"maxLength":20000},"recurring":{"type":"boolean"},"delay_seconds":{"type":"integer","minimum":1,"maximum":31536000}"#,
            r#""prompt""#,
            Classification::WRITE,
        ),
        sk_sched,
        Box::new(|i| {
            if s(i, "cron").is_none() && i.get("delay_seconds").is_none() {
                return Err("give a cron expression or delay_seconds".into());
            }
            if s(i, "cron").is_some() && i.get("delay_seconds").is_some() {
                return Err("give either cron or delay_seconds, not both".into());
            }
            if let Some(c) = s(i, "cron") {
                Cron::parse(c)?;
            }
            Ok(())
        }),
        Box::new(move |i| {
            let _g = f.lock.lock().unwrap_or_else(|p| p.into_inner());
            let d = f.load()?;
            let mut list = items(&d);
            if list.len() >= 100 {
                return bad("100 schedules already exist; delete some first");
            }
            let now = now_secs();
            let (cron, next, recurring) = match s(i, "cron") {
                Some(c) => (Some(c), Cron::parse(c).map_err(ToolError::Failed)?.next_after(now), i.get("recurring").and_then(|r| r.as_bool()).unwrap_or(true)),
                None => (None, Some(now + i.get("delay_seconds").and_then(|n| n.as_i64()).unwrap_or(1)), false),
            };
            let Some(next) = next else { return bad("that expression never matches a real date") };
            let id = format!("sch{}", next_id(&d));
            let mut it = Value::obj()
                .with("id", Value::str(&id))
                .with("prompt", Value::str(s(i, "prompt").unwrap_or("")))
                .with("recurring", Value::Bool(recurring))
                .with("next_run", Value::Num(next as f64))
                .with("created", Value::Num(now as f64));
            if let Some(c) = cron {
                it = it.with("cron", Value::str(c));
            }
            list.push(it.clone());
            f.save(&doc(next_id(&d) + 1, list))?;
            Ok(Value::obj().with("schedule", it))
        }),
    )?;

    let f = sched.clone();
    reg(
        exec,
        spec("schedule_list", "CronList", "List recorded schedules.", "", "", Classification::READ_ONLY),
        sk_sched,
        Box::new(|_| Ok(())),
        Box::new(move |_| {
            let _g = f.lock.lock().unwrap_or_else(|p| p.into_inner());
            Ok(Value::obj().with("schedules", Value::Arr(items(&f.load()?))))
        }),
    )?;

    let f = sched.clone();
    reg(
        exec,
        spec("schedule_delete", "CronDelete", "Delete a schedule by id.", r#""id":{"type":"string","minLength":1,"maxLength":20}"#, r#""id""#, Classification::WRITE),
        sk_sched,
        need("id"),
        Box::new(move |i| {
            let _g = f.lock.lock().unwrap_or_else(|p| p.into_inner());
            let d = f.load()?;
            let id = s(i, "id").unwrap_or("");
            let list = items(&d);
            let kept: Vec<Value> = list.iter().filter(|x| s(x, "id") != Some(id)).cloned().collect();
            if kept.len() == list.len() {
                return bad(format!("no schedule '{}'", id));
            }
            f.save(&doc(next_id(&d), kept))?;
            Ok(Value::obj().with("deleted", Value::str(id)))
        }),
    )?;

    let f = sched.clone();
    reg(
        exec,
        spec("schedule_due", "CronDue", "Return schedules that are due now and advance them (one-shot schedules are removed).", r#""as_of":{"type":"integer","minimum":0}"#, "", Classification::WRITE),
        sk_sched,
        Box::new(|_| Ok(())),
        Box::new(move |i| {
            let _g = f.lock.lock().unwrap_or_else(|p| p.into_inner());
            let d = f.load()?;
            let now = i.get("as_of").and_then(|n| n.as_i64()).unwrap_or_else(now_secs);
            let (mut due, mut keep) = (vec![], vec![]);
            for it in items(&d) {
                let at = it.get("next_run").and_then(|n| n.as_i64()).unwrap_or(i64::MAX);
                if at > now {
                    keep.push(it);
                    continue;
                }
                due.push(it.clone());
                if it.get("recurring").and_then(|r| r.as_bool()) == Some(true) {
                    // A missed run is reported once, not once per missed minute: the next run is after `now`.
                    if let Some(n) = s(&it, "cron").and_then(|c| Cron::parse(c).ok()).and_then(|c| c.next_after(now)) {
                        if let Value::Obj(mut o) = it {
                            o.insert("next_run".into(), Value::Num(n as f64));
                            keep.push(Value::Obj(o));
                        }
                    }
                }
            }
            f.save(&doc(next_id(&d), keep))?;
            Ok(Value::obj().with("due", Value::Arr(due)))
        }),
    )?;

    // Mailbox between agents (a parent and its sub-agents, or sessions sharing a state directory).
    let teams = Arc::new(File { path: state_dir.join("teams.json"), lock: Mutex::new(()) });
    let (f, tf) = (mail.clone(), teams.clone());
    reg(
        exec,
        spec(
            "message_send",
            "SendMessage",
            "Leave a message for another agent by name, or for a whole team with to=\"team:NAME\".",
            r#""to":{"type":"string","minLength":1,"maxLength":100},"from":{"type":"string","maxLength":100},"text":{"type":"string","minLength":1,"maxLength":20000}"#,
            r#""to","text""#,
            Classification::WRITE,
        ),
        sk_mail,
        Box::new(|i| if s(i, "to").is_none() || s(i, "text").is_none() { Err("missing to or text".into()) } else { Ok(()) }),
        Box::new(move |i| {
            let to = s(i, "to").unwrap_or("");
            let from = s(i, "from").unwrap_or("agent");
            // "team:NAME" delivers one copy to every member except the sender.
            let recipients: Vec<String> = match to.strip_prefix("team:") {
                Some(name) => {
                    let _t = tf.lock.lock().unwrap_or_else(|p| p.into_inner());
                    let team = items(&tf.load()?).into_iter().find(|t| s(t, "name") == Some(name)).ok_or_else(|| ToolError::Failed(format!("no team '{}'", name)))?;
                    let members: Vec<String> =
                        team.get("members").and_then(|m| m.as_array()).map(|m| m.iter().filter_map(|x| x.as_str().map(str::to_string)).filter(|m| m != from).collect()).unwrap_or_default();
                    if members.is_empty() {
                        return bad(format!("team '{}' has no members other than the sender", name));
                    }
                    members
                }
                None => vec![to.to_string()],
            };
            let _g = f.lock.lock().unwrap_or_else(|p| p.into_inner());
            let d = f.load()?;
            let mut list = items(&d);
            let mut id = next_id(&d);
            let first = id;
            for r in &recipients {
                if list.len() >= 1000 {
                    // Oldest read messages are dropped first; unread ones are never lost silently.
                    match list.iter().position(|m| m.get("read").and_then(|r| r.as_bool()) == Some(true)) {
                        Some(p) => {
                            list.remove(p);
                        }
                        None => return bad("the mailbox holds 1000 unread messages; read some first"),
                    }
                }
                list.push(
                    Value::obj()
                        .with("id", Value::Num(id as f64))
                        .with("from", Value::str(from))
                        .with("to", Value::str(r))
                        .with("text", Value::str(s(i, "text").unwrap_or("")))
                        .with("ts", Value::Num(now_secs() as f64))
                        .with("read", Value::Bool(false)),
                );
                id += 1;
            }
            f.save(&doc(id, list))?;
            Ok(Value::obj().with("id", Value::Num(first as f64)).with("delivered_to", Value::Arr(recipients.iter().map(|r| Value::str(r)).collect())))
        }),
    )?;
    let f = mail.clone();
    reg(
        exec,
        spec(
            "message_read",
            "ReadMessages",
            "Read messages addressed to an agent (marks them read unless peek is true).",
            r#""agent":{"type":"string","minLength":1,"maxLength":100},"peek":{"type":"boolean"}"#,
            r#""agent""#,
            Classification::WRITE,
        ),
        sk_mail,
        need("agent"),
        Box::new(move |i| {
            let _g = f.lock.lock().unwrap_or_else(|p| p.into_inner());
            let d = f.load()?;
            let me = s(i, "agent").unwrap_or("");
            let peek = i.get("peek").and_then(|p| p.as_bool()).unwrap_or(false);
            let (mut mine, mut all) = (vec![], vec![]);
            for m in items(&d) {
                let unread = m.get("read").and_then(|r| r.as_bool()) != Some(true);
                if s(&m, "to") == Some(me) && unread {
                    mine.push(m.clone());
                    if !peek {
                        if let Value::Obj(mut o) = m {
                            o.insert("read".into(), Value::Bool(true));
                            all.push(Value::Obj(o));
                            continue;
                        }
                    }
                }
                all.push(m);
            }
            if !peek && !mine.is_empty() {
                f.save(&doc(next_id(&d), all))?;
            }
            Ok(Value::obj().with("messages", Value::Arr(mine)))
        }),
    )?;
    let f = mail.clone();
    reg(
        exec,
        spec("agent_list", "ListAgents", "List agent names seen in the mailbox, with unread counts.", "", "", Classification::READ_ONLY),
        sk_mail,
        Box::new(|_| Ok(())),
        Box::new(move |_| {
            let _g = f.lock.lock().unwrap_or_else(|p| p.into_inner());
            let list = items(&f.load()?);
            let names: BTreeSet<String> = list.iter().flat_map(|m| [s(m, "from"), s(m, "to")]).flatten().map(str::to_string).collect();
            let rows = names
                .iter()
                .map(|n| {
                    Value::obj()
                        .with("name", Value::str(n))
                        .with("unread", Value::Num(list.iter().filter(|m| s(m, "to") == Some(n) && m.get("read").and_then(|r| r.as_bool()) != Some(true)).count() as f64))
                })
                .collect();
            Ok(Value::obj().with("agents", Value::Arr(rows)))
        }),
    )?;
    let sk_team = include_str!("../skills/teams.md");
    let f = teams.clone();
    reg(
        exec,
        spec(
            "team_create",
            "TeamCreate",
            "Create or replace a named team of agents (members are agent names).",
            r#""name":{"type":"string","minLength":1,"maxLength":60},"members":{"type":"array","maxItems":200,"items":{"type":"string","minLength":1,"maxLength":100}},"purpose":{"type":"string","maxLength":500}"#,
            r#""name","members""#,
            Classification::WRITE,
        ),
        sk_team,
        Box::new(|i| {
            let n = s(i, "name").unwrap_or("");
            if n.is_empty() || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                return Err("team name may only contain letters, digits, '-' and '_'".into());
            }
            let m = i.get("members").and_then(|m| m.as_array()).ok_or("missing members")?;
            if m.is_empty() || m.iter().any(|x| x.as_str().is_none()) {
                return Err("a team needs at least one member name".into());
            }
            Ok(())
        }),
        Box::new(move |i| {
            let _g = f.lock.lock().unwrap_or_else(|p| p.into_inner());
            let d = f.load()?;
            let name = s(i, "name").unwrap_or("");
            let mut list: Vec<Value> = items(&d).into_iter().filter(|t| s(t, "name") != Some(name)).collect();
            if list.len() >= 100 {
                return bad("100 teams already exist");
            }
            let mut members: Vec<String> = i.get("members").and_then(|m| m.as_array()).map(|m| m.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            members.sort();
            members.dedup();
            let team =
                Value::obj().with("name", Value::str(name)).with("members", Value::Arr(members.iter().map(|m| Value::str(m)).collect())).with("purpose", Value::str(s(i, "purpose").unwrap_or("")));
            list.push(team.clone());
            f.save(&doc(next_id(&d), list))?;
            Ok(Value::obj().with("team", team))
        }),
    )?;
    let f = teams.clone();
    reg(
        exec,
        spec("team_list", "TeamList", "List teams and their members.", "", "", Classification::READ_ONLY),
        sk_team,
        Box::new(|_| Ok(())),
        Box::new(move |_| {
            let _g = f.lock.lock().unwrap_or_else(|p| p.into_inner());
            Ok(Value::obj().with("teams", Value::Arr(items(&f.load()?))))
        }),
    )?;
    let f = teams.clone();
    reg(
        exec,
        spec("team_delete", "TeamDelete", "Delete a team by name.", r#""name":{"type":"string","minLength":1,"maxLength":60}"#, r#""name""#, Classification::WRITE),
        sk_team,
        need("name"),
        Box::new(move |i| {
            let _g = f.lock.lock().unwrap_or_else(|p| p.into_inner());
            let d = f.load()?;
            let name = s(i, "name").unwrap_or("");
            let list = items(&d);
            let kept: Vec<Value> = list.iter().filter(|t| s(t, "name") != Some(name)).cloned().collect();
            if kept.len() == list.len() {
                return bad(format!("no team '{}'", name));
            }
            f.save(&doc(next_id(&d), kept))?;
            Ok(Value::obj().with("deleted", Value::str(name)))
        }),
    )?;
    Ok(())
}

// ---------------------------------------------------------------- notifications

/// Delivers a notification to the person (a line on the host protocol, a desktop/phone notice, ...). Returns whether
/// it could be delivered; `false` means nobody is listening, which the tool reports honestly.
pub type Notifier = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

pub fn register_notify(exec: &Executor, notifier: Notifier) -> Result<(), String> {
    let last: Arc<Mutex<Vec<i64>>> = Arc::new(Mutex::new(vec![]));
    reg(
        exec,
        spec(
            "push_notification",
            "PushNotification",
            "Send the person a short notification (e.g. a long task finished or needs them). Rate limited.",
            r#""title":{"type":"string","minLength":1,"maxLength":120},"body":{"type":"string","maxLength":500}"#,
            r#""title""#,
            Classification::READ_ONLY,
        ),
        include_str!("../skills/notify.md"),
        need("title"),
        Box::new(move |i| {
            // At most 5 notifications per minute: a runaway loop must not spam the person.
            {
                let mut l = last.lock().unwrap_or_else(|p| p.into_inner());
                let now = now_secs();
                l.retain(|t| now - *t < 60);
                if l.len() >= 5 {
                    return bad("too many notifications in the last minute; wait before sending another");
                }
                l.push(now);
            }
            let delivered = notifier(s(i, "title").unwrap_or(""), s(i, "body").unwrap_or(""));
            Ok(Value::obj().with("delivered", Value::Bool(delivered)).with("note", Value::str(if delivered { "sent" } else { "nobody is listening for notifications in this run" })))
        }),
    )
}

// ---------------------------------------------------------------- ask_user

/// Asks the person a question and returns their answer, or `None` when nobody can answer (non-interactive run).
pub type Asker = Arc<dyn Fn(&str, &[String], bool) -> Option<Vec<String>> + Send + Sync>;

pub fn register_ask_user(exec: &Executor, asker: Asker) -> Result<(), String> {
    reg(
        exec,
        spec(
            "ask_user",
            "AskUserQuestion",
            "Ask the person a question with 2-4 choices; they may also type their own answer.",
            r#""question":{"type":"string","minLength":1,"maxLength":2000},"options":{"type":"array","maxItems":4,"items":{"type":"string","minLength":1,"maxLength":200}},"multi_select":{"type":"boolean"}"#,
            r#""question","options""#,
            Classification::READ_ONLY,
        ),
        include_str!("../skills/ask_user.md"),
        Box::new(|i| {
            let o = i.get("options").and_then(|o| o.as_array()).ok_or("missing options")?;
            let names: Vec<&str> = o.iter().filter_map(|x| x.as_str()).collect();
            if !(2..=4).contains(&o.len()) {
                return Err("give 2 to 4 options".into());
            }
            if names.len() != o.len() || names.iter().collect::<BTreeSet<_>>().len() != names.len() {
                return Err("options must be distinct strings".into());
            }
            need("question")(i)
        }),
        Box::new(move |i| {
            let opts: Vec<String> = i.get("options").and_then(|o| o.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            let multi = i.get("multi_select").and_then(|m| m.as_bool()).unwrap_or(false);
            match asker(s(i, "question").unwrap_or(""), &opts, multi) {
                None => bad("no person is available to answer; decide with the information you have and say which assumption you made"),
                Some(a) if a.is_empty() || a.iter().all(|x| x.trim().is_empty()) => bad("the person gave no answer"),
                Some(a) if !multi && a.len() > 1 => bad("one answer was expected"),
                Some(a) => Ok(Value::obj().with("answers", Value::Arr(a.iter().map(|x| Value::str(x)).collect())).with("custom", Value::Bool(a.iter().any(|x| !opts.contains(x))))),
            }
        }),
    )
}
