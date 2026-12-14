//! Append new worksheets without re-creating the existing package or its relationships.
use super::{tag_span, xml, Event, Workbook, ZipReader, INVALID};
use crate::xlsx_workbook::{build_sheet_data_xml, MAX_SHEETS};
use std::collections::BTreeMap;

fn read(reader: &mut ZipReader<'_>, part: &str) -> Result<String, String> {
    String::from_utf8(reader.read_entry(part)?.ok_or(INVALID)?).map_err(|_| INVALID.to_owned())
}

fn append(original: &mut String, element: &str, children: &str) -> Result<(), String> {
    let end = xml::tokenize(original)
        .find_map(|ev| match ev {
            Event::End(name) if name == element => Some(name),
            _ => None,
        })
        .ok_or(INVALID)?;
    let at = tag_span(original, end)?.start;
    original.insert_str(at, children);
    Ok(())
}

pub(super) fn prepare(reader: &mut ZipReader<'_>, wb: &Workbook) -> Result<BTreeMap<String, String>, String> {
    let mut updates = BTreeMap::new();
    let Some(first) = wb.sheets.iter().position(|s| !s.from_archive) else { return Ok(updates) };
    if wb.sheets.len() > MAX_SHEETS || wb.sheets[first..].iter().any(|s| s.from_archive) {
        return Err(INVALID.into());
    }
    let mut meta = read(reader, "xl/workbook.xml")?;
    let mut rels = read(reader, "xl/_rels/workbook.xml.rels")?;
    let mut content = read(reader, "[Content_Types].xml")?;
    let existing: std::collections::HashSet<_> = reader.entry_names().collect();
    let relation_ids: std::collections::HashSet<_> = xml::tokenize(&rels)
        .filter_map(|ev| match ev {
            Event::Start { name: "Relationship", attrs, .. } => xml::attr(&attrs, "Id").map(str::to_owned),
            _ => None,
        })
        .collect();
    let mut count = 0;
    let mut next = 0u32;
    for ev in xml::tokenize(&meta) {
        if let Event::Start { name: "sheet", attrs, .. } = ev {
            count += 1;
            next = next.max(xml::attr(&attrs, "sheetId").and_then(|v| v.parse().ok()).unwrap_or(0));
        }
    }
    if count != first {
        return Err(INVALID.into());
    }
    let mut extra_meta = String::new();
    let mut extra_rels = String::new();
    let mut extra_content = String::new();
    let mut bytes = 0usize;
    for (i, sheet) in wb.sheets.iter().enumerate().skip(first) {
        if wb.sheets[..i].iter().any(|s| s.name.eq_ignore_ascii_case(&sheet.name)) {
            return Err("A worksheet with this name already exists.".into());
        }
        next = next.checked_add(1).ok_or(INVALID)?;
        let mut suffix = next;
        while relation_ids.contains(&format!("drinSheet{suffix}"))
            || existing.contains(format!("xl/worksheets/drinSheet{suffix}.xml").as_str())
        {
            suffix = suffix.checked_add(1).ok_or(INVALID)?;
        }
        next = suffix;
        let id = format!("drinSheet{suffix}");
        let path = format!("xl/worksheets/{id}.xml");
        extra_meta.push_str(&format!(r#"<sheet xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" name="{}" sheetId="{next}" r:id="{id}"/>"#,xml::escape(&sheet.name)));
        extra_rels.push_str(&format!(r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/{id}.xml"/>"#));
        extra_content.push_str(&format!(r#"<Override PartName="/{path}" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#));
        let data = format!(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{}</worksheet>"#,
            build_sheet_data_xml(sheet)
        );
        super::check_size(&mut bytes, data.len())?;
        updates.insert(path, data);
    }
    append(&mut meta, "sheets", &extra_meta)?;
    append(&mut rels, "Relationships", &extra_rels)?;
    append(&mut content, "Types", &extra_content)?;
    updates.insert("xl/workbook.xml".into(), meta);
    updates.insert("xl/_rels/workbook.xml.rels".into(), rels);
    updates.insert("[Content_Types].xml".into(), content);
    Ok(updates)
}
