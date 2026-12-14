//! `drin-mcp`: offline stdio MCP (`2024-11-05`) server exposing Drin's formatters, validators,
//! multi-CPU folder search, and Wasm `.dpx` inspection/execution over newline-delimited JSON-RPC.

use drin_mcp::{
    protocol::{error_line, Server},
    sandbox::Sandbox,
};
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
    process::ExitCode,
};

pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineRead {
    Eof,
    Ok,
    TooLong,
}

const USAGE: &str = "drin-mcp: offline stdio MCP server for Drin (zero network, read-only)

  drin-mcp [--root <dir>]   confine file/search/dpx reads to <dir> (default: current directory)
  drin-mcp --help           show this help
  drin-mcp --version        print version";

/// Reads one newline-terminated line into `buf`, never growing `buf` beyond `max_bytes`.
/// If the incoming line exceeds `max_bytes`, drains until `\n` (or EOF) and returns `LineRead::TooLong`.
fn read_bounded_line<R: BufRead>(reader: &mut R, buf: &mut Vec<u8>, max_bytes: usize) -> io::Result<LineRead> {
    buf.clear();
    let mut overflowing = false;
    loop {
        let avail = reader.fill_buf()?;
        if avail.is_empty() {
            return Ok(if overflowing {
                LineRead::TooLong
            } else if buf.is_empty() {
                LineRead::Eof
            } else {
                LineRead::Ok
            });
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            if !overflowing {
                if buf.len().saturating_add(pos) > max_bytes {
                    overflowing = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(&avail[..pos]);
                }
            }
            reader.consume(pos + 1);
            return Ok(if overflowing { LineRead::TooLong } else { LineRead::Ok });
        }
        let len = avail.len();
        if !overflowing {
            if buf.len().saturating_add(len) > max_bytes {
                overflowing = true;
                buf.clear();
            } else {
                buf.extend_from_slice(avail);
            }
        }
        reader.consume(len);
    }
}

fn parse_root(args: &[String]) -> Result<Option<PathBuf>, String> {
    let mut root: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                let val = args.get(i + 1).ok_or("--root needs a directory path")?;
                root = Some(PathBuf::from(val));
                i += 2;
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    Ok(root)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        eprintln!("drin-mcp {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let root = match parse_root(&args) {
        Ok(Some(p)) => p,
        Ok(None) => match std::env::current_dir() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("drin-mcp: cannot determine current directory: {e}");
                return ExitCode::from(1);
            }
        },
        Err(msg) => {
            eprintln!("drin-mcp: {msg}\n\n{USAGE}");
            return ExitCode::from(64);
        }
    };
    let sandbox = match Sandbox::new(&root) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("drin-mcp: {e}");
            return ExitCode::from(64);
        }
    };

    let mut srv = Server::new(sandbox);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = io::BufWriter::new(stdout.lock());
    let mut buf = Vec::with_capacity(8192);

    loop {
        match read_bounded_line(&mut reader, &mut buf, MAX_LINE_BYTES) {
            Ok(LineRead::Eof) => break,
            Ok(LineRead::TooLong) => {
                let err = error_line(serde_json::Value::Null, -32600, "request exceeds 4 MiB line limit");
                if writeln!(writer, "{err}").is_err() || writer.flush().is_err() {
                    break;
                }
            }
            Ok(LineRead::Ok) => {
                let line = String::from_utf8_lossy(&buf);
                if let Some(resp) = srv.handle_line(&line) {
                    if writeln!(writer, "{resp}").is_err() || writer.flush().is_err() {
                        break;
                    }
                }
                if buf.capacity() > 256 * 1024 {
                    buf = Vec::with_capacity(8192);
                }
            }
            Err(_) => break,
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn bounded_line_reader_handles_normal_eof_and_hostile_oversized_lines() {
        let mut payload = b"first\n".to_vec();
        payload.extend(std::iter::repeat_n(b'x', 128));
        payload.push(b'\n');
        payload.extend_from_slice(b"last_no_nl");

        let mut reader = Cursor::new(payload);
        let mut buf = Vec::new();
        assert_eq!(read_bounded_line(&mut reader, &mut buf, 64).unwrap(), LineRead::Ok);
        assert_eq!(&buf, b"first");
        assert_eq!(read_bounded_line(&mut reader, &mut buf, 64).unwrap(), LineRead::TooLong);
        assert!(buf.len() <= 64, "oversized line must never grow buf past max_bytes");
        assert_eq!(read_bounded_line(&mut reader, &mut buf, 64).unwrap(), LineRead::Ok);
        assert_eq!(&buf, b"last_no_nl");
        assert_eq!(read_bounded_line(&mut reader, &mut buf, 64).unwrap(), LineRead::Eof);
    }
}
