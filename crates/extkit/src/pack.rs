//! Packing, checking, inspecting and signing packages, and generating signing keys.

use crate::Failure;
use extensions::{manifest::Manifest, trust, PolicyState};
use plugin_host::package;
use std::path::Path;

#[cfg(test)]
use std::path::PathBuf;
#[cfg(test)]
use std::sync::{Arc, Barrier, Mutex, OnceLock};

#[cfg(test)]
enum KeygenTestHook {
    BeforeSecret(PathBuf, Arc<Barrier>),
    AfterSecretMakePublicDirectory(PathBuf),
}

#[cfg(test)]
static KEYGEN_TEST_HOOK: OnceLock<Mutex<Option<KeygenTestHook>>> = OnceLock::new();

#[cfg(test)]
fn keygen_test_hook(stage: bool, public: &Path) {
    let action = {
        let hook = KEYGEN_TEST_HOOK.get_or_init(|| Mutex::new(None)).lock().unwrap();
        match hook.as_ref() {
            Some(KeygenTestHook::BeforeSecret(expected, barrier)) if !stage && expected == public => {
                Some(Arc::clone(barrier))
            }
            Some(KeygenTestHook::AfterSecretMakePublicDirectory(expected)) if stage && expected == public => None,
            _ => return,
        }
    };
    if let Some(barrier) = action {
        barrier.wait();
    } else {
        std::fs::create_dir(public).unwrap();
    }
}

const MAX_MODULE_BYTES: u64 = package::MAX_PACKAGE_BYTES as u64;

fn read(path: &Path, limit: u64) -> Result<Vec<u8>, Failure> {
    Ok(app_io::files::read_limited(path, limit)?.0)
}

/// Builds and validates the package before atomically writing the inspected bytes.
pub fn pack(
    manifest_path: &Path,
    module_path: Option<&Path>,
    font_path: Option<&Path>,
    out: &Path,
) -> Result<(), Failure> {
    let manifest = read(manifest_path, package::MAX_MANIFEST_BYTES as u64)?;
    Manifest::parse(&manifest)?;
    let module = match module_path {
        Some(path) => read(path, MAX_MODULE_BYTES)?,
        None => package::EMPTY_MODULE.to_vec(),
    };
    let font = font_path.map(|path| read(path, package::MAX_LOCALE_FONT_BYTES as u64)).transpose()?;
    let bytes =
        package::build_with_font(&module, &manifest, font.as_deref()).map_err(|e| Failure::Refused(e.to_string()))?;
    let info = extensions::inspect_bytes(bytes, &[], &PolicyState::Absent)?;
    app_io::files::write_atomic(out, info.bytes())?;
    println!("packed {} {} -> {}", info.manifest.id, info.manifest.version, out.display());
    println!("sha256 {}", info.sha256);
    println!("size   {} bytes (limit {})", info.size, package::MAX_PACKAGE_BYTES);
    Ok(())
}

/// Structural, capability and signature checks without a local installation profile.
pub fn check(pkg: &Path) -> Result<(), Failure> {
    let info = extensions::inspect_file(pkg, &[], &PolicyState::Absent)?;
    println!(
        "ok: {} {} passed package validation (local policy and trust settings excluded)",
        info.manifest.id, info.manifest.version
    );
    println!("signature: {}", info.trust.describe());
    Ok(())
}

pub fn inspect(pkg: &Path) -> Result<(), Failure> {
    let info = extensions::inspect_file(pkg, &[], &PolicyState::Absent)?;
    let m = &info.manifest;
    println!("id          {}", m.id);
    println!("name        {}", m.name);
    println!("version     {}", m.version);
    println!("api         {}", m.api);
    println!("signature   {}", info.trust.describe());
    if let Some(key) = info.trust.key() {
        println!("public key  {key}");
    }
    println!("sha256      {}", info.sha256);
    println!("size        {} bytes", info.size);
    println!("memory      {} MiB", m.limits.memory_mib);
    println!("permissions {}", if m.permissions.is_empty() { "none".into() } else { m.permissions.join(", ") });
    println!("imports     {}", if info.imports.is_empty() { "none".into() } else { info.imports.join(", ") });
    for c in &m.contributes.commands {
        println!("command     {} ({}){}", c.title, c.id, c.key.as_ref().map(|k| format!(" [{k}]")).unwrap_or_default());
    }
    for f in &m.contributes.formats {
        println!("format      {} ({}) .{}", f.name, f.id, f.extensions.join(" ."));
    }
    for s in &m.contributes.settings {
        println!("setting     {} ({}) default {}", s.title, s.id, s.default);
    }
    Ok(())
}

