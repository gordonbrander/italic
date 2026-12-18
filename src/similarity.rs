//! Doc similarity vectors: the model behind `related`, `similarity`, `keywords`
//! and `lsa_embedding`.
//!
//! Every authored doc gets one sparse vector per **block** — its words
//! ([`TEXT`]), each taxonomy's terms, and the link graph ([`LINKS`]) — each
//! L2-normalized on its own. A query mixes blocks by the `related.weights`:
//! `similarity(a, b) = Σ (w / Σw) · cosine_block(a, b)`, so a weight is the
//! share of the score that signal carries. Blocks stay separate (weights apply
//! at query time) so per-call weights need no rebuild.
//!
//! - **Text**: title (×3) + front-matter summary (×2) + body text, split into
//!   words, lowercased, words under 3 letters and numbers dropped, Snowball
//!   stemmed in the doc's language (`lang:` front matter, else `site.lang`;
//!   unknown languages are left unstemmed). No stopword list: inverse document
//!   frequency already gives words found in nearly every doc almost no weight.
//!   Weight `(1 + ln tf) · idf`.
//! - **Taxonomies**: term slugs, weight `idf`. A tag and the same word in the
//!   text are different features.
//! - **Links**: the doc's own id plus its outbound targets, weight `idf`. Two
//!   docs share a feature on a forward link, a backlink, or a shared target.
//!
//! [`lsa_embedding`](SimilarityIndex::lsa_embedding) projects the blended
//! vectors onto their top singular vectors (latent semantic analysis).

use crate::doc::Doc;
use crate::html::strip_tags;
use crate::id::{Id, Scheme};
use crate::related::{LINKS, TEXT, idf};
use rand::{RngExt, SeedableRng, rngs::StdRng};
use rust_stemmers::{Algorithm, Stemmer};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use unicode_segmentation::UnicodeSegmentation;

const TITLE_BOOST: usize = 3;
const SUMMARY_BOOST: usize = 2;
/// Most LSA dimensions served; caps the dense `features × dims` work matrix.
const MAX_DIMS: usize = 128;

/// Sparse vector: `(feature, weight)` sorted by feature.
type Sparse = Vec<(u32, f64)>;

#[derive(Clone, Default)]
struct Block {
    /// Per doc (by position), L2-normalized; empty when the doc has no features.
    vectors: Vec<Sparse>,
    /// Per feature: `(doc, weight)`, for candidate scoring.
    postings: Vec<Vec<(u32, f64)>>,
}

impl Block {
    /// Build from per-doc raw features (`name -> tf`): weight
    /// `(1 + ln tf) · idf(df, n)`, normalize, invert. Returns the block and
    /// its sorted feature names (feature id = index).
    fn build(docs: Vec<BTreeMap<String, usize>>) -> (Block, Vec<String>) {
        let n = docs.len();
        let names: Vec<String> = docs
            .iter()
            .flat_map(|d| d.keys().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let ids: HashMap<&str, u32> = names
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_str(), i as u32))
            .collect();
        let mut df = vec![0usize; names.len()];
        for d in &docs {
            for k in d.keys() {
                df[ids[k.as_str()] as usize] += 1;
            }
        }
        let mut postings = vec![Vec::new(); names.len()];
        let vectors = docs
            .iter()
            .enumerate()
            .map(|(doc, d)| {
                let mut v: Sparse = d
                    .iter()
                    .map(|(k, &tf)| {
                        let f = ids[k.as_str()];
                        (f, (1.0 + (tf as f64).ln()) * idf(df[f as usize], n))
                    })
                    .collect();
                normalize(&mut v);
                for &(f, w) in &v {
                    postings[f as usize].push((doc as u32, w));
                }
                v
            })
            .collect();
        (Block { vectors, postings }, names)
    }
}

fn normalize(v: &mut Sparse) {
    let norm = v.iter().map(|(_, w)| w * w).sum::<f64>().sqrt();
    if norm > 0.0 {
        v.iter_mut().for_each(|(_, w)| *w /= norm);
    }
}

fn dot(a: &Sparse, b: &Sparse) -> f64 {
    let (mut i, mut j, mut sum) = (0, 0, 0.0);
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                sum += a[i].1 * b[j].1;
                i += 1;
                j += 1;
            }
        }
    }
    sum
}

