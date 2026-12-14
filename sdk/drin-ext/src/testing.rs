//! Native testing helpers: run handlers against an in-memory host and inspect what they logged and stored.
//!
//! ```
//! let mut host = drin_ext::testing::host();
//! let mut cx = host.context();
//! cx.info("hello");
//! drop(cx);
//! assert_eq!(host.fake.logs.len(), 1);
//! ```

use crate::{Context, FakeHost};

/// Owns a [`FakeHost`]; hand out a [`Context`] per handler call with [`TestHost::context`].
#[derive(Debug, Default)]
pub struct TestHost {
    pub fake: FakeHost,
}

impl TestHost {
    pub fn context(&mut self) -> Context<'_> {
        Context::new(&mut self.fake)
    }
}

pub fn host() -> TestHost {
    TestHost::default()
}

/// Builds a request envelope the way Drin does (for testing the exported entry points end to end).
pub fn request(kind: u8, meta: &str, payload: &str) -> Vec<u8> {
    let mut out = vec![kind, 1, 0, 0];
    out.extend_from_slice(&(meta.len() as u32).to_le_bytes());
    out.extend_from_slice(meta.as_bytes());
    out.extend_from_slice(payload.as_bytes());
    out
}

/// Splits a response envelope into `(ok, meta, payload)`.
pub fn response(bytes: &[u8]) -> Option<(bool, String, String)> {
    let meta_len = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    let meta = String::from_utf8(bytes.get(8..8 + meta_len)?.to_vec()).ok()?;
    let payload = String::from_utf8(bytes.get(8 + meta_len..)?.to_vec()).ok()?;
    Some((*bytes.first()? == 0, meta, payload))
}
