| operation | size MB | peak extra MB | peak / size | ms | RSS MB |
|---|---|---|---|---|---|
| open | 1 | 1.1 | 1.13 | 1 | 7 |
| save (stream to sink) | 1 | 0.0 | 0.00 | 0 | 8 |
| find-next | 1 | 0.0 | 0.00 | 0 | 8 |
| find-prev | 1 | 0.0 | 0.00 | 0 | 8 |
| count (cap 10k) | 1 | 0.0 | 0.00 | 0 | 8 |
| replace-all (every line) | 1 | 1.2 | 1.22 | 15 | 10 |
| undo replace-all | 1 | 0.0 | 0.00 | 0 | 10 |
| redo replace-all | 1 | 0.0 | 0.00 | 0 | 10 |
| folder search (1 file) | 1 | 1.0 | 1.01 | 1 | 10 |
| format json | 1 | 3.8 | 3.79 | 7 | 9 |
| minify json | 1 | 2.9 | 2.94 | 6 | 13 |
| format csv | 1 | 3.1 | 3.11 | 7 | 10 |
| preview csv | 1 | 6.0 | 6.01 | 15 | 9 |
| format markdown | 1 | 37.9 | 37.93 | 127 | 13 |
| format html | 1 | 29.6 | 29.64 | 79 | 40 |
| format toml | 1 | 38.6 | 38.64 | 31 | 47 |
| format yaml | 1 | 38.3 | 38.34 | 73 | 56 |
| open | 10 | 11.4 | 1.14 | 6 | 57 |
| save (stream to sink) | 10 | 0.0 | 0.00 | 0 | 57 |
| find-next | 10 | 0.0 | 0.00 | 2 | 57 |
| find-prev | 10 | 0.0 | 0.00 | 1 | 57 |
| count (cap 10k) | 10 | 0.0 | 0.00 | 1 | 57 |
| replace-all (every line) | 10 | 12.4 | 1.24 | 154 | 57 |
| undo replace-all | 10 | 0.0 | 0.00 | 0 | 57 |
| redo replace-all | 10 | 0.0 | 0.00 | 0 | 57 |
| folder search (1 file) | 10 | 10.0 | 1.00 | 10 | 60 |
| format json | 10 | 33.5 | 3.35 | 60 | 61 |
| minify json | 10 | 25.2 | 2.52 | 58 | 83 |
| format csv | 10 | 26.8 | 2.68 | 73 | 53 |
| preview csv | 10 | 7.2 | 0.72 | 19 | 53 |
| format markdown | 10 | refused: over the markdown format limit | | | |
| format html | 10 | refused: over the html format limit | | | |
| format toml | 10 | refused: over the toml format limit | | | |
| format yaml | 10 | refused: over the yaml format limit | | | |
| open | 50 | 56.8 | 1.14 | 31 | 163 |
| save (stream to sink) | 50 | 0.0 | 0.00 | 2 | 163 |
| find-next | 50 | 0.0 | 0.00 | 9 | 163 |
| find-prev | 50 | 0.0 | 0.00 | 12 | 163 |
| count (cap 10k) | 50 | 0.0 | 0.00 | 9 | 163 |
| replace-all (every line) | 50 | 60.0 | 1.20 | 880 | 224 |
| undo replace-all | 50 | 0.0 | 0.00 | 0 | 224 |
| redo replace-all | 50 | 0.0 | 0.00 | 0 | 224 |
| folder search (1 file) | 50 | 50.0 | 1.00 | 62 | 224 |
| format json | 50 | 151.4 | 3.03 | 348 | 205 |
| minify json | 50 | 110.9 | 2.22 | 306 | 313 |
| format csv | 50 | 118.3 | 2.37 | 378 | 171 |
| preview csv | 50 | 7.2 | 0.14 | 22 | 184 |
| format markdown | 50 | refused: over the markdown format limit | | | |
| format html | 50 | refused: over the html format limit | | | |
| format toml | 50 | refused: over the toml format limit | | | |
| format yaml | 50 | refused: over the yaml format limit | | | |
