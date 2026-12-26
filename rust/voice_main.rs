//! Steer's voice: says the worker's messages aloud through Kokoro and goes
//! quiet when the person starts talking (see `voice.rs`).
//!
//! stdin takes JSON lines from the worker and the listener, in any mix:
//!   {"type":"message","text":…}        is said aloud, after any message already being said
//!   {"type":"partial"|"utterance",…}   is the person talking: it stops the voice, and is
//!                                       passed on to stdout, unless it is Steer's own voice
//!                                       heard back, which is dropped
//!   {"type":"say","text":…}            says text aloud, for trying it by hand
//!   {"type":"quiet"}                   stops speaking now
//! Any other line is passed on unchanged. The voice's own events go to stdout as well:
//! speaking (with latency_ms from the message to the first sound), spoken, quiet, echo and error.
//!
//!   { listen --quiet & work "<task>"; } | voice | intent
//!   voice --say "Hello"       say one line and exit
//!
//! STEER_VOICE picks the Kokoro voice (af_heart), STEER_SPEED its speed (1.04) and
//! STEER_LOUDNESS the loudness it is raised to (-14 LUFS at the speakers, or off).

use serde_json::Value;
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use std::io::{BufRead, IsTerminal, Write};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use steer::voice::Voice;

fn out(e: &Value) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{e}");
    let _ = o.flush();
}

fn show(e: &Value) {
    let text = e["text"].as_str().unwrap_or("");
    let line = match e["type"].as_str().unwrap_or("") {
        "speaking" => format!("\x1b[2m[speaking after {} ms]\x1b[0m {text}", e["latency_ms"]),
        "quiet" => format!("\x1b[2m[quiet: {}]\x1b[0m", e["reason"].as_str().unwrap_or("")),
        "echo" => format!("\x1b[2m[echo ignored: {text}]\x1b[0m"),
        "error" => format!("\x1b[31m{}\x1b[0m", e["message"].as_str().unwrap_or("")),
        _ => return,
    };
    eprintln!("{line}");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!("voice [--say \"<text>\"]\n  Speaks message lines from stdin through Kokoro; listener lines quiet it.");
        return;
    }
    let one_line = args.iter().position(|a| a == "--say").map(|i| args.get(i + 1).cloned().unwrap_or_default());
    let live = std::io::stderr().is_terminal();
    // With --say, the process leaves once its line is spoken or fails.
    let leave_on_end = one_line.is_some();
    let voice = Voice::kokoro(Arc::new(move |e: Value| {
        out(&e);
        if live {
            show(&e);
        }
        if leave_on_end && (e["type"] == "spoken" || e["type"] == "error") {
            std::process::exit(if e["type"] == "error" { 1 } else { 0 });
        }
    }));

    // Ctrl-C or SIGTERM silences the voice before leaving.
    let stopping = voice.clone();
    let mut signals = Signals::new([SIGINT, SIGTERM]).expect("signal handlers");
    thread::spawn(move || {
        if signals.forever().next().is_some() {
            stopping.quiet("stopped");
            thread::sleep(Duration::from_millis(50));
            std::process::exit(0);
        }
    });

    if let Some(text) = one_line {
        voice.say(&text);
        loop {
            thread::park();
        }
    }

    let stdin = std::io::stdin();
    let lines = Mutex::new(stdin.lock().lines());
    while let Some(Ok(line)) = lines.lock().unwrap().next() {
        let Ok(ev) = serde_json::from_str::<Value>(&line) else { continue };
        match ev["type"].as_str().unwrap_or("") {
            "message" | "say" => voice.say(ev["text"].as_str().unwrap_or("")),
            "quiet" => {
                voice.quiet("asked");
            }
            _ => {
                if let Some(passed) = voice.hear(ev) {
                    out(&passed);
                }
            }
        }
    }
    // Finish what is being said, then leave.
    while voice.busy() {
        thread::sleep(Duration::from_millis(100));
    }
}
