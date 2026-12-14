//! Integration tests for `app-io` lifecycle invariants: atomic write races, marker files, bounded reads/paging,
//! weird/verbatim paths, recovery journal edges, single-instance mailbox bounds, and `JsonStore`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use app_io::{
    files::{
        self, canonicalize_or_clean, display_path, read_page, read_tail_if_changed, read_with, strip_verbatim,
        write_atomic, write_atomic_checked_with, PrivateMarkerFile, PAGE_BYTES,
    },
    instance::{Instance, InstanceError, OpenRequest, Startup},
    recovery::{Recovery, MAX_ENTRY_BYTES},
    store::{JsonStore, MAX_CONFIG_BYTES},
    ExternalChange, FileStamp, IoError,
};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[test]
fn write_atomic_checked_with_race_conditions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("doc.txt");

    // 1. expected = None when destination already exists before write -> Changed, callback never invoked.
    std::fs::write(&path, b"preexisting").unwrap();
    let invoked = AtomicBool::new(false);
    let res = write_atomic_checked_with(&path, None, |w| {
        invoked.store(true, Ordering::Relaxed);
        w.write_all(b"overwrite")
    });
    assert!(matches!(res, Err(IoError::Changed { .. })));
    assert!(!invoked.load(Ordering::Relaxed), "pre-check must reject before temp file creation");
    assert_eq!(std::fs::read(&path).unwrap(), b"preexisting");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

    // 2. expected = None when destination appears during write -> Changed, concurrent file kept, temp cleaned.
    let race_new = dir.path().join("race_new.txt");
    let res = write_atomic_checked_with(&race_new, None, |w| {
        w.write_all(b"ours")?;
        std::fs::write(&race_new, b"appeared concurrently")
    });
    assert!(matches!(res, Err(IoError::Changed { .. })));
    assert_eq!(std::fs::read(&race_new).unwrap(), b"appeared concurrently");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2, "no temp file left behind");

    // 3. Stale Some(stamp) rejected before temp file creation.
    let stale_stamp = FileStamp::of(&path).unwrap();
    std::fs::write(&path, b"modified externally").unwrap();
    let invoked = AtomicBool::new(false);
    let res = write_atomic_checked_with(&path, Some(stale_stamp), |w| {
        invoked.store(true, Ordering::Relaxed);
        w.write_all(b"stale")
    });
    assert!(matches!(res, Err(IoError::Changed { .. })));
    assert!(!invoked.load(Ordering::Relaxed));
    assert_eq!(std::fs::read(&path).unwrap(), b"modified externally");

    // 4. Destination deleted mid-write -> Changed, destination is not resurrected.
    let current = FileStamp::of(&path).unwrap();
    let res = write_atomic_checked_with(&path, Some(current), |w| {
        w.write_all(b"resurrect?")?;
        std::fs::remove_file(&path)
    });
    assert!(matches!(res, Err(IoError::Changed { .. })));
    assert!(!path.exists(), "deleted destination must not be resurrected");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

    // 5. Directory rejected with IoError::NotRegular before temp file creation.
    let subdir = dir.path().join("subdir");
    std::fs::create_dir(&subdir).unwrap();
    let invoked = AtomicBool::new(false);
    let res = write_atomic_checked_with(&subdir, None, |w| {
        invoked.store(true, Ordering::Relaxed);
        w.write_all(b"nope")
    });
    assert!(matches!(res, Err(IoError::NotRegular { .. })));
    assert!(!invoked.load(Ordering::Relaxed));
}

#[cfg(unix)]
#[test]
fn write_atomic_checked_with_detects_symlink_retargeted_mid_write() {
    let dir = tempfile::tempdir().unwrap();
    let target_a = dir.path().join("a.txt");
    let target_b = dir.path().join("b.txt");
    let link = dir.path().join("link.txt");
    std::fs::write(&target_a, b"alpha").unwrap();
    std::fs::write(&target_b, b"beta").unwrap();
    std::os::unix::fs::symlink(&target_a, &link).unwrap();

    let stamp = FileStamp::of(&link);
    let res = write_atomic_checked_with(&link, stamp, |w| {
        w.write_all(b"updated")?;
        std::fs::remove_file(&link)?;
        std::os::unix::fs::symlink(&target_b, &link)
    });
    assert!(matches!(res, Err(IoError::Changed { .. })));
    assert_eq!(std::fs::read(&target_a).unwrap(), b"alpha");
    assert_eq!(std::fs::read(&target_b).unwrap(), b"beta");
}

