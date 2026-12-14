//! Pure-Rust PDF Standard Security Handler decryption (ISO 32000-1 §7.6.3).
//!
//! Supports permissions-only (empty user password) PDFs encrypted with Standard
//! Security Handler V1/V2/V4 (R2/R3/R4: RC4-40, RC4-128, and AES-128-CBC `/AESV2`).
//! Password-protected PDFs (requiring a non-empty user password) and unsupported
//! handlers/revisions (e.g. V5/R5/R6) are rejected cleanly.

use std::borrow::Cow;
use std::collections::HashMap;

use super::pdf_parser::{dict_value_slice, find_dict_end, is_delim_or_ws, is_type_dict, parse_literal_bytes, PdfObj};

mod primitives;
use primitives::{aes128_cbc_decrypt, md5, rc4};

const ERR_UNSUPPORTED: &str = "encrypted or password-protected PDFs are not supported";

/// ISO 32000-1 §7.6.3.3 standard 32-byte password padding string.
const PDF_PADDING: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08, 0x2E, 0x2E, 0x00,
    0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cipher {
    Identity,
    Rc4,
    Aes128,
}

#[derive(Debug, Clone)]
pub(crate) struct PdfCrypto {
    file_key: Vec<u8>,
    str_cipher: Cipher,
    stm_cipher: Cipher,
    encrypt_metadata: bool,
}

impl PdfCrypto {
    /// Parses a Standard Security Handler `/Encrypt` dictionary and verifies that
    /// the document opens with the empty user password (permissions-only protection).
    pub(crate) fn from_encrypt_dict(enc_dict: &[u8], file_id: &[u8]) -> Result<Self, String> {
        if extract_name(enc_dict, b"/Filter") != Some(b"/Standard".as_slice()) {
            return Err(String::from(ERR_UNSUPPORTED));
        }

        let v = dict_i32(enc_dict, b"/V").unwrap_or(0);
        let r = dict_i32(enc_dict, b"/R").unwrap_or(0);
        if !matches!((v, r), (1, 2) | (2, 2 | 3) | (4, 4)) {
            return Err(String::from(ERR_UNSUPPORTED));
        }

        let o_bytes = extract_dict_raw_bytes(enc_dict, b"/O").ok_or_else(|| String::from(ERR_UNSUPPORTED))?;
        let u_bytes = extract_dict_raw_bytes(enc_dict, b"/U").ok_or_else(|| String::from(ERR_UNSUPPORTED))?;
        if o_bytes.len() < 32 || u_bytes.len() < 32 {
            return Err(String::from(ERR_UNSUPPORTED));
        }
        let p = dict_i32(enc_dict, b"/P").ok_or_else(|| String::from(ERR_UNSUPPORTED))?;
        let encrypt_metadata = dict_bool(enc_dict, b"/EncryptMetadata").unwrap_or(true);

        let mut key_bits = dict_i32(enc_dict, b"/Length").unwrap_or(if v == 1 { 40 } else { 128 });
        let (str_cipher, stm_cipher) = if v == 4 {
            let stm_name = extract_name(enc_dict, b"/StmF").unwrap_or(b"/Identity");
            let str_name = extract_name(enc_dict, b"/StrF").unwrap_or(b"/Identity");
            let (stm_c, stm_len) = resolve_crypt_filter(enc_dict, stm_name)?;
            let (str_c, str_len) = resolve_crypt_filter(enc_dict, str_name)?;
            if let Some(len) = stm_len.or(str_len) {
                key_bits = if len <= 32 { len * 8 } else { len };
            }
            (str_c, stm_c)
        } else {
            (Cipher::Rc4, Cipher::Rc4)
        };

        if !(40..=128).contains(&key_bits) || key_bits % 8 != 0 {
            return Err(String::from(ERR_UNSUPPORTED));
        }
        let key_len = (key_bits / 8) as usize;

        // Algorithm 2 (ISO 32000-1 §7.6.3.3): compute file encryption key for empty user password.
        let mut seed = Vec::with_capacity(32 + 32 + 4 + file_id.len() + 4);
        seed.extend_from_slice(&PDF_PADDING);
        seed.extend_from_slice(&o_bytes[..32]);
        seed.extend_from_slice(&p.to_le_bytes());
        seed.extend_from_slice(file_id);
        if r >= 4 && !encrypt_metadata {
            seed.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
        }
        let mut digest = md5(&seed);
        if r >= 3 {
            for _ in 0..50 {
                digest = md5(&digest[..key_len]);
            }
        }
        let file_key = digest[..key_len].to_vec();

        // Algorithm 6 (ISO 32000-1 §7.6.3.4): verify empty user password against /U.
        let valid = if r == 2 {
            rc4(&file_key, &PDF_PADDING) == u_bytes[..32]
        } else {
            let mut u_seed = Vec::with_capacity(32 + file_id.len());
            u_seed.extend_from_slice(&PDF_PADDING);
            u_seed.extend_from_slice(file_id);
            let mut check = rc4(&file_key, &md5(&u_seed));
            for i in 1u8..=19 {
                let iter_key: Vec<u8> = file_key.iter().map(|&b| b ^ i).collect();
                check = rc4(&iter_key, &check);
            }
            check.as_slice() == &u_bytes[..16]
        };

        if !valid {
            return Err(String::from(ERR_UNSUPPORTED));
        }

        Ok(Self { file_key, str_cipher, stm_cipher, encrypt_metadata })
    }

