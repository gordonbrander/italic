//! The site build pipeline. Stages run in order, each consuming the index the
//! previous stage left behind. `║` marks the embarrassingly parallel (Rayon)
//! stages; the rest are sequential:
//!
//! 1. [`read`] — scan `content/` into a [`DocIndex`](crate::doc_index::DocIndex).
//!    Docs with `draft: true` frontmatter are dropped here unless `include_drafts`
//!    (local `serve`/`watch`, or `italic build --drafts`), so they stay out of every
//!    later stage.
//! 2. collections — evaluate collection membership (frontmatter
//!    only; pre-markup so defaults can fill members).
//! 3. [`defaults`] — fill each collection's members with its default frontmatter.
//! 4. [`markup`] ║ — render markdown bodies through Tera + comrak (the hashtag
//!    pass mutates `terms`).
//! 5. taxonomies and backlinks — bucket taxonomy terms (post-markup; hashtags
//!    mutate terms) and invert `doc.links`. The index is now complete; it is frozen into an `Arc` for the rest.
//! 6. [`archive`] ║ — run `archives/` over the frozen index, returning view pages.
//!    Each is then inserted into the index under an `archive:` id, and collections
//!    and canonicals are rebuilt, so templates can look archive pages up like any doc.
//!    Queries match `content:` unless a `path` names the `archive:` scheme;
//!    taxonomies and backlinks were built before archive pages joined, so they
//!    hold `content:` docs only.
//! 7. [`template`] ║ — render every doc in the index (authored and archive)
//!    into final output, producing [`Output`]s.
//! 8. [`redirect`] ║ — emit a client-side redirect stub for each doc
//!    `redirect_from:` entry, appended to the outputs (generated, never
//!    classified).
//! 9. [`write`] — write the outputs to `output_dir`, skipping path collisions
//!    first-writer-wins (so a real page is never clobbered by a redirect stub).
//! 10. [`content_assets`] — mirror co-located media (images/PDFs sitting next to
//!     notes) from `content/` into `output_dir`.
//! 11. [`static_copy`] — copy `static/` over the top (overlays content assets on
//!     a path collision).
//!
//! The index is frozen twice: before archives (which all see the same authored
//! corpus and never each other's pages) and again after archive pages are
//! inserted, for the template phase. Both phases read it by shared `Arc`, so
//! there is no corpus-wide clone.

pub mod archive;
pub mod atproto_site;
pub mod bsky_post;
pub mod content_assets;
pub mod defaults;
pub mod markup;
pub mod read;
pub mod redirect;
pub mod standard_link;
pub mod static_copy;
pub mod template;
pub mod well_known;
pub mod write;

use crate::config::Config;
use crate::doc_index::DocIndex;
use crate::id::Id;
use crate::site_data::SiteData;
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One file to write: its `output_path` (relative to `output_dir`), the rendered
/// `content`, and the `id` of the doc it came from. The provenance lets
/// [`write::run`] name the culprit when two outputs collide on one path.
pub struct Output {
    pub output_path: PathBuf,
    pub content: String,
    pub id: Id,
}

/// Run the pipeline up to the freeze point: load config + site data, read
/// `content/`, define collections, fill defaults, render markup, index
/// taxonomies and backlinks, and freeze the index into an `Arc`. This is the
/// portion shared by `build` (which goes on to render and write output) and
/// `atproto` (which reads the frozen index to sync records to a PDS, never
/// writing HTML). Stops before archives/templates/write — see [`run`].
pub fn build_index(include_drafts: bool) -> Result<(Config, SiteData, Arc<DocIndex>)> {
    let (config, site) = Config::load_with_theme(Path::new("config.yaml"))?;
    let mut site_data = SiteData::load(&config, site)?;
    // Site-level atproto identity (`site.atproto_did`, `site.atproto_publication_uri`)
    // before anything renders, so markup and templates alike can read it.
    let did = crate::atproto::client::env_did()?;
    atproto_site::run(&config, did.as_deref(), &mut site_data.site)?;
    let mut index = read::run(&config, include_drafts)?;
    // Collections are pure frontmatter (path glob + ordering), so they run
    // before markup and defaults can fill their members.
    index.define_collections(&config.collections);
    // Defaults filled in for collection members before bodies render
    defaults::run(&config, &mut index)?;
    markup::run(&config, &site_data, &mut index)?;
    // Taxonomies run after markup (hashtags mutate terms); backlinks invert
    // the markup-populated `doc.links`. The index is now complete — freeze it
    // once and share it by `Arc`.
    index.define_taxonomies(&config.taxonomies);
    index.index_backlinks();
    // Similarity vectors read rendered text, terms and links, so they come last.
    index.index_similarity(&config.lang);
    // Derive published docs' AT-URIs (for the standard.site `<link>` proof) before
    // the index freezes. Gated on `atproto.verification`; a no-op without the
    // `ITALIC_ATPROTO_DID` + `site.url` derivation inputs.
    standard_link::run(&config, did.as_deref(), &mut index)?;
    // Announcement-post URIs from `.italic/bsky.yaml`; a no-op on sites that
    // have never published a post.
    bsky_post::run(&mut index)?;
    Ok((config, site_data, Arc::new(index)))
}

pub fn run(include_drafts: bool) -> Result<()> {
    let (config, site_data, index) = build_index(include_drafts)?;
    // Archives read the frozen index and emit view pages.
    let archive_docs = archive::run(&config, &site_data, &index)?;
    // Add them to the index (now sole owner again) and rebuild collections (an
    // `archive:` query may name them) and canonicals. Taxonomies and backlinks
    // are deliberately not rebuilt: built before archive pages joined, they
    // hold `content:` docs only.
    // ponytail: to index archive pages there, rebuild them here and give the
    // `taxonomy`/`backlinks` lookups a scheme filter like a query's `path`.
    let mut index = Arc::try_unwrap(index)
        .map_err(|_| anyhow::anyhow!("doc index still shared after the archive phase"))?;
    for doc in archive_docs {
        if index.doc(&doc.id).is_some() {
            eprintln!("duplicate id '{}' from archives; skipping", doc.id);
            continue;
        }
        index.insert(doc);
    }
    index.define_collections(&config.collections);
    index.index_canonicals();
    let index = Arc::new(index);
    // Render every doc into output. Redirect stubs are appended after, so a
    // real page always wins a path collision (write::run is first-writer-wins).
    let mut outputs = template::run(&config, &site_data, &index)?;
    outputs.extend(redirect::run(&config, &index)?);
    // The standard.site publication proof (.well-known), gated on
    // `atproto.verification` + the `ITALIC_ATPROTO_DID`/`site.url` inputs.
    let did = crate::atproto::client::env_did()?;
    outputs.extend(well_known::run(&config, did.as_deref())?);
    write::run(&config, &outputs)?;
    // Copy static/ (theme, then site), then let co-located media overlay it on
    // any path collision — most-local layer wins: colocated > site > theme.
    static_copy::run(&config)?;
    content_assets::run(&config, &index)?;
    Ok(())
}
