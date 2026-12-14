//! `extkit`: the offline developer tool for Drin extensions. It never uses the network and never starts other
//! programs; it writes files only through `app_io` (atomically).

mod highlight;
mod locale;
mod pack;
mod run;
mod scaffold;

use std::{path::PathBuf, process::ExitCode};

const USAGE: &str = "extkit: build, sign, check, run and test Drin extensions (offline)

  extkit new <dir> --id <publisher.name> [--sdk <path>]   scaffold a Rust extension
  extkit pack <manifest.json> <module.wasm> -o <out.dpx>  embed the manifest, check, print the SHA-256
  extkit pack <manifest.json> --data-only -o <out.dpx>    declarative only, with optional --locale-font <file>
  extkit locale-export                                   print the English translation catalog
  extkit locale-check <manifest.json>                    check translation keys and placeholders
  extkit check <pkg.dpx>                                  validate package without local policy or trust settings
  extkit install [--disabled] <pkg.dpx>                   install a package into Drin's extensions folder
  extkit inspect <pkg.dpx>                                manifest, imports, signature, hash
  extkit keygen <name>                                    write <name>.secret (owner-only on Unix) and <name>.public
  extkit sign <pkg.dpx> --key <name.secret>               sign in place (replaces an older signature)
  extkit run <pkg.dpx> <call> [id] <input> [--set k=v]... run one call in the real sandbox, with a trace
  extkit decode <pkg.dpx> <codec> <in-file> [-o out.md]   decode a binary document via a codec extension
  extkit encode <pkg.dpx> <codec> <in.md> -o <out-file>   encode UTF-8 text into a binary document via a codec
  extkit test <pkg.dpx> <cases-dir>                       run every *.case golden test
  extkit highlight <pkg.dpx> <file>                       show each token a package grammar colours

calls: command <id> | format | minify | validate | preview | complete <provider> | spell <provider> |
       status <provider> | outline <provider>   (spell input: one word per line)";

/// Why a command stopped; the exit code tells scripts what kind of failure it was.
#[derive(Debug)]
pub enum Failure {
    Usage(String),
    /// The extension reported an error (it stays usable).
    Reported(String),
    /// The sandbox refused or disabled the extension, or a check failed.
    Refused(String),
}

impl From<extensions::ExtError> for Failure {
    fn from(e: extensions::ExtError) -> Self {
        Failure::Refused(e.to_string())
    }
}

impl From<app_io::IoError> for Failure {
    fn from(e: app_io::IoError) -> Self {
        Failure::Refused(e.to_string())
    }
}

/// Takes the value after `--flag` out of `args`.
fn take_flag(args: &mut Vec<String>, flag: &str) -> Result<Option<String>, Failure> {
    let Some(i) = args.iter().position(|a| a == flag) else { return Ok(None) };
    if i + 1 >= args.len() {
        return Err(Failure::Usage(format!("{flag} needs a value")));
    }
    args.remove(i);
    Ok(Some(args.remove(i)))
}

fn dispatch(mut args: Vec<String>) -> Result<(), Failure> {
    if args.is_empty() || args[0] == "--help" || args[0] == "help" {
        println!("{USAGE}");
        return Ok(());
    }
    let command = args.remove(0);
    let path = |args: &[String], i: usize| -> Result<PathBuf, Failure> {
        args.get(i).map(PathBuf::from).ok_or_else(|| Failure::Usage(format!("`{command}` needs more arguments")))
    };
    match command.as_str() {
        "new" => {
            let id =
                take_flag(&mut args, "--id")?.ok_or_else(|| Failure::Usage("new needs --id publisher.name".into()))?;
            let sdk = take_flag(&mut args, "--sdk")?.map(PathBuf::from);
            scaffold::new(&path(&args, 0)?, &id, sdk)
        }
        "pack" => {
            let out = take_flag(&mut args, "-o")?.ok_or_else(|| Failure::Usage("pack needs -o <out.dpx>".into()))?;
            let data_only = args.iter().position(|a| a == "--data-only").map(|i| args.remove(i)).is_some();
            let font = take_flag(&mut args, "--locale-font")?.map(PathBuf::from);
            let module = if data_only { None } else { Some(path(&args, 1)?) };
            pack::pack(&path(&args, 0)?, module.as_deref(), font.as_deref(), &PathBuf::from(out))
        }
        "locale-export" if args.is_empty() => {
            locale::export();
            Ok(())
        }
        "locale-check" => locale::check(&path(&args, 0)?),
        "check" => pack::check(&path(&args, 0)?),
        "install" => {
            let disabled = args.iter().position(|a| a == "--disabled").map(|i| args.remove(i)).is_some();
            pack::install_pkg(&path(&args, 0)?, disabled)
        }
        "inspect" => pack::inspect(&path(&args, 0)?),
        "keygen" => pack::keygen(args.first().ok_or_else(|| Failure::Usage("keygen needs a name".into()))?),
        "sign" => {
            let key = take_flag(&mut args, "--key")?
                .ok_or_else(|| Failure::Usage("sign needs --key <name.secret>".into()))?;
            pack::sign(&path(&args, 0)?, &PathBuf::from(key))
        }
        "run" => run::run_command(args),
        "decode" => {
            let out = take_flag(&mut args, "-o")?.map(PathBuf::from);
            let pkg = path(&args, 0)?;
            let codec = args.get(1).ok_or_else(|| Failure::Usage("decode needs <codec>".into()))?.clone();
            let input = path(&args, 2)?;
            run::decode_command(&pkg, &codec, &input, out.as_deref())
        }
        "encode" => {
            let out = take_flag(&mut args, "-o")?.ok_or_else(|| Failure::Usage("encode needs -o <out-file>".into()))?;
            let pkg = path(&args, 0)?;
            let codec = args.get(1).ok_or_else(|| Failure::Usage("encode needs <codec>".into()))?.clone();
            let input = path(&args, 2)?;
            run::encode_command(&pkg, &codec, &input, &PathBuf::from(out))
        }
        "test" => run::test(&path(&args, 0)?, &path(&args, 1)?),
        "highlight" => highlight::highlight(&path(&args, 0)?, &path(&args, 1)?),
        other => Err(Failure::Usage(format!("unknown command `{other}`"))),
    }
}

fn main() -> ExitCode {
    match dispatch(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(m)) => {
            eprintln!("extkit: {m}\n\n{USAGE}");
            ExitCode::from(64)
        }
        Err(Failure::Reported(m)) => {
            eprintln!("extkit: {m}");
            ExitCode::from(1)
        }
        Err(Failure::Refused(m)) => {
            eprintln!("extkit: {m}");
            ExitCode::from(2)
        }
    }
}