    /// Decrypts a single indirect object in-place (stream and dictionary/value strings).
    /// Skips the `/Encrypt` object itself and any `/Type /XRef` stream.
    pub(crate) fn decrypt_single_object(
        &self,
        obj_num: u32,
        gen_num: u16,
        encrypt_obj_id: Option<u32>,
        obj: &mut PdfObj<'_>,
    ) {
        if encrypt_obj_id == Some(obj_num) || is_type_dict(&obj.dict, b"/XRef") {
            return;
        }
        if let Some(stream) = obj.stream.as_ref() {
            let skip_meta = !self.encrypt_metadata && is_type_dict(&obj.dict, b"/Metadata");
            let skip_identity = stream_has_identity_crypt_filter(&obj.dict);
            if !skip_meta && !skip_identity && self.stm_cipher != Cipher::Identity {
                if let Some(plain) = self.decrypt_bytes(stream, obj_num, gen_num, self.stm_cipher) {
                    obj.stream = Some(Cow::Owned(plain));
                }
            }
        }
        if self.str_cipher != Cipher::Identity && has_string_delimiter(&obj.dict) {
            let rewritten = self.decrypt_dict_strings(&obj.dict, obj_num, gen_num);
            obj.dict = Cow::Owned(rewritten);
        }
    }

    /// Decrypts all indirect objects in-place (streams and dictionary/value strings).
    /// Skips the `/Encrypt` object itself and any `/Type /XRef` stream.
    pub(crate) fn decrypt_objects(
        &self,
        objects: &mut HashMap<u32, PdfObj<'_>>,
        generations: &HashMap<u32, u16>,
        encrypt_obj_id: Option<u32>,
    ) {
        for (&obj_num, obj) in objects.iter_mut() {
            let gen_num = generations.get(&obj_num).copied().unwrap_or(0);
            self.decrypt_single_object(obj_num, gen_num, encrypt_obj_id, obj);
        }
    }

    fn object_key(&self, obj_num: u32, gen_num: u16, cipher: Cipher) -> Vec<u8> {
        let mut buf = Vec::with_capacity(self.file_key.len() + 9);
        buf.extend_from_slice(&self.file_key);
        let obj_le = obj_num.to_le_bytes();
        buf.extend_from_slice(&obj_le[..3]);
        let gen_le = gen_num.to_le_bytes();
        buf.extend_from_slice(&gen_le[..2]);
        if cipher == Cipher::Aes128 {
            buf.extend_from_slice(b"sAlT");
        }
        let digest = md5(&buf);
        let out_len = (self.file_key.len() + 5).min(16);
        digest[..out_len].to_vec()
    }

