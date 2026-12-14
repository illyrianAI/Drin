# egui and epaint 0.37.0

These sources are based on the published egui and epaint 0.37.0 crates
and retain the upstream MIT or Apache-2.0 licensing.

Drin carries the text layout changes from [egui PR #8818](https://github.com/emilk/egui/pull/8818)
for Unicode bidirectional ordering, shaping, and visual selection geometry.
The patch adds the hardcoded Unicode data feature of `unicode-bidi` to epaint.
Drin also makes the menu bar inherit the parent's horizontal direction and
uses the primitive `f32::EPSILON` constant in the scene container.

When upgrading egui, check whether the upstream release includes the bidi
patch and rerun Drin's bundled locale and editor input tests.
