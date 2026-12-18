# Archives, feeds & sitemaps

An **archive** is a template in `archives/` that generates output pages from a
collection or taxonomy: paginated blog listings, tag pages, RSS feeds,
sitemaps, per-note JSON. One archive template can emit one page, a paginated
series, or a whole family of pages (one per tag, or one per doc).

## Collection archives

`kind: collection` paginates a named collection. Example `archives/blog.html`:

```yaml
---
kind: collection
collection: posts
permalink: /blog/
per_page: 10
---
{% for post in pagination.items %}
  <a href="{{ post.id | permalink }}">{{ post.title }}</a>
{% endfor %}
```

The body renders once per page with a `pagination` context. Page 1 lands at
the `permalink`; pages ≥ 2 get `page/N/` appended automatically
(`/blog/` → `/blog/page/2/`).

With no `template:` key, the rendered body **is** the final output — same rule
as documents. Add `template: some-layout.html` to wrap the archive body in a
layout (the layout sees the same `pagination`/`term` context).

## Taxonomy archives

`kind: taxonomy` emits one (optionally paginated) page-set per term. `:term`
in the permalink is the term's slug, and the body receives a `term` object
(`slug`, `text`):

```yaml
---
kind: taxonomy
taxonomy: tags
permalink: /tags/:term/
---
<h1>{{ term.text }}</h1>
{% for post in pagination.items %}
  <a href="{{ post.id | permalink }}">{{ post.title }}</a>
{% endfor %}
```

## Doc archives

`kind: doc` emits **one page per doc** in a named collection — another format
of each doc, like a JSON twin of every note. `:slug`, `:yyyy`, `:mm` and `:dd`
in the permalink expand against that doc (its file stem and date). Each page
copies the doc's `title`, `summary`, `date`, `updated` and `terms`, and sets
`page.canonical` to the doc's `id`:

```yaml
---
kind: doc
collection: notes
permalink: /notes/:slug.json
---
{% set note = doc(id=page.canonical) %}
{
  "title": {{ page.title | json_encode() }},
  "url": {{ page.canonical | permalink | json_encode() }},
  "html": {{ note.content | json_encode() }}
}
```

`page` is the page being emitted: `page.output_path` is the JSON file,
`page.id` is `archive:notes/<slug>.json`, and `page.data` holds the archive's
frontmatter. Reach the rest of the source doc (its rendered `content`, its
`page.data`) with `doc(id=page.canonical)`.

Because the JSON is the archive body, it is also the archive page's `content`,
so any layout can embed it — e.g. an index of every note's JSON:

```jinja
{% set n = doc(id="archive:notes/hello.json") %}
<script type="application/json">{{ n.content | safe }}</script>
```

(Or loop over a collection with `path: "archive:notes/*.json"`. A note body
containing `</script>` would end the tag early: escape it with
`| replace(from="</", to="<\\/")`.)

