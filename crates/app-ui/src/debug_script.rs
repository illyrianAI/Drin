//! Developer aid: `DRIN_SCRIPT=format,minify,undo,close drin file` runs commands on the first window one
//! every few seconds, printing the process's resident memory before each step, then quits. Used to check that
//! memory really comes back in the running app.

use crate::commands::Command;
use std::time::{Duration, Instant};

const STEP_GAP: Duration = Duration::from_millis(2200);

pub enum Poll {
    Wait,
    Run(Command),
    Quit,
}

pub struct Script {
    steps: Vec<(&'static str, Option<Command>)>,
    next: usize,
    due: Instant,
}

fn parse(name: &str) -> Option<(&'static str, Option<Command>)> {
    if name == "wait" {
        return Some(("wait", None));
    }
    parse_command(name).map(|(n, c)| (n, Some(c)))
}

fn parse_command(name: &str) -> Option<(&'static str, Command)> {
    Some(match name {
        "format" => ("format", Command::FormatDoc),
        "minify" => ("minify", Command::MinifyDoc),
        "undo" => ("undo", Command::Undo),
        "redo" => ("redo", Command::Redo),
        "save" => ("save", Command::Save),
        "theme" => ("theme", Command::ToggleTheme),
        "wrap" => ("wrap", Command::ToggleWrap),
        "preview" => ("preview", Command::TogglePreview),
        "zoomin" => ("zoomin", Command::ZoomIn),
        "zoomout" => ("zoomout", Command::ZoomOut),
        "close" => ("close", Command::CloseTab),
        "extensions" => ("extensions", Command::ShowExtensions),
        _ => return None,
    })
}

fn rss_mb() -> f64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    statm.split_whitespace().nth(1).and_then(|p| p.parse::<f64>().ok()).map_or(0.0, |p| p * 4096.0 / 1_048_576.0)
}

impl Script {
    pub fn from_env() -> Option<Self> {
        let raw = std::env::var("DRIN_SCRIPT").ok()?;
        let steps: Vec<_> = raw.split(',').filter_map(|s| parse(s.trim())).collect();
        (!steps.is_empty()).then(|| Self { steps, next: 0, due: Instant::now() + STEP_GAP })
    }

    pub fn poll(&mut self, now: Instant) -> Poll {
        if now < self.due {
            return Poll::Wait;
        }
        self.due = now + STEP_GAP;
        match self.steps.get(self.next) {
            Some(&(name, command)) => {
                eprintln!("RSS before {name}: {:.0} MB", rss_mb());
                self.next += 1;
                command.map_or(Poll::Wait, Poll::Run)
            }
            None => {
                eprintln!("RSS at the end: {:.0} MB", rss_mb());
                Poll::Quit
            }
        }
    }
}
