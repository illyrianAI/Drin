//! Edits can change both the formula set and the values feeding other sheets.
//! Drop the optional calculation chain as a unit and ask the reader to recalculate.
use super::{attribute_value, tag_span, xml, Event, ZipReader, INVALID};

pub(super) const CHAIN: &str = "xl/calcChain.xml";
const WORKBOOK: &str = "xl/workbook.xml";
const RELS: &str = "xl/_rels/workbook.xml.rels";
const TYPES: &str = "[Content_Types].xml";

// The append pass may already have edited these same parts. Unchanged members
// still stream from the original archive without a second compression pass.
pub(super) fn update(
    reader: &mut ZipReader<'_>,
    part: &str,
    has_chain: bool,
    appended: Option<String>,
) -> Result<Option<String>, String> {
    if !(matches!(part, WORKBOOK | RELS) || has_chain && part == TYPES) {
        return Ok(appended);
    }
    let modified = appended.is_some();
    let text = match appended {
        Some(text) => text,
        None => String::from_utf8(reader.read_entry(part)?.ok_or(INVALID)?).map_err(|_| INVALID)?,
    };
    if part == RELS && !has_chain {
        // Do not silently preserve a calculation chain stored at a custom path.
        for token in xml::tokenize(&text) {
            if let Event::Start { name, attrs, .. } = token {
                if chain_reference(part, split_name(name).1, &attrs)? {
                    return Err(INVALID.into());
                }
            }
        }
        return Ok(modified.then_some(text));
    }
    rewrite(part, text).map(Some)
}

fn chain_reference(part: &str, name: &str, attrs: &[(&str, String)]) -> Result<bool, String> {
    let (path, kind, suffix) = match (part, name) {
        (RELS, "Relationship") => {
            if xml::attr(attrs, "TargetMode") == Some("External") {
                return Ok(false);
            }
            ("Target", "Type", "/calcChain")
        }
        (TYPES, "Override") => ("PartName", "ContentType", ".calcChain+xml"),
        _ => return Ok(false),
    };
    let target = xml::attr(attrs, path).unwrap_or_default();
    let points_to_chain = if part == RELS {
        matches!(target, "calcChain.xml" | "./calcChain.xml" | "/xl/calcChain.xml")
    } else {
        target == "/xl/calcChain.xml"
    };
    // A conflicting type or alternate internal target needs full OPC path resolution.
    if xml::attr(attrs, kind).is_some_and(|value| value.ends_with(suffix) != points_to_chain) {
        return Err(INVALID.into());
    }
    Ok(points_to_chain)
}

fn split_name(name: &str) -> (&str, &str) {
    name.rsplit_once(':').map_or(("", name), |(prefix, local)| (&name[..=prefix.len()], local))
}

// Apply at most one change per part. Ignore similarly named extension elements,
// text and comments. Keep workbook calculation mode and other properties intact.
fn rewrite(part: &str, mut text: String) -> Result<String, String> {
    let root = match part {
        WORKBOOK => "workbook",
        RELS => "Relationships",
        TYPES => "Types",
        _ => return Err(INVALID.into()),
    };
    let mut depth = 0usize;
    let mut prefix = "";
    let mut edit = None;
    let mut insert = None;
    let mut has_xml_default = false;
    let mut closed = false;
    let mut tokens = xml::tokenize(&text);
    while let Some(event) = tokens.next() {
        match event {
            Event::Start { name, attrs, empty } => {
                let (ns, local) = split_name(name);
                if depth == 0 {
                    if closed || empty || local != root {
                        return Err(INVALID.into());
                    }
                    prefix = ns;
                } else if depth == 1 {
                    if part == WORKBOOK {
                        match local {
                            "calcPr" => {
                                if ns != prefix || edit.is_some() {
                                    return Err(INVALID.into());
                                }
                                let span = tag_span(&text, name)?;
                                let value = attribute_value(&text, span.clone(), &attrs, "fullCalcOnLoad")?;
                                edit = Some(match value {
                                    Some(value) => (value, "1"),
                                    None => {
                                        let tail = text
                                            .get(span.clone())
                                            .and_then(|s| s.strip_prefix('<'))
                                            .and_then(|s| s.strip_prefix(name))
                                            .ok_or(INVALID)?;
                                        let at = span.end - tail.len();
                                        (at..at, r#" fullCalcOnLoad="1""#)
                                    }
                                });
                            }
                            "sheets" | "functionGroups" | "externalReferences" | "definedNames"
                                if ns == prefix && empty =>
                            {
                                insert = Some(tag_span(&text, name)?.end);
                            }
                            _ => {}
                        }
                    } else if part == TYPES
                        && ns == prefix
                        && local == "Default"
                        && xml::attr(&attrs, "Extension").is_some_and(|e| e.eq_ignore_ascii_case("xml"))
                    {
                        has_xml_default = true;
                    } else if chain_reference(part, local, &attrs)? {
                        if ns != prefix || edit.is_some() {
                            return Err(INVALID.into());
                        }
                        let mut span = tag_span(&text, name)?;
                        if !empty {
                            match tokens.find(|ev| !matches!(ev, Event::Text(s) if s.trim().is_empty())) {
                                Some(Event::End(end)) if name == end => span.end = tag_span(&text, end)?.end,
                                _ => return Err(INVALID.into()),
                            }
                        }
                        edit = Some((span, ""));
                        continue;
                    }
                }
                if !empty {
                    depth += 1;
                }
            }
            Event::End(name) => {
                depth = depth.checked_sub(1).ok_or(INVALID)?;
                let (ns, local) = split_name(name);
                if depth == 0 {
                    if ns != prefix || local != root {
                        return Err(INVALID.into());
                    }
                    closed = true;
                } else if depth == 1
                    && part == WORKBOOK
                    && ns == prefix
                    && matches!(local, "sheets" | "functionGroups" | "externalReferences" | "definedNames")
                {
                    insert = Some(tag_span(&text, name)?.end);
                }
            }
            _ => {}
        }
    }
    if !closed {
        return Err(INVALID.into());
    }
    if let Some((range, replacement)) = edit {
        text.replace_range(range, replacement);
    } else if part == WORKBOOK {
        let child = format!(r#"<{prefix}calcPr fullCalcOnLoad="1"/>"#);
        text.insert_str(insert.ok_or(INVALID)?, &child);
    } else if part == TYPES && has_xml_default {
        // `xl/calcChain.xml` was covered only by `<Default Extension="xml"/>`; no `<Override>` to strip.
    } else {
        // Never omit the part while leaving an unrecognised reference behind.
        return Err(INVALID.into());
    }
    Ok(text)
}
