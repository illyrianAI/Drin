//! Bounded ZIP reader and writer using `miniz_oxide` (zero unsafe, strict ZIP-bomb caps).

pub const MAX_ENTRIES: usize = 4096;
pub const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_TOTAL_DECOMPRESSED: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ZipEntry<'a> {
    pub name: String,
    pub method: u16,
    pub crc32: u32,
    pub compressed: &'a [u8],
    pub uncompressed_size: u32,
}

pub struct ZipReader<'a> {
    entries: Vec<ZipEntry<'a>>,
    total_decompressed: usize,
}

impl<'a> ZipReader<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, String> {
        let eocd = find_eocd(data).ok_or_else(|| String::from("not a valid ZIP archive (missing EOCD)"))?;
        let count = read_u16(data, eocd + 10)? as usize;
        if count > MAX_ENTRIES {
            return Err(format!("archive has too many entries ({count} > {MAX_ENTRIES})"));
        }
        let cd_size = read_u32(data, eocd + 12)? as usize;
        let cd_off = read_u32(data, eocd + 16)? as usize;
        let cd_end = cd_off
            .checked_add(cd_size)
            .filter(|&e| e <= data.len())
            .ok_or_else(|| String::from("corrupt ZIP central directory"))?;
        let mut cursor = cd_off;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            if cursor.checked_add(46).is_none_or(|e| e > cd_end) || &data[cursor..cursor + 4] != b"PK\x01\x02" {
                return Err(String::from("corrupt ZIP central directory entry"));
            }
            let method = read_u16(data, cursor + 10)?;
            let entry_crc = read_u32(data, cursor + 16)?;
            let comp_size = read_u32(data, cursor + 20)? as usize;
            let uncomp_size = read_u32(data, cursor + 24)?;
            let name_len = read_u16(data, cursor + 28)? as usize;
            let extra_len = read_u16(data, cursor + 30)? as usize;
            let comment_len = read_u16(data, cursor + 32)? as usize;
            let local_off = read_u32(data, cursor + 42)? as usize;
            let name_end = cursor
                .checked_add(46)
                .and_then(|v| v.checked_add(name_len))
                .ok_or_else(|| String::from("corrupt ZIP entry name"))?;
            let next_cursor = name_end
                .checked_add(extra_len)
                .and_then(|v| v.checked_add(comment_len))
                .filter(|&e| e <= cd_end)
                .ok_or_else(|| String::from("corrupt ZIP entry name"))?;
            // Preserve entry identity when rebuilding the package. Lossy conversion
            // can merge distinct names or expand them beyond ZIP's u16 length field.
            let name = std::str::from_utf8(&data[cursor + 46..name_end])
                .map_err(|_| "ZIP entry name is not UTF-8")?
                .to_owned();
            cursor = next_cursor;

            if local_off.checked_add(30).is_none_or(|e| e > data.len())
                || &data[local_off..local_off + 4] != b"PK\x03\x04"
            {
                return Err(String::from("corrupt ZIP local header"));
            }
            let l_name_len = read_u16(data, local_off + 26)? as usize;
            let l_extra_len = read_u16(data, local_off + 28)? as usize;
            if l_name_len != name.len() || !data[local_off + 30..].starts_with(name.as_bytes()) {
                return Err("ZIP entry name differs from its local header".into());
            }
            let data_start = local_off
                .checked_add(30)
                .and_then(|v| v.checked_add(l_name_len))
                .and_then(|v| v.checked_add(l_extra_len))
                .ok_or_else(|| String::from("ZIP entry offset overflow"))?;
            let data_end = data_start
                .checked_add(comp_size)
                .filter(|&e| e <= data.len())
                .ok_or_else(|| String::from("ZIP entry extends past EOF"))?;
            entries.push(ZipEntry {
                name,
                method,
                crc32: entry_crc,
                compressed: &data[data_start..data_end],
                uncompressed_size: uncomp_size,
            });
        }
        Ok(Self { entries, total_decompressed: 0 })
    }

    pub fn entry_names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.name.as_str())
    }

    pub fn entries(&self) -> &[ZipEntry<'a>] {
        &self.entries
    }

    pub fn read_entry(&mut self, name: &str) -> Result<Option<Vec<u8>>, String> {
        self.read_entry_inner(name, MAX_ENTRY_BYTES, true)
    }

    /// Reads an embedded binary media asset (PNG/JPEG/GIF/etc.) bounded by `max_bytes`
    /// without charging already-compressed media against the XML decompression bomb budget.
    pub fn read_media_entry(&mut self, name: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, String> {
        self.read_entry_inner(name, max_bytes.min(MAX_ENTRY_BYTES), false)
    }

    fn read_entry_inner(
        &mut self,
        name: &str,
        max_bytes: usize,
        charge_xml_budget: bool,
    ) -> Result<Option<Vec<u8>>, String> {
        let Some(idx) = self.entries.iter().position(|e| e.name == name) else {
            return Ok(None);
        };
        let (method, entry_crc, compressed, uncompressed_size) = {
            let entry = &self.entries[idx];
            (entry.method, entry.crc32, entry.compressed, entry.uncompressed_size as usize)
        };
        if uncompressed_size > max_bytes {
            return Err(format!("ZIP entry `{name}` exceeds {max_bytes} byte limit"));
        }
        let out = match method {
            0 => {
                if compressed.len() > max_bytes {
                    return Err(format!("ZIP entry `{name}` exceeds size limit"));
                }
                compressed.to_vec()
            }
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(compressed, max_bytes)
                .map_err(|_| format!("failed to inflate ZIP entry `{name}` (corrupt or exceeds limit)"))?,
            other => return Err(format!("unsupported ZIP compression method {other} for `{name}`")),
        };
        let actual_crc = crc32(&out);
        if actual_crc != entry_crc {
            return Err(format!("ZIP entry `{name}` failed CRC-32 integrity check"));
        }
        if charge_xml_budget {
            self.total_decompressed = self.total_decompressed.saturating_add(out.len());
            if self.total_decompressed > MAX_TOTAL_DECOMPRESSED {
                return Err(String::from("archive exceeds maximum decompressed byte budget"));
            }
        }
        Ok(Some(out))
    }
}

