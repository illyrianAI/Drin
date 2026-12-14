//! Search engine shared by find, replace and find-in-files.
//!
//! A `Searcher` compiles the query once and runs on any `Haystack`: the editor's rope (`Buffer`, no text
//! copies) or a plain `&str`. Next/previous stop at the first hit, replace works in place, so no operation
//! builds a list of every match unless asked to.

mod count;

use crate::{Buffer, Document};
use regex_cursor::{
    engines::meta::Regex,
    regex_automata::{
        util::{captures::Captures, interpolate, syntax},
        Anchored, Match as RawMatch,
    },
    Cursor, Input, RopeyCursor,
};
use std::{
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};
use thiserror::Error;

#[derive(Debug, Error)]
#[error("search failed: {0}")]
pub struct SearchError(String);

const MAX_REPLACE_MATCHES: usize = 2_000_000;
const MAX_REPLACE_BYTES: usize = 128 * 1024 * 1024;
const MAX_REPLACEMENT_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn replacement_limit() -> SearchError {
    SearchError("replacement exceeds the processing budget; narrow the selection or shorten the replacement".into())
}

impl SearchError {
    pub fn document_budget() -> Self {
        Self("replacement exceeds available document memory; close other files or shorten the replacement".into())
    }

    /// Constructs a `SearchError` for an I/O failure during search or replace.
    pub fn io(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchQuery {
    pub pattern: String,
    pub use_regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub range: Range<usize>,
}

/// Something that can be searched: a rope or a string.
pub trait Haystack {
    type Cur<'a>: Cursor
    where
        Self: 'a;
    fn input(&self) -> Input<Self::Cur<'_>>;
    fn len_bytes(&self) -> usize;
    fn text(&self, range: Range<usize>) -> String;
    /// Visits nonempty matches to count, with a stop check even between matches when the source is chunked.
    #[doc(hidden)]
    fn visit_count_matches(
        &self,
        searcher: &Searcher,
        range: Range<usize>,
        stop: &impl Fn() -> bool,
        mut on_match: impl FnMut(Range<usize>) -> bool,
    ) {
        if stop() {
            return;
        }
        let mut input = self.input();
        input.span(range);
        for m in searcher.matches(input) {
            if stop() || !on_match(m.range()) {
                break;
            }
        }
    }
    /// Line-aligned outer bounds enclosing `scope` for exact line-safe ranged counting.
    #[doc(hidden)]
    fn line_bounds(&self, scope: Range<usize>) -> Range<usize> {
        let _ = scope;
        0..self.len_bytes()
    }
    /// Line-aligned partitions within `scope` for parallel scans; returns 1 slice if splitting is not possible.
    fn split_line_slices(&self, scope: Range<usize>, workers: usize) -> Vec<Range<usize>> {
        let end = scope.end.min(self.len_bytes());
        let start = scope.start.min(end);
        let _ = workers;
        if start < end {
            std::iter::once(start..end).collect()
        } else {
            Vec::new()
        }
    }
}

impl Haystack for str {
    type Cur<'a> = &'a str;

    fn input(&self) -> Input<&str> {
        Input::new(self)
    }

    fn len_bytes(&self) -> usize {
        self.len()
    }

    fn text(&self, range: Range<usize>) -> String {
        self[range].to_owned()
    }

    fn visit_count_matches(
        &self,
        searcher: &Searcher,
        range: Range<usize>,
        stop: &impl Fn() -> bool,
        on_match: impl FnMut(Range<usize>) -> bool,
    ) {
        count::visit(searcher, count::StrChunks::at(self, range.start), range, stop, on_match);
    }

    fn line_bounds(&self, scope: Range<usize>) -> Range<usize> {
        let end = scope.end.min(self.len());
        let start = scope.start.min(end);
        let bytes = self.as_bytes();
        let line_start = bytes[..start].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        let line_end = if end == 0 || bytes.get(end - 1) == Some(&b'\n') {
            end
        } else {
            bytes[end..].iter().position(|&b| b == b'\n').map_or(self.len(), |i| end + i + 1)
        };
        line_start..line_end
    }

    fn split_line_slices(&self, scope: Range<usize>, workers: usize) -> Vec<Range<usize>> {
        crate::search_parallel::partition_str_lines(self, scope, workers)
    }
}

impl Haystack for Buffer {
    type Cur<'a> = RopeyCursor<'a>;

    fn input(&self) -> Input<RopeyCursor<'_>> {
        Input::new(self.rope())
    }

    fn len_bytes(&self) -> usize {
        self.len()
    }

    fn text(&self, range: Range<usize>) -> String {
        self.slice_string(range)
    }

    fn visit_count_matches(
        &self,
        searcher: &Searcher,
        range: Range<usize>,
        stop: &impl Fn() -> bool,
        on_match: impl FnMut(Range<usize>) -> bool,
    ) {
        count::visit(searcher, RopeyCursor::at(self.rope().slice(..), range.start), range, stop, on_match);
    }

    fn line_bounds(&self, scope: Range<usize>) -> Range<usize> {
        let end = scope.end.min(self.len());
        let start = scope.start.min(end);
        let line_start = self.line_start(self.line_of(start));
        let end_line = self.line_of(end);
        let line_end = if end == self.line_start(end_line) { end } else { self.line_start(end_line.saturating_add(1)) };
        line_start..line_end
    }

    fn split_line_slices(&self, scope: Range<usize>, workers: usize) -> Vec<Range<usize>> {
        crate::search_parallel::partition_buffer_lines(self, scope, workers)
    }
}

/// Result of a capped count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchCount {
    pub count: usize,
    /// True when counting stopped at the cap (or was cancelled), so `count` is a lower bound.
    pub capped: bool,
}

/// Escapes regex metacharacters so `text` matches literally (the same set the `regex` crate escapes).
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$' | '#' | '&' | '-' | '~'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Compiled-regex size cap: a hostile pattern such as `((a{100}){100}){100}` is refused instead of eating memory.
const REGEX_SIZE_LIMIT: usize = 8 * 1024 * 1024;
/// Lazy-DFA cache cap per search.
const REGEX_CACHE_LIMIT: usize = 2 * 1024 * 1024;
/// Starting window for a backwards search; grows 2× up to `MAX_PREV_WINDOW` with non-overlapping chunks.
const PREV_WINDOW: usize = 64 * 1024;
const MAX_PREV_WINDOW: usize = 1024 * 1024;
/// Limit the user's search expression before escaping or compiling it.
const MAX_QUERY_BYTES: usize = 64 * 1024;

