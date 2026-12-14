//! Minimal zero-backtracking streaming XML tokenizer and entity escaping for OOXML and ODF.

pub(crate) fn find_tag_close(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, b) in s.bytes().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(idx),
            None => {}
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event<'a> {
    Start { name: &'a str, attrs: Vec<(&'a str, String)>, empty: bool },
    End(&'a str),
    Text(String),
}

pub struct Tokenizer<'a> {
    xml: &'a str,
    pos: usize,
}

impl<'a> Iterator for Tokenizer<'a> {
    type Item = Event<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = self.xml.as_bytes();
        while self.pos < bytes.len() {
            let i = self.pos;
            if bytes[i] == b'<' {
                if bytes[i..].starts_with(b"<!--") {
                    self.pos = self.xml[i + 4..].find("-->").map_or(bytes.len(), |p| i + 4 + p + 3);
                    continue;
                }
                if bytes[i..].starts_with(b"<![CDATA[") {
                    if let Some(p) = self.xml[i + 9..].find("]]>") {
                        let text = self.xml[i + 9..i + 9 + p].to_owned();
                        self.pos = i + 9 + p + 3;
                        return Some(Event::Text(text));
                    }
                    self.pos = bytes.len();
                    return None;
                }
                if bytes[i..].starts_with(b"<?") || bytes[i..].starts_with(b"<!") {
                    self.pos = self.xml[i + 2..].find('>').map_or(bytes.len(), |p| i + 2 + p + 1);
                    continue;
                }
                let Some(end_rel) = find_tag_close(&self.xml[i + 1..]) else {
                    self.pos = bytes.len();
                    return None;
                };
                let inner = self.xml[i + 1..i + 1 + end_rel].trim();
                self.pos = i + 1 + end_rel + 1;
                if let Some(name) = inner.strip_prefix('/') {
                    return Some(Event::End(name.trim()));
                }
                let (inner, empty) = match inner.strip_suffix('/') {
                    Some(rest) => (rest.trim_end(), true),
                    None => (inner, false),
                };
                let (name, rest) = split_name(inner);
                if !name.is_empty() {
                    return Some(Event::Start { name, attrs: parse_attrs(rest), empty });
                }
            } else {
                let next = self.xml[i..].find('<').map_or(bytes.len(), |p| i + p);
                let raw = &self.xml[i..next];
                self.pos = next;
                if !raw.is_empty() {
                    return Some(Event::Text(unescape(raw)));
                }
            }
        }
        None
    }
}

pub fn tokenize(xml: &str) -> Tokenizer<'_> {
    Tokenizer { xml, pos: 0 }
}

fn split_name(s: &str) -> (&str, &str) {
    match s.find(|c: char| c.is_ascii_whitespace()) {
        Some(pos) => (&s[..pos], s[pos..].trim_start()),
        None => (s, ""),
    }
}

fn parse_attrs(mut s: &str) -> Vec<(&str, String)> {
    let mut out = Vec::new();
    while !s.is_empty() {
        s = s.trim_start();
        let Some(eq) = s.find('=') else { break };
        let key = s[..eq].trim();
        let rest = s[eq + 1..].trim_start();
        let Some(&q) = rest.as_bytes().first().filter(|&&b| b == b'"' || b == b'\'') else { break };
        let after_q = &rest[1..];
        let Some(end) = after_q.find(q as char) else { break };
        out.push((key, unescape(&after_q[..end])));
        s = &after_q[end + 1..];
    }
    out
}

pub fn attr<'a>(attrs: &'a [(&str, String)], key: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str())
}

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        if let Some(semi) = rest.find(';') {
            let entity = &rest[..semi];
            match entity {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    if let Some(ch) = u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32) {
                        out.push(ch);
                    }
                }
                _ if entity.starts_with('#') => {
                    if let Some(ch) = entity[1..].parse::<u32>().ok().and_then(char::from_u32) {
                        out.push(ch);
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            rest = &rest[semi + 1..];
        } else {
            // No entity in the remaining tail can terminate. Copy it once.
            out.push('&');
            break;
        }
    }
    out.push_str(rest);
    out
}
