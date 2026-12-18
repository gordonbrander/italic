use crate::build::Output;
use crate::config::Config;
use crate::doc::Doc;
use crate::doc_index::DocIndex;
use crate::site_data::SiteData;
use crate::tera_env::build_template_env;
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::sync::Arc;
use tera::Tera;

/// Render every doc in the frozen index — authored and archive pages alike —
/// into its final output, returning [`Output`]s for
/// [`write::run`](super::write::run). Rendering is read-only, so no clone of
/// the corpus is needed.
///
/// Outputs are ordered `content:` before `archive:` so that, with
/// first-writer-wins, an authored page beats an archive page on the same
/// output path.
pub fn run(config: &Config, site_data: &SiteData, index: &Arc<DocIndex>) -> Result<Vec<Output>> {
    let env = build_template_env(config, index.clone())?;

    // `Tera::render` takes `&self`, so the env is shared across Rayon workers by
    // reference. Each doc renders independently into its own output.
    let mut outputs: Vec<Output> = index
        .par_docs()
        .map(|doc| render(&env, site_data, doc))
        .collect::<Result<Vec<_>>>()?;
    outputs.sort_by_key(|o| o.id.scheme);
    Ok(outputs)
}

/// Render one doc to an [`Output`]. A doc with no `template` keeps its
/// markup-phase content verbatim; otherwise its template is rendered with the
/// doc as `page` (plus `pagination`/`term` for archive pages).
fn render(env: &Tera, site_data: &SiteData, doc: &Doc) -> Result<Output> {
    let Some(template_name) = doc.template.as_deref() else {
        return Ok(Output {
            output_path: doc.output_path.clone(),
            content: doc.content.clone(),
            id: doc.id.clone(),
        });
    };

    let mut ctx = tera::Context::new();
    ctx.insert("page", doc);
    ctx.insert("site", &site_data.site);
    ctx.insert("data", &site_data.data);
    if let Some(pagination) = doc.data.get("pagination") {
        ctx.insert("pagination", pagination);
    }
    if let Some(term) = doc.data.get("term") {
        ctx.insert("term", term);
    }
    if let Some(source) = doc.data.get("source") {
        ctx.insert("source", source);
    }
    let content = env
        .render(template_name, &ctx)
        .with_context(|| format!("rendering template `{}` for {}", template_name, doc.id))?;
    Ok(Output {
        output_path: doc.output_path.clone(),
        content,
        id: doc.id.clone(),
    })
}