/// The Snowball stemmer for a language code (`fr`, `en-US`), or `None` when
/// Snowball has none (those docs are left unstemmed).
fn stemmer(lang: &str) -> Option<Stemmer> {
    let code = lang.split(['-', '_']).next()?.to_ascii_lowercase();
    let algorithm = match code.as_str() {
        "ar" => Algorithm::Arabic,
        "da" => Algorithm::Danish,
        "nl" => Algorithm::Dutch,
        "en" => Algorithm::English,
        "fi" => Algorithm::Finnish,
        "fr" => Algorithm::French,
        "de" => Algorithm::German,
        "el" => Algorithm::Greek,
        "hu" => Algorithm::Hungarian,
        "it" => Algorithm::Italian,
        "no" | "nb" | "nn" => Algorithm::Norwegian,
        "pt" => Algorithm::Portuguese,
        "ro" => Algorithm::Romanian,
        "ru" => Algorithm::Russian,
        "es" => Algorithm::Spanish,
        "sv" => Algorithm::Swedish,
        "ta" => Algorithm::Tamil,
        "tr" => Algorithm::Turkish,
        _ => return None,
    };
    Some(Stemmer::create(algorithm))
}

/// Words of `text` worth indexing: lowercased, at least 3 letters, not numbers.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.unicode_words()
        // Curly apostrophes -> straight, so stemmers see "ashby's", not "ashby’s".
        .map(|w| w.to_lowercase().replace('\u{2019}', "'"))
        .filter(|w| w.chars().count() >= 3 && !w.chars().all(|c| c.is_numeric()))
}