pub struct ZipWriter {
    sent: usize,
    buf: Vec<u8>,
    central: Vec<u8>,
    count: u16,
}

impl Default for ZipWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl ZipWriter {
    pub fn new() -> Self {
        Self { sent: 0, buf: Vec::new(), central: Vec::new(), count: 0 }
    }

    pub fn add_stored(&mut self, name: &str, data: &[u8]) {
        self.write_entry(name, data, data, 0);
    }

    pub fn add_deflated(&mut self, name: &str, data: &[u8]) {
        let compressed = miniz_oxide::deflate::compress_to_vec(data, 6);
        self.write_entry(name, data, &compressed, 8);
    }

    pub fn add_raw(&mut self, name: &str, method: u16, crc: u32, uncompressed_size: u32, compressed: &[u8]) {
        self.write_entry_raw(name, method, crc, uncompressed_size, compressed);
    }

    fn write_entry(&mut self, name: &str, raw: &[u8], body: &[u8], method: u16) {
        self.write_entry_raw(name, method, crc32(raw), raw.len() as u32, body);
    }

    fn write_entry_raw(&mut self, name: &str, method: u16, crc: u32, uncompressed_size: u32, body: &[u8]) {
        self.headers(name, method, crc, uncompressed_size, body.len());
        self.buf.extend_from_slice(body);
    }

    // The central directory must refer to absolute offsets, even after a member is
    // flushed to an atomic temporary file and the header buffer is reused.
    pub(crate) fn stream_member(
        &mut self,
        entry: &ZipEntry<'_>,
        emit: &mut impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        if entry.name.len() > u16::MAX as usize {
            return Err("ZIP entry name exceeds the length limit".into());
        }
        self.headers(&entry.name, entry.method, entry.crc32, entry.uncompressed_size, entry.compressed.len());
        emit(&self.buf)?;
        emit(entry.compressed)?;
        self.sent += self.buf.len() + entry.compressed.len();
        self.buf.clear();
        Ok(())
    }

    pub(crate) fn stream_deflated(
        &mut self,
        name: &str,
        data: &[u8],
        emit: &mut impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        let body = miniz_oxide::deflate::compress_to_vec(data, 6);
        self.stream_member(
            &ZipEntry {
                name: name.to_owned(),
                method: 8,
                crc32: crc32(data),
                uncompressed_size: data.len() as u32,
                compressed: &body,
            },
            emit,
        )
    }

