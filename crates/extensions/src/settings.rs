//! Extension settings: declared with a type and limits in the manifest, stored per extension, always re-checked.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const MAX_STRING_SETTING: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingKind {
    Bool,
    Int,
    String,
    Enum,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingSpec {
    pub id: String,
    pub title: String,
    #[serde(rename = "type")]
    pub kind: SettingKind,
    pub default: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_len: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<String>>,
}

impl SettingSpec {
    fn bounds(&self) -> (i64, i64) {
        (self.min.unwrap_or(i64::from(i32::MIN)), self.max.unwrap_or(i64::from(i32::MAX)))
    }

    /// Whether `value` is a valid value of this setting.
    pub fn accepts(&self, value: &Value) -> bool {
        match (self.kind, value) {
            (SettingKind::Bool, Value::Bool(_)) => true,
            (SettingKind::Int, Value::Number(n)) => {
                let (lo, hi) = self.bounds();
                n.as_i64().is_some_and(|n| (lo..=hi).contains(&n))
            }
            (SettingKind::String, Value::String(s)) => s.chars().count() <= self.max_len.unwrap_or(256),
            (SettingKind::Enum, Value::String(s)) => self.values.as_ref().is_some_and(|v| v.contains(s)),
            _ => false,
        }
    }

    /// Checks the declaration itself: limits only where they belong, sane ranges, a valid default.
    pub fn check(&self) -> Result<(), String> {
        let misplaced = match self.kind {
            SettingKind::Int => self.max_len.is_some() || self.values.is_some(),
            SettingKind::String => self.min.is_some() || self.max.is_some() || self.values.is_some(),
            SettingKind::Enum => self.min.is_some() || self.max.is_some() || self.max_len.is_some(),
            SettingKind::Bool => {
                self.min.is_some() || self.max.is_some() || self.max_len.is_some() || self.values.is_some()
            }
        };
        if misplaced {
            return Err(format!("setting `{}` has limits that do not apply to its type", self.id));
        }
        let (lo, hi) = self.bounds();
        if lo > hi || lo < i64::from(i32::MIN) || hi > i64::from(i32::MAX) {
            return Err(format!("setting `{}` has an invalid range", self.id));
        }
        if self.max_len.is_some_and(|n| n == 0 || n > MAX_STRING_SETTING) {
            return Err(format!("setting `{}`: max_len must be 1-{MAX_STRING_SETTING}", self.id));
        }
        if let Some(values) = &self.values {
            let bad = |v: &String| v.is_empty() || v.chars().count() > 64 || v.chars().any(char::is_control);
            if values.is_empty() || values.len() > 32 || values.iter().any(bad) {
                return Err(format!("setting `{}`: values must be 1-32 short strings", self.id));
            }
        } else if self.kind == SettingKind::Enum {
            return Err(format!("setting `{}`: an enum needs values", self.id));
        }
        if !self.accepts(&self.default) {
            return Err(format!("setting `{}`: the default does not match its type and limits", self.id));
        }
        Ok(())
    }
}

/// Current values: each declared setting takes its stored value when that is still valid, else its default.
/// Stored values for settings that no longer exist are dropped.
pub fn effective(specs: &[SettingSpec], stored: &Map<String, Value>) -> Map<String, Value> {
    specs
        .iter()
        .map(|s| {
            let value = stored.get(&s.id).filter(|v| s.accepts(v)).unwrap_or(&s.default);
            (s.id.clone(), value.clone())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(kind: SettingKind, default: Value) -> SettingSpec {
        SettingSpec {
            id: "s".into(),
            title: "S".into(),
            kind,
            default,
            min: None,
            max: None,
            max_len: None,
            values: None,
        }
    }

    #[test]
    fn values_are_checked_by_type_and_limits() {
        let int = SettingSpec { min: Some(0), max: Some(10), ..spec(SettingKind::Int, json!(5)) };
        assert!(int.accepts(&json!(0)) && int.accepts(&json!(10)));
        assert!(!int.accepts(&json!(11)) && !int.accepts(&json!(1.5)) && !int.accepts(&json!("5")));
        let text = SettingSpec { max_len: Some(3), ..spec(SettingKind::String, json!("ab")) };
        assert!(text.accepts(&json!("äöü")) && !text.accepts(&json!("abcd")));
        let choice = SettingSpec { values: Some(vec!["a".into(), "b".into()]), ..spec(SettingKind::Enum, json!("a")) };
        assert!(choice.accepts(&json!("b")) && !choice.accepts(&json!("c")));
        assert!(spec(SettingKind::Bool, json!(true)).accepts(&json!(false)));
        for s in [&int, &text, &choice] {
            assert!(s.check().is_ok(), "{s:?}");
        }
    }

    #[test]
    fn bad_declarations_are_refused() {
        let bad = [
            spec(SettingKind::Bool, json!(1)),
            SettingSpec { min: Some(3), max: Some(1), ..spec(SettingKind::Int, json!(2)) },
            SettingSpec { max: Some(i64::MAX), ..spec(SettingKind::Int, json!(2)) },
            SettingSpec { max_len: Some(0), ..spec(SettingKind::String, json!("")) },
            SettingSpec { max_len: Some(5), ..spec(SettingKind::Int, json!(1)) },
            spec(SettingKind::Enum, json!("a")),
            SettingSpec { values: Some(vec![]), ..spec(SettingKind::Enum, json!("a")) },
            SettingSpec { values: Some(vec!["a".into()]), ..spec(SettingKind::Bool, json!(true)) },
        ];
        for s in bad {
            assert!(s.check().is_err(), "{s:?}");
        }
    }

    #[test]
    fn effective_values_fall_back_to_defaults_and_drop_unknown_keys() {
        let specs =
            [spec(SettingKind::Bool, json!(true)), SettingSpec { id: "n".into(), ..spec(SettingKind::Int, json!(1)) }];
        let stored: Map<String, Value> = serde_json::from_value(json!({"s": "wrong type", "n": 7, "gone": 1})).unwrap();
        assert_eq!(Value::Object(effective(&specs, &stored)), json!({"s": true, "n": 7}));
    }
}
