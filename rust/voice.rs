//! Steer's voice: speaks the worker's relayed messages through Kokoro, one at
//! a time, and goes quiet the moment the listener hears the person begin to
//! talk.
//!
//! The microphone also hears the speakers, so the listener transcribes
//! Steer's own voice too. The echo guard tells the two apart by the words:
//! Steer knows every word it has just said (Kokoro sends them with each
//! part), so speech made only of those words is its own, and speech with
//! words it did not say is the person's. Echo never stops the voice and is
//! never passed on as the person's speech.
//!
//! One thread speaks the queue in order. Going quiet sets the spoken job's
//! stop flag, closes its Kokoro socket and kills its player process, so the
//! sound ends as soon as the player's small buffer drains.

use crate::kokoro::{self, Part};
use crate::level::Leveler;
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::io::Write;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long after a message ends its words still count as echo.
const ECHO_TAIL: Duration = Duration::from_secs(6);
/// Speech whose first words are heard this long after a message ended began
/// after Steer stopped talking, so it cannot be that message's echo: the
/// listener's first partial comes well within this of the sound. An answer to
/// Steer's own question, which repeats its words, is the person's.
const ECHO_LAG: Duration = Duration::from_millis(1500);

const ONES: [&str; 20] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve",
    "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];

/// A whole number as the words Kokoro says for it: 28 is "twenty eight".
fn spelled(n: u64) -> Vec<String> {
    let s = |w: &str| w.to_string();
    if n < 20 {
        vec![s(ONES[n as usize])]
    } else if n < 100 {
        let mut v = vec![s(TENS[(n / 10) as usize])];
        if n % 10 != 0 {
            v.push(s(ONES[(n % 10) as usize]));
        }
        v
    } else if n < 1000 {
        let mut v = vec![s(ONES[(n / 100) as usize]), s("hundred")];
        if n % 100 != 0 {
            v.extend(spelled(n % 100));
        }
        v
    } else if n < 1_000_000 {
        let mut v = spelled(n / 1000);
        v.push(s("thousand"));
        if n % 1000 != 0 {
            v.extend(spelled(n % 1000));
        }
        v
    } else {
        vec![n.to_string()]
    }
}

/// Lowercase words, with numbers written out, since the recogniser writes
/// digits for numbers Steer said in words.
pub fn words(text: &str) -> Vec<String> {
    let clean: String = text.to_lowercase().chars().filter(|c| *c != '\'' && *c != '’').collect();
    let mut out = Vec::new();
    for raw in clean.split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit())).filter(|w| !w.is_empty()) {
        let digits: String = raw.chars().take_while(|c| c.is_ascii_digit()).collect();
        let rest = &raw[digits.len()..];
        let number = !digits.is_empty() && matches!(rest, "" | "st" | "nd" | "rd" | "th" | "s");
        match digits.parse::<u64>() {
            Ok(n) if number => out.extend(spelled(n)),
            _ => out.push(raw.to_string()),
        }
    }
    out
}

/// Close enough to be the same word misheard: a word with a short ending the
/// other lacks (open and opened), one letter more or less (now and snow, as
/// in "lights now" for "light snow"), or, in longer words, one letter changed.
pub fn near(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (s, l): (Vec<char>, Vec<char>) =
        if a.chars().count() <= b.chars().count() { (a.chars().collect(), b.chars().collect()) } else { (b.chars().collect(), a.chars().collect()) };
    if s.len() < 3 {
        return false;
    }
    if l.len() - s.len() <= 3 && l.starts_with(&s) {
        return true;
    }
    if l.len() - s.len() > 1 {
        return false;
    }
    let mut i = 0;
    while i < s.len() && s[i] == l[i] {
        i += 1;
    }
    if l.len() > s.len() {
        return s[i..] == l[i + 1..];
    }
    s.len() >= 4 && s[(i + 1).min(s.len())..] == l[(i + 1).min(l.len())..]
}