    fn headers(&mut self, name: &str, method: u16, crc: u32, uncompressed_size: u32, compressed_size: usize) {
        let offset = (self.sent + self.buf.len()) as u32;
        let name_bytes = name.as_bytes();
        // Local file header
        self.buf.extend_from_slice(b"PK\x03\x04");
        self.buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // flags
        self.buf.extend_from_slice(&method.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // mod time
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // mod date
        self.buf.extend_from_slice(&crc.to_le_bytes());
        self.buf.extend_from_slice(&(compressed_size as u32).to_le_bytes());
        self.buf.extend_from_slice(&uncompressed_size.to_le_bytes());
        self.buf.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
        self.buf.extend_from_slice(name_bytes);

        // Central directory header
        self.central.extend_from_slice(b"PK\x01\x02");
        self.central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        self.central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        self.central.extend_from_slice(&0u16.to_le_bytes()); // flags
        self.central.extend_from_slice(&method.to_le_bytes());
        self.central.extend_from_slice(&0u16.to_le_bytes());
        self.central.extend_from_slice(&0u16.to_le_bytes());
        self.central.extend_from_slice(&crc.to_le_bytes());
        self.central.extend_from_slice(&(compressed_size as u32).to_le_bytes());
        self.central.extend_from_slice(&uncompressed_size.to_le_bytes());
        self.central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        self.central.extend_from_slice(&0u16.to_le_bytes()); // extra
        self.central.extend_from_slice(&0u16.to_le_bytes()); // comment
        self.central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        self.central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        self.central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        self.central.extend_from_slice(&offset.to_le_bytes());
        self.central.extend_from_slice(name_bytes);
        self.count = self.count.saturating_add(1);
    }

    pub fn finish(mut self) -> Vec<u8> {
        let cd_offset = (self.sent + self.buf.len()) as u32;
        let cd_size = self.central.len() as u32;
        self.buf.extend_from_slice(&self.central);
        self.buf.extend_from_slice(b"PK\x05\x06");
        self.buf.extend_from_slice(&0u16.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes());
        self.buf.extend_from_slice(&self.count.to_le_bytes());
        self.buf.extend_from_slice(&self.count.to_le_bytes());
        self.buf.extend_from_slice(&cd_size.to_le_bytes());
        self.buf.extend_from_slice(&cd_offset.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes());
        self.buf
    }
}

/// Copies every untouched entry from `original_zip` verbatim (preserving media, styles, headers,
/// footers, manifests, and entry order) and replaces only `target_path` with `new_content`.
pub fn patch_entry(original_zip: &[u8], target_path: &str, new_content: &[u8]) -> Result<Vec<u8>, String> {
    patch_entries(original_zip, &[(target_path, new_content)])
}

/// Copies every untouched entry from `original_zip` verbatim and replaces every path in `updates`.
pub fn patch_entries(original_zip: &[u8], updates: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    if updates.iter().any(|(name, _)| name.len() > u16::MAX as usize) {
        return Err("ZIP entry name exceeds the length limit".into());
    }
    let reader = ZipReader::parse(original_zip)?;
    let mut written = vec![false; updates.len()];
    let mut writer = ZipWriter::new();
    let mut total_uncompressed: usize = 0;
    let mut entry_count: usize = 0;

    for entry in reader.entries() {
        if let Some(idx) = updates.iter().position(|(path, _)| *path == entry.name) {
            if written[idx] {
                continue;
            }
            let (path, content) = updates[idx];
            if content.len() > MAX_ENTRY_BYTES {
                return Err(format!("ZIP entry `{path}` exceeds {MAX_ENTRY_BYTES} byte limit"));
            }
            total_uncompressed = total_uncompressed.saturating_add(content.len());
            if total_uncompressed > MAX_TOTAL_DECOMPRESSED {
                return Err(String::from("archive exceeds maximum decompressed byte budget"));
            }
            writer.add_deflated(path, content);
            written[idx] = true;
            entry_count += 1;
        } else {
            let uncomp = entry.uncompressed_size as usize;
            if uncomp > MAX_ENTRY_BYTES || entry.compressed.len() > MAX_ENTRY_BYTES {
                return Err(format!("ZIP entry `{}` exceeds {MAX_ENTRY_BYTES} byte limit", entry.name));
            }
            total_uncompressed = total_uncompressed.saturating_add(uncomp);
            if total_uncompressed > MAX_TOTAL_DECOMPRESSED {
                return Err(String::from("archive exceeds maximum decompressed byte budget"));
            }
            writer.add_raw(&entry.name, entry.method, entry.crc32, entry.uncompressed_size, entry.compressed);
            entry_count += 1;
        }
    }

    for (idx, &(path, content)) in updates.iter().enumerate() {
        if !written[idx] {
            if entry_count >= MAX_ENTRIES {
                return Err(format!("archive exceeds maximum entry count ({MAX_ENTRIES})"));
            }
            if content.len() > MAX_ENTRY_BYTES {
                return Err(format!("ZIP entry `{path}` exceeds {MAX_ENTRY_BYTES} byte limit"));
            }
            total_uncompressed = total_uncompressed.saturating_add(content.len());
            if total_uncompressed > MAX_TOTAL_DECOMPRESSED {
                return Err(String::from("archive exceeds maximum decompressed byte budget"));
            }
            writer.add_deflated(path, content);
            entry_count += 1;
        }
    }

    Ok(writer.finish())
}

fn find_eocd(data: &[u8]) -> Option<usize> {
    if data.len() < 22 {
        return None;
    }
    let min = data.len().saturating_sub(22 + 65535);
    (min..=data.len() - 22).rev().find(|&i| &data[i..i + 4] == b"PK\x05\x06")
}

fn read_u16(data: &[u8], off: usize) -> Result<u16, String> {
    let s = data.get(off..off + 2).ok_or_else(|| String::from("unexpected EOF in ZIP"))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(data: &[u8], off: usize) -> Result<u32, String> {
    let s = data.get(off..off + 4).ok_or_else(|| String::from("unexpected EOF in ZIP"))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = (crc >> 8) ^ CRC32_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize];
    }
    !crc
}
