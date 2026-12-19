# Doc-list filters — sorting, scoping, and pruning lists of docs

`backlinks`, `related`, and `alternates` read the doc index, so they are
**template-phase only**; the rest work in both phases (see
[context](template-context.md#the-two-phases)).

## `backlinks` — pages that link to this one

Pipe an `id`; returns the docs whose wikilinks resolve to it.

| Kwarg | Default | Meaning |
|-------|---------|---------|
| `order_by` | `date` | `title` \| `date` \| `updated`. |
| `sort` | `desc` | `asc` \| `desc`. |
| `omit` | `[]` | `id`s to exclude (e.g. `omit=[page.id]` drops a self-link). |
| `limit` | unlimited | Max items. |

```jinja
{% for src in page.id | backlinks(order_by="title", sort="asc") %}
  <li>{{ src.title }}</li>
{% endfor %}
```

## `related` — pages related to this page

Pipe an `id`; returns the most related pages, best-match first, by
[similarity](similarity.md) of text, taxonomies and links, mixed by the
weights configured under [`related:`](related.md). The page is always
excluded from its own results; ties break by `date` descending, then
`id`.

| Kwarg | Default | Meaning |
|-------|---------|---------|
| `limit` | unlimited | Max items. |
| `omit` | `[]` | `id`s to exclude. |

```jinja
{% for doc in page.id | related(limit=5) %}
  <li><a href="{{ doc.id | link }}">{{ doc.title }}</a></li>
{% endfor %}
```

## `keywords` — a page's most distinctive words

Pipe an `id`; returns the page's highest TF-IDF words, most distinctive first
(see [Similarity](similarity.md#keywords)). An unknown `id` returns `[]`.

| Kwarg | Default | Meaning |
|-------|---------|---------|
| `limit` | `10` | Max words. |

```jinja
<meta name="keywords" content="{{ page.id | keywords(limit=5) | join(sep=", ") }}">
```

## `similarity` — how alike two pages are

Pipe an `id`; returns the cosine similarity, 0–1, between it and the `to`
page, mixing text, taxonomies and links by the [`related`](related.md) weights —
the same score `related` ranks by. An unknown `id` returns `0`.

| Kwarg | Default | Meaning |
|-------|---------|---------|
| `to` | required | The other page's `id`. |

```jinja
{{ page.id | similarity(to="notes/pace-layers.md") | round(precision=2) }}
```

## `lsa_embedding` — a page's position in topic space

Pipe an `id`; returns its latent semantic analysis vector: `dims` numbers,
unit length, rounded to 4 decimals, stable across builds (see
[Similarity](similarity.md#embeddings-lsa)). An unknown `id` returns `[]`.

| Kwarg | Default | Meaning |
|-------|---------|---------|
| `dims` | `16` | Dimensions, clamped to 1…min(pages, 128). |

```jinja
"embedding": {{ n.id | lsa_embedding(dims=16) | json_encode() }}
```

## `alternates` — other renderings of this page

Pipe an `id`; returns the docs whose [`page.canonical`](template-context.md)
is that id, sorted by `id`. A [doc archive](archives.md#doc-archives)
sets `canonical` on every page it emits, so a note can link its JSON twin:

```jinja
{% for alt in page.id | alternates %}
  <link rel="alternate" href="{{ alt.id | link }}">
{% endfor %}
```

## `entries` — iterate a map in key order

Turns a map into an array of `{key, value}` objects sorted by key (Tera's
`sort` only takes arrays). `sort` is `asc` (default) or `desc`.

```jinja
{% for entry in taxonomy(name="tags") | entries(sort="desc") %}
  {{ entry.key }}: {{ entry.value | length }}
{% endfor %}
```

## `dirtree` — fold docs into a directory tree

Groups an array of docs by output path and returns the content root's children
as a tree. Each node has `name` (path segment), `path` (accumulated output
path), and `kind`: directories (`"dir"`) carry `children`; files (`"file"`)
carry the original `doc`. Children sort by `name`. Walk it with a recursive
[component](components.md):

```jinja
{% component tree(nodes) %}
<ul>
  {% for n in nodes %}
    {% if n.kind == "dir" %}
      <li>{{ n.name }}{{<tree nodes={n.children} />}}</li>
    {% else %}
      <li><a href="{{ n.doc.id | link }}">{{ n.doc.title }}</a></li>
    {% endif %}
  {% endfor %}
</ul>
{% endcomponent tree %}

{{<tree nodes={collection(name="posts") | dirtree} />}}
```

## `filter_in_dir` — keep docs in one directory

Keeps only the docs whose `id` is an **immediate** child of `dir` (nested
subdirectories excluded), sorted by `id`.

| Kwarg | Required | Meaning |
|-------|----------|---------|
| `dir` | yes | A literal directory; `""` for top-level docs. Not auto-derived from a file path — wrap one with `dir(...)`. |
| `omit` | no | `id`s to exclude. |

```jinja
{% set siblings = collection(name="all")
     | filter_in_dir(dir=dir(path=page.id), omit=[page.id]) %}
```

## `filter_by_id` — keep docs matching a path glob

Keeps only the docs whose `id` matches `path`, a glob with the same
semantics as a collection [query](collections.md): `literal_separator` is on,
so `posts/*.md` stays within one directory while `posts/**` descends. Unlike
`filter_in_dir`, it **preserves input order** — it filters, never re-sorts.

A taxonomy term is global (it aggregates docs from every path), so this is how
you scope a shared tag to one section at render time (build-phase equivalent:
an archive's [`query:`](archives.md#scoping-a-taxonomy-archive-with-query)):

| Kwarg | Required | Meaning |
|-------|----------|---------|
| `path` | yes | A glob matched against each doc's `id`. |
| `omit` | no | `id`s to exclude. |

```jinja
{% set posts = taxonomy(name="tags")["rust"] | filter_by_id(path="posts/**") %}
```

## `omit_docs` — drop docs from a list by `id`

Removes docs whose `id` appears in `omit`, preserving input order. The
general-purpose complement to the `omit` kwargs built into `collection`,
`backlinks`, `related`, and `filter_in_dir`.

| Kwarg | Required | Meaning |
|-------|----------|---------|
| `omit` | yes | Array of `id` strings; an empty array is a passthrough. |

```jinja
{% set others = collection(name="all") | omit_docs(omit=[page.id]) %}
```

## See also

- [Template functions](template-functions.md) — where the lists come from
- [Related pages](related.md) — how relatedness is scored and weighted