/// Plain text of rendered HTML, with the entities comrak emits decoded.
fn plain_text(html: &str) -> String {
    strip_tags(html)
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

/// Stemmed term counts for a doc, tallying each stem's surface forms.
fn text_terms(
    doc: &Doc,
    site_lang: &str,
    surfaces: &mut HashMap<String, HashMap<String, usize>>,
) -> BTreeMap<String, usize> {
    let lang = doc
        .data
        .get("lang")
        .and_then(|v| v.as_str())
        .unwrap_or(site_lang);
    let stemmer = stemmer(lang);
    let body = plain_text(&doc.content);
    let parts = [
        (doc.title.as_str(), TITLE_BOOST),
        (doc.summary.as_str(), SUMMARY_BOOST),
        (body.as_str(), 1),
    ];
    let mut terms = BTreeMap::new();
    for (text, boost) in parts {
        for word in words(text) {
            let stem = match &stemmer {
                Some(s) => s.stem(&word).into_owned(),
                None => word.clone(),
            };
            *surfaces
                .entry(stem.clone())
                .or_default()
                .entry(word)
                .or_default() += boost;
            *terms.entry(stem).or_default() += boost;
        }
    }
    terms
}

/// LSA results cached per `(dims, weights)`.
type LsaCache = Mutex<HashMap<(usize, String), Arc<Vec<Vec<f64>>>>>;

/// Per-doc similarity vectors over the authored (`content:`) docs.
#[derive(Clone, Default)]
pub struct SimilarityIndex {
    /// Sorted, so every float sum runs in the same order on every build.
    ids: Vec<Id>,
    pos: HashMap<Id, u32>,
    /// `TEXT`, `LINKS`, and each taxonomy, by namespace name.
    blocks: BTreeMap<String, Block>,
    /// Text block feature -> the word to show for it (its most common surface form).
    words: Vec<String>,
    lsa: Arc<LsaCache>,
}

impl SimilarityIndex {
    /// Build from every `content:` doc. `taxonomies` names the term buckets to
    /// index; `lang` is the site's default language for stemming.
    pub fn build<'a>(
        docs: impl Iterator<Item = &'a Doc>,
        taxonomies: &[String],
        lang: &str,
    ) -> SimilarityIndex {
        let mut docs: Vec<&Doc> = docs.filter(|d| d.id.scheme == Scheme::Content).collect();
        docs.sort_by(|a, b| a.id.cmp(&b.id));
        let ids: Vec<Id> = docs.iter().map(|d| d.id.clone()).collect();
        let pos = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.clone(), i as u32))
            .collect();
        let mut blocks = BTreeMap::new();

        let mut surfaces = HashMap::new();
        let text: Vec<_> = docs
            .iter()
            .map(|d| text_terms(d, lang, &mut surfaces))
            .collect();
        let (block, stems) = Block::build(text);
        blocks.insert(TEXT.to_string(), block);
        let words = stems
            .iter()
            .map(|stem| {
                // Most frequent surface form; ties -> alphabetical.
                let forms: BTreeMap<_, _> = surfaces[stem].iter().collect();
                let mut best = (stem, 0);
                for (form, &count) in forms {
                    if count > best.1 {
                        best = (form, count);
                    }
                }
                best.0.clone()
            })
            .collect();

        for taxonomy in taxonomies {
            let terms = docs
                .iter()
                .map(|d| {
                    d.terms
                        .get(taxonomy)
                        .map(|t| t.keys().map(|slug| (slug.clone(), 1)).collect())
                        .unwrap_or_default()
                })
                .collect();
            blocks.insert(taxonomy.clone(), Block::build(terms).0);
        }

        let links = docs
            .iter()
            .map(|d| {
                std::iter::once(&d.id)
                    .chain(&d.links)
                    .map(|id| (id.to_string(), 1))
                    .collect()
            })
            .collect();
        blocks.insert(LINKS.to_string(), Block::build(links).0);

        SimilarityIndex {
            ids,
            pos,
            blocks,
            words,
            lsa: Arc::default(),
        }
    }

    /// `(block, w / Σw)` for the weights naming a block; non-positive and
    /// unknown names drop out.
    fn shares<'a>(&'a self, weights: &[(String, f64)]) -> Vec<(&'a Block, f64)> {
        let known: Vec<(&Block, f64)> = weights
            .iter()
            .filter(|(_, w)| *w > 0.0)
            .filter_map(|(name, w)| self.blocks.get(name).map(|b| (b, *w)))
            .collect();
        let total: f64 = known.iter().map(|(_, w)| w).sum();
        known.into_iter().map(|(b, w)| (b, w / total)).collect()
    }

    /// Cosine similarity (0–1) of two docs' blended vectors. 0 if either is
    /// unknown.
    pub fn similarity(&self, a: &Id, b: &Id, weights: &[(String, f64)]) -> f64 {
        let (Some(&a), Some(&b)) = (self.pos.get(a), self.pos.get(b)) else {
            return 0.0;
        };
        self.shares(weights)
            .iter()
            .map(|(block, s)| s * dot(&block.vectors[a as usize], &block.vectors[b as usize]))
            .sum()
    }

    /// Similarity of `id` to every doc sharing a feature with it (itself
    /// included), via the postings.
    // ponytail: common words make this ~O(n) per call, O(n²) per site;
    // precompute each doc's top matches if it shows in a profile.
    pub fn scores(&self, id: &Id, weights: &[(String, f64)]) -> Vec<(&Id, f64)> {
        let Some(&p) = self.pos.get(id) else {
            return Vec::new();
        };
        let mut acc = vec![0.0; self.ids.len()];
        for (block, share) in self.shares(weights) {
            for &(f, x) in &block.vectors[p as usize] {
                for &(d, y) in &block.postings[f as usize] {
                    acc[d as usize] += share * x * y;
                }
            }
        }
        acc.into_iter()
            .enumerate()
            .filter(|(_, s)| *s > 0.0)
            .map(|(d, s)| (&self.ids[d], s))
            .collect()
    }

    /// The doc's most distinctive words (text block, by TF-IDF weight; ties
    /// alphabetical). Empty for an unknown doc.
    pub fn keywords(&self, id: &Id, limit: usize) -> Vec<&str> {
        let (Some(&p), Some(text)) = (self.pos.get(id), self.blocks.get(TEXT)) else {
            return Vec::new();
        };
        let mut terms: Vec<(&str, f64)> = text.vectors[p as usize]
            .iter()
            .map(|&(f, w)| (self.words[f as usize].as_str(), w))
            .collect();
        terms.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        terms.into_iter().take(limit).map(|(w, _)| w).collect()
    }

    /// The doc's latent semantic analysis (LSA) vector: its blended vector
    /// projected onto the top `dims` singular vectors of the doc × feature
    /// matrix, centered and L2-normalized. `dims` is clamped to
    /// `1..=min(docs, 128)`. Computed once per `(dims, weights)` and cached.
    /// `None` for an unknown doc.
    pub fn lsa_embedding(
        &self,
        id: &Id,
        dims: usize,
        weights: &[(String, f64)],
    ) -> Option<Vec<f64>> {
        let &p = self.pos.get(id)?;
        let dims = dims.clamp(1, self.ids.len().min(MAX_DIMS));
        let key = (dims, format!("{weights:?}"));
        let all = {
            let mut cache = self.lsa.lock().unwrap();
            cache
                .entry(key)
                .or_insert_with(|| Arc::new(self.compute_lsa(dims, weights)))
                .clone()
        };
        Some(all[p as usize].clone())
    }

    /// The blended doc × feature matrix as sparse rows: each block's features
    /// offset into one column space and scaled by `sqrt(share)`, so row dot
    /// products equal [`similarity`](Self::similarity).
    fn blended_rows(&self, weights: &[(String, f64)]) -> (Vec<Sparse>, usize) {
        let mut rows = vec![Vec::new(); self.ids.len()];
        let mut offset = 0u32;
        for (block, share) in self.shares(weights) {
            let scale = share.sqrt();
            for (row, v) in rows.iter_mut().zip(&block.vectors) {
                row.extend(v.iter().map(|&(f, w)| (offset + f, w * scale)));
            }
            offset += block.postings.len() as u32;
        }
        (rows, offset as usize)
    }

    fn compute_lsa(&self, dims: usize, weights: &[(String, f64)]) -> Vec<Vec<f64>> {
        let (rows, cols) = self.blended_rows(weights);
        let n = rows.len();
        let mut coords = top_left_singular(&rows, cols, dims);
        // Center (drop the "average doc" direction), then unit length.
        for j in 0..dims {
            let mean = coords.iter().map(|c| c[j]).sum::<f64>() / n as f64;
            coords.iter_mut().for_each(|c| c[j] -= mean);
        }
        for c in &mut coords {
            let norm = c.iter().map(|x| x * x).sum::<f64>().sqrt();
            if norm > 0.0 {
                c.iter_mut().for_each(|x| *x /= norm);
            }
        }
        coords
    }
}

