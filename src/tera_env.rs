//! Tera environments used by the markup and template phases. Each phase gets
//! its own `Tera` with a curated filter/function set; the submodules under
//! `tera_env/` hold the adapters that bridge pure domain logic (`query`,
//! `backlinks`, `permalink`, `html`) to Tera's filter/function API.
//!
//! Spec §11: the markup env stubs out the index-listing functions
//! (`collection`, `taxonomy`, `backlinks`, …) with call-time errors because the
//! index is not yet meaningful at body-render time. URL filters and text
//! filters ship on both envs — they are 1:1 lookups or string composition, not
//! listings. Archive bodies render after markup, against a complete index, so
//! `archive::run` pairs [`MarkupEnv`] with the template-phase Tera.

mod all;
mod alternates;
mod backlinks;
mod collection;
mod dir;
mod dirtree;
mod doc;
mod entries;
mod filter_by_id;
mod filter_in_dir;
mod markdown;
mod meta;
mod omit_docs;
mod related;
mod similarity;
mod taxonomy;
mod text;
mod url;

use crate::build::markup::media::AssetIndex;
use crate::build::markup::wikilink::build_stem_index;
use crate::config::{self, Config};
use crate::doc::DocMeta;
use crate::doc_index::DocIndex;
use anyhow::{Context, Result};
use comrak::plugins::syntect::{SyntectAdapter, SyntectAdapterBuilder};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use tera::{Error, Kwargs, State, Tera, TeraResult, Value};

/// Process-wide syntect adapter. Loading the default syntax + theme sets is
/// non-trivial, so build it once and share it across every markup env (and
/// across `watch`/`serve` rebuilds) rather than rebuilding per
/// `MarkupEnv::new` call.
static SYNTECT: LazyLock<Arc<SyntectAdapter>> =
    LazyLock::new(|| Arc::new(SyntectAdapterBuilder::new().theme("InspiredGitHub").build()));

/// Markup-phase Tera env paired with the comrak config used to render Markdown
/// bodies. Markdown bodies can invoke components as shortcodes
/// (`{{<youtube.embed id="abc" />}}`) — Tera 2 registers every component found
/// in the loaded templates globally, no imports needed. `options` and `syntect`
/// drive the comrak pass; the syntect adapter loads its syntax/theme sets once
/// here rather than per-doc.
#[derive(Clone)]
pub struct MarkupEnv {
    pub tera: Tera,
    pub options: comrak::Options<'static>,
    pub syntect: Arc<SyntectAdapter>,
    /// Slugified file-stem → candidate docs, built once from the snapshot so
    /// wikilink resolution is a hash lookup rather than a full scan per link.
    pub stem_index: HashMap<String, Vec<DocMeta>>,
    /// Co-located media lookup for the media-resolution pass. Empty by default
    /// (so callers that don't set it — e.g. tests — get a no-op); `markup::run`
    /// fills it from the index's asset list before cloning the env per worker.
    pub asset_index: AssetIndex,
    /// Mirror of `Config::base_path`: prepended to rewritten asset URLs so they
    /// resolve under a sub-path deployment.
    pub base_path: String,
    /// Mirror of `Config::hashtags`: when true, `markup::render` runs the
    /// inline `#hashtag` extraction pass.
    pub hashtags: bool,
}

/// comrak options for the markup phase. `unsafe_` passes raw HTML through (Tera
/// components, the wikilink rewrite, and author inline HTML all rely on it — same
/// trust model as the previous pulldown-cmark `html` feature). GFM extensions
/// are on, plus the wikilink extension whose `[[url|label]]` order matches
/// Italic's `[[Target|Display]]`, GitHub-style alert callouts
/// (`> [!NOTE]`/`[!TIP]`/`[!IMPORTANT]`/`[!WARNING]`/`[!CAUTION]`), and
/// inline/display/fenced math (`$...$`, `$$...$$`, ` ```math `).
fn markup_options() -> comrak::Options<'static> {
    let mut options = comrak::Options::default();
    options.render.r#unsafe = true;
    options.extension.wikilinks_title_after_pipe = true;
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.tasklist = true;
    options.extension.footnotes = true;
    options.extension.autolink = true;
    options.extension.alerts = true;
    options.extension.math_dollars = true;
    options.extension.math_code = true;
    // Emit heading anchors so #fragment links (incl. [[Note#Heading]]) land.
    // Empty prefix → id == bare slug == href fragment (no user-content- prefix).
    options.extension.header_id_prefix = Some(String::new());
    options
}

/// Tera used by the markup phase. Intentionally restricted: the
/// index-listing filters/functions (`collection`, `backlinks`, …) are
/// registered as erroring stubs here, because the index is not yet meaningful
/// at body-render time (spec §11). Stubs (not omissions) because Tera 2
/// validates every filter/function reference when templates are loaded — a
/// template-phase `post.html` calling `collection()` must still *load* here.
pub fn build_markup_tera(config: &Config, docs: Arc<Vec<DocMeta>>) -> Result<Tera> {
    // Tera 2 validates template references against the registered set at
    // `add_template_files` time, so register everything before loading.
    let mut tera = Tera::default();
    url::register(
        &mut tera,
        url::lookup_from_metas(docs),
        config.site_url.clone(),
        config.base_path.clone(),
    );
    register_shared(&mut tera, markup_options());
    register_template_phase_stubs(&mut tera);
    load_templates(&mut tera, config)?;
    Ok(tera)
}

