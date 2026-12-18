//! Doc ids. Every doc in the [`DocIndex`](crate::doc_index::DocIndex) is keyed
//! by an [`Id`]: a URI-style `scheme:path` naming where the doc came from.
//!
//! - `content:notes/a.md` — an authored doc; the path is relative to `content/`.
//! - `archive:notes/a.json` — a page emitted by an archive; the path is its output path.
//!
//! [`Id::parse`] accepts a bare path as shorthand for `content:`, so
//! `doc(id="about.md")` and `doc(id="content:about.md")` name the same doc. An id
//! always prints (and serializes) with its scheme.

use anyhow::{Result, anyhow};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::path::{Path, PathBuf};

/// Where a doc came from. Declaration order is the sort order (content first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scheme {
    Content,
    Archive,
}

impl Scheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Scheme::Content => "content",
            Scheme::Archive => "archive",
        }
    }

    fn from_name(name: &str) -> Option<Scheme> {
        match name {
            "content" => Some(Scheme::Content),
            "archive" => Some(Scheme::Archive),
            _ => None,
        }
    }
}

impl fmt::Display for Scheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id {
    pub scheme: Scheme,
    path: PathBuf,
}

impl Id {
    pub fn new(scheme: Scheme, path: impl Into<PathBuf>) -> Id {
        Id {
            scheme,
            path: path.into(),
        }
    }

    /// An authored doc's id: `content:<path>`.
    pub fn content(path: impl Into<PathBuf>) -> Id {
        Id::new(Scheme::Content, path)
    }

    /// An archive page's id: `archive:<output path>`.
    pub fn archive(path: impl Into<PathBuf>) -> Id {
        Id::new(Scheme::Archive, path)
    }

    /// The path part, for path-shaped logic (stems, extensions, directories).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Parse `scheme:path` or a bare path (→ `content:`).
    pub fn parse(input: &str) -> Result<Id> {
        let (scheme, path) = split_scheme(input)?;
        Ok(Id::new(scheme, path))
    }
}

/// Split a leading `scheme:` off `input`, defaulting to `content`. A prefix is
/// only treated as a scheme when it looks like one (`[a-z][a-z0-9+.-]*`), so a
/// colon later in a path is left alone; a scheme-shaped prefix that names no
/// known scheme is an error (catches typos like `archives:`). Shared by ids and
/// query path globs.
pub fn split_scheme(input: &str) -> Result<(Scheme, &str)> {
    let Some((prefix, rest)) = input.split_once(':') else {
        return Ok((Scheme::Content, input));
    };
    let mut chars = prefix.chars();
    let scheme_shaped = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+.-".contains(c));
    if !scheme_shaped {
        return Ok((Scheme::Content, input));
    }
    let scheme = Scheme::from_name(prefix)
        .ok_or_else(|| anyhow!("unknown id scheme '{prefix}' in '{input}'"))?;
    Ok((scheme, rest))
}

/// A plain path is an authored doc's id (`content:<path>`). Lets tests and the
/// read phase build ids from paths without spelling out the scheme.
impl From<PathBuf> for Id {
    fn from(path: PathBuf) -> Id {
        Id::content(path)
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Forward slashes on every platform, so ids are portable strings.
        let path = self.path.to_string_lossy().replace('\\', "/");
        write!(f, "{}:{}", self.scheme, path)
    }
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Id, D::Error> {
        let s = String::deserialize(d)?;
        Id::parse(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_path_is_content() {
        assert_eq!(Id::parse("notes/a.md").unwrap(), Id::content("notes/a.md"));
    }

    #[test]
    fn explicit_schemes_parse() {
        assert_eq!(
            Id::parse("content:notes/a.md").unwrap(),
            Id::content("notes/a.md")
        );
        assert_eq!(
            Id::parse("archive:notes/a.json").unwrap(),
            Id::archive("notes/a.json")
        );
    }

    #[test]
    fn unknown_scheme_errors() {
        let err = Id::parse("archives:x.json").unwrap_err().to_string();
        assert_eq!(err, "unknown id scheme 'archives' in 'archives:x.json'");
    }

    #[test]
    fn colon_later_in_path_is_not_a_scheme() {
        assert_eq!(
            Id::parse("notes/2024:x.md").unwrap(),
            Id::content("notes/2024:x.md")
        );
        // Not scheme-shaped (uppercase), so the whole string is a content path.
        assert_eq!(Id::parse("C:x.md").unwrap(), Id::content("C:x.md"));
    }

    #[test]
    fn displays_with_scheme_and_round_trips() {
        let id = Id::archive("notes/a.json");
        assert_eq!(id.to_string(), "archive:notes/a.json");
        assert_eq!(Id::parse(&id.to_string()).unwrap(), id);
    }

    #[test]
    fn content_sorts_before_archive() {
        assert!(Id::content("z.md") < Id::archive("a.html"));
    }
}
