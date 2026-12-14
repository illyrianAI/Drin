//! Find / replace across a folder, reusing the editor's search engine and document model.

use crate::ignore::{is_hidden, is_skipped_dir, looks_binary};
use crate::search_read::{read_text_bytes, read_text_bytes_guarded, read_up_to, BINARY_SNIFF, LARGE_SERIAL_BYTES};
use app_io::{files, FileStamp};
use editor_core::{decode_text, LineCol, SearchError, SearchQuery};
use std::{
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
};

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub max_results: usize,
    pub max_file_bytes: u64,
    pub include_hidden: bool,
    /// Only files with one of these extensions (case-insensitive); empty = all text files.
    pub extensions: Vec<String>,
    /// Comma-separated include glob patterns (e.g. `*.rs, crates/**`); empty = include all.
    pub include: String,
    /// Comma-separated exclude glob patterns (e.g. `target/**, *.lock`); empty = exclude none.
    pub exclude: String,
    /// When true, replacements adapt to the casing of each matched span (`AB`).
    pub preserve_case: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            max_results: 5000,
            max_file_bytes: 5 * 1024 * 1024,
            include_hidden: false,
            extensions: Vec::new(),
            include: String::new(),
            exclude: String::new(),
            preserve_case: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub pos: LineCol,
    /// Byte range of the match within the file text (LF-normalised).
    pub range: Range<usize>,
    pub line_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHits {
    pub path: PathBuf,
    pub hits: Vec<Hit>,
    pub stamp: Option<FileStamp>,
}

/// Stream files depth-first without collecting paths or recursing on the call stack.
/// Bound simultaneously open directory handles independently of the folder size.
const MAX_WALK_DEPTH: usize = 128;

fn walk<'a>(
    root: &'a Path,
    opts: &'a SearchOptions,
    globs: &'a CompiledGlobs,
    cancel: &'a AtomicBool,
) -> impl Iterator<Item = PathBuf> + 'a {
    let mut stack: Vec<_> = std::fs::read_dir(root).into_iter().collect();
    std::iter::from_fn(move || loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Some(next) = stack.last_mut()?.next() else {
            stack.pop();
            continue;
        };
        let Ok(e) = next else { continue };
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue; // symlinks are skipped to avoid cycles
        }
        let raw_name = e.file_name();
        if !opts.include_hidden && raw_name.to_str().is_some_and(|n| n.starts_with('.')) {
            continue;
        }
        let path = e.path();
        if !opts.include_hidden && is_hidden(&path) {
            continue;
        }
        if ft.is_dir() {
            let name = raw_name.to_string_lossy();
            if stack.len() < MAX_WALK_DEPTH && !is_skipped_dir(&name) && !globs.excludes_dir(root, &path) {
                if let Ok(read) = std::fs::read_dir(path) {
                    stack.push(read);
                }
            }
        } else if ft.is_file() {
            #[cfg(windows)]
            if e.metadata().is_ok_and(|m| m.len() > opts.max_file_bytes) {
                continue;
            }
            if path_allowed_compiled(root, &path, opts, globs) {
                return Some(path);
            }
        }
    })
}

fn extension_allowed(path: &Path, allowed: &[String]) -> bool {
    allowed.is_empty()
        || path.extension().and_then(|e| e.to_str()).is_some_and(|e| allowed.iter().any(|a| a.eq_ignore_ascii_case(e)))
}

struct CompiledGlob {
    tokens: Vec<GlobTok>,
    has_slash: bool,
}

impl CompiledGlob {
    fn new(raw: &str) -> Self {
        let mut norm = normalize_glob_str(raw);
        if norm.ends_with('/') {
            norm.push_str("**");
        }
        let has_slash = norm.contains('/');
        let tokens = tokenize_glob(&norm);
        Self { tokens, has_slash }
    }

    fn matches(&self, rel_norm: &str) -> bool {
        if self.has_slash {
            glob_match_compiled(&self.tokens, rel_norm)
        } else {
            let basename = rel_norm.rsplit('/').next().unwrap_or(rel_norm);
            glob_match_compiled(&self.tokens, basename) || glob_match_compiled(&self.tokens, rel_norm)
        }
    }
}

struct CompiledGlobs {
    include: Vec<CompiledGlob>,
    exclude: Vec<CompiledGlob>,
}

impl CompiledGlobs {
    fn from_opts(opts: &SearchOptions) -> Self {
        let parse =
            |s: &str| s.split(',').map(str::trim).filter(|p| !p.is_empty()).map(CompiledGlob::new).collect::<Vec<_>>();
        Self { include: parse(&opts.include), exclude: parse(&opts.exclude) }
    }

    fn is_empty(&self) -> bool {
        self.include.is_empty() && self.exclude.is_empty()
    }

    fn excludes_dir(&self, root: &Path, dir: &Path) -> bool {
        if self.exclude.is_empty() {
            return false;
        }
        let rel = dir.strip_prefix(root).unwrap_or(dir);
        let rel_norm = normalize_glob_str(&rel.to_string_lossy());
        let probe = format!("{rel_norm}/");
        self.exclude.iter().any(|g| g.matches(&rel_norm) || g.matches(&probe))
    }
}

fn path_allowed_compiled(root: &Path, path: &Path, opts: &SearchOptions, globs: &CompiledGlobs) -> bool {
    if !extension_allowed(path, &opts.extensions) {
        return false;
    }
    if globs.is_empty() {
        return true;
    }
    let rel = path.strip_prefix(root).unwrap_or(path);
    let rel_norm = normalize_glob_str(&rel.to_string_lossy());
    if !globs.include.is_empty() && !globs.include.iter().any(|g| g.matches(&rel_norm)) {
        return false;
    }
    if !globs.exclude.is_empty() && globs.exclude.iter().any(|g| g.matches(&rel_norm)) {
        return false;
    }
    true
}

#[derive(Clone, Copy)]
enum GlobTok {
    Literal(char),
    Question,
    Star,
    DoubleStar,
    DoubleStarSlash,
}

fn normalize_glob_str(s: &str) -> String {
    let mut norm = s.replace('\\', "/");
    while let Some(rest) = norm.strip_prefix("./") {
        norm = rest.to_owned();
    }
    while let Some(rest) = norm.strip_prefix('/') {
        norm = rest.to_owned();
    }
    norm
}

fn tokenize_glob(pattern: &str) -> Vec<GlobTok> {
    let p_chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::with_capacity(p_chars.len());
    let mut i = 0;
    while i < p_chars.len() {
        if p_chars[i] == '*' && p_chars.get(i + 1) == Some(&'*') {
            while i < p_chars.len() && p_chars[i] == '*' {
                i += 1;
            }
            if p_chars.get(i) == Some(&'/') {
                tokens.push(GlobTok::DoubleStarSlash);
                i += 1;
            } else {
                tokens.push(GlobTok::DoubleStar);
            }
        } else {
            let tok = match p_chars[i] {
                '*' => GlobTok::Star,
                '?' => GlobTok::Question,
                c => GlobTok::Literal(c),
            };
            tokens.push(tok);
            i += 1;
        }
    }
    tokens
}

