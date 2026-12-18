//! `docs | filter_by_id(path="posts/**", omit=[...])` — keep only the docs
//! whose `id` matches a glob. Registered on both envs: it reads `id`
//! off each piped doc value and never touches the index, so it is pure data
//! shaping like `filter_in_dir`.
//!
//! Unlike `filter_in_dir` (a single literal directory level), this matches a
//! full glob with the same semantics as a collection `Query` (`crate::query`):
//! `literal_separator` is on, so `posts/*.md` does not cross `/` while
//! `posts/**` does. This is the render-time counterpart that lets a template
//! scope a shared taxonomy to a path, e.g.
//!
//! ```html
//! {% set posts = taxonomy(name="tags")["rust"] | filter_by_id(path="posts/**") %}
//! ```
//!
//! Matching is against `id` (the source path). Input order is **preserved**
//! — it is a pure filter, not a reorder (this is the one behavioral difference
//! from `filter_in_dir`, which sorts).

use crate::id::{Id, split_scheme};
use globset::GlobBuilder;
use std::collections::HashSet;
use tera::{Error, Kwargs, State, Tera, TeraResult, Value};

pub fn register(env: &mut Tera) {
    env.register_filter(
        "filter_by_id",
        |docs: &[Value], kwargs: Kwargs, _: &State| -> TeraResult<Value> {
            let path = kwargs.must_get::<&str>("path")?;
            let omit = super::parse_ids(kwargs.get::<Vec<String>>("omit")?.unwrap_or_default())?;
            filter_by_id(docs, path, &omit.iter().collect())
        },
    );
}

/// Keep docs whose `id` matches `glob` and that are not in `omit`,
/// preserving input order. Glob semantics match `crate::query::Query`
/// (`literal_separator` on). Kept free of Tera plumbing so it can be
/// unit-tested directly.
fn filter_by_id(docs: &[Value], glob: &str, omit: &HashSet<&Id>) -> TeraResult<Value> {
    // Same scheme rule as a query `path`: bare → content, or `archive:…`.
    let (scheme, pattern) = split_scheme(glob).map_err(|e| Error::message(e.to_string()))?;
    let matcher = GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map_err(|e| Error::message(format!("filter_by_id: invalid glob `{glob}`: {e}")))?
        .compile_matcher();

    let mut kept: Vec<Value> = Vec::new();
    for doc in docs {
        let id = super::value_id(doc, "filter_by_id")?;
        if id.scheme == scheme && matcher.is_match(id.path()) && !omit.contains(&id) {
            kept.push(doc.clone());
        }
    }
    Ok(Value::from(kept))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// A doc value with just the fields `filter_by_id` reads/echoes.
    fn doc(id: &str, title: &str) -> Value {
        let map: BTreeMap<&str, &str> = [("id", id), ("title", title)].into_iter().collect();
        Value::from_serializable(&map)
    }

    fn ids(value: &Value) -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                d.get_from_path("id")
                    .and_then(Value::as_str)
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    fn empty_omit() -> HashSet<&'static Id> {
        HashSet::new()
    }

    #[test]
    fn double_star_matches_across_directories() {
        let docs = [
            doc("posts/a.md", "A"),
            doc("posts/sub/b.md", "B"),
            doc("notes/x.md", "X"), // different top dir — excluded
        ];
        let out = filter_by_id(&docs, "posts/**", &empty_omit()).unwrap();
        assert_eq!(ids(&out), vec!["posts/a.md", "posts/sub/b.md"]);
    }

    #[test]
    fn single_star_does_not_cross_separator() {
        // `literal_separator` is on, so `*` stops at `/`.
        let docs = [doc("posts/a.md", "A"), doc("posts/sub/b.md", "B")];
        let out = filter_by_id(&docs, "posts/*.md", &empty_omit()).unwrap();
        assert_eq!(ids(&out), vec!["posts/a.md"]);
    }

    #[test]
    fn preserves_input_order() {
        // Fed out of id order; the filter must not re-sort.
        let docs = [
            doc("posts/c.md", "C"),
            doc("posts/a.md", "A"),
            doc("posts/b.md", "B"),
        ];
        let out = filter_by_id(&docs, "posts/*.md", &empty_omit()).unwrap();
        assert_eq!(ids(&out), vec!["posts/c.md", "posts/a.md", "posts/b.md"]);
    }

    #[test]
    fn omit_drops_listed_ids() {
        let docs = [doc("posts/a.md", "A"), doc("posts/b.md", "B")];
        let id = Id::content("posts/a.md");
        let omit: HashSet<&Id> = [&id].into_iter().collect();
        let out = filter_by_id(&docs, "posts/*.md", &omit).unwrap();
        assert_eq!(ids(&out), vec!["posts/b.md"]);
    }

    #[test]
    fn invalid_glob_is_an_error() {
        let docs = [doc("posts/a.md", "A")];
        assert!(filter_by_id(&docs, "posts/[", &empty_omit()).is_err());
    }

    #[test]
    fn missing_id_is_an_error() {
        let no_id = Value::from_serializable(&BTreeMap::from([("title", "No id")]));
        assert!(filter_by_id(&[no_id], "**", &empty_omit()).is_err());
    }

    #[test]
    fn non_array_input_is_an_error() {
        let mut env = Tera::default();
        register(&mut env);
        let mut ctx = tera::Context::new();
        ctx.insert("x", "not an array");
        assert!(
            env.render_str("{{ x | filter_by_id(path=\"**\") }}", &ctx, false)
                .is_err()
        );
    }

    #[test]
    fn missing_path_argument_is_an_error() {
        let mut env = Tera::default();
        register(&mut env);
        let mut ctx = tera::Context::new();
        ctx.insert("docs", &Vec::<u8>::new());
        assert!(
            env.render_str("{{ docs | filter_by_id }}", &ctx, false)
                .is_err()
        );
    }
}
