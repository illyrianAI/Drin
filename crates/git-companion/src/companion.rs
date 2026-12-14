//! Bounded stdio entry point for the native Git companion.

use super::{native, Request, Response, MAX_REQUEST, MAX_RESPONSE};
use std::io::{self, Read, Write};

pub fn run() -> io::Result<()> {
    #[cfg(unix)]
    apply_rlimits()?;

    let mut input = Vec::new();
    io::stdin().lock().take(MAX_REQUEST as u64 + 1).read_to_end(&mut input)?;
    let response = if input.len() > MAX_REQUEST {
        Response::Error("Git request exceeds the review limit".into())
    } else {
        match serde_json::from_slice::<Request>(&input) {
            Ok(request) => native::handle(request).unwrap_or_else(Response::Error),
            Err(_) => Response::Error("Invalid Git companion request".into()),
        }
    };
    let output = serde_json::to_vec(&response)?;
    if output.len() > MAX_RESPONSE {
        return Err(io::Error::other("Git response exceeds the review limit"));
    }
    io::stdout().lock().write_all(&output)
}

#[cfg(unix)]
fn apply_rlimits() -> io::Result<()> {
    use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};

    #[cfg(target_os = "linux")]
    let limits = [(Resource::As, 512 * 1024 * 1024), (Resource::Cpu, 8), (Resource::Core, 0)];
    #[cfg(not(target_os = "linux"))]
    let limits = [(Resource::Cpu, 8), (Resource::Core, 0)];

    for (resource, ceiling) in limits {
        let current = getrlimit(resource);
        let maximum = current.maximum.map_or(ceiling, |limit| limit.min(ceiling));
        let current = current.current.map_or(maximum, |limit| limit.min(maximum));
        setrlimit(resource, Rlimit { current: Some(current), maximum: Some(maximum) })?;
    }
    Ok(())
}
