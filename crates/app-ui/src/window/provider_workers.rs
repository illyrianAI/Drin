//! Bounded, scoped provider work; small requests stay on their existing background worker.
const UNIT: usize = 256 * 1024;

#[derive(Debug)]
pub(super) struct WorkerPanic;

pub(super) fn map<'a, T: Sync, R: Send>(
    items: &'a [T],
    work: usize,
    max_cpus: usize,
    op: impl Fn(&'a T) -> R + Sync,
) -> Result<Vec<R>, WorkerPanic> {
    let workers = (work / UNIT).clamp(1, max_cpus.max(1)).min(items.len());
    if workers <= 1 {
        return Ok(items.iter().map(op).collect());
    }
    std::thread::scope(|scope| {
        let mut chunks = items.chunks(items.len().div_ceil(workers));
        let tail = chunks.next_back().unwrap_or(&[]);
        let mut jobs = Vec::with_capacity(workers - 1);
        for chunk in chunks {
            let op = &op;
            let handle = std::thread::Builder::new()
                .name("drin-provider".into())
                .spawn_scoped(scope, move || chunk.iter().map(op).collect::<Vec<_>>());
            jobs.push((chunk, handle));
        }
        let last: Vec<_> = tail.iter().map(&op).collect();
        let mut out = Vec::with_capacity(items.len());
        let mut failed = false;
        for (chunk, handle) in jobs {
            match handle {
                Ok(handle) => match handle.join() {
                    Ok(found) => out.extend(found),
                    Err(_) => failed = true,
                },
                // The caller is already a background worker: retain progress if the OS refuses a child.
                Err(_) => out.extend(chunk.iter().map(&op)),
            }
        }
        out.extend(last);
        if failed {
            Err(WorkerPanic)
        } else {
            Ok(out)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashSet, sync::Mutex, thread::ThreadId};

    #[test]
    fn bounds_execution_threads_preserves_order_and_keeps_small_work_serial() {
        let items: Vec<_> = (0..32).collect();
        let legacy_threads = Mutex::new(HashSet::<ThreadId>::new());
        let legacy = std::thread::scope(|scope| {
            let jobs: Vec<_> = items
                .iter()
                .map(|item| {
                    let seen = &legacy_threads;
                    scope.spawn(move || {
                        seen.lock().unwrap().insert(std::thread::current().id());
                        item * 2
                    })
                })
                .collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect::<Vec<_>>()
        });
        assert_eq!(legacy_threads.lock().unwrap().len(), 32);
        for (work, cap, expected) in [(32 * UNIT, 8, 8), (32 * UNIT, 2, 2), (32, 8, 1)] {
            let seen = Mutex::new(HashSet::<ThreadId>::new());
            let bounded = map(&items, work, cap, |item| {
                seen.lock().unwrap().insert(std::thread::current().id());
                item * 2
            })
            .unwrap();
            assert_eq!(bounded, legacy);
            assert_eq!(seen.lock().unwrap().len(), expected);
        }
        assert!(map::<usize, usize>(&[], usize::MAX, 8, |x| *x).unwrap().is_empty());
    }

    #[test]
    fn a_panicking_child_is_joined_and_reported_without_panicking_the_caller() {
        assert!(map(&[0, 1], 2 * UNIT, 2, |item| {
            if *item == 0 {
                panic!("injected provider worker panic");
            }
            *item
        })
        .is_err());
    }
}
