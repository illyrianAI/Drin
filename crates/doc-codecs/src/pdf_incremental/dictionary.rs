//! Patch dictionary values as raw bytes. Keep key recognition in sync with
//! the reader so names inside arrays, strings and comments are never edited.
use super::{parser, HashMap, PdfObj};
const UNSAFE: &str = "Cannot safely update this PDF dictionary. The original is unchanged.";

pub(super) fn replace_or_insert_key(dict: &[u8], key: &[u8], value: &str) -> Result<Vec<u8>, String> {
    replace_raw(dict, key, value.as_bytes())
}

pub(super) fn replace_raw(dict: &[u8], key: &[u8], value: &[u8]) -> Result<Vec<u8>, String> {
    let dict = parser::skip_trivia(dict);
    let end = parser::find_dict_end(dict, 0).ok_or(UNSAFE)?;
    let dict = &dict[..end];
    let mut out = Vec::with_capacity(dict.len() + key.len() + value.len() + 4);
    if let Some(old) = parser::dict_value_slice(dict, key) {
        let n = value_len(old).ok_or(UNSAFE)?;
        let tail = old.get(n..).ok_or(UNSAFE)?;
        let rest = parser::skip_trivia(tail);
        if !rest.starts_with(b"/") && !rest.starts_with(b">>") {
            return Err(UNSAFE.into());
        }
        out.extend_from_slice(&dict[..dict.len() - old.len()]);
        out.extend_from_slice(value);
        out.push(b' ');
        out.extend_from_slice(tail);
    } else {
        out.extend_from_slice(&dict[..end - 2]);
        out.push(b' ');
        out.extend_from_slice(key);
        out.push(b' ');
        out.extend_from_slice(value);
        out.extend_from_slice(b" >>");
    }
    Ok(out)
}

fn value_len(data: &[u8]) -> Option<usize> {
    match *data.first()? {
        b'<' if data.starts_with(b"<<") => parser::find_dict_end(data, 0),
        b'<' => Some(data.iter().position(|&b| b == b'>')? + 1),
        b'(' => Some(parser::parse_literal_bytes(data).1),
        b'[' => {
            let mut depth = 1usize;
            let mut i = 1;
            while i < data.len() {
                match data[i] {
                    b'(' | b'<' => i += value_len(&data[i..])?,
                    b'%' => i = data.len() - parser::skip_trivia(&data[i..]).len(),
                    b'[' => {
                        depth += 1;
                        i += 1;
                    }
                    b']' => {
                        depth -= 1;
                        i += 1;
                        if depth == 0 {
                            return Some(i);
                        }
                    }
                    _ => i += 1,
                }
            }
            None
        }
        b'/' => Some(1 + data[1..].iter().take_while(|b| !parser::is_delim_or_ws(**b)).count()),
        _ => {
            if let Some((_, n)) = crate::pdf_extract::parse_ref_prefix(data) {
                return Some(n);
            }
            let n = data.iter().take_while(|b| !parser::is_delim_or_ws(**b)).count();
            (n > 0).then_some(n)
        }
    }
}

pub(super) fn value<'a>(dict: &'a [u8], key: &[u8]) -> Result<Option<&'a [u8]>, String> {
    let Some(start) = parser::dict_value_slice(dict, key) else { return Ok(None) };
    Ok(Some(&start[..value_len(start).ok_or(UNSAFE)?]))
}

// Preserve array entries verbatim, including generations and comments.
// An indirect /Contents may be either a stream or an array of streams.
pub(super) fn append_refs(
    dict: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    key: &[u8],
    ids: &[u32],
) -> Result<Vec<u8>, String> {
    let mut arr = vec![b'['];
    if let Some(mut raw) = value(dict, key)?.filter(|v| *v != b"null") {
        if let Some((id, _)) = crate::pdf_extract::parse_ref_prefix(raw) {
            let obj = objects.get(&id).ok_or(UNSAFE)?;
            if obj.stream.is_some() && key == b"/Contents" {
                arr.extend_from_slice(raw);
                raw = b"[]";
            } else {
                let bytes = parser::skip_trivia(&obj.dict);
                raw = &bytes[..value_len(bytes).ok_or(UNSAFE)?];
            }
        }
        let inside = raw.strip_prefix(b"[").and_then(|v| v.strip_suffix(b"]")).ok_or(UNSAFE)?;
        arr.extend_from_slice(inside);
    }
    for id in ids {
        arr.extend_from_slice(format!(" {id} 0 R").as_bytes());
    }
    arr.push(b']');
    replace_raw(dict, key, &arr)
}

// A moved page must retain the nearest inherited attribute from its old tree.
pub(super) fn reparent(
    page: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    root: u32,
    xref: &parser::UpdateXref,
) -> Result<Vec<u8>, String> {
    let mut dict = page.to_vec();
    let mut parent = parser::dict_ref(page, b"/Parent");
    for _ in 0..64 {
        let Some(id) = parent.filter(|&id| id != root) else { break };
        let node = objects.get(&id).ok_or(UNSAFE)?;
        for key in [b"/MediaBox".as_slice(), b"/CropBox", b"/Rotate", b"/Resources"] {
            if !parser::dict_has_key(&dict, key) {
                if let Some(raw) = value(&node.dict, key)? {
                    dict = replace_raw(&dict, key, raw)?;
                }
            }
        }
        parent = parser::dict_ref(&node.dict, b"/Parent");
    }
    if parent != Some(root) {
        return Err(UNSAFE.into());
    }
    replace_or_insert_key(&dict, b"/Parent", &xref.reference(root))
}

pub(super) fn merge_subdict_entries(
    res: &[u8],
    objects: &HashMap<u32, PdfObj<'_>>,
    key: &[u8],
    entries: &[String],
) -> Result<Vec<u8>, String> {
    let sub = match value(res, key)? {
        None | Some(b"null") => b"<< >>".as_slice(),
        Some(raw) if raw.starts_with(b"<<") => raw,
        Some(raw) => {
            let (id, _) = crate::pdf_extract::parse_ref_prefix(raw).ok_or(UNSAFE)?;
            parser::skip_trivia(&objects.get(&id).ok_or(UNSAFE)?.dict)
        }
    };
    let end = parser::find_dict_end(sub, 0).ok_or(UNSAFE)?;
    let mut merged = sub[..end - 2].to_vec();
    for entry in entries {
        let (name, _) = entry.split_once(' ').ok_or(UNSAFE)?;
        if parser::dict_has_key(sub, name.as_bytes()) {
            return Err("PDF resource name conflict. The original is unchanged.".into());
        }
        merged.push(b' ');
        merged.extend_from_slice(entry.as_bytes());
    }
    merged.extend_from_slice(b" >>");
    replace_raw(res, key, &merged)
}