    fn decrypt_bytes(&self, data: &[u8], obj_num: u32, gen_num: u16, cipher: Cipher) -> Option<Vec<u8>> {
        match cipher {
            Cipher::Identity => Some(data.to_vec()),
            Cipher::Rc4 => {
                let key = self.object_key(obj_num, gen_num, Cipher::Rc4);
                Some(rc4(&key, data))
            }
            Cipher::Aes128 => {
                let key_vec = self.object_key(obj_num, gen_num, Cipher::Aes128);
                let key: [u8; 16] = key_vec.try_into().ok()?;
                aes128_cbc_decrypt(&key, data)
            }
        }
    }

    fn decrypt_dict_strings(&self, dict: &[u8], obj_num: u32, gen_num: u16) -> Vec<u8> {
        let mut out = Vec::with_capacity(dict.len());
        let mut i = 0;
        while i < dict.len() {
            match dict[i] {
                b'%' => {
                    while i < dict.len() && dict[i] != b'\n' && dict[i] != b'\r' {
                        out.push(dict[i]);
                        i += 1;
                    }
                }
                b'(' => {
                    let (raw, consumed) = parse_literal_bytes(&dict[i..]);
                    if consumed == 0 {
                        out.push(b'(');
                        i += 1;
                    } else {
                        let plain = self.decrypt_bytes(&raw, obj_num, gen_num, self.str_cipher).unwrap_or(raw);
                        push_escaped_literal(&mut out, &plain);
                        i += consumed;
                    }
                }
                b'<' if dict.get(i + 1) == Some(&b'<') => {
                    out.extend_from_slice(b"<<");
                    i += 2;
                }
                b'>' if dict.get(i + 1) == Some(&b'>') => {
                    out.extend_from_slice(b">>");
                    i += 2;
                }
                b'<' => {
                    if let Some(rel_end) = dict[i + 1..].iter().position(|&b| b == b'>') {
                        let raw = decode_hex_bytes(&dict[i + 1..i + 1 + rel_end]);
                        let plain = self.decrypt_bytes(&raw, obj_num, gen_num, self.str_cipher).unwrap_or(raw);
                        push_escaped_literal(&mut out, &plain);
                        i += rel_end + 2;
                    } else {
                        out.push(b'<');
                        i += 1;
                    }
                }
                b => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        out
    }
}

/// Extracts the first file identifier byte string from a trailer `/ID [ <...> <...> ]` entry.
pub(crate) fn extract_trailer_file_id(trailer: &[u8]) -> Option<Vec<u8>> {
    let val = dict_value_slice(trailer, b"/ID")?;
    let rest = val.strip_prefix(b"[")?;
    let trimmed = skip_ws(rest);
    if trimmed.starts_with(b"(") {
        let (bytes, consumed) = parse_literal_bytes(trimmed);
        return (consumed > 0).then_some(bytes);
    }
    if trimmed.starts_with(b"<") && !trimmed.starts_with(b"<<") {
        let end = trimmed[1..].iter().position(|&b| b == b'>')?;
        return Some(decode_hex_bytes(&trimmed[1..1 + end]));
    }
    None
}

fn resolve_crypt_filter(enc_dict: &[u8], filter_name: &[u8]) -> Result<(Cipher, Option<i32>), String> {
    if filter_name == b"/Identity" {
        return Ok((Cipher::Identity, None));
    }
    let cf_val = dict_value_slice(enc_dict, b"/CF").ok_or_else(|| String::from(ERR_UNSUPPORTED))?;
    let cf_end = find_dict_end(cf_val, 0).ok_or_else(|| String::from(ERR_UNSUPPORTED))?;
    let cf_dict = &cf_val[..cf_end];

    let entry_val = dict_value_slice(cf_dict, filter_name).ok_or_else(|| String::from(ERR_UNSUPPORTED))?;
    let entry_end = find_dict_end(entry_val, 0).ok_or_else(|| String::from(ERR_UNSUPPORTED))?;
    let entry_dict = &entry_val[..entry_end];

    let cfm = extract_name(entry_dict, b"/CFM").unwrap_or(b"/None");
    let cipher = match cfm {
        b"/None" => Cipher::Identity,
        b"/V2" => Cipher::Rc4,
        b"/AESV2" => Cipher::Aes128,
        _ => return Err(String::from(ERR_UNSUPPORTED)),
    };
    let len = dict_i32(entry_dict, b"/Length");
    Ok((cipher, len))
}

fn stream_has_identity_crypt_filter(dict: &[u8]) -> bool {
    let Some(f) = dict_value_slice(dict, b"/Filter") else { return false };
    if !f.starts_with(b"/Crypt") {
        return false;
    }
    let Some(dp) = dict_value_slice(dict, b"/DecodeParms") else { return true };
    let Some(end) = find_dict_end(dp, 0) else { return false };
    extract_name(&dp[..end], b"/Name").is_none_or(|n| n == b"/Identity")
}

fn has_string_delimiter(dict: &[u8]) -> bool {
    let mut i = 0;
    while i < dict.len() {
        match dict[i] {
            b'(' => return true,
            b'<' if dict.get(i + 1) == Some(&b'<') => i += 2,
            b'<' => return true,
            _ => i += 1,
        }
    }
    false
}

fn push_escaped_literal(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'(');
    for &b in bytes {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'(' => out.extend_from_slice(b"\\("),
            b')' => out.extend_from_slice(b"\\)"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\n' => out.extend_from_slice(b"\\n"),
            _ => out.push(b),
        }
    }
    out.push(b')');
}

fn extract_name<'a>(dict: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let val = dict_value_slice(dict, key)?;
    if !val.starts_with(b"/") {
        return None;
    }
    let end = val[1..].iter().position(|&b| is_delim_or_ws(b)).map_or(val.len(), |p| p + 1);
    Some(&val[..end])
}