fn glob_match_tokens(pattern: &str, text: &str) -> bool {
    glob_match_compiled(&tokenize_glob(pattern), text)
}

fn glob_match_compiled(tokens: &[GlobTok], text: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let mut prev = vec![false; n + 1];
    let mut next = vec![false; n + 1];
    prev[0] = true;

    for &tok in tokens {
        next.fill(false);
        match tok {
            GlobTok::Literal(c) => {
                for j in 0..n {
                    if prev[j] && t[j] == c {
                        next[j + 1] = true;
                    }
                }
            }
            GlobTok::Question => {
                for j in 0..n {
                    if prev[j] && t[j] != '/' {
                        next[j + 1] = true;
                    }
                }
            }
            GlobTok::Star => {
                let mut active = false;
                for j in 0..=n {
                    if prev[j] {
                        active = true;
                    }
                    if active {
                        next[j] = true;
                    }
                    if j < n && t[j] == '/' {
                        active = false;
                    }
                }
            }
            GlobTok::DoubleStar => {
                let mut active = false;
                for j in 0..=n {
                    if prev[j] {
                        active = true;
                    }
                    if active {
                        next[j] = true;
                    }
                }
            }
            GlobTok::DoubleStarSlash => {
                let mut active = false;
                for j in 0..=n {
                    if prev[j] {
                        next[j] = true;
                        active = true;
                    }
                    if active && j < n && t[j] == '/' {
                        next[j + 1] = true;
                    }
                }
            }
        }
        std::mem::swap(&mut prev, &mut next);
    }
    prev[n]
}

/// Matches a relative path against a single glob pattern supporting `*`, `?`, and `**`.
/// Patterns without `/` match against either the full relative path or the file name.
pub fn matches_glob(pattern: &str, rel_path: &str) -> bool {
    let mut pat = normalize_glob_str(pattern.trim());
    if pat.is_empty() {
        return false;
    }
    if pat.ends_with('/') {
        pat.push_str("**");
    }
    let path = normalize_glob_str(rel_path);
    if !pat.contains('/') {
        let file_name = path.rsplit('/').next().unwrap_or(&path);
        glob_match_tokens(&pat, file_name) || glob_match_tokens(&pat, &path)
    } else {
        glob_match_tokens(&pat, &path)
    }
}

/// Matches a relative path against a comma-separated list of glob patterns (e.g. `*.rs, crates/**`).
pub fn matches_glob_list(patterns: &str, rel_path: &str) -> bool {
    patterns.split(',').map(str::trim).filter(|p| !p.is_empty()).any(|pat| matches_glob(pat, rel_path))
}

/// How far before and after a hit the shown line excerpt reaches (a minified file is one huge line, and scanning
/// all of it for every hit would be quadratic).
const EXCERPT_BEFORE: usize = 120;
const EXCERPT_AFTER: usize = 400;

/// The line containing `offset`, trimmed and capped at 200 characters. Lines longer than the excerpt window show
/// the part around the hit instead of their start.
fn line_at(text: &str, offset: usize) -> String {
    let mut from = offset.saturating_sub(EXCERPT_BEFORE);
    while !text.is_char_boundary(from) {
        from -= 1;
    }
    let mut to = (offset + EXCERPT_AFTER).min(text.len());
    while !text.is_char_boundary(to) {
        to += 1;
    }
    let before = text.get(from..offset).unwrap_or("");
    let start = memchr::memrchr(b'\n', before.as_bytes()).map_or(from, |i| from + i + 1);
    let after = text.get(offset..to).unwrap_or("");
    let end = memchr::memchr(b'\n', after.as_bytes()).map_or(to, |i| offset + i);
    let excerpt = text.get(start..end).unwrap_or("").trim();
    if excerpt.len() <= 200 {
        return excerpt.to_owned();
    }
    // Advance without reallocating a growing string for each hit on a minified line.
    let mut chars = excerpt.chars();
    let _ = chars.nth(199);
    excerpt[..excerpt.len() - chars.as_str().len()].to_owned()
}

/// Turns increasing byte offsets into line/column positions without rescanning from the start each time
/// (so a file with thousands of hits is searched in linear time).
struct LineLocator {
    offset: usize,
    line: usize,
    /// Characters between the line start and `offset`, kept so a second hit on a long line counts only the new part.
    col: usize,
}

impl LineLocator {
    fn new() -> Self {
        Self { offset: 0, line: 1, col: 0 }
    }

    /// `offset` must not be smaller than the previous call's.
    fn locate(&mut self, text: &str, offset: usize) -> LineCol {
        let skipped = text.as_bytes().get(self.offset..offset).unwrap_or_default();
        let mut count = 0usize;
        let mut last = None;
        for pos in memchr::memchr_iter(b'\n', skipped) {
            count += 1;
            last = Some(pos);
        }
        let char_count = |s: &str| if s.is_ascii() { s.len() } else { s.chars().count() };
        match last {
            Some(last_pos) => {
                self.line += count;
                self.col = text.get(self.offset + last_pos + 1..offset).map_or(0, char_count);
            }
            None => self.col += text.get(self.offset..offset).map_or(0, char_count),
        }
        self.offset = offset;
        LineCol { line: self.line, col: self.col + 1 }
    }
}

/// Paths pulled per lock acquisition by each worker in [`search_folder`].
const SEARCH_CHUNK: usize = 16;
const STREAM_CHUNK_BYTES: usize = LARGE_SERIAL_BYTES as usize;

struct WorkerScratch<'a> {
    raw: Vec<u8>,
    norm: String,
    long_line_margin: Option<usize>,
    cancel: &'a AtomicBool,
}

impl<'a> WorkerScratch<'a> {
    fn new(query: &SearchQuery, cancel: &'a AtomicBool) -> Self {
        // Each case-insensitive scalar can match up to four input bytes. Reserve enough
        // lookahead both to decide the last hit and to produce its full right excerpt.
        let max_bytes = if query.case_sensitive { query.pattern.len() } else { query.pattern.chars().count() * 4 };
        let margin = max_bytes.max(EXCERPT_AFTER + 4);
        let long_line_margin =
            (!query.use_regex && !query.whole_word && margin < STREAM_CHUNK_BYTES / 2).then_some(margin);
        Self { raw: Vec::new(), norm: String::new(), long_line_margin, cancel }
    }
}

/// Shared by small files and the guarded whole-file fallback.
fn search_decoded(bytes: &[u8], searcher: &editor_core::Searcher, limit: usize) -> Vec<Hit> {
    let decoded = decode_text(bytes);
    let text: &str = &decoded.text;
    let mut locator = LineLocator::new();
    searcher
        .find_in_range(text, 0..text.len(), limit)
        .into_iter()
        .map(|range| Hit { pos: locator.locate(text, range.start), line_text: line_at(text, range.start), range })
        .collect()
}

fn normalize_crlf_into(src: &str, out: &mut String) {
    out.clear();
    out.reserve(src.len());
    for (i, part) in src.split("\r\n").enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(part);
    }
}

