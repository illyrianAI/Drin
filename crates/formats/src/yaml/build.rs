//! Building a JSON-shaped tree from parser events, and a cheaper structural check that builds nothing.
//! Aliases are expanded, but within a budget: a few kilobytes of YAML can otherwise name an anchor thousands of times
//! and expand to hundreds of millions of values ("billion laughs").

use super::scalar;
use crate::{Diagnostic, FormatResult};
use saphyr_parser::{Event, Marker, Parser, ScanError, Span};
use serde_json::{Map, Value};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

/// Deeper nesting is refused (it bounds every recursive walk and drop of the result).
pub const MAX_DEPTH: usize = 256;
/// Most values a document may expand to, aliases included.
pub const MAX_NODES: usize = 1_000_000;
const MAX_TREE_COST: usize = 64 * 1024 * 1024;
const NODE_COST: usize = 64;

fn at(message: impl Into<String>, mark: Marker) -> Diagnostic {
    Diagnostic::at(message, mark.line(), mark.col() + 1)
}

fn scan_error(e: &ScanError) -> Diagnostic {
    at(e.info().to_owned(), *e.marker())
}

fn too_deep(mark: Marker) -> Diagnostic {
    at(format!("YAML is nested more than {MAX_DEPTH} levels deep"), mark)
}

fn duplicate(key: &str, mark: Marker) -> Diagnostic {
    at(format!("duplicate mapping key `{key}`"), mark)
}

#[derive(Clone, Copy)]
struct Cost {
    nodes: usize,
    bytes: usize,
    depth: usize,
}

impl Cost {
    fn node(bytes: usize) -> Self {
        Self { nodes: 1, bytes: NODE_COST.saturating_add(bytes), depth: 1 }
    }

    fn add_child(&mut self, child: Self) {
        self.nodes = self.nodes.saturating_add(child.nodes);
        self.bytes = self.bytes.saturating_add(child.bytes);
        self.depth = self.depth.max(child.depth.saturating_add(1));
    }
}

enum Frame {
    Seq { items: Vec<Value>, anchor: usize, cost: Cost },
    Map { map: Map<String, Value>, key: Option<String>, anchor: usize, cost: Cost },
}

#[derive(Default)]
struct Builder {
    docs: Vec<Value>,
    stack: Vec<Frame>,
    anchors: HashMap<usize, (Value, Cost)>,
    nodes: usize,
    bytes: usize,
}

impl Builder {
    fn count(&mut self, cost: Cost, mark: Marker) -> FormatResult<()> {
        self.nodes = self.nodes.saturating_add(cost.nodes);
        self.bytes = self.bytes.saturating_add(cost.bytes);
        if self.nodes > MAX_NODES {
            return Err(at(format!("YAML expands to more than {MAX_NODES} values (alias amplification?)"), mark));
        }
        if self.bytes > MAX_TREE_COST {
            return Err(at("YAML expands beyond the preview memory budget", mark));
        }
        Ok(())
    }

    /// Places a finished value into the open collection (or makes it the document).
    fn put(&mut self, value: Value, mut cost: Cost, anchor: usize, mark: Marker) -> FormatResult<()> {
        if self.stack.len().saturating_add(cost.depth) > MAX_DEPTH + 1 {
            return Err(too_deep(mark));
        }
        if anchor != 0 {
            self.count(cost, mark)?;
            self.anchors.insert(anchor, (value.clone(), cost));
        }
        // A non-string mapping key is represented as JSON. Reserve its estimated escaped
        // size before producing the string, and account for that allocation in its parent.
        if matches!(self.stack.last(), Some(Frame::Map { key: None, .. })) && !value.is_string() {
            let extra = cost.bytes.saturating_mul(6);
            self.count(Cost { nodes: 0, bytes: extra, depth: 0 }, mark)?;
            cost.bytes = cost.bytes.saturating_add(extra);
        }
        match self.stack.last_mut() {
            None => self.docs.push(value),
            Some(Frame::Seq { items, cost: total, .. }) => {
                items.push(value);
                total.add_child(cost);
            }
            Some(Frame::Map { map, key, cost: total, .. }) => {
                total.add_child(cost);
                match key.take() {
                    None => *key = Some(key_text(value)),
                    Some(k) => {
                        if map.contains_key(&k) {
                            return Err(duplicate(&k, mark));
                        }
                        map.insert(k, value);
                    }
                }
            }
        }
        Ok(())
    }

