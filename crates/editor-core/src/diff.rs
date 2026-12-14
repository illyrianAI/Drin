//! Line diff between two buffers (Myers' O(ND) algorithm on line hashes), with hard limits so hostile or enormous
//! inputs end in a clear error instead of a hang or an allocation spike:
//! * the common prefix and suffix are trimmed first (a one-line edit in a million-line file costs a linear scan);
//! * the edit distance is capped ([`MAX_EDITS`]) and the total work is budgeted ([`WORK_BUDGET`]);
//! * documents over [`MAX_LINES`] lines are refused; rendering is capped at [`MAX_OUTPUT_BYTES`].

use crate::Buffer;
use std::{collections::hash_map::DefaultHasher, hash::Hasher, ops::Range};

pub const MAX_EDITS: usize = 2000;
pub const MAX_DIFF_BYTES: usize = 32 * 1024 * 1024;
pub const WORK_BUDGET: u64 = 400_000_000;
pub const MAX_LINES: usize = 500_000;
pub const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DiffError {
    #[error("the documents differ too much to compare (more than {MAX_EDITS} changed lines)")]
    TooDifferent,
    #[error("a document has more than {MAX_LINES} lines")]
    TooLong,
    #[error("comparison exceeds its byte budget or could not verify a line match")]
    Budget,
}

/// A changed region: lines `old` of the old text became lines `new` of the new text (either may be empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

fn line_hashes(buf: &Buffer) -> Result<Vec<u64>, DiffError> {
    // A trailing newline starts an empty last "line" that is not a line of text.
    let mut n = buf.len_lines();
    if n > 0 && buf.line_len(n - 1) == 0 && buf.line_start(n - 1) == buf.len() {
        n -= 1;
    }
    if n > MAX_LINES {
        return Err(DiffError::TooLong);
    }
    Ok(buf
        .rope()
        .lines()
        .take(n)
        .map(|line| {
            let mut h = DefaultHasher::new();
            for chunk in line.chunks() {
                h.write(chunk.as_bytes());
            }
            h.write_u8(0xff);
            h.finish()
        })
        .collect())
}