/// Is heard text made of what was said? The recogniser mishears a word here
/// and there, so a lone foreign word is forgiven, one for every eight words
/// heard. Two foreign words in a row are never forgiven: that is the person
/// talking.
pub fn is_echo(heard: &str, said: &HashSet<String>) -> bool {
    let h = words(heard);
    if h.is_empty() || said.is_empty() {
        return false;
    }
    let foreign: Vec<bool> = h.iter().map(|w| !said.contains(w) && !said.iter().any(|s| near(w, s))).collect();
    if foreign.windows(2).any(|p| p[0] && p[1]) {
        return false;
    }
    foreign.iter().filter(|f| **f).count() <= h.len() / 8
}

/// Kokoro takes about 450 ms before it makes any sound, and about 10 ms more
/// for each character of the first part, so a message is asked for in two
/// pieces: its opening words, short enough to sound within a second, and the
/// rest, made while the opening plays. The opening ends at a comma or full
/// stop when one comes early enough, and otherwise after a few whole words.
const LEAD_CHARS: usize = 28;
pub fn lead(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.trim().chars().collect();
    let whole = || vec![chars.iter().collect::<String>()];
    if chars.len() <= LEAD_CHARS + 4 {
        return whole();
    }
    // A stop mark followed by a space and more text, within the first few words.
    let window = &chars[..(LEAD_CHARS + 6).min(chars.len())];
    let stop = (0..window.len().saturating_sub(2)).find(|&i| {
        ".,;:!?".contains(window[i]) && window[i + 1].is_whitespace() && !window[i + 2].is_whitespace()
    });
    let cut = match stop {
        Some(at) if at > 8 => at + 1,
        _ => match chars[..=LEAD_CHARS].iter().rposition(|c| *c == ' ') {
            Some(at) => at,
            None => return whole(),
        },
    };
    if cut < 8 {
        return whole();
    }
    let part = |cs: &[char]| cs.iter().collect::<String>().trim().to_string();
    vec![part(&chars[..cut]), part(&chars[cut..])]
}

/// One stream of speech parts for a piece of text.
pub trait PartStream: Send {
    fn next_part(&mut self) -> Result<Option<Part>, String>;
    /// Stops the stream from another thread, so `next_part` returns.
    fn canceller(&self) -> Box<dyn Fn() + Send + Sync>;
}

/// Where speech comes from: Kokoro, or a stand-in in tests.
pub trait Tts: Send + Sync {
    /// Finds or starts the service ahead of the first message.
    fn warm(&self) {}
    fn open(&self, text: &str, voice: &str, speed: f64) -> Result<Box<dyn PartStream>, String>;
}

/// Where sound goes. `write` never blocks on playback.
pub trait Player: Send {
    fn write(&mut self, pcm: Vec<u8>);
    /// Waits until everything written has been played.
    fn finish(&mut self);
    /// Silences the player from another thread.
    fn killer(&self) -> Box<dyn Fn() + Send + Sync>;
}

pub type PlayerMaker = Box<dyn Fn() -> Result<Box<dyn Player>, String> + Send + Sync>;

/// Kokoro, through the service Screen Prompt 3 runs.
#[derive(Default)]
pub struct KokoroTts {
    service: Mutex<Option<kokoro::Service>>,
}

impl KokoroTts {
    fn service(&self) -> Result<kokoro::Service, String> {
        let mut cached = self.service.lock().unwrap();
        if let Some(s) = cached.as_ref() {
            return Ok(s.clone());
        }
        let s = kokoro::service()?;
        *cached = Some(s.clone());
        Ok(s)
    }
}

impl PartStream for kokoro::Stream {
    fn next_part(&mut self) -> Result<Option<Part>, String> {
        kokoro::Stream::next_part(self)
    }
    fn canceller(&self) -> Box<dyn Fn() + Send + Sync> {
        Box::new(kokoro::Stream::canceller(self))
    }
}

impl Tts for KokoroTts {
    fn warm(&self) {
        let _ = self.service();
    }
    fn open(&self, text: &str, voice: &str, speed: f64) -> Result<Box<dyn PartStream>, String> {
        let service = self.service()?;
        match kokoro::Stream::open(&service, text, voice, speed) {
            Ok(s) => Ok(Box::new(s)),
            Err(e) => {
                // The service may have restarted on another port: look again next time.
                *self.service.lock().unwrap() = None;
                Err(e)
            }
        }
    }
}

