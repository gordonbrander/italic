//! Tera adapter for single-doc lookup. `doc(id="posts/hello.md")` returns
//! the full doc with that `id` from the frozen [`DocIndex`] shared across
//! the template phase. An unknown `id` returns none (no error), so a
//! template can guard with `{% if doc(id=...) %}` rather than failing the
//! build — mirroring `collection`'s lenient handling of an unknown name.

use crate::doc_index::DocIndex;
use std::sync::Arc;
use tera::{Kwargs, State, Tera, TeraResult, Value};

pub fn register(env: &mut Tera, index: Arc<DocIndex>) {
    env.register_function(
        "doc",
        move |kwargs: Kwargs, _: &State| -> TeraResult<Value> {
            // A missing or non-string `id` is an author error (unlike an
            // unknown-but-well-formed path, which yields none).
            let id = kwargs.must_get::<&str>("id")?;
            match index.doc(&super::parse_id(id)?) {
                Some(doc) => Value::try_from_serializable(doc),
                None => Ok(Value::none()),
            }
        },
    );
}
