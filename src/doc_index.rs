//! The in-memory doc store threaded through every build phase. Owns all docs in
//! a `HashMap<Id, Doc>` keyed by `id`, so the dominant access pattern
//! — O(1) keyed lookup (`doc`, `doc_mut`, `output_path`) — is as cheap as it
//! gets. Iteration order is therefore unspecified: any consumer that needs a
//! meaningful order must sort explicitly, and all of them do (collections via
//! the query sort, taxonomy buckets, `list_backlinks`, `related`, the wikilink
//! resolver), each with an `id` tiebreak for a deterministic total order.
//! It is the one-stop-shop for doc iteration: phases mutate docs in parallel
//! through [`DocIndex::par_docs_mut`], read them through [`DocIndex::docs`], and
//! project the read-only [`DocMeta`] view via [`DocIndex::to_doc_metas`].
//!
//! On top of the store it caches two kinds of precomputed listings, both known
//! up front so they evaluate once and are cheap to read from templates:
//!
//! - **Collections** — a named [`Query`] result, stored as an ordered
//!   `Vec<Id>` of `id`s. Defined from the `collections:` block in
//!   `config.yaml` (see [`DocIndex::define_collection`]).
//! - **Taxonomies** — a named classification, stored as a keyed family of
//!   collections (`BTreeMap<term, Vec<Id>>`). Built-in `tags` plus any
//!   declared under `taxonomies:` in `config.yaml`; see
//!   [`DocIndex::define_taxonomies`].

use crate::backlinks::Backlinks;
use crate::doc::{Doc, DocMeta};
use crate::id::{Id, Scheme};
use crate::query::{OrderKey, Query, SortDir};
use crate::related::{LINKS, Related, idf};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
pub struct DocIndex {
    /// Keyed by `id`, for O(1) lookup. `docs()`/`par_docs()` iterate in
    /// unspecified order; consumers that need a meaningful order sort explicitly
    /// (with an `id` tiebreak), so cached listings stay deterministic.
    docs: HashMap<Id, Doc>,
    collections: HashMap<String, Vec<Id>>,
    taxonomies: HashMap<String, BTreeMap<String, Vec<Id>>>,
    /// Inverted link graph: `target id -> ids of docs that link to it`.
    /// The inverse of every doc's `links`, built once by [`define_backlinks`]
    /// after markup populates `doc.links`. Lets [`list_backlinks`] answer in O(1)
    /// instead of scanning every doc, and is the candidate source for `related`.
    backlinks: HashMap<Id, Vec<Id>>,
    /// Reverse of every doc's `canonical`: `canonical id -> ids of its
    /// alternates`. Built by [`define_canonicals`](Self::define_canonicals).
    canonicals: HashMap<Id, Vec<Id>>,
    /// Co-located media files: `content/`-relative paths of every non-content
    /// file (anything that isn't `.md`/`.html`/`.yaml`) found during [`read`].
    /// They are never docs — the markup phase resolves `![](…)`/`![[…]]`
    /// references against them, and the `content_assets` stage mirrors them into
    /// the output dir.
    ///
    /// [`read`]: crate::build::read
    assets: Vec<PathBuf>,
}

impl DocIndex {
    pub fn new() -> DocIndex {
        DocIndex::default()
    }

    /// Insert (or replace) a doc, keyed by its `id`.
    pub fn insert(&mut self, doc: Doc) {
        self.docs.insert(doc.id.clone(), doc);
    }

    /// Record a co-located media file by its `content/`-relative path.
    pub fn add_asset(&mut self, path: PathBuf) {
        self.assets.push(path);
    }

    /// The co-located media files discovered during [`read`](crate::build::read),
    /// in directory-walk order. Consumed by the markup phase (reference
    /// resolution) and the `content_assets` copy stage.
    pub fn assets(&self) -> &[PathBuf] {
        &self.assets
    }

    // --- iteration ---------------------------------------------------------

    /// Sequential view of every doc. Used by `write`, generator queries, and
    /// the `backlinks` adapter.
    pub fn docs(&self) -> impl Iterator<Item = &Doc> {
        self.docs.values()
    }

    /// Parallel mutable view, for the markup and template render loops.
    pub fn par_docs_mut(&mut self) -> impl ParallelIterator<Item = &mut Doc> {
        self.docs.par_iter_mut().map(|(_, doc)| doc)
    }

    /// Read-only parallel companion to [`par_docs_mut`](Self::par_docs_mut).
    pub fn par_docs(&self) -> impl ParallelIterator<Item = &Doc> {
        self.docs.par_iter().map(|(_, doc)| doc)
    }

