//! `docs | filter_in_dir(dir="foo/bar", omit=[...])` — keep only the docs whose
//! `id` is an *immediate* child of `dir`. Registered on both envs: it reads
//! `id` off each piped doc value and never touches the index, so it is pure
//! data shaping like `dirtree`.
//!
//! `dir` is a literal directory; it is **not** auto-derived from a file path.
//! Wrap a page's path with the `dir()` function to get its directory:
//!
//! ```html
//! {% set siblings = collection(name="all")
//!      | filter_in_dir(dir=dir(path=page.id), omit=[page.id]) %}
//! ```
//!
//! Matching is against `id` (the source path, the same field `dir()`
//! operates on). Results are sorted by `id` ascending, like the order
//! `dirtree`/`entries` produce, rather than preserving the piped order.

use super::dir::parent_dir;
use crate::id::{Id, split_scheme};
use std::collections::HashSet;
use tera::{Error, Kwargs, State, Tera, TeraResult, Value};

pub fn register(env: &mut Tera) {
    env.register_filter(
        "filter_in_dir",
        |docs: &[Value], kwargs: Kwargs, _: &State| -> TeraResult<Value> {
            let dir = kwargs.must_get::<&str>("dir")?;
            let omit = super::parse_ids(kwargs.get::<Vec<String>>("omit")?.unwrap_or_default())?;
            filter_in_dir(docs, dir, &omit.iter().collect())
        },
    );
}

/// Keep docs whose `id` parent equals `dir` and that are not in `omit`,
/// returned sorted by `id` ascending. Kept free of Tera plumbing so it can
/// be unit-tested directly.
fn filter_in_dir(docs: &[Value], dir: &str, omit: &HashSet<&Id>) -> TeraResult<Value> {
    // `dir` may carry a scheme (`dir(path=page.id)` yields `content:notes`).
    let (scheme, dir) = split_scheme(dir).map_err(|e| Error::message(e.to_string()))?;
    let mut kept: Vec<(Id, &Value)> = Vec::new();
    for doc in docs {
        let id = super::value_id(doc, "filter_in_dir")?;
        let path = id.path().to_string_lossy().replace('\\', "/");
        if id.scheme == scheme && parent_dir(&path) == dir && !omit.contains(&id) {
            kept.push((id, doc));
        }
    }
    kept.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(Value::from(
        kept.into_iter().map(|(_, d)| d.clone()).collect::<Vec<_>>(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// A doc value with just the fields `filter_in_dir` reads/echoes.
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
    fn keeps_only_immediate_children_sorted() {
        let docs = [
            doc("foo/bar/b.md", "B"),
            doc("foo/bar/a.md", "A"),
            doc("foo/bar/sub/deep.md", "Deep"), // nested — excluded
            doc("foo/other.md", "Other"),       // different dir — excluded
        ];
        let out = filter_in_dir(&docs, "foo/bar", &empty_omit()).unwrap();
        // Sorted by id ascending, immediate children only.
        assert_eq!(ids(&out), vec!["foo/bar/a.md", "foo/bar/b.md"]);
    }

    #[test]
    fn empty_dir_selects_top_level() {
        let docs = [
            doc("index.md", "Home"),
            doc("about.md", "About"),
            doc("posts/a.md", "A"), // has a parent dir — excluded
        ];
        let out = filter_in_dir(&docs, "", &empty_omit()).unwrap();
        assert_eq!(ids(&out), vec!["about.md", "index.md"]);
    }

    #[test]
    fn omit_drops_listed_ids() {
        let docs = [doc("foo/a.md", "A"), doc("foo/b.md", "B")];
        let id = Id::content("foo/a.md");
        let omit: HashSet<&Id> = [&id].into_iter().collect();
        let out = filter_in_dir(&docs, "foo", &omit).unwrap();
        assert_eq!(ids(&out), vec!["foo/b.md"]);
    }

    #[test]
    fn missing_id_is_an_error() {
        let no_id = Value::from_serializable(&BTreeMap::from([("title", "No id")]));
        assert!(filter_in_dir(&[no_id], "", &empty_omit()).is_err());
    }

    #[test]
    fn non_array_input_is_an_error() {
        let mut env = Tera::default();
        register(&mut env);
        let mut ctx = tera::Context::new();
        ctx.insert("x", "not an array");
        assert!(
            env.render_str("{{ x | filter_in_dir(dir=\"foo\") }}", &ctx, false)
                .is_err()
        );
    }

    #[test]
    fn missing_dir_argument_is_an_error() {
        let mut env = Tera::default();
        register(&mut env);
        let mut ctx = tera::Context::new();
        ctx.insert("docs", &Vec::<u8>::new());
        assert!(
            env.render_str("{{ docs | filter_in_dir }}", &ctx, false)
                .is_err()
        );
    }
}
