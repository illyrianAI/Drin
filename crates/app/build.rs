//! Generates and links the Windows executable icon resource (`.res`) in pure Rust with zero
//! external crates or build tools.

use std::{env, error::Error, fs, path::PathBuf};

const ICON_SIZES: &[u32] = &[16, 24, 32, 48, 64, 128, 256];
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const LANG_EN_US: u16 = 0x0409;
const MEM_FLAGS: u16 = 0x1030; // MOVEABLE | PURE | DISCARDABLE

#[path = "../app-shell/src/icon/pixels.rs"]
mod pixels;
use pixels::rasterize_drin_rgba;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../app-shell/src/icon/pixels.rs");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return Ok(());
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let res_path = out_dir.join("drin.res");
    let res_bytes = build_icon_res(ICON_SIZES);
    fs::write(&res_path, res_bytes)?;
    println!("cargo:rustc-link-arg-bin=drin={}", res_path.display());
    Ok(())
}

fn build_icon_res(sizes: &[u32]) -> Vec<u8> {
    let mut res = Vec::new();
    // Required 32-byte empty Win32 `.res` header.
    write_res_header(&mut res, 0, 0, 0, 0, 0);

    let mut group_dir = Vec::new();
    group_dir.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    group_dir.extend_from_slice(&1u16.to_le_bytes()); // idType = ICON
    group_dir.extend_from_slice(&(sizes.len() as u16).to_le_bytes()); // idCount

    for (idx, &size) in sizes.iter().enumerate() {
        let icon_id = (idx + 1) as u16;
        let rgba = rasterize_drin_rgba(size);
        // PNG-encode 128px and 256px Win32 ICO entries (supported since Windows Vista; cuts ~340 KiB from `.rsrc`).
        let payload = if size >= 128 { encode_icon_png(size, &rgba) } else { encode_icon_dib(size, &rgba) };
        write_resource(&mut res, RT_ICON, icon_id, &payload);

        let dim = if size >= 256 { 0u8 } else { size as u8 };
        group_dir.push(dim); // bWidth
        group_dir.push(dim); // bHeight
        group_dir.push(0); // bColorCount
        group_dir.push(0); // bReserved
        group_dir.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        group_dir.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        group_dir.extend_from_slice(&(payload.len() as u32).to_le_bytes()); // dwBytesInRes
        group_dir.extend_from_slice(&icon_id.to_le_bytes()); // nID
    }

    write_resource(&mut res, RT_GROUP_ICON, 1, &group_dir);
    res
}

fn write_resource(out: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    write_res_header(out, data.len() as u32, res_type, res_id, MEM_FLAGS, LANG_EN_US);
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn write_res_header(out: &mut Vec<u8>, data_size: u32, res_type: u16, res_id: u16, mem_flags: u16, lang_id: u16) {
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&mem_flags.to_le_bytes());
    out.extend_from_slice(&lang_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
}

/// Encodes an RGBA image as a standard PNG (RGBA8, filter type 0) for large Win32 ICO entries.
fn encode_icon_png(size: u32, rgba: &[u8]) -> Vec<u8> {
    let s = size as usize;
    let mut raw = Vec::with_capacity((1 + s * 4) * s);
    for y in 0..s {
        raw.push(0); // filter: None
        raw.extend_from_slice(&rgba[y * s * 4..(y + 1) * s * 4]);
    }
    let idat = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 9);
    let mut png = Vec::with_capacity(64 + idat.len());
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&size.to_be_bytes());
    ihdr[4..8].copy_from_slice(&size.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type: RGBA
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &idat);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xFFFF_FFFFu32;
    for &b in kind.iter().chain(data.iter()) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

/// Encodes an RGBA image as a 32-bit BGRA Win32 icon DIB (BITMAPINFOHEADER + XOR + AND masks).
fn encode_icon_dib(size: u32, rgba: &[u8]) -> Vec<u8> {
    let and_stride = (size.div_ceil(32) * 4) as usize;
    let xor_bytes = (size * size * 4) as usize;
    let and_bytes = and_stride * size as usize;
    let mut dib = Vec::with_capacity(40 + xor_bytes + and_bytes);

    // BITMAPINFOHEADER (40 bytes); icon DIB height is 2x image height (XOR + AND).
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dib.extend_from_slice(&((xor_bytes + and_bytes) as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // XOR mask: bottom-up BGRA pixels.
    let s = size as usize;
    for y in (0..s).rev() {
        for x in 0..s {
            let i = (y * s + x) * 4;
            dib.push(rgba[i + 2]); // B
            dib.push(rgba[i + 1]); // G
            dib.push(rgba[i]); // R
            dib.push(rgba[i + 3]); // A
        }
    }

    // AND mask: bottom-up 1-bit transparency mask, rows padded to 4-byte boundaries.
    for y in (0..s).rev() {
        let mut row = vec![0u8; and_stride];
        for x in 0..s {
            let alpha = rgba[(y * s + x) * 4 + 3];
            if alpha == 0 {
                row[x / 8] |= 1u8 << (7 - (x % 8));
            }
        }
        dib.extend_from_slice(&row);
    }

    dib
}
