# Publishing extensions

Drin never downloads anything. You distribute `.dpx` files any way you like (a web page, a release on a code host,
an internal file share), and users install them with "Extensions: Install from File…".

## Versions

* `version` is `MAJOR.MINOR.PATCH`. An update must have a higher version than the installed one. Installing the
  same file again is a no-op.
* Raise MAJOR when you remove or rename a command or setting. Users' shortcuts and settings refer to them by id.
* Drin keeps the previous version. The user can roll back once from the Extensions panel.

## Signing

```bash
extkit keygen acme                         # acme.secret (owner-only on Unix) and acme.public, hex
extkit sign acme-base64.dpx --key acme.secret
extkit inspect acme-base64.dpx            # shows the key fingerprint
```

Key generation never replaces an existing secret or public path, including concurrent invocations.
If secret publication succeeds but public publication fails, the error identifies the retained secret.
Keep and back up that seed; do not delete it or assume rerunning `keygen` repairs the pair. Derive its public key
with an offline Ed25519 tool, or use another basename to generate a new pair. Publication requires filesystem
hard-link support; directory crash durability is not guaranteed by this portable writer.


* Signing appends a `drin.signature` section. It covers every byte before it, so sign **after** packing. Re-signing
  replaces an existing signature.
* **Key continuity**: once users install a signed version, every update must be signed with the same key. Drin
  refuses an update signed with a different key or not signed at all. Keep the secret key offline and backed up.
  Losing it means users must uninstall and reinstall.
* Publish the fingerprint (`extkit inspect` prints it) where users can check it, for example next to the download.
* Organisations can distribute a list of trusted keys through the admin policy.

## Checklist before a release

1. `cargo test` (native unit tests) and `extkit test <pkg> tests/cases`.
2. `extkit check <pkg>`: the manifest is valid, imports match permissions, size is within limits.
3. Ask only for the permissions you use.
4. `extkit sign`, then `extkit inspect` to confirm the signature and SHA-256.
5. Publish the `.dpx`, its SHA-256 and your key fingerprint together.
