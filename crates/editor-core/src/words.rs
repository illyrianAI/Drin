//! Words for spell checking: plain-language words only. Identifiers (digits, underscores, camelCase) and ALL-CAPS
//! acronyms are skipped so code does not drown in false alarms.

use std::ops::Range;

pub const MIN_WORD: usize = 2;
pub const MAX_WORD: usize = 64;

fn candidate(word: &str) -> bool {
    let chars = word.chars().count();
    if !(MIN_WORD..=MAX_WORD).contains(&chars) || !word.chars().all(char::is_alphabetic) {
        return false;
    }
    let mut it = word.chars();
    let first_upper = it.next().is_some_and(char::is_uppercase);
    let rest: Vec<char> = it.collect();
    let any_lower = rest.iter().any(|c| c.is_lowercase());
    let later_upper = rest.iter().any(|c| c.is_uppercase());
    // `Word` and `word` pass; `camelCase`, `WORD` and `wOrd` do not.
    !(later_upper && (any_lower || !first_upper) || (first_upper && !any_lower))
}

/// Every checkable word of `text` with its byte range. An apostrophe between letters stays inside the word.
pub fn words(text: &str) -> Vec<(Range<usize>, &str)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut dirty = false; // the run contains a digit or underscore: it is an identifier, not a word
    let mut chars = text.char_indices().peekable();
    fn finish<'a>(
        text: &'a str,
        start: &mut Option<usize>,
        dirty: &mut bool,
        end: usize,
        out: &mut Vec<(Range<usize>, &'a str)>,
    ) {
        if let Some(s) = start.take() {
            if !*dirty && candidate(&text[s..end]) {
                out.push((s..end, &text[s..end]));
            }
        }
        *dirty = false;
    }
    while let Some((i, c)) = chars.next() {
        if c.is_alphabetic() {
            start.get_or_insert(i);
        } else if c == '\'' && start.is_some() && chars.peek().is_some_and(|(_, n)| n.is_alphabetic()) {
            // keep going: `don't`
            dirty = true;
        } else if c.is_ascii_digit() || c == '_' {
            start.get_or_insert(i);
            dirty = true;
        } else {
            finish(text, &mut start, &mut dirty, i, &mut out);
        }
    }
    finish(text, &mut start, &mut dirty, text.len(), &mut out);
    out
}

/// The sorted ranges in `text` of whole words equal to one of `bad` (what a provider reported misspelled).
pub fn occurrences(text: &str, bad: &std::collections::HashSet<&str>) -> Vec<Range<usize>> {
    words(text).into_iter().filter(|(_, w)| bad.contains(w)).map(|(r, _)| r).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<&str> {
        words(text).into_iter().map(|(_, w)| w).collect()
    }

    #[test]
    fn plain_words_pass_and_identifiers_acronyms_and_noise_do_not() {
        assert_eq!(found("Hello, wörld! The quick-brown fox."), ["Hello", "wörld", "The", "quick", "brown", "fox"]);
        assert!(found("camelCase snake_case HTTP x1 a 9lives USB wOrd").is_empty());
        assert_eq!(
            found("it's don't"),
            Vec::<&str>::new(),
            "contractions are not checked (apostrophes make them dirty)"
        );
        assert_eq!(found("ok  "), ["ok"]);
        assert!(found(&"a".repeat(MAX_WORD + 1)).is_empty());
        assert_eq!(found(&"a".repeat(MAX_WORD)).len(), 1);
    }

    #[test]
    fn ranges_are_exact_on_multibyte_text_and_occurrences_filter() {
        let text = "é teh cat teh";
        let w = words(text);
        assert_eq!(&text[w[0].0.clone()], "teh");
        assert_eq!(w[0].0.start, "é ".len(), "byte offsets, not character counts");
        let bad: std::collections::HashSet<&str> = ["teh"].into();
        let o = occurrences(text, &bad);
        assert_eq!(o.len(), 2);
        assert!(o.iter().all(|r| &text[r.clone()] == "teh"));
        assert!(occurrences("", &bad).is_empty());
    }
}
