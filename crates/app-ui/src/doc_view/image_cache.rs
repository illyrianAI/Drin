//! Private document textures. Only embedded bytes are decoded, never a URI or filesystem path.

mod decode;

use doc_codecs::{
    pdf_doc::{PdfImagePayload, PdfJpegColor},
    pdf_lazy::LazyPdfImage,
};
use egui::{util::id_type_map::RawKey, Context, Id, TextureHandle, TextureOptions};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Weak,
    },
    time::Duration,
};

const MAX_DECODE_BYTES: usize = 32 * 1024 * 1024;
const MAX_TAB_TEXTURE_BYTES: usize = 32 * 1024 * 1024;
const MAX_KEYS: usize = 512;

// Bound the number of in-flight input, decoder and output buffers across all contexts.
// Threads exit at the end of each job. Dropping the tab invalidates the job token.
struct DecodePermit;
static DECODING: AtomicUsize = AtomicUsize::new(0);
impl DecodePermit {
    fn acquire() -> Option<Self> {
        DECODING.try_update(Ordering::AcqRel, Ordering::Relaxed, |n| (n < 2).then_some(n + 1)).ok().map(|_| Self)
    }
}
impl Drop for DecodePermit {
    fn drop(&mut self) {
        DECODING.fetch_sub(1, Ordering::Release);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Encoded,
    Jpeg(PdfJpegColor),
    JpegMasked(PdfJpegColor),
    Raw(u32, u32),
    Gray(u32, u32),
    Indexed(u32, u32),
    Lazy,
}

#[derive(Clone)]
enum SourceWeak {
    Bytes(Weak<Vec<u8>>),
    Lazy(Weak<LazyPdfImage>),
}

impl SourceWeak {
    fn matches_bytes(&self, bytes: &Arc<Vec<u8>>) -> bool {
        matches!(self, Self::Bytes(w) if w.as_ptr() == Arc::as_ptr(bytes))
    }

    fn matches_lazy(&self, lazy: &Arc<LazyPdfImage>) -> bool {
        matches!(self, Self::Lazy(w) if w.as_ptr() == Arc::as_ptr(lazy))
    }
}

#[derive(Clone)]
enum State {
    Pending(Arc<()>),
    // None is a negative cache entry for a malformed or oversized asset.
    Decoded(Option<TextureHandle>),
    // All remaining textures were visible. Retry only once there's space.
    Waiting(usize),
}

#[derive(Clone)]
struct CachedTex {
    source: SourceWeak,
    kind: Kind,
    state: State,
    last: u64,
    bytes: usize,
}

#[derive(Clone, Default)]
struct TabImageCache {
    entries: HashMap<String, CachedTex>,
    total_bytes: usize,
    waiting_visible: Option<usize>,
}

impl TabImageCache {
    fn remove(&mut self, key: &str) {
        if let Some(previous) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.bytes);
        }
    }

    fn wait_for_space(&mut self, required: usize) {
        self.waiting_visible = Some(self.waiting_visible.unwrap_or(required).min(required));
    }

    fn make_room(&mut self, bytes: usize, frame: u64) -> bool {
        while self.total_bytes.saturating_add(bytes) > MAX_TAB_TEXTURE_BYTES {
            let Some(oldest) = self
                .entries
                .iter()
                .filter(|(_, t)| t.bytes > 0 && frame.saturating_sub(t.last) > 1)
                .min_by_key(|(_, t)| t.last)
                .map(|(key, _)| key.clone())
            else {
                return false;
            };
            self.remove(&oldest);
        }
        true
    }

    fn pending(&self, key: &str, token: &Arc<()>) -> bool {
        self.entries.get(key).is_some_and(|v| matches!(&v.state, State::Pending(current) if Arc::ptr_eq(current,token)))
    }
}

fn cache_id(uid: u64) -> Id {
    Id::unique(("drin-doc-image-cache", uid))
}

fn with_cache<R>(ctx: &Context, uid: u64, f: impl FnOnce(&mut TabImageCache) -> R) -> Option<R> {
    ctx.data_mut(|d| {
        let raw = RawKey::new::<TabImageCache>(cache_id(uid));
        d.get_temp_raw_mut(raw)?.downcast_mut::<TabImageCache>().map(f)
    })
}

pub fn forget_tab(ctx: &Context, uid: u64) {
    let freed = ctx.data_mut(|d| d.remove_temp::<TabImageCache>(cache_id(uid)).map_or(0, |c| c.total_bytes));
    if freed > 0 {
        memtrim::after_work(freed);
    }
}

