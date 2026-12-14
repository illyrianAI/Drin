//! Match the OS's preferred UI languages against installed display languages.

use std::sync::OnceLock;

static SYSTEM: OnceLock<Vec<String>> = OnceLock::new();

pub(super) fn requested() -> &'static [String] {
    SYSTEM.get_or_init(|| sys_locale::get_locales().take(32).collect())
}

pub(super) fn normalize(tag: &str) -> String {
    let first = tag.split(['.', '@']).next().unwrap_or_default();
    first.trim().replace('_', "-").to_ascii_lowercase()
}

fn base(tag: &str) -> &str {
    tag.split('-').next().unwrap_or_default()
}

fn script(tag: &str) -> Option<&str> {
    let explicit = tag.split('-').skip(1).find(|part| part.len() == 4 && part.bytes().all(|b| b.is_ascii_lowercase()));
    explicit.or_else(|| {
        if base(tag) != "zh" {
            return None;
        }
        Some(if tag.split('-').any(|part| matches!(part, "tw" | "hk" | "mo")) { "hant" } else { "hans" })
    })
}

pub(super) fn resolve<'a>(requested: &[String], installed: &[(&'a str, &str)]) -> &'a str {
    for language in requested {
        let requested = normalize(language);
        if requested.is_empty() || matches!(requested.as_str(), "c" | "posix") {
            continue;
        }
        if let Some((key, _)) = installed.iter().find(|(_, tag)| normalize(tag) == requested) {
            return key;
        }
        let language = base(&requested);
        let requested_script = script(&requested);
        let compatible = |tag: &str| {
            base(tag) == language
                && match (requested_script, script(tag)) {
                    (Some(left), Some(right)) => left == right,
                    _ => true,
                }
        };
        if let Some((key, _)) = installed.iter().find(|(_, tag)| {
            let tag = normalize(tag);
            compatible(&tag) && requested_script.is_some() && requested_script == script(&tag)
        }) {
            return key;
        }
        if let Some((key, _)) = installed.iter().find(|(_, tag)| {
            let tag = normalize(tag);
            tag == language && compatible(&tag)
        }) {
            return key;
        }
        if let Some((key, _)) = installed.iter().find(|(_, tag)| compatible(&normalize(tag))) {
            return key;
        }
    }
    "en"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_tags_and_scripts_in_os_order() {
        let available = [("en", "en"), ("sq", "sq"), ("sc", "zh-Hans"), ("tc", "zh-Hant"), ("ja", "ja")];
        let choose = |candidate: &str| resolve(&[candidate.into(), "ja-JP".into()], &available);
        assert_eq!(choose("sq_AL.UTF-8"), "sq");
        assert_eq!(choose("zh-TW"), "tc");
        assert_eq!(choose("zh-CN"), "sc");
        assert_eq!(choose("ZH-Hant-MO"), "tc");
        assert_eq!(choose("zh"), "sc");
        assert_eq!(choose("C.UTF-8"), "ja");
        assert_eq!(resolve(&["zh-TW".into()], &[("sc", "zh-Hans"), ("zh", "zh")]), "en");
    }
}
