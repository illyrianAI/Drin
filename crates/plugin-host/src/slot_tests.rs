use super::*;
use crate::{
    abi::{self, Kind},
    Grants, MemoryServices,
};
use std::sync::atomic::AtomicU32;

/// A loader that fails, panics or produces a tiny ABI v1 extension, counting loads.
struct TestLoader {
    mode: u8,
    loads: Arc<AtomicU32>,
}

const ECHO_V1: &str = r#"(module
  (memory (export "memory") 2)
  (func (export "rp_abi") (result i32) (i32.const 1))
  (func (export "rp_alloc") (param $n i32) (result i32) (i32.const 65536))
  (func (export "rp_call") (param $ptr i32) (param $len i32) (result i64)
    (local $mlen i32) (local $pptr i32) (local $plen i32) (local $out i32)
    (local.set $mlen (i32.load (i32.add (local.get $ptr) (i32.const 4))))
    (local.set $pptr (i32.add (local.get $ptr) (i32.add (i32.const 8) (local.get $mlen))))
    (local.set $plen (i32.sub (local.get $len) (i32.add (i32.const 8) (local.get $mlen))))
    (local.set $out (i32.add (local.get $ptr) (local.get $len)))
    (i32.store (local.get $out) (i32.const 0))
    (i32.store (i32.add (local.get $out) (i32.const 4)) (i32.const 0))
    (memory.copy (i32.add (local.get $out) (i32.const 8)) (local.get $pptr) (local.get $plen))
    (i64.or (i64.shl (i64.extend_i32_u (local.get $out)) (i64.const 32)) (i64.extend_i32_u (i32.add (i32.const 8) (local.get $plen))))))"#;

impl Loader for TestLoader {
    fn load(&self) -> Result<Plugin, PluginError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        match self.mode {
            0 => Plugin::load(
                &wat::parse_str(ECHO_V1).unwrap(),
                crate::Limits::default(),
                Grants::read_write(),
                Box::new(MemoryServices::default()),
                "t.ext",
                "T",
            ),
            1 => Err(PluginError::Load("hash mismatch".into())),
            _ => panic!("loader bug"),
        }
    }
}

fn slot(mode: u8) -> (Arc<ExtensionSlot>, Arc<AtomicU32>) {
    let loads = Arc::new(AtomicU32::new(0));
    (ExtensionSlot::new("t.ext", Box::new(TestLoader { mode, loads: loads.clone() })), loads)
}

fn echo(p: &mut Plugin) -> Result<String, PluginError> {
    Ok(p.request(Kind::Format, &abi::format_meta("t"), "abc")?.payload)
}

#[test]
fn loads_lazily_once_and_unloads_when_idle() {
    let (s, loads) = slot(0);
    assert_eq!(loads.load(Ordering::SeqCst), 0);
    assert!(!s.is_loaded() && !s.has_failure());
    assert_eq!(s.call(echo).unwrap(), "abc");
    assert!(s.is_loaded() && !s.has_failure());
    assert_eq!(s.call(echo).unwrap(), "abc");
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    let status = s.status();
    assert!(status.loaded && status.calls == 2 && status.loads == 1 && status.last.is_some());
    assert!(!s.unload_if_idle(Duration::from_secs(3600)), "recently used");
    assert!(s.is_loaded());
    assert!(s.unload_if_idle(Duration::ZERO));
    assert!(!s.status().loaded && !s.is_loaded());
    assert_eq!(s.call(echo).unwrap(), "abc");
    assert!(s.is_loaded());
    assert_eq!(loads.load(Ordering::SeqCst), 2, "reloaded on demand");
    assert_eq!(s.id(), "t.ext");
}

#[test]
fn failures_disable_until_reset_and_panics_are_contained() {
    for mode in [1, 2] {
        let (s, loads) = slot(mode);
        assert!(s.call(echo).is_err());
        assert!(s.has_failure() && !s.is_loaded());
        assert!(s.status().failure.is_some(), "mode {mode}");
        assert_eq!(s.call(echo), Err(PluginError::Disabled));
        assert_eq!(loads.load(Ordering::SeqCst), 1, "no retry storm");
        s.reset();
        assert!(!s.has_failure() && !s.is_loaded());
        assert!(s.status().failure.is_none());
        assert!(s.call(echo).is_err());
        assert!(s.has_failure());
        assert_eq!(loads.load(Ordering::SeqCst), 2);
    }
    let (s, _) = slot(0);
    let panicked = s.call::<()>(|_| panic!("handler bug"));
    assert!(matches!(panicked, Err(PluginError::Load(m)) if m.contains("handler bug")));
    assert!(s.has_failure() && !s.is_loaded());
    assert_eq!(s.call(echo), Err(PluginError::Disabled));
}