pub fn release_cached(ctx: &Context, uid: u64) {
    forget_tab(ctx, uid);
}

pub fn get_or_load_encoded(ctx: &Context, uid: u64, key: &str, bytes: &Arc<Vec<u8>>) -> Option<TextureHandle> {
    get(ctx, uid, key, Kind::Encoded, bytes)
}

/// Result of querying or scheduling a PDF image texture.
pub enum PdfImageStatus {
    Ready(TextureHandle),
    Loading,
    Failed,
}

pub fn get_or_load_pdf(ctx: &Context, uid: u64, key: &str, payload: &PdfImagePayload) -> PdfImageStatus {
    match payload {
        PdfImagePayload::Jpeg { bytes, color } => get_status(ctx, uid, key, Kind::Jpeg(*color), bytes),
        PdfImagePayload::JpegMasked { data, color } => get_status(ctx, uid, key, Kind::JpegMasked(*color), data),
        PdfImagePayload::Rgba { width, height, pixels } => {
            get_status(ctx, uid, key, Kind::Raw(*width, *height), pixels)
        }
        PdfImagePayload::Gray { width, height, pixels } => {
            get_status(ctx, uid, key, Kind::Gray(*width, *height), pixels)
        }
        PdfImagePayload::Indexed { width, height, data } => {
            get_status(ctx, uid, key, Kind::Indexed(*width, *height), data)
        }
        PdfImagePayload::Lazy(handle) => get_lazy(ctx, uid, key, handle),
    }
}

#[cfg(test)]
pub(crate) fn is_pending(ctx: &Context, uid: u64, key: &str) -> bool {
    with_cache(ctx, uid, |cache| {
        cache.entries.get(key).is_some_and(|e| matches!(e.state, State::Pending(_) | State::Waiting(_)))
    })
    .unwrap_or(false)
}

fn get_lazy(ctx: &Context, uid: u64, key: &str, handle: &Arc<LazyPdfImage>) -> PdfImageStatus {
    let frame = ctx.cumulative_frame_nr();
    let hit = with_cache(ctx, uid, |cache| {
        let entry = cache.entries.get_mut(key)?;
        if entry.kind != Kind::Lazy || !entry.source.matches_lazy(handle) {
            return None;
        }
        entry.last = frame;
        match &entry.state {
            State::Pending(_) => Some(PdfImageStatus::Loading),
            State::Decoded(Some(tex)) => Some(PdfImageStatus::Ready(tex.clone())),
            State::Decoded(None) => Some(PdfImageStatus::Failed),
            State::Waiting(required) => {
                let required = *required;
                if cache.make_room(required, frame) {
                    return None;
                }
                cache.wait_for_space(required);
                Some(PdfImageStatus::Loading)
            }
        }
    })
    .flatten();
    if let Some(status) = hit {
        return status;
    }
    let Some(permit) = DecodePermit::acquire() else {
        ctx.request_repaint_after(Duration::from_millis(50));
        return PdfImageStatus::Loading;
    };
    let token = Arc::new(());
    ctx.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<TabImageCache>(cache_id(uid));
        cache.remove(key);
        if cache.entries.len() >= MAX_KEYS {
            if let Some(oldest) = cache.entries.iter().min_by_key(|(_, e)| e.last).map(|(k, _)| k.clone()) {
                cache.remove(&oldest);
            }
        }
        cache.entries.insert(
            key.to_owned(),
            CachedTex {
                source: SourceWeak::Lazy(Arc::downgrade(handle)),
                kind: Kind::Lazy,
                state: State::Pending(token.clone()),
                last: frame,
                bytes: 0,
            },
        );
    });
    let job_token = token.clone();
    let lazy = Arc::clone(handle);
    let name = key.to_owned();
    let worker_ctx = ctx.clone();
    let spawned = std::thread::Builder::new().name("drin-image".into()).spawn(move || {
        let _permit = permit;
        decode_lazy_and_install(&worker_ctx, uid, &name, &job_token, &lazy);
        worker_ctx.request_repaint();
    });
    if spawned.is_err() {
        with_cache(ctx, uid, |cache| {
            if cache.pending(key, &token) {
                cache.remove(key)
            }
        });
        ctx.request_repaint_after(Duration::from_millis(250));
    }
    PdfImageStatus::Loading
}

