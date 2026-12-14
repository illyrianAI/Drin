use super::*;

fn primary(root: &Path) -> Instance {
    match Instance::start(root, &OpenRequest::default()).unwrap() {
        Startup::Primary(instance) => instance,
        Startup::Forwarded => panic!("expected a primary"),
    }
}

#[test]
fn lease_forward_acknowledgement_and_restart() {
    let d = tempfile::tempdir().unwrap();
    let owner = primary(d.path());
    let expected = OpenRequest { files: vec![d.path().join("skedar ë.txt")], safe_mode: false, development: false };
    std::thread::scope(|scope| {
        let client = scope.spawn(|| Instance::start(d.path(), &expected));
        let start = Instant::now();
        let message = loop {
            if let Some(message) = owner.receive().pop() {
                break message;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(message.request, expected);
        message.respond(Ok(())).unwrap();
        assert!(matches!(client.join().unwrap().unwrap(), Startup::Forwarded));
    });
    let old = owner.mailbox.clone();
    drop(owner);
    let next = primary(d.path());
    assert_ne!(old, next.mailbox);
    assert!(next.receive().is_empty());
}

#[test]
fn a_refusal_is_reported_to_the_secondary() {
    let d = tempfile::tempdir().unwrap();
    let owner = primary(d.path());
    std::thread::scope(|scope| {
        let client = scope.spawn(|| Instance::start(d.path(), &OpenRequest::default()));
        let start = Instant::now();
        loop {
            if let Some(message) = owner.receive().pop() {
                message.respond(Err("closing".into())).unwrap();
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(client.join().unwrap(), Err(InstanceError::Protocol(e)) if e == "closing"));
    });
}

#[test]
fn concurrent_clients_share_the_owner_and_the_queue_has_a_hard_admission_cap() {
    let d = tempfile::tempdir().unwrap();
    let owner = primary(d.path());
    std::thread::scope(|scope| {
        let clients: Vec<_> =
            (0..8).map(|_| scope.spawn(|| Instance::start(d.path(), &OpenRequest::default()))).collect();
        let start = Instant::now();
        let mut received = 0;
        while received < clients.len() {
            for message in owner.receive() {
                message.respond(Ok(())).unwrap();
                received += 1;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        for client in clients {
            assert!(matches!(client.join().unwrap().unwrap(), Startup::Forwarded));
        }
    });
    for index in 0..MAX_PENDING {
        std::fs::write(owner.mailbox.join(format!("request-{index}.req")), b"invalid").unwrap();
    }
    assert!(matches!(
        forward(&owner.mailbox, &encode(&OpenRequest::default()).unwrap(), Instant::now(), None),
        Err(InstanceError::Protocol(_))
    ));
}

#[test]
fn a_timed_out_client_removes_its_request_and_a_stale_generation_is_not_replayed() {
    let d = tempfile::tempdir().unwrap();
    let owner = primary(d.path());
    assert!(matches!(
        forward(&owner.mailbox, &encode(&OpenRequest::default()).unwrap(), Instant::now() - TIMEOUT, None),
        Err(InstanceError::Timeout)
    ));
    assert!(owner.receive().is_empty());
    let stale = owner.mailbox.clone();
    // Simulate an abandoned mailbox without running its clean-exit destructor.
    owner._lease.unlock().unwrap();
    std::fs::write(stale.join("request-stale.req"), b"not replayed").unwrap();
    let replacement = primary(d.path());
    assert!(!stale.exists());
    assert!(replacement.receive().is_empty());
}

#[test]
fn hostile_requests_and_endpoints_cannot_open_paths() {
    let d = tempfile::tempdir().unwrap();
    let owner = primary(d.path());
    std::fs::write(owner.mailbox.join("request-bad.req"), b"{bad").unwrap();
    assert!(owner.receive().is_empty());
    assert!(owner.mailbox.join("request-bad.ack").is_file());
    assert!(!valid_name("run-../escape", "run-"));
    assert!(!valid_name("/absolute", "run-"));
    assert!(encode(&OpenRequest { files: vec!["relative.txt".into()], ..Default::default() }).is_err());
    assert!(decode(br#"{"version":2,"files":[],"safe_mode":false,"development":false}"#).is_err());
    assert!(decode(br#"{"version":1,"files":[],"safe_mode":false,"development":false,"extra":1}"#).is_err());
    let many = OpenRequest { files: vec![d.path().join("a"); 129], ..Default::default() };
    assert!(encode(&many).is_err());
    assert!(decode(&vec![b' '; MAX_MESSAGE as usize + 1]).is_err());
    let arrays =
        format!(r#"{{"version":1,"files":[{}],"safe_mode":false,"development":false}}"#, vec!["[]"; 129].join(","));
    assert!(decode(arrays.as_bytes()).is_err());
    let request = owner.mailbox.join("request-error.req");
    Incoming { request: OpenRequest::default(), path: request.clone() }.respond(Err("\n\"ë".repeat(4096))).unwrap();
    let (reply, _) = files::read_limited(&request.with_extension("ack"), 4096).unwrap();
    assert!(serde_json::from_slice::<Result<(), String>>(&reply).unwrap().is_err());
}

#[cfg(unix)]
#[test]
fn non_unicode_paths_and_private_leases() {
    use std::os::unix::{ffi::OsStringExt, fs::PermissionsExt};
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join(std::ffi::OsString::from_vec(vec![b'a', 255]));
    let request = OpenRequest { files: vec![path], ..Default::default() };
    let bytes = serde_json::to_vec(&encode(&request).unwrap()).unwrap();
    assert_eq!(decode(&bytes).unwrap(), request);
    let owner = primary(d.path());
    assert_eq!(std::fs::metadata(d.path().join("owner.lock")).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(&owner.mailbox).unwrap().permissions().mode() & 0o777, 0o700);
    let link = d.path().join("link");
    std::os::unix::fs::symlink(d.path().join("owner.lock"), &link).unwrap();
    assert!(files::open_private_lock(&link).is_err());
}

#[test]
fn expired_orphan_acks_are_reaped_so_mailbox_cannot_fill_permanently() {
    let d = tempfile::tempdir().unwrap();
    let owner = primary(d.path());
    let stale_time = SystemTime::now() - TIMEOUT * 3;
    for index in 0..(MAX_PENDING * 2) {
        let ack = owner.mailbox.join(format!("request-orphan-{index}.ack"));
        std::fs::write(&ack, b"{\"Ok\":null}").unwrap();
        let f = std::fs::File::options().write(true).open(&ack).unwrap();
        f.set_modified(stale_time).unwrap();
    }
    // A fresh orphan `.ack` (younger than TIMEOUT * 2) is kept in case its client is still reading it.
    let fresh_ack = owner.mailbox.join("request-fresh.ack");
    std::fs::write(&fresh_ack, b"{\"Ok\":null}").unwrap();

    assert!(owner.receive().is_empty());
    assert!(fresh_ack.exists(), "non-expired ack must not be deleted prematurely");
    assert!(!owner.mailbox.join("request-orphan-0.ack").exists());

    std::thread::scope(|scope| {
        let client = scope.spawn(|| Instance::start(d.path(), &OpenRequest::default()));
        let start = Instant::now();
        loop {
            if let Some(msg) = owner.receive().pop() {
                msg.respond(Ok(())).unwrap();
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(client.join().unwrap().unwrap(), Startup::Forwarded));
    });
}

#[test]
fn receive_processes_valid_request_and_reaps_expired_acks_in_single_pass() {
    let d = tempfile::tempdir().unwrap();
    let owner = primary(d.path());
    let stale_ack = owner.mailbox.join("request-stale.ack");
    std::fs::write(&stale_ack, b"{\"Ok\":null}").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&stale_ack)
        .unwrap()
        .set_modified(SystemTime::now() - TIMEOUT * 3)
        .unwrap();
    let fresh_ack = owner.mailbox.join("request-fresh.ack");
    std::fs::write(&fresh_ack, b"{\"Ok\":null}").unwrap();
    let req_path = owner.mailbox.join("request-active.req");
    let expected = OpenRequest { files: vec![d.path().join("note.md")], safe_mode: false, development: false };
    std::fs::write(&req_path, serde_json::to_vec(&encode(&expected).unwrap()).unwrap()).unwrap();

    let incoming = owner.receive();
    assert_eq!(incoming.len(), 1);
    assert_eq!(incoming[0].request, expected);
    assert!(!stale_ack.exists());
    assert!(fresh_ack.exists());
}

#[test]
fn forward_creates_private_request_and_ack_without_client_temp_dirs_or_ack_overwrite() {
    let d = tempfile::tempdir().unwrap();
    let owner = primary(d.path());
    let expected = OpenRequest { files: vec![d.path().join("doc.txt")], safe_mode: false, development: false };
    std::thread::scope(|scope| {
        let client = scope.spawn(|| Instance::start(d.path(), &expected));
        let start = Instant::now();
        let message = loop {
            if let Some(message) = owner.receive().pop() {
                break message;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        };
        let name = message.path.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("request-client-") && name.ends_with(".req"));
        assert!(
            std::fs::read_dir(&owner.mailbox).unwrap().flatten().all(|entry| !entry.path().is_dir()),
            "forwarding must not create temporary subdirectories in the mailbox"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&message.path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        message.respond(Ok(())).unwrap();
        assert!(matches!(client.join().unwrap().unwrap(), Startup::Forwarded));
    });

    // Existing `.ack` is never overwritten by `Incoming::respond` (no-replace guarantee).
    let req = owner.mailbox.join("request-existing.req");
    let ack = req.with_extension("ack");
    std::fs::write(&ack, b"existing").unwrap();
    let res = Incoming { request: OpenRequest::default(), path: req }.respond(Ok(()));
    assert!(res.is_err());
    assert_eq!(std::fs::read(&ack).unwrap(), b"existing");
}
