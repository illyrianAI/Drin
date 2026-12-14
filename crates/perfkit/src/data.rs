//! Deterministic synthetic documents of a requested size, with a known search marker.

use std::fmt::Write;

/// Present in every generated document exactly once near 90% of the way through.
pub const NEEDLE: &str = "NEEDLE_MARK";

fn fill(target: usize, mut row: impl FnMut(&mut String, usize), head: &str, tail: &str) -> String {
    let mut s = String::with_capacity(target + 256);
    s.push_str(head);
    let mut i = 0;
    let marker_at = target / 10 * 9;
    let mut marked = false;
    while s.len() < target {
        row(&mut s, i);
        if !marked && s.len() >= marker_at {
            marked = true;
            s.push_str(&marker_row(head));
        }
        i += 1;
    }
    s.push_str(tail);
    s
}

/// The needle must be valid in each format, so it is embedded in a format-appropriate row.
fn marker_row(head: &str) -> String {
    match head {
        "[\n" => format!("{{\"id\": -1, \"name\": \"{NEEDLE}\", \"tags\": [], \"v\": 0.5}},\n"),
        "id,name,city,score\n" => format!("-1,{NEEDLE},Nowhere,0\n"),
        "<html><body>\n" => format!("<p>{NEEDLE}</p>\n"),
        "# Title\n\n" => format!("Paragraph with {NEEDLE} inside.\n\n"),
        "# generated toml\n" => format!("marker = \"{NEEDLE}\"\n"),
        "# generated yaml\n" => format!("marker: {NEEDLE}\n"),
        _ => format!("line with {NEEDLE} in it\n"),
    }
}

pub fn text(bytes: usize) -> String {
    fill(bytes, |s, i| writeln!(s, "line {i}: the quick brown fox jumps over the lazy dog").unwrap(), "", "")
}

pub fn json(bytes: usize) -> String {
    fill(
        bytes,
        |s, i| {
            writeln!(s, "{{\"id\": {i}, \"name\": \"item{i}\", \"tags\": [\"a\", \"b\"], \"v\": {}.5}},", i % 97)
                .unwrap()
        },
        "[\n",
        "{\"id\": 0}\n]\n",
    )
}

pub fn csv(bytes: usize) -> String {
    fill(
        bytes,
        |s, i| writeln!(s, "{i},name{i},\"City, {}\",{}", i % 50, i % 1000).unwrap(),
        "id,name,city,score\n",
        "",
    )
}

pub fn html(bytes: usize) -> String {
    fill(
        bytes,
        |s, i| {
            writeln!(s, "<div class=\"row\"><p>Item {i} with <b>bold</b> text</p><img src=\"x{i}.png\"></div>").unwrap()
        },
        "<html><body>\n",
        "</body></html>\n",
    )
}

pub fn markdown(bytes: usize) -> String {
    fill(
        bytes,
        |s, i| {
            writeln!(s, "## Section {i}\n\nSome *emphasis* and **strong** text, a [link](http://x/{i}).\n\n- item a\n- item b\n").unwrap()
        },
        "# Title\n\n",
        "",
    )
}

pub fn yaml(bytes: usize) -> String {
    fill(
        bytes,
        |s, i| writeln!(s, "key{i}:\n  name: item{i}\n  tags: [a, b]\n  value: {i}").unwrap(),
        "# generated yaml\n",
        "",
    )
}

pub fn toml(bytes: usize) -> String {
    fill(
        bytes,
        |s, i| writeln!(s, "[section{i}]\nname = \"item{i}\"\nvalue = {i}\n").unwrap(),
        "# generated toml\n",
        "",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generators_hit_the_requested_size_and_contain_one_needle() {
        for (name, doc) in [
            ("text", text(50_000)),
            ("json", json(50_000)),
            ("csv", csv(50_000)),
            ("html", html(50_000)),
            ("markdown", markdown(50_000)),
            ("yaml", yaml(50_000)),
            ("toml", toml(50_000)),
        ] {
            assert!(doc.len() >= 50_000 && doc.len() < 52_000, "{name}: {}", doc.len());
            assert_eq!(doc.matches(NEEDLE).count(), 1, "{name}");
        }
    }

    #[test]
    fn generated_documents_are_valid_in_their_format() {
        let ok = |id: &str, s: &str| {
            formats::registry::by_id(id).unwrap().validate(s).unwrap_or_else(|e| panic!("{id}: {e}"))
        };
        ok("json", &json(20_000));
        ok("csv", &csv(20_000));
        ok("toml", &toml(20_000));
        ok("yaml", &yaml(20_000));
    }
}