    /// Project the read-only [`DocMeta`] view used as the frozen snapshot for the
    /// markup/generate phases. Order-independent: wikilink resolution keys off a
    /// stem index with a lexicographic tiebreak, and URL lookups are by id.
    pub fn to_doc_metas(&self) -> Vec<DocMeta> {
        self.docs.values().map(DocMeta::from).collect()
    }

    /// O(1) lookup of a doc by `id`.
    pub fn doc(&self, id: &Id) -> Option<&Doc> {
        self.docs.get(id)
    }

    /// O(1) mutable lookup of a doc by `id`. Used by the defaults phase to
    /// fill frontmatter on a collection's members.
    pub fn doc_mut(&mut self, id: &Id) -> Option<&mut Doc> {
        self.docs.get_mut(id)
    }

    /// O(1) lookup of a doc's `output_path` by `id`, for the URL filters.
    pub fn output_path(&self, id: &Id) -> Option<&Path> {
        self.docs.get(id).map(|d| d.output_path.as_path())
    }

    // --- collections -------------------------------------------------------

    /// Evaluate `query` once over every doc and cache the matching `id`s,
    /// in query order, under `name`.
    pub fn define_collection(&mut self, name: &str, query: &Query) {
        let ids = query
            .evaluate(self.docs.values())
            .into_iter()
            .map(|d| d.id.clone())
            .collect();
        self.collections.insert(name.to_string(), ids);
    }

    /// Docs of the named collection, in cached order. An unknown name yields an
    /// empty iterator.
    pub fn get_collection(&self, name: &str) -> impl Iterator<Item = &Doc> {
        self.collections
            .get(name)
            .into_iter()
            .flat_map(|ids| ids.iter())
            .filter_map(|id| self.docs.get(id))
    }

    /// Docs belonging to any of the named collections — the deduplicated union
    /// (a doc in several appears once), sorted by `id` for deterministic
    /// iteration. Used by the atproto layer, where `atproto.collections` names
    /// several collections to publish.
    pub fn union_collections(&self, names: &[String]) -> Vec<&Doc> {
        let mut docs: Vec<&Doc> = names
            .iter()
            .flat_map(|name| self.get_collection(name))
            .collect();
        docs.sort_by(|a, b| a.id.cmp(&b.id));
        docs.dedup_by(|a, b| a.id == b.id);
        docs
    }

    // --- taxonomies --------------------------------------------------------

    /// Build one taxonomy index per configured taxonomy: a `term slug -> docs`
    /// map keyed by the doc's `terms[name]` memberships.
    pub fn define_taxonomies(&mut self, taxonomies: &[String]) {
        for name in taxonomies {
            let key = name.clone();
            self.define_taxonomy(name, move |doc| {
                doc.terms
                    .get(&key)
                    .map(|bucket| bucket.keys().cloned().collect())
                    .unwrap_or_default()
            });
        }
    }

    /// Generic taxonomy builder. `term_fn` returns the term slugs a doc belongs
    /// under; the doc's `id` is pushed onto each term's collection. Only
    /// `content:` docs are classified — archive pages never show up in a
    /// taxonomy, the same default a query applies. Each
    /// collection is then ordered deterministically (date desc, `id`
    /// tiebreak) to match the default query order rather than raw `id`
    /// order.
    fn define_taxonomy<F>(&mut self, name: &str, term_fn: F)
    where
        F: Fn(&Doc) -> Vec<String>,
    {
        let mut taxonomy: BTreeMap<String, Vec<Id>> = BTreeMap::new();
        for doc in self.docs.values() {
            if doc.id.scheme != Scheme::Content {
                continue;
            }
            for term in term_fn(doc) {
                taxonomy.entry(term).or_default().push(doc.id.clone());
            }
        }
        for ids in taxonomy.values_mut() {
            ids.sort_by(|a, b| {
                let da = &self.docs[a];
                let db = &self.docs[b];
                db.date.cmp(&da.date).then_with(|| a.cmp(b))
            });
        }
        self.taxonomies.insert(name.to_string(), taxonomy);
    }

    /// The named taxonomy's `term -> id`s map, or `None` if undefined.
    pub fn get_taxonomy(&self, name: &str) -> Option<&BTreeMap<String, Vec<Id>>> {
        self.taxonomies.get(name)
    }

    // --- backlinks ---------------------------------------------------------

