# Drin settings

Open **View → Settings** or press **Ctrl+,** on Linux and Windows, or **⌘+,** on macOS.
Search by name, description, or settings key. Use **Modified** to see changes at the selected scope.
Changes apply as you edit. The status bar reports when Drin saves them to its private config or retries a write.

## Editor overrides

The **Editor** section shows the value being edited and the source of the effective value for the active document.
Settings are applied in this order, with the last specific value taking priority:

1. **User** applies in every window.
2. **File type** applies to the active document's file type in every window.
3. **Workspace** applies to documents inside the folder opened in Explorer.
4. **Workspace file type** applies to that file type inside the open folder.

**Reset** reveals the inherited value. **Override** pins the inherited value at the selected scope.
Menu toggles edit user preferences. A menu tooltip indicates when a scoped value takes priority.

The scopes cover default view mode (**Preview**, **Split**, or **Edit** for previewable formats when their format extension is enabled), word wrap, line numbers, whitespace markers, smart typing, spell checking, indentation, and tab width.
Large-file wrapping lays out only the visible rows. **Default** indentation preserves Drin's existing
behavior. The Tab key inserts a tab, and smart indentation and Indent Lines use spaces. Selecting **Spaces** or
**Tabs** applies the choice to all three. Existing whitespace and formatter output are preserved.

Drin keeps workspace preferences in its private config and matches documents by canonical path. A project folder
cannot supply editor settings. Each document in a split uses its own effective values.

Built-in extensions have settings on their details pages. These include **Default view mode**,
Markdown **Live preview in editor**, CSV **Max preview rows** and JSON **Auto-expand depth**.
Ordinary desktop builds omit the experimental Gemini Agent. Its settings stay locked in builds
with `--features agent`. See [privacy and recovery](SECURITY.md#privacy-and-recovery).

## Keyboard shortcuts

Open **Settings → Keyboard shortcuts**. Search by command or key. Choose **Add shortcut**, press one key combination
or two in sequence, then confirm. Drin lists conflicts with the same shortcut or chord prefix before assignment.
Choose **Remove** to unbind a shortcut or **Reset** to restore inherited bindings.

User shortcuts take priority over built-in and extension shortcuts. Drin keeps user bindings for disabled extensions.
Chords time out after one second in use. The recorder waits for confirmation. App shortcut handling pauses during
modal dialogs and IME composition. Native clipboard shortcuts are reserved for the focused text field.

## Display language

Open **Settings → Appearance → Language**. **System default** selects the first compatible installed language from
the operating system's preferences, with English as fallback. Existing installations that used implicit English retain
that choice. English, Shqip, Deutsch, Français, and Español are built in.

Install the optional Simplified Chinese, Japanese, or Arabic `.dpx` through **Extensions → Install from File**, then
choose the pack in Settings. Drin switches display language in all open windows. Disabling or removing a selected
pack temporarily falls back to English. Each pack includes a font that covers its catalog. Arabic text is shaped
and ordered right to left, including mixed Arabic and Latin labels. Settings, the menu and status bars, and the
sidebar and preview positions follow the display direction. Document editing and tab drag ordering retain their existing behavior.

Build the packs from this checkout once Rust dependencies are available:

```sh
cargo build --release -p extkit
for pack in locale-zh-hans locale-ja locale-ar; do
  dir="examples/extensions/$pack"
  font="$dir/ui.otf"
  if [ "$pack" = locale-ar ]; then font="$dir/ui.ttf"; fi
  target/release/extkit locale-check "$dir/extension.json"
  target/release/extkit pack "$dir/extension.json" --data-only --locale-font "$font" -o "target/$pack.dpx"
  target/release/extkit check "target/$pack.dpx"
done
```

See [Locale contributions](extensions/manifest.md#contributeslocales-at-most-8) for how to write a pack.