impl MarkupEnv {
    /// Pair `tera` with the Markdown-pass settings. The caller picks the Tera:
    /// [`build_markup_tera`] for document bodies, [`build_template_tera`] for
    /// archive bodies (which render after the index is complete). `docs` feeds
    /// the wikilink stem index.
    pub fn new(config: &Config, tera: Tera, docs: &[DocMeta]) -> Self {
        MarkupEnv {
            tera,
            options: markup_options(),
            syntect: SYNTECT.clone(),
            stem_index: build_stem_index(docs),
            asset_index: AssetIndex::default(),
            base_path: config.base_path.clone(),
            hashtags: config.hashtags,
        }
    }
}

/// Tera environment used by the template phase. The full function set lands
/// here. `index` is a frozen [`DocIndex`] snapshot taken at the start of the
/// template phase (with collections and taxonomies already defined) — every
/// adapter shares the same `Arc`, so there is no per-function clone of the docs.
pub fn build_template_tera(config: &Config, index: Arc<DocIndex>) -> Result<Tera> {
    // Register everything before loading templates (see `build_markup_tera`).
    let mut env = Tera::default();
    all::register(&mut env, index.clone());
    collection::register(&mut env, index.clone());
    doc::register(&mut env, index.clone());
    taxonomy::register(&mut env, index.clone());
    backlinks::register(&mut env, index.clone());
    alternates::register(&mut env, index.clone());
    related::register(&mut env, index.clone(), config.related.clone());
    similarity::register(&mut env, index.clone(), config.related.weights.clone());
    // URL filters resolve `id` -> URL through the shared `DocIndex` (O(1)),
    // not a cloned `DocMeta` vec.
    url::register(
        &mut env,
        url::lookup_from_index(index),
        config.site_url.clone(),
        config.base_path.clone(),
    );
    register_shared(&mut env, markup_options());
    // Built-in `<head>` metadata filters (template phase only — they belong in
    // layouts, not Markdown bodies). Feed names drive the RSS discovery `<link>`s.
    meta::register(
        &mut env,
        config.site_url.clone(),
        config.base_path.clone(),
        config.feed.names().to_vec(),
    );
    load_templates(&mut env, config)?;
    Ok(env)
}

/// Parse a template-supplied id string (`"about.md"`, `"archive:x.json"`),
/// turning a bad scheme into a template error.
pub(crate) fn parse_id(s: &str) -> tera::TeraResult<crate::id::Id> {
    crate::id::Id::parse(s).map_err(|e| tera::Error::message(e.to_string()))
}

/// The parsed `id` of a piped doc value, for the pure list filters
/// (`omit_docs`, `filter_in_dir`, `filter_by_id`).
pub(crate) fn value_id(doc: &tera::Value, filter: &str) -> tera::TeraResult<crate::id::Id> {
    let id = doc
        .get_from_path("id")
        .and_then(tera::Value::as_str)
        .ok_or_else(|| {
            tera::Error::message(format!(
                "{filter} filter: every doc must have a string `id`"
            ))
        })?;
    parse_id(id)
}

/// [`parse_id`] over an `omit=[…]` list.
pub(crate) fn parse_ids(ids: Vec<String>) -> tera::TeraResult<Vec<crate::id::Id>> {
    ids.iter().map(|s| parse_id(s)).collect()
}

/// Filters/functions registered on both envs: pure data/string shaping plus the
/// `tera-contrib` builtins that shipped inside Tera 1 itself.
fn register_shared(env: &mut Tera, options: comrak::Options<'static>) {
    text::register(env);
    entries::register(env);
    dir::register(env);
    dirtree::register(env);
    filter_by_id::register(env);
    filter_in_dir::register(env);
    omit_docs::register(env);
    markdown::register(env, options, SYNTECT.clone());
    register_contrib(env);
}

/// Tera 1 shipped these as built-ins; Tera 2 moved them to `tera-contrib`.
/// Register them under their v2-canonical names so user templates keep the
/// same filter surface (renames: `slugify` → `slug`, `filesizeformat` →
/// `filesize_format`).
fn register_contrib(env: &mut Tera) {
    env.register_filter("date", tera_contrib::dates::date);
    env.register_function("now", tera_contrib::dates::now);
    env.register_filter("slug", tera_contrib::slug::slug);
    env.register_filter("urlencode", tera_contrib::urlencode::urlencode);
    env.register_filter(
        "urlencode_strict",
        tera_contrib::urlencode::urlencode_strict,
    );
    env.register_filter("json_encode", tera_contrib::json::json_encode);
    env.register_filter("striptags", tera_contrib::regex::striptags);
    env.register_filter("spaceless", tera_contrib::regex::spaceless);
    env.register_filter(
        "filesize_format",
        tera_contrib::filesize_format::filesize_format,
    );
    env.register_function("get_random", tera_contrib::rand::get_random);
    env.register_filter("shuffle", tera_contrib::rand::shuffle);
}

