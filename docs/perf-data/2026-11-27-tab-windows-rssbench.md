# 2026-11-27 tab/window changes

Command: `cargo run --release -p rssbench -- 40 --trim`

allocator: system (glibc), malloc_trim after every step, document size: 40 MB

| after operation (fixtures retained until final row) | RSS MB | ms |
|---|---|---|
| process start | 3 | 0 |
| open in-memory bytes + drop a document | 84 | 58 |
| format JSON (stream into a new rope), undo, drop | 84 | 481 |
| replace-all on every line, undo, redo, drop | 86 | 298 |
| save (stream) + find + count, drop | 85 | 72 |
| preview JSON tree (within UI size limit), drop | 85 | 8 |
| folder search of a large file, drop | 86 | 92 |
| drop the test inputs | 5 | 0 |

resident memory retained after everything: 2 MB above process start
