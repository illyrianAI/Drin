//! Extension internet consent and the destination identity enforced by a host transport.

use crate::{
    runtime::{lock, Inner, Origin},
    state::Installed,
    ExtError, Runtime,
};
use core::net::IpAddr;
use serde::{Deserialize, Serialize};
use std::fmt;

pub const PERMISSION: &str = "internet";
const MAX_DESTINATIONS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Https,
    Ssh,
}

impl fmt::Display for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Https => "https",
            Self::Ssh => "ssh",
        })
    }
}

/// An exact transport, host and port. Construct from the effective remote, before any connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    transport: Transport,
    host: String,
    port: u16,
}

impl Destination {
    pub fn new(transport: Transport, host: &str, port: u16) -> Result<Self, ExtError> {
        let invalid = || ExtError::Policy("invalid internet destination".into());
        if host.is_empty() || host.len() > 253 || port == 0 {
            return Err(invalid());
        }
        let host = if let Ok(ip) = host.parse::<IpAddr>() {
            ip.to_string()
        } else {
            let host = host.strip_suffix('.').unwrap_or(host);
            if host.split('.').all(|label| {
                label.bytes().all(|byte| byte.is_ascii_digit())
                    || label.get(..2).is_some_and(|prefix| prefix.eq_ignore_ascii_case("0x"))
                        && label.bytes().skip(2).all(|byte| byte.is_ascii_hexdigit())
            }) || !host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }) {
                return Err(invalid());
            }
            host.to_ascii_lowercase()
        };
        Ok(Self { transport, host, port })
    }

    pub fn is_valid(&self) -> bool {
        Self::new(self.transport, &self.host, self.port).is_ok_and(|validated| validated == *self)
    }
}

impl fmt::Display for Destination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(f, "{}://[{}]:{}", self.transport, self.host, self.port)
        } else {
            write!(f, "{}://{}:{}", self.transport, self.host, self.port)
        }
    }
}

/// Consent is stored with the exact package pin. An install grants eligibility to ask for destinations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InternetGrant {
    allowed: bool,
    decided: bool,
    destinations: Vec<Destination>,
}

impl InternetGrant {
    pub(crate) fn for_install(allowed: bool) -> Self {
        Self { allowed, decided: allowed, destinations: Vec::new() }
    }

    pub(crate) fn decision(allowed: bool) -> Self {
        Self { allowed, decided: true, destinations: Vec::new() }
    }

    pub fn decided(&self) -> bool {
        self.decided || self.allowed
    }

    pub fn allowed(&self) -> bool {
        self.allowed
    }

    pub fn destinations(&self) -> &[Destination] {
        &self.destinations
    }

    pub(crate) fn validate(&mut self, declared: bool) {
        if !declared {
            *self = Self::default();
            return;
        }
        if !self.allowed {
            self.destinations.clear();
            return;
        }
        self.destinations.truncate(MAX_DESTINATIONS);
        let mut unique = Vec::with_capacity(self.destinations.len());
        for destination in self.destinations.drain(..).filter(Destination::is_valid) {
            if !unique.contains(&destination) {
                unique.push(destination);
            }
        }
        self.destinations = unique;
    }

    pub(crate) fn is_default(&self) -> bool {
        !self.decided()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Denied,
    Ask,
    Allowed,
}

fn access(entry: &Installed, pin: &str, destination: &Destination) -> Access {
    let current = &entry.current;
    if !entry.enabled
        || current.sha256 != pin
        || !current.manifest.has_permission(PERMISSION)
        || !current.internet.allowed()
        || !destination.is_valid()
    {
        Access::Denied
    } else if current.internet.destinations.contains(destination) {
        Access::Allowed
    } else {
        Access::Ask
    }
}

impl Inner {
    pub(crate) fn internet_enabled(&self, entry: &Installed) -> bool {
        self.extensions_enabled()
            && self.policy.extension_internet_allowed()
            && !self.policy.is_blocked(entry.id(), &entry.current.sha256)
            && if self.reserves_git(entry.id()) {
                self.builtin_git_active().is_some()
            } else {
                self.entries.iter().any(|active| {
                    active.id == entry.id()
                        && active.origin == Origin::Installed
                        && active.slot.as_ref().is_none_or(|s| s.status().failure.is_none())
                })
            }
    }
}

impl Inner {
    fn internet_entry(&self, id: &str) -> Option<&Installed> {
        if self.reserves_git(id) {
            self.state.builtin_git.as_ref()
        } else {
            self.state.get(id)
        }
    }
}

fn change_entry<'a>(state: &'a mut crate::state::State, builtin: bool, id: &str) -> Option<&'a mut Installed> {
    if builtin {
        state.builtin_git.as_mut()
    } else {
        state.get_mut(id)
    }
}

