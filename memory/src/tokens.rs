//! Token analysis. No vendor tokenizer exists offline, so this learns one from ground truth: every provider reply
//! reports `input_tokens` for the exact prompt that was sent. `observe(text, real_tokens)` feeds those pairs in;
//! `fit()` solves a ridge-regularised least squares for per-class costs (tokens per character of each script class,
//! plus per-word and per-line costs); `error()` reports how wrong the fitted model still is on held-out samples.
//! Until enough samples exist the conservative defaults are used and the report says so.
use crate::context::{ContextPackage, Origin, Tokenizer};
use std::collections::BTreeMap;
use std::sync::Mutex;

pub const CLASSES: [&str; 8] = ["latin_letters", "digits", "punctuation", "whitespace", "arabic", "cjk", "other_unicode", "words"];

/// Feature vector: characters per class, plus the number of word starts (long words cost >1 token).
pub fn features(text: &str) -> [f64; 8] {
    let mut f = [0f64; 8];
    let mut in_word = false;
    for c in text.chars() {
        let i = if c.is_ascii_alphabetic() {
            0
        } else if c.is_ascii_digit() {
            1
        } else if c.is_whitespace() {
            3
        } else if c.is_ascii() {
            2
        } else if ('\u{0600}'..='\u{06FF}').contains(&c) || ('\u{0750}'..='\u{077F}').contains(&c) || ('\u{FB50}'..='\u{FDFF}').contains(&c) || ('\u{FE70}'..='\u{FEFF}').contains(&c) {
            4
        } else if ('\u{3040}'..='\u{9FFF}').contains(&c) || ('\u{AC00}'..='\u{D7AF}').contains(&c) {
            5
        } else {
            6
        };
        f[i] += 1.0;
        let w = c.is_alphanumeric();
        if w && !in_word {
            f[7] += 1.0;
        }
        in_word = w;
    }
    f
}

/// Conservative defaults used before calibration (tokens per unit of each feature).
pub const DEFAULT_COSTS: [f64; 8] = [0.30, 0.45, 0.60, 0.05, 0.70, 1.00, 1.20, 0.35];

#[derive(Clone, Debug)]
pub struct Fit {
    pub costs: [f64; 8],
    pub samples: usize,
    pub mean_abs_pct_error: f64,
    pub max_under_estimate_pct: f64,
    pub calibrated: bool,
}

pub struct CalibratedTokenizer {
    name: String,
    state: Mutex<State>,
}

struct State {
    samples: Vec<([f64; 8], f64)>,
    fit: Fit,
}

fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for i in 0..n {
        let p = (i..n).max_by(|&x, &y| a[x][i].abs().partial_cmp(&a[y][i].abs()).unwrap_or(std::cmp::Ordering::Equal))?;
        if a[p][i].abs() < 1e-12 {
            return None;
        }
        a.swap(i, p);
        b.swap(i, p);
        for r in i + 1..n {
            let k = a[r][i] / a[i][i];
            let pivot_row = a[i].clone();
            for (c, pv) in pivot_row.iter().enumerate().skip(i) {
                a[r][c] -= k * pv;
            }
            b[r] -= k * b[i];
        }
    }
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let s: f64 = (i + 1..n).map(|j| a[i][j] * x[j]).sum();
        x[i] = (b[i] - s) / a[i][i];
    }
    Some(x)
}

impl CalibratedTokenizer {
    pub fn new(model: &str) -> CalibratedTokenizer {
        CalibratedTokenizer {
            name: format!("calibrated:{}", model),
            state: Mutex::new(State { samples: vec![], fit: Fit { costs: DEFAULT_COSTS, samples: 0, mean_abs_pct_error: f64::NAN, max_under_estimate_pct: f64::NAN, calibrated: false } }),
        }
    }

    /// Records one ground-truth pair: the text that was sent and the provider-reported input token count.
    pub fn observe(&self, text: &str, real_tokens: usize) {
        if real_tokens == 0 {
            return;
        }
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.samples.push((features(text), real_tokens as f64));
        if g.samples.len() > 4000 {
            g.samples.drain(..1000);
        }
    }

