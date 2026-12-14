//! The process-wide extension runtime as the UI sees it: a command table (cached per runtime generation) and the
//! runtime itself. Builds without the `plugins` feature get an empty table and no runtime.

// Without the extension system the table is always empty, so parts of it go unused.
#![cfg_attr(not(feature = "plugins"), allow(dead_code))]

mod table;

pub use table::{ExtCommand, KeyBinding};

use std::collections::BTreeMap;

/// An extension theme with its colours parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeInfo {
    pub key: String,
    pub name: String,
    pub extension_name: String,
    pub dark: bool,
    pub colors: BTreeMap<String, [u8; 3]>,
    pub syntax: BTreeMap<String, [u8; 3]>,
}

/// A UI locale pack contributed by an extension (`contributes.locales`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleInfo {
    pub key: String,
    pub code: String,
    pub language_tag: String,
    #[cfg(feature = "plugins")]
    pub rtl: bool,
    #[cfg(feature = "plugins")]
    pub font: Option<(extensions::locale_font::LocaleFont, std::path::PathBuf)>,
    pub name: String,
    pub extension_name: String,
    pub strings: Arc<BTreeMap<String, String>>,
}

use std::sync::Arc;

/// Codec handles are specific to one registration. The epoch also distinguishes two
/// independent runtimes which happened to allocate the same numeric handle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CodecKey {
    epoch: u64,
    handle: u32,
}

impl CodecKey {
    pub(crate) fn verify(self, path: &std::path::Path) -> std::io::Result<()> {
        #[cfg(feature = "plugins")]
        if live::bound_codec(path).is_some_and(|(_, _, key)| key == self) {
            return Ok(());
        }
        #[cfg(not(feature = "plugins"))]
        let _ = path;
        Err(std::io::Error::other("The document codec was disabled or replaced. Retry the operation."))
    }
}

#[cfg(feature = "plugins")]
mod live {
    use std::sync::{Arc, Mutex, RwLock};

    struct RuntimeState {
        epoch: u64,
        runtime: Option<extensions::Runtime>,
    }
    static RUNTIME: RwLock<RuntimeState> = RwLock::new(RuntimeState { epoch: 0, runtime: None });
    // A reader can finish building a cache after set_runtime() cleared it.
    // Include the runtime identity even when the new registry has the same generation.
    type Cache<T> = Mutex<Option<((u64, u64), Arc<Vec<T>>)>>;
    static TABLE: Cache<super::ExtCommand> = Mutex::new(None);
    static THEMES: Cache<super::ThemeInfo> = Mutex::new(None);
    static KEYMAP: Cache<super::KeyBinding> = Mutex::new(None);
    static LOCALES: Cache<super::LocaleInfo> = Mutex::new(None);

    pub fn keymap() -> Arc<Vec<super::KeyBinding>> {
        let Some((rt, generation)) = bound_runtime() else { return Arc::default() };
        let mut cached = KEYMAP.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((_, map)) = cached.as_ref().filter(|(g, _)| *g == generation) {
            return map.clone();
        }
        let map = Arc::new(super::table::keymap(&rt.keybindings(), &table_for(&rt, generation)));
        *cached = Some((generation, map.clone()));
        map
    }

    pub fn themes() -> Arc<Vec<super::ThemeInfo>> {
        let Some((rt, generation)) = bound_runtime() else { return Arc::default() };
        let mut cached = THEMES.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((_, themes)) = cached.as_ref().filter(|(g, _)| *g == generation) {
            return themes.clone();
        }
        let parse = |m: &std::collections::BTreeMap<String, String>| {
            m.iter().filter_map(|(k, v)| Some((k.clone(), extensions::declarative::rgb(v)?))).collect()
        };
        let themes: Vec<super::ThemeInfo> = rt
            .themes()
            .iter()
            .map(|t| super::ThemeInfo {
                key: t.key.clone(),
                name: t.theme.name.clone(),
                extension_name: t.extension_name.clone(),
                dark: t.theme.dark,
                colors: parse(&t.theme.colors),
                syntax: parse(&t.theme.syntax),
            })
            .collect();
        let themes = Arc::new(themes);
        *cached = Some((generation, themes.clone()));
        themes
    }

    pub fn runtime() -> Option<extensions::Runtime> {
        RUNTIME.read().unwrap_or_else(|p| p.into_inner()).runtime.clone()
    }

    pub(crate) fn bound_codec(
        path: &std::path::Path,
    ) -> Option<(extensions::Runtime, extensions::CodecEntry, super::CodecKey)> {
        let state = RUNTIME.read().unwrap_or_else(|p| p.into_inner());
        let runtime = state.runtime.as_ref()?;
        let codec = runtime.codec_for_path(path)?;
        let key = super::CodecKey { epoch: state.epoch, handle: codec.handle };
        Some((runtime.clone(), codec, key))
    }

