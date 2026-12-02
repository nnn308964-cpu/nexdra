//! A small backtracking regular-expression engine (no third-party crates, D-003) for the Grep tool.
//!
//! Supported: literals, `.`, classes `[a-z0-9_]` / `[^...]`, `\d \w \s \D \W \S \b \B`, escapes (`\. \\ \t \n`),
//! anchors `^ $`, groups `( )` and `(?: )`, alternation `|`, quantifiers `* + ? {n} {n,} {n,m}` (greedy, or lazy with a
//! trailing `?`), and a leading `(?i)`. Not supported (a clear error, never a silent mis-match): backreferences,
//! lookaround, named groups, Unicode classes. Matching is per line over characters (not bytes).
//!
//! Safety: backtracking can blow up on hostile patterns, so every match attempt has a step budget; exceeding it is an
//! error ("pattern too expensive"), not a hang. Patterns are limited in size and nesting.

use std::cell::Cell;

const MAX_PATTERN: usize = 2000;
const MAX_DEPTH: usize = 64;
pub const STEP_BUDGET: u64 = 2_000_000;

#[derive(Debug, Clone)]
enum Item {
    Ch(char),
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

#[derive(Debug, Clone)]
enum Node {
    Char(char),
    Any,
    Class { neg: bool, items: Vec<Item> },
    Digit(bool),
    Word(bool),
    Space(bool),
    Start,
    End,
    WordB(bool),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { node: Box<Node>, min: u32, max: u32, lazy: bool },
}

#[derive(Debug, Clone)]
pub struct Regex {
    root: Node,
    icase: bool,
    /// A literal prefix every match must start with (a cheap pre-filter), lowercased when case-insensitive.
    prefix: Vec<char>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MatchError {
    TooExpensive,
}

struct Parser<'a> {
    s: &'a [char],
    i: usize,
}

type PResult<T> = Result<T, String>;

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn alt(&mut self, depth: usize) -> PResult<Node> {
        if depth > MAX_DEPTH {
            return Err("pattern is nested too deeply".into());
        }
        let mut branches = vec![self.concat(depth)?];
        while self.peek() == Some('|') {
            self.i += 1;
            branches.push(self.concat(depth)?);
        }
        Ok(if branches.len() == 1 { branches.pop().unwrap() } else { Node::Alt(branches) })
    }
    fn concat(&mut self, depth: usize) -> PResult<Node> {
        let mut parts = vec![];
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom(depth)?;
            parts.push(self.quantified(atom)?);
        }
        Ok(Node::Concat(parts))
    }
    fn number(&mut self) -> Option<u32> {
        let st = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        if st == self.i {
            return None;
        }
        self.s[st..self.i].iter().collect::<String>().parse().ok()
    }
    fn quantified(&mut self, atom: Node) -> PResult<Node> {
        let (min, max) = match self.peek() {
            Some('*') => (0, u32::MAX),
            Some('+') => (1, u32::MAX),
            Some('?') => (0, 1),
            Some('{') => {
                let save = self.i;
                self.i += 1;
                let lo = self.number();
                let r = match (lo, self.peek()) {
                    (Some(n), Some('}')) => Some((n, n)),
                    (Some(n), Some(',')) => {
                        self.i += 1;
                        let hi = self.number();
                        if self.peek() == Some('}') {
                            Some((n, hi.unwrap_or(u32::MAX)))
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                match r {
                    Some((a, b)) if a <= b && b <= 1000 || b == u32::MAX => (a, b),
                    Some(_) => return Err("repetition count is too large or reversed".into()),
                    None => {
                        self.i = save; // a literal '{'
                        return Ok(atom);
                    }
                }
            }
            _ => return Ok(atom),
        };
        self.i += 1;
        let lazy = if self.peek() == Some('?') {
            self.i += 1;
            true
        } else {
            false
        };
        if matches!(atom, Node::Start | Node::End | Node::WordB(_)) {
            return Err("a quantifier cannot follow an anchor".into());
        }
        Ok(Node::Repeat { node: Box::new(atom), min, max, lazy })
    }
    fn escape_item(c: char) -> Item {
        match c {
            'd' => Item::Digit(true),
            'D' => Item::Digit(false),
            'w' => Item::Word(true),
            'W' => Item::Word(false),
            's' => Item::Space(true),
            'S' => Item::Space(false),
            'n' => Item::Ch('\n'),
            't' => Item::Ch('\t'),
            'r' => Item::Ch('\r'),
            o => Item::Ch(o),
        }
    }
    fn atom(&mut self, depth: usize) -> PResult<Node> {
        let c = self.peek().ok_or("unexpected end")?;
        self.i += 1;
        Ok(match c {
            '.' => Node::Any,
            '^' => Node::Start,
            '$' => Node::End,
            '(' => {
                if self.peek() == Some('?') {
                    if self.s.get(self.i + 1) == Some(&':') {
                        self.i += 2;
                    } else {
                        return Err("group extensions (lookaround, named groups, inline flags) are not supported; use (?:...) or a leading (?i)".into());
                    }
                }
                let inner = self.alt(depth + 1)?;
                if self.peek() != Some(')') {
                    return Err("missing )".into());
                }
                self.i += 1;
                inner
            }
            ')' => return Err("unmatched )".into()),
            '*' | '+' | '?' => return Err(format!("nothing to repeat before '{}'", c)),
            '[' => self.class()?,
            '\\' => {
                let e = self.peek().ok_or("a pattern cannot end with a backslash")?;
                self.i += 1;
                match e {
                    'b' => Node::WordB(true),
                    'B' => Node::WordB(false),
                    '1'..='9' => return Err("backreferences are not supported".into()),
                    'd' => Node::Digit(true),
                    'D' => Node::Digit(false),
                    'w' => Node::Word(true),
                    'W' => Node::Word(false),
                    's' => Node::Space(true),
                    'S' => Node::Space(false),
                    'n' => Node::Char('\n'),
                    't' => Node::Char('\t'),
                    'r' => Node::Char('\r'),
                    o => Node::Char(o),
                }
            }
            o => Node::Char(o),
        })
    }
    fn class(&mut self) -> PResult<Node> {
        let neg = if self.peek() == Some('^') {
            self.i += 1;
            true
        } else {
            false
        };
        let mut items = vec![];
        let mut first = true;
        loop {
            let c = self.peek().ok_or("missing ]")?;
            self.i += 1;
            if c == ']' && !first {
                break;
            }
            first = false;
            let lo = if c == '\\' {
                let e = self.peek().ok_or("missing ]")?;
                self.i += 1;
                match Self::escape_item(e) {
                    Item::Ch(x) => x,
                    other => {
                        items.push(other);
                        continue;
                    }
                }
            } else {
                c
            };
            if self.peek() == Some('-') && self.s.get(self.i + 1).is_some_and(|n| *n != ']') {
                self.i += 1;
                let mut hi = self.peek().unwrap();
                self.i += 1;
                if hi == '\\' {
                    hi = self.peek().ok_or("missing ]")?;
                    self.i += 1;
                }
                if hi < lo {
                    return Err("class range is reversed".into());
                }
                items.push(Item::Range(lo, hi));
            } else {
                items.push(Item::Ch(lo));
            }
        }
        Ok(Node::Class { neg, items })
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn fold(c: char) -> char {
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

impl Regex {
    pub fn new(pattern: &str, case_insensitive: bool) -> Result<Regex, String> {
        if pattern.chars().count() > MAX_PATTERN {
            return Err(format!("pattern is longer than {} characters", MAX_PATTERN));
        }
        let (body, icase) = match pattern.strip_prefix("(?i)") {
            Some(rest) => (rest, true),
            None => (pattern, case_insensitive),
        };
        let chars: Vec<char> = body.chars().collect();
        let mut p = Parser { s: &chars, i: 0 };
        let root = p.alt(0)?;
        if p.i < chars.len() {
            return Err("unmatched )".into());
        }
        let mut prefix = vec![];
        if let Node::Concat(parts) = &root {
            for n in parts {
                match n {
                    Node::Char(c) => prefix.push(if icase { fold(*c) } else { *c }),
                    _ => break,
                }
            }
        }
        Ok(Regex { root, icase, prefix })
    }

    /// The first match in `line` as (start, end) char indexes, or None.
    pub fn find(&self, line: &[char]) -> Result<Option<(usize, usize)>, MatchError> {
        let steps = Cell::new(0u64);
        for start in 0..=line.len() {
            if !self.prefix.is_empty() {
                if start + self.prefix.len() > line.len() {
                    break;
                }
                let ok = self.prefix.iter().enumerate().all(|(k, p)| if self.icase { fold(line[start + k]) == *p } else { line[start + k] == *p });
                if !ok {
                    continue;
                }
            }
            let mut end = None;
            let found = self.m(&self.root, line, start, &steps, &mut |e| {
                end = Some(e);
                true
            })?;
            if found {
                return Ok(Some((start, end.unwrap())));
            }
        }
        Ok(None)
    }

    pub fn is_match(&self, line: &str) -> Result<bool, MatchError> {
        let chars: Vec<char> = line.chars().collect();
        Ok(self.find(&chars)?.is_some())
    }

    fn one(&self, node: &Node, c: char) -> bool {
        match node {
            Node::Char(x) => {
                if self.icase {
                    fold(*x) == fold(c)
                } else {
                    *x == c
                }
            }
            Node::Any => c != '\n',
            Node::Digit(p) => c.is_ascii_digit() == *p,
            Node::Word(p) => is_word(c) == *p,
            Node::Space(p) => c.is_whitespace() == *p,
            Node::Class { neg, items } => {
                let hit = items.iter().any(|it| match it {
                    Item::Ch(x) => {
                        if self.icase {
                            fold(*x) == fold(c)
                        } else {
                            *x == c
                        }
                    }
                    Item::Range(a, b) => (*a <= c && c <= *b) || (self.icase && ((*a <= fold(c) && fold(c) <= *b) || c.to_uppercase().any(|u| *a <= u && u <= *b))),
                    Item::Digit(p) => c.is_ascii_digit() == *p,
                    Item::Word(p) => is_word(c) == *p,
                    Item::Space(p) => c.is_whitespace() == *p,
                });
                hit != *neg
            }
            _ => false,
        }
    }

    fn m(&self, node: &Node, s: &[char], i: usize, steps: &Cell<u64>, k: &mut dyn FnMut(usize) -> bool) -> Result<bool, MatchError> {
        steps.set(steps.get() + 1);
        if steps.get() > STEP_BUDGET {
            return Err(MatchError::TooExpensive);
        }
        match node {
            Node::Start => Ok(i == 0 && k(i)),
            Node::End => Ok(i == s.len() && k(i)),
            Node::WordB(want) => {
                let before = i > 0 && is_word(s[i - 1]);
                let after = i < s.len() && is_word(s[i]);
                Ok(((before != after) == *want) && k(i))
            }
            Node::Concat(parts) => self.concat(parts, s, i, steps, k),
            Node::Alt(branches) => {
                for b in branches {
                    if self.m(b, s, i, steps, k)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Node::Repeat { node, min, max, lazy } => self.rep(node, *min, *max, *lazy, 0, s, i, steps, k),
            single => Ok(i < s.len() && self.one(single, s[i]) && k(i + 1)),
        }
    }

    fn concat(&self, parts: &[Node], s: &[char], i: usize, steps: &Cell<u64>, k: &mut dyn FnMut(usize) -> bool) -> Result<bool, MatchError> {
        match parts.split_first() {
            None => Ok(k(i)),
            Some((first, rest)) => {
                let mut err = None;
                let r = self.m(first, s, i, steps, &mut |j| match self.concat(rest, s, j, steps, k) {
                    Ok(b) => b,
                    Err(e) => {
                        err = Some(e);
                        true // stop the search; the error is reported below
                    }
                })?;
                match err {
                    Some(e) => Err(e),
                    None => Ok(r),
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn rep(&self, node: &Node, min: u32, max: u32, lazy: bool, count: u32, s: &[char], i: usize, steps: &Cell<u64>, k: &mut dyn FnMut(usize) -> bool) -> Result<bool, MatchError> {
        steps.set(steps.get() + 1);
        if steps.get() > STEP_BUDGET {
            return Err(MatchError::TooExpensive);
        }
        let try_more = |this: &Regex, k: &mut dyn FnMut(usize) -> bool| -> Result<bool, MatchError> {
            if count >= max {
                return Ok(false);
            }
            let mut err = None;
            let r = this.m(node, s, i, steps, &mut |j| {
                if j == i && count >= min {
                    return false; // an empty iteration cannot make progress
                }
                match this.rep(node, min, max, lazy, count + 1, s, j, steps, k) {
                    Ok(b) => b,
                    Err(e) => {
                        err = Some(e);
                        true
                    }
                }
            })?;
            match err {
                Some(e) => Err(e),
                None => Ok(r),
            }
        };
        if lazy {
            if count >= min && k(i) {
                return Ok(true);
            }
            try_more(self, k)
        } else {
            if try_more(self, k)? {
                return Ok(true);
            }
            Ok(count >= min && k(i))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(p: &str, s: &str) -> bool {
        Regex::new(p, false).unwrap().is_match(s).unwrap()
    }
    fn span(p: &str, s: &str) -> Option<String> {
        let cs: Vec<char> = s.chars().collect();
        Regex::new(p, false).unwrap().find(&cs).unwrap().map(|(a, b)| cs[a..b].iter().collect())
    }

    #[test]
    fn basics() {
        assert!(t("foo", "a foo b") && !t("foo", "a fo b"));
        assert!(t("^foo$", "foo") && !t("^foo$", "foo "));
        assert!(t("f.o", "fxo") && !t("f.o", "fo"));
        assert!(t(r"\d+\.\d+", "v 3.14") && !t(r"\d+\.\d+", "v 3x14"));
        assert!(t("[a-c]x[^0-9]", "bxz") && !t("[a-c]x[^0-9]", "bx5"));
        assert!(t(r"\bcat\b", "a cat sat") && !t(r"\bcat\b", "concatenate"));
        assert!(t("colou?r", "color") && t("colou?r", "colour"));
        assert!(t("a{2,3}b", "caab") && !t("a{2,3}b", "cab"));
        assert!(t("(foo|bar)baz", "xbarbaz") && !t("(foo|bar)baz", "xbazbaz"));
        assert!(t("(?:ab)+c", "ababc") && !t("(?:ab)+c", "aabbc"));
        assert!(t("a{", "a{"), "a lone brace is a literal");
    }

    #[test]
    fn greedy_lazy_and_spans() {
        assert_eq!(span("a.*b", "xaybzb").as_deref(), Some("aybzb"));
        assert_eq!(span("a.*?b", "xaybzb").as_deref(), Some("ayb"));
        assert_eq!(span(r"\w+@\w+", "mail bob@host now").as_deref(), Some("bob@host"));
        assert_eq!(span("x*", "abc").as_deref(), Some(""));
    }

    #[test]
    fn case_insensitive_and_unicode() {
        assert!(Regex::new("hello", true).unwrap().is_match("Say HELLO").unwrap());
        assert!(Regex::new("(?i)straße|ÄÖ", false).unwrap().is_match("äö").unwrap());
        assert!(t("وزير", "قال وزير") && t("[ء-ي]+", "abc مرحبا"));
    }

    #[test]
    fn errors_are_clear_not_silent() {
        for bad in ["(", ")", "[abc", "*a", r"(\1)", "(?=x)", "a{3,1}", "\\", "^*"] {
            assert!(Regex::new(bad, false).is_err(), "{bad}");
        }
        assert!(Regex::new(&"a".repeat(MAX_PATTERN + 1), false).is_err());
        assert!(Regex::new(&format!("{}x{}", "(".repeat(100), ")".repeat(100)), false).is_err(), "nesting limit");
    }

    #[test]
    fn catastrophic_patterns_stop_at_the_budget_instead_of_hanging() {
        let re = Regex::new("(a+)+$", false).unwrap();
        let s = format!("{}b", "a".repeat(40));
        assert_eq!(re.is_match(&s), Err(MatchError::TooExpensive));
        let ok = Regex::new("(a|b)*c", false).unwrap();
        assert!(ok.is_match("ababababc").unwrap());
    }
}
