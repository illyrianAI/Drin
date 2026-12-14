//! Test fixtures: ABI v1 modules generated from WAT, scripted per call kind. Built only with the `testkit` feature
//! (a dev-dependency of the crates that test extensions), never in the application. Self-contained (std + `wat`) so
//! this crate's own integration tests can include it by path.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fmt::Write as _;

/// How a module answers one call kind.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u8,
    pub meta: String,
    /// Copy the request payload into the response payload.
    pub echo: bool,
    /// Upper-case ASCII letters of the echoed payload.
    pub upper: bool,
    /// Fixed raw response payload (used when `echo` is false).
    pub payload: Vec<u8>,
}

impl Reply {
    pub fn ok(meta: &str) -> Self {
        Self { status: 0, meta: meta.into(), echo: false, upper: false, payload: Vec::new() }
    }
    pub fn echo(meta: &str) -> Self {
        Self { echo: true, ..Self::ok(meta) }
    }
    pub fn upper(meta: &str) -> Self {
        Self { echo: true, upper: true, ..Self::ok(meta) }
    }
    pub fn error(meta: &str) -> Self {
        Self { status: 1, ..Self::ok(meta) }
    }
    pub fn text(meta: &str, payload: &str) -> Self {
        Self::bytes(meta, payload.as_bytes().to_vec())
    }
    pub fn bytes(meta: &str, payload: impl Into<Vec<u8>>) -> Self {
        Self { payload: payload.into(), ..Self::ok(meta) }
    }
}

/// A scripted module. `extra` is WAT run at the start of `rp_call` with locals `$kind $pptr $plen` set; `imports` and
/// `globals` are spliced into the module.
#[derive(Debug, Clone, Default)]
pub struct Script {
    pub replies: Vec<(u8, Reply)>,
    pub extra: String,
    pub imports: String,
    pub data: Vec<(u32, Vec<u8>)>,
    pub abi: i32,
}

pub const KIND_ACTIVATE: u8 = 1;
pub const KIND_COMMAND: u8 = 2;
pub const KIND_FORMAT: u8 = 3;
pub const KIND_MINIFY: u8 = 4;
pub const KIND_VALIDATE: u8 = 5;
pub const KIND_PREVIEW: u8 = 6;
pub const KIND_COMPLETE: u8 = 7;
pub const KIND_SPELL: u8 = 8;
pub const KIND_STATUS: u8 = 9;
pub const KIND_OUTLINE: u8 = 10;
pub const KIND_DECODE: u8 = 11;
pub const KIND_ENCODE: u8 = 12;
pub const KIND_VIEW_RENDER: u8 = 13;
pub const KIND_VIEW_ACTION: u8 = 14;

fn escape(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "\\{b:02x}");
        s
    })
}

impl Script {
    /// A module that activates fine and answers `kind` with `reply`.
    pub fn new() -> Self {
        Self { abi: 1, ..Self::default() }.reply(KIND_ACTIVATE, Reply::ok(""))
    }

    pub fn reply(mut self, kind: u8, reply: Reply) -> Self {
        self.replies.retain(|(k, _)| *k != kind);
        self.replies.push((kind, reply));
        self
    }

    pub fn extra(mut self, wat: &str) -> Self {
        self.extra.push_str(wat);
        self
    }

    pub fn import(mut self, wat: &str) -> Self {
        self.imports.push_str(wat);
        self
    }

    /// Places `bytes` at `offset` (offsets 0..1023 hold the reply table, 1024.. the reply metas/payloads; use 8192..60000).
    pub fn data(mut self, offset: u32, bytes: &[u8]) -> Self {
        self.data.push((offset, bytes.to_vec()));
        self
    }

    pub fn abi(mut self, version: i32) -> Self {
        self.abi = version;
        self
    }

