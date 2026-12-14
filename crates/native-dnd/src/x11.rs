//! Query native stacking only during a drag. Winit retains the actual pointer grab.
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};
use x11rb::{connection::Connection, protocol::xproto::ConnectionExt, rust_connection::RustConnection};

const TOP_POLL_INTERVAL: Duration = Duration::from_millis(16);

pub(super) struct Desktop {
    connection: RustConnection,
    root: u32,
    last_top: Option<(Instant, Option<u32>)>,
    ancestors: HashMap<u32, Vec<u32>>,
}

fn window_xid(window: &Window) -> Option<u32> {
    window.window_handle().ok().and_then(|h| match h.as_raw() {
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok(),
        RawWindowHandle::Xcb(h) => Some(h.window.get()),
        _ => None,
    })
}

impl Desktop {
    pub fn new() -> Option<Self> {
        let (connection, screen) = x11rb::connect(None).ok()?;
        let root = connection.setup().roots.get(screen)?.root;
        Some(Self { connection, root, last_top: None, ancestors: HashMap::new() })
    }
    pub fn reset(&mut self) {
        self.last_top = None;
        self.ancestors.clear();
    }
    pub fn top(&mut self) -> Option<u32> {
        let now = Instant::now();
        if let Some((at, cached)) = self.last_top {
            if now.duration_since(at) < TOP_POLL_INTERVAL {
                return cached;
            }
        }
        let top = self.connection.query_pointer(self.root).ok()?.reply().ok()?.child;
        let res = (top != 0).then_some(top);
        self.last_top = Some((now, res));
        res
    }
    pub fn matches(&mut self, window: &Window, top: u32) -> bool {
        if top == 0 {
            return false;
        }
        let Some(id) = window_xid(window) else {
            return false;
        };
        if let Some(chain) = self.ancestors.get(&id) {
            return chain.contains(&top);
        }
        let mut chain = Vec::with_capacity(4);
        let mut cur = id;
        for _ in 0..16 {
            chain.push(cur);
            let Ok(cookie) = self.connection.query_tree(cur) else { break };
            let Ok(tree) = cookie.reply() else { break };
            if tree.parent == 0 || tree.parent == self.root || tree.parent == cur {
                break;
            }
            cur = tree.parent;
        }
        let matched = chain.contains(&top);
        self.ancestors.insert(id, chain);
        matched
    }
}