#[test]
fn private_marker_file_write_truncate_and_clear() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("inflight.json");

    let mut marker = PrivateMarkerFile::open(&path).unwrap();
    marker.write_bytes(b"{\"state\":\"longer-initial-payload\"}").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"state\":\"longer-initial-payload\"}");

    // Overwriting longer content with shorter content must truncate cleanly.
    marker.write_bytes(b"{}").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"{}");

    // Clearing truncates to 0 bytes and resets seek offset so the next write starts at byte 0.
    marker.clear().unwrap();
    assert!(std::fs::read(&path).unwrap().is_empty());
    marker.write_bytes(b"after-clear").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"after-clear");

    // Reopening an existing marker does not truncate its contents.
    drop(marker);
    let _reopened = PrivateMarkerFile::open(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"after-clear");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(matches!(PrivateMarkerFile::open(&link), Err(IoError::NotRegular { .. })));
    }
}

#[test]
fn read_with_mid_read_growth_truncation_and_paging_edges() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stream.txt");

    // 1. Mid-read growth past limit returns IoError::TooLarge.
    std::fs::write(&path, b"hello").unwrap();
    let growth = read_with(&path, 8, |reader, initial_len| {
        assert_eq!(initial_len, 5);
        std::fs::OpenOptions::new().append(true).open(&path)?.write_all(b"-grew-past-limit")?;
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf)?;
        Ok(buf)
    });
    assert!(matches!(growth, Err(IoError::TooLarge { len: 9, limit: 8, .. })));

    // 2. Callback short-read (does not consume to EOF) returns IoError::Changed.
    std::fs::write(&path, b"0123456789").unwrap();
    let short_read = read_with(&path, 64, |reader, _| {
        let mut buf = [0u8; 4];
        reader.read_exact(&mut buf)?;
        Ok(buf)
    });
    assert!(matches!(short_read, Err(IoError::Changed { .. })));

    // 3. Mid-read truncation on disk returns IoError::Changed.
    let truncated = read_with(&path, 64, |reader, _| {
        std::fs::OpenOptions::new().write(true).truncate(true).open(&path)?.write_all(b"abc")?;
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf)?;
        Ok(buf)
    });
    assert!(matches!(truncated, Err(IoError::Changed { .. })));

    // 4. read_page & read_tail_if_changed on a 0-byte file.
    let empty = dir.path().join("empty.txt");
    std::fs::write(&empty, b"").unwrap();
    let p0 = read_page(&empty, 0, None).unwrap();
    assert_eq!((p0.offset, p0.bytes.len(), p0.stamp.len), (0, 0, 0));
    let p_far = read_page(&empty, 99_999, Some(p0.stamp)).unwrap();
    assert_eq!((p_far.offset, p_far.bytes.len()), (0, 0));
    let tail0 = read_tail_if_changed(&empty, None).unwrap().unwrap();
    assert_eq!((tail0.offset, tail0.bytes.len()), (0, 0));
    assert!(read_tail_if_changed(&empty, Some(tail0.stamp)).unwrap().is_none());

    // 5. Exact PAGE_BYTES multiple (2 * PAGE_BYTES) alignment and tail.
    let exact = dir.path().join("exact_pages.bin");
    let mut two_pages = vec![b'A'; PAGE_BYTES];
    two_pages.extend(vec![b'B'; PAGE_BYTES]);
    std::fs::write(&exact, &two_pages).unwrap();
    let first = read_page(&exact, 0, None).unwrap();
    assert_eq!(first.offset, 0);
    assert!(first.bytes.iter().all(|&b| b == b'A') && first.bytes.len() == PAGE_BYTES);
    let second = read_page(&exact, PAGE_BYTES as u64, Some(first.stamp)).unwrap();
    assert_eq!(second.offset, PAGE_BYTES as u64);
    assert!(second.bytes.iter().all(|&b| b == b'B') && second.bytes.len() == PAGE_BYTES);
    let clamped = read_page(&exact, (2 * PAGE_BYTES) as u64, Some(first.stamp)).unwrap();
    assert_eq!(clamped.offset, PAGE_BYTES as u64);
    assert_eq!(clamped.bytes, second.bytes);
    let tail = read_tail_if_changed(&exact, None).unwrap().unwrap();
    assert_eq!(tail.offset, PAGE_BYTES as u64);
    assert_eq!(tail.bytes, second.bytes);

    // 6. Modification detected by read_page (Changed) and read_tail_if_changed (Some).
    std::fs::write(&exact, b"replaced-short").unwrap();
    assert!(matches!(read_page(&exact, 0, Some(first.stamp)), Err(IoError::Changed { .. })));
    let updated = read_tail_if_changed(&exact, Some(tail.stamp)).unwrap().unwrap();
    assert_eq!((updated.offset, updated.bytes.as_slice()), (0, b"replaced-short".as_slice()));
}

