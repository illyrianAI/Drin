//! Offline review of explicit repository remotes and URL rewrites.

use super::{remote_destination, sandbox::Sandbox, Remote, RemoteEndpoint, MAX_CHANGES};
use std::{borrow::Cow, collections::BTreeMap};

const MAX_URL_BYTES: usize = 4096;

#[derive(Default)]
struct Configured<'a> {
    urls: Vec<&'a str>,
    push_urls: Vec<&'a str>,
}

#[derive(Default)]
struct Rewrites<'a> {
    bases: BTreeMap<&'a str, usize>,
    prefixes: BTreeMap<&'a str, (usize, &'a str)>,
}

impl<'a> Rewrites<'a> {
    fn insert(&mut self, base: &'a str, prefix: &'a str) {
        // Git groups rules by base and uses the first group on an equal-length match.
        let next_group = self.bases.len();
        let group = *self.bases.entry(base).or_insert(next_group);
        let rule = self.prefixes.entry(prefix).or_insert((group, base));
        if group < rule.0 {
            *rule = (group, base);
        }
    }
}

type Rule<'a> = (&'a str, (usize, &'a str));

fn rewrite<'a>(mut rules: &[Rule<'a>], url: &'a str) -> Option<Cow<'a, str>> {
    let mut best = None;
    for (index, byte) in url.bytes().enumerate() {
        // All remaining prefixes matched the bytes before index. The exact match,
        // if present, sorts before its extensions.
        if let Some(((prefix, (_, base)), tail)) = rules.split_first() {
            if prefix.len() == index {
                best = Some((base, index));
                rules = tail;
            }
        }
        let first = rules.partition_point(|(prefix, _)| prefix.as_bytes().get(index).is_some_and(|&b| b < byte));
        let last = first + rules[first..].partition_point(|(prefix, _)| prefix.as_bytes().get(index) == Some(&byte));
        rules = &rules[first..last];
        if rules.is_empty() {
            break;
        }
    }
    if let Some((prefix, (_, base))) = rules.first() {
        if prefix.len() == url.len() {
            best = Some((base, url.len()));
        }
    }
    let (base, index) = best?;
    let suffix = url.get(index..)?;
    if base.len() + suffix.len() > MAX_URL_BYTES {
        return Some(Cow::Borrowed(""));
    }
    Some(Cow::Owned(format!("{base}{suffix}")))
}

pub(super) fn list(sandbox: &Sandbox<'_>) -> Result<Vec<Remote>, String> {
    let file = sandbox.repository.shared_config_path();
    let output = sandbox.git(
        &[
            std::ffi::OsStr::new("config"),
            std::ffi::OsStr::new("--no-includes"),
            std::ffi::OsStr::new("--null"),
            std::ffi::OsStr::new("--file"),
            &file,
            std::ffi::OsStr::new("--list"),
        ],
        &[],
        false,
    )?;
    if !output.status.success() {
        return Err("Git could not read the repository's remote configuration.".into());
    }
    let config = std::str::from_utf8(&output.stdout).map_err(|_| "Cannot read Git remote configuration as UTF-8")?;
    let clears_empty_urls =
        if config.split_terminator('\0').any(empty_remote_url) { git_clears_empty_urls(sandbox)? } else { false };
    review(config, clears_empty_urls)
}

fn empty_remote_url(entry: &str) -> bool {
    entry
        .strip_suffix('\n')
        .is_some_and(|key| key.starts_with("remote.") && (key.ends_with(".url") || key.ends_with(".pushurl")))
}

fn git_clears_empty_urls(sandbox: &Sandbox<'_>) -> Result<bool, String> {
    // Before Git 2.46, an empty remote URL is another list entry.
    let output = sandbox.git(&["version"], &[], false)?;
    if output.status.success() {
        let version = std::str::from_utf8(&output.stdout)
            .ok()
            .and_then(|text| text.strip_prefix("git version "))
            .and_then(|text| text.split_ascii_whitespace().next());
        if let Some((major, minor)) = version.and_then(|version| {
            let mut components = version.split('.');
            Some((components.next()?.parse::<u32>().ok()?, components.next()?.parse::<u32>().ok()?))
        }) {
            return Ok((major, minor) >= (2, 46));
        }
    }
    Err("Cannot determine how this Git version handles empty remote URLs.".into())
}

