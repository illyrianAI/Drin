# SQL Language (example, data only)

Syntax colours (a grammar), `--` comments for Toggle Line Comment, two snippets for `.sql` files, and a small
keymap (note: keybindings are currently global until the host adds language-scoped keybindings). No code: pack it
without a module.

```bash
extkit pack extension.json --data-only -o sql-language.dpx
extkit check sql-language.dpx
extkit highlight sql-language.dpx samples/report.sql   # every token the grammar colours
```
