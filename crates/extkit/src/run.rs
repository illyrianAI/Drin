//! Running a package in the real sandbox (same limits as Drin) and golden `*.case` tests.

use crate::Failure;
use extensions::{install, manifest::Manifest, settings};
use plugin_host::{
    abi::{self, CommandOutcome, Kind, Severity},
    package, HostServices, KvStore, Limits, LogLevel, Plugin,
};
use serde_json::{Map, Value};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

/// Collects log lines so they can be printed after each call.
#[derive(Clone, Default)]
struct Trace {
    lines: Arc<Mutex<Vec<(LogLevel, String)>>>,
}

struct Services {
    trace: Trace,
    kv: Option<KvStore>,
}

impl HostServices for Services {
    fn log(&mut self, level: LogLevel, message: &str) {
        self.trace.lines.lock().unwrap_or_else(|p| p.into_inner()).push((level, message.to_owned()));
    }
    fn storage(&mut self) -> Option<&mut KvStore> {
        self.kv.as_mut()
    }
}

/// A loaded, activated package.
struct Loaded {
    plugin: Plugin,
    trace: Trace,
    manifest: Manifest,
}

fn load(pkg: &Path, overrides: &Map<String, Value>) -> Result<Loaded, Failure> {
    let (bytes, _) = app_io::files::read_limited(pkg, package::MAX_PACKAGE_BYTES as u64)?;
    let parsed = package::parse(&bytes).map_err(|e| Failure::Refused(e.to_string()))?;
    let manifest = Manifest::parse(parsed.manifest)?;
    let grants = install::grants(&manifest);
    let trace = Trace::default();
    let services = Services { trace: trace.clone(), kv: grants.storage.then(KvStore::default) };
    let limits = Limits { memory_bytes: manifest.limits.memory_mib as usize * 1024 * 1024, ..Limits::default() };
    let mut plugin = Plugin::load(&bytes, limits, grants, Box::new(services), &manifest.id, &manifest.name)
        .map_err(|e| Failure::Refused(e.to_string()))?;
    let values = settings::effective(&manifest.contributes.settings, overrides);
    let response = plugin
        .request(Kind::Activate, &abi::activate_meta(&values), "")
        .map_err(|e| Failure::Refused(e.to_string()))?;
    if let Err(r) = abi::reported(response).map_err(|e| Failure::Refused(e.to_string()))? {
        return Err(Failure::Reported(format!("activation failed: {}", r.message)));
    }
    Ok(Loaded { plugin, trace, manifest })
}

pub fn decode_command(pkg: &Path, codec_id: &str, input: &Path, out: Option<&Path>) -> Result<(), Failure> {
    let mut loaded = load(pkg, &Map::new())?;
    let declared = loaded
        .manifest
        .contributes
        .codecs
        .iter()
        .find(|c| c.id == codec_id)
        .ok_or_else(|| Failure::Usage(format!("unknown codec id `{codec_id}`")))?;
    if !declared.decode {
        return Err(Failure::Usage(format!("codec `{codec_id}` does not support decode")));
    }
    let (bytes, _) = app_io::files::read_limited(input, 32 * 1024 * 1024)?;
    let filename = input.file_name().and_then(|n| n.to_str());
    let meta = abi::codec_meta(codec_id, filename);
    let response = loaded.plugin.request_decode(&meta, &bytes, None).map_err(|e| Failure::Refused(e.to_string()))?;
    let ok = match abi::reported(response).map_err(|e| Failure::Refused(e.to_string()))? {
        Ok(r) => abi::decode_codec_decode(r).map_err(|e| Failure::Refused(e.to_string()))?,
        Err(r) => return Err(Failure::Reported(r.message)),
    };
    let stats = loaded.plugin.stats();
    if let Some(out_path) = out {
        app_io::files::write_atomic(out_path, ok.text.as_bytes())?;
    } else {
        print!("{}", ok.text);
    }
    eprintln!(
        "ok: lossy={} warnings={} bytes={} fuel={} elapsed={}ms",
        ok.lossy,
        ok.warnings.len(),
        ok.text.len(),
        stats.fuel,
        stats.elapsed.as_millis()
    );
    for w in &ok.warnings {
        eprintln!("warning: {w}");
    }
    Ok(())
}

