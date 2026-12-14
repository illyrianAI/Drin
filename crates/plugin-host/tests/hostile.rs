//! Mutated provider/command/diagnostic/preview answers through every decoder: none may panic, and accepted values
//! must respect the documented bounds.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code

use plugin_host::abi::{self, Response};
use serde_json::Map;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

const SEEDS: &[&str] = &[
    r#"{"action":"replace"}"#,
    r#"{"diagnostics":[{"line":2,"col":3,"severity":"warning","message":"w"}]}"#,
    r#"{"preview":"table","headers":["a"],"rows":[["1","2"]],"truncated":false}"#,
    r#"{"preview":"tree","tree":{"a":[1,{"b":null}]}}"#,
    r#"{"items":[{"label":"x","detail":"d"},{"line":3,"level":2,"title":"T"}]}"#,
    r#"{"misspelled":[{"word":"teh","suggestions":["the"]}]}"#,
    r#"{"text":"3 words","message":"m","line":1,"col":2}"#,
];

fn mutate(rng: &mut Rng, s: &str) -> String {
    let mut b = s.as_bytes().to_vec();
    for _ in 0..=(rng.next() % 3) {
        if b.is_empty() {
            break;
        }
        let at = (rng.next() as usize) % b.len().max(1);
        match rng.next() % 4 {
            0 => b[at] = b"{}[]\":,0-9eE.tfn"[(rng.next() as usize) % 16],
            1 => b.insert(at, b"\"0{[]}-"[(rng.next() as usize) % 6]),
            2 => {
                b.remove(at);
            }
            _ => b.truncate(at),
        }
    }
    String::from_utf8_lossy(&b).into_owned()
}

#[test]
fn mutated_answers_never_panic_the_decoders_and_accepted_values_stay_bounded() {
    let mut rng = Rng(0xA076_1D64_78BD_642F);
    let mut accepted = 0;
    for i in 0..20_000 {
        let text = mutate(&mut rng, SEEDS[i % SEEDS.len()]);
        let Ok(meta) = abi::parse_meta(text.as_bytes()) else { continue };
        let r = Response { ok: i % 5 != 0, meta: Map::from_iter(meta), payload: String::new() };
        let _ = abi::reported(r.clone());
        let _ = abi::decode_command(r.clone());
        let _ = abi::decode_preview(r.clone());
        if let Ok(d) = abi::decode_diagnostics(&r) {
            assert!(d.len() <= abi::MAX_DIAGNOSTICS);
            accepted += 1;
        }
        if let Ok(c) = abi::decode_completions(&r) {
            assert!(c.len() <= 64 && c.iter().all(|c| !c.label.is_empty() && c.label.len() <= 256));
        }
        if let Ok(s) = abi::decode_spelling(&r) {
            assert!(s.iter().all(|m| m.suggestions.len() <= 8 && m.word.len() <= 64));
        }
        if let Ok(Some(t)) = abi::decode_status(&r) {
            assert!(t.chars().count() <= 64);
        }
        if let Ok(o) = abi::decode_outline(&r) {
            assert!(o.iter().all(|i| i.line >= 1 && (1..=6).contains(&i.level) && i.title.len() <= 200));
        }
    }
    assert!(accepted > 0, "some mutants are still valid answers");
}
