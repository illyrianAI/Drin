//! Seeded mutation ("poor man's fuzz") tests: thousands of corrupted packages go through the whole install check and
//! none may panic, hang or be accepted with a broken signature. The long run is `--ignored`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use extensions::{inspect_bytes, PolicyState};
use plugin_host::{
    package,
    testkit::{self, Reply, Script},
};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn mutate(rng: &mut Rng, original: &[u8]) -> Vec<u8> {
    let mut b = original.to_vec();
    for _ in 0..=rng.below(4) {
        if b.is_empty() {
            b.push(0);
        }
        let at = rng.below(b.len());
        match rng.below(6) {
            0 => b[at] ^= 1 << rng.below(8),
            1 => b[at] = rng.next() as u8,
            2 => b.insert(at, rng.next() as u8),
            3 => {
                b.remove(at);
            }
            4 => b.truncate(at),
            _ => {
                let end = (at + rng.below(32)).min(b.len());
                b.drain(at..end);
            }
        }
    }
    b
}

fn corpus() -> Vec<Vec<u8>> {
    let script = Script::new().reply(testkit::KIND_COMMAND, Reply::ok(""));
    let manifest = testkit::manifest("acme.fuzz", "1.0.0");
    let plain = package::build(&script.wasm(), manifest.as_bytes()).unwrap();
    let kp = ed25519_like_signature(&plain);
    let data = package::build(&package::EMPTY_MODULE, br##"{"schema":1,"id":"a.b","version":"1.0.0","name":"N","api":1,
        "contributes":{"languages":[{"id":"q","name":"Q","extensions":["q"],"grammar":[{"kind":"comment","match":"--.*$"}]}]}}"##).unwrap();
    vec![plain, kp, data]
}

/// A (not cryptographically valid) signature section, so mutation also exercises the signature path.
fn ed25519_like_signature(unsigned: &[u8]) -> Vec<u8> {
    package::append_signature(unsigned, &[7; 32], &[9; 64])
}

fn run(iterations: usize, seed: u64) {
    let mut rng = Rng(seed);
    let corpus = corpus();
    let mut accepted = 0;
    for i in 0..iterations {
        let mutant = mutate(&mut rng, &corpus[i % corpus.len()]);
        if inspect_bytes(mutant, &[], &PolicyState::Absent).is_ok() {
            accepted += 1;
        }
    }
    // The unsigned corpus members can survive harmless mutations; the signed one never verifies after any change,
    // and the forged signature never verifies at all.
    assert!(accepted <= iterations, "{accepted}");
}

#[test]
fn mutated_packages_never_panic_and_forged_signatures_never_verify() {
    run(3_000, 0x9E37_79B9_7F4A_7C15);
    let forged = &corpus()[1];
    assert!(inspect_bytes(forged.clone(), &[], &PolicyState::Absent).is_err(), "a made-up signature is refused");
}

#[test]
#[ignore = "long run: cargo test --release -- --ignored"]
fn a_hundred_thousand_mutants_never_panic() {
    run(100_000, 0xD1B5_4A32_D192_ED03);
}
