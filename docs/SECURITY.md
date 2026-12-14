# Drin security model (zero trust)

**Assets:** the user's files and unsaved text; the user's machine. **Attacker:** anyone who can influence a file, a
folder, the clipboard, the config/session files, or a plugin. Nothing from outside the process is trusted.

| Boundary | Control | Enforced by |
|---|---|---|
| Network and processes | No editor telemetry or automatic updates. The default desktop executable excludes the network-capable Agent. Git uses a first-party companion with Linux bubblewrap, macOS Seatbelt or Windows process controls. The terminal is off by default and blocked in safe mode. A user-started shell can access files and networks as that user. | `crates/git-companion`, `crates/terminal`, `crates/policy` |
| Native code | Reviewed first-party boundaries include allocator trimming, native drag and drop, terminal PTYs, the Android entry point and the guest SDK's WebAssembly imports. Third-party dependencies have independent native and unsafe code. | workspace lints and `policy` tests |
| Supply chain | Locked registry sources, local egui and epaint patches, dependency-count budget and license review across editor, example and fuzz lockfiles | `policy`, `cargo deny` and [distribution notices](../THIRD_PARTY_NOTICES.md) |
| Native file drops | local file URIs only; 128 paths / 1 MiB, four bounded nonblocking receives, 5 s deadline, no document contents in tab MIME, normal background open/admission checks | `native-dnd`, `app-shell::file_drop`, UI tests |
| Opening files | regular-file checks before and after opening, 2 GiB normal-read cap, decoded document admission, bounded reads and metadata consistency checks. Unix document reads open nonblocking without acquiring a controlling terminal and validate the opened handle; other platforms and workspace/private/plugin paths retain residual races. | `app-io::files::read_limited`, `workspace::search` |
| Private data | Private writes refuse links and restrict files and directories to 0600 and 0700 on Unix. Windows relies on inherited ACLs. Document saves follow target permissions or the creation mask and preserve an existing link. | `app-io::files` |
| Android document picker | One selected content URI per request. Provider reads run off the UI threads, are capped, and create a new owner-only file atomically. Saves apply to the private copy. | `DrinActivity`, `app-io::import` |
| Markdown | image loaders are not built in, so a document cannot make the app read local paths | `app-ui` preview test |
| Hostile structure | HTML/YAML nesting capped at 256, YAML alias expansion budget (1 M values) | `formats` tests |
| Config / session | size-capped (4 MiB), corrupt or hostile JSON falls back to defaults | `app-io::store` |
| Search patterns and edits | regex size and cache caps; replace-all accepts at most two million matches, 128 MiB of replacement text, and 16 MiB per expansion. An over-budget document edit is discarded in full. | `editor-core::search` tests |
| Formatters | parse-tree formats refuse oversized input; streaming ones have O(1) memory | `formats::FormatLimits` |
| Saving | temp file → fsync → destination stamp recheck → atomic rename; permissions preserved. Unix stamps include file identity and change time; the final check and rename are not indivisible. | `app-io::files` |
| Crashes | UI panics are caught, unsaved buffers are journaled (checksummed, never touching user files) | `app-shell::guard`, `app-io::recovery` |
| Extensions | WebAssembly sandbox (wasmi interpreter, no JIT). Capabilities scoped per manifest (`document:read`, `document:replace`, `storage`, host-pinned `internet`); no fs/net/clock/env/processes. Fuel-sliced CPU/wall-clock limits, `AtomicBool` mid-call cancellation, bounded meta JSON pre-scanning, input/output caps, calls never on the UI thread; results applied only to the unchanged revision as one undo step. Packages parsed by a bounded section walker, manifest parsed strictly, Ed25519 signatures (`ed25519-compact`), SHA-256 pinning re-checked at every load, key continuity on update, consent dialog, fail-closed admin policy, safe mode. Failure disables the extension, never the editor. See [extensions/security.md](extensions/security.md). | `crates/plugin-host`, `crates/extensions`, `crates/policy` |

## Privacy and recovery

