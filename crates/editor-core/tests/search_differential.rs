//! The rope-backed `Searcher` must agree with the `&str` path and with the `regex` crate as an independent
//! oracle, including matches that straddle rope chunk boundaries.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use editor_core::{Buffer, Document, SearchQuery};
use regex::RegexBuilder;
use std::{ops::Range, sync::atomic::AtomicBool};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

fn haystack(seed: u64, bytes: usize) -> String {
    const WORDS: &[&str] = &[
        "needle", "Needle", "NEEDLE", "need", "knead", "ne edle", "é日本", "12-34", "5-6", "foo_bar", "x", "\n", "\n",
        "line",
    ];
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut s = String::new();
    while s.len() < bytes {
        s.push_str(WORDS[rng.below(WORDS.len())]);
        s.push(' ');
    }
    s
}

fn queries() -> Vec<SearchQuery> {
    let q = |p: &str, regex: bool, case: bool, word: bool| SearchQuery {
        pattern: p.into(),
        use_regex: regex,
        case_sensitive: case,
        whole_word: word,
    };
    vec![
        q("needle", false, false, false),
        q("Needle", false, true, false),
        q("need", false, false, true),
        q("é日", false, true, false),
        q("x \n", false, false, false),
        q(r"(\d+)-(\d+)", true, false, false),
        q(r"^\w+", true, false, false),
        q(r"\bn\w*e\b", true, false, false),
        q(r"x \n", true, true, false),
        q(r"(?P<a>foo)_(?P<b>bar)", true, true, false),
    ]
}

/// Independent oracle built directly on the `regex` crate with the same semantics.
fn oracle(query: &SearchQuery, text: &str) -> Vec<Range<usize>> {
    let mut p = if query.use_regex { query.pattern.clone() } else { regex::escape(&query.pattern) };
    if query.whole_word {
        p = format!(r"\b(?:{p})\b");
    }
    let re = RegexBuilder::new(&p).case_insensitive(!query.case_sensitive).multi_line(true).build().unwrap();
    re.find_iter(text).filter(|m| !m.is_empty()).map(|m| m.range()).collect()
}

#[test]
fn rope_str_and_regex_crate_agree_on_every_query() {
    for seed in 1..=4 {
        let text = haystack(seed, 120_000);
        let buffer = Buffer::from_text(&text);
        assert!(buffer.chunks().count() > 20, "needs many chunks to be meaningful");
        for query in queries() {
            let searcher = query.searcher().unwrap();
            let expected = oracle(&query, &text);
            assert!(!expected.is_empty(), "{query:?} should match something");
            assert_eq!(searcher.find_all(text.as_str()), expected, "str path, {query:?}, seed {seed}");
            assert_eq!(searcher.find_all(&buffer), expected, "rope path, {query:?}, seed {seed}");
        }
    }
}

#[test]
fn matches_that_straddle_rope_chunk_boundaries_are_found() {
    // A needle every 29 bytes lands at many different offsets relative to the rope's chunk boundaries.
    let mut text = String::new();
    let mut expected = Vec::new();
    while text.len() < 200_000 {
        text.push_str(&"-".repeat(29 - "NEEDLE_XY".len()));
        expected.push(text.len()..text.len() + "NEEDLE_XY".len());
        text.push_str("NEEDLE_XY");
    }
    let buffer = Buffer::from_text(&text);
    let mut boundary = 0;
    let boundaries: Vec<usize> = buffer
        .chunks()
        .map(|c| {
            boundary += c.len();
            boundary
        })
        .collect();
    let straddling = expected.iter().filter(|m| boundaries.iter().any(|b| m.start < *b && *b < m.end)).count();
    assert!(straddling > 10, "test must exercise chunk-straddling matches, got {straddling}");

    let query = SearchQuery { pattern: "needle_xy".into(), ..Default::default() };
    assert_eq!(query.searcher().unwrap().find_all(&buffer), expected);
    let regex =
        SearchQuery { pattern: r"NEEDLE_\w\w".into(), use_regex: true, case_sensitive: true, ..Default::default() };
    assert_eq!(regex.searcher().unwrap().find_all(&buffer), expected);
}

#[test]
fn next_and_previous_match_a_brute_force_model_including_wraparound() {
    let text = haystack(9, 60_000);
    let buffer = Buffer::from_text(&text);
    let mut rng = Rng(0xDEAD_BEEF);
    for query in queries().into_iter().take(6) {
        let all = oracle(&query, &text);
        let s = query.searcher().unwrap();
        let mut froms = vec![0, 1, text.len() - 1, text.len()];
        froms.extend((0..60).map(|_| rng.below(text.len() + 1)));
        for from in froms {
            let from = (0..=from).rev().find(|i| text.is_char_boundary(*i)).unwrap();
            let next = all.iter().find(|m| m.start >= from).or(all.first()).cloned();
            let prev = all.iter().rev().find(|m| m.end <= from).or(all.last()).cloned();
            assert_eq!(s.find_next(&buffer, from), next, "next from {from}, {query:?}");
            assert_eq!(s.find_next(text.as_str(), from), next, "next(str) from {from}");
            let got = s.find_prev(&buffer, from);
            assert_eq!(got, prev, "prev from {from}, {query:?}");
        }
    }
}

