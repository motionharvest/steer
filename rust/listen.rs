//! Steer's listener: streams the microphone to Modulate and runs until stopped.
//! There is no go button: it listens from the moment it starts.
//!
//! stdout carries one JSON event per line (see `listener.rs`) for another
//! process to read. stderr, when it is a terminal, shows a live view: the
//! partial line rewritten in place while you speak, then each finished
//! utterance on its own line.
//!
//!   listen                       listen to the default microphone
//!   listen --source <name>       a specific PulseAudio/PipeWire source
//!   listen --audio-cmd "<cmd>"   read s16le 16 kHz mono from a command instead
//!   listen --quiet               JSON only, no live view
//!
//! While it runs, SIGUSR1 drops the socket to exercise reconnection, and
//! Ctrl-C (SIGINT) or SIGTERM finalises the last utterance and exits.
//!
//! The microphone is read through a `parecord` child process, which PipeWire
//! serves through its PulseAudio layer.

use signal_hook::consts::{SIGINT, SIGTERM, SIGUSR1};
use signal_hook::iterator::Signals;
use std::io::{IsTerminal, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use steer::listener::{self, Event, Listener};

const HELP: &str = "listen [--source <name>] [--audio-cmd \"<cmd>\"] [--quiet] [--url <ws url>]
  Streams the microphone to Modulate; one JSON event per line on stdout.
  SIGUSR1 drops the socket to test reconnection; Ctrl-C finalises and exits.";

struct Opts {
    source: Option<String>,
    audio_cmd: Option<String>,
    quiet: bool,
    url: Option<String>,
}

fn parse_args() -> Opts {
    let mut opts = Opts { source: None, audio_cmd: None, quiet: false, url: None };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--source" => opts.source = args.next(),
            "--audio-cmd" => opts.audio_cmd = args.next(),
            "--quiet" => opts.quiet = true,
            // Another streaming address, such as a local test server.
            "--url" => opts.url = args.next(),
            "-h" | "--help" => {
                eprintln!("{HELP}");
                std::process::exit(0);
            }
            other => {
                eprintln!("Unknown option {other}");
                std::process::exit(2);
            }
        }
    }
    opts
}

/// The live view on stderr: the partial line rewritten in place, finished
/// utterances on their own lines.
struct View {
    partial_shown: bool,
}

impl View {
    fn clear(&mut self, err: &mut impl Write) {
        if self.partial_shown {
            let _ = write!(err, "\r\x1b[2K");
            self.partial_shown = false;
        }
    }

    fn show(&mut self, ev: &Event) {
        let mut err = std::io::stderr().lock();
        match ev {
            Event::Partial { text, .. } => {
                let width = 98;
                let chars: Vec<char> = text.chars().collect();
                let t: String = if chars.len() > width { format!("…{}", chars[chars.len() - (width - 1)..].iter().collect::<String>()) } else { text.clone() };
                let _ = write!(err, "\r\x1b[2K\x1b[2m{t}\x1b[0m");
                self.partial_shown = !text.is_empty();
            }
            Event::Utterance { text, cut, .. } => {
                self.clear(&mut err);
                let _ = writeln!(err, "{text}{}", if *cut { " \x1b[2m(cut off)\x1b[0m" } else { "" });
            }
            Event::Status { state, detail } if *state != "open" && *state != "connecting" => {
                self.clear(&mut err);
                let d = detail.as_deref().map(|d| format!(" {d}")).unwrap_or_default();
                let _ = writeln!(err, "\x1b[2m[{state}{d}]\x1b[0m");
            }
            Event::Error { message, .. } => {
                self.clear(&mut err);
                let _ = writeln!(err, "\x1b[31m{message}\x1b[0m");
            }
            _ => {}
        }
        let _ = err.flush();
    }
}

fn main() {
    let opts = parse_args();
    let live = !opts.quiet && std::io::stderr().is_terminal();
    let url = match &opts.url {
        Some(u) => u.clone(),
        None => {
            let Some((key, from)) = listener::modulate_key() else {
                eprintln!("No Modulate API key. Set MODULATE_API_KEY, or add one in Steer's settings.");
                std::process::exit(1);
            };
            if live {
                eprintln!("\x1b[2mListening (key from {from}). Ctrl-C to stop.\x1b[0m");
            }
            listener::stream_url(listener::STREAM_URL, &key, "en")
        }
    };

    let mut view = View { partial_shown: false };
    let stdout_gone = Arc::new(AtomicBool::new(false));
    let gone = stdout_gone.clone();
    let listener = Arc::new(Listener::spawn(url, move |ev| {
        let mut out = std::io::stdout().lock();
        if writeln!(out, "{}", ev.to_json(listener::now_ms())).and_then(|_| out.flush()).is_err() {
            gone.store(true, Ordering::SeqCst);
        }
        if live {
            view.show(&ev);
        }
    }));

    let mut audio = match listener::audio_input(opts.source.as_deref(), opts.audio_cmd.as_deref()) {
        Ok(child) => child,
        Err(e) => {
            eprintln!("Could not start the audio input: {e}");
            std::process::exit(1);
        }
    };
    let exit_code = Arc::new(std::sync::atomic::AtomicI32::new(0));

    // Audio: the child's stdout, in 100 ms chunks, into the listener.
    let mut stdout = audio.stdout.take().expect("piped audio");
    let feed = listener.clone();
    let audio_ended = Arc::new(AtomicBool::new(false));
    let ended = audio_ended.clone();
    thread::spawn(move || {
        let mut buf = vec![0u8; 3200];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => feed.send(buf[..n].to_vec()),
            }
        }
        ended.store(true, Ordering::SeqCst);
        feed.stop();
    });

    // Signals: SIGUSR1 drops the socket, SIGINT and SIGTERM stop.
    let mut signals = Signals::new([SIGINT, SIGTERM, SIGUSR1]).expect("signal handlers");
    let control = listener.clone();
    let stopping = Arc::new(AtomicBool::new(false));
    let asked = stopping.clone();
    thread::spawn(move || {
        for sig in signals.forever() {
            if sig == SIGUSR1 {
                control.drop_socket();
            } else {
                asked.store(true, Ordering::SeqCst);
                control.stop();
            }
        }
    });

    // Wait for the listener to close: by a stop, the end of the audio, or a
    // fatal error. A closed stdout also stops it.
    while !listener.is_closed() {
        if stdout_gone.load(Ordering::SeqCst) {
            listener.stop();
        }
        thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = audio.kill();
    let status = audio.wait().ok();
    if audio_ended.load(Ordering::SeqCst) && !stopping.load(Ordering::SeqCst) {
        let code = status.and_then(|s| s.code()).unwrap_or(1);
        if opts.audio_cmd.is_none() || code != 0 {
            eprintln!("Audio input ended ({code}).");
            exit_code.store(if code != 0 { 1 } else { 0 }, Ordering::SeqCst);
        }
    } else if !stopping.load(Ordering::SeqCst) {
        // The listener gave up on a fatal error.
        exit_code.store(1, Ordering::SeqCst);
    }
    std::process::exit(exit_code.load(Ordering::SeqCst));
}