#[test]
fn refused_cancelled_and_timeout_calls_keep_extension_enabled() {
    let (s, loads) = slot(0);
    assert!(matches!(s.call::<()>(|_| Err(PluginError::InputTooLarge(9))), Err(PluginError::InputTooLarge(9))));
    assert!(s.status().failure.is_none());
    assert_eq!(s.call(echo).unwrap(), "abc");

    assert_eq!(s.call::<()>(|_| Err(PluginError::Cancelled)), Err(PluginError::Cancelled));
    assert!(!s.has_failure() && !s.is_loaded(), "cancelled unloads cleanly without failing");
    assert!(s.status().failure.is_none());
    assert_eq!(s.call(echo).unwrap(), "abc");
    assert_eq!(loads.load(Ordering::SeqCst), 2, "reloads cleanly after cancel");

    assert_eq!(s.call::<()>(|_| Err(PluginError::TimedOut)), Err(PluginError::TimedOut));
    assert!(!s.has_failure() && !s.is_loaded(), "timeout unloads cleanly without permanently failing");
    assert!(s.status().failure.is_none());
    assert_eq!(s.call(echo).unwrap(), "abc");
    assert_eq!(loads.load(Ordering::SeqCst), 3, "reloads cleanly after timeout without reset");
}

#[test]
fn revocation_is_immediate_and_permanent() {
    let (s, _) = slot(0);
    s.call(echo).unwrap();
    s.revoke();
    assert!(s.is_revoked() && s.status().revoked && !s.status().loaded);
    assert_eq!(s.call(echo), Err(PluginError::Disabled));
    s.reset();
    assert_eq!(s.call(echo), Err(PluginError::Disabled), "reset never undoes a revocation");
}

#[test]
fn revoked_during_activation_never_dispatches_the_waiting_request() {
    struct WaitingLoader(Arc<std::sync::Barrier>);
    impl Loader for WaitingLoader {
        fn load(&self) -> Result<Plugin, PluginError> {
            self.0.wait();
            self.0.wait();
            TestLoader { mode: 0, loads: Arc::default() }.load()
        }
    }
    let gate = Arc::new(std::sync::Barrier::new(2));
    let slot = ExtensionSlot::new("t.ext", Box::new(WaitingLoader(gate.clone())));
    let worker = slot.clone();
    let call = std::thread::spawn(move || worker.call(echo));
    gate.wait();
    slot.revoke();
    gate.wait();
    assert_eq!(call.join().unwrap(), Err(PluginError::Disabled));
    assert_eq!(slot.status().calls, 0);
    assert!(!slot.is_loaded() && !slot.has_failure());
}

#[test]
fn revoke_mid_call_unloads_slot_when_call_returns() {
    let (s, _) = slot(0);
    let out = s.call(|p| {
        s.revoke();
        echo(p)
    });
    assert_eq!(out.unwrap(), "abc");
    let status = s.status();
    assert!(s.is_revoked() && status.revoked && !status.loaded);
    assert_eq!(s.call(echo), Err(PluginError::Disabled));
}

#[test]
fn the_ui_thread_can_never_run_extension_code() {
    std::thread::spawn(|| {
        let (s, loads) = slot(0);
        assert!(!calls_forbidden_here());
        forbid_calls_on_this_thread();
        assert!(calls_forbidden_here());
        assert_eq!(s.call(echo), Err(PluginError::RefusedOnUiThread));
        assert_eq!(loads.load(Ordering::SeqCst), 0, "not even loaded");
        assert!(s.status().failure.is_none(), "the refusal does not disable the extension");
    })
    .join()
    .unwrap();
    assert!(!calls_forbidden_here(), "the flag is per thread");
}

#[derive(Default)]
struct Count(AtomicU32, AtomicU32);
impl CallObserver for Count {
    fn begin(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn end(&self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn observers_see_every_tracked_call_end_even_after_panics_and_failures() {
    let count = Arc::new(Count::default());
    let loads = Arc::new(AtomicU32::new(0));
    let slot = ExtensionSlot::observed("t", Box::new(TestLoader { mode: 0, loads }), count.clone());
    let seen = || (count.0.load(Ordering::SeqCst), count.1.load(Ordering::SeqCst));
    slot.call(echo).unwrap();
    assert_eq!(seen(), (1, 1));
    slot.call_untracked(echo).unwrap();
    assert_eq!(seen(), (1, 1), "untracked calls are not reported");
    assert!(slot.call::<()>(|_| panic!("boom")).is_err());
    assert_eq!(seen(), (2, 2), "a panic still ends the call");
    assert_eq!(slot.call(echo), Err(PluginError::Disabled));
    assert_eq!(seen(), (2, 2), "a failed slot never runs code, so it reports nothing");
    let failing = ExtensionSlot::observed("f", Box::new(TestLoader { mode: 1, loads: Arc::default() }), count.clone());
    assert!(failing.call(echo).is_err());
    assert_eq!(seen(), (3, 3), "activation (the load) is tracked too");
    std::thread::spawn(move || {
        forbid_calls_on_this_thread();
        let s = ExtensionSlot::observed("u", Box::new(TestLoader { mode: 0, loads: Arc::default() }), count.clone());
        assert_eq!(s.call(echo), Err(PluginError::RefusedOnUiThread));
        assert_eq!((count.0.load(Ordering::SeqCst), count.1.load(Ordering::SeqCst)), (3, 3));
    })
    .join()
    .unwrap();
}
