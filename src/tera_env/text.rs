//! General-purpose text-shaping filters, registered on both envs.
//!
//! - `truncate_words` — `text | truncate_words(length=N)`. Truncates at the
//!   last whitespace that fits, appending `…` when truncation happens. Default
//!   length is 250. Complements `striptags`, which strips HTML, and Tera's
//!   built-in `truncate`, which is not word-aware.
//! - `reading_time` — `page.content | reading_time`. Estimated reading time
//!   as `"N min read"`, from a simple character count of the tag-stripped text.
//! - `choice` — `items | choice(seed=page.title)`. One element of a list;
//!   with a `seed`, the same element for the same seed (e.g. a color per
//!   title), without one, random. The sibling of tera-contrib's
//!   `shuffle(seed=…)`, seeded the same way.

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
        "choice",
        |items: Vec<Value>, kwargs: Kwargs, _: &State| -> TeraResult<Value> {
            if items.is_empty() {
                return Err(tera::Error::message("choice: the list must not be empty"));
            }
            let i = match kwargs.get::<String>("seed")? {
                Some(seed) => seeded_index(&seed, items.len()),
                None => rand::rng().random_range(0..items.len()),
            };
            Ok(items[i].clone())
        },
    );
}

/// Index in `0..len` chosen by `seed`: `DefaultHasher` seeds a `StdRng`, as
/// tera-contrib's seeded `shuffle`/`get_random` do. Same seed, same index, on
/// every build of the same binary (not guaranteed across Rust/`rand` upgrades).
fn seeded_index(seed: &str, len: usize) -> usize {
    let mut h = DefaultHasher::new();
    seed.hash(&mut h);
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

    fn choice(items: &str, seed: Option<&str>) -> TeraResult<String> {
        let mut tera = Tera::default();
        register(&mut tera);
        let mut ctx = tera::Context::new();
        ctx.insert("seed", &seed);
        let args = if seed.is_some() { "(seed=seed)" } else { "" };
        tera.render_str(&format!("{{{{ {items} | choice{args} }}}}"), &ctx, false)
    }

    #[test]
    fn seeded_choice_is_deterministic_and_from_the_list() {
        let items = r#"["red", "green", "blue"]"#;
        let first = choice(items, Some("Pace layers")).unwrap();
        assert_eq!(choice(items, Some("Pace layers")).unwrap(), first);
        assert!(["red", "green", "blue"].contains(&first.as_str()));
    }

    #[test]
    fn seeded_choice_varies_with_seed() {
        let items = r#"["a", "b", "c", "d"]"#;
        let picks: std::collections::HashSet<String> = (0..20)
            .map(|i| choice(items, Some(&format!("title {i}"))).unwrap())
            .collect();
        assert!(picks.len() > 1, "{picks:?}");
    }

    #[test]
    fn unseeded_choice_is_from_the_list() {
        let c = choice(r#"["a", "b"]"#, None).unwrap();
        assert!(c == "a" || c == "b", "{c}");
    }

    #[test]
    fn choice_rejects_empty_list() {
        assert!(choice("[]", Some("x")).is_err());
    }
}