#[test]
fn weird_filenames_reserved_names_and_verbatim_paths() {
    let dir = tempfile::tempdir().unwrap();

    // Spaces and Unicode filenames round-trip cleanly.
    for name in ["my  spaced file.txt", "日本語 файл 🚀 café.md"] {
        let p = dir.path().join(name);
        let stamp = write_atomic(&p, b"hello").unwrap();
        let (bytes, read_stamp) = files::read(&p).unwrap();
        assert_eq!(bytes, b"hello");
        assert_eq!(read_stamp, stamp);
        assert_eq!(FileStamp::check(&p, stamp), ExternalChange::Unchanged);
    }

    // Windows reserved device names: never hang, panic, or leak temp files on either platform.
    for reserved in ["CON", "NUL", "AUX", "PRN", "COM1"] {
        let p = dir.path().join(reserved);
        #[cfg(windows)]
        {
            // Bare device names and directory-qualified device paths must never hang or succeed as regular files.
            assert!(files::read(Path::new(reserved)).is_err(), "bare {reserved} read must fail cleanly");
            assert!(files::read(&p).is_err(), "{reserved} read must fail cleanly on Windows");
            // `rename` via NT paths may either fail cleanly or create a literal NTFS entry; either way, no hang/panic/leak.
            let write_res = write_atomic_checked_with(&p, None, |w| w.write_all(b"x"));
            let leaked_tmp = std::fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(".drin-tmp-"));
            assert!(!leaked_tmp, "temp file leaked for {reserved}");
            if write_res.is_ok() {
                if let Ok(canon_dir) = std::fs::canonicalize(dir.path()) {
                    let _ = std::fs::remove_file(canon_dir.join(reserved));
                }
            }
        }
        #[cfg(not(windows))]
        {
            write_atomic(&p, b"unix-regular").unwrap();
            assert_eq!(files::read(&p).unwrap().0, b"unix-regular");
        }
    }

    // Verbatim prefix stripping & display_path / canonicalize_or_clean.
    #[cfg(windows)]
    {
        assert_eq!(strip_verbatim(PathBuf::from(r"\\?\C:\foo\bar.txt")), PathBuf::from(r"C:\foo\bar.txt"));
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\UNC\server\share\file.txt")),
            PathBuf::from(r"\\server\share\file.txt")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\unc\server\share\file.txt")),
            PathBuf::from(r"\\server\share\file.txt")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\Volume{0123}\file.txt")),
            PathBuf::from(r"\\?\Volume{0123}\file.txt")
        );
        assert_eq!(display_path(Path::new(r"\\?\C:\foo\bar.txt")), r"C:\foo\bar.txt");
        assert_eq!(display_path(Path::new(r"\\?\UNC\srv\share")), r"\\srv\share");
        let missing = Path::new(r"\\?\C:\drin_definitely_missing_xyz\a.txt");
        assert_eq!(canonicalize_or_clean(missing), PathBuf::from(r"C:\drin_definitely_missing_xyz\a.txt"));
        let existing = dir.path().join("my  spaced file.txt");
        let canon = canonicalize_or_clean(&existing);
        assert!(!canon.to_string_lossy().starts_with(r"\\?\"));
    }
    #[cfg(not(windows))]
    {
        let sample = dir.path().join("my  spaced file.txt");
        assert_eq!(strip_verbatim(sample.clone()), sample);
        assert_eq!(display_path(&sample), sample.display().to_string());
        assert_eq!(canonicalize_or_clean(&sample), std::fs::canonicalize(&sample).unwrap());
    }

    // Unix non-UTF-8 path formatting and (on Linux) filesystem round-trip.
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let non_utf8 =
            dir.path().join(std::ffi::OsString::from_vec(vec![b'b', b'a', b'd', 0xFF, b'.', b't', b'x', b't']));
        assert!(!display_path(&non_utf8).is_empty());
        assert_eq!(strip_verbatim(non_utf8.clone()), non_utf8);
        #[cfg(target_os = "linux")]
        {
            write_atomic(&non_utf8, b"raw-bytes").unwrap();
            assert_eq!(files::read(&non_utf8).unwrap().0, b"raw-bytes");
        }
    }
}