/// Plays raw 24 kHz 16-bit mono through PulseAudio/PipeWire with little
/// buffering, so a kill silences it at once. A writer thread feeds `pacat`,
/// so a long part never holds up asking Kokoro for the next.
/// `STEER_SINK` picks a sink other than the default.
pub struct Pacat {
    child: Arc<Mutex<Child>>,
    feed: Option<mpsc::Sender<Vec<u8>>>,
    writer: Option<thread::JoinHandle<()>>,
}

impl Pacat {
    pub fn start() -> Result<Box<dyn Player>, String> {
        let mut cmd = Command::new("pacat");
        cmd.args(["--playback", "--raw", "--format=s16le", "--channels=1", "--latency-msec=60"])
            .arg(format!("--rate={}", kokoro::SAMPLE_RATE))
            .args(["--client-name=Steer", "--stream-name=Steer voice"]);
        if let Ok(sink) = std::env::var("STEER_SINK") {
            cmd.arg(format!("--device={sink}"));
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("pacat: {e}"))?;
        let mut stdin: ChildStdin = child.stdin.take().expect("piped stdin");
        let (feed, rx) = mpsc::channel::<Vec<u8>>();
        let writer = thread::spawn(move || {
            for pcm in rx {
                if stdin.write_all(&pcm).is_err() {
                    return;
                }
            }
        });
        Ok(Box::new(Pacat { child: Arc::new(Mutex::new(child)), feed: Some(feed), writer: Some(writer) }))
    }
}

