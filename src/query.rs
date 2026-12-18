use crate::doc::Doc;
use crate::id::{Id, Scheme, split_scheme};
use anyhow::{Result, anyhow};
use globset::{Glob, GlobBuilder, GlobMatcher};
use serde_yaml_ng::Mapping;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderKey {
    Title,
    Date,
    Updated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDir {
    Asc,
    Desc,
}

#[derive(Debug, Clone)]
pub struct Query {
    /// The id scheme a query selects. A `path` glob may name it with a prefix
    /// (`archive:**/*.json`); a bare glob — or no glob — means `content`, so a
    /// query matches exactly one scheme and listings are authored-only unless
    /// they ask for archive pages.
    pub scheme: Scheme,
    /// Glob over the id's path part (the scheme prefix is split off first).
    pub path: Option<Glob>,
    pub order_by: OrderKey,
    pub sort: SortDir,
    pub omit: Vec<Id>,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            scheme: Scheme::Content,
            path: None,
            order_by: OrderKey::Date,
            sort: SortDir::Desc,
            omit: Vec::new(),
        }
    }
}

/// Field names accepted by query-style kwargs. Shared with the Tera adapter
/// in `tera_env::query` so both parsers reject the same typos. `limit` is
/// intentionally absent: capping result counts is a render-time concern handled
/// by the `collection()` filter's `limit=` argument (or an archive's `limit:`),
/// not part of a collection's definition.
pub(crate) const KNOWN_KEYS: &[&str] = &["path", "order_by", "sort", "omit"];

impl Query {
    /// Build from a YAML map (e.g. the `query:` sub-mapping in a generator's
    /// frontmatter). Matching kwargs parsing for the Tera `query()` function
    /// lives in `tera_env::query` — kept as a sibling rather than collapsed
    /// into a single generic, because serde_yaml_ng::Value and tera::Value
    /// have different shapes and the parsing is small enough that abstraction
    /// would cost more than it saves.
    pub fn from_yaml_mapping(m: &Mapping) -> Result<Self> {
        for k in m.keys() {
            let key = k
                .as_str()
                .ok_or_else(|| anyhow!("query: keys must be strings"))?;
            // `limit` moved out of the collection definition; point users at the
            // render-time replacements rather than emitting a generic typo error.
            if key == "limit" {
                return Err(anyhow!(
                    "query: `limit` is no longer a collection key — use the \
                     `collection()` filter's `limit=` argument, or an archive's `limit:`"
                ));
            }
            if !KNOWN_KEYS.contains(&key) {
                return Err(anyhow!(
                    "query: unknown key `{}` (allowed: {})",
                    key,
                    KNOWN_KEYS.join(", ")
                ));
            }
        }

        let mut q = Self::default();

        if let Some(v) = m.get("path") {
            let s = v
                .as_str()
                .ok_or_else(|| anyhow!("query: `path` must be a string"))?;
            let (scheme, pattern) = split_scheme(s).map_err(|e| anyhow!("query: {e}"))?;
            let glob = GlobBuilder::new(pattern)
                .literal_separator(true)
                .build()
                .map_err(|e| anyhow!("query: invalid glob `{}`: {}", s, e))?;
            q.scheme = scheme;
            q.path = Some(glob);
        }

        if let Some(v) = m.get("order_by") {
            let s = v
                .as_str()
                .ok_or_else(|| anyhow!("query: `order_by` must be a string"))?;
            q.order_by = match s {
                "title" => OrderKey::Title,
                "date" => OrderKey::Date,
                "updated" => OrderKey::Updated,
                other => {
                    return Err(anyhow!(
                        "query: `order_by` must be one of title|date|updated (got `{}`)",
                        other
                    ));
                }
            };
        }

        if let Some(v) = m.get("sort") {
            let s = v
                .as_str()
                .ok_or_else(|| anyhow!("query: `sort` must be a string"))?;
            q.sort = match s {
                "asc" => SortDir::Asc,
                "desc" => SortDir::Desc,
                other => {
                    return Err(anyhow!(
                        "query: `sort` must be one of asc|desc (got `{}`)",
                        other
                    ));
                }
            };
        }

        if let Some(v) = m.get("omit") {
            let seq = v
                .as_sequence()
                .ok_or_else(|| anyhow!("query: `omit` must be an array of strings"))?;
            q.omit = seq
                .iter()
                .map(|e| {
                    let s = e
                        .as_str()
                        .ok_or_else(|| anyhow!("query: `omit` entries must be strings"))?;
                    Id::parse(s).map_err(|e| anyhow!("query: {e}"))
                })
                .collect::<Result<Vec<_>>>()?;
        }

        Ok(q)
    }
}

