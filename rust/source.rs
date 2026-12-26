//! Where the panel's events come from.
//!
//! Each source reads JSON lines on its own thread and hands every event to a
//! callback. A script is a file of events, one per line, that may also hold
//! pauses: a line `{"wait": 1200}` waits 1.2 seconds before the next event.
//! Blank lines and lines starting with `//` are skipped. With `-` as the file,
//! events are read from standard input as they arrive, which is how a session
//! process can feed the panel.

use crate::events::Event;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};
use std::thread;
use std::time::Duration;

/// One line of a script: an event to apply, a pause, or nothing.
#[derive(Debug)]
pub enum Item {
    Event(Event),
    Wait(Duration),
    Skip,
}

pub fn read_line(line: &str) -> Result<Item, String> {
    let line = line.trim();
    if line.is_empty() || line.starts_with("//") {
        return Ok(Item::Skip);
    }
    let value: Value = serde_json::from_str(line).map_err(|e| format!("{e}: {line}"))?;
    if let Some(ms) = value.get("wait").and_then(Value::as_u64) {
        return Ok(Item::Wait(Duration::from_millis(ms)));
    }
    serde_json::from_value(value).map(Item::Event).map_err(|e| format!("{e}: {line}"))
}

/// Starts reading `path` (or standard input for `-`) on a thread.
pub fn spawn(path: String, mut on_event: impl FnMut(Event) + Send + 'static) -> std::io::Result<()> {
    let input: Box<dyn Read + Send> =
        if path == "-" { Box::new(std::io::stdin()) } else { Box::new(std::fs::File::open(&path)?) };
    thread::spawn(move || {
        for line in BufReader::new(input).lines() {
            let Ok(line) = line else { break };
            match read_line(&line) {
                Ok(Item::Event(e)) => on_event(e),
                Ok(Item::Wait(d)) => thread::sleep(d),
                Ok(Item::Skip) => {}
                Err(err) => eprintln!("steer: skipped a line: {err}"),
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_lines() {
        assert!(matches!(read_line("{\"wait\": 250}"), Ok(Item::Wait(d)) if d == Duration::from_millis(250)));
        assert!(matches!(read_line("// a note"), Ok(Item::Skip)));
        assert!(matches!(read_line(""), Ok(Item::Skip)));
        assert!(matches!(read_line(r#"{"type":"listener","state":"open"}"#), Ok(Item::Event(Event::Listener { .. }))));
        assert!(read_line("not json").is_err());
    }

    #[test]
    fn the_demo_script_reads_cleanly() {
        let script = include_str!("demo.jsonl");
        for line in script.lines() {
            read_line(line).unwrap();
        }
    }
}