    /// Installs (or, with `None`, removes) the process-wide runtime.
    pub fn set_runtime(runtime: Option<extensions::Runtime>) {
        {
            let mut state = RUNTIME.write().unwrap_or_else(|p| p.into_inner());
            state.epoch = state.epoch.wrapping_add(1);
            state.runtime = runtime;
        }
        *TABLE.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *THEMES.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *KEYMAP.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *LOCALES.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Capture the worker runtime and its lifecycle key from the same locked snapshot.
    pub fn bound_runtime() -> Option<(extensions::Runtime, (u64, u64))> {
        let state = RUNTIME.read().unwrap_or_else(|p| p.into_inner());
        let runtime = state.runtime.as_ref()?;
        Some((runtime.clone(), (state.epoch, runtime.result_generation())))
    }

    pub fn current_key() -> Option<(u64, u64)> {
        let state = RUNTIME.read().unwrap_or_else(|p| p.into_inner());
        Some((state.epoch, state.runtime.as_ref()?.result_generation()))
    }

    pub fn locales() -> Arc<Vec<super::LocaleInfo>> {
        let Some((rt, generation)) = bound_runtime() else { return Arc::default() };
        let mut cached = LOCALES.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((_, list)) = cached.as_ref().filter(|(g, _)| *g == generation) {
            return list.clone();
        }
        let list: Vec<super::LocaleInfo> = rt
            .locales()
            .iter()
            .map(|l| super::LocaleInfo {
                key: l.key.clone(),
                code: l.id.clone(),
                language_tag: l.language_tag.clone(),
                rtl: l.rtl,
                font: l.font.clone(),
                name: l.name.clone(),
                extension_name: l.extension_name.clone(),
                strings: l.strings.clone(),
            })
            .collect();
        let list = Arc::new(list);
        *cached = Some((generation, list.clone()));
        list
    }

    pub fn table() -> Arc<Vec<super::ExtCommand>> {
        let Some((rt, generation)) = bound_runtime() else { return Arc::default() };
        table_for(&rt, generation)
    }

    fn table_for(rt: &extensions::Runtime, generation: (u64, u64)) -> Arc<Vec<super::ExtCommand>> {
        let mut cached = TABLE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((_, table)) = cached.as_ref().filter(|(g, _)| *g == generation) {
            return table.clone();
        }
        let table = Arc::new(super::table::build(&rt.commands()));
        *cached = Some((generation, table.clone()));
        table
    }

    #[cfg(test)]
    #[test]
    fn late_cache_writer_cannot_republish_a_replaced_runtime() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                set_runtime(None);
            }
        }
        let _serial = perfkit::serial();
        let _clear = Clear;
        set_runtime(Some(extensions::Runtime::start(Default::default())));
        let (old, old_key) = bound_runtime().unwrap();
        set_runtime(Some(extensions::Runtime::start(Default::default())));
        let current = current_key().unwrap();
        assert_eq!(current.1, old_key.1);
        assert_ne!(current.0, old_key.0);
        // Simulate an old reader winning the table lock after replacement cleared it.
        let late = table_for(&old, old_key);
        let live = table();
        assert!(!Arc::ptr_eq(&late, &live));
        assert!(Arc::ptr_eq(&live, &table()));
    }
}

#[cfg(feature = "plugins")]
pub(crate) use live::bound_codec;
#[cfg(feature = "plugins")]
pub use live::{bound_runtime, current_key, runtime, set_runtime};

#[cfg(feature = "plugins")]
pub fn is_current(key: (u64, u64)) -> bool {
    current_key() == Some(key)
}

/// Current instance and generation; zero is reserved for the absent runtime.
pub fn runtime_key() -> (u64, u64) {
    #[cfg(feature = "plugins")]
    return current_key().unwrap_or_default();
    #[cfg(not(feature = "plugins"))]
    (0, 0)
}

/// Extension commands, built-in shortcut conflicts already resolved (built-ins win).
pub fn table() -> Arc<Vec<ExtCommand>> {
    #[cfg(feature = "plugins")]
    return live::table();
    #[cfg(not(feature = "plugins"))]
    Arc::default()
}

/// Extra shortcuts for built-in commands from extension keymaps (cached per runtime generation).
pub fn keymap() -> Arc<Vec<KeyBinding>> {
    #[cfg(feature = "plugins")]
    return live::keymap();
    #[cfg(not(feature = "plugins"))]
    Arc::default()
}

/// Themes contributed by registered extensions (cached per runtime generation).
pub fn themes() -> Arc<Vec<ThemeInfo>> {
    #[cfg(feature = "plugins")]
    return live::themes();
    #[cfg(not(feature = "plugins"))]
    Arc::default()
}

/// Locale packs contributed by registered extensions (cached per runtime generation).
pub fn locales() -> Arc<Vec<LocaleInfo>> {
    #[cfg(feature = "plugins")]
    return live::locales();
    #[cfg(not(feature = "plugins"))]
    Arc::default()
}

/// Snippets of every registered extension.
#[cfg(feature = "plugins")]
pub fn snippets() -> Arc<Vec<extensions::SnippetEntry>> {
    runtime().map(|r| r.snippets()).unwrap_or_default()
}

/// Extension commands contributed to `slot` (`Editor`, `Explorer`, or `Tab`): `(handle, title, ext_name)`.
#[cfg(feature = "plugins")]
pub fn context_menu(slot: extensions::manifest::ContextMenuSlot) -> Vec<(u32, String, String)> {
    runtime().map(|r| r.context_menu_entries(slot)).unwrap_or_default()
}

/// Declarative custom views contributed by registered extensions.
#[cfg(feature = "plugins")]
pub fn views() -> Arc<Vec<extensions::ExtensionViewContribution>> {
    runtime().map(|r| r.contributed_views()).unwrap_or_default()
}