    /// Build the inverted link graph from every doc's `links`: for each doc and
    /// each of its outbound targets, record the doc as a linker of that target.
    /// Iteration order is unspecified, so each target's linker list is unordered
    /// here; per-query ordering (with an `id` tiebreak) is applied by
    /// [`list_backlinks`]. Must run after markup populates `doc.links`.
    pub fn define_backlinks(&mut self) {
        let mut backlinks: HashMap<Id, Vec<Id>> = HashMap::new();
        for doc in self.docs.values() {
            for target in &doc.links {
                backlinks
                    .entry(target.clone())
                    .or_default()
                    .push(doc.id.clone());
            }
        }
        self.backlinks = backlinks;
    }

    // --- canonicals -------------------------------------------------------

    /// Build the reverse `canonical` map. Each list is sorted by id, so
    /// [`alternates`](Self::alternates) is deterministic.
    pub fn define_canonicals(&mut self) {
        let mut canonicals: HashMap<Id, Vec<Id>> = HashMap::new();
        for doc in self.docs.values() {
            if let Some(canonical) = &doc.canonical {
                canonicals
                    .entry(canonical.clone())
                    .or_default()
                    .push(doc.id.clone());
            }
        }
        for ids in canonicals.values_mut() {
            ids.sort();
        }
        self.canonicals = canonicals;
    }

