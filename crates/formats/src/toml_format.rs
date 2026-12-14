use crate::{
    text_util::normalize_whitespace_to, write_failed, Diagnostic, Format, FormatLimits, FormatResult, Preview,
};
use serde_json::{Map, Value};
use std::{borrow::Cow, collections::HashMap, fmt::Write};
use toml_parser::{
    decoder::{Encoding, ScalarKind},
    parser::{parse_document, EventReceiver, RecursionGuard, ValidateWhitespace},
    ErrorSink, ParseError, Source, Span,
};

pub struct Toml;

fn error(text: &str, e: &toml::de::Error) -> Diagnostic {
    match e.span() {
        Some(span) => Diagnostic::at_offset(e.message(), text, span.start),
        None => Diagnostic::new(e.message()),
    }
}

fn parse(text: &str) -> FormatResult<toml::Table> {
    text.parse::<toml::Table>().map_err(|e| error(text, &e))
}

enum Entry {
    Leaf,
    ExplicitTable(usize),
    ImplicitTable(usize),
    DottedTable(usize),
    // Subsequent headers can only refer to the most recent element.
    ArrayOfTables(usize),
}

// Many documents consist of thousands of tiny [sections]. Avoid an empty-bucket
// allocation per section, but retain randomized hashing for wide or hostile inputs.
enum Table<'i> {
    Small(Vec<(Cow<'i, str>, Entry)>),
    Large(HashMap<Cow<'i, str>, Entry>),
}

impl<'i> Table<'i> {
    fn new() -> Self {
        Self::Small(Vec::new())
    }

    fn get(&self, key: &str) -> Option<&Entry> {
        match self {
            Self::Small(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            Self::Large(map) => map.get(key),
        }
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut Entry> {
        match self {
            Self::Small(pairs) => pairs.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            Self::Large(map) => map.get_mut(key),
        }
    }

    // Called only for new keys after duplicate detection.
    fn insert(&mut self, key: Cow<'i, str>, entry: Entry) {
        match self {
            Self::Small(pairs) if pairs.len() < 8 => {
                if pairs.is_empty() {
                    pairs.reserve_exact(2);
                }
                pairs.push((key, entry));
            }
            Self::Small(pairs) => {
                let mut map: HashMap<_, _> = pairs.drain(..).collect();
                map.insert(key, entry);
                *self = Self::Large(map);
            }
            Self::Large(map) => {
                map.insert(key, entry);
            }
        }
    }
}

enum ValueContainer {
    Array,
    InlineTable(usize),
}

struct TomlValidator<'i> {
    source: Source<'i>,
    tables: Vec<Table<'i>>,
    current_table: usize,
    key_path: Vec<(Cow<'i, str>, Span)>,
    containers: Vec<ValueContainer>,
    expecting_value_for_key: Option<(usize, Cow<'i, str>)>,
    first_error: Option<(String, usize)>,
}

impl<'i> TomlValidator<'i> {
    fn new(source: Source<'i>) -> Self {
        Self {
            source,
            tables: vec![Table::new()],
            current_table: 0,
            key_path: Vec::new(),
            containers: Vec::new(),
            expecting_value_for_key: None,
            first_error: None,
        }
    }

    fn record_error(&mut self, msg: impl Into<String>, span: Span) {
        if self.first_error.is_none() {
            self.first_error = Some((msg.into(), span.start()));
        }
    }

    fn alloc_table(&mut self) -> usize {
        let id = self.tables.len();
        self.tables.push(Table::new());
        id
    }

    fn active_table(&self) -> usize {
        for c in self.containers.iter().rev() {
            if let ValueContainer::InlineTable(id) = *c {
                return id;
            }
        }
        self.current_table
    }

    fn finish_header(&mut self, is_array_table: bool) {
        if self.first_error.is_some() {
            self.key_path.clear();
            return;
        }
        let mut path = std::mem::take(&mut self.key_path);
        if path.is_empty() {
            return;
        }
        let mut tab = 0usize;
        let last_idx = path.len() - 1;
        for (idx, (key, span)) in path.drain(..).enumerate() {
            if idx < last_idx {
                let next = match self.tables[tab].get(&key) {
                    Some(
                        Entry::ExplicitTable(id)
                        | Entry::ImplicitTable(id)
                        | Entry::DottedTable(id)
                        | Entry::ArrayOfTables(id),
                    ) => *id,
                    Some(Entry::Leaf) => {
                        self.record_error(format!("cannot redefine key `{key}` as table"), span);
                        return;
                    }
                    None => {
                        let id = self.alloc_table();
                        self.tables[tab].insert(key, Entry::ImplicitTable(id));
                        id
                    }
                };
                tab = next;
            } else if is_array_table {
                match self.tables[tab].get(&key) {
                    Some(Entry::ArrayOfTables(id)) => {
                        self.current_table = *id;
                        self.tables[self.current_table] = Table::new();
                    }
                    Some(_) => {
                        self.record_error(format!("cannot redefine `{key}` as array of tables"), span);
                    }
                    None => {
                        let id = self.alloc_table();
                        self.tables[tab].insert(key, Entry::ArrayOfTables(id));
                        self.current_table = id;
                    }
                }
            } else {
                match self.tables[tab].get_mut(&key) {
                    Some(entry @ Entry::ImplicitTable(_)) => {
                        let Entry::ImplicitTable(id) = *entry else { unreachable!() };
                        *entry = Entry::ExplicitTable(id);
                        self.current_table = id;
                    }
                    Some(_) => {
                        self.record_error(format!("duplicate table `{key}`"), span);
                    }
                    None => {
                        let id = self.alloc_table();
                        self.tables[tab].insert(key, Entry::ExplicitTable(id));
                        self.current_table = id;
                    }
                }
            }
        }
        self.key_path = path;
    }

    fn bind_key_path(&mut self) {
        if self.first_error.is_some() {
            self.key_path.clear();
            return;
        }
        let mut path = std::mem::take(&mut self.key_path);
        if path.is_empty() {
            return;
        }
        let mut tab = self.active_table();
        let last_idx = path.len() - 1;
        for (idx, (key, span)) in path.drain(..).enumerate() {
            if idx < last_idx {
                let next = match self.tables[tab].get(&key) {
                    Some(Entry::DottedTable(id) | Entry::ImplicitTable(id)) => *id,
                    Some(_) => {
                        self.record_error(format!("duplicate or sealed key `{key}`"), span);
                        return;
                    }
                    None => {
                        let id = self.alloc_table();
                        self.tables[tab].insert(key, Entry::DottedTable(id));
                        id
                    }
                };
                tab = next;
            } else {
                if self.tables[tab].get(&key).is_some() {
                    self.record_error(format!("duplicate key `{key}`"), span);
                    return;
                }
                self.expecting_value_for_key = Some((tab, key));
            }
        }
        self.key_path = path;
    }

    fn commit_value(&mut self) {
        if let Some((tab, key)) = self.expecting_value_for_key.take() {
            if self.first_error.is_none() {
                self.tables[tab].insert(key, Entry::Leaf);
            }
        }
    }
}

impl<'i> EventReceiver for TomlValidator<'i> {
    fn std_table_open(&mut self, _span: Span, _error: &mut dyn ErrorSink) {
        self.key_path.clear();
    }

    fn std_table_close(&mut self, _span: Span, _error: &mut dyn ErrorSink) {
        self.finish_header(false);
    }

    fn array_table_open(&mut self, _span: Span, _error: &mut dyn ErrorSink) {
        self.key_path.clear();
    }

    fn array_table_close(&mut self, _span: Span, _error: &mut dyn ErrorSink) {
        self.finish_header(true);
    }

    fn inline_table_open(&mut self, _span: Span, _error: &mut dyn ErrorSink) -> bool {
        self.commit_value();
        let id = self.alloc_table();
        self.containers.push(ValueContainer::InlineTable(id));
        true
    }

    fn inline_table_close(&mut self, _span: Span, _error: &mut dyn ErrorSink) {
        if let Some(ValueContainer::InlineTable(id)) = self.containers.pop() {
            // Reclaim inline table storage as soon as it closes (keeps peak RAM O(depth)).
            if id < self.tables.len() {
                self.tables.truncate(id);
            }
        }
    }

    fn array_open(&mut self, _span: Span, _error: &mut dyn ErrorSink) -> bool {
        self.commit_value();
        self.containers.push(ValueContainer::Array);
        true
    }

    fn array_close(&mut self, _span: Span, _error: &mut dyn ErrorSink) {
        let _ = self.containers.pop();
    }

    fn simple_key(&mut self, span: Span, encoding: Option<Encoding>, error: &mut dyn ErrorSink) {
        let Some(raw_slice) = self.source.get(span) else { return };
        let raw = toml_parser::Raw::new_unchecked(raw_slice.as_str(), encoding, span);
        let mut decoded = Cow::Borrowed("");
        raw.decode_key(&mut decoded, error);
        self.key_path.push((decoded, span));
    }

    fn key_val_sep(&mut self, _span: Span, _error: &mut dyn ErrorSink) {
        self.bind_key_path();
    }

    fn scalar(&mut self, span: Span, encoding: Option<Encoding>, error: &mut dyn ErrorSink) {
        self.commit_value();
        let Some(raw_slice) = self.source.get(span) else { return };
        let raw = toml_parser::Raw::new_unchecked(raw_slice.as_str(), encoding, span);
        let kind = raw.decode_scalar(&mut (), error);
        match kind {
            ScalarKind::Integer(radix) => {
                // Check 64-bit signed integer overflow only when the literal is long enough to possibly overflow.
                let s = raw.as_str();
                if s.len() >= 18 {
                    let mut clean = String::with_capacity(s.len());
                    let _ = raw.decode_scalar(&mut clean, &mut ());
                    let base = match radix {
                        toml_parser::decoder::IntegerRadix::Bin => 2,
                        toml_parser::decoder::IntegerRadix::Oct => 8,
                        toml_parser::decoder::IntegerRadix::Dec => 10,
                        toml_parser::decoder::IntegerRadix::Hex => 16,
                    };
                    if i64::from_str_radix(&clean, base).is_err() {
                        self.record_error("integer out of range", span);
                    }
                }
            }
            ScalarKind::DateTime if raw.as_str().parse::<toml::value::Datetime>().is_err() => {
                self.record_error("invalid datetime", span);
            }
            _ => {}
        }
    }
}

fn validate_streaming(text: &str) -> FormatResult<()> {
    let source = Source::new(text);
    let mut validator = TomlValidator::new(source);
    let mut parse_err: Option<ParseError> = None;
    let tokens = source.lex().into_vec();
    {
        let mut guarded = RecursionGuard::new(&mut validator, 128);
        let mut ws_checked = ValidateWhitespace::new(&mut guarded, source);
        parse_document(&tokens, &mut ws_checked, &mut parse_err);
    }
    if let Some(err) = parse_err {
        let offset = err.unexpected().or_else(|| err.context()).map_or(0, |s| s.start());
        return Err(Diagnostic::at_offset(err.description(), text, offset));
    }
    if let Some((msg, offset)) = validator.first_error {
        return Err(Diagnostic::at_offset(msg, text, offset));
    }
    Ok(())
}

fn into_json(v: toml::Value) -> Value {
    match v {
        toml::Value::String(s) => Value::String(s),
        toml::Value::Integer(i) => Value::from(i),
        toml::Value::Float(f) => {
            serde_json::Number::from_f64(f).map_or_else(|| Value::String(f.to_string()), Value::Number)
        }
        toml::Value::Boolean(b) => Value::Bool(b),
        toml::Value::Datetime(d) => Value::String(d.to_string()),
        toml::Value::Array(a) => Value::Array(a.into_iter().map(into_json).collect()),
        toml::Value::Table(t) => Value::Object(t.into_iter().map(|(k, v)| (k, into_json(v))).collect::<Map<_, _>>()),
    }
}

impl Format for Toml {
    fn id(&self) -> &str {
        "toml"
    }
    fn name(&self) -> &str {
        "TOML"
    }
    fn extensions(&self) -> std::borrow::Cow<'_, [&str]> {
        std::borrow::Cow::Borrowed(&["toml"])
    }

    fn format(&self, text: &str) -> FormatResult<String> {
        crate::render(text.len(), |out| self.format_to(text, out))
    }

    /// Multiline string whitespace is significant. Preserve those documents verbatim.
    fn format_to(&self, text: &str, out: &mut dyn Write) -> FormatResult<()> {
        self.validate(text)?;
        if text.contains("\"\"\"") || text.contains("'''") {
            return out.write_str(text).map_err(write_failed);
        }
        normalize_whitespace_to(text, out).map_err(write_failed)
    }

    /// Checks syntax and duplicate keys/tables in a single streaming pass without building a value tree.
    fn validate(&self, text: &str) -> FormatResult<()> {
        validate_streaming(text)
    }

    fn preview(&self, text: &str) -> FormatResult<Preview> {
        let table = parse(text)?;
        Ok(Preview::Tree(into_json(toml::Value::Table(table))))
    }

    fn limits(&self) -> FormatLimits {
        FormatLimits { max_format_bytes: 5 * 1024 * 1024, ..FormatLimits::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_and_errors() {
        let Preview::Tree(v) = Toml.preview("[a]\nb = 1\nd = 1979-05-27\n").unwrap() else { panic!() };
        assert_eq!(v["a"]["b"], 1);
        assert_eq!(v["a"]["d"], "1979-05-27");
        assert!(Toml.validate("a = ").unwrap_err().pos.is_some());
        assert!(Toml.preview("a = ").unwrap_err().pos.is_some());
    }

    #[test]
    fn format_keeps_comments_and_validates_without_a_tree() {
        assert_eq!(Toml.format("# hi\na = 1  \n\n\n").unwrap(), "# hi\na = 1\n");
        assert!(Toml.format("a = ").is_err());
        assert!(Toml.validate("[t]\nx = 1\n[t]\nx = 2\n").is_err(), "duplicate tables are still rejected");
    }

    #[test]
    fn wide_tables_preserve_duplicate_detection_and_nested_arrays_rebind_to_latest_element() {
        let mut src = String::from("\"㊀\" = 1\n");
        for i in 0..32 {
            writeln!(src, "key{i} = {i}").unwrap();
        }
        assert!(Toml.validate(&src).is_ok());
        src.push_str("\"㊀\" = 2\n");
        assert!(Toml.validate(&src).is_err());

        let repeated = "[[a]]\nx=1\n[a.b]\ny=2\n".repeat(20);
        assert!(Toml.validate(&repeated).is_ok());
        assert!(Toml.validate(&format!("{repeated}[a.b]\ny=3\n")).is_err());
    }

    #[test]
    fn multiline_string_whitespace_survives_formatting() {
        for text in ["a = \"\"\"\nhello  \nworld\n\"\"\"\n\n", "a = '''\nhello  \n'''\n"] {
            assert_eq!(Toml.format(text).unwrap(), text);
        }
    }

    #[test]
    fn preview_moves_all_toml_value_variants_into_exact_json_tree() {
        let src = r#"
title = "Drin"
count = 42
ratio = 3.5
nan_val = nan
inf_val = inf
enabled = true
date = 1979-05-27T07:32:00Z
tags = ["rust", "editor", 7]

[nested.inner]
key = "value"
items = [{ a = 1 }, { b = false }]
"#;
        let Preview::Tree(v) = Toml.preview(src).unwrap() else { panic!() };
        assert_eq!(v["title"], "Drin");
        assert_eq!(v["count"], 42);
        assert_eq!(v["ratio"], 3.5);
        assert_eq!(v["nan_val"], "NaN");
        assert_eq!(v["inf_val"], "inf");
        assert_eq!(v["enabled"], true);
        assert_eq!(v["date"], "1979-05-27T07:32:00Z");
        assert_eq!(v["tags"], serde_json::json!(["rust", "editor", 7]));
        assert_eq!(v["nested"]["inner"]["key"], "value");
        assert_eq!(v["nested"]["inner"]["items"], serde_json::json!([{ "a": 1 }, { "b": false }]));
    }

    #[test]
    fn streaming_validator_matches_toml_crate_on_valid_and_invalid_cases() {
        let cases = [
            ("a = 1\nb = \"hi\"\nc = [1, 2, { x = true }]\n", true),
            ("[a.b]\nc = 1\n[a]\nd = 2\n", true),
            ("[[arr]]\nx = 1\n[[arr]]\nx = 2\n", true),
            ("a.b = 1\na.c = 2\n", true),
            ("max_i64 = 9223372036854775807\nmin_i64 = -9223372036854775808\nhex = 0x7fff_ffff_ffff_ffff\n", true),
            ("a = 1\na = 2\n", false),
            ("[t]\nx = 1\n[t]\ny = 2\n", false),
            ("a = { x = 1, x = 2 }\n", false),
            ("[a]\nb = 1\n[a.b]\nc = 2\n", false),
            ("a = 1\n[a]\nb = 2\n", false),
            ("a = 9223372036854775808\n", false),
            ("a = \"bad\\q\"\n", false),
            ("a = \n", false),
            ("[[arr]]\n[arr]\n", false),
            ("d = 2024-02-30\n", false),
            ("a = { x = 1 }\na.y = 2\n", false),
            ("a.b = 1\n[a]\nc = 2\n", false),
            ("[a.b.c]\nx = 1\n[a]\nb.d = 2\n", true),
        ];
        for (src, expected_ok) in cases {
            let ref_ok = toml::from_str::<toml::Table>(src).is_ok();
            assert_eq!(ref_ok, expected_ok, "reference mismatch for:\n{src}");
            let got = Toml.validate(src);
            assert_eq!(got.is_ok(), expected_ok, "streaming mismatch for:\n{src}\ngot: {got:?}");
        }
    }
}
