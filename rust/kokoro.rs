//! A client for the Kokoro service Screen Prompt 3 already runs for its own
//! spoken replies (`audio/kokoro_tts.py` in that repository). Steer borrows it
//! rather than loading a second copy of the model, which takes about ten
//! seconds and a gigabyte of memory.
//!
//! The service listens on 127.0.0.1 and writes its port and a token to
//! `kokoro.json` in `TALK_STATE_DIR`. A request is one JSON line. The answer to
//! "stream" is, for each audio part, a JSON line `{"part", "bytes", "words"}`
//! followed by that many bytes of 24 kHz 16-bit mono WAV, and finally
//! `{"end": true}` or `{"error": message}`. Closing the socket stops the
//! service making the rest, which is how a reply is cut short.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

pub const SAMPLE_RATE: u32 = 24000;

/// Where the running service is: its port and the token it asks for.
#[derive(Clone, Debug)]
pub struct Service {
    pub port: u16,
    pub token: String,
}

/// One part of speech: raw 16-bit samples (the WAV header removed) and the
/// words Kokoro said in it.
pub struct Part {
    pub pcm: Vec<u8>,
    pub words: Vec<String>,
}

pub(crate) fn state_dir() -> PathBuf {
    if let Ok(d) = std::env::var("TALK_STATE_DIR") {
        return d.into();
    }
    match std::env::var("XDG_RUNTIME_DIR") {
        Ok(d) => PathBuf::from(d).join("claude-talk"),
        Err(_) => std::env::temp_dir().join("claude-talk"),
    }
}

fn sp3_dir() -> PathBuf {
    match std::env::var("STEER_SP3_DIR") {
        Ok(d) => d.into(),
        Err(_) => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("lab").join("screen-prompt-3"),
    }
}

fn read_info() -> Option<Service> {
    let text = std::fs::read_to_string(state_dir().join("kokoro.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    Some(Service { port: v["port"].as_u64()? as u16, token: v["token"].as_str().unwrap_or("").to_string() })
}

fn request(info: &Service, body: Value) -> std::io::Result<TcpStream> {
    let mut socket = TcpStream::connect(("127.0.0.1", info.port))?;
    socket.set_nodelay(true).ok();
    let mut body = body;
    body["token"] = json!(info.token);
    socket.write_all(format!("{body}\n").as_bytes())?;
    Ok(socket)
}

fn ping(info: &Service) -> bool {
    let Ok(socket) = request(info, json!({ "cmd": "ping" })) else { return false };
    socket.set_read_timeout(Some(Duration::from_secs(2))).ok();
    let mut line = String::new();
    BufReader::new(socket).read_line(&mut line).is_ok()
        && serde_json::from_str::<Value>(&line).map(|v| v["ok"] == json!(true)).unwrap_or(false)
}

/// The running service, started with Screen Prompt 3's own client when it is
/// not running (that client waits for the model to load).
pub fn service() -> Result<Service, String> {
    if let Some(info) = read_info().filter(ping) {
        return Ok(info);
    }
    let sp3 = sp3_dir();
    let out = Command::new(sp3.join(".venv/bin/python"))
        .arg("-I")
        .arg(sp3.join("audio/kokoro_tts.py"))
        .arg("check")
        .output()
        .map_err(|e| format!("Kokoro would not start: {e}"))?;
    if !out.status.success() {
        return Err(format!("Kokoro would not start: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    read_info().filter(ping).ok_or_else(|| "Kokoro started but does not answer".to_string())
}

/// A stream of speech for one piece of text, read part by part.
pub struct Stream {
    reader: BufReader<TcpStream>,
    socket: TcpStream,
    ended: bool,
}

impl Stream {
    pub fn open(info: &Service, text: &str, voice: &str, speed: f64) -> Result<Stream, String> {
        let socket = request(info, json!({ "cmd": "stream", "text": text, "voice": voice, "speed": speed }))
            .map_err(|e| format!("Kokoro: {e}"))?;
        let reader = BufReader::new(socket.try_clone().map_err(|e| e.to_string())?);
        Ok(Stream { reader, socket, ended: false })
    }

    /// A handle that stops the stream from another thread: it closes the
    /// socket, so the service stops making the rest and `next_part` returns.
    pub fn canceller(&self) -> impl Fn() + Send + Sync + 'static {
        let socket = self.socket.try_clone().ok();
        move || {
            if let Some(s) = &socket {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    }

    /// The next part, or None when the speech has ended or was cancelled.
    pub fn next_part(&mut self) -> Result<Option<Part>, String> {
        if self.ended {
            return Ok(None);
        }
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) | Err(_) => {
                self.ended = true;
                return Ok(None);
            }
            Ok(_) => {}
        }
        let head: Value = serde_json::from_str(&line).map_err(|e| format!("Kokoro sent {line:?}: {e}"))?;
        if head["end"] == json!(true) {
            self.ended = true;
            return Ok(None);
        }
        if let Some(err) = head.get("error") {
            self.ended = true;
            return Err(err.as_str().map(String::from).unwrap_or_else(|| err.to_string()));
        }
        let mut wav = vec![0u8; head["bytes"].as_u64().unwrap_or(0) as usize];
        if self.reader.read_exact(&mut wav).is_err() {
            self.ended = true;
            return Ok(None);
        }
        // Each word comes as [word, start seconds].
        let words = head["words"]
            .as_array()
            .map(|ws| ws.iter().filter_map(|w| w.get(0).and_then(Value::as_str).map(String::from)).collect())
            .unwrap_or_default();
        Ok(Some(Part { pcm: pcm_of(&wav).to_vec(), words }))
    }
}

/// The samples of a WAV file: the bytes after its "data" chunk header.
pub fn pcm_of(wav: &[u8]) -> &[u8] {
    match wav.get(12..).and_then(|rest| rest.windows(4).position(|w| w == b"data")) {
        Some(at) if wav.len() >= 12 + at + 8 => &wav[12 + at + 8..],
        _ => wav.get(44..).unwrap_or(&[]),
    }
}