    pub fn wat(&self) -> String {
        // Table at 24 * kind: meta ptr, meta len, status, flags (1 echo, 2 upper, 4 fixed payload), payload ptr, payload len.
        let mut table = vec![0u8; 24 * 16];
        let mut blob = Vec::new();
        let mut max_reply_extra = 0usize;
        for (kind, r) in &self.replies {
            assert!(*kind < 16, "unsupported testkit kind {kind}");
            let meta_ptr = 1024 + blob.len() as u32;
            blob.extend_from_slice(r.meta.as_bytes());
            let pay_ptr = 1024 + blob.len() as u32;
            blob.extend_from_slice(&r.payload);
            let flags =
                u32::from(r.echo) | (u32::from(r.upper) << 1) | (u32::from(!r.echo && !r.payload.is_empty()) << 2);
            max_reply_extra = max_reply_extra.max(r.meta.len() + r.payload.len() + 16);
            let at = 24 * usize::from(*kind);
            for (i, v) in [meta_ptr, r.meta.len() as u32, u32::from(r.status), flags, pay_ptr, r.payload.len() as u32]
                .into_iter()
                .enumerate()
            {
                table[at + 4 * i..at + 4 * i + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        let slack = 131071usize.saturating_add(max_reply_extra);
        let mut data =
            format!("(data (i32.const 0) \"{}\")\n(data (i32.const 1024) \"{}\")\n", escape(&table), escape(&blob));
        for (offset, bytes) in &self.data {
            let _ = writeln!(data, "(data (i32.const {offset}) \"{}\")", escape(bytes));
        }
        format!(
            r#"(module
  {imports}
  (memory (export "memory") 2)
  {data}
  (func (export "rp_abi") (result i32) (i32.const {abi}))
  ;; Input at 65536; the response is built right after it. Grows memory to fit twice the request plus slack.
  (func (export "rp_alloc") (param $n i32) (result i32) (local $need i32)
    (local.set $need (i32.add (i32.const 2) (i32.shr_u (i32.add (i32.mul (local.get $n) (i32.const 2)) (i32.const {slack})) (i32.const 16))))
    (if (i32.gt_u (local.get $need) (memory.size))
      (then (if (i32.eq (memory.grow (i32.sub (local.get $need) (memory.size))) (i32.const -1)) (then (unreachable)))))
    (i32.const 65536))
  (func (export "rp_call") (param $ptr i32) (param $len i32) (result i64)
    (local $kind i32) (local $mlen i32) (local $pptr i32) (local $plen i32) (local $out i32)
    (local $t i32) (local $rlen i32) (local $flags i32) (local $i i32) (local $c i32) (local $body i32)
    (local $fpptr i32) (local $fplen i32)
    (local.set $kind (i32.load8_u (local.get $ptr)))
    (local.set $mlen (i32.load (i32.add (local.get $ptr) (i32.const 4))))
    (local.set $pptr (i32.add (local.get $ptr) (i32.add (i32.const 8) (local.get $mlen))))
    (local.set $plen (i32.sub (local.get $len) (i32.add (i32.const 8) (local.get $mlen))))
    {extra}
    (local.set $out (i32.add (local.get $ptr) (local.get $len)))
    (local.set $t (i32.mul (local.get $kind) (i32.const 24)))
    (local.set $rlen (i32.load (i32.add (local.get $t) (i32.const 4))))
    (local.set $flags (i32.load (i32.add (local.get $t) (i32.const 12))))
    (i32.store (local.get $out) (i32.load (i32.add (local.get $t) (i32.const 8))))
    (i32.store (i32.add (local.get $out) (i32.const 4)) (local.get $rlen))
    (memory.copy (i32.add (local.get $out) (i32.const 8)) (i32.load (local.get $t)) (local.get $rlen))
    (local.set $body (i32.add (local.get $out) (i32.add (i32.const 8) (local.get $rlen))))
    (if (i32.and (local.get $flags) (i32.const 1))
      (then
        (memory.copy (local.get $body) (local.get $pptr) (local.get $plen))
        (if (i32.and (local.get $flags) (i32.const 2))
          (then (block $done (loop $l
            (br_if $done (i32.ge_u (local.get $i) (local.get $plen)))
            (local.set $c (i32.load8_u (i32.add (local.get $body) (local.get $i))))
            (if (i32.and (i32.ge_u (local.get $c) (i32.const 97)) (i32.le_u (local.get $c) (i32.const 122)))
              (then (i32.store8 (i32.add (local.get $body) (local.get $i)) (i32.sub (local.get $c) (i32.const 32)))))
            (local.set $i (i32.add (local.get $i) (i32.const 1)))
            (br $l)))))
        (local.set $rlen (i32.add (local.get $rlen) (local.get $plen)))))
    (if (i32.and (local.get $flags) (i32.const 4))
      (then
        (local.set $fpptr (i32.load (i32.add (local.get $t) (i32.const 16))))
        (local.set $fplen (i32.load (i32.add (local.get $t) (i32.const 20))))
        (memory.copy (local.get $body) (local.get $fpptr) (local.get $fplen))
        (local.set $rlen (i32.add (local.get $rlen) (local.get $fplen)))))
    (i64.or (i64.shl (i64.extend_i32_u (local.get $out)) (i64.const 32)) (i64.extend_i32_u (i32.add (i32.const 8) (local.get $rlen))))))"#,
            imports = self.imports,
            abi = self.abi,
            extra = self.extra,
        )
    }

    pub fn wasm(&self) -> Vec<u8> {
        wat::parse_str(self.wat()).expect("generated WAT is valid")
    }
}

/// A minimal valid manifest for `id` with one command `cmd` and one format `fmt` (extension `fmt`).
pub fn manifest(id: &str, version: &str) -> String {
    format!(
        r#"{{"schema":1,"id":"{id}","version":"{version}","name":"Test {id}","api":1,
"permissions":["document:read","document:replace"],
"contributes":{{"commands":[{{"id":"cmd","title":"Test Command"}}],
"formats":[{{"id":"fmt-{suffix}","name":"Test Format","extensions":["fmt{suffix}"],"format":true,"validate":true,"preview":"tree"}}]}}}}"#,
        suffix = id.rsplit('.').next().unwrap_or("x").replace('-', ""),
    )
}
