# Admin policy

An administrator can control extensions for every user of a machine with a read-only JSON file:

| Platform | Location |
|---|---|
| Linux and other Unix | `/etc/drin/policy.json` |
| macOS | `/Library/Application Support/drin/policy.json` |
| Windows | `%ProgramData%\drin\policy.json` |

Make it writable only by administrators. When the file does not exist, there is no policy and users decide.

```json
{
  "extensions": "allow",
  "require_signature": true,
  "trusted_keys": ["3f1c…64 hex characters…"],
  "blocked": ["acme.old-tool", "9b2e…64-hex package sha256…"],
  "developer_mode": "deny",
  "extension_internet": "deny"
}
```

| Field | Default | Meaning |
|---|---|---|
| `extensions` | `"allow"` | `"deny"` turns off the whole extension system, including legacy plugins |
| `require_signature` | `false` | only packages signed by a key in `trusted_keys` install or load. Users cannot add keys. With an empty list nothing installs. |
| `trusted_keys` | `[]` | Ed25519 public keys (64 hex characters) shown as "trusted publisher" |
| `blocked` | `[]` | extension ids or package SHA-256 hashes that never install or load. Already installed ones are disabled at the next start. |
| `extension_internet` | `"allow"` | `"deny"` blocks internet consent and destination approvals while local features stay available |
| `developer_mode` | `"allow"` | `"deny"` hides Developer mode and ignores `--extension-dev` |

**Fails closed**: if the file exists but is unreadable, larger than 64 KiB, not valid JSON, or contains an unknown
field or a malformed value, Drin disables all extensions and says why in the Extensions panel. An error in the
policy therefore never loosens it.

The policy always wins over user settings. Users see in the Extensions panel which rules are in force.
On Linux, the Drin executable provides built-in Git. Use `blocked` with `drin.git` to turn it off or
`extension_internet` to enforce local-only use. The signature requirement applies to external packages.

## Provisioning extensions

Put `.dpx` packages in the `extensions` folder next to the policy file (`/etc/drin/extensions`,
`/Library/Application Support/drin/extensions` or `%ProgramData%\drin\extensions`; at most 32). Each one goes
through the same checks as an install (signature, `require_signature`, `blocked`, permissions) and is then loaded
read-only: it shows as "managed" in the Extensions panel and users cannot disable, update or remove it. If a user also
installed the same extension, the managed copy is used and the installed one is ignored. Packages that fail a check are
skipped with a message in the panel.
