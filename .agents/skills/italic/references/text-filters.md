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

## `pick` — deterministic choice from a list

Picks one of `options` based on the input string, so the same input always
gets the same option — e.g. a color per note title. Options can be any value
(strings, numbers, maps).

| Kwarg | Default | Meaning |
|-------|---------|---------|
| `options` | required | The list to choose from. Must not be empty. |

```jinja
<div class="card" style="--accent: {{ page.title | pick(options=["tomato", "gold", "teal"]) }}">
```

The input must be a string; format other values first
(`page.date | date(format="%Y-%m-%d") | pick(options=…)`). The choice is the
same on every build, but may change when italic upgrades Rust or its `rand`
dependency — fine for decoration, not for anything that must never move.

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