/// `U_k · Σ_k` (one row per doc) for the sparse `n × cols` matrix `X`, by
/// subspace iteration on `X Xᵀ` (never formed) plus Rayleigh–Ritz. Seeded, so
/// the result is deterministic; each component's sign is fixed so its
/// largest-magnitude entry is positive.
fn top_left_singular(rows: &[Sparse], cols: usize, k: usize) -> Vec<Vec<f64>> {
    let n = rows.len();
    let p = (k + 8).min(n);
    let mut rng = StdRng::seed_from_u64(0);
    let mut q: Vec<Vec<f64>> = (0..p)
        .map(|_| (0..n).map(|_| rng.random_range(-1.0..1.0)).collect())
        .collect();
    orthonormalize(&mut q);
    // Z = Xᵀ Q (cols × p, stored per column of Q).
    let xt_q = |q: &[Vec<f64>]| -> Vec<Vec<f64>> {
        q.iter()
            .map(|col| {
                let mut z = vec![0.0; cols];
                for (row, &qi) in rows.iter().zip(col) {
                    for &(f, w) in row {
                        z[f as usize] += w * qi;
                    }
                }
                z
            })
            .collect()
    };
    for _ in 0..8 {
        let z = xt_q(&q);
        q = z
            .iter()
            .map(|zc| {
                rows.iter()
                    .map(|row| row.iter().map(|&(f, w)| w * zc[f as usize]).sum())
                    .collect()
            })
            .collect();
        orthonormalize(&mut q);
    }
    // Rayleigh–Ritz: B = Qᵀ X Xᵀ Q = Zᵀ Z (p × p); its eigenpairs give the
    // top singular values (λ = σ²) and, via Q, the left singular vectors.
    let z = xt_q(&q);
    let b: Vec<Vec<f64>> = (0..p)
        .map(|i| {
            (0..p)
                .map(|j| z[i].iter().zip(&z[j]).map(|(a, b)| a * b).sum())
                .collect()
        })
        .collect();
    let (values, vectors) = jacobi_eigen(b);
    let mut order: Vec<usize> = (0..p).collect();
    order.sort_by(|&a, &b| values[b].total_cmp(&values[a]));
    let mut coords = vec![vec![0.0; k]; n];
    for (j, &e) in order.iter().take(k).enumerate() {
        let sigma = values[e].max(0.0).sqrt();
        let u: Vec<f64> = (0..n)
            .map(|i| (0..p).map(|c| q[c][i] * vectors[c][e]).sum())
            .collect();
        let sign = match u.iter().max_by(|a, b| a.abs().total_cmp(&b.abs())) {
            Some(&big) if big < 0.0 => -1.0,
            _ => 1.0,
        };
        for i in 0..n {
            coords[i][j] = sign * u[i] * sigma;
        }
    }
    coords
}

