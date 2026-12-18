# Related pages

This page covers the `related` filter: how relatedness is scored, the
`related.weights` config, and its kwargs. It works with zero configuration and
gets sharper as you add tags and links.

## How relatedness is computed

Two pages are related in proportion to their **similarity** — the cosine of
their [similarity vectors](similarity.md), which mix three kinds of signal
(namespaces):

- **`text`** — shared words, TF-IDF weighted: the title and front-matter
  summary count extra, and words rare across the site count more than common
  ones. Stemmed, so `system` and `systems` match.
- **Taxonomies** — shared terms (two notes tagged `phenomenology`), rarer terms
  counting more.
- **`links`** — the whole wikilink graph, in both directions. Broader than the
  `backlinks` filter (incoming links only): pages are linked-related when
  - one page links to the other (an outbound link), *or*
  - one page is linked to by the other (a backlink), *or*
  - both pages link to the same third page (a shared reference).

All three are symmetric: if A is related to B, B is related to A by the same
score. Because the score is a cosine, a page with many tags or links isn't
favored for having many; what counts is how much of each page's signal is
shared. A direct link outranks a shared reference.

## Configuring weights

Each namespace carries a weight under `related:` in `config.yaml`. A weight is
that signal's share of the score (`weight / sum of weights`), so only the
ratios matter:

```yaml
related:
  weights:
    tags: 2.0      # a taxonomy: shared tags
    series: 1.0    # any declared taxonomy can be weighted
    links: 1.0     # the whole link graph (both directions)
    text: 1.0      # the pages' words
```

`weights` is the only key — the entire `related:` block is optional. With no
block, every declared taxonomy, `links` and `text` get equal weight, so it works
zero-config: relating by words and links from day one, and by `tags` (and any
other taxonomy) once you declare it. Leave a namespace out (or weight it `0`)
to ignore that signal. `links` and `text` are reserved names: a taxonomy
called `links` or `text` can't be weighted here. Leaving a stale `limit:` in
the block is an error pointing you to the filter argument that replaced it.

The same weights drive [`similarity`](similarity.md) and
[`lsa_embedding`](similarity.md#embeddings-lsa), so all three agree.

## Rendering related pages

Use the `related` filter in a layout:

```jinja
<h2>Related</h2>
<ul>
{% for doc in page.id | related(limit=5) %}
  <li><a href="{{ doc.id | link }}">{{ doc.title }}</a></li>
{% endfor %}
</ul>
```

Results are ranked best-match first; a page is never related to itself; ties
break by date (newest first) then `id`. `limit` and `omit` are per-call
filter arguments — see the
[template reference](doc-list-filters.md#related--pages-related-to-this-page).

## Tuning tips

- Weight taxonomies you curate deliberately (a hand-assigned `series`) above
  high-volume ones (free-form `tags`).
- If hashtags are enabled, casual inline `#tags` flow into the `tags`
  namespace too — lower its weight if that adds noise.
- The `links` namespace rewards densely interlinked notes; in a sparsely
  linked vault, `text` and taxonomies do most of the work.
- On a small site, `text` can relate pages through common words; lower its
  weight if Related lists look loose.

## See also

- [Wikilinks & backlinks](wikilinks.md) — where the link graph comes from
- [Taxonomies & hashtags](taxonomies.md)
- [Similarity, keywords & embeddings](similarity.md)
- [Configuration reference: related](config.md#related)
