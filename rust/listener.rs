//! A continuous connection to Modulate's streaming transcription
//! (velma-2-stt-streaming). It stays open for as long as audio flows and
//! reopens itself when the server or the network drops it, so there is no go
//! button: speech is heard from the moment the listener starts.
//!
//! Events, each with `type` and `at` (milliseconds since the epoch):
//!
//! ```text
//! { "type": "partial", "id", "text" }       the utterance in progress so far;
//!                                           replaces the previous partial with that id
//! { "type": "utterance", "id", "text", "start_ms", "duration_ms", "cut"? }
//!                                           a finished utterance; `cut: true` when the
//!                                           socket dropped before Modulate finalised it
//! { "type": "status", "state", "detail"? }  connecting, open, reconnecting, closed
//! { "type": "same_speaker", "map" }         on a stream that tells speakers apart: a
//!                                           number given lately is an earlier speaker
//! { "type": "error", "message", "code"? }   a failure; fatal ones are followed by closed
//! ```
//!
//! A partial and an utterance also carry `began`, the moment on the computer's
//! clock when its first word was recorded, so words from two streams can be
//! put in order. A stream asked to tell speakers apart (`speaker_url`) gives
//! each a `speaker` number, which holds through a reconnection.
//!
//! The socket runs on one thread. Audio, a drop request and a stop request
//! reach it through a channel; it reads the socket with a short timeout so it
//! can turn between reading and sending without a second thread.

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::CloseFrame;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

pub const STREAM_URL: &str = "wss://platform.modulate.ai/api/velma-2-stt-streaming";

/// Audio kept while the socket is down, so speech during a reconnect is not
/// lost: five seconds of 16 kHz 16-bit mono.
pub const BACKLOG_BYTES: usize = 16000 * 2 * 5;
pub const BACKOFF_MS: [u64; 5] = [500, 1000, 2000, 4000, 8000];
/// How long a read waits before the thread turns to send audio.
const READ_TICK: Duration = Duration::from_millis(20);
/// How long a stop waits for Modulate to finalise the last utterance.
const STOP_WAIT: Duration = Duration::from_secs(3);
/// How long a requested drop waits for the server's half of the close.
const DROP_WAIT: Duration = Duration::from_secs(2);
/// The close code used when the listener drops its own socket on request.
pub const DROP_CODE: u16 = 4999;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Partial { id: String, text: String, speaker: Option<u32>, began: Option<u64> },
    Utterance { id: String, text: String, start_ms: Option<u64>, duration_ms: Option<u64>, cut: bool, speaker: Option<u32>, began: Option<u64> },
    /// Each first number is the speaker of the second, heard again.
    SameSpeaker(Vec<(u32, u32)>),
    Status { state: &'static str, detail: Option<String> },
    Error { message: String, code: Option<u16> },
}

impl Event {
    /// The event as one JSON object, stamped with `at`.
    pub fn to_json(&self, at: u64) -> Value {
        let mut v = match self {
            Event::Partial { id, text, .. } => json!({ "type": "partial", "id": id, "text": text }),
            Event::Utterance { id, text, start_ms, duration_ms, cut, .. } => {
                let mut v = json!({ "type": "utterance", "id": id, "text": text, "start_ms": start_ms, "duration_ms": duration_ms });
                if *cut {
                    v["cut"] = json!(true);
                }
                v
            }
            Event::SameSpeaker(map) => json!({ "type": "same_speaker", "map": map }),
            Event::Status { state, detail } => {
                let mut v = json!({ "type": "status", "state": state });
                if let Some(d) = detail {
                    v["detail"] = json!(d);
                }
                v
            }
            Event::Error { message, code } => {
                let mut v = json!({ "type": "error", "message": message });
                if let Some(c) = code {
                    v["code"] = json!(c);
                }
                v
            }
        };
        if let Event::Partial { speaker, began, .. } | Event::Utterance { speaker, began, .. } = self {
            if let Some(s) = speaker {
                v["speaker"] = json!(s);
            }
            if let Some(b) = began {
                v["began"] = json!(b);
            }
        }
        v["at"] = json!(at);
        v
    }
}