impl Runtime {
    /// Whether an install may offer Allow for new internet consent.
    pub fn internet_consent_available(&self) -> bool {
        let inner = self.inner();
        inner.extensions_enabled() && inner.policy.extension_internet_allowed()
    }

    /// Checks the current pin and the runtime's admin, enablement and Safe Mode rules.
    pub fn internet_access(&self, id: &str, pin: &str, destination: &Destination) -> Access {
        let inner = self.inner();
        let Some(entry) = inner.internet_entry(id) else { return Access::Denied };
        if !inner.internet_enabled(entry) {
            return Access::Denied;
        }
        access(entry, pin, destination)
    }

    /// Persists an approval from trusted UI for the exact pin shown to the user.
    pub fn approve_internet(&self, id: &str, pin: &str, destination: Destination) -> Result<(), ExtError> {
        let _install = lock(&self.installs);
        let mut inner = self.inner();
        let denied = || ExtError::Policy("this extension cannot access the internet".into());
        let entry = inner.internet_entry(id).filter(|entry| inner.internet_enabled(entry)).ok_or_else(denied)?;
        match access(entry, pin, &destination) {
            Access::Denied => return Err(denied()),
            Access::Allowed => return Ok(()),
            Access::Ask => {}
        }
        let root = Self::require_root(&inner)?;
        let mut next = inner.state.clone();
        let grant = &mut change_entry(&mut next, inner.reserves_git(id), id).ok_or_else(denied)?.current.internet;
        if grant.destinations.len() >= MAX_DESTINATIONS {
            return Err(ExtError::Limit(format!("at most {MAX_DESTINATIONS} internet destinations per extension")));
        }
        grant.destinations.push(destination);
        next.save(&root)?;
        inner.state = next;
        Ok(())
    }

    /// Enables destination prompts again for the same package shown in trusted UI.
    pub fn allow_internet(&self, id: &str, pin: &str) -> Result<(), ExtError> {
        let _install = lock(&self.installs);
        let mut inner = self.inner();
        let denied = || ExtError::Policy("this extension cannot access the internet".into());
        let entry = inner.internet_entry(id).filter(|entry| inner.internet_enabled(entry)).ok_or_else(denied)?;
        if entry.current.sha256 != pin
            || !entry.current.manifest.has_permission(PERMISSION)
            || inner.reserves_git(id) && !entry.current.internet.decided()
        {
            return Err(denied());
        }
        if entry.current.internet.allowed() {
            return Ok(());
        }
        let root = Self::require_root(&inner)?;
        let mut next = inner.state.clone();
        change_entry(&mut next, inner.reserves_git(id), id).ok_or_else(denied)?.current.internet =
            InternetGrant::for_install(true);
        next.save(&root)?;
        inner.state = next;
        Ok(())
    }

    /// Revokes one destination or all internet consent, including grants saved in the rollback pin.
    pub fn revoke_internet(&self, id: &str, destination: Option<&Destination>) -> Result<(), ExtError> {
        let _install = lock(&self.installs);
        let mut inner = self.inner();
        let root = Self::require_root(&inner)?;
        let mut next = inner.state.clone();
        let builtin = inner.reserves_git(id);
        let entry = change_entry(&mut next, builtin, id).ok_or_else(|| ExtError::NotInstalled(id.into()))?;
        for pin in std::iter::once(&mut entry.current).chain(&mut entry.previous) {
            match destination {
                Some(destination) => pin.internet.destinations.retain(|approved| approved != destination),
                None if builtin => pin.internet = InternetGrant::decision(false),
                None => pin.internet = InternetGrant::default(),
            }
        }
        next.save(&root)?;
        inner.state = next;
        inner.generation += 1;
        Ok(())
    }
}

#[cfg(test)]
#[path = "internet_tests.rs"]
mod tests;
