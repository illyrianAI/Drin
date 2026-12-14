//! Approved font assets for optional offline display languages. The type selects a
//! compiled-in digest, so a package can never supply its own trust anchor.

use crate::{manifest::Manifest, ExtError};
use plugin_host::{package, sha256};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LocaleFont {
    NotoSansSc,
    NotoSansJp,
    NotoSansArabic,
}

impl LocaleFont {
    fn digest(self) -> &'static str {
        match self {
            Self::NotoSansSc => "8fbc47fc642bb53c730e134ac10e2e4b329e08e1d709401d5fbad32ac80f3245",
            Self::NotoSansJp => "faf12e65dfcd023160b673d2f1de3184b76fe344d504ccb30216a7e74b6a7454",
            Self::NotoSansArabic => "857b4ceb1146b6074c7594519bdf91707c0e882d1bc5d2f0263378aed4467c06",
        }
    }

    fn accepts(self, bytes: &[u8]) -> bool {
        sha256::hex(bytes) == self.digest()
    }

    /// Reads a pinned asset from the selected locale's registered package.
    pub fn load(self, path: &Path) -> Result<Vec<u8>, ExtError> {
        let (bytes, _) = app_io::files::read_limited(path, package::MAX_PACKAGE_BYTES as u64)?;
        let parsed = package::parse(&bytes)?;
        parsed
            .locale_font
            .filter(|bytes| self.accepts(bytes))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| ExtError::Manifest("missing or unapproved locale font".into()))
    }
}

pub(crate) fn validate(bytes: Option<&[u8]>, manifest: &Manifest) -> Result<(), ExtError> {
    let mut fonts = manifest.contributes.locales.iter().filter_map(|locale| locale.font);
    let font = fonts.next();
    if let (Some(font), Some(bytes)) = (font, bytes) {
        if manifest.contributes.is_declarative() && fonts.all(|other| other == font) && font.accepts(bytes) {
            return Ok(());
        }
    } else if font.is_none() && bytes.is_none() {
        return Ok(());
    }
    Err(ExtError::Manifest("a data-only locale font must match its approved asset exactly".into()))
}
