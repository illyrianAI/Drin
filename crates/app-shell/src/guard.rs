//! Panic containment: a panic while drawing must not lose work, so it is caught, reported, and the host gets a
//! chance to save before the shell exits.

use std::panic::{catch_unwind, AssertUnwindSafe};

/// Runs `f`, turning a panic into an error message.
pub fn guard<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|payload| {
        payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_the_value_when_nothing_panics() {
        assert_eq!(guard(|| 7), Ok(7));
    }

    #[test]
    fn captures_str_string_and_opaque_panic_messages() {
        assert_eq!(guard(|| -> () { panic!("static message") }), Err("static message".into()));
        assert_eq!(guard(|| -> () { panic!("formatted {}", 42) }), Err("formatted 42".into()));
        assert_eq!(guard(|| -> () { std::panic::panic_any(5u8) }), Err("unknown panic".into()));
    }
}