/// Writes `<name>.secret` (the 32-byte seed, hex, owner-only) and `<name>.public` (the public key, hex).
pub fn keygen(name: &str) -> Result<(), Failure> {
    let secret = Path::new(name).with_extension("secret");
    let public = Path::new(name).with_extension("public");
    // Avoid leaving a newly claimed secret behind for the common, non-racing
    // case where the requested public-key path is already occupied. The
    // no-replace publication below still closes the check-then-use race.
    if std::fs::symlink_metadata(&public).is_ok() {
        return Err(Failure::Refused(format!(
            "{} already exists; refusing to overwrite a key (use a different basename)",
            public.display()
        )));
    }
    #[cfg(test)]
    keygen_test_hook(false, &public);
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| Failure::Refused(format!("no randomness available: {e}")))?;
    let pair = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new(seed));
    app_io::files::write_private_no_replace_with(&secret, |w| w.write_all(trust::hex(&seed).as_bytes()))
        .map_err(|error| Failure::Refused(format!("could not claim {secret:?}: {error}")))?;
    #[cfg(test)]
    keygen_test_hook(true, &public);
    if let Err(error) =
        app_io::files::write_no_replace_with(&public, |w| w.write_all(trust::hex(pair.pk.as_ref()).as_bytes()))
    {
        return Err(Failure::Refused(format!(
            "could not publish {public:?}: {error}; the secret key remains at {} — keep it private and backed up; derive its public key with an Ed25519 tool or use a different basename for a new pair",
            secret.display()
        )));
    }
    println!("secret key {} (keep it private and backed up)", secret.display());
    println!("public key {}", public.display());
    println!("fingerprint {}", trust::fingerprint(&trust::hex(pair.pk.as_ref())));
    Ok(())
}

fn read_secret(path: &Path) -> Result<ed25519_compact::KeyPair, Failure> {
    let text = String::from_utf8(read(path, 1024)?).map_err(|_| Failure::Refused("the key file is not text".into()))?;
    let seed = trust::unhex(text.trim())
        .filter(|b| b.len() == 32)
        .ok_or_else(|| Failure::Refused("the key file does not hold a 32-byte hex seed".into()))?;
    let seed = ed25519_compact::Seed::from_slice(&seed).map_err(|_| Failure::Refused("invalid seed".into()))?;
    Ok(ed25519_compact::KeyPair::from_seed(seed))
}

/// Signs the package in place; an existing signature is replaced.
pub fn sign(pkg: &Path, key: &Path) -> Result<(), Failure> {
    let pair = read_secret(key)?;
    let bytes = read(pkg, MAX_MODULE_BYTES)?;
    let unsigned = package::unsigned_part(&bytes).map_err(|e| Failure::Refused(e.to_string()))?;
    let signature = pair.sk.sign(unsigned, None);
    let mut public = [0u8; 32];
    public.copy_from_slice(pair.pk.as_ref());
    let signed = package::append_signature(unsigned, &public, &signature);
    let info = extensions::inspect_bytes(signed, &[], &PolicyState::Absent)?;
    app_io::files::write_atomic(pkg, info.bytes())?;
    println!("signed {} with {}", pkg.display(), trust::fingerprint(&trust::hex(&public)));
    println!("sha256 {}", info.sha256);
    Ok(())
}

