//! Package names, semantic versions and version requirements (12.2).

use std::cmp::Ordering;

/// Whether `name` is a package name: `owner/name`, two segments of
/// lowercase ASCII letters, digits and `-`, each starting with a letter.
pub fn is_package_name(name: &str) -> bool {
    let segs: Vec<&str> = name.split('/').collect();
    segs.len() == 2
        && segs.iter().all(|s| {
            s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

/// A semantic version `MAJOR.MINOR.PATCH` with an optional `-pre` suffix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

fn number(s: &str) -> Option<u64> {
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0'))
    {
        return None;
    }
    s.parse().ok()
}

fn pre_ok(p: &str) -> bool {
    !p.is_empty()
        && p.split('.')
            .all(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        if pre.is_some_and(|p| !pre_ok(p)) {
            return None;
        }
        let parts: Vec<&str> = core.split('.').collect();
        let [a, b, c] = parts[..] else {
            return None;
        };
        Some(Version {
            major: number(a)?,
            minor: number(b)?,
            patch: number(c)?,
            pre: pre.map(str::to_string),
        })
    }

    fn core(&self) -> (u64, u64, u64) {
        (self.major, self.minor, self.patch)
    }
}

/// The version as written in a manifest.
impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(p) = &self.pre {
            write!(f, "-{p}")?;
        }
        Ok(())
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core()
            .cmp(&other.core())
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // A pre-release comes before its release.
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (Some(a), Some(b)) => cmp_pre(a, b),
            })
    }
}

fn cmp_pre(a: &str, b: &str) -> Ordering {
    let (xs, ys): (Vec<&str>, Vec<&str>) = (a.split('.').collect(), b.split('.').collect());
    for (x, y) in xs.iter().zip(ys.iter()) {
        let o = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(m), Ok(n)) => m.cmp(&n),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => x.cmp(y),
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    xs.len().cmp(&ys.len())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Ge,
    Gt,
    Le,
    Lt,
    Eq,
}

/// A version requirement: the intersection of its comparisons. A
/// comparison marked `bound` is the upper or lower edge a range implies
/// (`^1.2` is `>=1.2.0, <2.0.0`), not a version the user wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requirement {
    cmps: Vec<(Op, Version, bool)>,
}

/// A version written with one, two or three numbers, as requirements allow.
fn partial(s: &str) -> Option<(Version, usize)> {
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.is_empty() || parts.len() > 3 || (pre.is_some() && parts.len() != 3) {
        return None;
    }
    if pre.is_some_and(|p| !pre_ok(p)) {
        return None;
    }
    let mut n = [0u64; 3];
    for (i, p) in parts.iter().enumerate() {
        n[i] = number(p)?;
    }
    Some((
        Version {
            major: n[0],
            minor: n[1],
            patch: n[2],
            pre: pre.map(str::to_string),
        },
        parts.len(),
    ))
}

/// The next version after `v` at position `at`, or `None` when the number
/// there is already the largest one.
fn bump(v: &Version, at: usize) -> Option<Version> {
    let (major, minor, patch) = match at {
        0 => (v.major.checked_add(1)?, 0, 0),
        1 => (v.major, v.minor.checked_add(1)?, 0),
        _ => (v.major, v.minor, v.patch.checked_add(1)?),
    };
    Some(Version {
        major,
        minor,
        patch,
        pre: None,
    })
}

impl Requirement {
    pub fn parse(s: &str) -> Option<Requirement> {
        let mut cmps = Vec::new();
        for item in s.split(',').map(str::trim) {
            if item.is_empty() {
                return None;
            }
            let (op, rest) = ["^", "~", ">=", "<=", "=", ">", "<"]
                .iter()
                .find_map(|o| item.strip_prefix(o).map(|r| (*o, r.trim())))
                .unwrap_or(("^", item));
            let (v, n) = partial(rest)?;
            match op {
                // `^1.2.3`: up to the next change of the leftmost non-zero
                // number; `^0.2.3` stays below `0.3.0`.
                "^" => {
                    let at = if v.major > 0 || n == 1 {
                        0
                    } else if v.minor > 0 || n == 2 {
                        1
                    } else {
                        2
                    };
                    cmps.push((Op::Lt, bump(&v, at)?, true));
                    cmps.push((Op::Ge, v, false));
                }
                "~" => {
                    let at = if n == 1 { 0 } else { 1 };
                    cmps.push((Op::Lt, bump(&v, at)?, true));
                    cmps.push((Op::Ge, v, false));
                }
                "=" if n == 3 => cmps.push((Op::Eq, v, false)),
                "=" => {
                    cmps.push((Op::Lt, bump(&v, n - 1)?, true));
                    cmps.push((Op::Ge, v, false));
                }
                ">=" => cmps.push((Op::Ge, v, false)),
                ">" if n == 3 => cmps.push((Op::Gt, v, false)),
                ">" => cmps.push((Op::Ge, bump(&v, n - 1)?, true)),
                "<=" if n == 3 => cmps.push((Op::Le, v, false)),
                "<=" => cmps.push((Op::Lt, bump(&v, n - 1)?, true)),
                "<" => cmps.push((Op::Lt, v, false)),
                _ => return None,
            }
        }
        Some(Requirement { cmps })
    }