Report sensitive issues through the [private disclosure policy](../SECURITY.md).
Crashes and unexpected returns from the desktop event loop retain recovery state.
A confirmed quit discards recovery copies for discarded edits. The journal is **unencrypted**.
Recent files, session paths, settings, workspace preferences, extension storage and unsaved text
can persist in the user's profile. Protect the profile and backups. A full disk, unavailable
storage or an interruption before a checkpoint can leave recent edits outside recovery.
Save As binds the source revision and overwrite confirmation to the pending request.
A destination stamp recheck reduces the conflict window. The check and rename are separate
filesystem operations. Metadata alone cannot identify every external rewrite.

The optional `agent` Cargo feature includes experimental code for HTTPS via ureq and rustls
with WebPKI roots, the Gemini CLI and approved shell tools. Its UI stays locked off even with
that feature compiled. Development API keys and thread files, if present, are private files
without application-level encryption. The TLS provider includes native dependencies.
The default `drin` build omits these components. The standalone `drin-mcp` server uses
stdio and grants its client read access under the selected root. Use a dedicated folder.

The Git sandbox sets a fixed library search path inside the existing read-only mounts
on Linux. Git review and staging need a working sandbox. Windows does not supply equivalent
filesystem isolation. Terminal commands run outside the extension sandbox. A WebAssembly
extension with read access can process supplied content and produce incorrect edits.
The Windows administrator policy path depends on `%ProgramData%`. CI builds fuzz targets.
Continuous fuzzing and independent native-code review remain separate assurance work.

Each running instance uses its own journal directory and holds an OS file lock. Only abandoned runs can be
claimed for recovery, and legacy flat journals are claimed by at most one current instance. Close older Drin
versions before upgrading; they do not participate in this locking protocol.
Recovery writes stream the encoded document into a checksummed atomic record (RNR2); RNR1 records remain readable.
Startup restores at most 128 MiB of journal data and 256 entries at a time, leaving additional records intact for
the next restart after saving recovered tabs.
The ordinary application excludes developer screenshot, scripted edit and diagnostic environment hooks. Developers
must explicitly enable `dev-tools` at build time. A built-in-only build is available with `--no-default-features`,
which excludes the WebAssembly plugin host.
Folder replacement applies only displayed match ranges, checks searched file stamps and skips documents that were
dirty in any open window at confirmation. Each file is committed separately; cancellation stops pending files, not
already completed writes. The result reports skipped and changed files.
Physical render surfaces are capped at 16 Mi pixels per window (64 MiB for one RGBA framebuffer). Oversized
surfaces request a smaller window and skip allocation while preserving texture updates. This is a per-window cap,
not a whole-process memory guarantee.
File admission uses a 512 MiB estimated document budget across windows, reserving 20% of available space for
rope overhead and independently bounding decoded text during streaming loads. Session restoration loads the previously active file per window, retaining other
paths as explicitly unloaded files, not empty editable tabs. Direct text/paste and replacement operations use
available document admission and individual work caps; undo charges changed and deleted chunks rather than
double-counting all shared snapshots. Background file/format results and save continuations check the originating
document identity and revision. Huge-file inspection is read-only and allocates one 8 KiB page at a time.
These protections are not a full process RSS or aggregate worker/renderer budget.
This is engineering hardening, not a formal certification.

## Native drag bridge

`native-dnd` has a safe API. Its crate denies unsafe; only `src/wayland/ffi.rs` and
`src/windows_ffi.rs` opt out. Policy checks reject additional bypasses and changes to their
three-block budgets. Wayland borrows winit's display, surface and toplevel proxies; the owned
display and retained window Arcs outlive those proxies and their separate event queue. It never
reassigns winit's event queue or destroys its objects. Win32 only queries capture/hit testing,
using borrowed live HWNDs; there are no native callbacks or hooks. AppKit and X11 use safe bindings.

One data device per Wayland seat receives offers; selection offers are discarded without changing
clipboard ownership. Seat-scoped targets cannot redirect a different seat's active tab transaction.
File offers are read nonblocking into capped buffers. Thumbnails use anonymous memfd shared memory,
not disk paths. The adapter never opens, saves or serializes documents. The private tab MIME is
one gesture's capability within this process and carries no text or file list.