    /// Docs whose `canonical` is `id` (its alternate renderings), sorted by id.
    pub fn alternates(&self, id: &Id) -> Vec<&Doc> {
        self.canonicals
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|alt| self.docs.get(alt))
            .collect()
    }

    /// Docs that link to `target`, ordered and filtered per `opts`. Reads the
    /// cached inverted index ([`define_backlinks`]) — an O(1) lookup rather than
    /// a scan over every doc — then applies `omit`, `order_by`/`sort`, and
    /// `limit` at query time, the way [`get_collection`](Self::get_collection)
    /// consumers layer runtime filtering over a cached listing. An unknown
    /// `target` yields an empty `Vec`.
    pub fn list_backlinks(&self, target: &Id, opts: &Backlinks) -> Vec<&Doc> {
        let omit: std::collections::HashSet<&Id> = opts.omit.iter().collect();

        let mut results: Vec<&Doc> = self
            .backlinks
            .get(target)
            .into_iter()
            .flat_map(|ids| ids.iter())
            .filter(|id| !omit.contains(id))
            .filter_map(|id| self.docs.get(id))
            .collect();

        results.sort_by(|a, b| {
            let cmp = match opts.order_by {
                OrderKey::Title => a.title.cmp(&b.title),
                OrderKey::Date => a.date.cmp(&b.date),
                OrderKey::Updated => a.updated.cmp(&b.updated),
            };
            let cmp = match opts.sort {
                SortDir::Asc => cmp,
                SortDir::Desc => cmp.reverse(),
            };
            // Stable tiebreak on `id` for a total order regardless of the
            // cached linker order.
            cmp.then_with(|| a.id.cmp(&b.id))
        });

        if let Some(n) = opts.limit {
            results.truncate(n);
        }

        results
    }

    // --- related -----------------------------------------------------------

    /// Docs related to `post`, scored by weighted shared-term overlap across the
    /// namespaces in `opts.weights` and ranked best-first. Each namespace is
    /// either a taxonomy (shared term slugs, via the inverted taxonomy index) or
    /// the [`LINKS`](crate::related::LINKS) graph, where overlap captures three
    /// link relationships at once (symmetric — broader than backlinks alone):
    /// - **backlink** — a doc that links to `post` (`backlinks[post]`);
    /// - **forward link** — a doc `post` links to (`post.links`);
    /// - **shared reference** — a doc that links to the same target `post` links
    ///   to (`backlinks[target]`); bibliographic coupling.
    ///
    /// Scores accumulate `weight * idf(df, n)` per shared term, where `idf`
    /// down-weights terms shared by many docs *relative to corpus size* — so a
    /// rare shared tag or co-citation outweighs a common one (see
    /// [`idf`](crate::related::idf)). The query doc is never related to itself
    /// (the guard only bites on a genuine self-link or shared own-term), and
    /// `opts.omit` drops further docs, both before `limit`. Ties break by `date`
    /// desc then `id` asc, matching the other listings. An unknown `post`
    /// yields an empty `Vec`.
    pub fn related(&self, post: &Id, opts: &Related) -> Vec<&Doc> {
        let Some(post_doc) = self.docs.get(post) else {
            return Vec::new();
        };

        // Corpus size for idf: authored docs only, so inserting archive pages
        // doesn't shift scores.
        // ponytail: O(n) count per call; cache it if `related` ever shows up in a profile.
        let n = self
            .docs
            .keys()
            .filter(|id| id.scheme == Scheme::Content)
            .count();
        let mut scores: HashMap<Id, f64> = HashMap::new();
        for (namespace, weight) in &opts.weights {
            if namespace == LINKS {
                // Backlinks: docs that link to `post`.
                let w = weight * idf(self.link_df(post), n);
                for linker in self.linkers(post) {
                    *scores.entry(linker.clone()).or_default() += w;
                }
                for target in &post_doc.links {
                    let w = weight * idf(self.link_df(target), n);
                    // Forward link: `post` -> `target`.
                    *scores.entry(target.clone()).or_default() += w;
                    // Shared reference: other docs that also link to `target`.
                    for linker in self.linkers(target) {
                        *scores.entry(linker.clone()).or_default() += w;
                    }
                }
            } else if let Some(taxonomy) = self.taxonomies.get(namespace) {
                let Some(bucket) = post_doc.terms.get(namespace) else {
                    continue;
                };
                for term in bucket.keys() {
                    if let Some(ids) = taxonomy.get(term) {
                        let w = weight * idf(ids.len(), n);
                        for id in ids {
                            *scores.entry(id.clone()).or_default() += w;
                        }
                    }
                }
            }
        }

        // Never relate a doc to itself, then honor explicit omissions. Both run
        // before the limit truncates.
        scores.remove(post);
        for omit in &opts.omit {
            scores.remove(omit);
        }

        let mut ranked: Vec<(&Doc, f64)> = scores
            .into_iter()
            .filter_map(|(id, score)| self.docs.get(&id).map(|doc| (doc, score)))
            .collect();
        ranked.sort_by(|(a, sa), (b, sb)| {
            sb.partial_cmp(sa)
                .unwrap_or(std::cmp::Ordering::Equal) // score desc
                .then_with(|| b.date.cmp(&a.date)) // date desc
                .then_with(|| a.id.cmp(&b.id)) // id asc
        });

        let mut docs: Vec<&Doc> = ranked.into_iter().map(|(doc, _)| doc).collect();
        if let Some(n) = opts.limit {
            docs.truncate(n);
        }
        docs
    }

    /// Docs that link to `target` (its backlinks), or an empty slice if none.
    fn linkers(&self, target: &Id) -> &[Id] {
        self.backlinks.get(target).map_or(&[], Vec::as_slice)
    }

    /// Document frequency of a link-graph term `target`: how many docs share it,
    /// i.e. those that link to it plus the target doc itself (which contributes
    /// its own id as a term). Feeds [`idf`](crate::related::idf) so that linking
    /// a widely-cited hub counts for less than a rarely-cited one.
    fn link_df(&self, target: &Id) -> usize {
        self.linkers(target).len() + usize::from(self.docs.contains_key(target))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::Id;
    use crate::query::OrderKey;
    use chrono::{DateTime, NaiveDate, Utc};
    use std::path::{Path, PathBuf};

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
            output_path: PathBuf::from(id).with_extension("html"),
            title: title.to_string(),
            date: at(date),
            updated: at(date),
            ..Default::default()
        }
    }

    fn index(docs: Vec<Doc>) -> DocIndex {
        let mut index = DocIndex::new();
        for d in docs {
            index.insert(d);
        }
        index
    }

    #[test]
    fn define_collection_filters_and_orders() {
        let mut index = index(vec![
            doc("posts/a.md", "A", "2025-01-01"),
            doc("posts/b.md", "B", "2025-03-01"),
            doc("pages/c.md", "C", "2025-02-01"),
        ]);
        let q = Query {
            path: Some(
                globset::GlobBuilder::new("posts/*.md")
                    .literal_separator(true)
                    .build()
                    .unwrap(),
            ),
            ..Query::default()
        };
        index.define_collection("posts", &q);
        // Default order is date desc: B (Mar) before A (Jan); C is filtered out.
        let titles: Vec<&str> = index
            .get_collection("posts")
            .map(|d| d.title.as_str())
            .collect();
        assert_eq!(titles, vec!["B", "A"]);
    }

    #[test]
    fn get_collection_unknown_name_is_empty() {
        let index = index(vec![doc("a.md", "A", "2025-01-01")]);
        assert_eq!(index.get_collection("nope").count(), 0);
    }

    #[test]
    fn union_collections_dedups_and_sorts_by_id() {
        let mut index = index(vec![
            doc("posts/a.md", "A", "2025-01-01"),
            doc("posts/b.md", "B", "2025-03-01"),
            doc("notes/c.md", "C", "2025-02-01"),
        ]);
        // `posts` and `recent` overlap on posts/b.md.
        let posts = Query {
            path: Some(
                globset::GlobBuilder::new("posts/*.md")
                    .literal_separator(true)
                    .build()
                    .unwrap(),
            ),
            ..Query::default()
        };
        index.define_collection("posts", &posts);
        index.define_collection("all", &Query::default());
        let union = index.union_collections(&["posts".to_string(), "all".to_string()]);
        let ids: Vec<&str> = union
            .iter()
            .map(|d| d.id.path().to_str().unwrap())
            .collect();
        // Deduped (posts/* appear once) and id-sorted.
        assert_eq!(ids, vec!["notes/c.md", "posts/a.md", "posts/b.md"]);
        // Unknown names contribute nothing; empty list yields empty.
        assert_eq!(index.union_collections(&["nope".to_string()]).len(), 0);
        assert!(index.union_collections(&[]).is_empty());
    }

    #[test]
    fn collection_order_is_stable_across_equal_sort_keys() {
        // Same date — the id tiebreak must give a deterministic order.
        let mut index = index(vec![
            doc("a.md", "A", "2025-01-01"),
            doc("b.md", "B", "2025-01-01"),
            doc("c.md", "C", "2025-01-01"),
        ]);
        let q = Query {
            order_by: OrderKey::Date,
            ..Query::default()
        };
        index.define_collection("all", &q);
        let ids: Vec<&str> = index
            .get_collection("all")
            .map(|d| d.id.path().to_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["a.md", "b.md", "c.md"]);
    }

    fn with_tags(mut d: Doc, tags: &[&str]) -> Doc {
        let bucket = d.terms.entry("tags".into()).or_default();
        for t in tags {
            bucket.insert((*t).to_string(), (*t).to_string());
        }
        d
    }

    #[test]
    fn define_taxonomies_buckets_by_term_slug() {
        let a = with_tags(doc("a.md", "A", "2025-01-01"), &["rust"]);
        let b = with_tags(doc("b.md", "B", "2025-03-01"), &["rust", "go"]);
        let index = {
            let mut idx = index(vec![a, b]);
            idx.define_taxonomies(&["tags".to_string()]);
            idx
        };
        let tags = index.get_taxonomy("tags").unwrap();
        // `rust` has both, date desc → b (Mar) before a (Jan).
        assert_eq!(
            tags.get("rust").unwrap(),
            &vec![Id::content("b.md"), Id::content("a.md")]
        );
        assert_eq!(tags.get("go").unwrap(), &vec![Id::content("b.md")]);
    }

    #[test]
    fn alternates_reverse_canonical() {
        let note = doc("a.md", "A", "2025-01-01");
        let mut json = doc("x", "J", "2025-01-01");
        json.id = Id::archive("a.json");
        json.canonical = Some(note.id.clone());
        let mut txt = json.clone();
        txt.id = Id::archive("a.txt");
        let mut idx = index(vec![note, txt, json]);
        idx.define_canonicals();
        let ids: Vec<String> = idx
            .alternates(&Id::content("a.md"))
            .iter()
            .map(|d| d.id.to_string())
            .collect();
        assert_eq!(ids, ["archive:a.json", "archive:a.txt"]);
        assert!(idx.alternates(&Id::archive("a.json")).is_empty());
    }

    #[test]
    fn define_taxonomies_skips_archive_docs() {
        let mut page = doc("a.md", "A", "2025-01-01");
        page.terms
            .entry("tags".into())
            .or_default()
            .insert("rust".into(), "rust".into());
        let mut generated = page.clone();
        generated.id = Id::archive("a.json");
        let mut idx = index(vec![page, generated]);
        idx.define_taxonomies(&["tags".to_string()]);
        let tags = idx.get_taxonomy("tags").unwrap();
        assert_eq!(tags.get("rust").unwrap(), &vec![Id::content("a.md")]);
    }

    #[test]
    fn define_taxonomies_handles_multiple_taxonomies() {
        let mut a = doc("a.md", "A", "2025-01-01");
        a.terms
            .entry("categories".into())
            .or_default()
            .insert("tech".into(), "Tech".into());
        let index = {
            let mut idx = index(vec![a]);
            idx.define_taxonomies(&["tags".to_string(), "categories".to_string()]);
            idx
        };
        // tags taxonomy is defined but empty; categories has the doc.
        assert!(index.get_taxonomy("tags").unwrap().is_empty());
        assert_eq!(
            index
                .get_taxonomy("categories")
                .unwrap()
                .get("tech")
                .unwrap(),
            &vec![Id::content("a.md")]
        );
    }

    #[test]
    fn get_taxonomy_unknown_name_is_none() {
        let index = index(vec![doc("a.md", "A", "2025-01-01")]);
        assert!(index.get_taxonomy("tags").is_none());
    }

    #[test]
    fn output_path_round_trips() {
        let index = index(vec![doc("posts/a.md", "A", "2025-01-01")]);
        assert_eq!(
            index.output_path(&Id::content("posts/a.md")),
            Some(Path::new("posts/a.html"))
        );
        assert_eq!(index.output_path(&Id::content("missing.md")), None);
    }

    #[test]
    fn to_doc_metas_covers_all_docs() {
        let index = index(vec![
            doc("a.md", "A", "2025-01-01"),
            doc("b.md", "B", "2025-01-02"),
        ]);
        assert_eq!(index.to_doc_metas().len(), 2);
    }

    // --- backlinks ---------------------------------------------------------

    use crate::backlinks::Backlinks;

    fn linking(id: &str, title: &str, date: &str, links: &[&str]) -> Doc {
        Doc {
            links: links.iter().map(|l| Id::content(*l)).collect(),
            ..doc(id, title, date)
        }
    }

    /// Build an index and populate its inverted link graph — the read+classify
    /// pairing for backlink queries.
    fn linked_index(docs: Vec<Doc>) -> DocIndex {
        let mut idx = index(docs);
        idx.define_backlinks();
        idx
    }

    #[test]
    fn list_backlinks_no_backlinks_returns_empty() {
        let index = linked_index(vec![linking("a.md", "A", "2025-01-01", &[])]);
        let results = index.list_backlinks(&Id::content("b.md"), &Backlinks::default());
        assert!(results.is_empty());
    }

    #[test]
    fn list_backlinks_finds_single_backlink() {
        let index = linked_index(vec![
            linking("a.md", "A", "2025-01-01", &["b.md"]),
            linking("b.md", "B", "2025-01-02", &[]),
        ]);
        let results = index.list_backlinks(&Id::content("b.md"), &Backlinks::default());
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "A");
    }

    #[test]
    fn list_backlinks_finds_multiple_backlinks() {
        let index = linked_index(vec![
            linking("a.md", "A", "2025-01-01", &["b.md"]),
            linking("c.md", "C", "2025-01-03", &["b.md", "other.md"]),
            linking("d.md", "D", "2025-01-02", &["other.md"]),
        ]);
        let results = index.list_backlinks(&Id::content("b.md"), &Backlinks::default());
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn list_backlinks_default_order_is_date_desc() {
        let index = linked_index(vec![
            linking("a.md", "A", "2025-01-01", &["target.md"]),
            linking("b.md", "B", "2025-02-01", &["target.md"]),
            linking("c.md", "C", "2025-03-01", &["target.md"]),
        ]);
        let results = index.list_backlinks(&Id::content("target.md"), &Backlinks::default());
        let titles: Vec<&str> = results.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, vec!["C", "B", "A"]);
    }

    #[test]
    fn list_backlinks_order_by_title_asc() {
        let index = linked_index(vec![
            linking("a.md", "Charlie", "2025-01-01", &["target.md"]),
            linking("b.md", "Alpha", "2025-01-02", &["target.md"]),
            linking("c.md", "Bravo", "2025-01-03", &["target.md"]),
        ]);
        let opts = Backlinks {
            order_by: OrderKey::Title,
            sort: SortDir::Asc,
            ..Default::default()
        };
        let results = index.list_backlinks(&Id::content("target.md"), &opts);
        let titles: Vec<&str> = results.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, vec!["Alpha", "Bravo", "Charlie"]);
    }

    #[test]
    fn list_backlinks_excludes_omitted_docs() {
        let index = linked_index(vec![
            linking("a.md", "A", "2025-01-01", &["target.md"]),
            linking("b.md", "B", "2025-02-01", &["target.md"]),
            linking("c.md", "C", "2025-03-01", &["target.md"]),
        ]);
        let opts = Backlinks {
            omit: vec![Id::content("b.md")],
            ..Default::default()
        };
        let results = index.list_backlinks(&Id::content("target.md"), &opts);
        let titles: Vec<&str> = results.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, vec!["C", "A"]);
    }

    #[test]
    fn list_backlinks_omit_self_drops_self_link() {
        // The common case: a page links to itself but should not list itself
        // among its own backlinks.
        let index = linked_index(vec![
            linking("a.md", "A", "2025-01-01", &["target.md"]),
            linking("target.md", "Target", "2025-01-02", &["target.md"]),
        ]);
        let opts = Backlinks {
            omit: vec![Id::content("target.md")],
            ..Default::default()
        };
        let results = index.list_backlinks(&Id::content("target.md"), &opts);
        let titles: Vec<&str> = results.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, vec!["A"]);
    }

    #[test]
    fn list_backlinks_applies_limit() {
        let index = linked_index(vec![
            linking("a.md", "A", "2025-01-01", &["target.md"]),
            linking("b.md", "B", "2025-02-01", &["target.md"]),
            linking("c.md", "C", "2025-03-01", &["target.md"]),
        ]);
        let opts = Backlinks {
            limit: Some(2),
            ..Default::default()
        };
        // Default order is date desc, so the newest two survive the truncate.
        let results = index.list_backlinks(&Id::content("target.md"), &opts);
        let titles: Vec<&str> = results.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, vec!["C", "B"]);
    }

    #[test]
    fn list_backlinks_omit_then_limit_compose() {
        // omit drops a doc first, then limit truncates the remainder.
        let index = linked_index(vec![
            linking("a.md", "A", "2025-01-01", &["target.md"]),
            linking("b.md", "B", "2025-02-01", &["target.md"]),
            linking("c.md", "C", "2025-03-01", &["target.md"]),
        ]);
        let opts = Backlinks {
            omit: vec![Id::content("c.md")],
            limit: Some(1),
            ..Default::default()
        };
        let results = index.list_backlinks(&Id::content("target.md"), &opts);
        let titles: Vec<&str> = results.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, vec!["B"]);
    }

    #[test]
    fn list_backlinks_does_not_include_self_unless_self_links() {
        // Source linking to itself should still appear in its own backlinks.
        let index = linked_index(vec![linking("a.md", "A", "2025-01-01", &["a.md"])]);
        let results = index.list_backlinks(&Id::content("a.md"), &Backlinks::default());
        assert_eq!(results.len(), 1);
    }

    // --- related -----------------------------------------------------------

    use crate::related::{LINKS, Related};

    /// Build an index and populate every cached listing `related` reads: the
    /// taxonomy buckets and the inverted link graph.
    fn related_index(docs: Vec<Doc>) -> DocIndex {
        let mut idx = index(docs);
        idx.define_taxonomies(&["tags".to_string()]);
        idx.define_backlinks();
        idx
    }

    fn weights(pairs: &[(&str, f64)]) -> Related {
        Related {
            weights: pairs.iter().map(|(n, w)| (n.to_string(), *w)).collect(),
            ..Default::default()
        }
    }

    fn titles(docs: &[&Doc]) -> Vec<String> {
        docs.iter().map(|d| d.title.clone()).collect()
    }

    #[test]
    fn related_ranks_by_shared_tag_overlap() {
        let index = related_index(vec![
            with_tags(doc("p.md", "P", "2025-01-01"), &["rust", "ssg"]),
            with_tags(doc("a.md", "A", "2025-01-02"), &["rust", "ssg"]), // 2 shared
            with_tags(doc("b.md", "B", "2025-01-03"), &["rust"]),        // 1 shared
        ]);
        let results = index.related(&Id::content("p.md"), &weights(&[("tags", 1.0)]));
        assert_eq!(titles(&results), vec!["A", "B"]);
    }

    #[test]
    fn related_weights_reorder_namespaces() {
        // A shares a tag with P; B is a forward link from P. The heavier
        // namespace ranks its doc first.
        let docs = || {
            vec![
                with_tags(linking("p.md", "P", "2025-01-01", &["b.md"]), &["rust"]),
                with_tags(doc("a.md", "A", "2025-01-02"), &["rust"]), // tag overlap
                doc("b.md", "B", "2025-01-03"),                       // forward link
            ]
        };
        let tags_heavy = related_index(docs());
        let r = tags_heavy.related(
            &Id::content("p.md"),
            &weights(&[("tags", 3.0), (LINKS, 1.0)]),
        );
        assert_eq!(titles(&r), vec!["A", "B"]);

        let links_heavy = related_index(docs());
        let r = links_heavy.related(
            &Id::content("p.md"),
            &weights(&[("tags", 1.0), (LINKS, 3.0)]),
        );
        assert_eq!(titles(&r), vec!["B", "A"]);
    }

    #[test]
    fn related_never_includes_self() {
        // Shared tags and a self-link both point a doc at itself; neither should
        // surface it in its own list.
        let index = related_index(vec![
            with_tags(linking("p.md", "P", "2025-01-01", &["p.md"]), &["rust"]),
            with_tags(doc("a.md", "A", "2025-01-02"), &["rust"]),
        ]);
        let results = index.related(
            &Id::content("p.md"),
            &weights(&[("tags", 1.0), (LINKS, 1.0)]),
        );
        assert_eq!(titles(&results), vec!["A"]);
    }

    #[test]
    fn related_co_citation_without_shared_tags() {
        // P and B both link to C, share no tags — still related via the graph.
        let index = related_index(vec![
            linking("p.md", "P", "2025-01-01", &["c.md"]),
            linking("b.md", "B", "2025-01-02", &["c.md"]),
            doc("c.md", "C", "2025-01-03"),
        ]);
        let results = index.related(&Id::content("p.md"), &weights(&[(LINKS, 1.0)]));
        // C (forward link) and B (co-citation) are both related.
        let mut got = titles(&results);
        got.sort();
        assert_eq!(got, vec!["B", "C"]);
    }

    #[test]
    fn related_forward_and_backlink_are_symmetric() {
        let index = related_index(vec![
            linking("a.md", "A", "2025-01-01", &["b.md"]),
            doc("b.md", "B", "2025-01-02"),
        ]);
        // Forward: A links B → B is related to A.
        let from_a = index.related(&Id::content("a.md"), &weights(&[(LINKS, 1.0)]));
        assert_eq!(titles(&from_a), vec!["B"]);
        // Backlink: B is linked by A → A is related to B.
        let from_b = index.related(&Id::content("b.md"), &weights(&[(LINKS, 1.0)]));
        assert_eq!(titles(&from_b), vec!["A"]);
    }

    #[test]
    fn related_tie_break_is_date_then_id() {
        // All three share the tag, so scores tie; order falls back to date desc
        // then id asc. b/c share a date, so id breaks them.
        let index = related_index(vec![
            with_tags(doc("p.md", "P", "2025-01-01"), &["rust"]),
            with_tags(doc("a.md", "A", "2025-03-01"), &["rust"]), // newest
            with_tags(doc("b.md", "B", "2025-02-01"), &["rust"]),
            with_tags(doc("c.md", "C", "2025-02-01"), &["rust"]), // same date as b
        ]);
        let results = index.related(&Id::content("p.md"), &weights(&[("tags", 1.0)]));
        assert_eq!(titles(&results), vec!["A", "B", "C"]);
    }

    #[test]
    fn related_limit_truncates_and_absent_returns_all() {
        let index = related_index(vec![
            with_tags(doc("p.md", "P", "2025-01-01"), &["rust"]),
            with_tags(doc("a.md", "A", "2025-03-01"), &["rust"]),
            with_tags(doc("b.md", "B", "2025-02-01"), &["rust"]),
        ]);
        let all = index.related(&Id::content("p.md"), &weights(&[("tags", 1.0)]));
        assert_eq!(all.len(), 2);

        let limited = index.related(
            &Id::content("p.md"),
            &Related {
                limit: Some(1),
                ..weights(&[("tags", 1.0)])
            },
        );
        assert_eq!(titles(&limited), vec!["A"]);
    }

    #[test]
    fn related_omit_excludes_docs() {
        let index = related_index(vec![
            with_tags(doc("p.md", "P", "2025-01-01"), &["rust"]),
            with_tags(doc("a.md", "A", "2025-03-01"), &["rust"]),
            with_tags(doc("b.md", "B", "2025-02-01"), &["rust"]),
        ]);
        let results = index.related(
            &Id::content("p.md"),
            &Related {
                omit: vec![Id::content("a.md")],
                ..weights(&[("tags", 1.0)])
            },
        );
        assert_eq!(titles(&results), vec!["B"]);
    }

    #[test]
    fn related_empty_doc_relates_to_nothing() {
        let index = related_index(vec![
            doc("p.md", "P", "2025-01-01"),
            with_tags(doc("a.md", "A", "2025-01-02"), &["rust"]),
        ]);
        let results = index.related(
            &Id::content("p.md"),
            &weights(&[("tags", 1.0), (LINKS, 1.0)]),
        );
        assert!(results.is_empty());
    }

    #[test]
    fn related_unknown_post_is_empty() {
        let index = related_index(vec![with_tags(doc("p.md", "P", "2025-01-01"), &["rust"])]);
        let results = index.related(&Id::content("missing.md"), &weights(&[("tags", 1.0)]));
        assert!(results.is_empty());
    }
}
