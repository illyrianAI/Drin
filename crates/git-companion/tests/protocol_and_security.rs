//! Cross-platform E2E tests for the `drin-git` stdio protocol and serde security boundaries.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use git_companion::{Operation, RemoteDestination, RemoteTransport, Request, Response, MAX_REQUEST};
use std::{
    io::Write,
    process::{Command, Stdio},
};

const GIT_COMPANION_BIN: &str = env!("CARGO_BIN_EXE_drin-git");

fn invoke_companion(stdin_bytes: &[u8]) -> (std::process::ExitStatus, Response) {
    let mut child = Command::new(GIT_COMPANION_BIN)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn drin-git");
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(stdin_bytes).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    let resp: Response = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "drin-git did not emit valid Response JSON (status={:?}, stderr={:?}, stdout={:?}): {e}",
            output.status,
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        )
    });
    (output.status, resp)
}

#[test]
fn companion_stdio_rejects_malformed_unknown_fields_oversized_empty_and_non_repo() {
    // 1. Empty stdin returns structured Response::Error cleanly.
    let (status, resp) = invoke_companion(b"");
    assert!(status.success());
    assert!(matches!(resp, Response::Error(ref msg) if !msg.is_empty()), "unexpected: {resp:?}");

    // 2. Malformed JSON returns structured Response::Error cleanly.
    let (status, resp) = invoke_companion(b"{not valid json");
    assert!(status.success());
    assert!(matches!(resp, Response::Error(ref msg) if msg.contains("Invalid")), "unexpected: {resp:?}");

    // 3. Unknown field is rejected by #[serde(deny_unknown_fields)].
    let dir = tempfile::tempdir().unwrap();
    let unknown_field = serde_json::json!({
        "root": dir.path(),
        "operation": "status",
        "unexpected_extra_field": true
    })
    .to_string();
    let (status, resp) = invoke_companion(unknown_field.as_bytes());
    assert!(status.success());
    assert!(matches!(resp, Response::Error(_)), "unknown field must be rejected: {resp:?}");

    // 4. Oversized request (> MAX_REQUEST = 32 KiB) returns structured Response::Error.
    let oversized = vec![b' '; MAX_REQUEST + 16];
    let (status, resp) = invoke_companion(&oversized);
    assert!(status.success());
    assert!(
        matches!(resp, Response::Error(ref msg) if msg.contains("exceeds the review limit")),
        "oversized request must be rejected: {resp:?}"
    );

    // 5. Valid request targeting a non-repository directory returns clean error JSON without crashing.
    let valid_non_repo =
        serde_json::to_vec(&Request { root: dir.path().to_owned(), repository: None, operation: Operation::Status })
            .unwrap();
    let (status, resp) = invoke_companion(&valid_non_repo);
    assert!(status.success());
    assert!(
        matches!(resp, Response::Error(ref msg) if msg.contains("No Git repository")),
        "non-repo must return clean error: {resp:?}"
    );
}

#[test]
fn serde_strict_unknown_fields_and_remote_destination_validation() {
    let bad_req = r#"{"root":"/tmp","operation":"status","rogue":1}"#;
    assert!(serde_json::from_str::<Request>(bad_req).is_err());

    let bad_key = r#"{"worktree":[1,2],"git_dir":[1,3],"common_dir":[1,3],"extra":0}"#;
    assert!(serde_json::from_str::<git_companion::RepositoryKey>(bad_key).is_err());

    let bad_drop = r#"{"digest":"abc","newest_index":0,"extra":1}"#;
    assert!(serde_json::from_str::<git_companion::StashDropKey>(bad_drop).is_err());

    let bad_dest = r#"{"transport":"https","host":"example.com","port":443,"extra":1}"#;
    assert!(serde_json::from_str::<RemoteDestination>(bad_dest).is_err());

    assert!(RemoteDestination::new(RemoteTransport::Https, "example.com", 443).is_ok());
    assert!(RemoteDestination::new(RemoteTransport::Ssh, "", 22).is_err());
    assert!(RemoteDestination::new(RemoteTransport::Https, "example.com", 0).is_err());
    assert!(RemoteDestination::new(RemoteTransport::Https, "-bad.example.com", 443).is_err());
    assert!(RemoteDestination::new(RemoteTransport::Https, "0x7f000001", 443).is_err());
}
