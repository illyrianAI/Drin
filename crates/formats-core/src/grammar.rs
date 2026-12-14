//! Declarative syntax grammars contributed by extensions: data, not code. Rules are linear-time regexes (the same
//! engine as search), applied line by line with a carried "inside a multi-line region" state, under hard caps on
//! rules, pattern size, compiled size and scanned line length, so a hostile grammar can only be slow within bounds.

use crate::syntax::{Kind, Span};
use regex_cursor::{engines::meta::Regex, Input};

pub const MAX_RULES: usize = 64;
pub const MAX_PATTERN: usize = 512;
pub const MAX_WORDS: usize = 512;
pub const MAX_WORD: usize = 64;
/// Compiled-size cap of each rule's regex.
pub const MAX_COMPILED: usize = 1024 * 1024;
/// Hybrid DFA cache cap per compiled regex (keeps idle/loaded grammar RAM bounded).
const HYBRID_CACHE_CAP: usize = 256 * 1024;
/// Only this much of a line is highlighted; the rest stays plain.
pub const MAX_LINE: usize = 4096;
/// Spans per line, after which the rest of the line stays plain.
pub const MAX_SPANS_PER_LINE: usize = 512;

/// One rule as declared: exactly one of `pattern`, `begin`+`end`, or `words`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuleSpec {
    pub kind: String,
    pub pattern: Option<String>,
    pub begin: Option<String>,
    pub end: Option<String>,
    pub words: Option<Vec<String>>,
    pub case_insensitive: bool,
}

#[derive(Debug, Clone)]
enum RuleKind {
    Single,
    Region { end: Regex },
}

#[derive(Debug, Clone)]
struct Rule {
    kind: Kind,
    rule_kind: RuleKind,
    /// Only populated when the combined multi-pattern regex exceeds `MAX_COMPILED`.
    fallback: Option<Regex>,
}

/// A compiled grammar.
#[derive(Debug, Clone)]
pub struct Grammar {
    rules: Vec<Rule>,
    /// Single-pass multi-pattern matcher over every rule's `pattern` / `begin` / `words`.
    multi: Option<Regex>,
}

/// The state carried from one line to the next: inside region rule `n`, or not.
pub type LineState = Option<usize>;

fn check_pattern(pattern: &str) -> Result<(), String> {
    if pattern.is_empty() || pattern.len() > MAX_PATTERN {
        return Err(format!("patterns must be 1-{MAX_PATTERN} bytes"));
    }
    Ok(())
}

fn compile(pattern: &str) -> Result<Regex, String> {
    check_pattern(pattern)?;
    Regex::builder()
        .configure(Regex::config().nfa_size_limit(Some(MAX_COMPILED)).hybrid_cache_capacity(HYBRID_CACHE_CAP))
        .build(pattern)
        .map_err(|e| format!("pattern `{pattern}`: {e}"))
}

fn words_pattern(alternatives: &[String], case_insensitive: bool) -> Result<String, String> {
    let prefix = if case_insensitive { "(?i)" } else { "" };
    let pattern = format!(r"{prefix}\b(?:{})\b", alternatives.join("|"));
    if pattern.len() > MAX_WORDS * (MAX_WORD * 2 + 1) + 24 {
        return Err("word list too long".into());
    }
    Ok(pattern)
}

fn escape(word: &str) -> String {
    word.chars().fold(String::new(), |mut s, c| {
        if !c.is_alphanumeric() && c != '_' {
            s.push('\\');
        }
        s.push(c);
        s
    })
}

impl Grammar {
    /// Compiles and checks a grammar; every message names the problem.
    pub fn compile(specs: &[RuleSpec]) -> Result<Self, String> {
        if specs.is_empty() || specs.len() > MAX_RULES {
            return Err(format!("a grammar needs 1-{MAX_RULES} rules"));
        }
        let mut patterns: Vec<String> = Vec::with_capacity(specs.len());
        let mut kinds: Vec<(Kind, RuleKind)> = Vec::with_capacity(specs.len());
        for (i, s) in specs.iter().enumerate() {
            let kind = Kind::from_name(&s.kind).ok_or_else(|| format!("rule {}: unknown kind `{}`", i + 1, s.kind))?;
            match (&s.pattern, &s.begin, &s.end, &s.words) {
                (Some(p), None, None, None) => {
                    check_pattern(p)?;
                    patterns.push(p.clone());
                    kinds.push((kind, RuleKind::Single));
                }
                (None, Some(b), Some(e), None) => {
                    check_pattern(b)?;
                    let end = compile(e)?;
                    patterns.push(b.clone());
                    kinds.push((kind, RuleKind::Region { end }));
                }
                (None, None, None, Some(words)) => {
                    let ok = |w: &String| {
                        !w.is_empty() && w.chars().count() <= MAX_WORD && !w.chars().any(char::is_whitespace)
                    };
                    if words.is_empty() || words.len() > MAX_WORDS || !words.iter().all(ok) {
                        return Err(format!("rule {}: 1-{MAX_WORDS} words without spaces", i + 1));
                    }
                    let alternatives: Vec<String> = words.iter().map(|w| escape(w)).collect();
                    patterns.push(words_pattern(&alternatives, s.case_insensitive)?);
                    kinds.push((kind, RuleKind::Single));
                }
                _ => return Err(format!("rule {}: use exactly one of `match`, `begin`+`end` or `words`", i + 1)),
            }
        }

        let combined_limit = MAX_COMPILED.saturating_mul(patterns.len().clamp(1, 4));
        let multi = Regex::builder()
            .configure(Regex::config().nfa_size_limit(Some(combined_limit)).hybrid_cache_capacity(HYBRID_CACHE_CAP))
            .build_many(&patterns);

        match multi {
            Ok(multi) => {
                let rules =
                    kinds.into_iter().map(|(kind, rule_kind)| Rule { kind, rule_kind, fallback: None }).collect();
                Ok(Self { rules, multi: Some(multi) })
            }
            Err(_) => {
                // Validate each rule individually so invalid syntax reports the exact failing rule,
                // and fall back to per-rule matching if only the combined NFA exceeded its budget.
                let mut rules = Vec::with_capacity(patterns.len());
                for ((kind, rule_kind), pat) in kinds.into_iter().zip(patterns.iter()) {
                    let re = Regex::builder()
                        .configure(
                            Regex::config().nfa_size_limit(Some(MAX_COMPILED)).hybrid_cache_capacity(HYBRID_CACHE_CAP),
                        )
                        .build(pat)
                        .map_err(|e| format!("pattern `{pat}`: {e}"))?;
                    rules.push(Rule { kind, rule_kind, fallback: Some(re) });
                }
                Ok(Self { rules, multi: None })
            }
        }
    }

