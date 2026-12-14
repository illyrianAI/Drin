#![no_main]
//! Hostile grammars (patterns from the input) applied to hostile text: compilation is capped and matching is linear.
use formats::grammar::{Grammar, RuleSpec};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };
    let (pattern, rest) = text.split_once('\n').unwrap_or((text, ""));
    for kind in ["comment", "string"] {
        let rules = [RuleSpec { kind: kind.into(), pattern: Some(pattern.into()), ..RuleSpec::default() }];
        if let Ok(grammar) = Grammar::compile(&rules) {
            let _ = grammar.highlight(rest);
        }
    }
});