/// Adapts `replacement` to match the casing style of `matched`:
/// - All alphabetic characters uppercase -> `replacement.to_uppercase()`
/// - All alphabetic characters lowercase -> `replacement.to_lowercase()`
/// - Capitalized / Title-cased (first character uppercase, remaining alphabetic characters lowercase)
///   -> first character of `replacement` uppercased, remaining characters lowercased
/// - Otherwise (mixed case or no alphabetic characters) -> `replacement.to_owned()`
pub fn apply_preserve_case(matched: &str, replacement: &str) -> String {
    let mut alpha = matched.chars().filter(|c| c.is_alphabetic());
    let Some(first_alpha) = alpha.next() else {
        return replacement.to_owned();
    };
    let mut all_upper = first_alpha.is_uppercase();
    let mut all_lower = first_alpha.is_lowercase();
    for c in alpha {
        all_upper &= c.is_uppercase();
        all_lower &= c.is_lowercase();
    }
    if all_upper {
        replacement.to_uppercase()
    } else if all_lower {
        replacement.to_lowercase()
    } else if matched.chars().next().is_some_and(char::is_uppercase)
        && matched.chars().skip(1).filter(|c| c.is_alphabetic()).all(char::is_lowercase)
    {
        let mut chars = replacement.chars();
        match chars.next() {
            Some(first) => {
                let mut out = String::with_capacity(replacement.len());
                out.extend(first.to_uppercase());
                for c in chars {
                    out.extend(c.to_lowercase());
                }
                out
            }
            None => String::new(),
        }
    } else {
        replacement.to_owned()
    }
}

/// A compiled query. Cheap to clone; keep one per query instead of recompiling per call.
#[derive(Clone)]
pub struct Searcher {
    pub(crate) re: Regex,
    /// Replacement templates are expanded (`$1`, `${name}`) only in regex mode.
    expand_templates: bool,
    /// When true, replacement text adapts to the casing of each matched span.
    preserve_case: bool,
    /// Local windows are exact for non-overlapping ASCII literals with a unique initial character.
    pub(crate) window_slack: Option<usize>,
    /// True when matches never cross a `\n` line break, so line-partitioned workers produce exact results.
    pub(crate) line_safe: bool,
}

impl SearchQuery {
    pub fn is_empty(&self) -> bool {
        self.pattern.is_empty()
    }

    pub fn searcher(&self) -> Result<Searcher, SearchError> {
        Searcher::new(self)
    }

    // ---- `&str` conveniences (each compiles the query; hold a `Searcher` for repeated use) ----

    pub fn find_all(&self, text: &str) -> Result<Vec<Match>, SearchError> {
        if self.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self.searcher()?.find_all(text).into_iter().map(|range| Match { range }).collect())
    }

    pub fn find_next(&self, text: &str, from: usize) -> Result<Option<Match>, SearchError> {
        Ok(self.searcher()?.find_next(text, from).map(|range| Match { range }))
    }

    pub fn find_prev(&self, text: &str, from: usize) -> Result<Option<Match>, SearchError> {
        Ok(self.searcher()?.find_prev(text, from).map(|range| Match { range }))
    }

    /// Expands the replacement for one match (supports `$1` groups in regex mode).
    pub fn replacement_for(&self, text: &str, m: &Match, replacement: &str) -> Result<String, SearchError> {
        let searcher = self.searcher()?;
        Ok(searcher.replacement_at(text, m.range.clone(), replacement)?.unwrap_or_else(|| replacement.to_owned()))
    }

    /// Returns the text with every match replaced, and the number of replacements.
    pub fn replace_all(&self, text: &str, replacement: &str) -> Result<(String, usize), SearchError> {
        if self.is_empty() {
            return Ok((text.to_owned(), 0));
        }
        self.searcher()?.replace_all_str(text, replacement)
    }
}

impl Searcher {
    pub fn new(query: &SearchQuery) -> Result<Self, SearchError> {
        if query.pattern.len() > MAX_QUERY_BYTES {
            return Err(SearchError("search expression exceeds 64 KiB".into()));
        }
        let window_slack = if !query.use_regex && query.pattern.is_ascii() {
            query.pattern.as_bytes().split_first().and_then(|(first, rest)| {
                let repeats =
                    rest.iter().any(|b| if query.case_sensitive { b == first } else { b.eq_ignore_ascii_case(first) });
                (!repeats).then(|| query.pattern.len().saturating_mul(4).saturating_add(4))
            })
        } else {
            None
        };
        let line_safe = !query.use_regex && !query.pattern.contains('\n') && !query.pattern.contains('\r');
        let mut pattern = if query.use_regex { query.pattern.clone() } else { escape(&query.pattern) };
        if query.whole_word {
            pattern = format!(r"\b(?:{pattern})\b");
        }
        let syntax = syntax::Config::new().case_insensitive(!query.case_sensitive).multi_line(true);
        let re = Regex::builder()
            .configure(Regex::config().nfa_size_limit(Some(REGEX_SIZE_LIMIT)).hybrid_cache_capacity(REGEX_CACHE_LIMIT))
            .syntax(syntax)
            .build(&pattern)
            .map_err(|e| SearchError(e.to_string()))?;
        Ok(Self { re, expand_templates: query.use_regex, preserve_case: false, window_slack, line_safe })
    }

    /// Returns a copy of this searcher configured to preserve the casing of each matched span on replace.
    pub fn with_preserve_case(mut self, preserve_case: bool) -> Self {
        self.preserve_case = preserve_case;
        self
    }

    /// Sets whether replacements preserve the casing of each matched span.
    pub fn set_preserve_case(&mut self, preserve_case: bool) {
        self.preserve_case = preserve_case;
    }

    /// Whether replacements preserve the casing of each matched span.
    pub fn preserve_case(&self) -> bool {
        self.preserve_case
    }

    /// True when matches can never span a newline (`\n` / `\r`).
    pub fn is_line_safe(&self) -> bool {
        self.line_safe
    }