fn get_status(ctx: &Context, uid: u64, key: &str, kind: Kind, bytes: &Arc<Vec<u8>>) -> PdfImageStatus {
    if let Some(tex) = get(ctx, uid, key, kind, bytes) {
        return PdfImageStatus::Ready(tex);
    }
    let failed = with_cache(ctx, uid, |cache| {
        cache
            .entries
            .get(key)
            .is_some_and(|e| e.kind == kind && e.source.matches_bytes(bytes) && matches!(e.state, State::Decoded(None)))
    })
    .unwrap_or(false);
    if failed {
        PdfImageStatus::Failed
    } else {
        PdfImageStatus::Loading
    }
}

fn decode_lazy_and_install(ctx: &Context, uid: u64, key: &str, token: &Arc<()>, lazy: &LazyPdfImage) {
    if with_cache(ctx, uid, |cache| cache.pending(key, token)) != Some(true) {
        return;
    }
    let materialized = lazy.materialize();
    let Some(payload) = materialized else {
        with_cache(ctx, uid, |cache| {
            if cache.pending(key, token) {
                if let Some(entry) = cache.entries.get_mut(key) {
                    entry.state = State::Decoded(None);
                }
            }
        });
        return;
    };
    let (kind, bytes): (Kind, Arc<Vec<u8>>) = match payload {
        PdfImagePayload::Jpeg { bytes, color } => (Kind::Jpeg(color), bytes),
        PdfImagePayload::JpegMasked { data, color } => (Kind::JpegMasked(color), data),
        PdfImagePayload::Rgba { width, height, pixels } => (Kind::Raw(width, height), pixels),
        PdfImagePayload::Gray { width, height, pixels } => (Kind::Gray(width, height), pixels),
        PdfImagePayload::Indexed { width, height, data } => (Kind::Indexed(width, height), data),
        PdfImagePayload::Lazy(_) => return,
    };
    let raw_len = bytes.len();
    let _ = decode_and_install(ctx, uid, key, token, kind, &bytes);
    drop(bytes);
    if raw_len > 256 * 1024 {
        memtrim::after_work(raw_len);
    }
}

fn get(ctx: &Context, uid: u64, key: &str, kind: Kind, bytes: &Arc<Vec<u8>>) -> Option<TextureHandle> {
    let frame = ctx.cumulative_frame_nr();
    // A weak reference pins the allocation identity across undo and reload without retaining its pixels.
    // Borrow the map and clone only a single handle. Nothing heavyweight runs under the egui data lock.
    let hit = with_cache(ctx, uid, |cache| {
        let entry = cache.entries.get_mut(key)?;
        if entry.kind != kind || !entry.source.matches_bytes(bytes) {
            return None;
        }
        entry.last = frame;
        match &entry.state {
            State::Pending(_) => Some(None),
            State::Decoded(result) => Some(result.clone()),
            State::Waiting(required) => {
                let required = *required;
                if cache.make_room(required, frame) {
                    return None;
                }
                cache.wait_for_space(required);
                Some(None)
            }
        }
    })
    .flatten();
    if let Some(texture) = hit {
        return texture;
    }
    let tiny = decode::tiny(kind, bytes);
    let permit = if tiny {
        None
    } else if let Some(permit) = DecodePermit::acquire() {
        Some(permit)
    } else {
        ctx.request_repaint_after(Duration::from_millis(50));
        return None;
    };
    let token = Arc::new(());
    ctx.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<TabImageCache>(cache_id(uid));
        cache.remove(key);
        if cache.entries.len() >= MAX_KEYS {
            if let Some(oldest) = cache.entries.iter().min_by_key(|(_, e)| e.last).map(|(k, _)| k.clone()) {
                cache.remove(&oldest);
            }
        }
        cache.entries.insert(
            key.to_owned(),
            CachedTex {
                source: SourceWeak::Bytes(Arc::downgrade(bytes)),
                kind,
                state: State::Pending(token.clone()),
                last: frame,
                bytes: 0,
            },
        );
    });

    let Some(permit) = permit else {
        return decode_and_install(ctx, uid, key, &token, kind, bytes);
    };
    let job_token = token.clone();
    let input = bytes.clone();
    let name = key.to_owned();
    let worker_ctx = ctx.clone();
    let spawned = std::thread::Builder::new().name("drin-image".into()).spawn(move || {
        let _permit = permit;
        decode_and_install(&worker_ctx, uid, &name, &job_token, kind, &input);
        worker_ctx.request_repaint();
    });
    if spawned.is_err() {
        with_cache(ctx, uid, |cache| {
            if cache.pending(key, &token) {
                cache.remove(key)
            }
        });
        ctx.request_repaint_after(Duration::from_millis(250));
    }
    None
}

