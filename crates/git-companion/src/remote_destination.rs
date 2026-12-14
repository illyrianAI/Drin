use super::{RemoteDestination as Destination, RemoteTransport as Transport};
use core::net::Ipv6Addr;

pub(super) fn parse(url: &str) -> Option<Destination> {
    if url.is_empty() || url.chars().any(char::is_control) || url.contains('\\') {
        return None;
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        let (transport, default_port) = match scheme {
            "https" => (Transport::Https, 443),
            "ssh" => (Transport::Ssh, 22),
            _ => return None,
        };
        let authority = match transport {
            Transport::Https => rest.split(['/', '?', '#']).next()?,
            Transport::Ssh => {
                let (authority, _) = rest.split_once('/')?;
                authority
            }
        };
        let host_and_port = strip_user(authority, transport)?;
        let (host, remainder) = host_prefix(host_and_port)?;
        let port = if remainder.is_empty() {
            default_port
        } else {
            let port = remainder.strip_prefix(':')?;
            if !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            port.parse().ok()?
        };
        return Destination::new(transport, host, port).ok();
    }

    // A slash before the first colon marks a local path in Git's SCP syntax.
    let (prefix, _) = url.split_once(':')?;
    if prefix.contains('/') {
        return None;
    }
    let host_and_path = if let Some((user, tail)) = url.split_once('@') {
        if user.contains(':') {
            url
        } else if valid_ssh_user(user) {
            tail
        } else {
            return None;
        }
    } else {
        url
    };
    let (host, suffix) = host_prefix(host_and_path)?;
    let path = suffix.strip_prefix(':')?;
    if path.is_empty() || path.starts_with(':') {
        return None;
    }
    Destination::new(Transport::Ssh, host, 22).ok()
}

fn host_prefix(value: &str) -> Option<(&str, &str)> {
    if let Some(value) = value.strip_prefix('[') {
        let (host, suffix) = value.split_once(']')?;
        host.parse::<Ipv6Addr>().ok()?;
        Some((host, suffix))
    } else {
        Some(value.split_at(value.find(':').unwrap_or(value.len())))
    }
}

fn strip_user(authority: &str, transport: Transport) -> Option<&str> {
    let Some((user, host)) = authority.split_once('@') else {
        return Some(authority);
    };
    let valid = match transport {
        Transport::Https => user.bytes().all(|byte| byte.is_ascii_graphic()),
        Transport::Ssh => valid_ssh_user(user),
    };
    (valid && !host.contains('@')).then_some(host)
}

fn valid_ssh_user(user: &str) -> bool {
    !user.is_empty()
        && !user.starts_with('-')
        && user.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_only_supported_unambiguous_destinations() {
        for (url, expected) in [
            ("https://user:password@Git.Example.:8443/path?secret", "https://git.example:8443"),
            ("https://example.com", "https://example.com:443"),
            ("ssh://git@[2001:0DB8::1]:2222/repo", "ssh://[2001:db8::1]:2222"),
            ("git@[2001:0db8::1]:private", "ssh://[2001:db8::1]:22"),
            ("host.example:path@other", "ssh://host.example:22"),
        ] {
            assert_eq!(parse(url).unwrap().to_string(), expected, "{url}");
        }
        for url in [
            "http://example.com",
            "file:///home/repo",
            "ext::ssh victim",
            "./dir:local",
            "https://%65xample.com/repo",
            "https://example.com\\@other.example",
            "https://example.com:0",
            "https://example.com:+443",
            "https://127.1/repo",
            "https://[example.com]/repo",
            "ssh://-oProxyCommand@host/repo",
            "git@host:",
            "https://host:password",
            "ssh://host/path\nextra",
            "ssh://host?ambiguous/path",
            "ssh://host",
        ] {
            assert!(parse(url).is_none(), "{url}");
        }
    }
}
