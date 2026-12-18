# Content model

Every file in `content/` with a recognized extension becomes a **document** —
the unit everything else operates on. Collections query documents, taxonomies
group them, templates render them, archives list them.

## `id`: a document's identity

A document's **`id`** is a URI-style `scheme:path`. For an authored document
the scheme is `content` and the path is relative to `content/`, e.g.
`content:posts/hello.md`. It is the canonical identity used everywhere:

- `doc(id="about.md")` looks a document up by it.
- `omit=[page.id]` excludes documents from listings by it.
- The URL filters (`| link`, `| permalink`) resolve it to the document's
  rendered location.
- Collection `path:` globs match against it.

Ids always print with their scheme (`page.id` is `content:posts/hello.md`),
but anywhere you *write* an id a bare path means `content:`, so
`doc(id="about.md")` and `doc(id="content:about.md")` are the same lookup. An
unrecognized scheme is an error:

```text
unknown id scheme 'archives' in 'archives:x.json'
```

Distinct from `id` is the **output path** — where the document renders.
By default the output path mirrors the `id` with an `.html` extension; a
[`permalink:`](permalinks.md) changes the output path but never the `id`.

## Three content types

| Type | Frontmatter | Body |
|------|-------------|------|
| `.md` | Optional YAML block | Markdown → rendered to HTML |
| `.html` | Optional YAML block | Raw HTML → passed through |
| `.yaml` | The whole file | `content:` field rendered as HTML |

`.md` and `.html` use the conventional `---`-delimited frontmatter block. A
`.yaml` document is *all* frontmatter — useful for data-heavy pages — with the
optional `content:` string field as its body.

Frontmatter is *uplifted* into typed fields (`page.title`, `page.date`,
`page.terms`, …) with everything else preserved verbatim on `page.data`; dates
fall back to file timestamps. The key-by-key rules are in the
[frontmatter reference](frontmatter.md), and a collection's
[`defaults:`](config.md#defaults) fills any key its members didn't set.

## Documents vs. archive pages

Archive templates in `archives/` generate *view pages* — paginated listings,
feeds, sitemaps — from collections and taxonomies. View pages join the index
under the `archive:` scheme (`archive:<output path>`), so `doc(id=…)` and the
URL filters find them, but listings don't: collections match `content:` unless
their `path` names `archive:`, and taxonomies and backlinks only ever hold
`content:` docs, so a tag page can't tag itself and an archive body's wikilinks
aren't counted as backlinks. See [Archives](archives.md#how-archives-fit-the-pipeline).

## See also

- [The build pipeline](build-pipeline.md) — how documents flow to output
- [Authoring](authoring.md) — writing the files themselves