pub fn encode_command(pkg: &Path, codec_id: &str, input: &Path, out: &Path) -> Result<(), Failure> {
    let mut loaded = load(pkg, &Map::new())?;
    let declared = loaded
        .manifest
        .contributes
        .codecs
        .iter()
        .find(|c| c.id == codec_id)
        .ok_or_else(|| Failure::Usage(format!("unknown codec id `{codec_id}`")))?;
    if !declared.encode {
        return Err(Failure::Usage(format!("codec `{codec_id}` does not support encode")));
    }
    let (bytes, _) = app_io::files::read_limited(input, 16 * 1024 * 1024)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| Failure::Usage("input file is not valid UTF-8".into()))?;
    let filename = out.file_name().and_then(|n| n.to_str());
    let meta = abi::codec_meta(codec_id, filename);
    let response = loaded.plugin.request_encode(&meta, text, None).map_err(|e| Failure::Refused(e.to_string()))?;
    let ok = match abi::reported_binary(response).map_err(|e| Failure::Refused(e.to_string()))? {
        Ok(r) => r.payload,
        Err(r) => return Err(Failure::Reported(r.message)),
    };
    let stats = loaded.plugin.stats();
    app_io::files::write_atomic(out, &ok)?;
    eprintln!("ok: wrote {} bytes fuel={} elapsed={}ms", ok.len(), stats.fuel, stats.elapsed.as_millis());
    Ok(())
}

/// Parses `command <id>`, `format`, `minify`, `validate`, `preview`.
fn call_of(words: &[&str]) -> Result<(Kind, Option<String>), Failure> {
    match words {
        ["command", id] => Ok((Kind::Command, Some((*id).to_owned()))),
        ["format"] => Ok((Kind::Format, None)),
        ["format", id] => Ok((Kind::Format, Some((*id).to_owned()))),
        ["minify"] => Ok((Kind::Minify, None)),
        ["minify", id] => Ok((Kind::Minify, Some((*id).to_owned()))),
        ["validate"] => Ok((Kind::Validate, None)),
        ["validate", id] => Ok((Kind::Validate, Some((*id).to_owned()))),
        ["preview"] => Ok((Kind::Preview, None)),
        ["preview", id] => Ok((Kind::Preview, Some((*id).to_owned()))),
        ["complete", id] => Ok((Kind::Complete, Some((*id).to_owned()))),
        ["spell", id] => Ok((Kind::Spell, Some((*id).to_owned()))),
        ["status", id] => Ok((Kind::Status, Some((*id).to_owned()))),
        ["outline", id] => Ok((Kind::Outline, Some((*id).to_owned()))),
        _ => Err(Failure::Usage(format!("unknown call `{}`", words.join(" ")))),
    }
}