/// The changed regions between `old` and `new`, in order, non-overlapping and non-adjacent.
pub fn diff(old: &Buffer, new: &Buffer) -> Result<Vec<Hunk>, DiffError> {
    if old.len().saturating_add(new.len()) > MAX_DIFF_BYTES {
        return Err(DiffError::Budget);
    }
    let (a, b) = (line_hashes(old)?, line_hashes(new)?);
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..].iter().rev().zip(b[prefix..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (am, bm) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
    let ops = myers(am, bm)?;
    let mut hunks: Vec<Hunk> = Vec::new();
    for op in ops {
        let (x, y) = (prefix + op.x, prefix + op.y);
        match hunks.last_mut() {
            Some(h) if h.old.end == x && h.new.end == y => {
                if op.delete {
                    h.old.end += 1;
                } else {
                    h.new.end += 1;
                }
            }
            _ => hunks.push(Hunk { old: x..x + usize::from(op.delete), new: y..y + usize::from(!op.delete) }),
        }
    }
    // Hashes accelerate the algorithm, but an unchanged region must compare exactly.
    let (mut x, mut y) = (0, 0);
    for h in &hunks {
        if old.rope().byte_slice(old.line_start(x)..old.line_start(h.old.start))
            != new.rope().byte_slice(new.line_start(y)..new.line_start(h.new.start))
        {
            return Err(DiffError::Budget);
        }
        x = h.old.end;
        y = h.new.end;
    }
    let a_start = old.line_start(x);
    let b_start = new.line_start(y);
    if old.rope().byte_slice(a_start..) != new.rope().byte_slice(b_start..) {
        return Err(DiffError::Budget);
    }
    Ok(hunks)
}

struct Op {
    /// Position in the trimmed old/new sequence where the operation happens.
    x: usize,
    y: usize,
    delete: bool,
}

/// Myers' forward algorithm, keeping each round's frontier for the backtrack (O(D²) memory, D ≤ `MAX_EDITS`).
fn myers(a: &[u64], b: &[u64]) -> Result<Vec<Op>, DiffError> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    if n == 0 && m == 0 {
        return Ok(Vec::new());
    }
    let cap = (n + m).min(MAX_EDITS as isize);
    let off = cap + 1;
    let mut v = vec![0isize; (2 * cap + 3) as usize];
    let mut trace: Vec<Vec<i32>> = Vec::new();
    let mut work = 0u64;
    let at = |k: isize| (k + off) as usize;
    'rounds: for d in 0..=cap {
        // Frontier before this round, only the diagonals the round can read: -d-1 ..= d+1.
        trace.push((-d - 1..=d + 1).map(|k| v[at(k)] as i32).collect());
        let mut k = -d;
        while k <= d {
            let mut x =
                if k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]) { v[at(k + 1)] } else { v[at(k - 1)] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
                work += 1;
            }
            work += 1;
            v[at(k)] = x;
            if x >= n && y >= m {
                break 'rounds;
            }
            k += 2;
        }
        if work > WORK_BUDGET {
            return Err(DiffError::TooDifferent);
        }
        if d == cap {
            return Err(DiffError::TooDifferent);
        }
    }
    // Backtrack from (n, m), recording only the insert/delete steps (at most D of them).
    let mut ops = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..trace.len() as isize).rev() {
        let prev = &trace[d as usize];
        let get = |k: isize| prev[(k + d + 1) as usize] as isize;
        let k = x - y;
        let prev_k = if k == -d || (k != d && get(k - 1) < get(k + 1)) { k + 1 } else { k - 1 };
        let (px, py) = (get(prev_k), get(prev_k) - prev_k);
        if prev_k == k + 1 {
            ops.push(Op { x: px as usize, y: py as usize, delete: false });
        } else {
            ops.push(Op { x: px as usize, y: py as usize, delete: true });
        }
        x = px;
        y = py;
    }
    ops.reverse();
    Ok(ops)
}

/// Unified-diff text (`@@ -a,b +c,d @@` hunks with `context` lines) of `old` → `new`, capped at
/// [`MAX_OUTPUT_BYTES`]. Identical documents give an empty string.
pub fn unified(old: &Buffer, new: &Buffer, context: usize) -> Result<String, DiffError> {
    let context = context.min(20);
    let hunks = diff(old, new)?;
    let (old_lines, new_lines) = (text_lines(old), text_lines(new));
    let mut out = String::new();
    let mut i = 0;
    while i < hunks.len() {
        // Merge hunks whose context would touch.
        let mut j = i;
        while j + 1 < hunks.len() && hunks[j + 1].old.start - hunks[j].old.end <= 2 * context {
            j += 1;
        }
        let first = &hunks[i];
        let last = &hunks[j];
        let a_from = first.old.start.saturating_sub(context);
        let b_from = first.new.start.saturating_sub(context);
        let a_to = (last.old.end + context).min(old_lines);
        let b_to = (last.new.end + context).min(new_lines);
        out.push_str(&format!("@@ -{},{} +{},{} @@\n", a_from + 1, a_to - a_from, b_from + 1, b_to - b_from));
        let mut ai = a_from;
        for h in &hunks[i..=j] {
            while ai < h.old.start {
                if !push_line(&mut out, ' ', old, ai) {
                    return Ok(out);
                }
                ai += 1;
            }
            for l in h.old.clone() {
                if !push_line(&mut out, '-', old, l) {
                    return Ok(out);
                }
            }
            for l in h.new.clone() {
                if !push_line(&mut out, '+', new, l) {
                    return Ok(out);
                }
            }
            ai = h.old.end;
        }
        while ai < a_to {
            if !push_line(&mut out, ' ', old, ai) {
                return Ok(out);
            }
            ai += 1;
        }
        if out.len() > MAX_OUTPUT_BYTES {
            let mut cut = MAX_OUTPUT_BYTES;
            while !out.is_char_boundary(cut) {
                cut -= 1;
            }
            out.truncate(cut);
            out.push_str("\n… diff truncated\n");
            break;
        }
        i = j + 1;
    }
    Ok(out)
}