fn review(config: &str, clears_empty_urls: bool) -> Result<Vec<Remote>, String> {
    let mut remotes = BTreeMap::<_, Configured<'_>>::new();
    let mut instead = Rewrites::default();
    let mut push_instead = Rewrites::default();
    let mut url_count = 0;
    for entry in config.split_terminator('\0') {
        let (key, value) = entry.split_once('\n').map_or((entry, None), |(key, value)| (key, Some(value)));
        let Some((section, rest)) = key.split_once('.') else { continue };
        let Some((name, field)) = rest.rsplit_once('.') else { continue };
        match section {
            "remote" if valid_name(name) => {
                let target = remotes.entry(name).or_default();
                match field {
                    "url" | "pushurl" => {
                        let value = value.ok_or("A Git remote URL is missing a value.")?;
                        url_count += 1;
                        if url_count > MAX_CHANGES {
                            return Err("Git remote configuration exceeds the review limit.".into());
                        }
                        let urls = if field == "url" { &mut target.urls } else { &mut target.push_urls };
                        if value.is_empty() && clears_empty_urls {
                            urls.clear();
                        } else {
                            urls.push(value);
                        }
                    }
                    _ => {}
                }
            }
            "url" => match field {
                "insteadof" | "pushinsteadof" => {
                    let prefix = value.ok_or("A Git URL rewrite is missing a value.")?;
                    let rewrites = if field == "insteadof" { &mut instead } else { &mut push_instead };
                    rewrites.insert(name, prefix);
                }
                _ => {}
            },
            _ => {}
        }
    }
    if remotes.len() > MAX_CHANGES {
        return Err("Git remote configuration exceeds the review limit.".into());
    }
    let instead: Vec<_> = instead.prefixes.into_iter().collect();
    let push_instead: Vec<_> = push_instead.prefixes.into_iter().collect();
    Ok(remotes.into_iter().map(|(name, remote)| project(name, remote, &instead, &push_instead)).collect())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}

fn project(name: &str, remote: Configured<'_>, instead: &[Rule<'_>], push_instead: &[Rule<'_>]) -> Remote {
    let endpoint = |url: &str| RemoteEndpoint {
        destination: (url.len() <= MAX_URL_BYTES).then(|| remote_destination::parse(url)).flatten(),
    };
    let ordinary = |url: &&str| {
        let effective = rewrite(instead, url);
        endpoint(effective.as_deref().unwrap_or(url))
    };
    let mut push = Vec::new();
    if remote.push_urls.is_empty() {
        push.extend(remote.urls.iter().filter_map(|url| rewrite(push_instead, url)).map(|url| endpoint(&url)));
    }
    if push.is_empty() {
        let urls = if remote.push_urls.is_empty() { &remote.urls } else { &remote.push_urls };
        push.extend(urls.iter().map(ordinary));
    }
    Remote { name: name.into(), fetch: remote.urls.first().map(ordinary), push }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_url_is_retained_on_older_git_and_resets_the_list_on_newer_git() {
        let config = concat!(
            "remote.origin.url\nhttps://legacy.example/path\0",
            "remote.origin.url\n\0",
            "remote.origin.url\nhttps://current.example/path\0",
        );
        let endpoints = |clears| {
            let remotes = review(config, clears).unwrap();
            let [remote] = remotes.as_slice() else { panic!("expected one remote") };
            remote.push.iter().map(|url| url.destination.as_ref().map(ToString::to_string)).collect::<Vec<_>>()
        };
        assert_eq!(
            endpoints(false),
            [Some("https://legacy.example:443".to_owned()), None, Some("https://current.example:443".to_owned())]
        );
        assert_eq!(endpoints(true), [Some("https://current.example:443".to_owned())]);
    }
}