    /// Fits costs on every second sample (train) and measures error on the others (held out). Needs at least 24
    /// samples; costs are constrained to be non-negative by iteratively removing negative coefficients.
    pub fn fit(&self) -> Fit {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let n = g.samples.len();
        if n < 24 {
            return g.fit.clone();
        }
        let train: Vec<&([f64; 8], f64)> = g.samples.iter().enumerate().filter(|(i, _)| i % 2 == 0).map(|(_, s)| s).collect();
        let test: Vec<&([f64; 8], f64)> = g.samples.iter().enumerate().filter(|(i, _)| i % 2 == 1).map(|(_, s)| s).collect();
        let mut active: Vec<usize> = (0..8).collect();
        let mut costs = [0f64; 8];
        for _ in 0..8 {
            let k = active.len();
            let mut a = vec![vec![0.0; k]; k];
            let mut b = vec![0.0; k];
            for (f, y) in &train {
                let w = 1.0 / y.max(1.0); // relative error
                for (i, &ci) in active.iter().enumerate() {
                    b[i] += w * w * f[ci] * y;
                    for (j, &cj) in active.iter().enumerate() {
                        a[i][j] += w * w * f[ci] * f[cj];
                    }
                }
            }
            for (i, row) in a.iter_mut().enumerate() {
                row[i] += 1e-6; // ridge keeps absent classes solvable
            }
            let Some(x) = solve(a, b) else { return g.fit.clone() };
            costs = [0.0; 8];
            for (i, &ci) in active.iter().enumerate() {
                costs[ci] = x[i];
            }
            let neg: Vec<usize> = active.iter().cloned().filter(|&c| costs[c] < 0.0).collect();
            if neg.is_empty() {
                break;
            }
            active.retain(|c| !neg.contains(c));
            for c in neg {
                costs[c] = 0.0;
            }
        }
        // Classes never seen in training keep the conservative default instead of 0.
        for (c, cost) in costs.iter_mut().enumerate() {
            if train.iter().all(|(f, _)| f[c] == 0.0) {
                *cost = DEFAULT_COSTS[c];
            }
        }
        let pred = |f: &[f64; 8]| f.iter().zip(costs.iter()).map(|(a, b)| a * b).sum::<f64>();
        let errs: Vec<f64> = test.iter().map(|(f, y)| (pred(f) - y) / y * 100.0).collect();
        let mape = errs.iter().map(|e| e.abs()).sum::<f64>() / errs.len().max(1) as f64;
        let under = errs.iter().cloned().fold(0.0, |m: f64, e| m.max(-e));
        g.fit = Fit { costs, samples: n, mean_abs_pct_error: mape, max_under_estimate_pct: under, calibrated: true };
        g.fit.clone()
    }

    pub fn current(&self) -> Fit {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).fit.clone()
    }

    pub fn save(&self) -> String {
        let g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.samples.iter().map(|(f, y)| format!("{} {}", f.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(" "), y)).collect::<Vec<_>>().join("\n")
    }

    pub fn load(&self, s: &str) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        for l in s.lines() {
            let v: Vec<f64> = l.split(' ').filter_map(|x| x.parse().ok()).collect();
            if v.len() == 9 {
                let mut f = [0f64; 8];
                f.copy_from_slice(&v[..8]);
                g.samples.push((f, v[8]));
            }
        }
    }
}

impl Tokenizer for CalibratedTokenizer {
    fn name(&self) -> &str {
        &self.name
    }
    fn count(&self, text: &str) -> usize {
        let g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let f = features(text);
        let t: f64 = f.iter().zip(g.fit.costs.iter()).map(|(a, b)| a * b).sum();
        // Calibrated fits are trusted less than they look: add the measured worst under-estimate as headroom.
        let head = if g.fit.calibrated { 1.0 + (g.fit.max_under_estimate_pct / 100.0).clamp(0.0, 0.5) } else { 1.0 };
        (t * head).ceil() as usize
    }
}

#[derive(Clone, Debug)]
pub struct Analysis {
    pub by_origin: BTreeMap<&'static str, (usize, usize)>, // (items, tokens)
    pub by_class: BTreeMap<&'static str, f64>,             // estimated tokens per character class
    pub total: usize,
    pub budget: usize,
    pub overhead_tokens: usize,
    pub biggest: Vec<(String, usize)>,
    pub basis: String,
}

/// Where the tokens of a package went: per origin, per script class, the biggest items, and the per-item header cost.
pub fn analyze(p: &ContextPackage, tok: &dyn Tokenizer, costs: &[f64; 8]) -> Analysis {
    let mut by_origin: BTreeMap<&'static str, (usize, usize)> = BTreeMap::new();
    let mut by_class: BTreeMap<&'static str, f64> = BTreeMap::new();
    let mut biggest: Vec<(String, usize)> = vec![];
    for it in &p.items {
        let e = by_origin.entry(it.origin.label()).or_insert((0, 0));
        e.0 += 1;
        e.1 += it.tokens;
        let f = features(&it.text);
        for (i, c) in CLASSES.iter().enumerate() {
            *by_class.entry(c).or_insert(0.0) += f[i] * costs[i];
        }
        biggest.push((it.id.clone(), it.tokens));
    }
    biggest.sort_by_key(|b| std::cmp::Reverse(b.1));
    biggest.truncate(5);
    let overhead = p.items.iter().filter(|i| i.origin != Origin::Instruction && i.origin != Origin::UserRequest).count() * 12;
    let total = p.tokens_used;
    Analysis { by_origin, by_class, total, budget: p.budget_available, overhead_tokens: overhead, biggest, basis: tok.name().to_string() }
}

impl Tokenizer for std::sync::Arc<CalibratedTokenizer> {
    fn name(&self) -> &str {
        CalibratedTokenizer::name_of(self)
    }
    fn count(&self, text: &str) -> usize {
        (**self).count(text)
    }
}

impl CalibratedTokenizer {
    fn name_of(&self) -> &str {
        &self.name
    }
}
