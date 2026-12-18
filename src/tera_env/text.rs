//! General-purpose text-shaping filters, registered on both envs.
//!
//! - `truncate_words` — `text | truncate_words(length=N)`. Truncates at the
//!   last whitespace that fits, appending `…` when truncation happens. Default
//!   length is 250. Complements `striptags`, which strips HTML, and Tera's
//!   built-in `truncate`, which is not word-aware.
//! - `reading_time` — `page.content | reading_time`. Estimated reading time
//!   as `"N min read"`, from a simple character count of the tag-stripped text.
//! - `pick` — `page.title | pick(options=[...])`. Deterministically picks one
//!   of `options` for the input string (e.g. a color per title), seeded the
//!   same way as tera-contrib's `get_random(seed=…)`.

use crate::html;
use rand::{RngExt, SeedableRng, rngs::StdRng};
use std::hash::{DefaultHasher, Hash, Hasher};
use tera::{Kwargs, State, Tera, TeraResult, Value};

/// Reading speed for `reading_time`: ≈200 words/minute × 5 chars/word.
const CHARS_PER_MINUTE: usize = 1000;

pub fn register(env: &mut Tera) {
    env.register_filter(
        "truncate_words",
        |text: &str, kwargs: Kwargs, _: &State| -> TeraResult<String> {
            let length = kwargs.get::<usize>("length")?.unwrap_or(250);
            Ok(html::truncate_words(text, length))
        },
    );

    env.register_filter(
        "reading_time",
        |text: &str, _: Kwargs, _: &State| -> TeraResult<String> {
            let chars = html::strip_tags(text).chars().count();
            let minutes = chars.div_ceil(CHARS_PER_MINUTE).max(1);
            Ok(format!("{} min read", minutes))
        },
    );

    env.register_filter(
        "pick",
        |input: &str, kwargs: Kwargs, _: &State| -> TeraResult<Value> {
            let options = kwargs.must_get::<Vec<Value>>("options")?;
            if options.is_empty() {
                return Err(tera::Error::message("pick: `options` must not be empty"));
            }
            Ok(options[pick_index(input, options.len())].clone())
        },
    );
}

/// Index in `0..len` chosen by `input`: `DefaultHasher` seeds a `StdRng`, as
/// tera-contrib's seeded `get_random` does. Same input, same index, on every
/// build of the same binary (not guaranteed across Rust/`rand` upgrades).
fn pick_index(input: &str, len: usize) -> usize {
    let mut h = DefaultHasher::new();
    input.hash(&mut h);
    StdRng::seed_from_u64(h.finish()).random_range(0..len)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(input: &str) -> String {
        let mut tera = Tera::default();
        register(&mut tera);
        let mut ctx = tera::Context::new();
        ctx.insert("text", &input);
        tera.render_str("{{ text | reading_time }}", &ctx, false)
            .unwrap()
    }

    #[test]
    fn reading_time_is_at_least_one_minute() {
        assert_eq!(render(""), "1 min read");
        assert_eq!(render("Short."), "1 min read");
    }

    #[test]
    fn reading_time_strips_tags_before_counting() {
        // 500 chars of text wrapped in enough tags to cross 1000 raw chars:
        // tags must not count toward the estimate.
        let text = format!(
            "{}{}{}",
            "<p>".repeat(300),
            "a".repeat(500),
            "</p>".repeat(300)
        );
        assert!(text.len() > 1000);
        assert_eq!(render(&text), "1 min read");
    }

    #[test]
    fn reading_time_rounds_up() {
        assert_eq!(render(&"a".repeat(1000)), "1 min read");
        assert_eq!(render(&"a".repeat(1001)), "2 min read");
        assert_eq!(render(&"a".repeat(3500)), "4 min read");
    }

    fn pick(input: &str, options: &str) -> TeraResult<String> {
        let mut tera = Tera::default();
        register(&mut tera);
        let mut ctx = tera::Context::new();
        ctx.insert("text", &input);
        tera.render_str(
            &format!("{{{{ text | pick(options={options}) }}}}"),
            &ctx,
            false,
        )
    }

    #[test]
    fn pick_is_deterministic_and_picks_an_option() {
        let opts = r#"["red", "green", "blue"]"#;
        let first = pick("Pace layers", opts).unwrap();
        assert_eq!(pick("Pace layers", opts).unwrap(), first);
        assert!(["red", "green", "blue"].contains(&first.as_str()));
    }

    #[test]
    fn pick_varies_with_input() {
        let opts = r#"["a", "b", "c", "d"]"#;
        let picks: std::collections::HashSet<String> = (0..20)
            .map(|i| pick(&format!("title {i}"), opts).unwrap())
            .collect();
        assert!(picks.len() > 1, "{picks:?}");
    }

    #[test]
    fn pick_rejects_empty_options() {
        assert!(pick("x", "[]").is_err());
    }
}