fn text_lines(buf: &Buffer) -> usize {
    let n = buf.len_lines();
    if n > 0 && buf.line_start(n - 1) == buf.len() {
        n - 1
    } else {
        n
    }
}

fn push_line(out: &mut String, sign: char, buf: &Buffer, line: usize) -> bool {
    if out.len() > MAX_OUTPUT_BYTES.saturating_sub(16_400) {
        out.push_str("\n… diff truncated\n");
        return false;
    }
    out.push(sign);
    // A very long line is shown cut: the diff of a 1 GB single line must not copy it into the report.
    out.push_str(&buf.line_prefix(line, 4096));
    if buf.line_len(line) > 4096 {
        out.push('…');
    }
    out.push('\n');
    if buf.line_start(line + 1) == buf.line_start(line) + buf.line_len(line) {
        out.push_str("\\ No newline at end of file\n");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(a: &str, b: &str) -> Vec<(Range<usize>, Range<usize>)> {
        diff(&Buffer::from_text(a), &Buffer::from_text(b)).unwrap().into_iter().map(|h| (h.old, h.new)).collect()
    }

    /// Rebuilds `new` from `old` and the hunks: the definition of a correct diff.
    fn apply(a: &str, b: &str, hunks: &[Hunk]) -> String {
        let (al, bl): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
        let mut out = Vec::new();
        let mut at = 0;
        for h in hunks {
            out.extend_from_slice(&al[at..h.old.start]);
            out.extend_from_slice(&bl[h.new.clone()]);
            at = h.old.end;
        }
        out.extend_from_slice(&al[at..]);
        out.join("\n")
    }

    #[test]
    fn identical_and_empty_documents_have_no_hunks() {
        let _serial = perfkit::serial();
        assert!(d("", "").is_empty());
        assert!(d("a\nb\n", "a\nb\n").is_empty());
        assert_eq!(d("", "a\n"), [(0..0, 0..1)]);
        assert_eq!(d("a\n", ""), [(0..1, 0..0)]);
    }

    #[test]
    fn simple_edits_are_minimal() {
        let _serial = perfkit::serial();
        assert_eq!(d("a\nb\nc\n", "a\nX\nc\n"), [(1..2, 1..2)]);
        assert_eq!(d("a\nb\nc\n", "a\nc\n"), [(1..2, 1..1)]);
        assert_eq!(d("a\nc\n", "a\nb\nc\n"), [(1..1, 1..2)]);
        assert_eq!(d("a\nb\nc\nd\ne\n", "X\nb\nc\nd\nY\n"), [(0..1, 0..1), (4..5, 4..5)]);
    }

    #[test]
    fn a_missing_final_newline_is_a_changed_line() {
        let _serial = perfkit::serial();
        assert_eq!(d("a\nb", "a\nb\n"), [(1..2, 1..2)]);
    }

    #[test]
    fn random_small_inputs_always_reconstruct_the_new_text() {
        let _serial = perfkit::serial();
        let mut seed = 0x1234_5678_9ABC_DEF1u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for case in 0..3000 {
            let mk = |next: &mut dyn FnMut() -> u64| -> String {
                (0..(next() % 14)).map(|_| format!("{}\n", ["a", "b", "c", "dd", ""][(next() % 5) as usize])).collect()
            };
            let (a, b) = (mk(&mut next), mk(&mut next));
            let hunks = diff(&Buffer::from_text(&a), &Buffer::from_text(&b)).unwrap();
            assert_eq!(apply(&a, &b, &hunks), b.lines().collect::<Vec<_>>().join("\n"), "case {case}: {a:?} -> {b:?}");
            for w in hunks.windows(2) {
                assert!(w[0].old.end < w[1].old.start || w[0].new.end < w[1].new.start, "hunks must not touch");
            }
        }
    }

    #[test]
    fn unified_output_has_headers_context_and_merges_close_hunks() {
        let _serial = perfkit::serial();
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
        let new = "1\n2\nX\n4\n5\n6\n7\n8\nY\n10\n";
        let u = unified(&Buffer::from_text(old), &Buffer::from_text(new), 1).unwrap();
        assert_eq!(u, "@@ -2,3 +2,3 @@\n 2\n-3\n+X\n 4\n@@ -8,3 +8,3 @@\n 8\n-9\n+Y\n 10\n");
        let merged = unified(&Buffer::from_text(old), &Buffer::from_text(new), 3).unwrap();
        assert_eq!(merged.matches("@@").count(), 2, "one hunk header");
        assert!(unified(&Buffer::from_text(old), &Buffer::from_text(old), 3).unwrap().is_empty());
    }

    #[test]
    fn a_one_line_change_in_a_big_file_is_fast_and_small() {
        let _serial = perfkit::serial();
        let body: String = (0..200_000).map(|i| format!("row {i}\n")).collect();
        let (a, b) = (Buffer::from_text(&body), Buffer::from_text(&body.replacen("row 100000\n", "CHANGED\n", 1)));
        let (hunks, st) = perfkit::measure(|| diff(&a, &b).unwrap());
        assert_eq!(hunks, [Hunk { old: 100_000..100_001, new: 100_000..100_001 }]);
        assert!(st.peak_extra < 16 * 1024 * 1024, "hash tables for 400k lines: {} bytes", st.peak_extra);
    }

    #[test]
    fn totally_different_documents_stop_with_an_error_instead_of_hanging() {
        let _serial = perfkit::serial();
        let a: String = (0..300_000).map(|i| format!("a{i}\n")).collect();
        let b: String = (0..300_000).map(|i| format!("b{i}\n")).collect();
        let started = std::time::Instant::now();
        assert_eq!(diff(&Buffer::from_text(&a), &Buffer::from_text(&b)), Err(DiffError::TooDifferent));
        assert!(started.elapsed() < std::time::Duration::from_secs(30), "{:?}", started.elapsed());
    }

    #[test]
    fn many_changes_within_the_cap_still_work() {
        let _serial = perfkit::serial();
        let a: String = (0..20_000).map(|i| format!("l{i}\n")).collect();
        let b: String = (0..20_000).map(|i| if i % 20 == 0 { format!("X{i}\n") } else { format!("l{i}\n") }).collect();
        let hunks = diff(&Buffer::from_text(&a), &Buffer::from_text(&b)).unwrap();
        assert_eq!(hunks.len(), 1000);
    }

    #[test]
    fn very_long_lines_are_hashed_not_copied_into_the_report() {
        let _serial = perfkit::serial();
        let long = "x".repeat(5_000_000);
        let (a, b) = (Buffer::from_text(&format!("{long}\nend\n")), Buffer::from_text(&format!("{long}y\nend\n")));
        let u = unified(&a, &b, 1).unwrap();
        assert!(u.len() < 20_000, "{}", u.len());
        assert!(u.contains('…'));
    }

    #[test]
    fn the_report_is_capped() {
        let _serial = perfkit::serial();
        // 900 replaced lines = 1800 edits (within the cap) of 4 KB each: far more than the output limit.
        let a: String = (0..900).map(|i| format!("{}{i}\n", "p".repeat(4000))).collect();
        let b: String = (0..900).map(|i| format!("{}{i}\n", "q".repeat(4000))).collect();
        let u = unified(&Buffer::from_text(&a), &Buffer::from_text(&b), 3).unwrap();
        assert!(u.len() <= MAX_OUTPUT_BYTES + 64, "{}", u.len());
        assert!(u.ends_with("… diff truncated\n"));
    }
}
