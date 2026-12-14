use crate::Failure;
use extensions::manifest::Manifest;
use std::{collections::BTreeMap, path::Path};

const CATALOG: &str = include_str!("../../../docs/extensions/locale-keys.json");

pub fn export() {
    print!("{CATALOG}");
}

pub fn check(path: &Path) -> Result<(), Failure> {
    let (bytes, _) = app_io::files::read_limited(path, plugin_host::package::MAX_MANIFEST_BYTES as u64)?;
    let manifest = Manifest::parse(&bytes)?;
    let catalog: BTreeMap<String, String> =
        serde_json::from_str(CATALOG).map_err(|error| Failure::Refused(error.to_string()))?;
    if manifest.contributes.locales.is_empty() {
        return Err(Failure::Refused("the manifest contributes no locales".into()));
    }
    for locale in &manifest.contributes.locales {
        let mut issues = Vec::new();
        for (key, translated) in locale.strings.iter() {
            let Some(english) = catalog.get(key) else {
                issues.push(format!("{key}: unknown translation key"));
                continue;
            };
            if placeholders(english) != placeholders(translated) {
                issues.push(format!("{key}: placeholders differ from English"));
            }
        }
        if !issues.is_empty() {
            return Err(Failure::Refused(format!("locale {}\n{}", locale.id, issues.join("\n"))));
        }
        println!("{}: {} of {} strings translated", locale.id, locale.strings.len(), catalog.len());
    }
    Ok(())
}

fn placeholders(mut text: &str) -> Vec<&str> {
    let mut names = Vec::new();
    while let Some((_, after)) = text.split_once('{') {
        if let Some(escaped) = after.strip_prefix('{') {
            text = escaped;
            continue;
        }
        let Some((name, rest)) = after.split_once('}') else { break };
        if !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
            names.push(name);
        }
        text = rest;
    }
    names.sort_unstable();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_allow_reordering_and_preserve_repetition() {
        assert_eq!(placeholders("{name} {count} {name} {{escaped}}"), ["count", "name", "name"]);
        assert_eq!(placeholders("{count} {name} {name}"), ["count", "name", "name"]);
    }
}
