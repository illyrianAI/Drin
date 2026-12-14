# 2026-11-27 tab/window changes

Command: `cargo run --release -p opsbench -- --sizes 1,10,50`

| operation | size MB | peak extra MB | peak / size | ms | RSS MB |
|---|---|---|---|---|---|
| open (in-memory bytes) | 1 | 1.1 | 1.13 | 1 | 6 |
| save (stream to sink) | 1 | 0.0 | 0.00 | 0 | 7 |
| find-next | 1 | 0.0 | 0.00 | 0 | 7 |
| find-prev | 1 | 0.0 | 0.00 | 0 | 7 |
| count (cap 10k) | 1 | 0.0 | 0.00 | 0 | 7 |
| replace-all (every line) | 1 | 1.1 | 1.14 | 15 | 9 |
| undo replace-all | 1 | 0.0 | 0.00 | 0 | 9 |
| redo replace-all | 1 | 0.0 | 0.00 | 0 | 9 |
| open (streamed file) | 1 | 1.2 | 1.20 | 1 | 9 |
| save (atomic file) | 1 | 0.3 | 0.25 | 0 | 9 |
| folder search (1 file) | 1 | 1.0 | 1.01 | 2 | 10 |
| format json | 1 | 1.9 | 1.86 | 9 | 9 |
| minify json | 1 | 1.0 | 1.01 | 9 | 11 |
| format csv | 1 | 1.2 | 1.17 | 7 | 9 |
| preview csv | 1 | 6.0 | 6.00 | 17 | 8 |
| format markdown | 1 | 37.9 | 37.93 | 169 | 9 |
| format html | 1 | 11.4 | 11.42 | 18 | 19 |
| format toml | 1 | 38.6 | 38.64 | 40 | 40 |
| format yaml | 1 | 4.1 | 4.06 | 149 | 40 |
| open (in-memory bytes) | 10 | 11.4 | 1.14 | 11 | 45 |
| save (stream to sink) | 10 | 0.0 | 0.00 | 0 | 45 |
| find-next | 10 | 0.0 | 0.00 | 2 | 45 |
| find-prev | 10 | 0.0 | 0.00 | 1 | 45 |
| count (cap 10k) | 10 | 0.0 | 0.00 | 2 | 45 |
| replace-all (every line) | 10 | 11.4 | 1.14 | 69 | 57 |
| undo replace-all | 10 | 0.0 | 0.00 | 0 | 57 |
| redo replace-all | 10 | 0.0 | 0.00 | 0 | 57 |
| open (streamed file) | 10 | 11.4 | 1.14 | 9 | 60 |
| save (atomic file) | 10 | 0.3 | 0.03 | 4 | 68 |
| folder search (1 file) | 10 | 10.0 | 1.00 | 16 | 68 |
| format json | 10 | 18.1 | 1.81 | 94 | 68 |
| minify json | 10 | 9.9 | 0.99 | 90 | 78 |
| format csv | 10 | 11.4 | 1.14 | 72 | 78 |
| preview csv | 10 | 7.2 | 0.72 | 24 | 78 |
| format markdown | 10 | refused: over the markdown format limit | | | |
| format html | 10 | refused: over the html format limit | | | |
| format toml | 10 | refused: over the toml format limit | | | |
| format yaml | 10 | refused: over the yaml format limit | | | |
| open (in-memory bytes) | 50 | 56.8 | 1.14 | 49 | 178 |
| save (stream to sink) | 50 | 0.0 | 0.00 | 2 | 178 |
| find-next | 50 | 0.0 | 0.00 | 10 | 178 |
| find-prev | 50 | 0.0 | 0.00 | 13 | 178 |
| count (cap 10k) | 50 | 0.0 | 0.00 | 4 | 178 |
| replace-all (every line) | 50 | 56.8 | 1.14 | 230 | 224 |
| undo replace-all | 50 | 0.0 | 0.00 | 0 | 224 |
| redo replace-all | 50 | 0.0 | 0.00 | 0 | 224 |
| open (streamed file) | 50 | 56.8 | 1.14 | 64 | 221 |
| save (atomic file) | 50 | 0.3 | 0.01 | 20 | 221 |
| folder search (1 file) | 50 | 50.0 | 1.00 | 94 | 221 |
| format json | 50 | 89.9 | 1.80 | 455 | 262 |
| minify json | 50 | 49.4 | 0.99 | 411 | 369 |
| format csv | 50 | 56.8 | 1.14 | 344 | 171 |
| preview csv | 50 | 7.2 | 0.14 | 26 | 241 |
| format markdown | 50 | refused: over the markdown format limit | | | |
| format html | 50 | refused: over the html format limit | | | |
| format toml | 50 | refused: over the toml format limit | | | |
| format yaml | 50 | refused: over the yaml format limit | | | |
