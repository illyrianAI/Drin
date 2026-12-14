//! Workload-adaptive multi-CPU line-partitioned `count` and `replace_all` over a single shared `Buffer` / `&str`.
//! Used only when matches cannot cross a newline (`Searcher::line_safe`), preserving exact semantics and undo.

use crate::{search::Haystack, Buffer, BufferSink, Document, MatchCount, SearchError, Searcher};
use std::{
    fmt::Write,
    ops::Range,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

const MAX_REPLACEMENT_BYTES: usize = 16 * 1024 * 1024;
const WORKER_STREAM_SWITCH: usize = 64;
const COUNTER_FLUSH_BATCH: usize = 64;

fn available_cpus() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

fn replace_workers_for(bytes: usize, cpus: usize, mobile: bool) -> usize {
    const UNIT: usize = 4 * 1024 * 1024;
    let cap = if mobile { 4 } else { 8 };
    (bytes / UNIT).clamp(1, cpus.max(1).min(cap))
}

pub(crate) fn replace_workers(bytes: usize) -> usize {
    replace_workers_for(bytes, available_cpus(), cfg!(any(target_os = "android", target_os = "ios")))
}

pub(crate) fn count_workers(bytes: usize) -> usize {
    const UNIT: usize = 8 * 1024 * 1024;
    // Cap count workers at 4 so per-thread regex caches stay strictly within memory budgets.
    (bytes / UNIT).clamp(1, available_cpus().min(4))
}

pub(crate) fn partition_buffer_lines(buf: &Buffer, scope: Range<usize>, workers: usize) -> Vec<Range<usize>> {
    let scope = buf.clamp_range(scope);
    let (start, end) = (scope.start, scope.end);
    if start == end {
        return Vec::new();
    }
    if workers <= 1 || end - start < 2 {
        return std::iter::once(start..end).collect();
    }
    let step = (end - start) / workers;
    let mut cur = start;
    let mut out = Vec::with_capacity(workers);
    for k in 1..workers {
        let target = start + k * step;
        let mut boundary = buf.line_start(buf.line_of(target));
        if boundary <= cur {
            boundary = buf.line_start(buf.line_of(cur).saturating_add(1));
        }
        if boundary > cur && boundary < end {
            out.push(cur..boundary);
            cur = boundary;
        }
    }
    if cur < end {
        out.push(cur..end);
    }
    out
}

pub(crate) fn partition_str_lines(text: &str, scope: Range<usize>, workers: usize) -> Vec<Range<usize>> {
    let start = scope.start.min(text.len());
    let end = scope.end.min(text.len()).max(start);
    if start == end {
        return Vec::new();
    }
    if workers <= 1 || end - start < 2 {
        return std::iter::once(start..end).collect();
    }
    let step = (end - start) / workers;
    let bytes = text.as_bytes();
    let mut cur = start;
    let mut out = Vec::with_capacity(workers);
    for k in 1..workers {
        let target = start + k * step;
        if target <= cur {
            continue;
        }
        let boundary = bytes[cur..target]
            .iter()
            .rposition(|&b| b == b'\n')
            .map(|i| cur + i + 1)
            .filter(|&b| b > cur)
            .or_else(|| bytes[target..end].iter().position(|&b| b == b'\n').map(|i| target + i + 1));
        if let Some(b) = boundary {
            if b > cur && b < end {
                out.push(cur..b);
                cur = b;
            }
        }
    }
    if cur < end {
        out.push(cur..end);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn count_slice<H: Haystack + ?Sized>(
    searcher: &Searcher,
    h: &H,
    scope: &Range<usize>,
    range: &Range<usize>,
    cap: usize,
    batch: usize,
    shared: &AtomicUsize,
    capped: &AtomicBool,
    cancel: &AtomicBool,
) {
    let slice_end = range.end.min(scope.end);
    let mut scan = range.clone();
    if let Some(slack) = searcher.window_slack {
        scan.end = scan.end.saturating_add(slack).min(h.len_bytes());
    }
    let mut local = 0usize;
    let stop = || capped.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed);
    h.visit_count_matches(searcher, scan, &stop, |r| {
        if r.start >= slice_end {
            return false;
        }
        if r.start < scope.start || r.end > scope.end {
            return true;
        }
        local += 1;
        if local >= batch {
            let prev = shared.fetch_add(local, Ordering::Relaxed);
            let added = local;
            local = 0;
            if prev.saturating_add(added) >= cap {
                capped.store(true, Ordering::Relaxed);
                return false;
            }
            return !stop();
        }
        true
    });
    if local > 0 {
        let prev = shared.fetch_add(local, Ordering::Relaxed);
        if prev.saturating_add(local) >= cap {
            capped.store(true, Ordering::Relaxed);
        }
    }
}

pub(crate) fn count_parallel<H: Haystack + ?Sized + Sync>(
    searcher: &Searcher,
    h: &H,
    scope: Range<usize>,
    slices: &[Range<usize>],
    cap: usize,
    cancel: &AtomicBool,
) -> MatchCount {
    if cap == 0 {
        return MatchCount { count: 0, capped: true };
    }
    let shared = AtomicUsize::new(0);
    let capped = AtomicBool::new(false);
    let batch = (cap / COUNTER_FLUSH_BATCH).clamp(1, COUNTER_FLUSH_BATCH);
    if let Some((last, rest)) = slices.split_last() {
        if rest.is_empty() {
            count_slice(searcher, h, &scope, last, cap, batch, &shared, &capped, cancel);
        } else {
            std::thread::scope(|s| {
                for range in rest {
                    let (shared, capped, scope) = (&shared, &capped, &scope);
                    s.spawn(move || {
                        count_slice(searcher, h, scope, range, cap, batch, shared, capped, cancel);
                    });
                }
                count_slice(searcher, h, &scope, last, cap, batch, &shared, &capped, cancel);
            });
        }
    }
    let total = shared.load(Ordering::Relaxed);
    let is_capped = total >= cap || capped.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed);
    MatchCount { count: total.min(cap), capped: is_capped }
}

enum SliceWork {
    Unchanged(Range<usize>),
    Sparse { range: Range<usize>, matches: Vec<Range<usize>>, orig_matched: usize, changed_bytes: usize },
    Stream { buffer: Buffer, count: usize, orig_matched: usize, changed_bytes: usize },
}

fn budget_err() -> SearchError {
    crate::search::replacement_limit()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn replace_all_parallel(
    searcher: &Searcher,
    doc: &mut Document,
    before: &Buffer,
    scope_bounds: Range<usize>,
    slices: &[Range<usize>],
    template: &str,
    max_matches: usize,
    max_bytes: usize,
    max_document_bytes: usize,
) -> Result<(usize, Range<usize>), SearchError> {
    if template.len() > MAX_REPLACEMENT_BYTES {
        return Err(budget_err());
    }
    let total_matches = AtomicUsize::new(0);
    let total_rep_bytes = AtomicUsize::new(0);
    let aborted = AtomicBool::new(false);

    let results: Vec<Result<SliceWork, SearchError>> = if let Some((last, rest)) = slices.split_last() {
        if rest.is_empty() {
            vec![process_slice(
                searcher,
                before,
                last.clone(),
                template,
                max_matches,
                max_bytes,
                &total_matches,
                &total_rep_bytes,
                &aborted,
            )]
        } else {
            // Finer ~2 MiB line-aligned tasks pulled dynamically to eliminate P+E / big.LITTLE stragglers.
            let workers = slices.len();
            let span_bytes = scope_bounds.end.saturating_sub(scope_bounds.start);
            let task_count = (workers * 4).min((span_bytes / (2 * 1024 * 1024)).max(workers));
            let tasks = partition_buffer_lines(before, scope_bounds.clone(), task_count);
            let next_task = AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<Option<Result<SliceWork, SearchError>>>> =
                (0..tasks.len()).map(|_| std::sync::Mutex::new(None)).collect();
            let run_worker = || loop {
                let idx = next_task.fetch_add(1, Ordering::Relaxed);
                if idx >= tasks.len() {
                    break;
                }
                let res = process_slice(
                    searcher,
                    before,
                    tasks[idx].clone(),
                    template,
                    max_matches,
                    max_bytes,
                    &total_matches,
                    &total_rep_bytes,
                    &aborted,
                );
                *slots[idx].lock().unwrap_or_else(|p| p.into_inner()) = Some(res);
            };
            std::thread::scope(|s| {
                let bg = workers.saturating_sub(1).min(tasks.len().saturating_sub(1));
                let mut handles = Vec::with_capacity(bg);
                for _ in 0..bg {
                    handles.push(s.spawn(run_worker));
                }
                run_worker();
                for h in handles {
                    let _ = h.join();
                }
            });
            slots
                .into_iter()
                .map(|slot| slot.into_inner().unwrap_or_else(|p| p.into_inner()).unwrap_or_else(|| Err(budget_err())))
                .collect()
        }
    } else {
        Vec::new()
    };

    let mut pieces = Vec::with_capacity(results.len());
    let mut count_sum = 0usize;
    let mut orig_matched_sum = 0usize;
    let mut changed_sum = 0usize;
    let mut all_sparse = true;
    for r in results {
        let piece = r?;
        match &piece {
            SliceWork::Unchanged(_) => {}
            SliceWork::Sparse { matches, orig_matched, changed_bytes, .. } => {
                count_sum += matches.len();
                orig_matched_sum += *orig_matched;
                changed_sum = changed_sum.saturating_add(*changed_bytes);
            }
            SliceWork::Stream { count, orig_matched, changed_bytes, .. } => {
                all_sparse = false;
                count_sum += *count;
                orig_matched_sum += *orig_matched;
                changed_sum = changed_sum.saturating_add(*changed_bytes);
            }
        }
        pieces.push(piece);
    }

    if count_sum > max_matches || count_sum.checked_mul(template.len()).is_none_or(|b| b > max_bytes) {
        return Err(budget_err());
    }

    if count_sum == 0 {
        return Ok((0, scope_bounds));
    }
    let added_bytes = count_sum.saturating_mul(template.len());
    let final_len = before.len().saturating_sub(orig_matched_sum).saturating_add(added_bytes);
    if final_len > max_document_bytes {
        return Err(SearchError::document_budget());
    }

    let final_buf = if all_sparse && count_sum <= 128 {
        let mut after = before.clone();
        let mut delta: isize = 0;
        for piece in pieces {
            if let SliceWork::Sparse { matches, .. } = piece {
                for r in matches {
                    let Some(start) = r.start.checked_add_signed(delta) else { return Err(budget_err()) };
                    let end = start.saturating_add(r.len()).min(after.len());
                    after.replace(start..end, template);
                    delta += template.len() as isize - r.len() as isize;
                }
            }
        }
        after
    } else {
        let mut assembled =
            if scope_bounds.start > 0 { before.slice_buffer(0..scope_bounds.start) } else { Buffer::new() };
        for piece in pieces {
            match piece {
                SliceWork::Unchanged(r) => assembled.append_buffer(before.slice_buffer(r)),
                SliceWork::Sparse { range, matches, .. } => {
                    let mut sub = before.slice_buffer(range.clone());
                    let mut delta: isize = -(range.start as isize);
                    for r in matches {
                        let Some(start) = r.start.checked_add_signed(delta) else { return Err(budget_err()) };
                        let end = start.saturating_add(r.len()).min(sub.len());
                        sub.replace(start..end, template);
                        delta += template.len() as isize - r.len() as isize;
                    }
                    assembled.append_buffer(sub);
                }
                SliceWork::Stream { buffer, .. } => assembled.append_buffer(buffer),
            }
        }
        if scope_bounds.end < before.len() {
            assembled.append_buffer(before.slice_buffer(scope_bounds.end..before.len()));
        }
        assembled
    };

    let delta = final_buf.len() as isize - before.len() as isize;
    let new_end = scope_bounds.end.saturating_add_signed(delta).clamp(scope_bounds.start, final_buf.len());
    let cost = changed_sum.min(before.len().max(final_buf.len()));
    doc.replace_buffer(final_buf, cost);
    Ok((count_sum, scope_bounds.start..new_end))
}

#[allow(clippy::too_many_arguments)]
fn flush_budget(
    local_matches: &mut usize,
    local_rep_bytes: &mut usize,
    max_matches: usize,
    max_bytes: usize,
    total_matches: &AtomicUsize,
    total_rep_bytes: &AtomicUsize,
    aborted: &AtomicBool,
) -> Result<(), SearchError> {
    let n = std::mem::take(local_matches);
    let b = std::mem::take(local_rep_bytes);
    if aborted.load(Ordering::Relaxed) {
        return Err(budget_err());
    }
    let prev_n = total_matches.fetch_add(n, Ordering::Relaxed);
    if prev_n.checked_add(n).is_none_or(|t| t > max_matches) {
        aborted.store(true, Ordering::Relaxed);
        return Err(budget_err());
    }
    if b > 0 {
        let prev_b = total_rep_bytes.fetch_add(b, Ordering::Relaxed);
        if prev_b.checked_add(b).is_none_or(|t| t > max_bytes) {
            aborted.store(true, Ordering::Relaxed);
            return Err(budget_err());
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn process_slice(
    searcher: &Searcher,
    before: &Buffer,
    range: Range<usize>,
    template: &str,
    max_matches: usize,
    max_bytes: usize,
    total_matches: &AtomicUsize,
    total_rep_bytes: &AtomicUsize,
    aborted: &AtomicBool,
) -> Result<SliceWork, SearchError> {
    enum Local<'a> {
        Sparse(Vec<Range<usize>>),
        Stream { sink: BufferSink, cursor: crate::buffer::ForwardByteCursor<'a>, count: usize },
    }
    let mut local = Local::Sparse(Vec::new());
    let mut orig_matched = 0usize;
    let mut changed_bytes = 0usize;
    let mut local_matches = 0usize;
    let mut local_rep_bytes = 0usize;

    for m in searcher.matches_in_scope(before, range.clone()) {
        let mr = m.range();
        local_matches += 1;
        let Some(next_bytes) = local_rep_bytes.checked_add(template.len()) else {
            aborted.store(true, Ordering::Relaxed);
            return Err(budget_err());
        };
        local_rep_bytes = next_bytes;
        if local_matches > max_matches || local_rep_bytes > max_bytes {
            aborted.store(true, Ordering::Relaxed);
            return Err(budget_err());
        }
        if local_matches >= COUNTER_FLUSH_BATCH {
            flush_budget(
                &mut local_matches,
                &mut local_rep_bytes,
                max_matches,
                max_bytes,
                total_matches,
                total_rep_bytes,
                aborted,
            )?;
        }
        orig_matched += mr.len();
        changed_bytes = changed_bytes.saturating_add(mr.len().max(template.len()).saturating_add(2048));

        if let Local::Sparse(v) = &mut local {
            if v.len() < WORKER_STREAM_SWITCH {
                v.push(mr);
                continue;
            }
            let prev_items = std::mem::take(v);
            let mut sink = BufferSink::default();
            let mut cursor = crate::buffer::ForwardByteCursor::new(before, range.start);
            let count = prev_items.len() + 1;
            for r in prev_items {
                cursor.copy_to(r.start, &mut sink);
                let _ = sink.write_str(template);
                cursor.skip_to(r.end);
            }
            cursor.copy_to(mr.start, &mut sink);
            let _ = sink.write_str(template);
            cursor.skip_to(mr.end);
            local = Local::Stream { sink, cursor, count };
        } else if let Local::Stream { sink, cursor, count } = &mut local {
            cursor.copy_to(mr.start, sink);
            let _ = sink.write_str(template);
            cursor.skip_to(mr.end);
            *count += 1;
        }
    }

    if local_matches > 0 {
        flush_budget(
            &mut local_matches,
            &mut local_rep_bytes,
            max_matches,
            max_bytes,
            total_matches,
            total_rep_bytes,
            aborted,
        )?;
    }

    Ok(match local {
        Local::Sparse(v) if v.is_empty() => SliceWork::Unchanged(range),
        Local::Sparse(matches) => SliceWork::Sparse { range, matches, orig_matched, changed_bytes },
        Local::Stream { mut sink, mut cursor, count } => {
            cursor.copy_to(range.end, &mut sink);
            SliceWork::Stream { buffer: sink.finish(), count, orig_matched, changed_bytes }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SearchQuery;

    fn q(pattern: &str, case_sensitive: bool, whole_word: bool) -> SearchQuery {
        SearchQuery { pattern: pattern.into(), use_regex: false, case_sensitive, whole_word }
    }

    #[test]
    fn string_partitions_handle_lines_spanning_multiple_targets() {
        let text = format!("{}\ntail\n", "x".repeat(100));
        let slices = partition_str_lines(&text, 0..text.len(), 4);
        assert_eq!(slices, vec![0..101, 101..106]);
    }

    #[test]
    fn parallel_scoped_replace_keeps_the_document_match_sequence() {
        let mut doc = Document::from_bytes(b"banana\nbanana\nbanana\n", None);
        let before = doc.buffer().clone();
        let scope = 2..17;
        let slices = partition_buffer_lines(&before, scope.clone(), 3);
        assert!(slices.len() > 1);
        let searcher = q("ana", true, false).searcher().unwrap();
        let result =
            replace_all_parallel(&searcher, &mut doc, &before, scope, &slices, "X", 1, 1, before.len()).unwrap();
        assert_eq!(result, (1, 2..15));
        assert_eq!(doc.to_text(), "banana\nbXna\nbanana\n");
        doc.undo();
        assert_eq!(doc.buffer(), &before);
    }

    #[test]
    fn forced_multi_slice_count_and_replace_match_naive_oracle_and_edge_cases() {
        let base = "alpha beta alpha é日\nwhole whole_not Whole\nno match line\n".repeat(40);
        let buf = Buffer::from_text(&base);

        // Partition correctness & single-giant-line fallback
        let slices = partition_buffer_lines(&buf, 0..buf.len(), 4);
        assert!(slices.len() >= 2 && slices.len() <= 4);
        assert_eq!(slices.first().unwrap().start, 0);
        assert_eq!(slices.last().unwrap().end, buf.len());
        for w in slices.windows(2) {
            assert_eq!(w[0].end, w[1].start);
            assert!(buf.slice_string(0..w[0].end).ends_with('\n'));
        }
        let single_line = Buffer::from_text(&"abc ".repeat(1000));
        assert_eq!(partition_buffer_lines(&single_line, 0..single_line.len(), 4).len(), 1);
        let str_slices = partition_str_lines(&base, 0..base.len(), 4);
        assert!(str_slices.len() >= 2);

        // Whole-word, case-insensitive, Unicode, 0-match, scoped & budget checks with forced 4 slices
        for (query, rep) in [
            (q("whole", false, true), "PART"),
            (q("whole", true, true), "EXACT"),
            (q("é日", true, false), "UTF8"),
            (q("missing_needle", false, false), "X"),
        ] {
            let searcher = query.searcher().unwrap();
            let mut seq_doc = Document::from_bytes(base.as_bytes(), None);
            let seq_n = searcher.replace_all_in(&mut seq_doc, rep).unwrap();
            let seq_count = searcher.count(&buf, usize::MAX, &AtomicBool::new(false));
            let par_count = count_parallel(&searcher, &buf, 0..buf.len(), &slices, usize::MAX, &AtomicBool::new(false));
            assert_eq!(par_count, seq_count, "{query:?}");

            let mut par_doc = Document::from_bytes(base.as_bytes(), None);
            let par_before = par_doc.buffer().clone();
            let par_slices = partition_buffer_lines(&buf, 0..buf.len(), 4);
            let (par_n, new_scope) = replace_all_parallel(
                &searcher,
                &mut par_doc,
                &par_before,
                0..buf.len(),
                &par_slices,
                rep,
                1_000_000,
                10_000_000,
                usize::MAX,
            )
            .unwrap();
            assert_eq!((par_n, par_doc.to_text(), new_scope), (seq_n, seq_doc.to_text(), 0..seq_doc.buffer().len()));
            par_doc.undo();
            assert_eq!(par_doc.to_text(), base);
        }

        // Scoped parallel replace preserves outside text & budget failure leaves doc clean.
        let s = q("alpha", true, false).searcher().unwrap();
        let scope = buf.clamp_range(100..base.len() - 100);
        let sc_slices = partition_buffer_lines(&buf, scope.clone(), 4);
        let mut sc_doc = Document::from_bytes(base.as_bytes(), None);
        let sc_before = sc_doc.buffer().clone();
        let (_, new_sc) = replace_all_parallel(
            &s,
            &mut sc_doc,
            &sc_before,
            scope.clone(),
            &sc_slices,
            "Z",
            1_000_000,
            10_000_000,
            usize::MAX,
        )
        .unwrap();
        let res = sc_doc.to_text();
        assert_eq!(&res[..scope.start], &base[..scope.start]);
        assert_eq!(&res[new_sc.end..], &base[scope.end..]);

        let mut fail_doc = Document::from_bytes(base.as_bytes(), None);
        let fail_before = fail_doc.buffer().clone();
        assert!(replace_all_parallel(
            &s,
            &mut fail_doc,
            &fail_before,
            0..buf.len(),
            &slices,
            "Z",
            2,
            10_000_000,
            usize::MAX
        )
        .is_err());
        assert_eq!(fail_doc.to_text(), base);
        assert!(!fail_doc.is_dirty());
    }

    #[test]
    fn batched_counters_enforce_count_and_replace_caps_accurately() {
        // 400 lines × 2 matches = 800 matches, crossing multiple 64-match flush batches across 4 slices.
        let base = "hit miss hit\n".repeat(400);
        let buf = Buffer::from_text(&base);
        let slices = partition_buffer_lines(&buf, 0..buf.len(), 4);
        assert_eq!(slices.len(), 4);
        let searcher = q("hit", true, false).searcher().unwrap();

        // count_parallel caps: 0, small (< batch), mid (> batch), exact total, and total + 1.
        assert_eq!(
            count_parallel(&searcher, &buf, 0..buf.len(), &slices, 0, &AtomicBool::new(false)),
            MatchCount { count: 0, capped: true }
        );
        for cap in [1, 5, 64, 200, 799, 800] {
            assert_eq!(
                count_parallel(&searcher, &buf, 0..buf.len(), &slices, cap, &AtomicBool::new(false)),
                MatchCount { count: cap, capped: true },
                "cap={cap}"
            );
        }
        assert_eq!(
            count_parallel(&searcher, &buf, 0..buf.len(), &slices, 801, &AtomicBool::new(false)),
            MatchCount { count: 800, capped: false }
        );
        // Single-slice path (caller thread only, zero spawns).
        let full = 0..buf.len();
        assert_eq!(
            count_parallel(&searcher, &buf, 0..buf.len(), std::slice::from_ref(&full), 801, &AtomicBool::new(false)),
            MatchCount { count: 800, capped: false }
        );

        // replace_all_parallel exact max_matches boundary (800 ok, 799 err) across batched flushes.
        let mut ok_doc = Document::from_bytes(base.as_bytes(), None);
        let before = ok_doc.buffer().clone();
        let (n, _) =
            replace_all_parallel(&searcher, &mut ok_doc, &before, 0..buf.len(), &slices, "X", 800, 800, usize::MAX)
                .unwrap();
        assert_eq!(n, 800);
        assert_eq!(ok_doc.to_text(), "X miss X\n".repeat(400));

        let mut fail_matches = Document::from_bytes(base.as_bytes(), None);
        let before = fail_matches.buffer().clone();
        assert!(replace_all_parallel(
            &searcher,
            &mut fail_matches,
            &before,
            0..buf.len(),
            &slices,
            "X",
            799,
            10_000,
            usize::MAX
        )
        .is_err());
        assert_eq!(fail_matches.to_text(), base);

        // max_bytes boundary: 800 × 4 = 3200 bytes (3200 ok, 3199 err).
        let mut ok_bytes = Document::from_bytes(base.as_bytes(), None);
        let before = ok_bytes.buffer().clone();
        assert!(replace_all_parallel(
            &searcher,
            &mut ok_bytes,
            &before,
            0..buf.len(),
            &slices,
            "LONG",
            1000,
            3200,
            usize::MAX
        )
        .is_ok());

        let mut fail_bytes = Document::from_bytes(base.as_bytes(), None);
        let before = fail_bytes.buffer().clone();
        assert!(replace_all_parallel(
            &searcher,
            &mut fail_bytes,
            &before,
            0..buf.len(),
            &slices,
            "LONG",
            1000,
            3199,
            usize::MAX
        )
        .is_err());
        assert_eq!(fail_bytes.to_text(), base);

        // max_document_bytes boundary: replacing 3-byte "hit" with 4-byte "LONG" adds 800 bytes.
        let expected_final_len = base.len() + 800;
        let mut fail_doc_budget = Document::from_bytes(base.as_bytes(), None);
        let before = fail_doc_budget.buffer().clone();
        assert!(replace_all_parallel(
            &searcher,
            &mut fail_doc_budget,
            &before,
            0..buf.len(),
            &slices,
            "LONG",
            1000,
            10_000,
            expected_final_len - 1
        )
        .is_err());
        assert_eq!(fail_doc_budget.to_text(), base);

        // Empty replacement (delete all) across batched flushes.
        let mut del_doc = Document::from_bytes(base.as_bytes(), None);
        let before = del_doc.buffer().clone();
        let (n, _) =
            replace_all_parallel(&searcher, &mut del_doc, &before, 0..buf.len(), &slices, "", 800, 0, usize::MAX)
                .unwrap();
        assert_eq!(n, 800);
        assert_eq!(del_doc.to_text(), " miss \n".repeat(400));
    }

    #[test]
    fn mobile_and_desktop_worker_caps_scale_with_workload_and_cpus() {
        let mb = 1024 * 1024;
        // Desktop caps at 8 workers, mobile (Android/iOS) caps at 4 workers.
        assert_eq!(replace_workers_for(0, 16, false), 1);
        assert_eq!(replace_workers_for(3 * mb, 16, false), 1);
        assert_eq!(replace_workers_for(64 * mb, 16, false), 8);
        assert_eq!(replace_workers_for(64 * mb, 16, true), 4);
        assert_eq!(replace_workers_for(64 * mb, 2, true), 2);
        assert_eq!(replace_workers_for(64 * mb, 0, true), 1);
        assert!(replace_workers(64 * mb) <= if cfg!(any(target_os = "android", target_os = "ios")) { 4 } else { 8 });
        assert!(count_workers(64 * mb) <= 4);
    }
}
