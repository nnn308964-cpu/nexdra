//! Line diff for the change viewer. Pure std, bounded: inputs above `MAX_LINES` per side are not diffed (the caller says
//! so) and the rendered result is capped, so a huge file can never stall or flood a terminal.

pub const MAX_LINES: usize = 2000;
pub const MAX_OUT_LINES: usize = 400;
const CONTEXT: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Keep,
    Add,
    Del,
}

/// Longest-common-subsequence edit script. `None` when an input is too large to diff within the bounds.
pub fn edit_script<'a>(a: &[&'a str], b: &[&'a str]) -> Option<Vec<(Op, &'a str)>> {
    if a.len() > MAX_LINES || b.len() > MAX_LINES {
        return None;
    }
    let (n, m) = (a.len(), b.len());
    let mut t = vec![0u16; (n + 1) * (m + 1)];
    let w = m + 1;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[i * w + j] = if a[i] == b[j] { t[(i + 1) * w + j + 1] + 1 } else { t[(i + 1) * w + j].max(t[i * w + j + 1]) };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::with_capacity(n + m);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push((Op::Keep, a[i]));
            i += 1;
            j += 1;
        } else if t[(i + 1) * w + j] >= t[i * w + j + 1] {
            out.push((Op::Del, a[i]));
            i += 1;
        } else {
            out.push((Op::Add, b[j]));
            j += 1;
        }
    }
    out.extend(a[i..].iter().map(|l| (Op::Del, *l)));
    out.extend(b[j..].iter().map(|l| (Op::Add, *l)));
    Some(out)
}

/// Unified-style text: `@@ -a,b +c,d @@` hunks with context, `+`/`-`/` ` prefixes. Returns (text, added, removed, truncated).
pub fn unified(before: &str, after: &str) -> Option<(String, usize, usize, bool)> {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let script = edit_script(&a, &b)?;
    let added = script.iter().filter(|(o, _)| *o == Op::Add).count();
    let removed = script.iter().filter(|(o, _)| *o == Op::Del).count();
    let changed: Vec<usize> = script.iter().enumerate().filter(|(_, (o, _))| *o != Op::Keep).map(|(i, _)| i).collect();
    let mut out: Vec<String> = Vec::new();
    let mut truncated = false;
    let mut k = 0;
    // line numbers (1-based) of the first line of each script position
    let mut pos_a = vec![0usize; script.len() + 1];
    let mut pos_b = vec![0usize; script.len() + 1];
    for (i, (o, _)) in script.iter().enumerate() {
        pos_a[i + 1] = pos_a[i] + usize::from(*o != Op::Add);
        pos_b[i + 1] = pos_b[i] + usize::from(*o != Op::Del);
    }
    while k < changed.len() {
        let start = changed[k].saturating_sub(CONTEXT);
        let mut end = changed[k] + 1;
        let mut last = k;
        while last + 1 < changed.len() && changed[last + 1] <= end + CONTEXT {
            last += 1;
            end = changed[last] + 1;
        }
        let end = (end + CONTEXT).min(script.len());
        let la = pos_a[end] - pos_a[start];
        let lb = pos_b[end] - pos_b[start];
        out.push(format!("@@ -{},{} +{},{} @@", pos_a[start] + usize::from(la > 0), la, pos_b[start] + usize::from(lb > 0), lb));
        for (o, l) in &script[start..end] {
            out.push(format!(
                "{}{}",
                match o {
                    Op::Keep => ' ',
                    Op::Add => '+',
                    Op::Del => '-',
                },
                l
            ));
        }
        k = last + 1;
        if out.len() >= MAX_OUT_LINES {
            truncated = true;
            out.truncate(MAX_OUT_LINES);
            break;
        }
    }
    Some((out.join("\n"), added, removed, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_text_has_no_hunks() {
        let (t, a, r, _) = unified("a\nb\n", "a\nb\n").unwrap();
        assert_eq!((t.as_str(), a, r), ("", 0, 0));
    }
    #[test]
    fn a_changed_line_shows_minus_and_plus_with_context() {
        let (t, a, r, _) = unified("one\ntwo\nthree\n", "one\n2\nthree\n").unwrap();
        assert_eq!((a, r), (1, 1));
        assert_eq!(t, "@@ -1,3 +1,3 @@\n one\n-two\n+2\n three");
    }
    #[test]
    fn creation_is_all_additions_and_deletion_all_removals() {
        let (t, a, r, _) = unified("", "x\ny\n").unwrap();
        assert_eq!((a, r), (2, 0));
        assert!(t.starts_with("@@ -0,0 +1,2 @@") && t.contains("+x"));
        let (_, a, r, _) = unified("x\ny\n", "").unwrap();
        assert_eq!((a, r), (0, 2));
    }
    #[test]
    fn far_apart_changes_make_separate_hunks() {
        let before: String = (1..=30).map(|i| format!("l{}\n", i)).collect();
        let after = before.replace("l2\n", "L2\n").replace("l29\n", "L29\n");
        let (t, ..) = unified(&before, &after).unwrap();
        assert_eq!(t.matches("@@").count() / 2, 2);
    }
    #[test]
    fn oversized_input_is_refused_not_attempted() {
        let big: String = (0..MAX_LINES + 1).map(|i| format!("{}\n", i)).collect();
        assert!(unified(&big, "x").is_none());
    }
    #[test]
    fn output_is_capped() {
        let before: String = (0..1500).map(|i| format!("a{}\n", i)).collect();
        let after: String = (0..1500).map(|i| format!("b{}\n", i)).collect();
        let (t, _, _, truncated) = unified(&before, &after).unwrap();
        assert!(truncated && t.lines().count() <= MAX_OUT_LINES);
    }
}
