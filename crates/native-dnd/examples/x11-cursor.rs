//! Development-only cursor pixel oracle for the isolated X11 smoke test.
#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use x11rb::protocol::xfixes::ConnectionExt;
    let (conn, _) = x11rb::connect(None)?;
    conn.xfixes_query_version(4, 0)?.reply()?;
    let cursor = conn.xfixes_get_cursor_image()?.reply()?;
    let alpha: Vec<_> = cursor.cursor_image.iter().map(|pixel| pixel >> 24).collect();
    assert!((30..=256).contains(&cursor.width), "cursor must contain only the tab");
    assert!((12..=64).contains(&cursor.height), "cursor must exclude editor chrome");
    assert!(alpha.iter().all(|a| *a == 128), "native cursor must have 50% opacity");
    println!(
        "{{\"width\":{},\"height\":{},\"x\":{},\"y\":{},\"alpha\":128}}",
        cursor.width, cursor.height, cursor.x, cursor.y
    );
    Ok(())
}
#[cfg(not(target_os = "linux"))]
fn main() {}
