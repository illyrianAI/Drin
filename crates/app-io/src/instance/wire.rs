use super::{InstanceError, OpenRequest, MAX_MESSAGE};
use serde::{Deserialize, Serialize};
use std::{ffi::OsString, path::PathBuf};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Message {
    version: u8,
    #[serde(deserialize_with = "bounded_paths")]
    files: Vec<Vec<u8>>,
    safe_mode: bool,
    development: bool,
}

fn bounded_paths<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Vec<u8>>, D::Error> {
    struct Paths;
    impl<'de> serde::de::Visitor<'de> for Paths {
        type Value = Vec<Vec<u8>>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("at most 128 native paths, totaling at most 128 KiB")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut paths = Vec::new();
            let mut bytes = 0usize;
            while let Some(path) = seq.next_element::<Vec<u8>>()? {
                bytes = bytes.saturating_add(path.len());
                if paths.len() >= 128 || bytes > 128 * 1024 {
                    return Err(serde::de::Error::custom("open-request path limit exceeded"));
                }
                paths.push(path);
            }
            Ok(paths)
        }
    }
    deserializer.deserialize_seq(Paths)
}

pub(super) fn encode(request: &OpenRequest) -> Result<Message, InstanceError> {
    if request.files.len() > 128 || request.files.iter().any(|p| !p.is_absolute()) {
        return Err(InstanceError::Protocol("open requests require at most 128 absolute paths".into()));
    }
    let message = Message {
        version: 1,
        files: request.files.iter().map(|p| path_bytes(p)).collect(),
        safe_mode: request.safe_mode,
        development: request.development,
    };
    if message.files.iter().map(Vec::len).sum::<usize>() > 128 * 1024 {
        return Err(InstanceError::Protocol("open-request paths exceed 128 KiB".into()));
    }
    Ok(message)
}

pub(super) fn decode(bytes: &[u8]) -> Result<OpenRequest, InstanceError> {
    if bytes.len() as u64 > MAX_MESSAGE {
        return Err(InstanceError::Protocol("open request exceeds 1 MiB".into()));
    }
    let message: Message = serde_json::from_slice(bytes).map_err(|e| InstanceError::Protocol(e.to_string()))?;
    if message.version != 1 {
        return Err(InstanceError::Protocol("unsupported open-request version".into()));
    }
    let files = message.files.into_iter().map(bytes_path).collect::<Result<_, _>>()?;
    let request = OpenRequest { files, safe_mode: message.safe_mode, development: message.development };
    encode(&request)?;
    Ok(request)
}

#[cfg(unix)]
fn path_bytes(path: &std::path::Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(unix)]
fn bytes_path(bytes: Vec<u8>) -> Result<PathBuf, InstanceError> {
    use std::os::unix::ffi::OsStringExt;
    if bytes.contains(&0) {
        return Err(InstanceError::Protocol("NUL in open-request path".into()));
    }
    Ok(OsString::from_vec(bytes).into())
}

#[cfg(windows)]
fn path_bytes(path: &std::path::Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().flat_map(u16::to_le_bytes).collect()
}

#[cfg(windows)]
fn bytes_path(bytes: Vec<u8>) -> Result<PathBuf, InstanceError> {
    use std::os::windows::ffi::OsStringExt;
    if !bytes.len().is_multiple_of(2) {
        return Err(InstanceError::Protocol("invalid Windows path encoding".into()));
    }
    let units: Vec<_> = bytes.as_chunks::<2>().0.iter().map(|&b| u16::from_le_bytes(b)).collect();
    if units.contains(&0) {
        return Err(InstanceError::Protocol("NUL in open-request path".into()));
    }
    Ok(OsString::from_wide(&units).into())
}
