//! Versions as `migrate 0.1 to 0.2` and potion.toml's `version` write them:
//! one to three numbers (`0.1` is `0.1.0`), maybe a pre-release after `-`
//! (`1.0.0-rc.1`), compared as Semantic Versioning does (`0.10` is newer
//! than `0.9`; `1.0.0-rc.1` comes before `1.0.0`).

use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub core: [u64; 3],
    /// The pre-release identifiers: numbers, or words.
    pub pre: Vec<Ident>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ident {
    Number(u64),
    Word(String),
}

impl Version {
    pub fn parse(text: &str) -> Result<Version, String> {
        let bad = |why: &str| Err(format!("`{text}` is not a version ({why}): write one to three numbers, as `0.2` or `1.4.0`, maybe with a pre-release, as `1.0.0-rc.1`"));
        let (core_text, pre_text) = match text.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (text, None),
        };
        let parts: Vec<&str> = core_text.split('.').collect();
        if parts.is_empty() || parts.len() > 3 {
            return bad("too many numbers");
        }
        let mut core = [0u64; 3];
        for (i, p) in parts.iter().enumerate() {
            if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
                return bad("a part is not a number");
            }
            if p.len() > 1 && p.starts_with('0') {
                return bad("a number starts with 0");
            }
            core[i] = p.parse().map_err(|_| format!("`{text}` is not a version (a number is too big)"))?;
        }
        let mut pre = Vec::new();
        if let Some(p) = pre_text {
            for id in p.split('.') {
                if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                    return bad("a pre-release part is empty or has other characters than letters, digits and `-`");
                }
                if id.chars().all(|c| c.is_ascii_digit()) {
                    if id.len() > 1 && id.starts_with('0') {
                        return bad("a number starts with 0");
                    }
                    pre.push(Ident::Number(id.parse().map_err(|_| format!("`{text}` is not a version (a number is too big)"))?));
                } else {
                    pre.push(Ident::Word(id.to_string()));
                }
            }
        }
        Ok(Version { core, pre })
    }

    /// `0.1.0`, `1.0.0-rc.1`: the same text for equal versions.
    pub fn normalized(&self) -> String {
        let core = format!("{}.{}.{}", self.core[0], self.core[1], self.core[2]);
        if self.pre.is_empty() {
            return core;
        }
        let pre: Vec<String> = self
            .pre
            .iter()
            .map(|i| match i {
                Ident::Number(n) => n.to_string(),
                Ident::Word(w) => w.clone(),
            })
            .collect();
        format!("{core}-{}", pre.join("."))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (a, b) in self.pre.iter().zip(&other.pre) {
                    let o = match (a, b) {
                        (Ident::Number(x), Ident::Number(y)) => x.cmp(y),
                        (Ident::Number(_), Ident::Word(_)) => Ordering::Less,
                        (Ident::Word(_), Ident::Number(_)) => Ordering::Greater,
                        (Ident::Word(x), Ident::Word(y)) => x.cmp(y),
                    };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                self.pre.len().cmp(&other.pre.len())
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_semver() {
        let v = |s: &str| Version::parse(s).unwrap();
        assert_eq!(v("0.1"), v("0.1.0"));
        assert_eq!(v("0.1").normalized(), "0.1.0");
        assert!(v("0.10") > v("0.9"));
        assert!(v("0.10") != v("0.1"));
        assert!(v("1.0.0-rc.1") < v("1.0.0"));
        assert!(v("1.0.0-rc.2") < v("1.0.0-rc.10"));
        assert!(v("1.0.0-alpha") < v("1.0.0-alpha.1"));
        assert_eq!(v("1.0.0-rc.1").normalized(), "1.0.0-rc.1");
        for bad in ["", "1.2.3.4", "01.2", "1.x", "1.0-", "1..2", "1.0-rc..1"] {
            assert!(Version::parse(bad).is_err(), "{bad}");
        }
    }
}