/// Runs one call and renders its result the way `run` prints it and `*.case` files expect it.
fn call(loaded: &mut Loaded, kind: Kind, id: Option<&str>, input: &str) -> Result<String, Failure> {
    let format_call = matches!(kind, Kind::Format | Kind::Minify | Kind::Validate | Kind::Preview);
    if format_call {
        if let Some(requested) = id {
            let declared = loaded
                .manifest
                .contributes
                .formats
                .iter()
                .find(|f| f.id == requested)
                .ok_or_else(|| Failure::Usage(format!("unknown format id `{requested}`")))?;
            if !declared.supports(kind) {
                return Err(Failure::Usage(format!("format `{requested}` does not support {}", kind.label())));
            }
        }
    }
    // Like Drin, completion gets the word before the end of the input as its prefix.
    let prefix: String = input
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let meta = match (kind, id) {
        (Kind::Complete, Some(id)) => abi::complete_meta(id, &prefix),
        (Kind::Spell | Kind::Status | Kind::Outline, Some(id)) => abi::provider_meta(id),
        (_, Some(id)) if format_call => abi::format_meta(id),
        (_, Some(id)) => abi::command_meta(id),
        (_, None) if format_call => match loaded.manifest.contributes.formats.as_slice() {
            [declaration] => {
                if !declaration.supports(kind) {
                    return Err(Failure::Usage(format!(
                        "format `{}` does not support {}",
                        declaration.id,
                        kind.label()
                    )));
                }
                abi::format_meta(&declaration.id)
            }
            [] => return Err(Failure::Usage("package declares no format capability".into())),
            _ => return Err(Failure::Usage("format id is required when package declares multiple formats".into())),
        },
        (_, None) => abi::format_meta(&loaded.plugin.manifest.id),
    };
    let response = loaded.plugin.request(kind, &meta, input).map_err(|e| Failure::Refused(e.to_string()))?;
    let stats = loaded.plugin.stats();
    eprintln!("{}", extensions::log::trace(&format!("[call] {}", kind.label()), &stats));
    for (level, line) in loaded.trace.lines.lock().unwrap_or_else(|p| p.into_inner()).drain(..) {
        eprintln!("[log]  {:<5} {line}", level.label());
    }
    let bad = |e: plugin_host::PluginError| Failure::Refused(e.to_string());
    let response = match abi::reported(response).map_err(bad)? {
        Ok(r) => r,
        Err(r) => {
            let at = r.line.map(|l| format!(" (line {l}, col {})", r.col.unwrap_or(1))).unwrap_or_default();
            return Err(Failure::Reported(format!("error: {}{at}", r.message)));
        }
    };
    Ok(match kind {
        Kind::Command => match abi::decode_command(response).map_err(bad)? {
            CommandOutcome::Replace(text) => text,
            CommandOutcome::Message(m) => format!("message: {m}"),
            CommandOutcome::Nothing => String::new(),
        },
        Kind::Validate => {
            let found = abi::decode_diagnostics(&response).map_err(bad)?;
            if found.is_empty() {
                "ok".into()
            } else {
                found
                    .iter()
                    .map(|f| {
                        let severity = match f.severity {
                            Severity::Error => "error",
                            Severity::Warning => "warning",
                            Severity::Info => "info",
                        };
                        format!("{severity} {}:{} {}", f.line, f.col, f.message)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        Kind::Complete => abi::decode_completions(&response)
            .map_err(bad)?
            .iter()
            .map(|c| match &c.detail {
                Some(d) => format!("{}\t{d}", c.label),
                None => c.label.clone(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Kind::Spell => abi::decode_spelling(&response)
            .map_err(bad)?
            .iter()
            .map(|m| format!("{}: {}", m.word, m.suggestions.join(", ")))
            .collect::<Vec<_>>()
            .join("\n"),
        Kind::Status => abi::decode_status(&response).map_err(bad)?.unwrap_or_default(),
        Kind::Outline => abi::decode_outline(&response)
            .map_err(bad)?
            .iter()
            .map(|o| format!("{} {} {}", o.line, o.level, o.title))
            .collect::<Vec<_>>()
            .join("\n"),
        Kind::Preview => {
            abi::decode_preview(response.clone()).map_err(bad)?;
            let meta = Value::Object(response.meta).to_string();
            if response.payload.is_empty() {
                meta
            } else {
                format!("{meta}\n{}", response.payload)
            }
        }
        _ => response.payload,
    })
}

/// `extkit run <pkg> <call> [id] <input> [--set k=v]...`
pub fn run_command(mut args: Vec<String>) -> Result<(), Failure> {
    let mut overrides = Map::new();
    let mut format_id = None;
    while let Some(i) = args.iter().position(|a| a == "--format") {
        let value = args.get(i + 1).cloned().ok_or_else(|| Failure::Usage("--format needs an id".into()))?;
        args.drain(i..=i + 1);
        format_id = Some(value);
    }
    while let Some(i) = args.iter().position(|a| a == "--set") {
        let pair = args.get(i + 1).cloned().ok_or_else(|| Failure::Usage("--set needs key=value".into()))?;
        args.drain(i..=i + 1);
        let (k, v) = pair.split_once('=').ok_or_else(|| Failure::Usage("--set needs key=value".into()))?;
        overrides.insert(k.to_owned(), serde_json::from_str(v).unwrap_or_else(|_| Value::String(v.to_owned())));
    }
    if args.len() < 3 {
        return Err(Failure::Usage("run needs <pkg> <call> [id] <input>".into()));
    }
    let pkg = Path::new(&args[0]).to_owned();
    let input_path = Path::new(&args[args.len() - 1]).to_owned();
    let words: Vec<&str> = args[1..args.len() - 1].iter().map(String::as_str).collect();
    let (kind, mut id) = call_of(&words)?;
    if matches!(kind, Kind::Format | Kind::Minify | Kind::Validate | Kind::Preview) {
        if let Some(format) = format_id {
            if id.is_some() {
                return Err(Failure::Usage("format id supplied twice".into()));
            }
            id = Some(format);
        }
    } else if format_id.is_some() {
        return Err(Failure::Usage("--format applies only to format calls".into()));
    }
    let input = String::from_utf8(app_io::files::read_limited(&input_path, kind.limits().max_input as u64)?.0)
        .map_err(|_| Failure::Usage("the input file is not UTF-8".into()))?;
    let mut loaded = load(&pkg, &overrides)?;
    let out = call(&mut loaded, kind, id.as_deref(), &input)?;
    println!("{out}");
    Ok(())
}

/// One golden test: `kind: <call>`, then `--- input` and `--- expected` blocks.
pub fn parse_case(text: &str) -> Option<(Vec<String>, String, String)> {
    let mut lines = text.lines();
    let kind: Vec<String> = lines.next()?.strip_prefix("kind:")?.split_whitespace().map(str::to_owned).collect();
    let rest: Vec<&str> = lines.collect();
    let input_at = rest.iter().position(|l| *l == "--- input")?;
    let expected_at = rest.iter().position(|l| *l == "--- expected")?;
    if expected_at < input_at {
        return None;
    }
    Some((kind, rest[input_at + 1..expected_at].join("\n"), rest[expected_at + 1..].join("\n")))
}

/// `extkit test <pkg> <dir>`: every `*.case` file, in name order; a fresh instance per case.
pub fn test(pkg: &Path, dir: &Path) -> Result<(), Failure> {
    let mut cases: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| Failure::Usage(format!("{}: {e}", dir.display())))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "case"))
        .collect();
    cases.sort();
    let (mut passed, mut failed) = (0, 0);
    for case in &cases {
        let name = case.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let text = String::from_utf8(app_io::files::read_limited(case, 16 * 1024 * 1024)?.0).unwrap_or_default();
        let Some((kind, input, expected)) = parse_case(&text) else {
            println!("FAIL {name}: not a case file (kind line, `--- input`, `--- expected`)");
            failed += 1;
            continue;
        };
        let words: Vec<&str> = kind.iter().map(String::as_str).collect();
        let outcome = call_of(&words).and_then(|(k, id)| call(&mut load(pkg, &Map::new())?, k, id.as_deref(), &input));
        let actual = match outcome {
            Ok(out) | Err(Failure::Reported(out)) => out,
            Err(Failure::Refused(m) | Failure::Usage(m)) => format!("refused: {m}"),
        };
        // Like the blocks of a case file, a single newline ending the result is not compared.
        if actual.strip_suffix('\n').unwrap_or(&actual) == expected {
            println!("ok   {name}");
            passed += 1;
        } else {
            println!("FAIL {name}\n  expected: {expected:?}\n  actual:   {actual:?}");
            failed += 1;
        }
    }
    println!("{passed} passed, {failed} failed");
    match (failed, cases.is_empty()) {
        (0, false) => Ok(()),
        (0, true) => Err(Failure::Usage(format!("no *.case files in {}", dir.display()))),
        _ => Err(Failure::Reported(format!("{failed} case(s) failed"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_host::testkit::{self, Reply, Script};

    fn package(dir: &Path, script: &Script) -> std::path::PathBuf {
        let pkg = dir.join("p.dpx");
        std::fs::write(
            &pkg,
            package::build(&script.wasm(), testkit::manifest("acme.run", "1.0.0").as_bytes()).unwrap(),
        )
        .unwrap();
        pkg
    }

    #[test]
    fn case_files_parse() {
        let (kind, input, expected) = parse_case("kind: command enc\n--- input\na\nb\n--- expected\nc\n").unwrap();
        assert_eq!((kind, input.as_str(), expected.as_str()), (vec!["command".into(), "enc".into()], "a\nb", "c"));
        assert!(parse_case("--- input\n--- expected\n").is_none());
        assert!(parse_case("kind: format\n--- expected\nx\n--- input\n").is_none());
    }

    #[test]
    fn provider_calls_render_as_text() {
        let dir = tempfile::tempdir().unwrap();
        let script = Script::new()
            .reply(
                testkit::KIND_COMPLETE,
                Reply::ok(r#"{"items":[{"label":"print","detail":"fn"},{"label":"println"}]}"#),
            )
            .reply(testkit::KIND_SPELL, Reply::ok(r#"{"misspelled":[{"word":"teh","suggestions":["the","tech"]}]}"#))
            .reply(testkit::KIND_STATUS, Reply::ok(r#"{"text":"3 words"}"#))
            .reply(testkit::KIND_OUTLINE, Reply::ok(r#"{"items":[{"line":2,"level":1,"title":"Intro"}]}"#));
        let pkg = package(dir.path(), &script);
        let mut loaded = load(&pkg, &Map::new()).unwrap();
        let mut run = |words: &[&str]| {
            let (kind, id) = call_of(words).unwrap();
            call(&mut loaded, kind, id.as_deref(), "x pri").ok()
        };
        assert_eq!(run(&["complete", "w"]), Some("print\tfn\nprintln".into()));
        assert_eq!(run(&["spell", "d"]), Some("teh: the, tech".into()));
        assert_eq!(run(&["status", "c"]), Some("3 words".into()));
        assert_eq!(run(&["outline", "t"]), Some("2 1 Intro".into()));
    }

    #[test]
    fn runs_calls_and_golden_tests() {
        let dir = tempfile::tempdir().unwrap();
        let script = Script::new().reply(testkit::KIND_COMMAND, Reply::upper(r#"{"action":"replace"}"#)).reply(
            testkit::KIND_VALIDATE,
            Reply::ok(r#"{"diagnostics":[{"line":2,"col":3,"severity":"warning","message":"w"}]}"#),
        );
        let pkg = package(dir.path(), &script);
        let mut loaded = load(&pkg, &Map::new()).unwrap();
        assert_eq!(call(&mut loaded, Kind::Command, Some("cmd"), "abc").ok(), Some("ABC".into()));
        assert_eq!(call(&mut loaded, Kind::Validate, None, "x").ok(), Some("warning 2:3 w".into()));
        let cases = dir.path().join("cases");
        std::fs::create_dir(&cases).unwrap();
        std::fs::write(cases.join("a.case"), "kind: command cmd\n--- input\nhi\n--- expected\nHI\n").unwrap();
        assert!(test(&pkg, &cases).is_ok());
        std::fs::write(cases.join("b.case"), "kind: command cmd\n--- input\nhi\n--- expected\nhi\n").unwrap();
        assert!(matches!(test(&pkg, &cases), Err(Failure::Reported(_))));
        let input = dir.path().join("in.txt");
        std::fs::write(&input, "x").unwrap();
        let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(run_command(args(&[pkg.to_str().unwrap(), "command", "cmd", input.to_str().unwrap(), "--set", "a=1"]))
            .is_ok());
        assert!(matches!(
            run_command(args(&[pkg.to_str().unwrap(), "explode", input.to_str().unwrap()])),
            Err(Failure::Usage(_))
        ));
    }
}

#[cfg(test)]
#[path = "run_format_tests.rs"]
mod format_tests;
