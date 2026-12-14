#[cfg(target_os = "linux")]
mod linux {
    //! Isolated-compositor input fixture for scripts/wayland-dnd-smoke.py. Never linked into Drin.
    use std::io::{self, BufRead};
    use wayland_client::{
        delegate_noop,
        globals::{registry_queue_init, GlobalListContents},
        protocol::{wl_pointer, wl_registry},
        Connection, Dispatch, QueueHandle,
    };
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };
    struct State;
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    delegate_noop!(State: ignore ZwlrVirtualPointerManagerV1);
    delegate_noop!(State: ignore ZwlrVirtualPointerV1);
    pub fn run() -> Result<(), Box<dyn std::error::Error>> {
        let conn = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn)?;
        let qh = queue.handle();
        let manager: ZwlrVirtualPointerManagerV1 = globals.bind(&qh, 1..=2, ())?;
        let pointer = manager.create_virtual_pointer(None, &qh, ());
        let mut state = State;
        queue.roundtrip(&mut state)?;
        println!("ready");
        for line in io::stdin().lock().lines() {
            let line = line?;
            let args: Vec<_> = line.split_whitespace().collect();
            match args.as_slice() {
                ["move", x, y] => pointer.motion_absolute(1, x.parse()?, y.parse()?, 1800, 1000),
                ["press"] => pointer.button(1, 272, wl_pointer::ButtonState::Pressed),
                ["release"] => pointer.button(1, 272, wl_pointer::ButtonState::Released),
                _ => return Err("invalid test pointer command".into()),
            }
            pointer.frame();
            queue.roundtrip(&mut state)?;
            println!("ok");
        }
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "linux")]
    linux::run()?;
    Ok(())
}