/// The audio to stream: raw s16le 16 kHz mono on the child's stdout. It is the
/// microphone through `parecord`, which PipeWire serves through its PulseAudio
/// layer (`source` picks one), or the output of `audio_cmd` run by bash.
pub fn audio_input(source: Option<&str>, audio_cmd: Option<&str>) -> std::io::Result<std::process::Child> {
    use std::process::{Command, Stdio};
    let mut cmd = match audio_cmd {
        Some(c) => {
            let mut cmd = Command::new("bash");
            cmd.args(["-c", c]);
            cmd
        }
        None => {
            let mut cmd = Command::new("parecord");
            cmd.args(["--raw", "--format=s16le", "--rate=16000", "--channels=1", "--latency-msec=50"]);
            if let Some(s) = source {
                cmd.arg(format!("--device={s}"));
            }
            cmd
        }
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// What a close code means, from Modulate's streaming reference. A fatal one
/// means reconnecting cannot help, so the listener stops instead of looping.
pub fn close_reason(code: Option<u16>) -> (String, bool) {
    let known = match code {
        Some(1003) => Some(("Invalid streaming parameters.", true)),
        Some(1011) => Some(("Modulate had an internal error.", false)),
        Some(4001) => Some(("Invalid API key.", true)),
        Some(4002) => Some(("Streaming audio could not be decoded.", true)),
        Some(4003) => Some(("This request is not permitted.", true)),
        Some(4004) => Some(("This API key does not have access to this model.", true)),
        Some(4029) => Some(("Insufficient credits.", true)),
        Some(4030) => Some(("Concurrent request limit reached.", false)),
        Some(4031) => Some(("Monthly usage limit reached.", true)),
        _ => None,
    };
    match (known, code) {
        (Some((m, fatal)), _) => (m.to_string(), fatal),
        (None, Some(c)) => (format!("Modulate streaming closed ({c})"), false),
        (None, None) => ("Modulate streaming failed".to_string(), false),
    }
}

fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Where Modulate is, or a stand-in in its place.
pub fn stream_address() -> String {
    std::env::var("STEER_MODULATE_URL").ok().filter(|u| !u.is_empty()).unwrap_or_else(|| STREAM_URL.into())
}

/// The streaming address for a key: s16le mono at 16 kHz, with partial results.
pub fn stream_url(base: &str, api_key: &str, language: &str) -> String {
    let mut url = format!(
        "{base}?api_key={}&audio_format=s16le&sample_rate=16000&num_channels=1&speaker_diarization=false&partial_results=true",
        encode(api_key)
    );
    if !language.is_empty() {
        url.push_str(&format!("&language={}", encode(language)));
    }
    url
}

/// The same address for a stream that several people speak on: each utterance
/// comes with its speaker's number.
pub fn speaker_url(base: &str, api_key: &str, language: &str) -> String {
    stream_url(base, api_key, language).replace("speaker_diarization=false", SPEAKERS)
}

const SPEAKERS: &str = "speaker_diarization=true";

/// The address with its key hidden, for showing.
pub fn redact(url: &str) -> String {
    match url.find("api_key=") {
        Some(i) => {
            let rest = &url[i + 8..];
            let end = rest.find('&').map(|e| i + 8 + e).unwrap_or(url.len());
            format!("{}api_key=…{}", &url[..i], &url[end..])
        }
        None => url.to_string(),
    }
}

enum Cmd {
    /// The sound, and when its last sample was recorded.
    Audio(Vec<u8>, u64),
    Drop,
    Stop,
}

/// A running listener. Dropping the handle stops it.
pub struct Listener {
    tx: Sender<Cmd>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    /// Starts the listener on its own thread. `on_event` is called on that
    /// thread for every event, the last one always `status: closed`.
    pub fn spawn(url: String, on_event: impl FnMut(Event) + Send + 'static) -> Listener {
        let (tx, rx) = channel();
        let thread = thread::spawn(move || Run::new(url, rx, Box::new(on_event)).run());
        Listener { tx, thread: Some(thread) }
    }

    /// Raw s16le mono audio at 16 kHz, in any chunk size.
    pub fn send(&self, chunk: Vec<u8>) {
        if !chunk.is_empty() {
            let _ = self.tx.send(Cmd::Audio(chunk, now_ms()));
        }
    }

    /// Drops the current socket as a network failure would; the listener
    /// reconnects. For testing recovery on the real service.
    pub fn drop_socket(&self) {
        let _ = self.tx.send(Cmd::Drop);
    }

    /// Asks Modulate to finalise what it has heard, then closes. Returns at
    /// once; `wait` blocks until the listener has closed.
    pub fn stop(&self) {
        let _ = self.tx.send(Cmd::Stop);
    }

    /// Blocks until the listener has closed, by a stop or by a fatal error.
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    pub fn is_closed(&self) -> bool {
        self.thread.as_ref().map(|t| t.is_finished()).unwrap_or(true)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = self.tx.send(Cmd::Stop);
            let _ = t.join();
        }
    }
}

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

/// Why one connection ended.
enum End {
    /// The socket closed, with the code the server or the drop gave.
    Closed(Option<u16>),
    /// The connection could not be made at all.
    Refused(String, bool),
}

/// Bytes in a millisecond of the sound: 16 kHz, 16-bit, one channel.
const BYTES_PER_MS: u64 = 32;
/// Chunks whose moments are kept: about ten minutes of 100 ms ones, longer
/// than any one utterance and the wait for its words.
const CLOCK_CHUNKS: usize = 6000;

/// Which moment on the computer's clock each part of the sent sound was
/// recorded at. The service counts time in sound received, and sound can stop
/// for a while, such as when nothing plays, so the two clocks drift apart.
#[derive(Default)]
struct Clock {
    /// Where the sound sent on this connection starts on the service's clock:
    /// zero, or where a resumed stream went on from.
    base: u64,
    sent: u64,
    /// For each chunk sent, its first millisecond as sent, and the moment.
    chunks: VecDeque<(u64, u64)>,
}

impl Clock {
    fn sent(&mut self, bytes: usize, at: u64) {
        let start = self.sent / BYTES_PER_MS;
        self.sent += bytes as u64;
        self.chunks.push_back((start, at.saturating_sub(bytes as u64 / BYTES_PER_MS)));
        if self.chunks.len() > CLOCK_CHUNKS {
            self.chunks.pop_front();
        }
    }

    fn moment(&self, service_ms: u64) -> Option<u64> {
        let ms = service_ms.saturating_sub(self.base);
        let after = self.chunks.partition_point(|(start, _)| *start <= ms);
        let (start, at) = self.chunks.get(after.checked_sub(1)?)?;
        Some(at + (ms - start))
    }
}

/// An utterance not yet finalised.
struct Pending {
    id: String,
    text: String,
    speaker: Option<u32>,
    began: Option<u64>,
}

struct Run {
    url: String,
    rx: Receiver<Cmd>,
    on_event: Box<dyn FnMut(Event) + Send>,
    stopping: bool,
    failures: usize,
    backlog: VecDeque<(Vec<u8>, u64)>,
    backlog_bytes: usize,
    pending: Vec<Pending>,
    clock: Clock,
    /// What continues the stream on a new connection, and the service time it
    /// goes on from. Only a stream that tells speakers apart is continued, so
    /// each keeps their number.
    resume: Option<(String, u64)>,
    /// Added to the service's speaker numbers: when a stream had to start
    /// over, its numbers do too, and must not fall on earlier people.
    speakers_before: u32,
    speakers: u32,
}

impl Run {
    fn new(url: String, rx: Receiver<Cmd>, on_event: Box<dyn FnMut(Event) + Send>) -> Run {
        Run { url, rx, on_event, stopping: false, failures: 0, backlog: VecDeque::new(), backlog_bytes: 0, pending: Vec::new(), clock: Clock::default(), resume: None, speakers_before: 0, speakers: 0 }
    }

    fn emit(&mut self, ev: Event) {
        (self.on_event)(ev);
    }

    fn keep(&mut self, chunk: Vec<u8>, at: u64) {
        self.backlog_bytes += chunk.len();
        self.backlog.push_back((chunk, at));
        while self.backlog_bytes > BACKLOG_BYTES && self.backlog.len() > 1 {
            if let Some((old, _)) = self.backlog.pop_front() {
                self.backlog_bytes -= old.len();
            }
        }
    }

    /// Handles a command that arrives while no socket is open.
    fn idle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Audio(chunk, at) => self.keep(chunk, at),
            Cmd::Drop => {}
            Cmd::Stop => self.stopping = true,
        }
    }

    /// On a drop, whatever Modulate had not finalised is emitted as a cut
    /// utterance, so nothing said before the drop vanishes.
    fn flush_pending(&mut self) {
        for Pending { id, text, speaker, began } in std::mem::take(&mut self.pending) {
            if !text.is_empty() {
                self.emit(Event::Utterance { id, text, start_ms: None, duration_ms: None, cut: true, speaker, began });
            }
        }
    }

    fn run(mut self) {
        loop {
            if self.stopping {
                break;
            }
            self.emit(Event::Status { state: "connecting", detail: None });
            let end = match connect(&self.url) {
                Ok(ws) => self.session(ws),
                Err(e) => e,
            };
            self.flush_pending();
            if self.stopping {
                break;
            }
            let (message, code, fatal) = match end {
                End::Closed(code) => {
                    let (m, f) = close_reason(code);
                    (m, code, f)
                }
                End::Refused(m, f) => (m, None, f),
            };
            self.emit(Event::Error { message, code });
            if fatal {
                break;
            }
            let delay = BACKOFF_MS[self.failures.min(BACKOFF_MS.len() - 1)];
            self.failures += 1;
            self.emit(Event::Status { state: "reconnecting", detail: Some(format!("in {delay} ms")) });
            // Wait out the backoff, still keeping audio and hearing a stop.
            let until = Instant::now() + Duration::from_millis(delay);
            while !self.stopping {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                match self.rx.recv_timeout(left) {
                    Ok(cmd) => self.idle(cmd),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => self.stopping = true,
                }
            }
        }
        self.flush_pending();
        self.emit(Event::Status { state: "closed", detail: None });
    }

    /// One open socket, until it closes.
    fn session(&mut self, mut ws: Socket) -> End {
        set_read_timeout(&mut ws, READ_TICK);
        self.emit(Event::Status { state: "open", detail: None });
        self.clock = Clock::default();
        if let Some((id, _)) = &self.resume {
            let frame = json!({ "type": "resume", "resume_id": id }).to_string();
            if ws.send(Message::Text(frame.into())).is_err() {
                return End::Closed(None);
            }
        }
        while let Some((chunk, at)) = self.backlog.pop_front() {
            self.clock.sent(chunk.len(), at);
            if ws.send(Message::Binary(chunk.into())).is_err() {
                self.backlog.clear();
                self.backlog_bytes = 0;
                return End::Closed(None);
            }
        }
        self.backlog_bytes = 0;

        let mut finish_by: Option<Instant> = None;
        let mut dropped = false;
        loop {
            // Everything queued for the socket goes out before the next read.
            loop {
                match self.rx.try_recv() {
                    Ok(Cmd::Audio(chunk, at)) => {
                        if self.stopping || dropped {
                            continue;
                        }
                        self.clock.sent(chunk.len(), at);
                        if ws.send(Message::Binary(chunk.into())).is_err() {
                            return End::Closed(None);
                        }
                    }
                    Ok(Cmd::Drop) => {
                        if !dropped && !self.stopping {
                            dropped = true;
                            let _ = ws.close(Some(CloseFrame { code: CloseCode::from(DROP_CODE), reason: "dropped on request".into() }));
                            finish_by = Some(Instant::now() + DROP_WAIT);
                        }
                    }
                    Ok(Cmd::Stop) => self.begin_stop(&mut ws, &mut finish_by),
                    Err(TryRecvError::Disconnected) => {
                        self.begin_stop(&mut ws, &mut finish_by);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
            if finish_by.is_some_and(|t| Instant::now() >= t) {
                let _ = ws.close(None);
                return End::Closed(if dropped { Some(DROP_CODE) } else { None });
            }
            match ws.read() {
                Ok(Message::Text(text)) => {
                    if self.message(&text) {
                        let _ = ws.close(None);
                        return End::Closed(None);
                    }
                }
                Ok(Message::Binary(bytes)) => {
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        if self.message(text) {
                            let _ = ws.close(None);
                            return End::Closed(None);
                        }
                    }
                }
                Ok(Message::Close(frame)) => {
                    let code = if dropped { Some(DROP_CODE) } else { frame.map(|f| u16::from(f.code)) };
                    // Let tungstenite finish its half of the close handshake.
                    let _ = ws.flush();
                    return End::Closed(code);
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(tungstenite::Error::ConnectionClosed) | Err(tungstenite::Error::AlreadyClosed) => {
                    return End::Closed(if dropped { Some(DROP_CODE) } else { None });
                }
                Err(_) => return End::Closed(if dropped { Some(DROP_CODE) } else { None }),
            }
        }
    }

    /// An empty text frame asks Modulate to finalise what it heard and finish.
    fn begin_stop(&mut self, ws: &mut Socket, finish_by: &mut Option<Instant>) {
        if !self.stopping {
            self.stopping = true;
            let _ = ws.send(Message::Text("".into()));
            *finish_by = Some(Instant::now() + STOP_WAIT);
        }
    }

    /// The speaker of a partial or an utterance, and when it began.
    fn said(&mut self, v: &Value) -> (Option<u32>, Option<u64>) {
        let speaker = v.get("speaker").and_then(Value::as_u64).map(|n| n as u32 + self.speakers_before);
        self.speakers = self.speakers.max(speaker.unwrap_or(0));
        (speaker, v.get("start_ms").and_then(Value::as_u64).and_then(|ms| self.clock.moment(ms)))
    }

    /// Handles one message from Modulate. Returns true when the stream is done.
    fn message(&mut self, text: &str) -> bool {
        let Ok(msg) = serde_json::from_str::<Value>(text) else { return false };
        let str_of = |v: &Value, k: &str| match v.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        match msg.get("type").and_then(Value::as_str) {
            Some("partial_utterance") => {
                let p = msg.get("partial_utterance").cloned().unwrap_or(Value::Null);
                let id = str_of(&p, "utterance_uuid");
                let text = str_of(&p, "text").trim().to_string();
                // Audio has been heard and understood, so the connection is healthy.
                self.failures = 0;
                let (speaker, began) = self.said(&p);
                self.pending.retain(|w| w.id != id);
                self.pending.push(Pending { id: id.clone(), text: text.clone(), speaker, began });
                self.emit(Event::Partial { id, text, speaker, began });
                false
            }
            Some("utterance") => {
                let u = msg.get("utterance").cloned().unwrap_or(Value::Null);
                let id = str_of(&u, "utterance_uuid");
                let text = str_of(&u, "text").trim().to_string();
                self.failures = 0;
                self.pending.retain(|w| w.id != id);
                if !text.is_empty() {
                    let start_ms = u.get("start_ms").and_then(Value::as_u64);
                    let duration_ms = u.get("duration_ms").and_then(Value::as_u64);
                    let (speaker, began) = self.said(&u);
                    self.emit(Event::Utterance { id, text, start_ms, duration_ms, cut: false, speaker, began });
                }
                false
            }
            Some("session_started") => {
                if msg["session_started"]["resumed"] == json!(true) {
                    self.clock.base = self.resume.as_ref().map_or(0, |(_, from)| *from);
                } else {
                    self.resume = None;
                    self.speakers_before = self.speakers;
                }
                false
            }
            Some("resume_update") if self.url.contains(SPEAKERS) => {
                let u = &msg["resume_update"];
                if let (Some(id), Some(from)) = (u["resume_id"].as_str(), u["offset_ms"].as_u64()) {
                    self.resume = Some((id.to_string(), from));
                }
                false
            }
            Some("speaker_map") => {
                let before = self.speakers_before;
                let map: Vec<(u32, u32)> = msg["speaker_map"]["mapping"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(from, to)| Some((from.parse::<u32>().ok()? + before, to.as_u64()? as u32 + before)))
                    .collect();
                if !map.is_empty() {
                    self.emit(Event::SameSpeaker(map));
                }
                false
            }
            Some("done") => self.stopping,
            Some("error") => {
                let message = match msg.get("error") {
                    Some(Value::String(s)) => s.clone(),
                    _ => "Modulate streaming failed".to_string(),
                };
                self.emit(Event::Error { message, code: None });
                false
            }
            _ => false,
        }
    }
}

fn connect(url: &str) -> Result<Socket, End> {
    match tungstenite::connect(url) {
        Ok((ws, _response)) => Ok(ws),
        Err(tungstenite::Error::Http(response)) => {
            let status = response.status().as_u16();
            Err(End::Refused(format!("Modulate refused the connection (HTTP {status})"), status == 401 || status == 403))
        }
        Err(tungstenite::Error::Url(e)) => Err(End::Refused(format!("Bad streaming address: {e}"), true)),
        Err(e) => Err(End::Refused(format!("Could not reach Modulate: {e}"), false)),
    }
}

fn set_read_timeout(ws: &mut Socket, timeout: Duration) {
    let tcp = match ws.get_mut() {
        MaybeTlsStream::Plain(s) => s,
        MaybeTlsStream::NativeTls(s) => s.get_mut(),
        _ => return,
    };
    let _ = tcp.set_read_timeout(Some(timeout));
}

/// The listener's key, and where it was found.
pub fn modulate_key() -> Option<(String, &'static str)> {
    let (key, from) = crate::keys::key(crate::keys::Service::Modulate)?;
    let from = match from {
        crate::keys::From::Environment => "MODULATE_API_KEY",
        crate::keys::From::Steer => "Steer's settings",
        crate::keys::From::ScreenPrompt3 => "Screen Prompt 3 settings",
    };
    Some((key, from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::net::TcpListener;

    #[test]
    fn close_codes() {
        assert_eq!(close_reason(Some(4001)), ("Invalid API key.".to_string(), true));
        assert!(!close_reason(Some(1011)).1);
        assert_eq!(close_reason(Some(4999)), ("Modulate streaming closed (4999)".to_string(), false));
        assert!(!close_reason(None).1);
    }

    #[test]
    fn url_and_redaction() {
        let url = stream_url(STREAM_URL, "a b/c", "en");
        assert!(url.contains("api_key=a%20b%2Fc&audio_format=s16le"));
        assert!(url.ends_with("partial_results=true&language=en"));
        let shown = redact(&url);
        assert!(!shown.contains("a%20b"));
        assert!(shown.contains("api_key=…&audio_format"));
    }

    #[test]
    fn event_json_matches_node_shapes() {
        let v = Event::Utterance { id: "u".into(), text: "hi".into(), start_ms: None, duration_ms: Some(5), cut: true, speaker: None, began: None }.to_json(7);
        assert_eq!(v, json!({"type":"utterance","id":"u","text":"hi","start_ms":null,"duration_ms":5,"cut":true,"at":7}));
        let v = Event::Status { state: "open", detail: None }.to_json(1);
        assert_eq!(v, json!({"type":"status","state":"open","at":1}));
    }

    fn partial(id: &str, text: &str) -> Message {
        Message::Text(json!({"type":"partial_utterance","partial_utterance":{"utterance_uuid":id,"text":text}}).to_string().into())
    }
    fn utterance(id: &str, text: &str) -> Message {
        Message::Text(json!({"type":"utterance","utterance":{"utterance_uuid":id,"text":text,"start_ms":0,"duration_ms":900}}).to_string().into())
    }

    fn collect() -> (Arc<Mutex<Vec<Event>>>, impl FnMut(Event) + Send + 'static) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        (seen, move |e| s.lock().unwrap().push(e))
    }

    fn wait_for(seen: &Arc<Mutex<Vec<Event>>>, pred: impl Fn(&[Event]) -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            if pred(&seen.lock().unwrap()) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out; events: {:#?}", seen.lock().unwrap());
    }

    /// The server drops the first socket mid-utterance; the listener reports the
    /// cut utterance, reconnects by itself, sends the audio kept meanwhile, and
    /// finishes cleanly on stop.
    #[test]
    fn reconnects_after_a_drop() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let received = Arc::new(Mutex::new(Vec::<usize>::new()));
        let got = received.clone();
        thread::spawn(move || {
            // First connection: hears audio, sends a partial, then fails.
            let mut ws = tungstenite::accept(server.accept().unwrap().0).unwrap();
            loop {
                if let Message::Binary(b) = ws.read().unwrap() {
                    got.lock().unwrap().push(b.len());
                    break;
                }
            }
            ws.send(partial("one", "hello wor")).unwrap();
            ws.close(Some(CloseFrame { code: CloseCode::from(1011), reason: "".into() })).unwrap();
            while ws.read().is_ok() {}
            // Second connection: finalises one utterance, then finishes on stop.
            let mut ws = tungstenite::accept(server.accept().unwrap().0).unwrap();
            loop {
                match ws.read() {
                    Ok(Message::Binary(b)) => {
                        got.lock().unwrap().push(b.len());
                        ws.send(utterance("two", "hello again")).unwrap();
                    }
                    Ok(Message::Text(t)) if t.is_empty() => {
                        ws.send(Message::Text(r#"{"type":"done"}"#.into())).unwrap();
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });

        let (seen, on_event) = collect();
        let listener = Listener::spawn(format!("ws://127.0.0.1:{port}/"), on_event);
        listener.send(vec![0; 3200]);
        wait_for(&seen, |e| e.iter().any(|e| matches!(e, Event::Status { state: "reconnecting", .. })));
        // Audio sent while the socket is down is kept and sent on reconnect.
        listener.send(vec![0; 640]);
        wait_for(&seen, |e| e.iter().any(|e| matches!(e, Event::Utterance { cut: false, .. })));
        listener.stop();
        listener.wait();

        let mut events = seen.lock().unwrap().clone();
        // The moments are the clock's; that each has one is what is checked.
        for e in &mut events {
            if let Event::Partial { began, .. } | Event::Utterance { began, .. } = e {
                *began = began.map(|_| 0);
            }
        }
        let expect = vec![
            Event::Status { state: "connecting", detail: None },
            Event::Status { state: "open", detail: None },
            Event::Partial { id: "one".into(), text: "hello wor".into(), speaker: None, began: None },
            Event::Utterance { id: "one".into(), text: "hello wor".into(), start_ms: None, duration_ms: None, cut: true, speaker: None, began: None },
            Event::Error { message: "Modulate had an internal error.".into(), code: Some(1011) },
            Event::Status { state: "reconnecting", detail: Some("in 500 ms".into()) },
            Event::Status { state: "connecting", detail: None },
            Event::Status { state: "open", detail: None },
            Event::Utterance { id: "two".into(), text: "hello again".into(), start_ms: Some(0), duration_ms: Some(900), cut: false, speaker: None, began: Some(0) },
            Event::Status { state: "closed", detail: None },
        ];
        assert_eq!(events, expect);
        assert_eq!(*received.lock().unwrap(), vec![3200, 640]);
    }

    /// Words said after a silence with no sound sent, such as when nothing
    /// plays, keep the moment they were said.
    #[test]
    fn the_clock_follows_sound_that_stops() {
        let mut c = Clock::default();
        c.sent(3200, 10_100); // 100 ms, from 10,000
        c.sent(3200, 10_200);
        c.sent(3200, 60_300); // then nothing for fifty seconds
        assert_eq!(c.moment(0), Some(10_000));
        assert_eq!(c.moment(150), Some(10_150));
        assert_eq!(c.moment(250), Some(60_250));
        // A resumed stream counts on from where it was.
        c.base = 7000;
        assert_eq!(c.moment(7100), Some(10_100));
        assert_eq!(Clock::default().moment(5), None);
    }

    /// A stream that tells speakers apart is resumed after a drop, so each
    /// keeps their number; when it cannot be, the numbers go on from the last.
    #[test]
    fn speakers_keep_their_numbers_across_a_drop() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let resumes = Arc::new(Mutex::new(Vec::new()));
        let asked = resumes.clone();
        thread::spawn(move || {
            let say = |id: &str, speaker: u32| Message::Text(json!({"type":"utterance","utterance":{"utterance_uuid":id,"text":"hello","start_ms":0,"duration_ms":500,"speaker":speaker}}).to_string().into());
            let started = |resumed: bool| Message::Text(json!({"type":"session_started","session_started":{"session_id":"s","resumed":resumed,"resume_rejected":null}}).to_string().into());
            let update = Message::Text(json!({"type":"resume_update","resume_update":{"resume_id":"r1","offset_ms":500}}).to_string().into());
            for round in 0..3 {
                let mut ws = tungstenite::accept(server.accept().unwrap().0).unwrap();
                ws.send(started(round == 1)).unwrap();
                while let Ok(m) = ws.read() {
                    match m {
                        Message::Text(t) if t.contains("resume") => asked.lock().unwrap().push(t.to_string()),
                        Message::Text(_) => ws.send(Message::Text(r#"{"type":"done"}"#.into())).unwrap(),
                        Message::Binary(_) => {
                            ws.send(say(&format!("u{round}"), 1 + (round == 1) as u32)).unwrap();
                            if round == 1 {
                                ws.send(Message::Text(json!({"type":"speaker_map","speaker_map":{"mapping":{"2":1}}}).to_string().into())).unwrap();
                            }
                            ws.send(update.clone()).unwrap();
                            if round < 2 {
                                let _ = ws.close(Some(CloseFrame { code: CloseCode::from(1012), reason: "".into() }));
                            }
                        }
                        _ => {}
                    }
                }
            }
        });
        let (seen, on_event) = collect();
        let listener = Listener::spawn(format!("ws://127.0.0.1:{port}/?{SPEAKERS}"), on_event);
        for round in 0..3 {
            listener.send(vec![0; 3200]);
            wait_for(&seen, |e| e.iter().filter(|e| matches!(e, Event::Utterance { .. })).count() == round + 1);
            if round < 2 {
                wait_for(&seen, |e| e.iter().filter(|e| matches!(e, Event::Status { state: "open", .. })).count() == round + 2);
            }
        }
        listener.stop();
        listener.wait();
        let events = seen.lock().unwrap().clone();
        let speakers: Vec<u32> = events.iter().filter_map(|e| if let Event::Utterance { speaker, .. } = e { *speaker } else { None }).collect();
        assert_eq!(speakers, [1, 2, 3], "the third stream started over, and its first speaker is someone new");
        assert!(events.contains(&Event::SameSpeaker(vec![(2, 1)])));
        assert_eq!(resumes.lock().unwrap().len(), 2);
        assert!(resumes.lock().unwrap()[0].contains("\"resume_id\":\"r1\""));
    }

    /// A requested drop closes the socket and the listener comes back.
    #[test]
    fn drop_on_request_reconnects() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        thread::spawn(move || {
            for stream in server.incoming() {
                let mut ws = tungstenite::accept(stream.unwrap()).unwrap();
                thread::spawn(move || while ws.read().is_ok() {});
            }
        });
        let (seen, on_event) = collect();
        let listener = Listener::spawn(format!("ws://127.0.0.1:{port}/"), on_event);
        wait_for(&seen, |e| e.iter().any(|e| matches!(e, Event::Status { state: "open", .. })));
        listener.drop_socket();
        wait_for(&seen, |e| e.iter().filter(|e| matches!(e, Event::Status { state: "open", .. })).count() == 2);
        assert!(seen.lock().unwrap().contains(&Event::Error { message: "Modulate streaming closed (4999)".into(), code: Some(4999) }));
        drop(listener);
        assert_eq!(seen.lock().unwrap().last(), Some(&Event::Status { state: "closed", detail: None }));
    }

    /// A fatal close stops the listener instead of looping.
    #[test]
    fn fatal_close_stops() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        thread::spawn(move || {
            let mut ws = tungstenite::accept(server.accept().unwrap().0).unwrap();
            ws.close(Some(CloseFrame { code: CloseCode::from(4001), reason: "".into() })).unwrap();
            while ws.read().is_ok() {}
        });
        let (seen, on_event) = collect();
        let listener = Listener::spawn(format!("ws://127.0.0.1:{port}/"), on_event);
        listener.wait();
        let events = seen.lock().unwrap().clone();
        assert_eq!(events[2], Event::Error { message: "Invalid API key.".into(), code: Some(4001) });
        assert_eq!(events.last(), Some(&Event::Status { state: "closed", detail: None }));
        assert!(!events.iter().any(|e| matches!(e, Event::Status { state: "reconnecting", .. })));
    }
}
