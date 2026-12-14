# Extension key generation follow-up

`extkit keygen` claims the `.secret` path first with an owner-only temporary
file, then publishes `.public` with a same-directory temporary file and
`std::fs::hard_link`. Hard-link creation fails if any destination entry already
exists, so concurrent invocations cannot replace one another. A preflight check
avoids creating a secret for the ordinary case where `.public` already exists;
the hard-link operation remains the authoritative race-safe check.

If secret publication succeeds but public publication fails (for example, a
directory appears at `.public`), the secret is intentionally retained and the
error tells the operator to keep/back it up, derive the public key externally,
or choose another basename. The operation cannot roll back the secret without
risk of deleting an unrelated file.

The method relies on filesystem hard-link semantics available on the supported
platforms. The temporary file is synced and its handle closed before linking;
directory metadata durability follows the existing atomic-write contract.