#[test]
fn ranged_search_uses_the_same_match_sequence_as_whole_document_search() {
    let text = "banana bandana banana";
    let buffer = Buffer::from_text(text);
    for query in [
        SearchQuery { pattern: "ana".into(), ..Default::default() },
        SearchQuery { pattern: "a[a-z]+".into(), use_regex: true, ..Default::default() },
    ] {
        let expected = oracle(&query, text);
        let s = query.searcher().unwrap();
        for start in 0..text.len() {
            let end = (start + 5).min(text.len());
            let visible = expected.iter().filter(|m| m.start >= start && m.start < end).cloned().collect::<Vec<_>>();
            assert_eq!(s.find_in_range(&buffer, start..end, 100), visible);
            assert_eq!(
                s.find_prev(&buffer, start),
                expected.iter().rev().find(|m| m.end <= start).or(expected.last()).cloned()
            );
        }
    }
}

#[test]
fn scoped_replace_agrees_with_visible_non_overlapping_matches() {
    for (text, pattern, regex, scope, replacement, expected) in [
        ("banana", "ana", false, 2..6, "X", "banana"),
        ("aaaaa", "a+", true, 0..3, "X", "aaaaa"),
        ("aa bbbb a", "(a+)", true, 1..9, "X$1", "aa bbbb Xa"),
        ("aa aaa", "a+", true, 1..6, "X", "aa X"),
        ("é日é日é", "é日é", false, 2..12, "X", "é日é日é"),
        ("aaa\naaa\naaa", "(a+\na+)", true, 1..11, "<$1>", "aaa\naaa\naaa"),
    ] {
        let query = SearchQuery { pattern: pattern.into(), use_regex: regex, ..Default::default() };
        let s = query.searcher().unwrap();
        let mut doc = Document::from_bytes(text.as_bytes(), None);
        let visible: Vec<_> =
            oracle(&query, text).into_iter().filter(|m| m.start >= scope.start && m.end <= scope.end).collect();
        let cancel = AtomicBool::new(false);
        assert_eq!(s.count_in_range(doc.buffer(), scope.clone(), usize::MAX, &cancel).count, visible.len());
        assert_eq!(s.find_next_in_range(doc.buffer(), scope.clone(), scope.start), visible.first().cloned());
        let (changed, next) =
            s.replace_all_in_scope_limited(&mut doc, scope.clone(), replacement, usize::MAX, usize::MAX).unwrap();
        assert_eq!(changed, visible.len(), "{text} {scope:?}");
        assert_eq!(doc.to_text(), expected);
        assert_eq!(next, scope.start..expected.len() - (text.len() - scope.end));
        assert_eq!(doc.undo().is_some(), changed != 0);
        assert_eq!(doc.to_text(), text);
    }
}

#[test]
fn replace_all_in_matches_the_regex_crate_and_is_one_undo_step() {
    let text = haystack(3, 80_000);
    for (pattern, template) in
        [("needle", "N"), ("(\\d+)-(\\d+)", "$2<$1>"), ("(?P<a>foo)_(?P<b>bar)", "${b}.$a"), ("x \\n", "")]
    {
        let query = SearchQuery { pattern: pattern.into(), use_regex: true, ..Default::default() };
        let re = RegexBuilder::new(pattern).case_insensitive(true).multi_line(true).build().unwrap();
        let expected = re.replace_all(&text, template).into_owned();
        let mut doc = Document::from_bytes(text.as_bytes(), None);
        let n = query.searcher().unwrap().replace_all_in(&mut doc, template).unwrap();
        assert_eq!(doc.to_text(), expected, "{pattern}");
        assert_eq!(n, re.find_iter(&text).filter(|m| !m.is_empty()).count());
        assert_eq!(query.searcher().unwrap().replace_all_str(&text, template).unwrap(), (expected, n));
        assert!(doc.is_dirty());
        doc.undo();
        assert_eq!(doc.to_text(), text, "one undo restores everything: {pattern}");
        assert!(!doc.is_dirty());
    }
}

#[test]
fn literal_mode_never_expands_dollar_templates() {
    let mut doc = Document::from_bytes(b"a.b a.b", None);
    let query = SearchQuery { pattern: "a.b".into(), ..Default::default() };
    assert_eq!(query.searcher().unwrap().replace_all_in(&mut doc, "$1").unwrap(), 2);
    assert_eq!(doc.to_text(), "$1 $1");
}

#[test]
fn replacement_at_expands_captures_only_for_the_exact_match() {
    let buffer = Buffer::from_text("k1=v1 k2=v2");
    let query = SearchQuery { pattern: r"(\w+)=(\w+)".into(), use_regex: true, ..Default::default() };
    let s = query.searcher().unwrap();
    assert_eq!(s.replacement_at(&buffer, 6..11, "$2=$1").unwrap().as_deref(), Some("v2=k2"));
    assert_eq!(s.replacement_at(&buffer, 7..10, "x").unwrap(), None, "a range that is not exactly a match");
    assert_eq!(s.replacement_at(&buffer, 100..101, "x").unwrap(), None);
    let empty = SearchQuery { pattern: "^".into(), use_regex: true, ..Default::default() }.searcher().unwrap();
    assert_eq!(empty.replacement_at(&buffer, 0..0, "x").unwrap(), None, "Find ignores empty matches");
}

#[test]
fn count_agrees_with_find_all() {
    let text = haystack(5, 50_000);
    let buffer = Buffer::from_text(&text);
    let query = SearchQuery { pattern: "needle".into(), ..Default::default() };
    let s = query.searcher().unwrap();
    let c = s.count(&buffer, usize::MAX, &AtomicBool::new(false));
    assert_eq!((c.count, c.capped), (oracle(&query, &text).len(), false));
}
