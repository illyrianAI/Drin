//! Command-line options. Everything that is not an option is a file to open; `--` ends options, so a file whose
//! name starts with `--` can still be opened.

use std::{ffi::OsString, path::PathBuf};

pub const USAGE: &str = "usage: drin [--safe-mode] [--extension-dev PACKAGE]... [--] [FILE]...

  --safe-mode, --disable-extensions   start without loading any extension
  --extension-dev PACKAGE             load an extension package for development (needs Developer mode)
  --help                              show this text";

/// Most development packages accepted on one command line.
const MAX_DEV_PACKAGES: usize = 16;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    pub files: Vec<PathBuf>,
    pub safe_mode: bool,
    pub dev_extensions: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Run(Options),
    Help,
    Error(String),
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Parsed {
    let mut options = Options::default();
    let mut args = args.into_iter();
    let mut only_files = false;
    while let Some(arg) = args.next() {
        let flag = arg.to_str().filter(|a| !only_files && a.starts_with("--"));
        match flag {
            None => options.files.push(PathBuf::from(arg)),
            Some("--") => only_files = true,
            Some("--safe-mode" | "--disable-extensions") => options.safe_mode = true,
            Some("--help") => return Parsed::Help,
            Some("--extension-dev") => match args.next() {
                Some(path) if options.dev_extensions.len() < MAX_DEV_PACKAGES => {
                    options.dev_extensions.push(path.into())
                }
                Some(_) => return Parsed::Error(format!("at most {MAX_DEV_PACKAGES} --extension-dev packages")),
                None => return Parsed::Error("--extension-dev needs a package path".into()),
            },
            Some(other) => {
                return Parsed::Error(format!("unknown option `{other}` (use `--` before a file named like an option)"))
            }
        }
    }
    Parsed::Run(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn files_flags_and_the_separator() {
        let Parsed::Run(o) = parse(args(&["a.txt", "--safe-mode", "--extension-dev", "x.dpx", "--", "--weird.txt"]))
        else {
            panic!("expected options");
        };
        assert_eq!(o.files, [PathBuf::from("a.txt"), PathBuf::from("--weird.txt")]);
        assert!(o.safe_mode);
        assert_eq!(o.dev_extensions, [PathBuf::from("x.dpx")]);
        assert_eq!(parse(args(&[])), Parsed::Run(Options::default()));
        let Parsed::Run(o) = parse(args(&["--disable-extensions"])) else { panic!() };
        assert!(o.safe_mode);
    }

    #[test]
    fn help_and_errors() {
        assert_eq!(parse(args(&["--help", "x"])), Parsed::Help);
        assert!(matches!(parse(args(&["--frobnicate"])), Parsed::Error(m) if m.contains("--frobnicate")));
        assert!(matches!(parse(args(&["--extension-dev"])), Parsed::Error(_)));
        let many: Vec<&str> = (0..=MAX_DEV_PACKAGES).flat_map(|_| ["--extension-dev", "p.dpx"]).collect();
        assert!(matches!(parse(args(&many)), Parsed::Error(_)));
        assert!(USAGE.contains("--safe-mode"));
    }
}