/// Attempts a bounded 256 KiB streaming search over a large UTF-8 file for `line_safe` queries.
/// Returns `Ok(Some(hits))` when handled in streaming mode, `Ok(None)` when a fallback to
/// whole-file search is needed (e.g. UTF-16 or whole-word matching on a long line), or `Err`
/// when the file should be skipped (binary/IO/too-large/changed).
fn try_search_streamed(
    path: &Path,
    searcher: &editor_core::Searcher,
    opts: &SearchOptions,
    limit: usize,
    scratch: &mut WorkerScratch<'_>,
) -> Result<Option<(Vec<Hit>, FileStamp)>, ()> {
    let mut fallback = false;
    let outcome = files::read_nofollow_with(path, opts.max_file_bytes, |reader, len| {
        if scratch.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("search cancelled"));
        }
        if len <= LARGE_SERIAL_BYTES {
            // Small file: read directly into reusable worker scratch buffer (zero per-file alloc).
            scratch.raw.clear();
            let cap = usize::try_from(len.saturating_add(1)).unwrap_or(0);
            scratch.raw.reserve(cap);
            let mut head = [0u8; BINARY_SNIFF];
            let n = read_up_to(reader, &mut head)?;
            if looks_binary(&head[..n]) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "binary workspace file"));
            }
            scratch.raw.extend_from_slice(&head[..n]);
            if n == head.len() {
                reader.read_to_end(&mut scratch.raw)?;
            }
            return Ok(search_decoded(&scratch.raw, searcher, limit));
        }

        if !searcher.is_line_safe() {
            fallback = true;
            return Err(io::Error::other("fallback"));
        }

        // Large file (> 256 KiB) with line-safe query: stream in 256 KiB line-aligned chunks.
        let buf = &mut scratch.raw;
        buf.resize(STREAM_CHUNK_BYTES, 0);
        let mut valid = read_up_to(reader, &mut buf[..BINARY_SNIFF])?;
        let mut eof = valid < BINARY_SNIFF;
        if looks_binary(&buf[..valid]) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "binary workspace file"));
        }
        if buf[..valid].starts_with(&[0xFF, 0xFE]) || buf[..valid].starts_with(&[0xFE, 0xFF]) {
            fallback = true;
            return Err(io::Error::other("utf16 fallback"));
        }
        // Strip UTF-8 BOM if present (after computing `eof` from the raw read count).
        if buf[..valid].starts_with(&[0xEF, 0xBB, 0xBF]) {
            buf.copy_within(3..valid, 0);
            valid -= 3;
        }

        let mut hits = Vec::new();
        let mut lf_offset = 0usize;
        let mut line_no = 1usize;
        let mut col = 0;
        let mut prefix = 0;

        loop {
            if scratch.cancel.load(Ordering::Relaxed) {
                return Err(io::Error::other("search cancelled"));
            }
            if !eof && valid < buf.len() {
                valid += read_up_to(reader, &mut buf[valid..])?;
                // A short read from read_up_to means EOF. Process that final partial
                // line immediately, even when the query needs full-line semantics.
                eof = valid < buf.len();
            }
            if valid == 0 {
                break;
            }
            let cut = if eof { Some(valid) } else { memchr::memrchr(b'\n', &buf[..valid]).map(|nl| nl + 1) };
            let (raw_len, margin) = match (cut, scratch.long_line_margin) {
                (Some(end), _) => (end, 0),
                (None, Some(margin)) => (valid, margin),
                (None, None) => {
                    fallback = true;
                    return Err(io::Error::other("long line fallback"));
                }
            };
            let chunk_raw = match std::str::from_utf8(&buf[..raw_len]) {
                Ok(s) => s,
                // A chunk boundary can split a multibyte character. Decode its bytes next time.
                Err(e) if margin != 0 && e.error_len().is_none() => {
                    std::str::from_utf8(&buf[..e.valid_up_to()]).map_err(io::Error::other)?
                }
                Err(_) => {
                    fallback = true;
                    return Err(io::Error::other("non-utf8 fallback"));
                }
            };
            let chunk_text: &str = if memchr::memchr(b'\r', chunk_raw.as_bytes()).is_some() {
                normalize_crlf_into(chunk_raw, &mut scratch.norm);
                &scratch.norm
            } else {
                chunk_raw
            };

            // Keep a small prefix for display only. Restart the matcher at the first
            // undecided byte, or after a hit spanning it, preserving non-overlapping order.
            let searchable = &chunk_text[prefix..];
            let mut advance = searchable.len().saturating_sub(margin);
            while !searchable.is_char_boundary(advance) {
                advance -= 1;
            }
            let mut locator = LineLocator { offset: 0, line: line_no, col };
            let rem = limit.saturating_sub(hits.len());
            for r in searcher.find_in_range(searchable, 0..advance, rem) {
                let pos = locator.locate(searchable, r.start);
                let line_text = line_at(chunk_text, prefix + r.start);
                hits.push(Hit { pos, line_text, range: (lf_offset + r.start)..(lf_offset + r.end) });
                advance = advance.max(r.end);
            }
            lf_offset += advance;
            let consumed = if margin == 0 {
                line_no += memchr::memchr_iter(b'\n', searchable.as_bytes()).count();
                col = 0;
                prefix = 0;
                raw_len
            } else {
                // No newline, so raw and normalised offsets agree in this chunk.
                col = locator.locate(searchable, advance).col - 1;
                let end = prefix + advance;
                let mut from = end.saturating_sub(EXCERPT_BEFORE);
                while !chunk_text.is_char_boundary(from) {
                    from -= 1;
                }
                prefix = end - from;
                from
            };
            buf.copy_within(consumed..valid, 0);
            valid -= consumed;

            if hits.len() >= limit {
                // Drain remaining bytes so `read_nofollow_with` verifies exact size and unchanged stamp.
                while !eof {
                    if scratch.cancel.load(Ordering::Relaxed) {
                        return Err(io::Error::other("search cancelled"));
                    }
                    eof = read_up_to(reader, buf)? < buf.len();
                }
                break;
            }
        }
        Ok(hits)
    });

    if fallback {
        return Ok(None);
    }
    match outcome {
        Ok((hits, stamp)) => Ok(Some((hits, stamp))),
        Err(_) => Err(()),
    }
}

/// Searches one file and returns its hits (up to `limit`), or `None` if skipped or unmatched.
fn search_one_file(
    path: PathBuf,
    searcher: &editor_core::Searcher,
    opts: &SearchOptions,
    limit: usize,
    large_lock: Option<&Mutex<()>>,
    scratch: &mut WorkerScratch<'_>,
) -> Option<FileHits> {
    if limit == 0 {
        return None;
    }
    let (hits, stamp) = match try_search_streamed(&path, searcher, opts, limit, scratch).ok()? {
        Some(found) => found,
        None => {
            if scratch.cancel.load(Ordering::Relaxed) {
                return None;
            }
            let read = read_text_bytes_guarded(&path, opts, large_lock)?;
            (search_decoded(read.bytes(), searcher, limit), read.stamp())
        }
    };
    (!hits.is_empty()).then_some(FileHits { path, hits, stamp: Some(stamp) })
}

