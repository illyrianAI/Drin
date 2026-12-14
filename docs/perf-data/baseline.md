| operation | size MB | peak extra MB | peak / size | ms | RSS MB |
|---|---|---|---|---|---|
| open | 1 | 3.1 | 3.13 | 5 | 7 |
| save (serialize) | 1 | 3.9 | 3.92 | 2 | 10 |
| find-next (as app: to_text+scan) | 1 | 2.9 | 2.88 | 1 | 11 |
| find-all count | 1 | 2.9 | 2.88 | 0 | 11 |
| replace-all (every line) | 1 | 5.0 | 5.04 | 5 | 13 |
| undo replace-all | 1 | 2.0 | 2.00 | 1 | 14 |
| folder search (1 file) | 1 | 4.1 | 4.14 | 3 | 16 |
| format json | 1 | 23.5 | 23.54 | 31 | 33 |
| minify json | 1 | 22.0 | 22.04 | 24 | 41 |
| preview json | 1 | 18.6 | 18.61 | 18 | 41 |
| format csv | 1 | 7.2 | 7.23 | 9 | 41 |
| preview csv | 1 | 6.1 | 6.09 | 14 | 41 |
| format markdown | 1 | 37.9 | 37.93 | 108 | 41 |
| preview markdown | 1 | 1.0 | 1.00 | 0 | 41 |
| format html | 1 | 29.6 | 29.64 | 73 | 52 |
| preview html | 1 | 60.1 | 60.10 | 81 | 80 |
| format toml | 1 | 38.6 | 38.64 | 36 | 80 |
| preview toml | 1 | 36.7 | 36.72 | 55 | 80 |
| format yaml | 1 | 42.0 | 41.96 | 83 | 84 |
| preview yaml | 1 | 40.0 | 40.04 | 82 | 84 |
| open | 10 | 31.4 | 3.14 | 10 | 84 |
| save (serialize) | 10 | 35.4 | 3.54 | 7 | 94 |
| find-next (as app: to_text+scan) | 10 | 23.1 | 2.31 | 3 | 94 |
| find-all count | 10 | 23.1 | 2.31 | 3 | 94 |
| replace-all (every line) | 10 | 46.5 | 4.65 | 29 | 94 |
| undo replace-all | 10 | 20.0 | 2.00 | 11 | 104 |
| folder search (1 file) | 10 | 41.4 | 4.14 | 23 | 124 |
| format json | 10 | 227.5 | 22.75 | 291 | 296 |
| minify json | 10 | 227.5 | 22.75 | 252 | 352 |
| preview json | 10 | 188.1 | 18.81 | 197 | 358 |
| format csv | 10 | 65.0 | 6.50 | 99 | 358 |
| preview csv | 10 | 57.1 | 5.71 | 147 | 358 |
| open | 50 | 156.8 | 3.14 | 50 | 288 |
| save (serialize) | 50 | 161.5 | 3.23 | 36 | 288 |
| find-next (as app: to_text+scan) | 50 | 92.3 | 1.85 | 31 | 288 |
| find-all count | 50 | 92.3 | 1.85 | 31 | 288 |
| replace-all (every line) | 50 | 217.5 | 4.35 | 181 | 371 |
| undo replace-all | 50 | 100.0 | 2.00 | 56 | 371 |
| folder search (1 file) | 50 | 206.8 | 4.14 | 157 | 429 |
| format json | 50 | 1162.7 | 23.25 | 1473 | 1245 |
| minify json | 50 | 1066.7 | 21.33 | 1241 | 1534 |
| format csv | 50 | 298.8 | 5.98 | 488 | 1534 |
