use app_io::files::write_no_replace_with;
#[cfg(unix)]
use app_io::files::write_private_no_replace_with;

#[test]
fn no_replace_preserves_existing_destination_and_cleans_temp_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("claimed");
    std::fs::write(&path, b"owner").unwrap();
    assert!(write_no_replace_with(&path, |w| w.write_all(b"intruder")).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"owner");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn no_replace_refuses_dangling_symlink_without_creating_target() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("claimed");
    let target = dir.path().join("target");
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(write_no_replace_with(&path, |w| w.write_all(b"intruder")).is_err());
    assert!(!target.exists());
    assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
}

#[cfg(unix)]
#[test]
fn private_no_replace_claims_owner_only_file_and_preserves_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secret");
    write_private_no_replace_with(&path, |w| w.write_all(b"seed")).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"seed");
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(write_private_no_replace_with(&path, |w| w.write_all(b"other")).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"seed");
}