struct PathQueue<I> {
    seed: Vec<PathBuf>,
    iter: I,
}

impl<I: Iterator<Item = PathBuf>> PathQueue<I> {
    fn take_chunk(&mut self, out: &mut Vec<PathBuf>, count: usize) {
        if !self.seed.is_empty() {
            let take = count.min(self.seed.len());
            let start = self.seed.len() - take;
            out.extend(self.seed.drain(start..));
        }
        while out.len() < count {
            let Some(path) = self.iter.next() else { break };
            out.push(path);
        }
    }
}

fn search_serial(
    query: &SearchQuery,
    iter: impl Iterator<Item = PathBuf>,
    searcher: &editor_core::Searcher,
    opts: &SearchOptions,
    cancel: &AtomicBool,
) -> Vec<FileHits> {
    let mut results = Vec::new();
    let mut total = 0usize;
    let mut scratch = WorkerScratch::new(query, cancel);
    for path in iter {
        if cancel.load(Ordering::Relaxed) || total >= opts.max_results {
            break;
        }
        let rem = opts.max_results - total;
        if let Some(fh) = search_one_file(path, searcher, opts, rem, None, &mut scratch) {
            total += fh.hits.len();
            results.push(fh);
        }
    }
    results.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    results
}

/// Streams text files up to 128 directory levels under `root` across available CPU cores.
/// Uses at most one `std::thread::scope` per call (no persistent threads), stops early at
/// `max_results` hits or when `cancel` is set, and streams large UTF-8 files in 256 KiB chunks
/// (serialising only fallback whole-file reads via `large_lock`).
pub fn search_folder(
    root: &Path,
    query: &SearchQuery,
    opts: &SearchOptions,
    cancel: &AtomicBool,
) -> Result<Vec<FileHits>, SearchError> {
    if query.is_empty() || opts.max_results == 0 {
        return Ok(Vec::new());
    }
    let searcher = query.searcher()?; // compiled once for the whole folder
    if cancel.load(Ordering::Relaxed) {
        return Ok(Vec::new());
    }
    let globs = CompiledGlobs::from_opts(opts);
    let max_cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut iter = walk(root, opts, &globs, cancel);
    if max_cpus <= 1 {
        return Ok(search_serial(query, iter, &searcher, opts, cancel));
    }

    // Pull a bounded seed chunk first so small folders run directly without spawning threads.
    let seed_cap = max_cpus.saturating_mul(SEARCH_CHUNK);
    let mut seed = Vec::with_capacity(seed_cap.min(256));
    for path in iter.by_ref().take(seed_cap) {
        seed.push(path);
    }
    if seed.is_empty() {
        return Ok(Vec::new());
    }
    let workers = (seed.len() / SEARCH_CHUNK).clamp(1, max_cpus);
    if workers <= 1 {
        return Ok(search_serial(query, seed.into_iter().chain(iter), &searcher, opts, cancel));
    }

    let queue = Mutex::new(PathQueue { seed, iter });
    let large_lock = Mutex::new(());
    let shared_total = AtomicUsize::new(0);
    let stop = || cancel.load(Ordering::Relaxed) || shared_total.load(Ordering::Relaxed) >= opts.max_results;
    let run_worker = || {
        let mut local = Vec::new();
        let mut chunk = Vec::with_capacity(SEARCH_CHUNK);
        let mut scratch = WorkerScratch::new(query, cancel);
        while !stop() {
            chunk.clear();
            queue.lock().unwrap_or_else(|p| p.into_inner()).take_chunk(&mut chunk, SEARCH_CHUNK);
            if chunk.is_empty() {
                break;
            }
            for path in chunk.drain(..) {
                if stop() {
                    break;
                }
                let rem = opts.max_results.saturating_sub(shared_total.load(Ordering::Relaxed));
                if rem == 0 {
                    break;
                }
                if let Some(fh) = search_one_file(path, &searcher, opts, rem, Some(&large_lock), &mut scratch) {
                    shared_total.fetch_add(fh.hits.len(), Ordering::Relaxed);
                    local.push(fh);
                }
            }
        }
        local
    };

    let mut results = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers - 1);
        for _ in 0..(workers - 1) {
            handles.push(s.spawn(run_worker));
        }
        let mut out = run_worker();
        for h in handles {
            if let Ok(local) = h.join() {
                out.extend(local);
            }
        }
        out
    });

    results.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let mut total = 0usize;
    let mut keep = 0usize;
    for fh in &mut results {
        if total >= opts.max_results {
            break;
        }
        let rem = opts.max_results - total;
        if fh.hits.len() > rem {
            fh.hits.truncate(rem);
        }
        total += fh.hits.len();
        keep += 1;
    }
    results.truncate(keep);
    Ok(results)
}

/// Replaces matches in the given files (typically the paths returned by `search_folder`), preserving each file's
/// encoding and line endings and writing atomically. Returns `(path, replacements)` for changed files.
fn replace_one_file(
    path: &Path,
    searcher: &editor_core::Searcher,
    replacement: &str,
    opts: &SearchOptions,
    large_lock: Option<&Mutex<()>>,
) -> Result<Option<(PathBuf, usize)>, SearchError> {
    let Some(read) = read_text_bytes_guarded(path, opts, large_lock) else { return Ok(None) };
    let decoded = decode_text(read.bytes());
    if decoded.lossy {
        return Ok(None); // rewriting would replace its invalid bytes with U+FFFD
    }
    let (new_text, count) = searcher.replace_all_str(&decoded.text, replacement)?;
    if count == 0 {
        return Ok(None);
    }
    let (encoding, line_ending) = (decoded.encoding, decoded.line_ending);
    files::write_atomic_checked_with(path, Some(read.stamp()), |w| {
        encoding.write_bom(w)?;
        line_ending.write_str(w, encoding, &new_text)
    })
    .map_err(|e| SearchError::io(format!("{}: {e}", path.display())))?;
    Ok(Some((path.to_path_buf(), count)))
}