#[test]
fn recovery_streaming_limit_legacy_claim_parse_edges_deferral_and_deleted_dir() {
    let dir = tempfile::tempdir().unwrap();
    let rec_dir = dir.path().join("rec");
    let rec = Recovery::at(rec_dir.clone());

    // 1. Streaming save_with exceeding MAX_ENTRY_BYTES fails cleanly and keeps previous entry.
    rec.save("keep", None, b"previous").unwrap();
    let chunk = vec![b'x'; 64 * 1024];
    let over = rec.save_with("keep", None, |w| {
        for _ in 0..(MAX_ENTRY_BYTES / chunk.len()) {
            w.write_all(&chunk)?;
        }
        w.write_all(b"!") // MAX_ENTRY_BYTES + 1
    });
    assert!(over.is_err());
    assert_eq!(rec.list().iter().find(|e| e.id == "keep").unwrap().bytes, b"previous");

    // 2. Parse edge cases: corrupt RNR1 checksum, truncated RNR2, huge origin > 4080 bytes cleared vs exact 4080 kept.
    let mut bad_rnr1 = b"RNR1\n/orig\n".to_vec();
    bad_rnr1.extend_from_slice(&0u64.to_le_bytes()); // wrong FNV-1a checksum
    bad_rnr1.extend_from_slice(b"body");
    std::fs::write(rec_dir.join("bad_rnr1.rnr"), bad_rnr1).unwrap();
    std::fs::write(rec_dir.join("trunc_rnr2.rnr"), b"RNR2\n/orig\n1234").unwrap();

    let origin_4080 = PathBuf::from("a".repeat(4080));
    let origin_4081 = PathBuf::from("a".repeat(4081));
    rec.save("orig_ok", Some(&origin_4080), b"ok").unwrap();
    rec.save("orig_huge", Some(&origin_4081), b"cleared").unwrap();

    #[cfg(unix)]
    {
        let outside = dir.path().join("outside.rnr");
        std::fs::copy(rec_dir.join("keep.rnr"), &outside).unwrap();
        std::os::unix::fs::symlink(&outside, rec_dir.join("sym.rnr")).unwrap();
    }

    let entries = rec.list();
    let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["keep", "orig_huge", "orig_ok"]);
    assert_eq!(entries.iter().find(|e| e.id == "orig_ok").unwrap().original.as_deref(), Some(origin_4080.as_path()));
    assert_eq!(entries.iter().find(|e| e.id == "orig_huge").unwrap().original, None);
    assert!(rec_dir.join("bad_rnr1.rnr").exists() && rec_dir.join("trunc_rnr2.rnr").exists());

    // 3. list_limited byte-budget deferral skips a >128 MiB entry while still loading smaller ones.
    let budget_dir = dir.path().join("budget");
    let budget_rec = Recovery::at(budget_dir.clone());
    budget_rec.save("small", None, b"tiny").unwrap();
    let huge = std::fs::File::create(budget_dir.join("huge.rnr")).unwrap();
    huge.set_len(128 * 1024 * 1024 + 1).unwrap();
    drop(huge);
    let (loaded, deferred) = budget_rec.list_limited();
    assert!(deferred, "oversized entry must set deferred flag");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, "small");
    assert_eq!(loaded[0].bytes, b"tiny");

    // 4. Recovery::isolated claims legacy entries exclusively.
    let iso_root = dir.path().join("iso");
    Recovery::at(iso_root.clone()).save("legacy-doc", Some(Path::new("/notes.md")), b"legacy-body").unwrap();
    let first = Recovery::isolated(iso_root.clone()).unwrap();
    let second = Recovery::isolated(iso_root.clone()).unwrap();
    let claimed = first.list();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].id, "legacy/legacy-doc");
    assert_eq!(claimed[0].bytes, b"legacy-body");
    assert!(second.list().is_empty(), "only one isolated instance may claim legacy entries at a time");
    first.discard("legacy/legacy-doc");
    assert!(first.list().is_empty());
    drop(second);
    drop(first);

    // 5. Recovery directory deleted mid-run resets dir_ensured so a subsequent save recreates it.
    let vanished_dir = dir.path().join("vanished");
    let vanished = Recovery::at(vanished_dir.clone());
    vanished.save("a", None, b"v1").unwrap();
    std::fs::remove_dir_all(&vanished_dir).unwrap();
    let err = vanished.save("b", None, b"v2").unwrap_err();
    assert!(matches!(err, IoError::Io { ref source, .. } if source.kind() == std::io::ErrorKind::NotFound));
    vanished.save("b", None, b"v2").unwrap();
    assert_eq!(vanished.list().len(), 1);
    assert_eq!(vanished.list()[0].bytes, b"v2");
}