Going the other way, the source doc's layout can link its alternates with the
[`alternates`](doc-list-filters.md#alternates--other-renderings-of-this-page)
filter:

```jinja
{% for alt in page.id | alternates %}
  <link rel="alternate" href="{{ alt.id | link }}">
{% endfor %}
```

`limit:` caps how many docs get a page (in the collection's order). `per_page:`
and `query:` are errors here: there is nothing to paginate, and filtering
belongs in the collection's own definition in `config.yaml`.

Archive bodies render after the index is complete, so `doc()`, `collection()`,
`taxonomy()`, `backlinks`, `related` and `alternates` all work in them, as in
templates. They see only source documents, though: archive pages join the
index after every archive has run, so a body can't read another archive's
output (`doc(id="archive:…")` fails there — use it in a layout).

## Scoping a taxonomy archive with `query:`

A taxonomy is global: a term aggregates docs from *every* path, so by default a
`tags` archive lists everything tagged `rust` regardless of where it lives. To
scope an archive to one section — say, a `/posts/tags/:term/` page-set that only
covers `posts/**` — add a `query:` sub-mapping. It takes the same
`path` / `order_by` / `sort` / `omit` keys as a collection
[query](config.md#collections), and is applied per term, just before
pagination:

```yaml
---
kind: taxonomy
taxonomy: tags
permalink: /posts/tags/:term/
query:
  path: "posts/**"   # only docs under posts/ count toward each term
  order_by: title
  sort: asc
---
<h1>{{ term.text }}</h1>
{% for post in pagination.items %}
  <a href="{{ post.id | permalink }}">{{ post.title }}</a>
{% endfor %}
```

A term whose docs are *all* filtered out emits no page, so a tag used only outside
`posts/**` simply doesn't appear. `query:` is taxonomy-only — on a
`kind: collection` archive it's an error, since a collection archive already draws
from its named collection's query; define the filtered collection in `config.yaml`
instead. The render-phase counterpart for one-off scoping inside a template is the
[`filter_by_id`](doc-list-filters.md#filter_by_id--keep-docs-matching-a-path-glob)
filter.

## Capping with `limit`

`limit:` caps how many items an archive covers — useful since an archive
references a collection by name and can't pass render-time arguments:

```yaml
---
kind: collection
collection: posts
permalink: /blog/
limit: 100      # paginate at most the first 100 items…
per_page: 10    # …10 per page → 10 pages
---
{% for post in pagination.items %}
  <a href="{{ post.id | permalink }}">{{ post.title }}</a>
{% endfor %}
```

`limit` and `per_page` compose: `limit` caps the item set, then `per_page`
splits the capped set into pages. For a collection archive `limit` caps the
total; for a taxonomy archive it caps items *per term*. "First N" follows the
collection's query order, or date-descending for a taxonomy.

## The `pagination` context

| Field | Meaning |
|-------|---------|
| `pagination.items` | The docs on this page. |
| `pagination.current` | Current page number (1-indexed). |
| `pagination.total` | Total number of pages. |
| `pagination.prev_url` | Previous page's URL; unset on the first page. |
| `pagination.next_url` | Next page's URL; unset on the last page. |

Because the URLs are unset (not empty) at the ends, prev/next navigation only
renders when there's somewhere to go:

```html
<nav class="pagination">
  {% if pagination.prev_url %}<a href="{{ pagination.prev_url }}">← Previous</a>{% endif %}
  <span>Page {{ pagination.current }} of {{ pagination.total }}</span>
  {% if pagination.next_url %}<a href="{{ pagination.next_url }}">Next →</a>{% endif %}
</nav>
```

## Built-in feeds and sitemap

italic generates a sitemap and RSS feeds automatically — you don't have to write
any archive for them. By default it emits `/sitemap.xml` over every doc and
`/feed/all.xml`, configurable with the [`sitemap`](config.md#sitemap)
and [`feed`](config.md#feed) config keys (each can name other
collections or be disabled). To customize the markup, drop a disk archive at the
same path — `archives/sitemap.xml` or `archives/feed/<name>.xml` shadows the
built-in, and is an ordinary collection archive like the ones above.

**Verify:** `italic build`, then check the emitted tree — e.g.
`ls public/blog/ public/tags/ public/feed/` should show `index.html`,
one directory per term, and `<collection>.xml` respectively.

## How archives fit the pipeline

Archives read only the classification of source content — never each other's
output — so they are order-independent and run in parallel.

Once every archive has run, its pages join the doc index under an `archive:` id
(`archive:` + output path, e.g. `archive:tags/rust/index.html`), so templates
can reach them like any doc: `doc(id="archive:posts/a.json")`,
`"archive:posts/a.json" | link`, or a collection whose `path` is an
`archive:` glob (see [collections](collections.md#query-keys)). They stay out
of ordinary listings — `all()`, bare-glob collections, taxonomies, feeds, and
sitemaps list only authored docs. If an authored page and an archive page
render to the same output path, the authored page wins. See
[the build pipeline](build-pipeline.md).

## See also

- [Frontmatter reference: archive keys](frontmatter.md#archive-keys)
- [Collections](collections.md) · [Taxonomies](taxonomies.md)
- [Permalinks](permalinks.md)