/// Replaces matches in the given files across available CPU cores, preserving each file's encoding and line endings
/// and writing atomically. Large files (> 256 KiB) are serialised so peak RAM stays ~1× the largest file.
pub fn replace_in_folder(
    paths: &[PathBuf],
    query: &SearchQuery,
    replacement: &str,
    opts: &SearchOptions,
) -> Result<Vec<(PathBuf, usize)>, SearchError> {
    if query.is_empty() || paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut searcher = query.searcher()?;
    searcher.set_preserve_case(opts.preserve_case);
    let max_cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let workers = (paths.len() / 8).clamp(1, max_cpus);
    if workers <= 1 {
        let mut out = Vec::new();
        for path in paths {
            if let Some(changed) = replace_one_file(path, &searcher, replacement, opts, None)? {
                out.push(changed);
            }
        }
        return Ok(out);
    }

    let next = AtomicUsize::new(0);
    let large_lock = Mutex::new(());
    let failed = AtomicBool::new(false);
    let run_worker = || -> Result<Vec<(usize, PathBuf, usize)>, SearchError> {
        let mut local = Vec::new();
        while !failed.load(Ordering::Relaxed) {
            let idx = next.fetch_add(1, Ordering::Relaxed);
            let Some(path) = paths.get(idx) else { break };
            match replace_one_file(path, &searcher, replacement, opts, Some(&large_lock)) {
                Ok(Some((p, c))) => local.push((idx, p, c)),
                Ok(None) => {}
                Err(err) => {
                    failed.store(true, Ordering::Relaxed);
                    return Err(err);
                }
            }
        }
        Ok(local)
    };
    let per_worker = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers - 1);
        for _ in 0..(workers - 1) {
            handles.push(s.spawn(run_worker));
        }
        let mut results = Vec::with_capacity(workers);
        results.push(run_worker());
        for h in handles {
            if let Ok(res) = h.join() {
                results.push(res);
            }
        }
        results
    });
    let mut indexed = Vec::new();
    for res in per_worker {
        indexed.extend(res?);
    }
    indexed.sort_unstable_by_key(|(idx, _, _)| *idx);
    Ok(indexed.into_iter().map(|(_, p, c)| (p, c)).collect())
}

/// Per-file result for a confirmed snapshot; successful writes are not reversed if a later file fails.
#[derive(Debug, Default)]
pub struct ReplaceReport {
    pub changed: Vec<(PathBuf, usize)>,
    pub skipped: Vec<(PathBuf, String)>,
    pub cancelled: bool,
}