/// After painting we know which textures were actually used. Cancel off-screen pending
/// decodes (so rapid page scrubbing skips stale pages) and retry any waiting visible texture.
pub(super) fn finish_frame(ctx: &Context, uid: u64) {
    let frame = ctx.cumulative_frame_nr();
    let retry = with_cache(ctx, uid, |cache| {
        let stale: Vec<String> = cache
            .entries
            .iter()
            .filter(|(_, e)| matches!(e.state, State::Pending(_)) && e.last < frame)
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale {
            cache.remove(&key);
        }
        cache.waiting_visible.take().is_some_and(|bytes| cache.make_room(bytes, frame.saturating_add(1)))
    });
    if retry == Some(true) {
        ctx.request_repaint();
    }
}

fn decode_and_install(
    ctx: &Context,
    uid: u64,
    key: &str,
    token: &Arc<()>,
    kind: Kind,
    input: &[u8],
) -> Option<TextureHandle> {
    let max = ctx.input(|i| i.max_texture_side);
    // Reserve before expanding pixels. This covers concurrent decodes and
    // prevents a page turn from decoding an image just to throw it away.
    let image = decode::decode(kind, input, |w, h, bytes| {
        if w > max || h > max {
            return false;
        }
        let frame = ctx.cumulative_frame_nr();
        with_cache(ctx, uid, |cache| {
            if !cache.pending(key, token) {
                return false;
            }
            let room = cache.make_room(bytes, frame);
            if let Some(entry) = cache.entries.get_mut(key) {
                if room {
                    cache.total_bytes += bytes;
                    entry.bytes = bytes;
                } else {
                    entry.state = State::Waiting(bytes);
                    if entry.last == frame {
                        cache.wait_for_space(bytes);
                    }
                }
            }
            room
        }) == Some(true)
    });
    if with_cache(ctx, uid, |cache| cache.pending(key, token)) != Some(true) {
        return None;
    }
    let handle = image.map(|img| ctx.load_texture(format!("drin-doc-{uid}-{key}"), img, TextureOptions::LINEAR));
    with_cache(ctx, uid, |cache| {
        if !cache.pending(key, token) {
            return None;
        }
        let entry = cache.entries.get_mut(key)?;
        if handle.is_none() {
            cache.total_bytes = cache.total_bytes.saturating_sub(std::mem::take(&mut entry.bytes));
        }
        entry.state = State::Decoded(handle.clone());
        handle
    })
    .flatten()
}

#[cfg(test)]
pub(super) fn is_decoded(ctx: &Context, uid: u64, key: &str) -> bool {
    with_cache(ctx, uid, |cache| cache.entries.get(key).is_some_and(|e| matches!(e.state, State::Decoded(Some(_)))))
        .unwrap_or(false)
}

