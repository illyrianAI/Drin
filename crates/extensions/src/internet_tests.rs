use super::*;
use crate::{install, policy, StartOptions};
use plugin_host::{package, testkit};

fn extension(version: &str) -> install::PackageInfo {
    let manifest =
        testkit::manifest("acme.remote", version).replacen("\"permissions\":[", "\"permissions\":[\"internet\",", 1);
    let bytes = package::build(&testkit::Script::new().wasm(), manifest.as_bytes()).unwrap();
    install::inspect_bytes(bytes, &[], &policy::PolicyState::Absent).unwrap()
}

fn start(root: &std::path::Path, policy: Option<policy::PolicyState>, safe_mode: bool) -> Runtime {
    Runtime::start(StartOptions { root: Some(root.to_owned()), policy, safe_mode, ..StartOptions::default() })
}

#[test]
fn destination_is_exact_and_canonical() {
    let https = Destination::new(Transport::Https, "GIT.Example.", 443).unwrap();
    assert_eq!(https.to_string(), "https://git.example:443");
    assert_eq!(https, Destination::new(Transport::Https, "git.example", 443).unwrap());
    assert_ne!(https, Destination::new(Transport::Ssh, "git.example", 443).unwrap());
    assert_ne!(https, Destination::new(Transport::Https, "git.example", 8443).unwrap());
    assert_eq!(Destination::new(Transport::Ssh, "2001:0db8::1", 22).unwrap().to_string(), "ssh://[2001:db8::1]:22");
    for bad in [
        "",
        ".git",
        "git..example",
        "git.example:443",
        "user@git.example",
        "git/example",
        "git%2Eexample",
        "127.1",
        "0x7f000001",
        "git\nexample",
        "-git",
    ] {
        assert!(Destination::new(Transport::Https, bad, 443).is_err(), "{bad:?}");
    }
    assert!(Destination::new(Transport::Https, "git.example", 0).is_err());
}

#[test]
fn deny_allows_install_and_approval_needs_active_pin_and_consent() {
    let root = tempfile::tempdir().unwrap();
    let rt = start(root.path(), None, false);
    let info = extension("1.0.0");
    let id = &info.manifest.id;
    let pin = &info.sha256;
    let destination = Destination::new(Transport::Https, "git.example", 443).unwrap();
    let access = |pin| rt.internet_access(id, pin, &destination);
    rt.install(&info, false).unwrap();
    assert!(rt.views()[0].enabled);
    assert_eq!(access(pin), Access::Denied);
    assert!(rt.approve_internet(id, pin, destination.clone()).is_err());
    rt.allow_internet(id, pin).unwrap();
    assert_eq!(access(pin), Access::Ask);
    assert_eq!(access("wrong"), Access::Denied);
    assert!(rt.approve_internet(id, "wrong", destination.clone()).is_err());
    rt.approve_internet(id, pin, destination.clone()).unwrap();
    assert_eq!(access(pin), Access::Allowed);
    let restarted = start(root.path(), None, false);
    assert_eq!(restarted.internet_access(id, pin, &destination), Access::Allowed);
    rt.set_enabled(id, false).unwrap();
    assert_eq!(access(pin), Access::Denied);
    rt.set_enabled(id, true).unwrap();
    assert_eq!(access(pin), Access::Allowed);
    rt.revoke_internet(id, Some(&destination)).unwrap();
    assert_eq!(access(pin), Access::Ask);
    rt.revoke_internet(id, None).unwrap();
    assert_eq!(access(pin), Access::Denied);
}

#[test]
fn policy_update_rollback_and_safe_mode_do_not_reuse_access() {
    let root = tempfile::tempdir().unwrap();
    let rt = start(root.path(), None, false);
    let one = extension("1.0.0");
    let two = extension("2.0.0");
    let id = &one.manifest.id;
    let destination = Destination::new(Transport::Ssh, "git.example", 22).unwrap();
    rt.install_with_internet(&one, false, true).unwrap();
    rt.approve_internet(id, &one.sha256, destination.clone()).unwrap();
    let admin = policy::parse(br#"{"extension_internet":"deny"}"#);
    for limited in [start(root.path(), Some(admin), false), start(root.path(), None, true)] {
        assert_eq!(limited.internet_access(id, &one.sha256, &destination), Access::Denied);
        assert!(!limited.internet_consent_available());
        assert!(limited.allow_internet(id, &one.sha256).is_err());
    }
    rt.install_with_internet(&two, false, true).unwrap();
    assert_eq!(rt.internet_access(id, &one.sha256, &destination), Access::Denied);
    assert_eq!(rt.internet_access(id, &two.sha256, &destination), Access::Ask);
    rt.rollback(id).unwrap();
    assert_eq!(rt.internet_access(id, &one.sha256, &destination), Access::Denied);
}

#[test]
fn validation_drops_unavailable_or_forged_destinations() {
    let mut grant: InternetGrant = serde_json::from_str(
        r#"{
            "allowed":true, "destinations":[
                {"transport":"https","host":"user@elsewhere","port":443},
                {"transport":"https","host":"GIT.EXAMPLE","port":443},
                {"transport":"https","host":"git.example","port":0},
                {"transport":"https","host":"git.example","port":443},
                {"transport":"https","host":"git.example","port":443}
            ]
        }"#,
    )
    .unwrap();
    grant.validate(true);
    assert_eq!(grant.destinations(), &[Destination::new(Transport::Https, "git.example", 443).unwrap()]);
    grant.validate(false);
    assert_eq!(grant, InternetGrant::default());
}