    /// Non-empty matches of `input`, in order.
    pub(crate) fn matches<'s, C: Cursor + 's>(&'s self, input: Input<C>) -> impl Iterator<Item = RawMatch> + 's {
        self.matches_before(input, usize::MAX)
    }

    fn matches_before<'s, C: Cursor + 's>(
        &'s self,
        input: Input<C>,
        end: usize,
    ) -> impl Iterator<Item = RawMatch> + 's {
        // Empty matches still mark progress. Discarding them first makes an anchor
        // such as ^ visit every line after the selection, even for a one-line edit.
        self.re.find_iter(input).take_while(move |m| m.start() < end).filter(|m| !m.is_empty())
    }

    /// First match starting at or after `from` (no wrap-around).
    pub fn find_at<H: Haystack + ?Sized>(&self, h: &H, from: usize) -> Option<Range<usize>> {
        let mut input = h.input();
        let len = h.len_bytes();
        let from = from.min(len);
        if self.window_slack.is_some() {
            input.span(from..len);
        } else if self.line_safe {
            let bounds = h.line_bounds(from..len);
            input.span(bounds.start..len);
        }
        self.matches(input).find(|m| m.start() >= from).map(|m| m.range())
    }

    /// First match at or after `from`, wrapping to the start of the text.
    pub fn find_next<H: Haystack + ?Sized>(&self, h: &H, from: usize) -> Option<Range<usize>> {
        self.find_at(h, from).or_else(|| if from > 0 { self.find_at(h, 0) } else { None })
    }

    /// First match wholly inside `scope` at or after `from`, wrapping to the scope start.
    /// This is deliberately streaming: unlike `find_in_range`, it never materializes all matches.
    pub fn find_next_in_range<H: Haystack + ?Sized>(
        &self,
        h: &H,
        scope: Range<usize>,
        from: usize,
    ) -> Option<Range<usize>> {
        let end = scope.end.min(h.len_bytes());
        let start = scope.start.min(end);
        let from = from.clamp(start, end);
        self.first_in_range(h, from..end)
            .or_else(|| (from > start).then(|| self.first_in_range(h, start..end)).flatten())
    }

    /// Last match ending at or before `from`, wrapping to the end of the text.
    pub fn find_prev<H: Haystack + ?Sized>(&self, h: &H, from: usize) -> Option<Range<usize>> {
        let len = h.len_bytes();
        let from = from.min(len);
        self.last_before(h, 0, from).or_else(|| if from < len { self.last_before(h, 0, len) } else { None })
    }

    /// Last match wholly inside `scope` ending at or before `from`, wrapping to the scope end.
    /// The backwards scan retains only the current candidate and therefore stays O(1) in matches.
    pub fn find_prev_in_range<H: Haystack + ?Sized>(
        &self,
        h: &H,
        scope: Range<usize>,
        from: usize,
    ) -> Option<Range<usize>> {
        let end = scope.end.min(h.len_bytes());
        let start = scope.start.min(end);
        let from = from.clamp(start, end);
        self.last_before(h, start, from)
            .filter(|r| r.start >= start)
            .or_else(|| (from < end).then(|| self.last_before(h, start, end).filter(|r| r.start >= start)).flatten())
    }

    fn first_in_range<H: Haystack + ?Sized>(&self, h: &H, range: Range<usize>) -> Option<Range<usize>> {
        let len = h.len_bytes();
        let end = range.end.min(len);
        let start = range.start.min(end);
        self.matches_in_scope(h, start..end).next().map(|m| m.range())
    }

    // A selection filters the document's matches. Treating it as a separate haystack
    // can truncate greedy regexes or restart an overlapping literal in the middle of a hit.
    fn scan_range<H: Haystack + ?Sized>(&self, h: &H, scope: Range<usize>) -> Range<usize> {
        let len = h.len_bytes();
        if let Some(slack) = self.window_slack {
            scope.start..scope.end.saturating_add(slack).min(len)
        } else if self.line_safe && scope != (0..len) {
            h.line_bounds(scope)
        } else {
            0..len
        }
    }

