# Similarity, keywords & embeddings

Italic gives every authored page a **similarity vector** built from its words,
its taxonomy terms and its place in the link graph. Four template filters read
it:

| Filter | Returns | Use |
|--------|---------|-----|
| [`related`](doc-list-filters.md#related--pages-related-to-this-page) | pages, most similar first | "Related" lists |
| [`similarity`](doc-list-filters.md#similarity--how-alike-two-pages-are) | a number from 0 to 1 | how alike two pages are |
| [`keywords`](doc-list-filters.md#keywords--a-pages-most-distinctive-words) | words | labels, `<meta name="keywords">`, topic hints |
| [`lsa_embedding`](doc-list-filters.md#lsa_embedding--a-pages-position-in-topic-space) | a list of numbers | client-side clustering, maps, search |

All four work only in layouts and archives (the template phase), never inside
a Markdown body. They cover authored pages (`content/`), not archive pages.

## What goes into the vector

A page's vector has one part (a **block**) per signal:

- **`text`** — the page's words: its title (counted 3×), its front-matter
  `summary` (2×) and its rendered body. Words are lowercased; words shorter
  than 3 letters and numbers are dropped; the rest are stemmed so `system`,
  `systems` and `systemic` count as one word (see [Languages](#languages)).
  Each word is weighted by TF-IDF: frequent in this page, rare across the site.
  There is no stopword list: a word on nearly every page (`the`, `and`) gets
  almost no weight from its inverse document frequency. On sites with 50 or
  more pages, words found on more than half of them are dropped outright —
  they barely move scores but would dominate the work of ranking.
- **Each taxonomy** (`tags`, …) — the page's term slugs, rarer terms weighing
  more. A tag `systems` and the word "systems" are separate features.
- **`links`** — the page itself plus the pages it links to. Two pages share a
  link feature when one links to the other (in either direction) or both link
  to the same page.

Each block is normalized on its own, then the blocks are mixed by the
[`related.weights`](related.md#configuring-weights) in `config.yaml`: a weight is
that signal's share of the score. With the default equal weights on `tags`,
`links` and `text`, each counts for a third.

The similarity of two pages is the weighted average of their per-block cosine
similarities. A page with no tags scores 0 on the tags share rather than
having its other signals scaled up — so `page.id | similarity(to=page.id)` is
below 1 for a page missing a signal.

## Languages

Stemming follows the page's language: its `lang:` front matter, else
`site.lang` in `config.yaml`, else English. Codes are ISO 639-1 (`fr`; a region
like `fr-CA` is ignored). Snowball stemmers are built in for Arabic (`ar`),
Danish (`da`), Dutch (`nl`), English (`en`), Finnish (`fi`), French (`fr`),
German (`de`), Greek (`el`), Hungarian (`hu`), Italian (`it`), Norwegian
(`no`, `nb`, `nn`), Portuguese (`pt`), Romanian (`ro`), Russian (`ru`),
Spanish (`es`), Swedish (`sv`), Tamil (`ta`) and Turkish (`tr`).

Any other code leaves that page's words unstemmed, which still works for
languages written with spaces between words. Languages written without spaces
(Chinese, Japanese, Thai) aren't split into words, so their text signal is
weak; tags and links still apply.

## Keywords

`page.id | keywords(limit=5)` returns the page's highest-weighted words —
distinctive to it, not merely frequent. Each stem is shown as its most common
spelling on the site ("systems", not "system"). Below 50 pages, IDF has
little to go on and the common-word cutoff doesn't apply, so common words can
still slip in.

## Embeddings (LSA)

`page.id | lsa_embedding(dims=16)` places the page in a small "topic space"
using **latent semantic analysis**: the matrix of every page's vector is
reduced to its strongest `dims` directions (a truncated singular value
decomposition), so pages that share patterns of words, tags and links land
near each other even when they share few exact words. Vectors are centered
and unit length — compare two with a dot product (cosine). Numbers are
rounded to 4 decimals, and the result is identical on every build of the
same content, so committed or deployed output doesn't churn.

`dims` is clamped to between 1 and the number of pages (at most 128). More
dimensions keep finer distinctions; 2 gives x/y coordinates for a rough map.

LSA is lexical: it knows which words co-occur on your site, not what words
mean, so it's noisy on a small site. Its name says its method so other kinds
of embedding can sit beside it later.

Put embeddings in a JSON [archive](archives.md) for client-side use — clusters
(k-means), nearest neighbors, or a starting layout:

```jinja
---
kind: collection
collection: notes
permalink: /notes/index.json
---
{ {% for n in pagination.items %}
  {{ n.id | link | json_encode() }}: {
    "title": {{ n.title | json_encode() }},
    "keywords": {{ n.id | keywords(limit=5) | json_encode() }},
    "embedding": {{ n.id | lsa_embedding(dims=16) | json_encode() }}
  }{% if not loop.last %},{% endif %}
{% endfor %} }
```

## See also

- [Related pages](related.md) — the weights, and how `related` ranks
- [Doc-list filters](doc-list-filters.md) — every filter's kwargs
- [Configuration: `site.lang`](config.md#site)