    /// Highlights one line (without its line break), starting in `state`; returns the spans and the state for
    /// the next line.
    pub fn line(&self, line: &str, state: LineState, base: usize, out: &mut Vec<Span>) -> LineState {
        let mut end = line.len().min(MAX_LINE);
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        let line = &line[..end];
        let mut pos = 0;
        let first = out.len();
        let push = |range: std::ops::Range<usize>, kind: Kind, out: &mut Vec<Span>| {
            out.push(Span { range: base + range.start..base + range.end, kind });
        };
        if let Some(r) = state {
            let Some(Rule { kind, rule_kind: RuleKind::Region { end: close }, .. }) = self.rules.get(r) else {
                return None;
            };
            match find(close, line, 0) {
                Some((_, e)) => {
                    push(0..e, *kind, out);
                    pos = e;
                }
                None => {
                    push(0..line.len(), *kind, out);
                    return Some(r);
                }
            }
        }

        if let Some(multi) = &self.multi {
            while pos < line.len() && out.len() - first < MAX_SPANS_PER_LINE {
                let Some(m) = multi.search(Input::new(line).range(pos..)) else { break };
                let (start, end, i) = (m.start(), m.end(), m.pattern().as_usize());
                if end == start {
                    pos = start + line[start..].chars().next().map_or(1, char::len_utf8);
                    continue;
                }
                let rule = &self.rules[i];
                match &rule.rule_kind {
                    RuleKind::Single => {
                        push(start..end, rule.kind, out);
                        pos = end;
                    }
                    RuleKind::Region { end: close } => match find(close, line, end) {
                        Some((_, e)) => {
                            push(start..e, rule.kind, out);
                            pos = e;
                        }
                        None => {
                            push(start..line.len(), rule.kind, out);
                            return Some(i);
                        }
                    },
                }
            }
            return None;
        }

        // Fallback for oversized grammars that exceeded the combined NFA cap.
        let mut next: [Option<Option<(usize, usize)>>; MAX_RULES] = [None; MAX_RULES];
        while pos < line.len() && out.len() - first < MAX_SPANS_PER_LINE {
            let mut best: Option<(usize, usize, usize)> = None;
            for (i, rule) in self.rules.iter().enumerate() {
                let stale = match next[i] {
                    None => true,
                    Some(Some((s, _))) => s < pos,
                    Some(None) => false,
                };
                if stale {
                    next[i] = Some(rule.fallback.as_ref().and_then(|r| find(r, line, pos)));
                }
                if let Some(Some((s, e))) = next[i] {
                    if best.is_none_or(|(bs, _, _)| s < bs) {
                        best = Some((s, e, i));
                    }
                }
            }
            let Some((start, end, i)) = best else { break };
            if end == start {
                pos = start + line[start..].chars().next().map_or(1, char::len_utf8);
                next[i] = None;
                continue;
            }
            let rule = &self.rules[i];
            match &rule.rule_kind {
                RuleKind::Single => {
                    push(start..end, rule.kind, out);
                    pos = end;
                }
                RuleKind::Region { end: close } => match find(close, line, end) {
                    Some((_, e)) => {
                        push(start..e, rule.kind, out);
                        pos = e;
                    }
                    None => {
                        push(start..line.len(), rule.kind, out);
                        return Some(i);
                    }
                },
            }
        }
        None
    }

    /// Highlights a whole text line by line (spans as `syntax::highlight` returns them, before normalising).
    pub fn highlight(&self, text: &str) -> Vec<Span> {
        let mut out = Vec::new();
        let mut state = None;
        let mut base = 0;
        for raw in text.split_inclusive('\n') {
            let line = raw.trim_end_matches('\n').trim_end_matches('\r');
            state = self.line(line, state, base, &mut out);
            base += raw.len();
        }
        out
    }
}

fn find(regex: &Regex, line: &str, from: usize) -> Option<(usize, usize)> {
    regex.search(Input::new(line).range(from..)).map(|m| (m.start(), m.end()))
}

#[cfg(test)]
#[path = "grammar_tests.rs"]
mod tests;