fn primary_with_mailbox(root: &Path) -> (Instance, PathBuf) {
    let instance = match Instance::start(root, &OpenRequest::default()).unwrap() {
        Startup::Primary(inst) => inst,
        Startup::Forwarded => panic!("expected Primary"),
    };
    let ep = std::fs::read_to_string(root.join("endpoint")).unwrap();
    let mailbox = root.join(ep);
    (instance, mailbox)
}

#[test]
fn instance_batch_cap_path_budget_and_corrupt_or_oversized_ack() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("inst");
    let (owner, mailbox) = primary_with_mailbox(&root);

    // 1. 16-request batch cap per receive().
    let valid_req = br#"{"version":1,"files":[],"safe_mode":false,"development":false}"#;
    for i in 0..20 {
        std::fs::write(mailbox.join(format!("request-batch-{i:02}.req")), valid_req).unwrap();
    }
    let batch1 = owner.receive();
    assert_eq!(batch1.len(), 16, "receive must cap each batch at 16 requests");
    for msg in batch1 {
        msg.respond(Ok(())).unwrap();
    }
    let batch2 = owner.receive();
    assert_eq!(batch2.len(), 4);
    for msg in batch2 {
        msg.respond(Ok(())).unwrap();
    }
    assert!(owner.receive().is_empty());

    // 2. >128 KiB total path bytes rejected both by client encode and server decode.
    let long_segment = "p".repeat(2200);
    let huge_files: Vec<PathBuf> = (0..65).map(|i| dir.path().join(format!("{long_segment}_{i}"))).collect();
    let huge_req = OpenRequest { files: huge_files, ..Default::default() };
    assert!(matches!(Instance::start(&root, &huge_req), Err(InstanceError::Protocol(_))));

    let big_entry = format!("[{}]", vec!["65"; 2100].join(","));
    let raw_huge = format!(
        r#"{{"version":1,"files":[{}],"safe_mode":false,"development":false}}"#,
        vec![big_entry.as_str(); 65].join(",")
    );
    let raw_huge_req = mailbox.join("request-over128k.req");
    std::fs::write(&raw_huge_req, raw_huge).unwrap();
    assert!(owner.receive().is_empty());
    let ack_bytes = std::fs::read(raw_huge_req.with_extension("ack")).unwrap();
    let ack_res: Result<(), String> = serde_json::from_slice(&ack_bytes).unwrap();
    assert!(ack_res.is_err());

    // 3. Oversized (>4096 bytes) .ack is ignored by client; corrupt .ack yields InstanceError::Protocol.
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            let res = Instance::start(&root, &OpenRequest::default());
            done.store(true, Ordering::Release);
            res
        });

        let start = Instant::now();
        let req_path = loop {
            let found = std::fs::read_dir(&mailbox).unwrap().flatten().map(|e| e.path()).find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("request-client-") && n.ends_with(".req"))
            });
            if let Some(p) = found {
                break p;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "client never posted request");
            std::thread::sleep(Duration::from_millis(5));
        };
        let ack_path = req_path.with_extension("ack");
        // Write oversized ack (> 4096 bytes): client's read_limited(&reply, 4096) must not accept it.
        std::fs::write(&ack_path, vec![b' '; 5000]).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert!(!done.load(Ordering::Acquire), "client must ignore oversized >4 KiB .ack");

        // Replace with corrupt JSON ack (< 4096 bytes): client must fail with Protocol error.
        std::fs::write(&ack_path, b"not-valid-json").unwrap();
        let res = client.join().unwrap();
        assert!(matches!(res, Err(InstanceError::Protocol(_))), "expected Protocol error on corrupt .ack");
    });
}

