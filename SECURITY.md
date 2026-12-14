# Reporting security issues

Email [illyriangit@gmail.com](mailto:illyriangit@gmail.com) privately with the subject
“Drin security report”. Please keep reports, samples and technical details out of
public issues, pull requests and discussions.

Include the affected commit or version, operating system, expected behavior, observed
impact and a minimal sanitized example. Remove user text, credentials, private paths
and identifying metadata. Do not test on others' systems or share personal documents.

The project is in pre-beta. Report against the current development branch and identify
older affected revisions when known. There is no published support lifetime or response
deadline yet. Maintainers should acknowledge privately, reproduce on an isolated copy,
coordinate a fix and regression test, and agree on disclosure timing with the reporter.
Publish affected versions, upgrade guidance and credit only with the reporter's consent.

If a credential could have been exposed, revoke it at the issuing service, replace it
in all consumers, review its use and restrict access to affected logs and artifacts.
Coordinate any history cleanup with the owner after rotation. Deleting a file alone
does not revoke a credential.

See the [security model](docs/SECURITY.md) for sandbox boundaries, profile privacy,
recovery behavior and limits.
