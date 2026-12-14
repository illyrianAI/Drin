//! A bounded CPU thumbnail in anonymous shared memory; no disk files or GPU allocations.
use super::*;
use std::io::Write;
use wayland_client::{
    delegate_noop,
    protocol::{wl_buffer::WlBuffer, wl_shm_pool::WlShmPool},
};
pub(super) struct Icon {
    pub surface: WlSurface,
    buffer: WlBuffer,
}
impl Icon {
    pub fn new(c: &WlCompositor, shm: &WlShm, q: &QueueHandle<State>, preview: Preview) -> Option<Self> {
        if preview.width == 0
            || preview.height == 0
            || preview.width > 320
            || preview.height > 220
            || preview.pixels.len() != (preview.width * preview.height) as usize
        {
            return None;
        }
        let fd = rustix::fs::memfd_create(c"drin-drag", rustix::fs::MemfdFlags::CLOEXEC).ok()?;
        let mut file = File::from(fd);
        let bytes: Vec<u8> = preview.pixels.into_iter().flat_map(|p| premultiply(p).to_ne_bytes()).collect();
        file.write_all(&bytes).ok()?;
        let pool = shm.create_pool(std::os::fd::AsFd::as_fd(&file), (preview.width * preview.height * 4) as i32, q, ());
        let buffer = pool.create_buffer(
            0,
            preview.width as i32,
            preview.height as i32,
            (preview.width * 4) as i32,
            wayland_client::protocol::wl_shm::Format::Argb8888,
            q,
            (),
        );
        pool.destroy();
        let surface = c.create_surface(q, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, preview.width as i32, preview.height as i32);
        surface.commit();
        Some(Self { surface, buffer })
    }
}
impl Drop for Icon {
    fn drop(&mut self) {
        self.surface.destroy();
        self.buffer.destroy();
    }
}
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ignore WlShmPool);

fn premultiply(pixel: u32) -> u32 {
    let alpha = pixel >> 24;
    let channel = |shift: u32| (((pixel >> shift) & 255) * alpha + 127) / 255;
    (alpha << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
}
#[cfg(test)]
mod tests {
    #[test]
    fn translucent_cursor_uses_premultiplied_wayland_channels() {
        assert_eq!(super::premultiply(0x80804020), 0x80402010);
        assert_eq!(super::premultiply(0xff804020), 0xff804020);
        assert_eq!(super::premultiply(0x00804020), 0);
    }
}