/// Template-phase-only function/filter names, stubbed on the markup env.
const TEMPLATE_ONLY_FUNCTIONS: &[&str] = &["all", "collection", "doc", "taxonomy"];
const TEMPLATE_ONLY_FILTERS: &[&str] = &[
    "alternates",
    "backlinks",
    "related",
    "keywords",
    "similarity",
    "lsa_embedding",
    "metadata",
    "meta_description",
    "meta_keywords",
    "canonical_link",
    "standard_link",
    "at_meta",
    "open_graph",
    "twitter_card",
    "json_ld",
    "system_meta",
    "feed_links",
];

/// Register erroring stubs for the template-phase-only names so templates that
/// use them still pass Tera 2's load-time reference validation on the markup
/// env, while a Markdown *body* that calls one fails with a phase error.
fn register_template_phase_stubs(tera: &mut Tera) {
    for name in TEMPLATE_ONLY_FUNCTIONS {
        tera.register_function(*name, move |_: Kwargs, _: &State| -> TeraResult<Value> {
            Err(Error::message(format!(
                "`{name}` is not available in the markup phase (Markdown bodies); \
                 use it in a template"
            )))
        });
    }
    for name in TEMPLATE_ONLY_FILTERS {
        tera.register_filter(
            *name,
            move |_: &Value, _: Kwargs, _: &State| -> TeraResult<Value> {
                Err(Error::message(format!(
                    "`{name}` is not available in the markup phase (Markdown bodies); \
                     use it in a template"
                )))
            },
        );
    }
}

/// Load templates into an already-configured env by overlaying every
/// `config.template_roots()` in order: the theme's `templates/` first, the
/// site's last, so a site template overrides a theme template of the same name.
/// Each template file (see [`is_template_file`]) is registered under its path
/// relative to its root (`post.html`, `components/youtube.html`) — so
/// `{% extends "base.html" %}` resolves to the site's `base.html` when the site
/// overrides it. Components defined in any loaded template are registered
/// globally by Tera. With no template files at all (zero-config sites, fixtures
/// 01/02) this is a no-op.
fn load_templates(tera: &mut Tera, config: &Config) -> Result<()> {
    // `overlay_files` walks the roots and dedups per relative path (site wins);
    // map each surviving file to its `/`-joined Tera name, paired with its path.
    let files: Vec<(String, PathBuf)> =
        config::overlay_files(&config.template_roots(), is_template_file)?
            .into_iter()
            .map(|(rel, path)| (rel_template_name(&rel), path))
            .collect();
    if files.is_empty() {
        return Ok(());
    }
    tera.add_template_files(
        files
            .iter()
            .map(|(name, path)| (path.clone(), Some(name.as_str()))),
    )
    .context("loading templates")?;
    Ok(())
}

/// Whether `path` is a template file Tera should load. `.html`/`.xml` are
/// autoescaped by Tera; `.tera`/`.json`/`.txt` are not (Tera's autoescape suffix
/// list is `.html`/`.htm`/`.xml`), so non-markup output passes through unescaped.
/// `.json`/`.txt` let you template those formats directly (a `feed.json`, a
/// `robots.txt`); `.tera` is the generic escape hatch for any other format.
fn is_template_file(path: &std::path::Path) -> bool {
    matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("html") | Some("xml") | Some("tera") | Some("json") | Some("txt")
    )
}