#[cfg(windows)]
#[test]
fn instance_windows_utf16_wire_encoding_edge_cases() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("inst_win");
    let (owner, mailbox) = primary_with_mailbox(&root);

    // 1. Unpaired UTF-16 surrogate in an absolute Windows path survives Instance round-trip verbatim.
    let mut wide: Vec<u16> = vec![b'C' as u16, b':' as u16, b'\\' as u16];
    wide.push(0xD800); // unpaired high surrogate
    wide.push(b'x' as u16);
    let surrogate_path = PathBuf::from(OsString::from_wide(&wide));
    let expected = OpenRequest { files: vec![surrogate_path], safe_mode: true, development: false };

    std::thread::scope(|scope| {
        let client = scope.spawn(|| Instance::start(&root, &expected));
        let start = Instant::now();
        let incoming = loop {
            if let Some(msg) = owner.receive().pop() {
                break msg;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(incoming.request, expected);
        incoming.respond(Ok(())).unwrap();
        assert!(matches!(client.join().unwrap().unwrap(), Startup::Forwarded));
    });

    // 2. Odd byte count in raw Windows UTF-16 wire path is rejected.
    let odd_req = mailbox.join("request-odd.req");
    std::fs::write(&odd_req, br#"{"version":1,"files":[[67,0,58]],"safe_mode":false,"development":false}"#).unwrap();
    assert!(owner.receive().is_empty());
    let odd_ack: Result<(), String> =
        serde_json::from_slice(&std::fs::read(odd_req.with_extension("ack")).unwrap()).unwrap();
    assert!(odd_ack.unwrap_err().contains("invalid Windows path encoding"));

    // 3. Embedded NUL UTF-16 code unit in wire path is rejected.
    let nul_req = mailbox.join("request-nul.req");
    std::fs::write(
        &nul_req,
        br#"{"version":1,"files":[[67,0,58,0,92,0,0,0,97,0]],"safe_mode":false,"development":false}"#,
    )
    .unwrap();
    assert!(owner.receive().is_empty());
    let nul_ack: Result<(), String> =
        serde_json::from_slice(&std::fs::read(nul_req.with_extension("ack")).unwrap()).unwrap();
    assert!(nul_ack.unwrap_err().contains("NUL"));
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DemoConfig {
    name: String,
    count: u32,
}

#[test]
fn json_store_compact_checked_and_size_limits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cfg/state.json");
    let store = JsonStore::at(path.clone());

    // Missing file behavior.
    assert!(store.load_value().is_none());
    assert_eq!(store.load_deserialized_checked::<DemoConfig>(), Ok(None));

    // save_compact writes minified JSON without pretty newlines and round-trips via both loaders.
    let cfg = DemoConfig { name: "drin".into(), count: 42 };
    store.save_compact(&cfg).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains('\n'), "save_compact must emit compact JSON");
    assert_eq!(store.load_value().unwrap()["count"], 42);
    assert_eq!(store.load_deserialized_checked::<DemoConfig>(), Ok(Some(cfg.clone())));

    // Corrupt JSON & wrong type return Err(()) from load_deserialized_checked.
    std::fs::write(&path, b"{broken").unwrap();
    assert!(store.load_value().is_none());
    assert_eq!(store.load_deserialized_checked::<DemoConfig>(), Err(()));
    std::fs::write(&path, br#"{"name":"drin","count":"not-a-number"}"#).unwrap();
    assert!(store.load_value().is_some());
    assert_eq!(store.load_deserialized_checked::<DemoConfig>(), Err(()));

    // Oversized file on disk (> MAX_CONFIG_BYTES) is refused by both load_value and load_deserialized_checked.
    let big_file = std::fs::File::create(&path).unwrap();
    big_file.set_len(MAX_CONFIG_BYTES + 1).unwrap();
    drop(big_file);
    assert!(store.load_value().is_none());
    assert_eq!(store.load_deserialized_checked::<DemoConfig>(), Err(()));

    // save and save_compact exceeding MAX_CONFIG_BYTES fail with IoError::TooLarge without clobbering existing file.
    store.save(&cfg).unwrap();
    let oversized = "x".repeat(MAX_CONFIG_BYTES as usize);
    assert!(matches!(
        store.save(&oversized),
        Err(IoError::TooLarge { limit, .. }) if limit == MAX_CONFIG_BYTES
    ));
    assert!(matches!(
        store.save_compact(&oversized),
        Err(IoError::TooLarge { limit, .. }) if limit == MAX_CONFIG_BYTES
    ));
    assert_eq!(store.load_deserialized_checked::<DemoConfig>(), Ok(Some(cfg)));
}