    fn open(&mut self, frame: Frame, mark: Marker) -> FormatResult<()> {
        self.count(Cost::node(0), mark)?;
        if self.stack.len() >= MAX_DEPTH {
            return Err(too_deep(mark));
        }
        self.stack.push(frame);
        Ok(())
    }

    fn close(&mut self, mark: Marker) -> FormatResult<()> {
        match self.stack.pop() {
            Some(Frame::Seq { items, anchor, cost }) => self.put(Value::Array(items), cost, anchor, mark),
            Some(Frame::Map { map, anchor, cost, .. }) => self.put(Value::Object(map), cost, anchor, mark),
            None => Ok(()),
        }
    }

    fn event(&mut self, event: Event, span: Span) -> FormatResult<()> {
        let mark = span.start;
        match event {
            Event::Scalar(text, style, anchor, tag) => {
                let cost = Cost::node(text.len());
                self.count(cost, mark)?;
                let value = scalar::resolve(&text, style, tag.as_deref());
                self.put(value, cost, anchor, mark)
            }
            Event::Alias(id) => {
                let cost = self
                    .anchors
                    .get(&id)
                    .map(|(_, cost)| *cost)
                    .ok_or_else(|| at("alias to an unknown anchor", mark))?;
                if self.stack.len().saturating_add(cost.depth) > MAX_DEPTH + 1 {
                    return Err(too_deep(mark));
                }
                self.count(cost, mark)?;
                let value = self
                    .anchors
                    .get(&id)
                    .map(|(value, _)| value.clone())
                    .ok_or_else(|| at("alias to an unknown anchor", mark))?;
                self.put(value, cost, 0, mark)
            }
            Event::SequenceStart(anchor, _) => {
                self.open(Frame::Seq { items: Vec::new(), anchor, cost: Cost::node(0) }, mark)
            }
            Event::MappingStart(anchor, _) => {
                self.open(Frame::Map { map: Map::new(), key: None, anchor, cost: Cost::node(0) }, mark)
            }
            Event::SequenceEnd | Event::MappingEnd => self.close(mark),
            Event::DocumentEnd => {
                self.anchors.clear();
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// A mapping key as text: scalars as themselves, collections as compact JSON.
fn key_text(key: Value) -> String {
    match key {
        Value::String(s) => s,
        Value::Null => "null".to_owned(),
        other => other.to_string(),
    }
}

/// Every document in the text as a value (none for empty input).
pub fn documents(text: &str) -> FormatResult<Vec<Value>> {
    let mut builder = Builder::default();
    for item in Parser::new_from_str(text) {
        let (event, span) = item.map_err(|e| scan_error(&e))?;
        builder.event(event, span)?;
    }
    Ok(builder.docs)
}

const SMALL_MAP_LIMIT: usize = 16;

/// Duplicate-key tracker: keeps tiny maps inline in a reused `Vec` (zero `HashSet` churn) and stores
/// large maps as compact `Box<str>` entries so oversized parser `String` capacities are never retained.
enum KeySet<'a> {
    Small(Vec<Cow<'a, str>>),
    Large(HashSet<Box<str>>),
}

impl<'a> KeySet<'a> {
    fn new() -> Self {
        Self::Small(Vec::new())
    }

    fn insert(&mut self, key: Cow<'a, str>) -> Result<(), Cow<'a, str>> {
        match self {
            Self::Small(keys) => {
                if keys.iter().any(|existing| existing.as_ref() == key.as_ref()) {
                    return Err(key);
                }
                if keys.len() < SMALL_MAP_LIMIT {
                    keys.push(key);
                    return Ok(());
                }
                let mut set = HashSet::with_capacity(keys.len() * 2 + 1);
                for existing in keys.drain(..) {
                    set.insert(Box::from(existing.as_ref()));
                }
                set.insert(Box::from(key.as_ref()));
                *self = Self::Large(set);
                Ok(())
            }
            Self::Large(set) => {
                if set.contains(key.as_ref()) {
                    return Err(key);
                }
                set.insert(Box::from(key.as_ref()));
                Ok(())
            }
        }
    }

    fn clear_for_reuse(&mut self) {
        match self {
            Self::Small(keys) => keys.clear(),
            Self::Large(set) => {
                if set.capacity() > 64 {
                    *self = Self::Small(Vec::new());
                } else {
                    set.clear();
                }
            }
        }
    }
}

struct Level<'a> {
    is_map: bool,
    key_turn: bool,
    keys: KeySet<'a>,
}

#[derive(Default)]
struct Checker<'a> {
    stack: Vec<Level<'a>>,
    depth: usize,
    anchors: HashMap<usize, String>,
}

impl<'a> Checker<'a> {
    fn step(&mut self, event: Event<'a>, span: Span) -> FormatResult<()> {
        let mark = span.start;
        match event {
            Event::Scalar(val, style, anchor, tag) => {
                if anchor != 0 && self.anchors.len() < MAX_NODES {
                    self.anchors.insert(anchor, key_text(scalar::resolve(&val, style, tag.as_deref())));
                }
                if self.depth > 0 {
                    let level = &mut self.stack[self.depth - 1];
                    if level.is_map {
                        if level.key_turn {
                            if let Err(dup) = level.keys.insert(val) {
                                return Err(duplicate(&dup, mark));
                            }
                        }
                        level.key_turn = !level.key_turn;
                    }
                }
            }
            Event::Alias(id) => {
                if self.depth > 0 {
                    let level = &mut self.stack[self.depth - 1];
                    if level.is_map {
                        if level.key_turn {
                            if let Some(name) = self.anchors.get(&id) {
                                if let Err(dup) = level.keys.insert(Cow::Owned(name.clone())) {
                                    return Err(duplicate(&dup, mark));
                                }
                            }
                        }
                        level.key_turn = !level.key_turn;
                    }
                }
            }
            Event::SequenceStart(anchor, _) | Event::MappingStart(anchor, _) => {
                let is_map = matches!(event, Event::MappingStart(..));
                if anchor != 0 && self.anchors.len() < MAX_NODES {
                    self.anchors.insert(anchor, format!("\0alias:{anchor}"));
                }
                if self.depth > 0 {
                    let level = &mut self.stack[self.depth - 1];
                    if level.is_map {
                        level.key_turn = !level.key_turn;
                    }
                }
                if self.depth >= MAX_DEPTH {
                    return Err(too_deep(mark));
                }
                if self.depth == self.stack.len() {
                    self.stack.push(Level { is_map, key_turn: true, keys: KeySet::new() });
                } else {
                    let slot = &mut self.stack[self.depth];
                    slot.is_map = is_map;
                    slot.key_turn = true;
                }
                self.depth += 1;
            }
            Event::SequenceEnd | Event::MappingEnd => {
                if self.depth > 0 {
                    self.depth -= 1;
                    self.stack[self.depth].keys.clear_for_reuse();
                }
            }
            Event::DocumentEnd => {
                self.anchors.clear();
            }
            _ => {}
        }
        Ok(())
    }
}

/// Syntax, nesting depth and duplicate keys, without building any values (memory stays near the input size).
pub fn check(text: &str) -> FormatResult<()> {
    let mut checker = Checker::default();
    for item in Parser::new_from_str(text) {
        let (event, span) = item.map_err(|e| scan_error(&e))?;
        checker.step(event, span)?;
    }
    Ok(())
}

/// Validates `text` (same rules and errors as [`check`]) while checking in the same pass whether
/// `candidate` yields an identical parser event stream.
pub fn check_and_compare(text: &str, candidate: &str) -> FormatResult<bool> {
    let mut checker = Checker::default();
    let mut after = Parser::new_from_str(candidate);
    let mut equivalent = true;
    for item in Parser::new_from_str(text) {
        let (event, span) = item.map_err(|e| scan_error(&e))?;
        if equivalent {
            match after.next() {
                Some(Ok((other, _))) if event == other => {}
                _ => equivalent = false,
            }
        }
        checker.step(event, span)?;
    }
    if equivalent && after.next().is_some() {
        equivalent = false;
    }
    Ok(equivalent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimated_tree_cost_includes_payload_and_nested_values() {
        let mut parent = Cost::node(0);
        let mut child = Cost::node(0);
        child.add_child(Cost::node(100));
        parent.add_child(child);
        assert_eq!(parent.nodes, 3);
        assert_eq!(parent.bytes, 3 * NODE_COST + 100);
        assert_eq!(parent.depth, 3);
    }
}
