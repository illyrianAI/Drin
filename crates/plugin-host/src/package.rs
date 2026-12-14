//! `.dpx` packages: a WebAssembly module carrying its manifest (and optionally a signature) in custom sections.
//!
//! This walker runs before wasmi ever sees the bytes. It reads only section ids and sizes, with bounded counts and
//! overflow-checked LEB128 sizes, so a hostile package costs at most one linear pass over at most 8 MiB.

use std::ops::Range;

pub const MAX_PACKAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_SECTIONS: usize = 1024;
pub const MAX_SECTION_NAME: usize = 256;
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
pub const MAX_LOCALE_FONT_BYTES: usize = 4 * 1024 * 1024;
pub const LOCALE_FONT_SECTION: &str = "drin.locale-font";
pub const MANIFEST_SECTION: &str = "drin.manifest";
pub const SIGNATURE_SECTION: &str = "drin.signature";
/// Ed25519 public key (32 bytes) followed by the signature (64 bytes).
pub const SIGNATURE_BYTES: usize = 96;
const MAGIC: [u8; 8] = [0, b'a', b's', b'm', 1, 0, 0, 0];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PackageError {
    #[error("package is {0} bytes; the limit is {MAX_PACKAGE_BYTES}")]
    TooLarge(usize),
    #[error("not a WebAssembly 1.0 module")]
    NotWasm,
    #[error("package is truncated or a section size is malformed")]
    Malformed,
    #[error("package has more than {MAX_SECTIONS} sections")]
    TooManySections,
    #[error("a custom section name is not valid UTF-8 or is too long")]
    BadName,
    #[error("package has no `{MANIFEST_SECTION}` section (pack it with `extkit pack`)")]
    MissingManifest,
    #[error("package has more than one manifest")]
    DuplicateManifest,
    #[error("manifest is larger than {MAX_MANIFEST_BYTES} bytes")]
    ManifestTooLarge,
    #[error("the signature section must be the last section and appear once")]
    SignatureNotLast,
    #[error("the signature section must hold exactly {SIGNATURE_BYTES} bytes")]
    BadSignatureSection,
    #[error("one nonempty locale font within the size limit is allowed")]
    BadLocaleFont,
    #[error("section `{0}` uses the reserved `drin.` prefix")]
    Reserved(String),
}

/// One section: its byte range in the file and, for custom sections, the name and the payload after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section<'a> {
    pub id: u8,
    pub name: Option<&'a str>,
    pub range: Range<usize>,
    pub payload: Range<usize>,
}

/// The parts of a package the host relies on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package<'a> {
    pub manifest: &'a [u8],
    pub locale_font: Option<&'a [u8]>,
    pub signature: Option<Signature<'a>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature<'a> {
    pub public_key: &'a [u8],
    pub signature: &'a [u8],
    /// Every byte before the signature section: what was signed.
    pub signed: &'a [u8],
}

