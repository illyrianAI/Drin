//! `extkit highlight <pkg> <file>`: shows how a package's grammar colours a file, one token per line, so grammar
//! authors can see exactly what matched.

use crate::Failure;
use extensions::manifest::Manifest;
use plugin_host::package;
use std::path::Path;

/// `line:col-col kind "text"` for every token of `text` under the language claiming `ext`.
pub fn tokens(manifest: &Manifest, ext: &str, text: &str) -> Result<Vec<String>, Failure> {
    let language = manifest
        .contributes
        .languages
        .iter()
        .find(|l| l.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
        .ok_or_else(|| Failure::Usage(format!("no language in this package claims .{ext}")))?;
    let grammar = language
        .compile_grammar()
        .map_err(Failure::Refused)?
        .ok_or_else(|| Failure::Usage(format!("language `{}` has no grammar", language.id)))?;
    let mut lines = Vec::new();
    for span in grammar.highlight(text) {
        let before = &text[..span.range.start];
        let line = before.matches('\n').count() + 1;
        let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
        let token = &text[span.range.clone()];
        lines.push(format!("{line}:{col}-{} {} {token:?}", col + token.chars().count(), span.kind.name()));
    }
    Ok(lines)
}

pub fn highlight(pkg: &Path, file: &Path) -> Result<(), Failure> {
    let (bytes, _) = app_io::files::read_limited(pkg, package::MAX_PACKAGE_BYTES as u64)?;
    let parsed = package::parse(&bytes).map_err(|e| Failure::Refused(e.to_string()))?;
    let manifest = Manifest::parse(parsed.manifest)?;
    let ext =
        file.extension().and_then(|e| e.to_str()).ok_or_else(|| Failure::Usage("the file has no extension".into()))?;
    let (text, _) = app_io::files::read_limited(file, 64 * 1024)?;
    let text = String::from_utf8(text).map_err(|_| Failure::Usage("the file is not UTF-8".into()))?;
    for line in tokens(&manifest, ext, &text)? {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_tokens_with_positions_and_kinds() {
        let manifest = Manifest::parse(
            br##"{"schema":1,"id":"a.b","version":"1.0.0","name":"N","api":1,"contributes":{"languages":[{"id":"q","name":"Q",
            "extensions":["q"],"grammar":[{"kind":"keyword","words":["select"]},{"kind":"comment","match":"--.*$"}]}]}}"##,
        )
        .unwrap();
        assert_eq!(
            tokens(&manifest, "Q", "x\n  select 1 -- é").unwrap(),
            [r#"2:3-9 keyword "select""#, r#"2:12-16 comment "-- é""#]
        );
        assert!(matches!(tokens(&manifest, "py", ""), Err(Failure::Usage(_))));
    }
}
