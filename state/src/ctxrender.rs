//! Terminal rendering of the context report. Pure text; width, colour and Unicode are chosen by the caller, so the same
//! code serves Termux (narrow, maybe no colour), Linux and Windows consoles. Nothing here touches a model or the network.

use crate::ctxintel::{group_title, Confidence, Report};

#[derive(Debug, Clone, Copy)]
pub struct Opts {
    pub width: usize,
    pub color: bool,
    pub unicode: bool,
}

impl Opts {
    pub fn plain(width: usize) -> Opts {
        Opts { width, color: false, unicode: false }
    }
}

pub fn fmt_tokens(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out.chars().rev().collect()
}

pub fn short(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 10_000 {
        format!("{}K", n / 1000)
    } else if n >= 1000 {
        format!("{:.1}K", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

fn paint(o: &Opts, code: &str, s: &str) -> String {
    if o.color {
        format!("\x1b[{}m{}\x1b[0m", code, s)
    } else {
        s.to_string()
    }
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('~');
        t
    }
}

fn bar(o: &Opts, pct: f64, width: usize) -> String {
    let w = width.clamp(10, 50);
    let filled = ((pct / 100.0) * w as f64).round().clamp(0.0, w as f64) as usize;
    let (on, off) = if o.unicode { ("█", "░") } else { ("#", "-") };
    let code = if pct >= 90.0 {
        "31"
    } else if pct >= 75.0 {
        "33"
    } else {
        "32"
    };
    format!("[{}{}]", paint(o, code, &on.repeat(filled)), off.repeat(w - filled))
}

fn rule(o: &Opts) -> String {
    (if o.unicode { "━" } else { "=" }).repeat(o.width.clamp(20, 60))
}

fn row(o: &Opts, label: &str, value: &str) -> String {
    let lw = (o.width / 2).clamp(8, 22);
    format!("{:<lw$} {}", clip(label, lw), value, lw = lw)
}

fn unknown() -> String {
    "unknown".to_string()
}

pub fn render(r: &Report, sub: &str, o: &Opts) -> String {
    match sub {
        "all" => all(r, o),
        "usage" => usage(r, o),
        "breakdown" => breakdown(r, o),
        "driver" => driver(r, o),
        "limits" => limits(r, o),
        "cloud" => cloud(r, o),
        "history" => String::new(), // needs the whole history; see `render_history`
        "optimize" => optimize(r, o),
        _ => dashboard(r, o),
    }
}

fn head(o: &Opts, title: &str) -> String {
    format!("{}\n{}\n{}\n", rule(o), paint(o, "1", title), rule(o))
}

fn driver_lines(r: &Report, o: &Opts) -> Vec<String> {
    let l = &r.limits;
    vec![
        row(o, "Provider", l.provider.as_deref().unwrap_or("unknown")),
        row(o, "Model", l.name.as_deref().or(l.model.as_deref()).unwrap_or(&r.last.model)),
        row(o, "Context", &l.context_window.map(|w| format!("{} tokens", short(w))).unwrap_or_else(unknown)),
    ]
}

fn dashboard(r: &Report, o: &Opts) -> String {
    let mut s = head(o, "NEXDRA CONTEXT");
    for l in driver_lines(r, o) {
        s += &(l + "\n");
    }
    s.push('\n');
    let est = r.next_confidence.label();
    match (r.limits.context_window, r.utilization_pct) {
        (Some(w), Some(p)) => {
            s += &row(o, "Usage", &format!("{} / {}  ({})", short(r.next_estimate), short(w), est));
            s.push('\n');
            s += &row(o, "Consumed", &format!("{:.0}%", p));
            s.push('\n');
            s += &row(o, "Remaining", &format!("{} input", r.remaining.map(short).unwrap_or_else(unknown)));
            s.push('\n');
            s += &bar(o, p, o.width.saturating_sub(4));
            s.push('\n');
        }
        _ => {
            s += &row(o, "Usage", &format!("{} tokens ({})", short(r.next_estimate), est));
            s.push('\n');
            s += &row(o, "Window", "unknown - percentage not shown");
            s.push('\n');
        }
    }
    s += &format!("\n{}\n", paint(o, "1", "Context Breakdown (last request, estimated)"));
    for (g, t) in &r.groups {
        s += &row(o, group_title(g), &format!("{:>9} tokens", fmt_tokens(*t)));
        s.push('\n');
    }
    s += &reconcile_lines(r, o);
    for f in r.findings.iter().filter(|f| f.tag == "WARNING") {
        s += &format!("\n{} {}\n", paint(o, "33", "[WARNING]"), f.message);
    }
    s += &format!("\n{}\n", dim(o, "/context all | usage | breakdown | driver | limits | cloud | history | optimize"));
    s
}

fn dim(o: &Opts, s: &str) -> String {
    paint(o, "2", s)
}

fn reconcile_lines(r: &Report, o: &Opts) -> String {
    let mut s = row(o, "Classified total", &format!("{:>9} tokens", fmt_tokens(r.estimated_total))) + "\n";
    match (r.last.provider_input, r.unclassified) {
        (Some(p), Some(d)) => {
            s += &row(o, "Provider counted", &format!("{:>9} tokens (provider-reported)", fmt_tokens(p)));
            s.push('\n');
            s += &row(o, "Unclassified", &format!("{:>+9} tokens (tokenizer difference / provider overhead)", d));
            s.push('\n');
        }
        _ => {
            s += &row(o, "Provider counted", "unknown (this provider did not report input tokens)");
            s.push('\n');
        }
    }
    s
}

fn usage(r: &Report, o: &Opts) -> String {
    let mut s = head(o, "CONTEXT USAGE");
    let l = &r.last;
    let c = |x: Confidence| format!(" ({})", x.label());
    let opt = |v: Option<u64>, conf: Confidence| v.map(|n| format!("{}{}", fmt_tokens(n), c(conf))).unwrap_or_else(unknown);
    s += &row(o, "Assembled prompt", &format!("{}{}", fmt_tokens(r.estimated_total), c(Confidence::Estimated)));
    s += "\n";
    s += &row(o, "Last input", &opt(l.provider_input, Confidence::ProviderReported));
    s += "\n";
    s += &row(o, "Last output", &opt(l.provider_output, Confidence::ProviderReported));
    s += "\n";
    // Cached tokens are a part of the input, not an addition.
    s += &row(o, "  of which cached", &opt(l.provider_cached, Confidence::ProviderReported));
    s += "\n";
    s += &row(o, "Next request (est.)", &format!("{}{}", fmt_tokens(r.next_estimate), c(r.next_confidence)));
    s += "\n";
    s += &row(o, "Reserved output", &format!("{}{}", fmt_tokens(l.reserved_output), c(Confidence::Exact)));
    s += "\n";
    s += &row(o, "Effective input cap", &r.effective_input_capacity.map(|n| format!("{}{}", fmt_tokens(n), c(Confidence::Estimated))).unwrap_or_else(unknown));
    s += "\n";
    s += &row(o, "Utilization", &r.utilization_pct.map(|p| format!("{:.1}%", p)).unwrap_or_else(unknown));
    s += "\n\n";
    s += &format!("{}\n", paint(o, "1", "Whole conversation (cumulative, not occupancy)"));
    s += &row(o, "Requests", &r.requests.to_string());
    s += "\n";
    s += &row(o, "Input billed", &format!("{} (provider-reported)", fmt_tokens(r.session_input)));
    s += "\n";
    s += &row(o, "Output", &format!("{} (provider-reported)", fmt_tokens(r.session_output)));
    s += "\n";
    s += &row(o, "Cached", &format!("{} (provider-reported)", fmt_tokens(r.session_cached)));
    s += "\n";
    s += &dim(o, "Cumulative totals are cost-related; they are not how full the context is.\n");
    s += &match r.scale {
        Some(k) => format!("Calibration: provider count is {:.2}x the local estimate for the last request.\n", k),
        None => "Calibration: unavailable (no provider input count).\n".to_string(),
    };
    s
}

fn breakdown(r: &Report, o: &Opts) -> String {
    let mut s = head(o, "CONTEXT BREAKDOWN");
    let total = r.estimated_total.max(1);
    for (g, t) in &r.groups {
        s += &row(o, group_title(g), &format!("{:>9}  {:>3}%", fmt_tokens(*t), t * 100 / total));
        s.push('\n');
    }
    s += "\n";
    s += &reconcile_lines(r, o);
    s += &row(o, "Reserved output", &format!("{:>9} tokens", fmt_tokens(r.last.reserved_output)));
    s += "\n";
    s += &row(o, "Compaction reserve", &format!("none; trims to a {} budget", fmt_tokens(r.last.budget_tokens)));
    s += "\n";
    s += &row(o, "Provider overhead", "unknown");
    s += "\n";
    s += &row(o, "Tools", &format!("{} registered, {} offered in this request", r.last.registered_tools, r.last.offered_tools.len()));
    s += "\n";
    s
}

fn all(r: &Report, o: &Opts) -> String {
    let mut s = dashboard(r, o);
    s += &format!("\n{}\n", paint(o, "1", "Every item in the last request (estimated)"));
    let mut items = r.last.items.clone();
    items.sort_by(|a, b| a.group.cmp(&b.group).then(b.tokens.cmp(&a.tokens)));
    let mut cur = String::new();
    for i in &items {
        if i.group != cur {
            cur = i.group.clone();
            s += &format!("\n{}\n", paint(o, "36", group_title(&cur)));
        }
        let w = o.width.saturating_sub(12).max(10);
        s += &format!("  {:<w$} {:>7}\n", clip(&i.label, w), fmt_tokens(i.tokens), w = w);
    }
    s
}

fn driver(r: &Report, o: &Opts) -> String {
    let mut s = head(o, "CONTEXT DRIVER");
    for l in driver_lines(r, o) {
        s += &(l + "\n");
    }
    s += &row(o, "Model id (last reply)", &r.last.model);
    s += "\n";
    s += &row(o, "Limits source", r.limits.source.as_deref().unwrap_or("unknown"));
    s += "\n";
    s
}

fn limits(r: &Report, o: &Opts) -> String {
    let l = &r.limits;
    let mut s = head(o, "CONTEXT LIMITS");
    let f = |v: Option<u64>| v.map(fmt_tokens).unwrap_or_else(unknown);
    s += &row(o, "Context window", &f(l.context_window));
    s += "\n";
    s += &row(o, "Max input", &f(l.max_input));
    s += "\n";
    s += &row(o, "Max output", &f(l.max_output));
    s += "\n";
    s += &row(o, "Reserved output", &fmt_tokens(r.last.reserved_output));
    s += "\n";
    s += &row(o, "Effective input", &f(r.effective_input_capacity));
    s += "\n";
    s += &row(o, "Quota / rate limits", "not exposed by the provider through Nexdra");
    s += "\n";
    s += &row(o, "Source", l.source.as_deref().unwrap_or("unknown"));
    s += "\n";
    s
}

fn cloud(r: &Report, o: &Opts) -> String {
    let l = &r.last;
    let mut s = head(o, "CONTEXT CLOUD (provider-side)");
    let f = |v: Option<u64>| v.map(|n| format!("{} (provider-reported)", fmt_tokens(n))).unwrap_or_else(|| "unknown - not reported".into());
    s += &row(o, "Last input", &f(l.provider_input));
    s += "\n";
    s += &row(o, "Last output", &f(l.provider_output));
    s += "\n";
    s += &row(o, "Cached input", &f(l.provider_cached));
    s += "\n";
    s += &row(o, "Conversation input", &format!("{} (provider-reported)", fmt_tokens(r.session_input)));
    s += "\n";
    let lim = &r.limits;
    let cost = match (lim.price_input, lim.price_output) {
        (Some(pi), Some(po)) if r.requests > 0 => {
            let cached = r.session_cached as f64;
            let fresh = (r.session_input as f64 - cached).max(0.0);
            let c = match lim.price_cached {
                Some(pc) => (fresh * pi + cached * pc + r.session_output as f64 * po) / 1e6,
                None => (r.session_input as f64 * pi + r.session_output as f64 * po) / 1e6,
            };
            let qual = if lim.price_cached.is_none() && r.session_cached > 0 { "upper bound, cached price unknown" } else { "computed from catalog prices x provider-reported tokens" };
            format!("${:.4} ({})", c, qual)
        }
        _ => "unknown - no catalog price".to_string(),
    };
    s += &row(o, "Conversation cost", &cost);
    s += "\n";
    s += &row(o, "Quota / rate limits", "unknown - not exposed by the provider");
    s += "\n";
    s += &dim(o, "Unavailable provider metrics are shown as unknown, never as zero.\n");
    s
}

pub fn render_history(history: &[crate::ctxintel::Snapshot], o: &Opts) -> String {
    let mut s = head(o, "CONTEXT HISTORY");
    if history.is_empty() {
        return s + "no requests recorded yet\n";
    }
    s += "  #  step   est.     provider  out\n";
    for (i, h) in history.iter().rev().take(25).rev().enumerate() {
        let n = history.len().saturating_sub(25) + i + 1;
        s += &format!(
            "{:>3} {:>5} {:>7} {:>9} {:>6}\n",
            n,
            h.step,
            short(h.estimated_total()),
            h.provider_input.map(short).unwrap_or_else(|| "-".into()),
            h.provider_output.map(short).unwrap_or_else(|| "-".into()),
        );
    }
    s += &dim(o, "est. = local estimate of the assembled prompt; provider = provider-reported input.\n");
    s
}

fn optimize(r: &Report, o: &Opts) -> String {
    let mut s = head(o, "CONTEXT OPTIMIZE");
    let notes: Vec<_> = r.findings.iter().collect();
    if notes.is_empty() {
        s += "Nothing stands out: no large or repeated sources found.\n";
    }
    for f in notes {
        let col = match f.tag {
            "WARNING" => "33",
            "SUGGESTION" => "36",
            _ => "0",
        };
        s += &format!("{}\n  {}", paint(o, col, &format!("[{}]", f.tag)), f.message);
        if f.saving_tokens > 0 {
            s += &format!(" (could save ~{} tokens)", fmt_tokens(f.saving_tokens));
        }
        s += "\n";
    }
    if r.potential_saving() > 0 {
        s += &format!("\nPotential saving: ~{} tokens (estimate).\n", fmt_tokens(r.potential_saving()));
    }
    s += &dim(o, "Recommendations only: nothing is changed, compressed or deleted without your approval.\n");
    s
}