/// Installs `pkg` into Drin's extensions directory (optionally starting disabled).
pub fn install_pkg(pkg: &Path, disabled: bool) -> Result<(), Failure> {
    let config = app_io::paths::config_dir()?;
    let root = config.join("extensions");
    let (mut state, _) = extensions::state::State::load(&root);
    let policy = extensions::policy::system_path(|k| std::env::var_os(k), app_io::paths::Platform::current())
        .map_or(PolicyState::Absent, |path| extensions::policy::load(&path));
    let info = extensions::inspect_file(pkg, &state.trusted_keys, &policy)?;
    let id = info.manifest.id.clone();
    let version = info.manifest.version.clone();
    extensions::install::install(&root, &mut state, &info, false)?;
    if disabled {
        if let Some(entry) = state.get_mut(&id) {
            entry.enabled = false;
        }
        state.save(&root)?;
    }
    println!("installed {id} {version} ({})", if disabled { "disabled" } else { "enabled" });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_host::testkit::{self, Script};

    fn fixture(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let manifest = dir.join("extension.json");
        let module = dir.join("m.wasm");
        std::fs::write(&manifest, testkit::manifest("acme.kit", "1.0.0")).unwrap();
        std::fs::write(&module, Script::new().wasm()).unwrap();
        (manifest, module)
    }

    #[test]
    fn pack_check_keygen_sign_inspect() {
        let dir = tempfile::tempdir().unwrap();
        let (manifest, module) = fixture(dir.path());
        let pkg = dir.path().join("p.dpx");
        assert!(pack(&manifest, Some(&module), None, &pkg).is_ok());
        assert!(check(&pkg).is_ok() && inspect(&pkg).is_ok());
        let name = dir.path().join("me");
        assert!(keygen(name.to_str().unwrap()).is_ok());
        assert!(keygen(name.to_str().unwrap()).is_err(), "never overwrites a key");
        assert!(sign(&pkg, &name.with_extension("secret")).is_ok());
        assert!(sign(&pkg, &name.with_extension("secret")).is_ok(), "re-signing replaces the signature");
        let info = extensions::inspect_file(&pkg, &[], &PolicyState::Absent).unwrap();
        let public = std::fs::read_to_string(name.with_extension("public")).unwrap();
        assert_eq!(info.trust.key(), Some(public.as_str()));
        assert!(sign(&pkg, &manifest).is_err(), "not a key file");
    }

    #[test]
    fn concurrent_keygen_has_one_owner_and_matching_pair() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("concurrent");
        let name = name.to_str().unwrap().to_owned();
        let barrier = Arc::new(Barrier::new(2));
        *KEYGEN_TEST_HOOK.get_or_init(|| Mutex::new(None)).lock().unwrap() =
            Some(KeygenTestHook::BeforeSecret(Path::new(&name).with_extension("public"), barrier));
        std::thread::scope(|scope| {
            let first = scope.spawn(|| keygen(&name));
            let second = scope.spawn(|| keygen(&name));
            let results = [first.join().unwrap(), second.join().unwrap()];
            assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
            assert_eq!(results.iter().filter(|result| result.is_err()).count(), 1);
        });
        *KEYGEN_TEST_HOOK.get_or_init(|| Mutex::new(None)).lock().unwrap() = None;
        let secret = Path::new(&name).with_extension("secret");
        let public = Path::new(&name).with_extension("public");
        let pair = read_secret(&secret).unwrap();
        assert_eq!(std::fs::read_to_string(public).unwrap(), trust::hex(pair.pk.as_ref()));
    }

    #[test]
    fn public_failure_preserves_secret_and_reports_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("collision");
        let public = name.with_extension("public");
        *KEYGEN_TEST_HOOK.get_or_init(|| Mutex::new(None)).lock().unwrap() =
            Some(KeygenTestHook::AfterSecretMakePublicDirectory(name.with_extension("public")));
        let error = format!("{:?}", keygen(name.to_str().unwrap()).unwrap_err());
        let secret = name.with_extension("secret");
        assert!(secret.is_file() && public.is_dir());
        assert!(error.contains("secret key remains") && error.contains("different basename"));
        *KEYGEN_TEST_HOOK.get_or_init(|| Mutex::new(None)).lock().unwrap() = None;
    }

    #[test]
    fn existing_public_is_preserved_without_creating_secret() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("occupied");
        let public = name.with_extension("public");
        std::fs::write(&public, "existing-public").unwrap();
        assert!(keygen(name.to_str().unwrap()).is_err());
        assert!(!name.with_extension("secret").exists());
        assert_eq!(std::fs::read_to_string(public).unwrap(), "existing-public");
    }

    #[test]
    fn pack_refuses_bad_manifests_and_modules() {
        let dir = tempfile::tempdir().unwrap();
        let (manifest, module) = fixture(dir.path());
        let pkg = dir.path().join("p.dpx");
        std::fs::write(&manifest, "{}").unwrap();
        assert!(pack(&manifest, Some(&module), None, &pkg).is_err());
        std::fs::write(&manifest, testkit::manifest("acme.kit", "1.0.0")).unwrap();
        std::fs::write(&module, b"not wasm").unwrap();
        assert!(pack(&manifest, Some(&module), None, &pkg).is_err() && !pkg.exists());
        assert!(pack(&manifest, None, None, &pkg).is_err(), "a code extension cannot be packed data-only");
    }
}