/// Modified Gram–Schmidt (twice, for stability) over the columns; a column
/// that collapses to ~0 is zeroed (rank-deficient input).
fn orthonormalize(cols: &mut [Vec<f64>]) {
    for _ in 0..2 {
        for i in 0..cols.len() {
            for j in 0..i {
                let d: f64 = cols[i].iter().zip(&cols[j]).map(|(a, b)| a * b).sum();
                let (head, tail) = cols.split_at_mut(i);
                tail[0]
                    .iter_mut()
                    .zip(&head[j])
                    .for_each(|(a, b)| *a -= d * b);
            }
            let norm = cols[i].iter().map(|x| x * x).sum::<f64>().sqrt();
            if norm > 1e-12 {
                cols[i].iter_mut().for_each(|x| *x /= norm);
            } else {
                cols[i].iter_mut().for_each(|x| *x = 0.0);
            }
        }
    }
}

/// Eigenvalues and eigenvectors (`vectors[row][k]` is component `row` of
/// eigenvector `k`) of a small symmetric matrix, by cyclic Jacobi rotations.
fn jacobi_eigen(mut a: Vec<Vec<f64>>) -> (Vec<f64>, Vec<Vec<f64>>) {
    let n = a.len();
    let mut v: Vec<Vec<f64>> = (0..n)
        .map(|i| (0..n).map(|j| if i == j { 1.0 } else { 0.0 }).collect())
        .collect();
    for _ in 0..100 {
        let off: f64 = (0..n)
            .flat_map(|i| (0..n).filter(move |&j| j != i).map(move |j| (i, j)))
            .map(|(i, j)| a[i][j] * a[i][j])
            .sum();
        if off < 1e-22 {
            break;
        }
        for p in 0..n {
            for q in p + 1..n {
                if a[p][q].abs() < 1e-300 {
                    continue;
                }
                let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let t = if theta == 0.0 { 1.0 } else { t };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for row in a.iter_mut() {
                    let (akp, akq) = (row[p], row[q]);
                    row[p] = c * akp - s * akq;
                    row[q] = s * akp + c * akq;
                }
                for k in 0..n {
                    let (apk, aqk) = (a[p][k], a[q][k]);
                    a[p][k] = c * apk - s * aqk;
                    a[q][k] = s * apk + c * aqk;
                }
                for row in v.iter_mut() {
                    let (vkp, vkq) = (row[p], row[q]);
                    row[p] = c * vkp - s * vkq;
                    row[q] = s * vkp + c * vkq;
                }
            }
        }
    }
    ((0..n).map(|i| a[i][i]).collect(), v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_yaml_ng::{Mapping, Value};

    fn doc(id: &str, title: &str, body: &str) -> Doc {
        Doc {
            id: Id::content(id),
            title: title.into(),
            content: format!("<p>{body}</p>"),
            ..Default::default()
        }
    }

    fn with_tags(mut d: Doc, tags: &[&str]) -> Doc {
        let bucket = d.terms.entry("tags".into()).or_default();
        for t in tags {
            bucket.insert(t.to_string(), t.to_string());
        }
        d
    }

    fn with_lang(mut d: Doc, lang: &str) -> Doc {
        let mut data = Mapping::new();
        data.insert(Value::from("lang"), Value::from(lang));
        d.data = data;
        d
    }

    fn build(docs: &[Doc]) -> SimilarityIndex {
        SimilarityIndex::build(docs.iter(), &["tags".to_string()], "en")
    }

    fn w(pairs: &[(&str, f64)]) -> Vec<(String, f64)> {
        pairs.iter().map(|(n, w)| (n.to_string(), *w)).collect()
    }

    fn id(s: &str) -> Id {
        Id::content(s)
    }

    #[test]
    fn words_drop_short_and_numeric_and_lowercase() {
        let got: Vec<String> = words("An Ox ate 2025 apples, Über-fast").collect();
        assert_eq!(got, vec!["ate", "apples", "über", "fast"]);
    }

    #[test]
    fn curly_possessives_stem_like_straight_ones() {
        let idx = build(&[
            doc("a.md", "", "Ashby\u{2019}s law"),
            doc("b.md", "", "Ashby's law"),
        ]);
        assert!((idx.similarity(&id("a.md"), &id("b.md"), &w(&[(TEXT, 1.0)])) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn plain_text_decodes_entities() {
        assert_eq!(plain_text("<p>R&amp;D &lt;3</p>"), "R&D <3");
    }

    #[test]
    fn stemming_merges_inflections_and_keywords_show_words() {
        let idx = build(&[
            doc("a.md", "", "systems systems system"),
            doc("b.md", "", "garden"),
        ]);
        assert_eq!(idx.keywords(&id("a.md"), 5), vec!["systems"]);
    }

    #[test]
    fn per_doc_lang_picks_the_stemmer() {
        // French stems "nationales"/"national" together; English doesn't.
        let fr = build(&[
            with_lang(doc("a.md", "", "nationales"), "fr"),
            with_lang(doc("b.md", "", "national"), "fr-FR"),
        ]);
        assert!(fr.similarity(&id("a.md"), &id("b.md"), &w(&[(TEXT, 1.0)])) > 0.99);
        let en = build(&[doc("a.md", "", "nationales"), doc("b.md", "", "national")]);
        assert_eq!(
            en.similarity(&id("a.md"), &id("b.md"), &w(&[(TEXT, 1.0)])),
            0.0
        );
    }

    #[test]
    fn unknown_lang_is_unstemmed() {
        let idx = build(&[
            with_lang(doc("a.md", "", "systems"), "ja"),
            with_lang(doc("b.md", "", "system"), "ja"),
        ]);
        assert_eq!(
            idx.similarity(&id("a.md"), &id("b.md"), &w(&[(TEXT, 1.0)])),
            0.0
        );
    }

    #[test]
    fn keywords_rank_distinctive_repeated_words_first() {
        let idx = build(&[
            doc("a.md", "", "common common scenius scenius scenius"),
            doc("b.md", "", "common"),
            doc("c.md", "", "common"),
        ]);
        assert_eq!(idx.keywords(&id("a.md"), 1), vec!["scenius"]);
        assert!(idx.keywords(&id("missing.md"), 5).is_empty());
    }

    #[test]
    fn title_is_boosted() {
        let idx = build(&[
            doc("a.md", "Gardens", "machines"),
            doc("b.md", "", "gardens"),
            doc("c.md", "", "machines"),
        ]);
        assert_eq!(idx.keywords(&id("a.md"), 1), vec!["gardens"]);
    }

    #[test]
    fn similarity_is_symmetric_self_one_disjoint_zero() {
        let idx = build(&[
            doc("a.md", "", "pace layers civilization"),
            doc("b.md", "", "pace layers fashion"),
            doc("c.md", "", "gardening tomatoes"),
        ]);
        let t = w(&[(TEXT, 1.0)]);
        let ab = idx.similarity(&id("a.md"), &id("b.md"), &t);
        assert!(ab > 0.0 && (ab - idx.similarity(&id("b.md"), &id("a.md"), &t)).abs() < 1e-12);
        assert!((idx.similarity(&id("a.md"), &id("a.md"), &t) - 1.0).abs() < 1e-9);
        assert_eq!(idx.similarity(&id("a.md"), &id("c.md"), &t), 0.0);
    }

    #[test]
    fn scores_only_touch_docs_sharing_a_feature() {
        let idx = build(&[
            doc("a.md", "", "pace layers"),
            doc("b.md", "", "pace"),
            doc("c.md", "", "tomatoes"),
        ]);
        let got: Vec<&Id> = idx
            .scores(&id("a.md"), &w(&[(TEXT, 1.0)]))
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        assert_eq!(got, vec![&id("a.md"), &id("b.md")]);
    }

    #[test]
    fn tags_and_words_are_separate_features() {
        let idx = build(&[
            with_tags(doc("a.md", "", "tomatoes"), &["systems"]),
            doc("b.md", "", "systems"),
        ]);
        let both = w(&[(TEXT, 1.0), ("tags", 1.0)]);
        assert_eq!(idx.similarity(&id("a.md"), &id("b.md"), &both), 0.0);
    }

    #[test]
    fn weights_mix_blocks_as_shares() {
        // A and B share only a tag; text-only scores 0, tags-only 1, half/half 0.5.
        let idx = build(&[
            with_tags(doc("a.md", "", "tomatoes"), &["garden"]),
            with_tags(doc("b.md", "", "machines"), &["garden"]),
        ]);
        let s = |pairs: &[(&str, f64)]| idx.similarity(&id("a.md"), &id("b.md"), &w(pairs));
        assert_eq!(s(&[(TEXT, 1.0)]), 0.0);
        assert!((s(&[("tags", 1.0)]) - 1.0).abs() < 1e-9);
        assert!((s(&[("tags", 1.0), (TEXT, 1.0)]) - 0.5).abs() < 1e-9);
        // Unknown namespaces and zero weights drop out of the shares.
        assert!((s(&[("tags", 1.0), ("nope", 5.0), (TEXT, 0.0)]) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn untagged_doc_still_relates_by_text() {
        let idx = build(&[
            with_tags(doc("a.md", "", "pace layers"), &["systems"]),
            doc("b.md", "", "pace layers"),
        ]);
        assert!(idx.similarity(&id("a.md"), &id("b.md"), &w(&[(TEXT, 1.0), ("tags", 1.0)])) > 0.0);
    }

    #[test]
    fn links_relate_forward_back_and_shared_targets() {
        let link = |d: Doc, to: &[&str]| Doc {
            links: to.iter().map(|t| id(t)).collect(),
            ..d
        };
        let idx = build(&[
            link(doc("a.md", "", ""), &["b.md"]),
            doc("b.md", "", ""),
            link(doc("c.md", "", ""), &["b.md"]),
            doc("d.md", "", ""),
        ]);
        let l = w(&[(LINKS, 1.0)]);
        assert!(idx.similarity(&id("a.md"), &id("b.md"), &l) > 0.0); // forward / back
        assert!(idx.similarity(&id("a.md"), &id("c.md"), &l) > 0.0); // shared target
        assert_eq!(idx.similarity(&id("a.md"), &id("d.md"), &l), 0.0);
    }

    fn topics() -> Vec<Doc> {
        let gardening = "soil compost tomatoes seedlings watering mulch harvest";
        let computing = "compiler kernel memory threads cache bytecode runtime";
        let mut docs = Vec::new();
        for i in 0..6 {
            // Each doc takes most of its topic's words, rotated, so docs within
            // a topic overlap without being identical.
            let pick = |s: &str| {
                s.split(' ')
                    .cycle()
                    .skip(i)
                    .take(5)
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            docs.push(doc(&format!("g{i}.md"), "", &pick(gardening)));
            docs.push(doc(&format!("c{i}.md"), "", &pick(computing)));
        }
        docs
    }

    fn cos(a: &[f64], b: &[f64]) -> f64 {
        a.iter().zip(b).map(|(x, y)| x * y).sum()
    }

    #[test]
    fn lsa_separates_topics() {
        let idx = build(&topics());
        let t = w(&[(TEXT, 1.0)]);
        let e = |s: &str| idx.lsa_embedding(&id(s), 4, &t).unwrap();
        let (g0, g1, c0, c1) = (e("g0.md"), e("g1.md"), e("c0.md"), e("c1.md"));
        assert!(cos(&g0, &g1) > cos(&g0, &c0));
        assert!(cos(&c0, &c1) > cos(&c0, &g1));
        assert!((cos(&g0, &g0) - 1.0).abs() < 1e-9); // unit length
    }

    #[test]
    fn lsa_is_deterministic_and_clamps_dims() {
        let t = w(&[(TEXT, 1.0)]);
        let a = build(&topics()).lsa_embedding(&id("g0.md"), 4, &t).unwrap();
        let b = build(&topics()).lsa_embedding(&id("g0.md"), 4, &t).unwrap();
        assert_eq!(a, b);
        let idx = build(&topics());
        assert_eq!(idx.lsa_embedding(&id("g0.md"), 0, &t).unwrap().len(), 1);
        assert_eq!(idx.lsa_embedding(&id("g0.md"), 999, &t).unwrap().len(), 12);
        assert!(idx.lsa_embedding(&id("missing.md"), 4, &t).is_none());
    }

    #[test]
    fn jacobi_finds_eigenvalues() {
        let (mut values, _) = jacobi_eigen(vec![vec![2.0, 1.0], vec![1.0, 2.0]]);
        values.sort_by(f64::total_cmp);
        assert!((values[0] - 1.0).abs() < 1e-9 && (values[1] - 3.0).abs() < 1e-9);
    }
}