    /// Whether `v` satisfies every comparison. A pre-release matches only a
    /// requirement that names a pre-release of the same `MAJOR.MINOR.PATCH`.
    pub fn matches(&self, v: &Version) -> bool {
        if v.pre.is_some()
            && !self
                .cmps
                .iter()
                .any(|(_, c, bound)| !bound && c.pre.is_some() && c.core() == v.core())
        {
            return false;
        }
        self.cmps.iter().all(|(op, c, bound)| match op {
            Op::Ge => v >= c,
            Op::Gt => v > c,
            Op::Le => v <= c,
            // The upper edge of a range excludes its pre-releases too:
            // `^1.2` does not admit `2.0.0-pre`.
            Op::Lt if *bound => v.core() < c.core(),
            Op::Lt => v < c,
            Op::Eq => v == c,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(req: &str, v: &str) -> bool {
        Requirement::parse(req)
            .unwrap()
            .matches(&Version::parse(v).unwrap())
    }

    #[test]
    fn names() {
        assert!(is_package_name("acme/json"));
        assert!(is_package_name("a1/b-2"));
        assert!(!is_package_name("Acme/json"));
        assert!(!is_package_name("acme"));
        assert!(!is_package_name("acme/json/x"));
        assert!(!is_package_name("1acme/json"));
        assert!(!is_package_name("acme/_json"));
    }

    #[test]
    fn versions() {
        assert!(Version::parse("1.2.3").is_some());
        assert!(Version::parse("1.2.3-beta.1").is_some());
        assert!(Version::parse("1.2").is_none());
        assert!(Version::parse("01.2.3").is_none());
        assert!(Version::parse("1.2.3-").is_none());
    }

    #[test]
    fn requirements_follow_the_table() {
        assert!(m("^1.2.3", "1.9.0") && !m("^1.2.3", "2.0.0") && !m("^1.2.3", "1.2.2"));
        assert!(m("1.2.3", "1.4.0"));
        assert!(m("^0.2.3", "0.2.9") && !m("^0.2.3", "0.3.0"));
        assert!(m("~1.2.3", "1.2.9") && !m("~1.2.3", "1.3.0"));
        assert!(m("=1.2.3", "1.2.3") && !m("=1.2.3", "1.2.4"));
        assert!(m(">=1.2, <1.5", "1.4.9") && !m(">=1.2, <1.5", "1.5.0"));
        assert!(m("^1.2", "1.2.0") && !m("^1.2", "1.1.9"));
        assert!(!m("^1.0.0", "1.1.0-beta"));
        assert!(m("^1.1.0-beta", "1.1.0-beta.2"));
        assert!(!m("^1.1.0-beta", "1.2.0-beta"));
        assert!(!m("<2.0.0", "2.0.0-rc.1"));
        assert!(Requirement::parse("^x").is_none());
        assert!(Requirement::parse("").is_none());
    }

    #[test]
    fn partial_and_edge_requirements() {
        assert!(m(">1.2", "1.3.0") && !m(">1.2", "1.2.9"));
        assert!(!m(">1.2, <=1.3.0-alpha", "1.3.0-alpha"));
        assert!(m("<=1.2", "1.2.9") && !m("<=1.2", "1.3.0"));
        assert!(m("=1.2", "1.2.7") && !m("=1.2", "1.3.0"));
        assert!(m("~1", "1.9.0") && !m("~1", "2.0.0"));
        assert!(m("^0", "0.9.0") && !m("^0", "1.0.0"));
        assert!(m("^0.0", "0.0.9") && !m("^0.0", "0.1.0"));
        assert!(!m("^1.2", "2.0.0-pre"));
        // A real `-0` pre-release is not mistaken for a range edge.
        assert!(m("=1.0.0-0", "1.0.0-0"));
        assert!(m("^1.0.0-0", "1.0.0-1"));
        // A bound past the largest number is not a requirement.
        let max = u64::MAX;
        assert!(Requirement::parse(&format!("^{max}.0.0")).is_none());
        assert!(Requirement::parse(&format!("^0.0.{max}")).is_none());
        assert!(Requirement::parse(&format!("~1.{max}.0")).is_none());
        assert!(Requirement::parse(&format!("<={max}")).is_none());
        assert!(Requirement::parse(&format!("={max}.1.2")).is_some());
    }
}