    pub(crate) fn matches_in_scope<'a, H: Haystack + ?Sized>(
        &'a self,
        h: &'a H,
        scope: Range<usize>,
    ) -> impl Iterator<Item = RawMatch> + 'a {
        let mut input = h.input();
        input.span(self.scan_range(h, scope.clone()));
        self.matches_before(input, scope.end).filter(move |m| m.start() >= scope.start && m.end() <= scope.end)
    }

    /// Last match ending at or before `end` (not scanning below `floor` when matches cannot overlap).
    fn last_before<H: Haystack + ?Sized>(&self, h: &H, floor: usize, end: usize) -> Option<Range<usize>> {
        if end <= floor {
            return None;
        }
        let len = h.len_bytes();
        if let Some(slack) = self.window_slack {
            let mut window = PREV_WINDOW;
            let mut hi = end;
            let max_end = end.saturating_add(slack).min(len);
            loop {
                let start = hi.saturating_sub(window).max(floor);
                let span_end = hi.saturating_add(slack).min(max_end);
                let mut input = h.input();
                input.span(start..span_end);
                let last = self.matches_before(input, end).map(|m| m.range()).filter(|r| r.end <= end).last();
                if last.is_some() || start == floor {
                    return last;
                }
                hi = start;
                window = window.saturating_mul(2).min(MAX_PREV_WINDOW);
            }
        }
        if self.line_safe {
            let floor_line = h.line_bounds(floor..floor).start;
            let mut window = PREV_WINDOW;
            let mut hi = h.line_bounds(end..end).end.min(len);
            loop {
                let raw_start = hi.saturating_sub(window).max(floor_line);
                let start = h.line_bounds(raw_start..raw_start).start.max(floor_line);
                let mut input = h.input();
                input.span(start..hi);
                let last = self
                    .matches_before(input, end)
                    .map(|m| m.range())
                    .filter(|r| r.end <= end && r.start >= floor)
                    .last();
                if last.is_some() || start <= floor_line {
                    return last;
                }
                hi = start;
                window = window.saturating_mul(2).min(MAX_PREV_WINDOW);
            }
        }
        if end == 0 {
            return None;
        }
        self.matches_before(h.input(), end).filter(|m| m.end() <= end).last().map(|m| m.range())
    }

    /// Up to `limit` matches that start inside `range` (used to highlight only what is visible). A match that
    /// straddles the end of the range is returned whole.
    pub fn find_in_range<H: Haystack + ?Sized>(&self, h: &H, range: Range<usize>, limit: usize) -> Vec<Range<usize>> {
        let len = h.len_bytes();
        let end = range.end.min(len);
        let start = range.start.min(end);
        let mut input = h.input();
        input.span(self.scan_range(h, start..end));
        self.matches_before(input, end).map(|m| m.range()).filter(|r| r.start >= start).take(limit).collect()
    }

    /// Every match; use only on small inputs or in tests.
    pub fn find_all<H: Haystack + ?Sized>(&self, h: &H) -> Vec<Range<usize>> {
        self.find_in_range(h, 0..h.len_bytes(), usize::MAX)
    }

    /// Counts matches, stopping at `cap` or when `cancel` is set.
    pub fn count<H: Haystack + ?Sized + Sync>(&self, h: &H, cap: usize, cancel: &AtomicBool) -> MatchCount {
        self.count_in_range(h, 0..h.len_bytes(), cap, cancel)
    }

    /// Counts matches wholly inside clamped `scope` (`r.start >= start && r.end <= end`),
    /// stopping at `cap` or when `cancel` is set.
    pub fn count_in_range<H: Haystack + ?Sized + Sync>(
        &self,
        h: &H,
        scope: Range<usize>,
        cap: usize,
        cancel: &AtomicBool,
    ) -> MatchCount {
        if cap == 0 || cancel.load(Ordering::Relaxed) {
            return MatchCount { count: 0, capped: true };
        }
        let end = scope.end.min(h.len_bytes());
        let start = scope.start.min(end);
        if start == end {
            return MatchCount { count: 0, capped: false };
        }
        let scan_range = self.scan_range(h, start..end);
        const PARALLEL_COUNT_MIN: usize = 8 * 1024 * 1024;
        if self.line_safe && cap > 1 && end - start >= PARALLEL_COUNT_MIN {
            let workers = crate::search_parallel::count_workers(end - start);
            let slices = h.split_line_slices(scan_range.clone(), workers);
            if slices.len() > 1 {
                return crate::search_parallel::count_parallel(self, h, start..end, &slices, cap, cancel);
            }
        }
        let mut count = 0;
        let cancelled = || cancel.load(Ordering::Relaxed);
        let mut hit_cap = false;
        h.visit_count_matches(self, scan_range, &cancelled, |r| {
            if r.start >= end {
                return false;
            }
            if r.start < start || r.end > end {
                return true;
            }
            count += 1;
            if count >= cap {
                hit_cap = true;
                false
            } else {
                true
            }
        });
        MatchCount { count, capped: hit_cap || cancelled() }
    }

    // ---- replacing ----

    fn expand_into<H: Haystack + ?Sized>(
        &self,
        h: &H,
        caps: &Captures,
        template: &str,
        out: &mut String,
        limit: usize,
    ) -> Result<(), SearchError> {
        let mut capture_remaining = limit.checked_sub(template.len()).ok_or_else(replacement_limit)?;
        let mut exceeded = false;
        interpolate::string(
            template,
            |index, dst| {
                if let Some(span) = caps.get_group(index) {
                    if span.len() > capture_remaining || exceeded {
                        exceeded = true;
                        return;
                    }
                    capture_remaining -= span.len();
                    dst.push_str(&h.text(span.range()));
                }
            },
            |name| caps.group_info().to_index(caps.pattern()?, name),
            out,
        );
        if exceeded {
            Err(replacement_limit())
        } else {
            Ok(())
        }
    }

    /// Calls `apply(range, replacement)` for every non-empty match within `scope` (or the whole haystack if `None`),
    /// expanding `$1`/`${name}` in regex mode, and returns how many there were.
    fn for_each_replacement_in_scope<H: Haystack + ?Sized>(
        &self,
        h: &H,
        scope: Option<Range<usize>>,
        template: &str,
        max_matches: usize,
        max_bytes: usize,
        mut apply: impl FnMut(Range<usize>, &str) -> Result<(), SearchError>,
    ) -> Result<usize, SearchError> {
        if template.len() > MAX_REPLACEMENT_BYTES {
            return Err(replacement_limit());
        }
        let scope = scope.unwrap_or(0..h.len_bytes());
        let mut count = 0;
        let mut remaining = max_bytes;
        if !self.expand_templates || !template.contains('$') {
            for m in self.matches_in_scope(h, scope) {
                if count >= max_matches {
                    return Err(replacement_limit());
                }
                if self.preserve_case {
                    let matched = h.text(m.range());
                    let replaced = apply_preserve_case(&matched, template);
                    if replaced.len() > remaining {
                        return Err(replacement_limit());
                    }
                    remaining -= replaced.len();
                    apply(m.range(), &replaced)?;
                } else {
                    if template.len() > remaining {
                        return Err(replacement_limit());
                    }
                    remaining -= template.len();
                    apply(m.range(), template)?;
                }
                count += 1;
            }
            return Ok(count);
        }
        let mut input = h.input();
        input.span(self.scan_range(h, scope.clone()));
        let mut scratch = String::new();
        for caps in self.re.captures_iter(input) {
            let Some(m) = caps.get_match() else { continue };
            if m.start() >= scope.end {
                break;
            }
            if m.is_empty() || m.start() < scope.start || m.end() > scope.end {
                continue;
            }
            if count >= max_matches {
                return Err(replacement_limit());
            }
            scratch.clear();
            self.expand_into(h, &caps, template, &mut scratch, remaining.min(MAX_REPLACEMENT_BYTES))?;
            if self.preserve_case {
                let matched = h.text(m.range());
                scratch = apply_preserve_case(&matched, &scratch);
                if scratch.len() > remaining.min(MAX_REPLACEMENT_BYTES) {
                    return Err(replacement_limit());
                }
            }
            remaining -= scratch.len();
            apply(m.range(), &scratch)?;
            count += 1;
        }
        Ok(count)
    }

    fn for_each_replacement<H: Haystack + ?Sized>(
        &self,
        h: &H,
        template: &str,
        max_matches: usize,
        max_bytes: usize,
        apply: impl FnMut(Range<usize>, &str) -> Result<(), SearchError>,
    ) -> Result<usize, SearchError> {
        self.for_each_replacement_in_scope(h, None, template, max_matches, max_bytes, apply)
    }

    /// The replacement text for a non-empty match that spans exactly `range`.
    pub fn replacement_at<H: Haystack + ?Sized>(
        &self,
        h: &H,
        range: Range<usize>,
        template: &str,
    ) -> Result<Option<String>, SearchError> {
        if template.len() > MAX_REPLACEMENT_BYTES {
            return Err(replacement_limit());
        }
        if range.is_empty() || range.end > h.len_bytes() {
            return Ok(None);
        }
        let mut input = h.input();
        input.span(range.start..h.len_bytes());
        input.anchored(Anchored::Yes);
        let mut caps = self.re.create_captures();
        self.re.search_captures(input, &mut caps);
        let Some(found) = caps.get_match() else { return Ok(None) };
        if found.range() != range {
            return Ok(None);
        }
        let mut out = String::new();
        if self.expand_templates && template.contains('$') {
            self.expand_into(h, &caps, template, &mut out, MAX_REPLACEMENT_BYTES)?;
        } else {
            out.push_str(template);
        }
        if self.preserve_case {
            let matched = h.text(range);
            out = apply_preserve_case(&matched, &out);
        }
        Ok(Some(out))
    }

    /// Replaces every match in the document as one undo step, in place: matches are read from the old rope and
    /// applied to a clone with a running offset, so only touched chunks are rebuilt (the rest is shared) and no
    /// match list is built. Returns the number of replacements.
    pub fn replace_all_in(&self, doc: &mut Document, template: &str) -> Result<usize, SearchError> {
        self.replace_all_in_limited(doc, template, usize::MAX, MAX_REPLACE_BYTES)
    }

    /// The caller can further restrict output size and newly retained replacement bytes.
    pub fn replace_all_in_limited(
        &self,
        doc: &mut Document,
        template: &str,
        max_document_bytes: usize,
        max_replacement_bytes: usize,
    ) -> Result<usize, SearchError> {
        self.replace_all_in_budget(
            doc,
            template,
            MAX_REPLACE_MATCHES,
            max_replacement_bytes.min(MAX_REPLACE_BYTES),
            max_document_bytes,
        )
    }

    /// Replaces matches strictly inside `scope` as a single undo step without copying `scope` out of the rope.
    /// Returns `(replacement_count, new_scope)`.
    pub fn replace_all_in_scope_limited(
        &self,
        doc: &mut Document,
        scope: Range<usize>,
        template: &str,
        max_document_bytes: usize,
        max_replacement_bytes: usize,
    ) -> Result<(usize, Range<usize>), SearchError> {
        let scope = doc.buffer().clamp_range(scope);
        if scope.is_empty() {
            return Ok((0, scope));
        }
        self.replace_all_in_scoped_budget(
            doc,
            Some(scope),
            template,
            MAX_REPLACE_MATCHES,
            max_replacement_bytes.min(MAX_REPLACE_BYTES),
            max_document_bytes,
        )
    }

    fn replace_all_in_budget(
        &self,
        doc: &mut Document,
        template: &str,
        max_matches: usize,
        max_bytes: usize,
        max_document_bytes: usize,
    ) -> Result<usize, SearchError> {
        self.replace_all_in_scoped_budget(doc, None, template, max_matches, max_bytes, max_document_bytes)
            .map(|(count, _)| count)
    }

    fn replace_all_in_scoped_budget(
        &self,
        doc: &mut Document,
        scope: Option<Range<usize>>,
        template: &str,
        max_matches: usize,
        max_bytes: usize,
        max_document_bytes: usize,
    ) -> Result<(usize, Range<usize>), SearchError> {
        let before = doc.buffer().clone();
        let scope_bounds = scope.clone().unwrap_or(0..before.len());
        const PARALLEL_MIN_BYTES: usize = 4 * 1024 * 1024;
        if self.line_safe && !self.preserve_case && scope_bounds.len() >= PARALLEL_MIN_BYTES {
            let workers = crate::search_parallel::replace_workers(scope_bounds.len());
            let slices = crate::search_parallel::partition_buffer_lines(&before, scope_bounds.clone(), workers);
            if slices.len() > 1 {
                return crate::search_parallel::replace_all_parallel(
                    self,
                    doc,
                    &before,
                    scope_bounds,
                    &slices,
                    template,
                    max_matches,
                    max_bytes,
                    max_document_bytes,
                );
            }
        }
        // Rare replacements share untouched rope chunks via sparse splices; dense replacements switch
        // to single-pass streaming into a BufferSink so millions of splices never churn the B-tree.
        const STREAM_SWITCH: usize = 128;
        enum Out {
            Sparse(Buffer),
            Stream { sink: crate::BufferSink, len: usize },
        }

        let mut out = Out::Sparse(before.clone());
        let mut prev_before_end = 0usize;
        let mut delta: isize = 0;
        let mut changed_bytes = 0usize;
        let mut seen = 0usize;

        let count =
            self.for_each_replacement_in_scope(&before, scope, template, max_matches, max_bytes, |range, text| {
                if seen == STREAM_SWITCH {
                    if let Out::Sparse(after) =
                        std::mem::replace(&mut out, Out::Stream { sink: crate::BufferSink::default(), len: 0 })
                    {
                        let copied_after_end =
                            prev_before_end.checked_add_signed(delta).ok_or_else(replacement_limit)?;
                        if let Out::Stream { sink, len } = &mut out {
                            after.write_byte_range_into(0..copied_after_end.min(after.len()), sink);
                            *len = copied_after_end.min(after.len());
                        }
                    }
                }

                match &mut out {
                    Out::Sparse(after) => {
                        if after.len().saturating_sub(range.len()).saturating_add(text.len()) > max_document_bytes {
                            return Err(SearchError::document_budget());
                        }
                        let Some(start) = range.start.checked_add_signed(delta) else {
                            return Err(replacement_limit());
                        };
                        let end = start.saturating_add(range.len()).min(after.len());
                        if start <= end {
                            after.replace(start..end, text);
                        }
                    }
                    Out::Stream { sink, len } => {
                        let gap = range.start.saturating_sub(prev_before_end);
                        let tail_rem = before.len().saturating_sub(range.end);
                        if len.saturating_add(gap).saturating_add(text.len()).saturating_add(tail_rem)
                            > max_document_bytes
                        {
                            return Err(SearchError::document_budget());
                        }
                        before.write_byte_range_into(prev_before_end..range.start, sink);
                        let _ = std::fmt::Write::write_str(sink, text);
                        *len += gap + text.len();
                    }
                }
                changed_bytes = changed_bytes.saturating_add(range.len().max(text.len()).saturating_add(2048));
                prev_before_end = range.end;
                delta += text.len() as isize - range.len() as isize;
                seen += 1;
                Ok(())
            })?;

        if count == 0 {
            return Ok((0, scope_bounds));
        }
        let final_buf = match out {
            Out::Sparse(after) => after,
            Out::Stream { mut sink, .. } => {
                before.write_byte_range_into(prev_before_end..before.len(), &mut sink);
                sink.finish()
            }
        };
        let new_end = scope_bounds.end.saturating_add_signed(delta).clamp(scope_bounds.start, final_buf.len());
        let cost = changed_bytes.min(before.len().max(final_buf.len()));
        doc.replace_buffer(final_buf, cost);
        Ok((count, scope_bounds.start..new_end))
    }

    /// `&str` version of `replace_all_in`: the new text and the replacement count.
    pub fn replace_all_str(&self, text: &str, template: &str) -> Result<(String, usize), SearchError> {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        let count =
            self.for_each_replacement(text, template, MAX_REPLACE_MATCHES, MAX_REPLACE_BYTES, |range, rep| {
                out.push_str(&text[last..range.start]);
                out.push_str(rep);
                last = range.end;
                Ok(())
            })?;
        out.push_str(&text[last..]);
        Ok((out, count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(p: &str) -> SearchQuery {
        SearchQuery { pattern: p.into(), ..Default::default() }
    }

    #[test]
    fn replace_budget_failure_leaves_document_and_history_untouched() {
        let mut doc = Document::from_bytes(b"apple pear apple", None);
        let searcher = q("apple").searcher().unwrap();
        assert!(searcher.replace_all_in_budget(&mut doc, "orange", 1, 100, usize::MAX).is_err());
        assert!(searcher.replace_all_in_budget(&mut doc, "orange", 10, 7, usize::MAX).is_err());
        assert_eq!(doc.to_text(), "apple pear apple");
        assert!(!doc.is_dirty());
        assert_eq!(searcher.replace_all_in_budget(&mut doc, "orange", 2, 12, usize::MAX).unwrap(), 2);
        assert_eq!(doc.to_text(), "orange pear orange");
        doc.undo();
        assert_eq!(doc.to_text(), "apple pear apple");
    }

    #[test]
    fn plain_case_insensitive() {
        assert_eq!(q("a.b").find_all("A.B axb").unwrap().len(), 1);
    }

    #[test]
    fn whole_word_and_case() {
        let query = SearchQuery { whole_word: true, case_sensitive: true, ..q("cat") };
        assert_eq!(query.find_all("cat concat Cat cat").unwrap().len(), 2);
    }

    #[test]
    fn wraps_around() {
        let m = q("x").find_next("x_x", 2).unwrap().unwrap();
        assert_eq!(m.range, 2..3);
        let m = q("x").find_next("x_x", 3).unwrap().unwrap();
        assert_eq!(m.range, 0..1);
        let m = q("x").find_prev("x_x", 0).unwrap().unwrap();
        assert_eq!(m.range, 2..3);
    }

    #[test]
    fn regex_groups() {
        let query = SearchQuery { use_regex: true, ..q(r"(\d+)-(\d+)") };
        assert_eq!(query.replace_all("1-2 3-4", "$2-$1").unwrap(), ("2-1 4-3".to_owned(), 2));
        let m = query.find_next("x 1-2", 0).unwrap().unwrap();
        assert_eq!(query.replacement_for("x 1-2", &m, "$2$1").unwrap(), "21");
    }

    #[test]
    fn named_groups_and_literal_dollars() {
        let query = SearchQuery { use_regex: true, ..q(r"(?P<k>\w+)=(?P<v>\w+)") };
        assert_eq!(query.replace_all("a=1 b=2", "${v}:$k").unwrap().0, "1:a 2:b");
        assert_eq!(query.replace_all("a=1", "$$5").unwrap().0, "$5");
    }

    #[test]
    fn plain_replace_is_literal() {
        assert_eq!(q("a").replace_all("aa", "$1").unwrap(), ("$1$1".to_owned(), 2));
    }

    #[test]
    fn hostile_patterns_are_refused_or_stay_cheap() {
        // Exponential-size repetition is refused at compile time (size limit), not allowed to allocate gigabytes.
        let huge = SearchQuery { use_regex: true, ..q("((a{100}){100}){100}") };
        assert!(huge.searcher().is_err());
        // Nested quantifiers (classic ReDoS) run in linear time because the engine has no backtracking.
        let redos = SearchQuery { use_regex: true, ..q("(a+)+$") };
        let text = format!("{}b", "a".repeat(50_000));
        let start = std::time::Instant::now();
        assert!(redos.find_all(&text).unwrap().is_empty());
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    }

    #[test]
    fn bad_regex_errors_at_compile_time() {
        let query = SearchQuery { use_regex: true, ..q("(") };
        assert!(query.searcher().is_err());
        assert!(query.find_all("x").is_err());
    }

    #[test]
    fn empty_pattern_and_empty_matches_are_ignored() {
        assert!(q("").find_all("abc").unwrap().is_empty());
        let star = SearchQuery { use_regex: true, ..q("x*") };
        assert_eq!(star.find_all("axxb").unwrap().iter().map(|m| m.range.clone()).collect::<Vec<_>>(), vec![1..3]);
    }

    #[test]
    fn multiline_anchors_and_unicode() {
        let query = SearchQuery { use_regex: true, ..q("^é.*$") };
        assert_eq!(query.find_all("a\néa\nb\nébc").unwrap().len(), 2);
        assert_eq!(q("日本").find_all("x日本y日本").unwrap().len(), 2);
    }

    #[test]
    fn count_caps_and_cancels() {
        let s = q("a").searcher().unwrap();
        let text = "a".repeat(1000);
        assert_eq!(s.count(text.as_str(), 5000, &AtomicBool::new(false)), MatchCount { count: 1000, capped: false });
        assert_eq!(s.count(text.as_str(), 10, &AtomicBool::new(false)), MatchCount { count: 10, capped: true });
        let cancelled = s.count(text.as_str(), 5000, &AtomicBool::new(true));
        assert!(cancelled.capped && cancelled.count < 1000);
    }

    #[test]
    fn find_in_range_respects_bounds_and_limit() {
        let s = q("ab").searcher().unwrap();
        let text = "ab_ab_ab_ab";
        assert_eq!(s.find_in_range(text, 3..9, 10), vec![3..5, 6..8]);
        assert_eq!(s.find_in_range(text, 0..11, 2).len(), 2);
    }

    #[test]
    fn bounded_navigation_never_returns_crossing_matches_or_leaves_scope() {
        let literal = q("ab").searcher().unwrap();
        assert_eq!(literal.find_next_in_range("ab_ab", 0..3, 0), Some(0..2));
        assert_eq!(literal.find_next_in_range("ab_ab", 0..3, 2), Some(0..2));
        assert_eq!(literal.find_prev_in_range("ab_ab", 2..5, 5), Some(3..5));

        let regex =
            SearchQuery { pattern: "a[^b]*b".into(), use_regex: true, ..Default::default() }.searcher().unwrap();
        assert_eq!(regex.find_next_in_range("a---b a---b", 0..5, 0), Some(0..5));
        assert_eq!(regex.find_next_in_range("a---b a---b", 0..4, 0), None);
        assert_eq!(regex.find_prev_in_range("a---b a---b", 6..11, 11), Some(6..11));
    }

    #[test]
    fn bounded_navigation_wraps_to_a_match_containing_the_caret() {
        let s = q("abc").searcher().unwrap();
        assert_eq!(s.find_next_in_range("abc", 0..3, 1), Some(0..3));
        assert_eq!(s.find_prev_in_range("abc", 0..3, 1), Some(0..3));
    }

    #[test]
    fn bounded_navigation_handles_unicode_and_multiline_anchors() {
        let unicode = q("日本").searcher().unwrap();
        assert_eq!(unicode.find_next_in_range("x日本y日本", 1..7, 1), Some(1..7));
        let anchored = SearchQuery { pattern: "^é$".into(), use_regex: true, ..Default::default() }.searcher().unwrap();
        assert_eq!(anchored.find_next_in_range("a\né\nb", 2..4, 2), Some(2..4));
    }

    #[test]
    fn escaping_matches_the_regex_crate_for_every_ascii_character_and_some_unicode() {
        for code in 0u8..=127 {
            let text = (code as char).to_string();
            assert_eq!(escape(&text), regex::escape(&text), "{code}");
        }
        for text in ["a.b*c", "(x|y)+", "é日😀-~#&", "", "\\d{2}"] {
            assert_eq!(escape(text), regex::escape(text), "{text:?}");
        }
        let query = SearchQuery { pattern: "1+1=(2)?".into(), ..Default::default() };
        let searcher = query.searcher().unwrap();
        let never = AtomicBool::new(false);
        assert_eq!(searcher.count(&Buffer::from_text("1+1=(2)? and 1+1=(2)?"), 100, &never).count, 2);
    }

    #[test]
    fn replace_all_streaming_switch_and_scoped_replace_match_naive_oracle() {
        // Exercise both sides of the STREAM_SWITCH (128) boundary plus scoped regex capture expansion.
        let line = "item_foo alpha é ";
        let text = line.repeat(600); // 600 matches -> triggers streaming switch at 128
        let mut doc = Document::from_bytes(text.as_bytes(), None);
        let lit = q("foo").searcher().unwrap();
        let n = lit.replace_all_in(&mut doc, "BAR_LONG").unwrap();
        assert_eq!(n, 600);
        assert_eq!(doc.to_text(), text.replace("foo", "BAR_LONG"));
        doc.undo();
        assert_eq!(doc.to_text(), text);
        doc.redo();
        assert_eq!(doc.to_text(), text.replace("foo", "BAR_LONG"));

        // Scoped replacement across middle section leaves prefix/suffix outside scope untouched.
        let mut scoped_doc = Document::from_bytes(text.as_bytes(), None);
        let re =
            SearchQuery { pattern: r"item_(foo)".into(), use_regex: true, ..Default::default() }.searcher().unwrap();
        let start = line.len() * 10;
        let end = line.len() * 400;
        let (sc_count, new_scope) =
            re.replace_all_in_scope_limited(&mut scoped_doc, start..end, "[$1]", usize::MAX, usize::MAX).unwrap();
        assert_eq!(sc_count, 390);
        let result = scoped_doc.to_text();
        assert_eq!(&result[..start], &text[..start]);
        assert_eq!(&result[new_scope.end..], &text[end..]);
        assert!(result[new_scope.clone()].starts_with("[foo] alpha"));
        assert_eq!(result[new_scope].matches("[foo] alpha").count(), 390);

        // Budget failure in streaming mode leaves the original document untouched.
        let mut fail_doc = Document::from_bytes(text.as_bytes(), None);
        assert!(lit.replace_all_in_limited(&mut fail_doc, "MUCH_LONGER_TEXT", text.len() + 100, usize::MAX).is_err());
        assert_eq!(fail_doc.to_text(), text);
        assert!(!fail_doc.is_dirty());
    }

    #[test]
    fn parallel_replace_all_triggered_above_4mib_matches_naive_oracle() {
        let unit = "item_alpha beta gamma é \n";
        let text = unit.repeat((5 * 1024 * 1024) / unit.len());
        let mut doc = Document::from_bytes(text.as_bytes(), None);
        let s = q("alpha").searcher().unwrap();
        let count = s.replace_all_in(&mut doc, "OMEGA_LONG").unwrap();
        let expected_count = text.matches("alpha").count();
        assert_eq!(count, expected_count);
        assert_eq!(doc.to_text(), text.replace("alpha", "OMEGA_LONG"));
        doc.undo();
        assert_eq!(doc.to_text(), text);
    }

    #[test]
    fn count_in_range_excludes_boundary_straddling_matches_and_matches_find_all() {
        let text = "banana foo_bar foobar aaaa\nbar baz ana\n";
        let buf = Buffer::from_text(text);
        let cancel = AtomicBool::new(false);

        // Boundary-straddling literal, whole-word, repeating-prefix ("ana"), and greedy regex ("a+")
        for query in [
            q("foo"),
            SearchQuery { pattern: "foo".into(), whole_word: true, ..Default::default() },
            q("ana"),
            SearchQuery { pattern: "a+".into(), use_regex: true, ..Default::default() },
            SearchQuery { pattern: r"\b\w+\b".into(), use_regex: true, ..Default::default() },
        ] {
            let s = query.searcher().unwrap();
            let all = s.find_all(&buf);
            for start in (0..=text.len()).filter(|i| text.is_char_boundary(*i)) {
                for end in (start..=text.len()).filter(|i| text.is_char_boundary(*i)) {
                    let expected = all.iter().filter(|r| r.start >= start && r.end <= end).count();
                    let got_buf = s.count_in_range(&buf, start..end, usize::MAX, &cancel);
                    let got_str = s.count_in_range(text, start..end, usize::MAX, &cancel);
                    assert_eq!(got_buf, MatchCount { count: expected, capped: false }, "{query:?} {start}..{end}");
                    assert_eq!(got_str, MatchCount { count: expected, capped: false }, "{query:?} {start}..{end}");
                }
            }
        }

        // Cap and cancellation on count_in_range
        let s = q("a").searcher().unwrap();
        assert_eq!(s.count_in_range(&buf, 0..buf.len(), 0, &cancel), MatchCount { count: 0, capped: true });
        assert_eq!(s.count_in_range(&buf, 0..10, 2, &cancel), MatchCount { count: 2, capped: true });
        assert_eq!(
            s.count_in_range(&buf, 0..buf.len(), 100, &AtomicBool::new(true)),
            MatchCount { count: 0, capped: true }
        );
    }

    #[test]
    fn parallel_count_in_range_and_clamped_find_prev_in_range_on_large_buffer() {
        let line = "alpha needle beta\n";
        let text = line.repeat(550_000); // ~9.9 MB (> PARALLEL_COUNT_MIN)
        let buf = Buffer::from_text(&text);
        let s = SearchQuery { pattern: "needle".into(), whole_word: true, case_sensitive: true, ..Default::default() }
            .searcher()
            .unwrap();
        let cancel = AtomicBool::new(false);
        let scope = (line.len() * 100 + 8)..(text.len() - line.len() * 100 - 8);
        let expected = s.find_all(&buf).into_iter().filter(|r| r.start >= scope.start && r.end <= scope.end).count();
        assert_eq!(
            s.count_in_range(&buf, scope.clone(), usize::MAX, &cancel),
            MatchCount { count: expected, capped: false }
        );
        assert_eq!(
            s.count_in_range(text.as_str(), scope.clone(), usize::MAX, &cancel),
            MatchCount { count: expected, capped: false }
        );

        // find_prev_in_range on an unmatched scope at the tail stays clamped to scope.start
        let tail_start = text.len() - 4;
        assert_eq!(s.find_prev_in_range(&buf, tail_start..text.len(), text.len()), None);
        assert_eq!(s.find_prev_in_range(&buf, tail_start..text.len(), tail_start), None);
    }

    #[test]
    fn apply_preserve_case_handles_upper_lower_title_mixed_and_non_alpha() {
        assert_eq!(apply_preserve_case("FOO", "bar"), "BAR");
        assert_eq!(apply_preserve_case("FOO_123", "bar_456"), "BAR_456");
        assert_eq!(apply_preserve_case("A", "bar"), "BAR");
        assert_eq!(apply_preserve_case("foo", "BAR"), "bar");
        assert_eq!(apply_preserve_case("foo_123", "BAR_456"), "bar_456");
        assert_eq!(apply_preserve_case("Foo", "bAR"), "Bar");
        assert_eq!(apply_preserve_case("Foo_bar", "baz_qux"), "Baz_qux");
        assert_eq!(apply_preserve_case("fooBar", "BazQux"), "BazQux");
        assert_eq!(apply_preserve_case("FoO", "bar"), "bar");
        assert_eq!(apply_preserve_case("123", "AbC"), "AbC");
        assert_eq!(apply_preserve_case("", "AbC"), "AbC");
        assert_eq!(apply_preserve_case("Foo", ""), "");
        assert_eq!(apply_preserve_case("ÉCLAIR", "café"), "CAFÉ");
        assert_eq!(apply_preserve_case("Éclair", "CAFÉ"), "Café");
    }

    #[test]
    fn searcher_preserve_case_applies_to_single_and_all_replacements() {
        let s = q("foo").searcher().unwrap().with_preserve_case(true);
        assert!(s.preserve_case());
        assert_eq!(s.replacement_at("FOO Foo foo foO", 0..3, "bar").unwrap(), Some("BAR".into()));
        assert_eq!(s.replacement_at("FOO Foo foo foO", 4..7, "bar").unwrap(), Some("Bar".into()));
        assert_eq!(s.replacement_at("FOO Foo foo foO", 8..11, "BAR").unwrap(), Some("bar".into()));
        assert_eq!(s.replacement_at("FOO Foo foo foO", 12..15, "bAz").unwrap(), Some("bAz".into()));

        let (replaced, count) = s.replace_all_str("FOO Foo foo foO", "bAz").unwrap();
        assert_eq!(count, 4);
        assert_eq!(replaced, "BAZ Baz baz bAz");

        let mut doc = Document::from_bytes(b"FOO Foo foo foO", None);
        assert_eq!(s.replace_all_in(&mut doc, "bAz").unwrap(), 4);
        assert_eq!(doc.to_text(), "BAZ Baz baz bAz");

        let re = SearchQuery { pattern: r"(foo)".into(), use_regex: true, ..Default::default() }
            .searcher()
            .unwrap()
            .with_preserve_case(true);
        let (re_out, re_count) = re.replace_all_str("FOO Foo foo", "bar_$1").unwrap();
        assert_eq!(re_count, 3);
        assert_eq!(re_out, "BAR_FOO Bar_foo bar_foo");
    }
}