/// Reads an unsigned LEB128 `u32` at `*pos`, advancing it. Refuses over-long or overflowing encodings.
fn leb_u32(bytes: &[u8], pos: &mut usize) -> Result<u32, PackageError> {
    let mut value: u32 = 0;
    for i in 0..5 {
        let byte = *bytes.get(*pos).ok_or(PackageError::Malformed)?;
        *pos += 1;
        if i == 4 && byte & 0xF0 != 0 {
            return Err(PackageError::Malformed);
        }
        value |= u32::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(PackageError::Malformed)
}

fn leb_encode(mut value: usize, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// Every section of `bytes`, in order.
pub fn walk(bytes: &[u8]) -> Result<Vec<Section<'_>>, PackageError> {
    if bytes.len() > MAX_PACKAGE_BYTES {
        return Err(PackageError::TooLarge(bytes.len()));
    }
    if bytes.get(..8) != Some(&MAGIC[..]) {
        return Err(PackageError::NotWasm);
    }
    let mut sections = Vec::new();
    let mut pos = 8;
    while pos < bytes.len() {
        if sections.len() == MAX_SECTIONS {
            return Err(PackageError::TooManySections);
        }
        let start = pos;
        let id = bytes[pos];
        pos += 1;
        let size = leb_u32(bytes, &mut pos)? as usize;
        let end = pos.checked_add(size).filter(|e| *e <= bytes.len()).ok_or(PackageError::Malformed)?;
        let (name, payload) = if id == 0 {
            let mut p = pos;
            let len = leb_u32(bytes, &mut p)? as usize;
            let name_end = p.checked_add(len).filter(|e| *e <= end).ok_or(PackageError::Malformed)?;
            if len > MAX_SECTION_NAME {
                return Err(PackageError::BadName);
            }
            let name = std::str::from_utf8(&bytes[p..name_end]).map_err(|_| PackageError::BadName)?;
            (Some(name), name_end..end)
        } else {
            (None, pos..end)
        };
        sections.push(Section { id, name, range: start..end, payload });
        pos = end;
    }
    Ok(sections)
}

/// Finds the manifest and signature, enforcing: one manifest, signature last, no other reserved sections.
pub fn parse(bytes: &[u8]) -> Result<Package<'_>, PackageError> {
    let sections = walk(bytes)?;
    let mut manifest = None;
    let mut signature = None;
    let mut locale_font = None;
    for (i, s) in sections.iter().enumerate() {
        match s.name {
            Some(MANIFEST_SECTION) => {
                if manifest.replace(&bytes[s.payload.clone()]).is_some() {
                    return Err(PackageError::DuplicateManifest);
                }
            }
            Some(LOCALE_FONT_SECTION) => {
                let payload = &bytes[s.payload.clone()];
                if payload.is_empty() || payload.len() > MAX_LOCALE_FONT_BYTES || locale_font.replace(payload).is_some()
                {
                    return Err(PackageError::BadLocaleFont);
                }
            }
            Some(SIGNATURE_SECTION) => {
                if i + 1 != sections.len() {
                    return Err(PackageError::SignatureNotLast);
                }
                let sig = &bytes[s.payload.clone()];
                if sig.len() != SIGNATURE_BYTES {
                    return Err(PackageError::BadSignatureSection);
                }
                signature =
                    Some(Signature { public_key: &sig[..32], signature: &sig[32..], signed: &bytes[..s.range.start] });
            }
            Some(name) if name.starts_with("drin.") => return Err(PackageError::Reserved(name.to_owned())),
            _ => {}
        }
    }
    let manifest = manifest.ok_or(PackageError::MissingManifest)?;
    if manifest.len() > MAX_MANIFEST_BYTES {
        return Err(PackageError::ManifestTooLarge);
    }
    Ok(Package { manifest, locale_font, signature })
}

/// True when the module holds only custom sections: no code, no memory, no imports, nothing that could run.
pub fn is_data_only(bytes: &[u8]) -> Result<bool, PackageError> {
    Ok(walk(bytes)?.iter().all(|s| s.id == 0))
}

/// The smallest valid module (header only); data-only packages are built from it.
pub const EMPTY_MODULE: [u8; 8] = MAGIC;

/// Encodes one custom section.
pub fn custom_section(name: &str, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(name.len() + payload.len() + 5);
    leb_encode(name.len(), &mut body);
    body.extend_from_slice(name.as_bytes());
    body.extend_from_slice(payload);
    let mut out = vec![0u8];
    leb_encode(body.len(), &mut out);
    out.extend_from_slice(&body);
    out
}

/// Replaces Drin metadata with the supplied manifest and optional approved-font payload (unsigned).
pub fn build(module: &[u8], manifest: &[u8]) -> Result<Vec<u8>, PackageError> {
    build_with_font(module, manifest, None)
}

pub fn build_with_font(module: &[u8], manifest: &[u8], font: Option<&[u8]>) -> Result<Vec<u8>, PackageError> {
    if manifest.len() > MAX_MANIFEST_BYTES {
        return Err(PackageError::ManifestTooLarge);
    }
    let mut out = MAGIC.to_vec();
    for s in walk(module)? {
        if !s.name.is_some_and(|n| n.starts_with("drin.")) {
            out.extend_from_slice(&module[s.range]);
        }
    }
    out.extend_from_slice(&custom_section(MANIFEST_SECTION, manifest));
    if let Some(font) = font {
        if font.is_empty() || font.len() > MAX_LOCALE_FONT_BYTES {
            return Err(PackageError::BadLocaleFont);
        }
        out.extend_from_slice(&custom_section(LOCALE_FONT_SECTION, font));
    }
    if out.len() > MAX_PACKAGE_BYTES {
        return Err(PackageError::TooLarge(out.len()));
    }
    Ok(out)
}

/// The part of a package that a signature covers (everything except an existing trailing signature).
pub fn unsigned_part(bytes: &[u8]) -> Result<&[u8], PackageError> {
    Ok(match parse(bytes)?.signature {
        Some(sig) => sig.signed,
        None => bytes,
    })
}

/// Appends a signature section to an unsigned package.
pub fn append_signature(unsigned: &[u8], public_key: &[u8; 32], signature: &[u8; 64]) -> Vec<u8> {
    let mut payload = public_key.to_vec();
    payload.extend_from_slice(signature);
    let mut out = unsigned.to_vec();
    out.extend_from_slice(&custom_section(SIGNATURE_SECTION, &payload));
    out
}

#[cfg(test)]
#[path = "package_tests.rs"]
mod tests;