fn dict_i32(dict: &[u8], key: &[u8]) -> Option<i32> {
    let val = dict_value_slice(dict, key)?;
    let mut i = 0;
    if val.first() == Some(&b'-') || val.first() == Some(&b'+') {
        i += 1;
    }
    let digit_start = i;
    while i < val.len() && val[i].is_ascii_digit() {
        i += 1;
    }
    if i == digit_start {
        return None;
    }
    std::str::from_utf8(&val[..i]).ok()?.parse().ok()
}

fn dict_bool(dict: &[u8], key: &[u8]) -> Option<bool> {
    let val = dict_value_slice(dict, key)?;
    if val.starts_with(b"true") && val.get(4).is_none_or(|&b| is_delim_or_ws(b)) {
        return Some(true);
    }
    if val.starts_with(b"false") && val.get(5).is_none_or(|&b| is_delim_or_ws(b)) {
        return Some(false);
    }
    None
}

fn extract_dict_raw_bytes(dict: &[u8], key: &[u8]) -> Option<Vec<u8>> {
    let val = dict_value_slice(dict, key)?;
    if val.starts_with(b"(") {
        let (bytes, consumed) = parse_literal_bytes(val);
        return (consumed > 0).then_some(bytes);
    }
    if val.starts_with(b"<") && !val.starts_with(b"<<") {
        let end = val[1..].iter().position(|&b| b == b'>')?;
        return Some(decode_hex_bytes(&val[1..1 + end]));
    }
    None
}

fn decode_hex_bytes(hex: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hex.len() / 2);
    let mut hi: Option<u8> = None;
    for &b in hex {
        let nib = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => continue,
        };
        if let Some(h) = hi.take() {
            out.push((h << 4) | nib);
        } else {
            hi = Some(nib);
        }
    }
    if let Some(h) = hi {
        out.push(h << 4);
    }
    out
}