#[cfg(test)]
pub(crate) fn cached_count(ctx: &Context, uid: u64) -> usize {
    with_cache(ctx, uid, |c| c.entries.values().filter(|entry| matches!(entry.state, State::Decoded(Some(_)))).count())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_share_one_handle_and_source_replacement_invalidates_both_hits_and_misses() {
        let ctx = Context::default();
        let old = Arc::new(vec![55u8; 16]);
        let kind = Kind::Raw(2, 2);
        let id = get(&ctx, 2, "logo", kind, &old).unwrap().id();
        assert_eq!(get(&ctx, 2, "logo", kind, &old).unwrap().id(), id);
        let bad = Arc::new(vec![1; 2]);
        assert!(get(&ctx, 2, "logo", kind, &bad).is_none());
        assert!(with_cache(&ctx, 2, |cache| matches!(cache.entries["logo"].state, State::Decoded(None))).unwrap());
        assert_eq!(cached_count(&ctx, 2), 0);
        let new = Arc::new(vec![42; 16]);
        assert_ne!(get(&ctx, 2, "logo", kind, &new).unwrap().id(), id);
        assert_eq!(cached_count(&ctx, 2), 1);
        release_cached(&ctx, 2);
        assert_eq!(cached_count(&ctx, 2), 0);
        assert!(with_cache(&ctx, 2, |_| ()).is_none());
    }

    #[test]
    fn evict_only_the_coldest_texture_and_defer_while_visible() {
        let mut cache = TabImageCache::default();
        let bytes = MAX_TAB_TEXTURE_BYTES / 2;
        for (key, last) in [("old", 1), ("visible", 10)] {
            cache.entries.insert(
                key.into(),
                CachedTex {
                    source: SourceWeak::Bytes(Weak::new()),
                    kind: Kind::Encoded,
                    state: State::Pending(Arc::new(())),
                    last,
                    bytes,
                },
            );
            cache.total_bytes += bytes;
        }
        assert!(cache.make_room(bytes, 10));
        assert!(cache.entries.contains_key("visible"));
        assert!(!cache.entries.contains_key("old"));
        assert_eq!(cache.total_bytes, bytes);
        assert!(!cache.make_room(bytes + 1, 11));
        assert!(cache.make_room(bytes + 1, 12));
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn a_waiting_texture_recovers_on_the_first_frame_with_space() {
        let ctx = Context::default();
        let pixels = Arc::new(vec![0; 4]);
        let kind = Kind::Raw(1, 1);
        drop(get(&ctx, 5, "previous", kind, &pixels).unwrap());
        with_cache(&ctx, 5, |c| {
            c.total_bytes = MAX_TAB_TEXTURE_BYTES;
            c.entries.get_mut("previous").unwrap().bytes = MAX_TAB_TEXTURE_BYTES;
        });
        assert!(get(&ctx, 5, "same-frame", kind, &pixels).is_none());
        finish_frame(&ctx, 5);
        assert_eq!(cached_count(&ctx, 5), 1, "keep the visible image");
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        assert!(get(&ctx, 5, "next", kind, &pixels).is_none());
        finish_frame(&ctx, 5);
        assert_eq!(cached_count(&ctx, 5), 0, "old image is now offscreen");
        assert!(ctx.has_requested_repaint());
        assert!(get(&ctx, 5, "next", kind, &pixels).is_some());
    }

    #[test]
    fn desktop_document_textures_can_use_the_full_software_renderer_limit() {
        let _serial = perfkit::serial();
        let ctx = Context::default();
        ctx.run_ui(
            egui::RawInput { max_texture_side: Some(app_shell::MAX_TEXTURE_SIDE), ..Default::default() },
            |_| {},
        )
        .textures_delta
        .clear();
        let pixels = Arc::new(vec![255; 2560 * 1440 * 4]);
        let kind = Kind::Raw(2560, 1440);
        assert!(get(&ctx, 2, "screen", kind, &pixels).is_none());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while cached_count(&ctx, 2) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
            let _ = get(&ctx, 2, "screen", kind, &pixels);
        }
        assert_eq!(get(&ctx, 2, "screen", kind, &pixels).unwrap().size(), [2560, 1440]);
    }

    #[test]
    fn larger_assets_complete_on_a_worker_and_keep_one_identity() {
        let _serial = perfkit::serial();
        let ctx = Context::default();
        let pixels = Arc::new(vec![128; 64 * 64 * 4]);
        let kind = Kind::Raw(64, 64);
        assert!(get(&ctx, 11, "large", kind, &pixels).is_none());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while cached_count(&ctx, 11) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
            let _ = get(&ctx, 11, "large", kind, &pixels);
        }
        let handle = get(&ctx, 11, "large", kind, &pixels).unwrap();
        assert_eq!(handle.size(), [64, 64]);
        assert_eq!(get(&ctx, 11, "large", kind, &pixels).unwrap().id(), handle.id());
    }

    #[test]
    fn late_decode_after_close_does_not_recreate_the_cache() {
        let ctx = Context::default();
        let pixels = Arc::new(vec![255; 4]);
        let stale = Arc::new(());
        let _ = get(&ctx, 1, "old", Kind::Raw(1, 1), &pixels);
        forget_tab(&ctx, 1);
        assert!(decode_and_install(&ctx, 1, "old", &stale, Kind::Raw(1, 1), &pixels).is_none());
        assert!(with_cache(&ctx, 1, |_| ()).is_none());
    }

    #[test]
    fn finish_frame_cancels_stale_offscreen_pending_decodes() {
        let ctx = Context::default();
        let frame0 = ctx.cumulative_frame_nr();
        ctx.data_mut(|d| {
            let cache = d.get_temp_mut_or_default::<TabImageCache>(cache_id(99));
            cache.entries.insert(
                "offscreen-page".into(),
                CachedTex {
                    source: SourceWeak::Bytes(Weak::new()),
                    kind: Kind::Lazy,
                    state: State::Pending(Arc::new(())),
                    last: frame0,
                    bytes: 0,
                },
            );
        });
        assert!(is_pending(&ctx, 99, "offscreen-page"));
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        finish_frame(&ctx, 99);
        assert!(!is_pending(&ctx, 99, "offscreen-page"), "stale off-screen pending decode must cancel on next frame");
    }
}
