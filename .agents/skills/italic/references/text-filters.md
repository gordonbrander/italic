# Text filters

All of these work in **both phases**.

## `truncate_words` — word-aware truncation

Truncates at the last whitespace that fits, appending `…` when it cuts.
Unlike Tera's built-in `truncate`, it never splits a word. Pair with
`striptags` to summarize HTML.

| Kwarg | Default | Meaning |
|-------|---------|---------|
| `length` | `250` | Max length before truncation. |

```jinja
{{ page.content | striptags | truncate_words(length=140) }}
```

## `reading_time` — estimated reading time

Estimates from a character count of the tag-stripped text (~1000 characters
per minute); returns a string like `4 min read`, minimum `1 min read`.

```jinja
{{ page.content | reading_time }}
```

## `choice` — one element of a list

Picks one element of a list. With a `seed`, the same seed always picks the
same element — e.g. a color per note title. Without one, it picks at random
on each render. The sibling of `shuffle(seed=…)`.

| Kwarg | Default | Meaning |
|-------|---------|---------|
| `seed` | none — random | String that fixes the choice. |

```jinja
{% set colors = ["tomato", "gold", "teal"] %}
<div class="card" style="--accent: {{ colors | choice(seed=page.title) }}">
```

Format a non-string seed first (`seed=page.date | date(format="%Y-%m-%d")`).
A seeded choice is the same on every build, but may change when italic
upgrades Rust or its `rand` dependency — fine for decoration, not for anything
that must never move. An empty list is an error.

## `markdown` — render Markdown to HTML

Renders a Markdown string with the same renderer as document bodies
(GitHub-flavored, syntax-highlighted fences). Output is marked safe.
Wikilinks and `#hashtags` are **not** processed by this filter.

```jinja
{{ page.data.blurb | markdown }}

{% filter markdown %}
Some *Markdown*, a [link](https://example.com), and a `code` span.
{% endfilter %}
```