fn skip_ws(mut s: &[u8]) -> &[u8] {
    while let Some(&b) = s.first() {
        if b.is_ascii_whitespace() {
            s = &s[1..];
        } else {
            break;
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use primitives::aes128_cbc_encrypt;

    #[test]
    fn aes128_v4_r4_empty_user_password_round_trip() {
        let file_id = decode_hex_bytes(b"6f3828468f64a8647308c37f0631efdb");
        let o_bytes = [0x42u8; 32];
        let p: i32 = -1340;

        // Derive expected file key for empty user password (R4, 128-bit).
        let mut seed = Vec::new();
        seed.extend_from_slice(&PDF_PADDING);
        seed.extend_from_slice(&o_bytes);
        seed.extend_from_slice(&p.to_le_bytes());
        seed.extend_from_slice(&file_id);
        let mut digest = md5(&seed);
        for _ in 0..50 {
            digest = md5(&digest);
        }
        let file_key = digest.to_vec();

        // Compute /U (Algorithm 5).
        let mut u_seed = Vec::new();
        u_seed.extend_from_slice(&PDF_PADDING);
        u_seed.extend_from_slice(&file_id);
        let mut u_hash = rc4(&file_key, &md5(&u_seed));
        for i in 1u8..=19 {
            let iter_key: Vec<u8> = file_key.iter().map(|&b| b ^ i).collect();
            u_hash = rc4(&iter_key, &u_hash);
        }
        let mut u_bytes = [0u8; 32];
        u_bytes[..16].copy_from_slice(&u_hash);

        let to_hex = |bs: &[u8]| bs.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let enc_dict = format!(
            "<< /Filter /Standard /V 4 /R 4 /Length 128 /P {p} /O <{}> /U <{}> /StrF /StdCF /StmF /StdCF /CF << /StdCF << /Length 16 /CFM /AESV2 >> >> >>",
            to_hex(&o_bytes),
            to_hex(&u_bytes),
        );

        let crypto = PdfCrypto::from_encrypt_dict(enc_dict.as_bytes(), &file_id).expect("empty password decrypts");
        let obj_key: [u8; 16] = crypto.object_key(7, 0, Cipher::Aes128).try_into().unwrap();
        let iv = [0x11u8; 16];
        let encrypted_stream = aes128_cbc_encrypt(&obj_key, &iv, b"BT (Hello) Tj ET");
        let encrypted_title = aes128_cbc_encrypt(&obj_key, &iv, b"Encrypted Title (v1)");

        let mut objs = HashMap::new();
        objs.insert(
            7,
            PdfObj {
                dict: Cow::Owned(format!("<< /Title <{}> >>", to_hex(&encrypted_title)).into_bytes()),
                stream: Some(Cow::Owned(encrypted_stream)),
            },
        );
        crypto.decrypt_objects(&mut objs, &HashMap::new(), None);

        assert_eq!(objs[&7].stream.as_deref(), Some(b"BT (Hello) Tj ET".as_slice()));
        let dict_str = String::from_utf8(objs[&7].dict.to_vec()).unwrap();
        assert!(dict_str.contains("(Encrypted Title \\(v1\\))"), "got: {dict_str}");
    }

    #[test]
    fn non_empty_user_password_is_rejected() {
        let enc_dict = b"<< /Filter /Standard /V 4 /R 4 /Length 128 /P -4 /O <0000000000000000000000000000000000000000000000000000000000000000> /U <ffffffffffffffffffffffffffffffff00000000000000000000000000000000> /StrF /StdCF /StmF /StdCF /CF << /StdCF << /Length 16 /CFM /AESV2 >> >> >>";
        let err = PdfCrypto::from_encrypt_dict(enc_dict, b"1234567890abcdef").unwrap_err();
        assert!(err.contains("encrypted"), "got: {err}");
    }

    #[test]
    fn full_encrypted_pdf_decodes_and_blocks_incremental_save() {
        let file_id = decode_hex_bytes(b"0123456789abcdef0123456789abcdef");
        let o_bytes = [0x33u8; 32];
        let p: i32 = -4;

        let mut seed = Vec::new();
        seed.extend_from_slice(&PDF_PADDING);
        seed.extend_from_slice(&o_bytes);
        seed.extend_from_slice(&p.to_le_bytes());
        seed.extend_from_slice(&file_id);
        let mut digest = md5(&seed);
        for _ in 0..50 {
            digest = md5(&digest);
        }
        let file_key = digest.to_vec();

        let mut u_seed = Vec::new();
        u_seed.extend_from_slice(&PDF_PADDING);
        u_seed.extend_from_slice(&file_id);
        let mut u_hash = rc4(&file_key, &md5(&u_seed));
        for i in 1u8..=19 {
            let iter_key: Vec<u8> = file_key.iter().map(|&b| b ^ i).collect();
            u_hash = rc4(&iter_key, &u_hash);
        }
        let mut u_bytes = [0u8; 32];
        u_bytes[..16].copy_from_slice(&u_hash);

        let to_hex = |bs: &[u8]| bs.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let enc_dict = format!(
            "<< /Filter /Standard /V 4 /R 4 /Length 128 /P {p} /O <{}> /U <{}> /StrF /StdCF /StmF /StdCF /CF << /StdCF << /Length 16 /CFM /AESV2 >> >> >>",
            to_hex(&o_bytes),
            to_hex(&u_bytes),
        );
        let crypto = PdfCrypto::from_encrypt_dict(enc_dict.as_bytes(), &file_id).unwrap();

        let stream_key: [u8; 16] = crypto.object_key(4, 0, Cipher::Aes128).try_into().unwrap();
        let enc_stream =
            aes128_cbc_encrypt(&stream_key, &[0x22; 16], b"BT /F1 12 Tf 50 700 Td (Permissions Only PDF) Tj ET");
        let info_key: [u8; 16] = crypto.object_key(5, 0, Cipher::Aes128).try_into().unwrap();
        let enc_title = aes128_cbc_encrypt(&info_key, &[0x44; 16], b"Protected Slide Deck");

        let mut pdf = Vec::from(&b"%PDF-1.7\n"[..]);
        let mut offs = vec![0usize];
        let mut push_obj = |id: u32, body: &[u8]| {
            offs.push(pdf.len());
            pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            pdf.extend_from_slice(body);
            pdf.extend_from_slice(b"\nendobj\n");
        };
        push_obj(1, b"<< /Type /Catalog /Pages 2 0 R >>");
        push_obj(2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        push_obj(3, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>");
        let mut obj4 = format!("<< /Length {} >>\nstream\n", enc_stream.len()).into_bytes();
        obj4.extend_from_slice(&enc_stream);
        obj4.extend_from_slice(b"\nendstream");
        push_obj(4, &obj4);
        push_obj(5, format!("<< /Title <{}> >>", to_hex(&enc_title)).as_bytes());
        push_obj(6, enc_dict.as_bytes());

        let xref_off = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offs.len()).as_bytes());
        for &o in &offs[1..] {
            pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R /Info 5 0 R /Encrypt 6 0 R /ID [<{}> <{}>] >>\nstartxref\n{xref_off}\n%%EOF\n",
                offs.len(),
                to_hex(&file_id),
                to_hex(&file_id),
            )
            .as_bytes(),
        );

        let mut doc = crate::pdf_doc::decode_pdf_document(&pdf).expect("decode encrypted pdf");
        assert_eq!(doc.title.as_deref(), Some("Protected Slide Deck"));
        assert!(doc.to_markdown().contains("Permissions Only PDF"));

        // Attempting to save edits back into an encrypted PDF must fail cleanly.
        doc.pages_modified = true;
        let err = crate::pdf_incremental::incremental_update(&doc, &pdf).unwrap_err();
        assert!(err.contains("encrypted"), "got: {err}");
    }
}
