# Changelog

## Unreleased · first public beta candidate

- Preserve the latest journal snapshot when the host exits without an approved quit.
  Show recovery availability and explain what happens on discard.
- Recheck Save As source revisions, open destinations and overwrite confirmations.
  Carry the reviewed destination stamp through file saves and exports.
- Keep Find in Selection and replacement aligned for overlapping text and greedy expressions.
- Reduce temporary memory for long-line editing and avoid repeated rope position conversions.
- Load WebAssembly codecs before metered execution so the packaged PDF extension can read its output.
- Restore Git operations on Linux installations where the dynamic loader expects libraries under `/usr`.
- Restore macOS terminal compilation. Keep terminal descriptors private across process launches,
  collect terminated shells on Unix and release Windows pipes if setup fails.
- Make extension validation messages distinguish static checks from local trust and policy decisions.
- Exclude the locked experimental Agent from ordinary builds. Refresh affected dependency
  versions and add distribution notices, an expanded inventory and release checks.

This entry describes development changes. No beta artifact or signed release is published by this change.
