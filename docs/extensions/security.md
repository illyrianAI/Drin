# Extension security model

Treat every extension as untrusted. An extension can see the content supplied to it,
report messages, use granted storage and propose incorrect results. Review changes before
saving. The controls below limit what a guest can do and bound the work it can request.

## Boundaries

| Threat | Control |
|---|---|
| Reading files, network, processes, environment, clock, clipboard | The module runs in wasmi, a WebAssembly interpreter (no JIT, no executable memory). The host allows `drin.log`, `drin.is_cancelled`, `drin.report_progress` and three storage functions with the `storage` permission. Anything else is refused before the install dialog opens. The linker defines only the granted functions. |
| Exhausting CPU | Every call has a fuel budget (see [api.md](api.md)). Running out traps the call and disables the extension. |
| Exhausting memory | Linear memory is capped per extension (≤ 64 MiB). Inputs and outputs are size-checked on the host before being copied. Previews, diagnostics and logs have count and size caps. |
| Freezing the editor | Calls never run on the UI thread (enforced at runtime, not just by convention). Results bound to an older document revision are discarded. |
| Corrupting documents or files | Extensions cannot write files. Replacements go through the normal edit path as one undo step, within the document memory budget. |
| Crashing Drin | Traps are errors. Each call runs under `catch_unwind`, so a host-side panic disables the extension instead of the editor. |
| Hostile packages | Drin's own section walker parses the package before wasmi sees it: bounded sizes, LEB128 overflow checks, at most 1024 sections, one manifest, signature last. The manifest is parsed strictly with size and count limits. |
| Tampering after install | Packages are pinned by SHA-256 and stored under the [profile permissions](README.md). The hash is re-checked, and the embedded manifest compared with the cached one, every time a module loads. A mismatch refuses to load. |
| Impersonation | Extension messages are prefixed with the extension's name and rate-limited. Extensions cannot replace built-in commands, shortcuts or formats. |
| Malicious updates | An update needs a higher version and, if the installed version was signed, the same publisher key. |
| Unwanted installation | There is no download path. The user picks a file and confirms a dialog that shows publisher, signature, SHA-256, permissions and contributions. |
| Organisation control | A read-only admin policy can disable extensions, require trusted signatures, block ids or hashes and forbid developer mode ([admin-policy.md](admin-policy.md)). A corrupt policy file disables extensions (fails closed). |

Installation validates the module without executing it. Loading rechecks the package
hash and manifest. The loader translates the module before running guest code to
prevent compilation from consuming a partial execution slice. Packages and raw modules
have an 8 MiB input limit. Translation costs host memory and CPU outside the guest
linear memory cap and the reported per-call timings. Unloading drops the guest engine.

## What signatures mean

A valid signature proves the package was not changed since the holder of that key signed it. It does not prove the
code is benign. Drin shows:

* **Signed: trusted publisher**: the key is trusted by you or by the admin policy.
* **Signed: unknown key**: the signature is valid but the key is new. You can choose to trust it while installing.
* **UNSIGNED**: no signature. Installation is allowed after an explicit warning, unless the policy requires
  signatures. The package is still pinned by hash.
* An **invalid** signature always refuses installation.

## Crash attribution

While an extension's code runs (activation, commands, formats, validation, previews), its id is recorded in
`extensions/inflight.json` in the profile and removed when the call ends. If Drin dies in the middle (an abort, an
out-of-memory kill), the next start reads the file, turns those extensions off and says so, so a crash cannot repeat
at every start. Frequent small provider calls (completion, spelling, status, outline) are not recorded.

## Software bill of materials and fuzzing

`docs/SBOM.txt` lists every package in `Cargo.lock` with its version and archive checksum; a test fails when it is
stale. `fuzz/` holds `cargo-fuzz` targets for the package walker and install check, the manifest and policy parsers,
the ABI v1 decoders and the grammar engine.

## Residual risks

* An extension the user runs can return wrong or misleading text. Review a command's changes like any other edit;
  undo reverts them.
* Validation and preview results are shown as they are returned. A malicious formatter could report false errors.
* The policy location on Windows comes from `%ProgramData%`. A user who controls their own process environment can
  point Drin elsewhere. The policy prevents casual misuse; it does not defend against the machine's own user.
* wasmi is a dependency. Its validation and interpreter are part of the trusted computing base, and its updates are
  tracked by `cargo deny` advisories.
* The developer-mode loader skips signatures by design. Leave developer mode off, or forbid it by policy, on machines
  that do not build extensions.