impl Query {
    /// Linear scan over `docs`: filter by path glob and `omit`, then sort.
    /// Accepts any `&Doc` iterator (a `&[Doc]` slice or `DocIndex`'s `HashMap`
    /// values), so there are no secondary indexes — the spec §11 "fully populated
    /// before listing" invariant is what makes this correct, not the data
    /// structure. A query defines the *whole* matching set; capping the count is
    /// a render-time concern (the `collection()` filter / archive `limit:`).
    pub fn evaluate<'a>(&self, docs: impl IntoIterator<Item = &'a Doc>) -> Vec<&'a Doc> {
        let matcher: Option<GlobMatcher> = self.path.as_ref().map(Glob::compile_matcher);
        let omit: HashSet<&Id> = self.omit.iter().collect();

        let mut results: Vec<&Doc> = docs
            .into_iter()
            .filter(|d| {
                if d.id.scheme != self.scheme {
                    return false;
                }
                if let Some(m) = &matcher
                    && !m.is_match(d.id.path())
                {
                    return false;
                }
                if omit.contains(&d.id) {
                    return false;
                }
                true
            })
            .collect();

        results.sort_by(|a, b| {
            let cmp = match self.order_by {
                OrderKey::Title => a.title.cmp(&b.title),
                OrderKey::Date => a.date.cmp(&b.date),
                OrderKey::Updated => a.updated.cmp(&b.updated),
            };
            let cmp = match self.sort {
                SortDir::Asc => cmp,
                SortDir::Desc => cmp.reverse(),
            };
            // Stable tiebreak on `id` for a total order regardless of input
            // order. `DocIndex` already yields docs sorted by `id`, but the
            // generator path passes a `Vec` in filesystem-walk order, so without
            // this two docs with equal sort keys could swap between runs/machines.
            cmp.then_with(|| a.id.cmp(&b.id))
        });

        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::Id;
    use chrono::{DateTime, NaiveDate, Utc};

    fn at(date: &str) -> DateTime<Utc> {
        NaiveDate::parse_from_str(date, "%Y-%m-%d")
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
    }

    fn doc(id: &str, title: &str, date: &str) -> Doc {
        Doc {
            id: Id::content(id),
            title: title.to_string(),
            date: at(date),
            updated: at(date),
            ..Default::default()
        }
    }

    fn yaml_mapping(s: &str) -> Mapping {
        serde_yaml_ng::from_str(s).unwrap()
    }

    #[test]
    fn path_scheme_selects_which_docs_match() {
        let mut generated = doc("x", "Gen", "2025-01-01");
        generated.id = Id::archive("posts/a.json");
        let docs = [doc("posts/a.md", "A", "2025-01-01"), generated];

        // No path, or a bare glob: content only.
        let all = Query::default().evaluate(&docs);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].title, "A");
        let bare = Query::from_yaml_mapping(&yaml_mapping("path: \"posts/*\"\n")).unwrap();
        assert_eq!(bare.evaluate(&docs)[0].title, "A");

        // An `archive:` glob: archive pages only, matched on the path part.
        let q =
            Query::from_yaml_mapping(&yaml_mapping("path: \"archive:posts/*.json\"\n")).unwrap();
        let hits = q.evaluate(&docs);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Gen");
    }

    #[test]
    fn path_with_unknown_scheme_errors() {
        let err = Query::from_yaml_mapping(&yaml_mapping("path: \"archives:*\"\n")).unwrap_err();
        assert!(
            err.to_string().contains("unknown id scheme 'archives'"),
            "{err}"
        );
    }

    #[test]
    fn from_yaml_mapping_empty_is_default() {
        let q = Query::from_yaml_mapping(&Mapping::new()).unwrap();
        assert!(q.path.is_none());
        assert_eq!(q.order_by, OrderKey::Date);
        assert_eq!(q.sort, SortDir::Desc);
    }

    #[test]
    fn from_yaml_mapping_all_fields() {
        let m = yaml_mapping("path: \"posts/*.md\"\norder_by: title\nsort: asc\n");
        let q = Query::from_yaml_mapping(&m).unwrap();
        assert!(q.path.is_some());
        assert_eq!(q.order_by, OrderKey::Title);
        assert_eq!(q.sort, SortDir::Asc);
    }

    #[test]
    fn from_yaml_mapping_unknown_key_errors() {
        let m = yaml_mapping("paht: x\n");
        assert!(Query::from_yaml_mapping(&m).is_err());
    }

    #[test]
    fn from_yaml_mapping_limit_key_errors_with_pointer() {
        // `limit` is no longer a collection key; the error should point at the
        // render-time replacements.
        let m = yaml_mapping("limit: 5\n");
        let err = Query::from_yaml_mapping(&m).unwrap_err().to_string();
        assert!(err.contains("limit"), "error should mention limit: {err}");
        assert!(
            err.contains("collection()") || err.contains("archive"),
            "error should point at the replacement: {err}"
        );
    }

    #[test]
    fn from_yaml_mapping_parses_omit() {
        let m = yaml_mapping("omit:\n  - posts/a.md\n  - posts/b.md\n");
        let q = Query::from_yaml_mapping(&m).unwrap();
        assert_eq!(
            q.omit,
            vec![
                crate::id::Id::content("posts/a.md"),
                crate::id::Id::content("posts/b.md")
            ]
        );
    }

    #[test]
    fn from_yaml_mapping_omit_not_sequence_errors() {
        let m = yaml_mapping("omit: posts/a.md\n");
        assert!(Query::from_yaml_mapping(&m).is_err());
    }

    #[test]
    fn from_yaml_mapping_omit_non_string_entry_errors() {
        let m = yaml_mapping("omit:\n  - 42\n");
        assert!(Query::from_yaml_mapping(&m).is_err());
    }

    #[test]
    fn evaluate_filters_by_path_glob() {
        let docs = vec![
            doc("posts/a.md", "A", "2025-01-01"),
            doc("posts/sub/b.md", "B", "2025-01-02"),
            doc("pages/c.md", "C", "2025-01-03"),
        ];
        let q = Query::from_yaml_mapping(&yaml_mapping("path: \"posts/*.md\"\n")).unwrap();
        let results = q.evaluate(&docs);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "A");
    }

    #[test]
    fn evaluate_default_order_is_date_desc() {
        let docs = vec![
            doc("a.md", "A", "2025-01-01"),
            doc("b.md", "B", "2025-02-01"),
            doc("c.md", "C", "2025-03-01"),
        ];
        let q = Query::default();
        let results = q.evaluate(&docs);
        let titles: Vec<&str> = results.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, vec!["C", "B", "A"]);
    }

    #[test]
    fn evaluate_order_by_title_asc() {
        let docs = vec![
            doc("a.md", "Charlie", "2025-01-01"),
            doc("b.md", "Alpha", "2025-01-02"),
            doc("c.md", "Bravo", "2025-01-03"),
        ];
        let q = Query::from_yaml_mapping(&yaml_mapping("order_by: title\nsort: asc\n")).unwrap();
        let results = q.evaluate(&docs);
        let titles: Vec<&str> = results.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, vec!["Alpha", "Bravo", "Charlie"]);
    }

    #[test]
    fn evaluate_excludes_omitted_docs() {
        let docs = vec![
            doc("a.md", "A", "2025-01-01"),
            doc("b.md", "B", "2025-02-01"),
            doc("c.md", "C", "2025-03-01"),
        ];
        let q = Query::from_yaml_mapping(&yaml_mapping("omit:\n  - b.md\n")).unwrap();
        let results = q.evaluate(&docs);
        let titles: Vec<&str> = results.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, vec!["C", "A"]);
    }

    #[test]
    fn evaluate_omit_nonexistent_path_keeps_all() {
        let docs = vec![
            doc("a.md", "A", "2025-01-01"),
            doc("b.md", "B", "2025-02-01"),
        ];
        let q = Query::from_yaml_mapping(&yaml_mapping("omit:\n  - nope.md\n")).unwrap();
        let results = q.evaluate(&docs);
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn evaluate_returns_whole_matching_set() {
        // No count cap at the query layer — the full match is returned (capping
        // happens at render time).
        let docs = vec![
            doc("a.md", "A", "2025-01-01"),
            doc("b.md", "B", "2025-02-01"),
            doc("c.md", "C", "2025-03-01"),
        ];
        let q = Query::default();
        let results = q.evaluate(&docs);
        assert_eq!(results.len(), 3);
    }
}
