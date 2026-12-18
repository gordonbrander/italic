//! `{{ page.id | alternates }}` — the docs whose `canonical` is the piped id:
//! other renderings of the same doc, such as a `kind: doc` archive's JSON
//! twin. Sorted by id. Template-env only (it reads the doc index).
//!
//! ```html
//! {% for alt in page.id | alternates %}
//!   <link rel="alternate" href="{{ alt.id | link }}">
//! {% endfor %}
//! ```

use crate::doc_index::DocIndex;
use std::sync::Arc;
use tera::{Kwargs, State, Tera, TeraResult, Value};

pub fn register(env: &mut Tera, index: Arc<DocIndex>) {
    env.register_filter(
        "alternates",
        move |id: &str, _: Kwargs, _: &State| -> TeraResult<Value> {
            let id = super::parse_id(id)?;
            Value::try_from_serializable(&index.alternates(&id))
        },
    );
}