/// Replaces only the exact matches presented in the search results, never new or undisplayed matches.
pub fn replace_confirmed(
    results: &[FileHits],
    query: &SearchQuery,
    replacement: &str,
    opts: &SearchOptions,
    dirty_paths: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<ReplaceReport, SearchError> {
    let mut searcher = query.searcher()?;
    searcher.set_preserve_case(opts.preserve_case);
    let mut report = ReplaceReport::default();
    let mut remaining = 128 * 1024 * 1024usize;
    for entry in results {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        if !dirty_paths.is_empty()
            && (dirty_paths.contains(&entry.path)
                || app_io::files::canonicalize_clean(&entry.path).is_ok_and(|p| dirty_paths.contains(&p)))
        {
            report.skipped.push((entry.path.clone(), "open document has unsaved changes".into()));
            continue;
        }
        let result = (|| -> Result<usize, String> {
            let (bytes, stamp) =
                read_text_bytes(&entry.path, opts).ok_or("file is unavailable or no longer eligible")?;
            if Some(stamp) != entry.stamp {
                return Err("file changed since search".into());
            }
            let decoded = decode_text(&bytes);
            if decoded.lossy {
                return Err("file contains undecodable bytes".into());
            }
            let mut output = String::with_capacity(decoded.text.len());
            let mut last = 0;
            for hit in &entry.hits {
                let range = hit.range.clone();
                let before = decoded.text.get(last..range.start).ok_or("match range is no longer valid")?;
                let text = searcher
                    .replacement_at(decoded.text.as_ref(), range.clone(), replacement)
                    .map_err(|e| e.to_string())?
                    .ok_or("match no longer exists")?;
                remaining = remaining.checked_sub(text.len()).ok_or("folder replacement byte budget reached")?;
                output.push_str(before);
                output.push_str(&text);
                last = range.end;
            }
            output.push_str(decoded.text.get(last..).ok_or("match range is no longer valid")?);
            if output == decoded.text {
                return Ok(0);
            }
            files::write_atomic_checked_with(&entry.path, Some(stamp), |w| {
                decoded.encoding.write_bom(w)?;
                decoded.line_ending.write_str(w, decoded.encoding, &output)
            })
            .map_err(|e| e.to_string())?;
            Ok(entry.hits.len())
        })();
        match result {
            Ok(0) => {}
            Ok(count) => report.changed.push((entry.path.clone(), count)),
            Err(reason) => report.skipped.push((entry.path.clone(), reason)),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(p: &str) -> SearchQuery {
        SearchQuery { pattern: p.into(), ..Default::default() }
    }

    fn fixture() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &[u8]| {
            let path = d.path().join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, c).unwrap();
        };
        w("a.txt", b"hello world\nsay hello\n");
        w("sub/b.md", b"Hello again\r\nbye\r\n");
        w("sub/bin.dat", b"hello\0\0binary");
        w("node_modules/x.js", b"hello");
        w(".hidden/h.txt", b"hello");
        d
    }

    #[test]
    fn literal_search_streams_long_lines_with_exact_offsets_excerpts_and_cancellation() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("long.txt");
        let mut text = "é".repeat(STREAM_CHUNK_BYTES / 2 - 203);
        text.push_str("aaaaa");
        text.push_str(&"x".repeat(400));
        text.push_str("😀aa");
        text.push_str(&"中".repeat(STREAM_CHUNK_BYTES));
        text.push_str("AA\r\ntext aaa");
        std::fs::write(&p, format!("\u{feff}{text}")).unwrap();
        let expected = text.replace("\r\n", "\n");
        let q = q("aa");
        let searcher = q.searcher().unwrap();
        let cancel = AtomicBool::new(false);
        let mut scratch = WorkerScratch::new(&q, &cancel);
        let opts = SearchOptions::default();
        let (actual, _) = try_search_streamed(&p, &searcher, &opts, 100, &mut scratch).unwrap().unwrap();
        let mut loc = LineLocator::new();
        let reference: Vec<_> = searcher
            .find_all(expected.as_str())
            .into_iter()
            .map(|range| Hit {
                pos: loc.locate(&expected, range.start),
                line_text: line_at(&expected, range.start),
                range,
            })
            .collect();
        assert_eq!(actual, reference);
        assert_eq!(scratch.raw.len(), STREAM_CHUNK_BYTES);
        cancel.store(true, Ordering::Relaxed);
        assert!(try_search_streamed(&p, &searcher, &opts, 100, &mut scratch).is_err());
    }

    #[test]
    fn final_short_line_without_newline_stays_streamed_for_whole_word_search() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("tail.txt");
        let text = format!("{}\r\nneedle tail", "x".repeat(STREAM_CHUNK_BYTES - 2));
        std::fs::write(&p, &text).unwrap();
        let mut query = q("needle");
        query.whole_word = true;
        let searcher = query.searcher().unwrap();
        let cancel = AtomicBool::new(false);
        let mut scratch = WorkerScratch::new(&query, &cancel);
        let (hits, _) = try_search_streamed(&p, &searcher, &SearchOptions::default(), 1, &mut scratch)
            .unwrap()
            .expect("final partial line fits the streaming buffer");
        assert_eq!(hits, search_decoded(text.as_bytes(), &searcher, 1));
        assert_eq!(hits[0].pos, LineCol { line: 2, col: 1 });
    }

    #[test]
    fn finds_text_files_only_with_positions() {
        let d = fixture();
        let r = search_folder(d.path(), &q("hello"), &SearchOptions::default(), &AtomicBool::new(false)).unwrap();
        let names: Vec<_> =
            r.iter().map(|f| f.path.strip_prefix(d.path()).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(names, ["a.txt", "sub/b.md"]);
        assert_eq!(r[0].hits.len(), 2);
        assert_eq!((r[0].hits[1].pos.line, r[0].hits[1].pos.col), (2, 5));
        assert_eq!(r[0].hits[1].line_text, "say hello");
    }

    #[test]
    fn respects_limits_extensions_and_cancel() {
        let d = fixture();
        let none = AtomicBool::new(false);
        let opts = SearchOptions { max_results: 1, ..Default::default() };
        let r = search_folder(d.path(), &q("hello"), &opts, &none).unwrap();
        assert_eq!(r.iter().map(|f| f.hits.len()).sum::<usize>(), 1);
        let opts = SearchOptions { extensions: vec!["MD".into()], ..Default::default() };
        assert_eq!(search_folder(d.path(), &q("hello"), &opts, &none).unwrap().len(), 1);
        let r = search_folder(d.path(), &q("hello"), &SearchOptions::default(), &AtomicBool::new(true)).unwrap();
        assert!(r.is_empty());
        assert!(search_folder(d.path(), &SearchQuery { use_regex: true, ..q("(") }, &SearchOptions::default(), &none)
            .is_err());
    }

    #[test]
    fn confirmed_replacement_uses_only_shown_matches_and_skips_changed_or_dirty_files() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.txt");
        let b = d.path().join("b.txt");
        let c = d.path().join("c.txt");
        for file in [&a, &b, &c] {
            std::fs::write(file, "apple apple").unwrap();
        }
        let opts = SearchOptions::default();
        let query = q("apple");
        let cancel = AtomicBool::new(false);
        let mut results = search_folder(d.path(), &query, &opts, &cancel).unwrap();
        results.iter_mut().find(|f| f.path == a).unwrap().hits.truncate(1);
        std::fs::write(&b, "new version").unwrap();
        // The editor stores cleaned paths, even when search returns a different spelling.
        let sub = d.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        results.iter_mut().find(|f| f.path == c).unwrap().path = sub.join("../c.txt");
        let dirty = app_io::files::canonicalize_clean(&c).unwrap();
        let report = replace_confirmed(&results, &query, "pear", &opts, &[dirty], &cancel).unwrap();
        assert_eq!(report.changed, [(a.clone(), 1)]);
        assert_eq!(report.skipped.len(), 2);
        assert_eq!(std::fs::read_to_string(a).unwrap(), "pear apple");
        assert_eq!(std::fs::read_to_string(b).unwrap(), "new version");
        assert_eq!(std::fs::read_to_string(c).unwrap(), "apple apple");
    }

    /// Runs `f` on a thread and fails (instead of hanging the test run) if it does not finish in time.
    #[cfg(unix)]
    fn finishes_quickly<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(std::time::Duration::from_secs(10)).expect("search must never block on a special file")
    }

    #[cfg(unix)]
    #[test]
    fn search_ignores_sockets_and_links_to_devices_and_never_blocks() {
        let d = fixture();
        let _socket = std::os::unix::net::UnixListener::bind(d.path().join("sock.txt")).unwrap();
        std::os::unix::fs::symlink("/dev/zero", d.path().join("zero.txt")).unwrap();
        std::os::unix::fs::symlink(d.path().join("a.txt"), d.path().join("alias.txt")).unwrap();
        let root = d.path().to_owned();
        let r = finishes_quickly(move || {
            search_folder(&root, &q("hello"), &SearchOptions::default(), &AtomicBool::new(false)).unwrap()
        });
        let names: Vec<_> =
            r.iter().map(|f| f.path.strip_prefix(d.path()).unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.txt", "sub/b.md"], "only regular, non-link files are searched");
    }

    /// A named pipe: opening it for reading blocks until a writer appears. std cannot create one without `unsafe`,
    /// so this test-only helper uses `mkfifo`; the test is skipped where the tool is missing.
    #[cfg(unix)]
    fn make_fifo(path: &Path) -> bool {
        std::process::Command::new("mkfifo").arg(path).status().is_ok_and(|s| s.success())
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_in_the_folder_never_blocks_search_or_replace() {
        let d = fixture();
        let fifo = d.path().join("pipe.txt");
        if !make_fifo(&fifo) {
            return;
        }
        let root = d.path().to_owned();
        let named = fifo.clone();
        let (found, changed) = finishes_quickly(move || {
            let found = search_folder(&root, &q("hello"), &SearchOptions::default(), &AtomicBool::new(false)).unwrap();
            let changed = replace_in_folder(&[named], &q("hello"), "x", &SearchOptions::default()).unwrap();
            (found, changed)
        });
        assert_eq!(found.len(), 2, "the regular files are still searched");
        assert!(changed.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn replace_refuses_links_devices_and_sockets_even_when_named_directly() {
        let d = fixture();
        let target = d.path().join("a.txt");
        let link = d.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let zero = d.path().join("zero.txt");
        std::os::unix::fs::symlink("/dev/zero", &zero).unwrap();
        let sock = d.path().join("sock.txt");
        let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let paths = vec![link.clone(), zero, sock];
        let changed = finishes_quickly(move || {
            replace_in_folder(&paths, &q("hello"), "howdy", &SearchOptions::default()).unwrap()
        });
        assert!(changed.is_empty());
        assert_eq!(std::fs::read(&target).unwrap(), b"hello world\nsay hello\n", "the link target is untouched");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link itself is untouched");
    }

    #[test]
    fn read_is_bounded_by_the_configured_limit() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("f.txt");
        std::fs::write(&path, "abcdefghij").unwrap();
        let at = |max| SearchOptions { max_file_bytes: max, ..Default::default() };
        assert_eq!(
            read_text_bytes(&path, &at(10)).map(|(bytes, _)| bytes),
            Some(b"abcdefghij".to_vec()),
            "exactly the limit is fine"
        );
        assert!(read_text_bytes(&path, &at(9)).is_none(), "one byte over is refused");
        assert!(read_text_bytes(&d.path().join("missing"), &at(10)).is_none());
        assert!(read_text_bytes(d.path(), &at(10)).is_none(), "directories are not files");
    }

    #[test]
    fn replace_leaves_files_with_invalid_utf8_alone_but_search_still_finds_in_them() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("latin1.txt");
        std::fs::write(&path, b"hello caf\xE9\n").unwrap();
        let found = search_folder(d.path(), &q("hello"), &SearchOptions::default(), &AtomicBool::new(false)).unwrap();
        assert_eq!(found.len(), 1);
        let changed =
            replace_in_folder(std::slice::from_ref(&path), &q("hello"), "howdy", &SearchOptions::default()).unwrap();
        assert!(changed.is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), b"hello caf\xE9\n", "the invalid byte was not rewritten");
    }

    #[test]
    fn replace_preserves_crlf_and_skips_binary() {
        let d = fixture();
        let opts = SearchOptions::default();
        let paths = vec![d.path().join("sub/b.md"), d.path().join("sub/bin.dat")];
        let changed = replace_in_folder(&paths, &q("hello"), "howdy", &opts).unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(std::fs::read(d.path().join("sub/b.md")).unwrap(), b"howdy again\r\nbye\r\n");
        assert_eq!(std::fs::read(d.path().join("sub/bin.dat")).unwrap(), b"hello\0\0binary");
    }

    #[test]
    fn line_locator_matches_a_naive_computation_including_multibyte_columns() {
        let text = "héllo\n\n日本語 abc\nlast line é\n";
        let mut locator = LineLocator::new();
        for offset in (0..=text.len()).filter(|o| text.is_char_boundary(*o)) {
            let before = &text[..offset];
            let line = before.matches('\n').count() + 1;
            let col = before.rsplit('\n').next().unwrap().chars().count() + 1;
            assert_eq!(locator.locate(text, offset), LineCol { line, col }, "offset {offset}");
        }
        let mut again = LineLocator::new();
        assert_eq!(again.locate(text, 0), LineCol { line: 1, col: 1 });
        assert_eq!(again.locate(text, 0), LineCol { line: 1, col: 1 }, "the same offset twice is fine");
    }

    #[test]
    fn every_hit_in_a_large_file_has_the_right_position_and_the_search_stays_linear() {
        let dir = tempfile::tempdir().unwrap();
        // ~6 MB, a match on every 7th line: thousands of hits, which was quadratic when each hit rescanned the file.
        let text: String = (0..120_000)
            .map(|i| if i % 7 == 0 { format!("row {i} has the NEEDLE inside\n") } else { format!("row {i} plain\n") })
            .collect();
        std::fs::write(dir.path().join("big.txt"), &text).unwrap();
        let opts = SearchOptions { max_results: 100_000, ..Default::default() };
        let started = std::time::Instant::now();
        let r = search_folder(dir.path(), &q("needle"), &opts, &AtomicBool::new(false)).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "took {:?}", started.elapsed());
        let hits = &r[0].hits;
        assert_eq!(hits.len(), 120_000 / 7 + 1);
        for (k, hit) in hits.iter().enumerate() {
            let line = k * 7 + 1;
            assert_eq!(hit.pos.line, line, "hit {k}");
            assert_eq!(hit.pos.col, format!("row {} has the ", line - 1).len() + 1);
            assert!(hit.line_text.ends_with("NEEDLE inside"));
        }
    }

    #[test]
    fn replace_preserves_utf16_bom_and_crlf() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("w.txt");
        let original = editor_core::TextEncoding::Utf16Le.encode("one two\r\nthree one\r\n");
        std::fs::write(&path, &original).unwrap();
        let changed =
            replace_in_folder(std::slice::from_ref(&path), &q("one"), "1", &SearchOptions::default()).unwrap();
        assert_eq!(changed, vec![(path.clone(), 2)]);
        assert_eq!(std::fs::read(&path).unwrap(), editor_core::TextEncoding::Utf16Le.encode("1 two\r\nthree 1\r\n"));
    }

    #[test]
    fn regex_templates_and_empty_or_invalid_queries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k.txt");
        std::fs::write(&path, "a=1 b=2\n").unwrap();
        let opts = SearchOptions::default();
        let query = SearchQuery { pattern: r"(\w)=(\d)".into(), use_regex: true, ..Default::default() };
        replace_in_folder(std::slice::from_ref(&path), &query, "$2=$1", &opts).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "1=a 2=b\n");
        assert!(replace_in_folder(std::slice::from_ref(&path), &q(""), "x", &opts).unwrap().is_empty());
        assert!(replace_in_folder(&[path], &SearchQuery { use_regex: true, ..q("(") }, "x", &opts).is_err());
        assert!(search_folder(dir.path(), &q(""), &opts, &AtomicBool::new(false)).unwrap().is_empty());
    }

    #[test]
    fn unchanged_files_are_not_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("same.txt");
        std::fs::write(&path, "nothing to see").unwrap();
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(replace_in_folder(std::slice::from_ref(&path), &q("zzz"), "y", &SearchOptions::default())
            .unwrap()
            .is_empty());
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), before);
    }

    /// A minified file is one line; every hit used to rescan the whole line twice (quadratic).
    #[test]
    fn thousands_of_hits_on_one_huge_line_stay_linear_and_keep_their_columns() {
        let d = tempfile::tempdir().unwrap();
        let line = "é needle ".repeat(400_000); // ~4.4 MB, 400 000 hits, one line
        std::fs::write(d.path().join("min.js"), &line).unwrap();
        let opts = SearchOptions { max_results: 400_000, max_file_bytes: 8 * 1024 * 1024, ..Default::default() };
        let start = std::time::Instant::now();
        let r = search_folder(d.path(), &q("needle"), &opts, &AtomicBool::new(false)).unwrap();
        assert!(start.elapsed() < std::time::Duration::from_secs(20), "took {:?}", start.elapsed());
        let hits = &r[0].hits;
        assert_eq!(hits.len(), 400_000);
        assert_eq!((hits[0].pos.line, hits[0].pos.col), (1, 3));
        assert_eq!(hits[399_999].pos.col, 399_999 * 9 + 3, "columns count characters, not bytes");
        assert!(hits[200_000].line_text.contains("needle") && hits[200_000].line_text.chars().count() <= 200);
    }

    #[test]
    fn excerpts_are_the_whole_short_line_and_a_window_around_the_hit_for_long_ones() {
        assert_eq!(line_at("  say hello  \nnext", 6), "say hello");
        let long = format!("{}needle{}", "a".repeat(5000), "b".repeat(5000));
        let excerpt = line_at(&long, 5000);
        assert!(excerpt.contains("needle") && excerpt.chars().count() == 200);
        assert_eq!(line_at("é日😀 hit 😀", 12), "é日😀 hit 😀");
        assert_eq!(line_at("", 0), "");
        for count in [50, 199, 200, 201] {
            let text = "é".repeat(count);
            assert_eq!(line_at(&text, 100), "é".repeat(count.min(200)));
        }
    }

    #[test]
    fn parallel_replace_in_folder_preserves_order_and_updates_all_files() {
        let d = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for i in 0..16 {
            let p = d.path().join(format!("file_{i:02}.txt"));
            std::fs::write(&p, format!("alpha_{i}\nfoo bar foo\n")).unwrap();
            paths.push(p);
        }
        let changed = replace_in_folder(&paths, &q("foo"), "baz", &SearchOptions::default()).unwrap();
        assert_eq!(changed.len(), 16);
        for (i, (p, count)) in changed.iter().enumerate() {
            assert_eq!(p, &paths[i], "parallel replace preserves input path order");
            assert_eq!(*count, 2);
            assert_eq!(std::fs::read_to_string(p).unwrap(), format!("alpha_{i}\nbaz bar baz\n"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn replace_in_folder_propagates_write_errors() {
        use std::os::unix::fs::PermissionsExt;

        let d = tempfile::tempdir().unwrap();
        let sub = d.path().join("ro");
        std::fs::create_dir(&sub).unwrap();
        let path = sub.join("a.txt");
        std::fs::write(&path, "hello world\n").unwrap();

        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();
        let res = replace_in_folder(std::slice::from_ref(&path), &q("hello"), "hi", &SearchOptions::default());
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert!(res.is_err(), "atomic write failure in read-only dir must propagate");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello world\n");
    }

    #[test]
    fn multi_chunk_search_matches_serial_results_sorted_and_respects_max_results() {
        let d = tempfile::tempdir().unwrap();
        let mut expected_matching_files = 0usize;
        for i in 0..200usize {
            let sub = d.path().join(format!("dir_{:02}", i % 10));
            std::fs::create_dir_all(&sub).unwrap();
            let path = sub.join(format!("file_{i:03}.txt"));
            if i % 13 == 0 {
                // Binary file with needle after NUL byte: must be skipped.
                std::fs::write(&path, format!("bin\0needle_{i}\n")).unwrap();
            } else if i % 7 == 0 {
                // Non-matching text file.
                std::fs::write(&path, format!("plain content {i}\n")).unwrap();
            } else if i == 50 || i == 150 {
                // Large text files (> 256 KiB) exercising large_lock serialisation in parallel search.
                let mut content = "x".repeat(crate::search_read::LARGE_SERIAL_BYTES as usize + 64);
                content.push_str(&format!("\nfirst NEEDLE {i}\nsecond needle {i}\n"));
                std::fs::write(&path, content).unwrap();
                expected_matching_files += 1;
            } else {
                std::fs::write(&path, format!("line1 needle {i}\nline2 plain\nline3 NEEDLE {i}\n")).unwrap();
                expected_matching_files += 1;
            }
        }

        let query = q("needle");
        let opts = SearchOptions::default();
        let cancel = AtomicBool::new(false);
        let parallel = search_folder(d.path(), &query, &opts, &cancel).unwrap();
        let searcher = query.searcher().unwrap();
        let globs = CompiledGlobs::from_opts(&opts);
        let serial = search_serial(&query, walk(d.path(), &opts, &globs, &cancel), &searcher, &opts, &cancel);

        assert_eq!(parallel.len(), expected_matching_files);
        assert!(parallel.windows(2).all(|w| w[0].path < w[1].path), "results must be strictly sorted by path");
        assert_eq!(parallel, serial, "multi-chunk parallel search must match single-threaded results exactly");

        // Verify max_results cap across multiple chunks and sorted output.
        for cap in [1usize, 17, 37, 100] {
            let capped_opts = SearchOptions { max_results: cap, ..Default::default() };
            let capped = search_folder(d.path(), &query, &capped_opts, &cancel).unwrap();
            let total_hits: usize = capped.iter().map(|f| f.hits.len()).sum();
            assert_eq!(total_hits, cap, "max_results={cap}");
            assert!(capped.iter().all(|f| !f.hits.is_empty()), "no empty FileHits entries for cap={cap}");
            assert!(capped.windows(2).all(|w| w[0].path < w[1].path), "capped results must be sorted for cap={cap}");
        }
    }

    #[test]
    fn glob_matcher_supports_wildcards_doublestar_and_comma_lists() {
        assert!(matches_glob("*.rs", "main.rs"));
        assert!(matches_glob("*.rs", "crates/app/src/main.rs"));
        assert!(!matches_glob("*.rs", "crates/app/src/main.txt"));
        assert!(matches_glob("file_?.txt", "dir/file_1.txt"));
        assert!(!matches_glob("file_?.txt", "dir/file_12.txt"));
        assert!(matches_glob("crates/**", "crates/workspace/src/search.rs"));
        assert!(matches_glob("crates/**", r"crates\workspace\src\search.rs"));
        assert!(!matches_glob("crates/**", "docs/readme.md"));
        assert!(matches_glob("crates/**/search.rs", "crates/search.rs"));
        assert!(matches_glob("crates/**/search.rs", "crates/workspace/src/search.rs"));
        assert!(matches_glob("**/search.rs", "search.rs"));
        assert!(matches_glob("**/search.rs", "a/b/search.rs"));
        assert!(!matches_glob("**/search.rs", "my_search.rs"));
        assert!(matches_glob("src/*.rs", "src/lib.rs"));
        assert!(!matches_glob("src/*.rs", "src/sub/lib.rs"));
        assert!(matches_glob("tests/", "tests/unit/a.rs"));
        assert!(matches_glob_list("*.md, crates/**", "crates/a/b.rs"));
        assert!(matches_glob_list("*.md, crates/**", "docs/guide.md"));
        assert!(!matches_glob_list("*.md, crates/**", "docs/guide.txt"));
    }

    #[test]
    fn search_folder_respects_include_and_exclude_globs() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let path = d.path().join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, c).unwrap();
        };
        w("crates/core/lib.rs", "needle\n");
        w("crates/core/tests/t.rs", "needle\n");
        w("docs/readme.md", "needle\n");
        w("notes.txt", "needle\n");

        let none = AtomicBool::new(false);
        let inc_opts = SearchOptions { include: "*.rs, docs/**".into(), ..Default::default() };
        let inc = search_folder(d.path(), &q("needle"), &inc_opts, &none).unwrap();
        assert_eq!(inc.len(), 3);

        let both_opts =
            SearchOptions { include: "crates/**".into(), exclude: "**/tests/**".into(), ..Default::default() };
        let both = search_folder(d.path(), &q("needle"), &both_opts, &none).unwrap();
        assert_eq!(both.len(), 1);
        assert!(both[0].path.ends_with("lib.rs"));
    }

    #[test]
    fn replace_in_folder_and_replace_confirmed_preserve_case() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.txt");
        let b = d.path().join("b.txt");
        let c = d.path().join("c.txt");
        for file in [&a, &b, &c] {
            std::fs::write(file, "Foo FOO foo\n").unwrap();
        }
        let default_opts = SearchOptions::default();
        assert!(!default_opts.preserve_case);
        let preserve_opts = SearchOptions { preserve_case: true, ..Default::default() };
        let query = q("foo");
        let cancel = AtomicBool::new(false);

        // replace_in_folder with preserve_case = true adapts each matched span's casing.
        let changed = replace_in_folder(std::slice::from_ref(&a), &query, "bar", &preserve_opts).unwrap();
        assert_eq!(changed, vec![(a.clone(), 3)]);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "Bar BAR bar\n");

        // replace_confirmed with preserve_case = true adapts each confirmed match's casing.
        let results: Vec<FileHits> = search_folder(d.path(), &query, &preserve_opts, &cancel)
            .unwrap()
            .into_iter()
            .filter(|fh| fh.path == b)
            .collect();
        let report = replace_confirmed(&results, &query, "bar", &preserve_opts, &[], &cancel).unwrap();
        assert_eq!(report.changed, vec![(b.clone(), 3)]);
        assert!(report.skipped.is_empty());
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "Bar BAR bar\n");

        // Default preserve_case = false writes the literal replacement string.
        let literal = replace_in_folder(std::slice::from_ref(&c), &query, "bar", &default_opts).unwrap();
        assert_eq!(literal, vec![(c.clone(), 3)]);
        assert_eq!(std::fs::read_to_string(&c).unwrap(), "bar bar bar\n");
    }
}
