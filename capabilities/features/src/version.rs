//! Versions and version requirements: `MAJOR.MINOR.PATCH` (digits only) and requirements such as `^1.2.0`, `~1.2.0`,
//! `>=1.0.0 <2.0.0`, `=1.2.3`, `1.2.3` (exact) or `*`. Small on purpose: no pre-release or build metadata.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    pub fn parse(s: &str) -> Result<Version, String> {
        let parts: Vec<&str> = s.trim().split('.').collect();
        if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || p.len() > 9 || !p.chars().all(|c| c.is_ascii_digit())) {
            return Err(format!("'{}' is not a version like 1.2.3", s));
        }
        let n = |i: usize| parts[i].parse::<u64>().map_err(|_| format!("'{}' is not a version like 1.2.3", s));
        Ok(Version(n(0)?, n(1)?, n(2)?))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Ge,
    Gt,
    Le,
    Lt,
    Eq,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Req {
    comps: Vec<(Op, Version)>,
    text: String,
}

impl Req {
    pub fn any() -> Req {
        Req { comps: vec![], text: "*".into() }
    }

    pub fn parse(s: &str) -> Result<Req, String> {
        let text = s.trim();
        if text.is_empty() || text == "*" {
            return Ok(Req::any());
        }
        let mut comps = Vec::new();
        for tok in text.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()) {
            let (op, rest) = if let Some(r) = tok.strip_prefix(">=") {
                (">=", r)
            } else if let Some(r) = tok.strip_prefix("<=") {
                ("<=", r)
            } else if let Some(r) = tok.strip_prefix('>') {
                (">", r)
            } else if let Some(r) = tok.strip_prefix('<') {
                ("<", r)
            } else if let Some(r) = tok.strip_prefix('^') {
                ("^", r)
            } else if let Some(r) = tok.strip_prefix('~') {
                ("~", r)
            } else if let Some(r) = tok.strip_prefix('=') {
                ("=", r)
            } else {
                ("=", tok)
            };
            let v = Version::parse(rest).map_err(|_| format!("bad requirement '{}'", tok))?;
            match op {
                ">=" => comps.push((Op::Ge, v)),
                ">" => comps.push((Op::Gt, v)),
                "<=" => comps.push((Op::Le, v)),
                "<" => comps.push((Op::Lt, v)),
                "=" => comps.push((Op::Eq, v)),
                "^" => {
                    comps.push((Op::Ge, v));
                    let upper = if v.0 > 0 {
                        Version(v.0 + 1, 0, 0)
                    } else if v.1 > 0 {
                        Version(0, v.1 + 1, 0)
                    } else {
                        Version(0, 0, v.2 + 1)
                    };
                    comps.push((Op::Lt, upper));
                }
                _ => {
                    comps.push((Op::Ge, v));
                    comps.push((Op::Lt, Version(v.0, v.1 + 1, 0)));
                }
            }
        }
        if comps.len() > 8 {
            return Err("too many comparators".into());
        }
        Ok(Req { comps, text: text.to_string() })
    }

    pub fn matches(&self, v: &Version) -> bool {
        self.comps.iter().all(|(op, r)| match op {
            Op::Ge => v >= r,
            Op::Gt => v > r,
            Op::Le => v <= r,
            Op::Lt => v < r,
            Op::Eq => v == r,
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(req: &str, v: &str) -> bool {
        Req::parse(req).unwrap().matches(&Version::parse(v).unwrap())
    }

    #[test]
    fn requirements_follow_the_documented_meaning() {
        assert!(ok("^1.2.0", "1.9.9") && !ok("^1.2.0", "2.0.0") && !ok("^1.2.0", "1.1.9"));
        assert!(ok("^0.2.3", "0.2.9") && !ok("^0.2.3", "0.3.0"));
        assert!(ok("~1.2.0", "1.2.7") && !ok("~1.2.0", "1.3.0"));
        assert!(ok(">=1.0.0 <2.0.0", "1.5.0") && !ok(">=1.0.0 <2.0.0", "2.0.0"));
        assert!(ok("1.2.3", "1.2.3") && !ok("=1.2.3", "1.2.4"));
        assert!(ok("*", "9.9.9") && ok("", "0.0.1"));
    }

    #[test]
    fn malformed_versions_and_requirements_are_rejected() {
        for bad in ["1.2", "1.2.x", "v1.2.3", "1.2.3-beta", "", "1..3"] {
            assert!(Version::parse(bad).is_err(), "{}", bad);
        }
        for bad in ["^x", ">=", "~1", "^1.2.3.4"] {
            assert!(Req::parse(bad).is_err(), "{}", bad);
        }
        assert!(Version::parse("1.10.0").unwrap() > Version::parse("1.9.0").unwrap(), "numeric, not textual, ordering");
    }
}
