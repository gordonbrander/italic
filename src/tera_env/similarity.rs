//! Tera adapters for the [`SimilarityIndex`](crate::similarity::SimilarityIndex):
//! `keywords`, `similarity` and `lsa_embedding`, each piped a doc `id`. They
//! mix signals by the site's `related.weights`, so they agree with `related`.
//! Template-env only, like `related`.

use crate::doc_index::DocIndex;
use std::sync::Arc;
use tera::{Kwargs, State, Tera, TeraResult, Value};

const DEFAULT_KEYWORDS: usize = 10;
const DEFAULT_DIMS: usize = 16;

/// Register on `env`:
/// - `page.id | keywords(limit=10)` → the doc's most distinctive words.
/// - `page.id | similarity(to=other.id)` → cosine similarity, 0–1.
/// - `page.id | lsa_embedding(dims=16)` → the doc's LSA vector (numbers
///   rounded to 4 decimals, so output doesn't churn between builds).
///
/// An unknown id yields `[]`, `0.0` and `[]` respectively.
pub fn register(env: &mut Tera, index: Arc<DocIndex>, weights: Vec<(String, f64)>) {
    let weights = Arc::new(weights);

    let idx = index.clone();
    env.register_filter(
        "keywords",
        move |id: &str, kwargs: Kwargs, _: &State| -> TeraResult<Value> {
            let id = super::parse_id(id)?;
            let limit = kwargs.get::<usize>("limit")?.unwrap_or(DEFAULT_KEYWORDS);
            Value::try_from_serializable(&idx.similarity().keywords(&id, limit))
        },
    );

    let (idx, w) = (index.clone(), weights.clone());
    env.register_filter(
        "similarity",
        move |id: &str, kwargs: Kwargs, _: &State| -> TeraResult<Value> {
            let a = super::parse_id(id)?;
            let to = kwargs
                .get::<String>("to")?
                .ok_or_else(|| tera::Error::message("similarity: missing `to` (a doc id)"))?;
            let b = super::parse_id(&to)?;
            Ok(Value::from(idx.similarity().similarity(&a, &b, &w)))
        },
    );

    let (idx, w) = (index, weights);
    env.register_filter(
        "lsa_embedding",
        move |id: &str, kwargs: Kwargs, _: &State| -> TeraResult<Value> {
            let id = super::parse_id(id)?;
            let dims = kwargs.get::<usize>("dims")?.unwrap_or(DEFAULT_DIMS);
            let vector: Vec<f64> = idx
                .similarity()
                .lsa_embedding(&id, dims, &w)
                .unwrap_or_default()
                .into_iter()
                .map(|x| (x * 1e4).round() / 1e4)
                .collect();
            Value::try_from_serializable(&vector)
        },
    );
}