impl Player for Pacat {
    fn write(&mut self, mut pcm: Vec<u8>) {
        // Silence in its place mutes what is already being said.
        if crate::scope::SPEAKER.off() {
            pcm.fill(0);
        }
        if let Some(f) = &self.feed {
            let _ = f.send(pcm);
        }
    }
    fn finish(&mut self) {
        // Closing the feed ends the writer, which closes pacat's stdin, and
        // pacat leaves once it has played what it holds.
        self.feed = None;
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
        loop {
            match self.child.lock().unwrap().try_wait() {
                Ok(None) => {}
                _ => return,
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn killer(&self) -> Box<dyn Fn() + Send + Sync> {
        let child = self.child.clone();
        Box::new(move || {
            let _ = child.lock().unwrap().kill();
        })
    }
}

impl Drop for Pacat {
    fn drop(&mut self) {
        let mut child = self.child.lock().unwrap();
        if let Ok(None) = child.try_wait() {
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

/// The words of a message, which still count as echo until `until`.
struct Echo {
    words: Vec<String>,
    until: Option<Instant>,
    /// When it stopped sounding.
    ended: Option<Instant>,
}

/// A stop handle for the message being spoken: once `stopped` is set, any
/// canceller or killer stored later is called at once.
#[derive(Default)]
struct Ctl {
    stopped: bool,
    cancel: Option<Box<dyn Fn() + Send + Sync>>,
    kill: Option<Box<dyn Fn() + Send + Sync>>,
}

struct Job {
    text: String,
    posted: Instant,
    turn: Instant,
    echo: Arc<Mutex<Echo>>,
    ctl: Mutex<Ctl>,
}

impl Job {
    fn stopped(&self) -> bool {
        self.ctl.lock().unwrap().stopped
    }
    fn stop(&self) {
        let mut ctl = self.ctl.lock().unwrap();
        ctl.stopped = true;
        if let Some(c) = &ctl.cancel {
            c();
        }
        if let Some(k) = &ctl.kill {
            k();
        }
    }
    fn set_cancel(&self, c: Box<dyn Fn() + Send + Sync>) {
        let mut ctl = self.ctl.lock().unwrap();
        if ctl.stopped {
            c();
        }
        ctl.cancel = Some(c);
    }
    fn set_kill(&self, k: Box<dyn Fn() + Send + Sync>) {
        let mut ctl = self.ctl.lock().unwrap();
        if ctl.stopped {
            k();
        }
        ctl.kill = Some(k);
    }
}

#[derive(Default)]
struct State {
    queue: VecDeque<(String, Instant)>,
    /// Nothing is said while this is set; the queue waits.
    held: bool,
    current: Option<Arc<Job>>,
    recent: Vec<Arc<Mutex<Echo>>>,
    /// Listener ids already judged the person's speech, oldest first.
    theirs: VecDeque<String>,
    /// When each listener id was first heard, newest last.
    first_heard: VecDeque<(String, Instant)>,
}

pub type Emit = Arc<dyn Fn(Value) + Send + Sync>;

struct Inner {
    state: Mutex<State>,
    wake: Condvar,
    tts: Box<dyn Tts>,
    player: PlayerMaker,
    voice: String,
    speed: f64,
    /// Raises the speech to a set loudness, when there is one to raise it to.
    level: Option<Mutex<Leveler>>,
    emit: Emit,
}

/// Steer's voice. Cloning shares it.
#[derive(Clone)]
pub struct Voice {
    inner: Arc<Inner>,
}

fn stamp(mut e: Value) -> Value {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    e["at"] = json!(ms);
    e
}

impl Voice {
    /// Kokoro through `pacat`, with the voice from `STEER_VOICE` (af_heart)
    /// at the speed from `STEER_SPEED` (1.04), raised to the loudness from
    /// `STEER_LOUDNESS` (-18 LUFS at the speakers, or `off` for the speech as
    /// Kokoro made it).
    pub fn kokoro(emit: Emit) -> Voice {
        let voice = std::env::var("STEER_VOICE").unwrap_or_else(|_| "af_heart".into());
        let speed = std::env::var("STEER_SPEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1.04);
        Voice::build(Box::new(KokoroTts::default()), Box::new(Pacat::start), &voice, speed, Leveler::from_env(kokoro::SAMPLE_RATE), emit)
    }

    /// A voice that plays the speech as it is made.
    pub fn new(tts: Box<dyn Tts>, player: PlayerMaker, voice: &str, speed: f64, emit: Emit) -> Voice {
        Voice::build(tts, player, voice, speed, None, emit)
    }

    fn build(tts: Box<dyn Tts>, player: PlayerMaker, voice: &str, speed: f64, level: Option<Leveler>, emit: Emit) -> Voice {
        let inner = Arc::new(Inner {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
            tts,
            player,
            voice: voice.to_string(),
            speed,
            level: level.map(Mutex::new),
            emit,
        });
        // Find the service now, so the first message does not wait for it.
        let warm = inner.clone();
        thread::spawn(move || warm.tts.warm());
        let worker = inner.clone();
        thread::spawn(move || speak_queue(worker));
        Voice { inner }
    }

    fn emit(&self, e: Value) {
        (self.inner.emit)(stamp(e));
    }

    /// Speak a relayed message, after any message already being spoken.
    pub fn say(&self, text: &str) {
        if text.trim().is_empty() || crate::scope::SPEAKER.off() {
            return;
        }
        self.inner.state.lock().unwrap().queue.push_back((text.to_string(), Instant::now()));
        self.inner.wake.notify_all();
    }

    /// Go quiet now: cut the message being spoken and drop those waiting.
    /// Returns whether anything was being spoken.
    pub fn quiet(&self, reason: &str) -> bool {
        let (job, dropped) = {
            let mut st = self.inner.state.lock().unwrap();
            let dropped: Vec<String> = st.queue.drain(..).map(|(t, _)| t).collect();
            (st.current.take(), dropped)
        };
        let Some(job) = job else { return false };
        job.stop();
        self.emit(json!({ "type": "quiet", "reason": reason, "cut": job.text, "dropped": dropped }));
        true
    }

    /// Says nothing aloud while `held`: a message being spoken is cut, and said
    /// whole with those that wait once it no longer is.
    pub fn hold(&self, held: bool) {
        let cut = {
            let mut st = self.inner.state.lock().unwrap();
            st.held = held;
            let cut = if held { st.current.take() } else { None };
            if let Some(job) = &cut {
                st.queue.push_front((job.text.clone(), job.posted));
            }
            cut
        };
        self.inner.wake.notify_all();
        if let Some(job) = cut {
            job.stop();
            self.emit(json!({ "type": "quiet", "reason": "held", "cut": job.text, "dropped": [] }));
        }
    }

    /// A listener event. Returns it when it is the person's speech, so it can
    /// be passed on, or None when it is Steer's own voice heard back. Any
    /// other event is returned unchanged.
    pub fn hear(&self, ev: Value) -> Option<Value> {
        let kind = ev["type"].as_str().unwrap_or("");
        if kind != "partial" && kind != "utterance" {
            return Some(ev);
        }
        let text = ev["text"].as_str().unwrap_or("").to_string();
        if words(&text).is_empty() {
            return Some(ev);
        }
        let id = match &ev["id"] {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let speaking = {
            let mut st = self.inner.state.lock().unwrap();
            let began = match st.first_heard.iter().find(|(i, _)| *i == id) {
                Some((_, at)) => *at,
                None => {
                    st.first_heard.push_back((id.clone(), Instant::now()));
                    if st.first_heard.len() > 200 {
                        st.first_heard.pop_front();
                    }
                    Instant::now()
                }
            };
            if !st.theirs.contains(&id) && is_echo(&text, &said(&mut st, began)) {
                drop(st);
                self.emit(json!({ "type": "echo", "of": kind, "id": ev["id"], "text": text }));
                return None;
            }
            // Once a stretch of speech is judged theirs, it stays theirs, so a
            // partial that later reads like echo is not swallowed halfway.
            if !st.theirs.contains(&id) {
                st.theirs.push_back(id);
                if st.theirs.len() > 200 {
                    st.theirs.pop_front();
                }
            }
            st.current.is_some()
        };
        if speaking {
            self.quiet("you spoke");
        }
        Some(ev)
    }

    /// Whether a message is being spoken.
    pub fn speaking(&self) -> bool {
        self.inner.state.lock().unwrap().current.is_some()
    }

    /// Whether a message is being spoken or waits to be.
    pub fn busy(&self) -> bool {
        let st = self.inner.state.lock().unwrap();
        st.current.is_some() || !st.queue.is_empty()
    }
}

/// The words of messages still able to echo in speech first heard at `began`:
/// a message sounding then, or ended less than [`ECHO_LAG`] before.
fn said(st: &mut State, began: Instant) -> HashSet<String> {
    let now = Instant::now();
    st.recent.retain(|r| r.lock().unwrap().until.is_none_or(|u| u > now));
    st.recent
        .iter()
        .filter(|r| r.lock().unwrap().ended.is_none_or(|end| began < end + ECHO_LAG))
        .flat_map(|r| r.lock().unwrap().words.clone())
        .collect()
}

/// The speaking thread: takes each message in turn and speaks it.
fn speak_queue(inner: Arc<Inner>) {
    let voice = Voice { inner: inner.clone() };
    loop {
        let job = {
            let mut st = inner.state.lock().unwrap();
            loop {
                if st.current.is_none() && !st.held {
                    if let Some((text, posted)) = st.queue.pop_front() {
                        let echo = Arc::new(Mutex::new(Echo { words: words(&text), until: None, ended: None }));
                        st.recent.push(echo.clone());
                        let job =
                            Arc::new(Job { text, posted, turn: Instant::now(), echo, ctl: Mutex::new(Ctl::default()) });
                        st.current = Some(job.clone());
                        break job;
                    }
                }
                st = inner.wake.wait(st).unwrap();
            }
        };
        if let Err(message) = speak(&inner, &voice, &job) {
            if !job.stopped() {
                voice.emit(json!({ "type": "error", "message": format!("voice: {message}") }));
            }
        }
        {
            let mut echo = job.echo.lock().unwrap();
            echo.until = Some(Instant::now() + ECHO_TAIL);
            echo.ended = Some(Instant::now());
        }
        let mut st = inner.state.lock().unwrap();
        if st.current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &job)) {
            st.current = None;
        }
    }
}

fn speak(inner: &Inner, voice: &Voice, job: &Job) -> Result<(), String> {
    // The player opens before the first words are made, so it is ready for them.
    let mut play = (inner.player)()?;
    job.set_kill(play.killer());
    let mut first = true;
    for piece in lead(&job.text) {
        if job.stopped() {
            return Ok(());
        }
        let mut stream = inner.tts.open(&piece, &inner.voice, inner.speed)?;
        job.set_cancel(stream.canceller());
        // The next piece is asked for once this one has arrived, while it plays.
        while let Some(part) = stream.next_part()? {
            if job.stopped() {
                return Ok(());
            }
            {
                let mut echo = job.echo.lock().unwrap();
                for n in part.words.iter().flat_map(|w| words(w)) {
                    if !echo.words.contains(&n) {
                        echo.words.push(n);
                    }
                }
            }
            if first {
                first = false;
                voice.emit(json!({
                    "type": "speaking", "text": job.text,
                    "latency_ms": job.posted.elapsed().as_millis() as u64,
                    "waited_ms": (job.turn - job.posted).as_millis() as u64,
                }));
            }
            play.write(match &inner.level {
                Some(level) => level.lock().unwrap().level(&part.pcm),
                None => part.pcm,
            });
        }
    }
    if job.stopped() {
        return Ok(());
    }
    play.finish();
    if !job.stopped() {
        voice.emit(json!({ "type": "spoken", "text": job.text }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A stand-in for Kokoro: each piece becomes one part after a short delay.
    struct FakeTts {
        asked: Arc<Mutex<Vec<String>>>,
    }
    struct FakeStream {
        text: String,
        sent: bool,
        cancelled: Arc<AtomicBool>,
    }
    impl PartStream for FakeStream {
        fn next_part(&mut self) -> Result<Option<Part>, String> {
            if self.sent {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(5));
            self.sent = true;
            if self.cancelled.load(Ordering::SeqCst) {
                return Ok(None);
            }
            Ok(Some(Part { pcm: vec![0; 480], words: words(&self.text) }))
        }
        fn canceller(&self) -> Box<dyn Fn() + Send + Sync> {
            let c = self.cancelled.clone();
            Box::new(move || c.store(true, Ordering::SeqCst))
        }
    }
    impl Tts for FakeTts {
        fn open(&self, text: &str, _: &str, _: f64) -> Result<Box<dyn PartStream>, String> {
            self.asked.lock().unwrap().push(text.to_string());
            Ok(Box::new(FakeStream { text: text.into(), sent: false, cancelled: Default::default() }))
        }
    }

    /// A stand-in player that plays for `ms` after its input ends.
    #[derive(Clone, Default)]
    struct Log {
        bytes: Arc<AtomicUsize>,
        killed: Arc<AtomicBool>,
    }
    struct FakePlayer {
        log: Log,
        ms: u64,
    }
    impl Player for FakePlayer {
        fn write(&mut self, pcm: Vec<u8>) {
            self.log.bytes.fetch_add(pcm.len(), Ordering::SeqCst);
        }
        fn finish(&mut self) {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(self.ms) && !self.log.killed.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(2));
            }
        }
        fn killer(&self) -> Box<dyn Fn() + Send + Sync> {
            let k = self.log.killed.clone();
            Box::new(move || k.store(true, Ordering::SeqCst))
        }
    }

    struct Rig {
        voice: Voice,
        events: mpsc::Receiver<Value>,
        asked: Arc<Mutex<Vec<String>>>,
        players: Arc<Mutex<Vec<Log>>>,
    }

    fn rig(play_ms: u64) -> Rig {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let players: Arc<Mutex<Vec<Log>>> = Default::default();
        let made = players.clone();
        let (tx, events) = mpsc::channel();
        let tx = Mutex::new(tx);
        let voice = Voice::new(
            Box::new(FakeTts { asked: asked.clone() }),
            Box::new(move || {
                let log = Log::default();
                made.lock().unwrap().push(log.clone());
                Ok(Box::new(FakePlayer { log, ms: play_ms }) as Box<dyn Player>)
            }),
            "af_heart",
            1.0,
            Arc::new(move |e| {
                let _ = tx.lock().unwrap().send(e);
            }),
        );
        Rig { voice, events, asked, players }
    }

    fn next(rig: &Rig, kind: &str) -> Value {
        loop {
            let e = rig.events.recv_timeout(Duration::from_secs(2)).expect("an event");
            if e["type"] == kind {
                return e;
            }
        }
    }

    #[test]
    fn a_message_is_spoken_and_reported_with_its_latency() {
        let r = rig(30);
        r.voice.say("The page is open.");
        assert!(next(&r, "speaking")["latency_ms"].as_u64().is_some());
        next(&r, "spoken");
        assert!(r.players.lock().unwrap()[0].bytes.load(Ordering::SeqCst) > 0);
    }

    #[test]
    fn a_held_voice_says_nothing_until_it_is_let_go() {
        let r = rig(300);
        r.voice.say("The page is open.");
        next(&r, "speaking");
        r.voice.hold(true);
        assert_eq!(next(&r, "quiet")["reason"], "held");
        r.voice.say("Which one do you mean?");
        thread::sleep(Duration::from_millis(400));
        assert_eq!(r.asked.lock().unwrap().len(), 1, "nothing more is made to be said");
        r.voice.hold(false);
        assert_eq!(next(&r, "speaking")["text"], "The page is open.");
        assert_eq!(next(&r, "speaking")["text"], "Which one do you mean?");
    }

    #[test]
    fn a_long_message_is_asked_for_as_its_opening_words_and_then_the_rest() {
        let r = rig(5);
        let text = "I'm stuck on the sign-in page and need you. The password field will not take focus.";
        r.voice.say(text);
        next(&r, "spoken");
        let asked = r.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 2);
        assert!(asked[0].chars().count() <= 40);
        assert_eq!(asked.join(" "), text);
        assert_eq!(lead("Done."), vec!["Done."]);
    }

    #[test]
    fn the_person_speaking_stops_the_voice_and_drops_waiting_messages() {
        let r = rig(5000);
        r.voice.say("I finished the first task and am moving on.");
        r.voice.say("Second message.");
        next(&r, "speaking");
        let said_at = Instant::now();
        let passed = r.voice.hear(json!({ "type": "partial", "id": "a", "text": "wait hold on" }));
        let q = next(&r, "quiet");
        assert!(said_at.elapsed() < Duration::from_millis(100));
        assert_eq!(passed.unwrap()["text"], "wait hold on");
        assert!(r.players.lock().unwrap()[0].killed.load(Ordering::SeqCst));
        assert_eq!(q["dropped"], json!(["Second message."]));
        assert!(!r.voice.speaking());
    }

    #[test]
    fn its_own_voice_heard_back_is_dropped_and_does_not_stop_it() {
        let r = rig(5000);
        r.voice.say("It says light snow this evening, with a low of twenty eight degrees.");
        next(&r, "speaking");
        assert_eq!(r.voice.hear(json!({ "type": "partial", "id": "b", "text": "It says lights now" })), None);
        assert_eq!(r.voice.hear(json!({ "type": "utterance", "id": "b", "text": "with a low of 28 degrees." })), None);
        let log = r.players.lock().unwrap()[0].clone();
        assert!(!log.killed.load(Ordering::SeqCst));
        assert!(r.voice.speaking());
        // The person's words in the same stretch of speech still stop it.
        let ev = json!({ "type": "partial", "id": "b", "text": "with a low of 28 degrees. Open my calendar" });
        assert!(r.voice.hear(ev).is_some());
        assert!(log.killed.load(Ordering::SeqCst));
    }

    #[test]
    fn the_echo_guard_tells_echo_from_the_person() {
        let said: HashSet<String> =
            words("I opened the weather page in a new tab. Should I check the radar next?").into_iter().collect();
        assert!(is_echo("I open the weather page in a new tab", &said));
        assert!(is_echo("should i check the radar next", &said));
        assert!(!is_echo("stop", &said));
        assert!(!is_echo("the weather page no the other one", &said));
        assert!(!is_echo("anything", &HashSet::new()));
        assert_eq!(words("28th, 105"), vec!["twenty", "eight", "one", "hundred", "five"]);
    }

    #[test]
    fn an_answer_begun_after_the_question_ended_is_the_persons() {
        let r = rig(30);
        r.voice.say("Which window should I close, the calculator or the text editor?");
        next(&r, "spoken");
        // Echo heard just after the sound ended is still dropped.
        assert_eq!(r.voice.hear(json!({ "type": "utterance", "id": "e", "text": "the calculator or the text editor" })), None);
        thread::sleep(ECHO_LAG + Duration::from_millis(100));
        let answer = r.voice.hear(json!({ "type": "partial", "id": "f", "text": "the calculator" }));
        assert_eq!(answer.unwrap()["text"], "the calculator", "words begun after Steer stopped are the person's, even its own words");
    }

    #[test]
    fn status_and_other_lines_pass_through_untouched() {
        let r = rig(5);
        let ev = json!({ "type": "status", "state": "open" });
        assert_eq!(r.voice.hear(ev.clone()), Some(ev));
    }
}