/// A template's Tera name: its path relative to its root, joined with `/` on
/// every platform (not the OS separator) so theme/site names match
/// cross-platform.
fn rel_template_name(rel: &std::path::Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Doc;
    use crate::id::Id;
    use crate::query::Query;
    use std::path::PathBuf;

    fn cfg_without_templates() -> Config {
        Config {
            templates_dir: PathBuf::from("/definitely/does/not/exist/templates"),
            ..Config::default()
        }
    }

    fn cfg_with_urls(site_url: Option<&str>, base_path: &str) -> Config {
        Config {
            templates_dir: PathBuf::from("/definitely/does/not/exist/templates"),
            site_url: site_url.map(String::from),
            base_path: base_path.to_string(),
            ..Config::default()
        }
    }

    fn empty_snapshot() -> Arc<DocIndex> {
        Arc::new(DocIndex::new())
    }

    fn empty_meta_snapshot() -> Arc<Vec<DocMeta>> {
        Arc::new(Vec::new())
    }

    #[test]
    fn markup_env_does_not_register_collection() {
        // Guards spec §11: `collection` must never be callable from the markup env.
        let env = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        let ctx = tera::Context::new();
        assert!(
            env.render_str("{{ collection(name=\"posts\") }}", &ctx, false)
                .is_err()
        );
    }

    #[test]
    fn markup_env_does_not_register_taxonomy() {
        let env = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        let ctx = tera::Context::new();
        assert!(
            env.render_str("{{ taxonomy(name=\"tags\") }}", &ctx, false)
                .is_err()
        );
    }

    #[test]
    fn markup_env_does_not_register_backlinks() {
        let env = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        let ctx = tera::Context::new();
        assert!(env.render_str("{{ backlinks() }}", &ctx, false).is_err());
    }

    #[test]
    fn markup_env_does_not_register_backlinks_as_filter() {
        // Spec §11: even the filter form must fail on the markup env.
        let env = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        let ctx = tera::Context::new();
        assert!(
            env.render_str("{{ 'a.md' | backlinks }}", &ctx, false)
                .is_err()
        );
    }

    #[test]
    fn markup_env_does_not_register_metadata_filters() {
        // `<head>` metadata filters belong to the template phase only; the markup
        // (Markdown body) env must not expose them.
        let env = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        let ctx = tera::Context::new();
        assert!(
            env.render_str("{{ page | metadata(site=site) }}", &ctx, false)
                .is_err()
        );
        assert!(
            env.render_str("{{ site | feed_links }}", &ctx, false)
                .is_err()
        );
    }

    #[test]
    fn template_env_registers_metadata_filter() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        let mut ctx = tera::Context::new();
        ctx.insert("site", &serde_json::json!({ "title": "S" }));
        // `feed_links` over no configured feeds renders empty without erroring.
        assert_eq!(
            env.render_str("{{ site | feed_links }}", &ctx, false)
                .unwrap(),
            ""
        );
    }

    #[test]
    fn missing_templates_dir_is_not_an_error() {
        // Fixtures 01 and 02 have no templates/ dir; the env must still build.
        assert!(build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).is_ok());
        assert!(build_template_tera(&cfg_without_templates(), empty_snapshot()).is_ok());
    }

    #[test]
    fn template_env_registers_collection() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        // Unknown/empty collection renders an empty list (no error).
        let out = env
            .render_str(
                "{{ collection(name=\"posts\") | length }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "0");
    }

    #[test]
    fn template_env_registers_all() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        // No docs → empty list, no error.
        let out = env
            .render_str("{{ all() | length }}", &tera::Context::new(), false)
            .unwrap();
        assert_eq!(out, "0");
    }

    #[test]
    fn all_lists_the_all_collection_in_date_desc_order() {
        // `all()` is backed by the always-present `all` collection. With the
        // default query (date desc) it lists every doc newest-first — distinct
        // from the index's natural id order, which would be
        // `pages/c.md posts/a.md posts/b.md`.
        let mut idx = DocIndex::new();
        idx.insert(one_doc_dated("posts/b.md", "2025-03-01")); // newest
        idx.insert(one_doc_dated("posts/a.md", "2025-01-01")); // oldest
        idx.insert(one_doc_dated("pages/c.md", "2025-02-01"));
        idx.define_collection(crate::config::ALL, &Query::default());
        let env = build_template_tera(&cfg_without_templates(), Arc::new(idx)).unwrap();
        let out = env
            .render_str(
                "{% for d in all() %}{{ d.id }} {% endfor %}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(
            out,
            "content:posts/b.md content:pages/c.md content:posts/a.md "
        );
    }

    #[test]
    fn markup_env_does_not_register_all() {
        // `all` lists the index, which is not meaningful at body-render time (spec §11).
        let env = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        let ctx = tera::Context::new();
        assert!(env.render_str("{{ all() }}", &ctx, false).is_err());
    }

    #[test]
    fn template_env_registers_doc() {
        let env = build_template_tera(&cfg_without_templates(), one_doc_snapshot()).unwrap();
        let out = env
            .render_str(
                "{% set d = doc(id=\"posts/hello.md\") %}{{ d.output_path }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "posts/hello.html");
    }

    #[test]
    fn doc_unknown_id_renders_null_not_error() {
        // Unknown id yields `null`, so `{% if doc(...) %}` guards cleanly.
        let env = build_template_tera(&cfg_without_templates(), one_doc_snapshot()).unwrap();
        let out = env
            .render_str(
                "{% set d = doc(id=\"missing.md\") %}{% if d %}yes{% else %}no{% endif %}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "no");
    }

    #[test]
    fn doc_missing_id_argument_is_an_error() {
        let env = build_template_tera(&cfg_without_templates(), one_doc_snapshot()).unwrap();
        assert!(
            env.render_str("{{ doc() }}", &tera::Context::new(), false)
                .is_err()
        );
    }

    #[test]
    fn markup_env_does_not_register_doc() {
        // `doc` needs the full frozen index, which the markup env lacks (spec §11).
        let env = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        let ctx = tera::Context::new();
        assert!(
            env.render_str("{{ doc(id=\"posts/hello.md\") }}", &ctx, false)
                .is_err()
        );
    }

    #[test]
    fn template_env_registers_taxonomy() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        // Unknown taxonomy renders an empty map (no error).
        let out = env
            .render_str(
                "{{ taxonomy(name=\"tags\") | length }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "0");
    }

    #[test]
    fn template_env_registers_backlinks() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ 'missing.md' | backlinks | length }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "0");
    }

    #[test]
    fn template_env_registers_alternates() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ 'missing.md' | alternates | length }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "0");
    }

    #[test]
    fn template_env_registers_related() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        // Unknown doc relates to nothing — empty list, no error.
        let out = env
            .render_str(
                "{{ 'missing.md' | related | length }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "0");
    }

    #[test]
    fn markup_env_does_not_register_related() {
        // Spec §11: index-listing filters must fail on the markup env.
        let env = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        let ctx = tera::Context::new();
        assert!(
            env.render_str("{{ 'a.md' | related }}", &ctx, false)
                .is_err()
        );
    }

    /// A minimal doc at `id` dated `yyyy-mm-dd`, for the `all()` listing
    /// test (which orders by date desc).
    fn one_doc_dated(id: &str, date: &str) -> Doc {
        let date = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc();
        Doc {
            id: Id::content(id),
            output_path: PathBuf::from(id).with_extension("html"),
            date,
            ..Default::default()
        }
    }

    fn one_doc() -> Doc {
        Doc {
            id: Id::content("posts/hello.md"),
            output_path: PathBuf::from("posts/hello.html"),
            ..Default::default()
        }
    }

    fn one_doc_snapshot() -> Arc<DocIndex> {
        let mut idx = DocIndex::new();
        idx.insert(one_doc());
        Arc::new(idx)
    }

    fn one_doc_meta_snapshot() -> Arc<Vec<DocMeta>> {
        Arc::new(vec![DocMeta::from(&one_doc())])
    }

    #[test]
    fn markup_env_registers_permalink() {
        let env = build_markup_tera(&cfg_without_templates(), one_doc_meta_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ 'posts/hello.md' | permalink }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "/posts/hello.html");
    }

    #[test]
    fn template_env_registers_permalink() {
        let env = build_template_tera(&cfg_without_templates(), one_doc_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ 'posts/hello.md' | permalink }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "/posts/hello.html");
    }

    #[test]
    fn permalink_filter_errors_on_unknown_id() {
        let env = build_markup_tera(&cfg_without_templates(), one_doc_meta_snapshot()).unwrap();
        let res = env.render_str(
            "{{ 'missing.md' | permalink }}",
            &tera::Context::new(),
            false,
        );
        assert!(res.is_err());
    }

    #[test]
    fn permalink_with_site_url_and_base_path_is_absolute() {
        let env = build_template_tera(
            &cfg_with_urls(Some("https://example.com"), "/blog"),
            one_doc_snapshot(),
        )
        .unwrap();
        let out = env
            .render_str(
                "{{ 'posts/hello.md' | permalink }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "https://example.com/blog/posts/hello.html");
    }

    #[test]
    fn permalink_without_site_url_falls_back_to_root_relative() {
        let env = build_template_tera(&cfg_with_urls(None, "/blog"), one_doc_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ 'posts/hello.md' | permalink }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "/blog/posts/hello.html");
    }

    #[test]
    fn permalink_no_config_preserves_root_relative_output() {
        // Phase 9 regression: no site_url, no base_path → identical to pre-12 behavior.
        let env = build_template_tera(&cfg_without_templates(), one_doc_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ 'posts/hello.md' | permalink }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "/posts/hello.html");
    }

    #[test]
    fn link_filter_returns_root_relative_with_base_path() {
        let env = build_template_tera(
            &cfg_with_urls(Some("https://example.com"), "/blog"),
            one_doc_snapshot(),
        )
        .unwrap();
        let out = env
            .render_str(
                "{{ 'posts/hello.md' | link }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        // `link` ignores site_url entirely.
        assert_eq!(out, "/blog/posts/hello.html");
    }

    #[test]
    fn link_filter_errors_on_unknown_id() {
        let env = build_template_tera(&cfg_without_templates(), one_doc_snapshot()).unwrap();
        assert!(
            env.render_str("{{ 'missing.md' | link }}", &tera::Context::new(), false)
                .is_err()
        );
    }

    #[test]
    fn relative_url_prepends_base_path() {
        let env = build_template_tera(&cfg_with_urls(None, "/blog"), one_doc_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ 'css/site.css' | relative_url }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "/blog/css/site.css");
    }

    #[test]
    fn relative_url_handles_leading_slash_in_input() {
        let env = build_template_tera(&cfg_with_urls(None, "/blog"), one_doc_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ '/css/site.css' | relative_url }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "/blog/css/site.css");
    }

    #[test]
    fn relative_url_with_empty_base_path() {
        let env = build_template_tera(&cfg_without_templates(), one_doc_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ 'css/site.css' | relative_url }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "/css/site.css");
    }

    #[test]
    fn absolute_url_prepends_site_url_and_base_path() {
        let env = build_template_tera(
            &cfg_with_urls(Some("https://example.com"), "/blog"),
            one_doc_snapshot(),
        )
        .unwrap();
        let out = env
            .render_str(
                "{{ 'feed.xml' | absolute_url }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "https://example.com/blog/feed.xml");
    }

    #[test]
    fn absolute_url_falls_back_without_site_url() {
        let env = build_template_tera(&cfg_with_urls(None, "/blog"), one_doc_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ 'feed.xml' | absolute_url }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "/blog/feed.xml");
    }

    #[test]
    fn markup_env_registers_all_four_url_filters() {
        let env = build_markup_tera(
            &cfg_with_urls(Some("https://example.com"), "/blog"),
            one_doc_meta_snapshot(),
        )
        .unwrap();
        for body in [
            "{{ 'posts/hello.md' | permalink }}",
            "{{ 'posts/hello.md' | link }}",
            "{{ 'css/x' | relative_url }}",
            "{{ 'css/x' | absolute_url }}",
        ] {
            assert!(
                env.render_str(body, &tera::Context::new(), false).is_ok(),
                "markup env missing filter for body: {}",
                body,
            );
        }
    }

    /// Small RAII temp-dir helper for component-discovery tests. Removed on drop
    /// so test failures don't leak directories in /tmp.
    struct TempTemplatesDir(PathBuf);
    impl TempTemplatesDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "italic-tera_env-test-{}-{}",
                name,
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn cfg(&self) -> Config {
            Config {
                templates_dir: self.0.clone(),
                ..Config::default()
            }
        }
        /// Write `templates/<rel>` (parents created).
        fn write_template_file(&self, rel: &str, body: &str) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
    }
    impl Drop for TempTemplatesDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const YOUTUBE_COMPONENT: &str = "{% component youtube.embed(id: string) %}<iframe src=\"https://youtube.com/embed/{{ id }}\"></iframe>{% endcomponent youtube.embed %}";

    #[test]
    fn markup_env_expands_components_as_shortcodes() {
        // Components defined in any template file are registered globally, so a
        // Markdown body can call them with no import boilerplate (Phase 11).
        let tmp = TempTemplatesDir::new("components");
        tmp.write_template_file("components/youtube.html", YOUTUBE_COMPONENT);
        let env = build_markup_tera(&tmp.cfg(), empty_meta_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{<youtube.embed id=\"abc\" />}}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(
            out,
            "<iframe src=\"https://youtube.com/embed/abc\"></iframe>"
        );
    }

    #[test]
    fn template_env_expands_components() {
        // Same global registration on the template env.
        let tmp = TempTemplatesDir::new("template-components");
        tmp.write_template_file("components/youtube.html", YOUTUBE_COMPONENT);
        let env = build_template_tera(&tmp.cfg(), empty_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{<youtube.embed id=\"a\" />}}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "<iframe src=\"https://youtube.com/embed/a\"></iframe>");
    }

    #[test]
    fn duplicate_component_names_across_templates_fail_env_build() {
        // Two different template files defining the same component name is a
        // load-time error in Tera 2 (same-path theme/site overlays never get
        // here — overlay dedup keeps only the site's file).
        let tmp = TempTemplatesDir::new("dup-components");
        tmp.write_template_file(
            "components/a.html",
            "{% component thing() %}A{% endcomponent thing %}",
        );
        tmp.write_template_file(
            "components/b.html",
            "{% component thing() %}B{% endcomponent thing %}",
        );
        assert!(build_markup_tera(&tmp.cfg(), empty_meta_snapshot()).is_err());
    }

    /// RAII temp dir holding a `theme/` and `site/` next to each other, wired into
    /// a `Config` whose theme overlays its `templates/` beneath the site's. Used
    /// to exercise the template/component overlay (site wins per-path).
    struct TempOverlay(PathBuf);
    impl TempOverlay {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "italic-tera_env-overlay-{}-{}",
                name,
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        /// Write `templates/<rel>` under the theme (`layer = "theme"`) or the site
        /// (`layer = "site"`).
        fn write_template(&self, layer: &str, rel: &str, body: &str) {
            let path = self.0.join(layer).join("templates").join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        fn cfg(&self) -> Config {
            Config {
                templates_dir: self.0.join("site").join("templates"),
                theme: Some(self.0.join("theme")),
                ..Config::default()
            }
        }
    }
    impl Drop for TempOverlay {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn tera_extension_templates_are_loaded() {
        // `.tera` is a generic escape hatch — e.g. templating a JSON feed.
        let o = TempOverlay::new("tera-ext");
        o.write_template("site", "feed.json.tera", "{\"title\": \"hi\"}");
        let env = build_template_tera(&o.cfg(), empty_snapshot()).unwrap();
        let out = env
            .render_str(
                "{% include \"feed.json.tera\" %}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "{\"title\": \"hi\"}");
    }

    #[test]
    fn json_and_txt_templates_are_loaded_and_not_autoescaped() {
        // `.json`/`.txt` template those formats directly; like `.tera` they are
        // not in Tera's autoescape suffix list, so values render verbatim.
        let o = TempOverlay::new("json-txt");
        o.write_template("site", "feed.json", "{\"t\": \"{{ v }}\"}");
        o.write_template("site", "robots.txt", "Allow: {{ v }}");
        let env = build_template_tera(&o.cfg(), empty_snapshot()).unwrap();
        let mut ctx = tera::Context::new();
        ctx.insert("v", "a & b");
        assert_eq!(env.render("feed.json", &ctx).unwrap(), "{\"t\": \"a & b\"}");
        assert_eq!(env.render("robots.txt", &ctx).unwrap(), "Allow: a & b");
    }

    #[test]
    fn tera_extension_templates_are_not_autoescaped() {
        // Tera's autoescape suffix list is `.html`/`.htm`/`.xml`, so a `.tera`
        // template emits raw output — required for JSON, where `&`/`<`/`>`/`/`
        // must pass through verbatim rather than as HTML entities.
        let o = TempOverlay::new("tera-noescape");
        o.write_template("site", "data.tera", "{{ v }}");
        let env = build_template_tera(&o.cfg(), empty_snapshot()).unwrap();
        let mut ctx = tera::Context::new();
        ctx.insert("v", "a & b </x>");
        let out = env.render("data.tera", &ctx).unwrap();
        assert_eq!(out, "a & b </x>");
    }

    #[test]
    fn site_template_overrides_theme_template_of_same_name() {
        let o = TempOverlay::new("override");
        o.write_template("theme", "base.html", "THEME");
        o.write_template("site", "base.html", "SITE");
        let env = build_template_tera(&o.cfg(), empty_snapshot()).unwrap();
        let out = env
            .render_str("{% include \"base.html\" %}", &tera::Context::new(), false)
            .unwrap();
        assert_eq!(out, "SITE");
    }

    #[test]
    fn theme_only_template_falls_through_when_site_lacks_it() {
        let o = TempOverlay::new("fallthrough");
        // Site overrides base.html but provides no post.html; the theme's
        // post.html still loads and extends the *site's* base.html.
        o.write_template(
            "theme",
            "base.html",
            "[THEME {% block body %}{% endblock %}]",
        );
        o.write_template("site", "base.html", "[SITE {% block body %}{% endblock %}]");
        o.write_template(
            "theme",
            "post.html",
            "{% extends \"base.html\" %}{% block body %}hi{% endblock %}",
        );
        let env = build_template_tera(&o.cfg(), empty_snapshot()).unwrap();
        let out = env.render("post.html", &tera::Context::new()).unwrap();
        // Theme's post.html rendered, wrapped by the site's overriding base.html.
        assert_eq!(out, "[SITE hi]");
    }

    #[test]
    fn site_component_overrides_theme_component_of_same_path() {
        // The overlay dedups per relative path (site wins), so only the site's
        // definition of `note.show` is ever loaded — no duplicate-component
        // error, and the site's body renders.
        let o = TempOverlay::new("component-override");
        o.write_template(
            "theme",
            "components/note.html",
            "{% component note.show() %}THEME{% endcomponent note.show %}",
        );
        o.write_template(
            "site",
            "components/note.html",
            "{% component note.show() %}SITE{% endcomponent note.show %}",
        );
        let env = build_markup_tera(&o.cfg(), empty_meta_snapshot()).unwrap();
        let out = env
            .render_str("{{<note.show />}}", &tera::Context::new(), false)
            .unwrap();
        assert_eq!(out, "SITE");
    }

    #[test]
    fn truncate_words_filter_on_markup_env() {
        let env = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ 'hello world foo bar baz' | truncate_words(length=15) }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "hello world…");
    }

    #[test]
    fn truncate_words_filter_on_template_env() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ 'hello world foo bar baz' | truncate_words(length=15) }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "hello world…");
    }

    #[test]
    fn truncate_words_filter_default_length_is_250() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        // 100 chars — well under 250 — should pass through unchanged.
        let short = "a".repeat(100);
        let body = format!("{{{{ '{}' | truncate_words }}}}", short);
        let out = env.render_str(&body, &tera::Context::new(), false).unwrap();
        assert_eq!(out, short);
    }

    #[test]
    fn truncate_words_composes_with_striptags() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        let out = env
            .render_str(
                "{{ '<p>hello world foo bar baz</p>' | striptags | truncate_words(length=15) }}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert_eq!(out, "hello world…");
    }

    // Tera has no inline map-literal syntax, so entries tests seed the map
    // through the render context.
    fn ctx_with_map() -> tera::Context {
        let mut ctx = tera::Context::new();
        let map: HashMap<&str, i32> = [("b", 2), ("a", 1), ("c", 3)].into_iter().collect();
        ctx.insert("m", &map);
        ctx
    }

    #[test]
    fn entries_sorts_map_by_key_ascending_by_default() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        let out = env
            .render_str(
                "{% for e in m | entries %}{{ e.key }}={{ e.value }} {% endfor %}",
                &ctx_with_map(),
                false,
            )
            .unwrap();
        assert_eq!(out, "a=1 b=2 c=3 ");
    }

    #[test]
    fn entries_desc_reverses_key_order() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        let out = env
            .render_str(
                "{% for e in m | entries(sort=\"desc\") %}{{ e.key }} {% endfor %}",
                &ctx_with_map(),
                false,
            )
            .unwrap();
        assert_eq!(out, "c b a ");
    }

    #[test]
    fn entries_is_registered_on_markup_env() {
        // Both envs get `entries` — it is pure data shaping, like the text filters.
        let env = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        let out = env
            .render_str(
                "{% for e in m | entries %}{{ e.key }} {% endfor %}",
                &ctx_with_map(),
                false,
            )
            .unwrap();
        assert_eq!(out, "a b c ");
    }

    #[test]
    fn entries_rejects_non_map_input() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        assert!(
            env.render_str("{{ [1, 2, 3] | entries }}", &tera::Context::new(), false)
                .is_err()
        );
    }

    #[test]
    fn entries_rejects_unknown_sort_direction() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        assert!(
            env.render_str(
                "{{ m | entries(sort=\"sideways\") }}",
                &ctx_with_map(),
                false
            )
            .is_err()
        );
    }

    #[test]
    fn markdown_block_filter_on_markup_env() {
        let env = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        let out = env
            .render_str(
                "{% filter markdown %}# Hi{% endfilter %}",
                &tera::Context::new(),
                false,
            )
            .unwrap();
        assert!(out.contains("<h1>"), "expected an <h1>, got: {out}");
    }

    #[test]
    fn markdown_pipe_filter_on_template_env() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        let out = env
            .render_str("{{ \"*hi*\" | markdown }}", &tera::Context::new(), false)
            .unwrap();
        assert!(
            out.contains("<em>hi</em>"),
            "expected <em>hi</em>, got: {out}"
        );
    }

    #[test]
    fn markdown_filter_registered_on_both_envs() {
        let markup = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        assert!(
            markup
                .render_str("{{ \"*x*\" | markdown }}", &tera::Context::new(), false)
                .is_ok()
        );
        let template = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        assert!(
            template
                .render_str("{{ \"*x*\" | markdown }}", &tera::Context::new(), false)
                .is_ok()
        );
    }

    #[test]
    fn dir_function_registered_on_both_envs() {
        let markup = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        assert_eq!(
            markup
                .render_str("{{ dir(path=\"a/b/c.md\") }}", &tera::Context::new(), false)
                .unwrap(),
            "a/b"
        );
        let template = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        assert_eq!(
            template
                .render_str("{{ dir(path=\"a/b/c.md\") }}", &tera::Context::new(), false)
                .unwrap(),
            "a/b"
        );
    }

    #[test]
    fn filter_in_dir_registered_on_both_envs() {
        // Pure data shaping, so — like `dirtree` — it lands on both envs.
        let body = "{{ [] | filter_in_dir(dir=\"foo\") | length }}";
        let markup = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        assert_eq!(
            markup
                .render_str(body, &tera::Context::new(), false)
                .unwrap(),
            "0"
        );
        let template = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        assert_eq!(
            template
                .render_str(body, &tera::Context::new(), false)
                .unwrap(),
            "0"
        );
    }

    #[test]
    fn filter_by_id_registered_on_both_envs() {
        // Pure data shaping, so — like `filter_in_dir` — it lands on both envs.
        let body = "{{ [] | filter_by_id(path=\"posts/**\") | length }}";
        let markup = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        assert_eq!(
            markup
                .render_str(body, &tera::Context::new(), false)
                .unwrap(),
            "0"
        );
        let template = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        assert_eq!(
            template
                .render_str(body, &tera::Context::new(), false)
                .unwrap(),
            "0"
        );
    }

    #[test]
    fn omit_docs_registered_on_both_envs() {
        let body = "{{ [] | omit_docs(omit=[]) | length }}";
        let markup = build_markup_tera(&cfg_without_templates(), empty_meta_snapshot()).unwrap();
        assert_eq!(
            markup
                .render_str(body, &tera::Context::new(), false)
                .unwrap(),
            "0"
        );
        let template = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        assert_eq!(
            template
                .render_str(body, &tera::Context::new(), false)
                .unwrap(),
            "0"
        );
    }

    #[test]
    fn markdown_filter_rejects_non_string_input() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        assert!(
            env.render_str("{{ 5 | markdown }}", &tera::Context::new(), false)
                .is_err()
        );
    }

    #[test]
    fn calling_unknown_component_is_an_error() {
        let env = build_template_tera(&cfg_without_templates(), empty_snapshot()).unwrap();
        assert!(
            env.render_str("{{<nope.nothing />}}", &tera::Context::new(), false)
                .is_err()
        );
    }
}
