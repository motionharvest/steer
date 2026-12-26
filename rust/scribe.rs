//! Writes a call's transcript while the call goes on (see [`crate::transcript`]).
//!
//! Two streams of sound are heard. The microphone's is the session's own
//! listener, which hands each utterance over while a call is on; those words
//! are the user's. The desktop's, everything the output the call plays to
//! is given to play, has a listener of its own that tells its speakers apart;
//! those words are the others'. When the call's program moves to another
//! output, such as headphones, the listener is given that one's sound.
//!
//! With the speakers on, the microphone hears the others too. Each utterance
//! of the user's waits until the others' words from the same moments are in,
//! and then loses the ones that are the same (see [`transcript::mine`]).
//!
//! PipeWire's echo canceller was tried on the microphone, and left out: it
//! takes most of the others' sound away, but what is left is garbled, and was
//! heard as short lines nobody said, written down as the user's. Heard whole,
//! the others' words are recognised for what they are.

use crate::listener::{self, Event, Listener};
use crate::pause::Paused;
use crate::transcript::{self, Said, Transcript, Who};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// The user's words wait at least this long for the others' from the same
/// moments, which come over another connection, and never longer than the other.
const SETTLE: Duration = Duration::from_millis(1200);
const LONGEST: Duration = Duration::from_secs(10);
/// The others' words this close to the user's may be heard in them.
const NEAR_MS: u64 = 1000;
/// How long the others' words are kept to compare with.
const KEPT_MS: u64 = 120_000;
/// An utterance heard no further for so long is not still being said; its end
/// went elsewhere, such as "pause".
const STILL: Duration = Duration::from_secs(2);
/// How long the end of a call waits for its last words.
const LAST_WORDS: Duration = Duration::from_secs(5);

/// An utterance, or as much of it as was heard yet.
#[derive(Debug, Clone, PartialEq)]
struct Heard {
    id: String,
    said: Said,
    voice: Option<u32>,
    whole: bool,
}

impl Heard {
    /// From a listener's event as the session passes it on.
    fn from(e: &Value) -> Option<Heard> {
        let whole = match e["type"].as_str()? {
            "utterance" => true,
            "partial" => false,
            _ => return None,
        };
        let now = e["at"].as_u64().unwrap_or_else(listener::now_ms);
        let at = e["began"].as_u64().unwrap_or(now);
        Some(Heard {
            id: e["id"].as_str().unwrap_or("").to_string(),
            said: Said { at, ms: e["duration_ms"].as_u64().unwrap_or(now.saturating_sub(at)), text: e["text"].as_str().unwrap_or("").trim().to_string() },
            voice: e["speaker"].as_u64().map(|n| n as u32),
            whole,
        })
    }

    fn end(&self) -> u64 {
        self.said.at + self.said.ms
    }
}

/// Puts the two streams together: what is written, and when.
#[derive(Default)]
struct Desk {
    others: Vec<Heard>,
    /// The user's utterances that wait, each with when it came.
    waiting: Vec<(Heard, Instant)>,
    /// When the user's utterance still being said was last heard.
    saying: Option<Instant>,
}

impl Desk {
    /// The others' words. A whole utterance is given back to be written.
    fn theirs(&mut self, h: Heard) -> Option<Heard> {
        self.others.retain(|o| o.id != h.id && o.end() + KEPT_MS > h.said.at);
        let write = (h.whole && !h.said.text.is_empty()).then(|| h.clone());
        self.others.push(h);
        write
    }

    fn mine(&mut self, h: Heard, now: Instant) {
        if !h.whole {
            self.saying = Some(now);
            return;
        }
        self.saying = None;
        if !h.said.text.is_empty() {
            self.waiting.push((h, now));
        }
    }

    /// The user's utterances that have waited enough, without the others' words.
    fn settle(&mut self, now: Instant, all: bool) -> Vec<Said> {
        let mut out = vec![];
        while let Some((h, came)) = self.waiting.first() {
            let (from, to) = (h.said.at.saturating_sub(NEAR_MS), h.end() + NEAR_MS);
            let near: Vec<&Heard> = self.others.iter().filter(|o| o.end() >= from && o.said.at <= to).collect();
            let waited = now.duration_since(*came);
            if !(all || waited >= LONGEST || waited >= SETTLE && near.iter().all(|o| o.whole)) {
                break;
            }
            let near: Vec<Said> = near.iter().map(|o| o.said.clone()).collect();
            out.extend(transcript::mine(&h.said, &near));
            self.waiting.remove(0);
        }
        out
    }
}

enum In {
    Mine(Heard),
    Theirs(Heard),
    Same(Vec<(u32, u32)>),
    End,
    Discard,
}

/// What goes wrong is told in words, never with what was said.
pub type Trouble = Arc<dyn Fn(String) + Send + Sync>;

/// How the desktop's sound is heard.
pub struct Desktop {
    /// The address of a stream that tells speakers apart.
    pub url: String,
    /// A command whose stdout is the sound, instead of the desktop's.
    pub cmd: Option<String>,
}

/// The output that is heard when the call's is not known.
pub(crate) const DEFAULT: &str = "@DEFAULT_MONITOR@";
/// How soon a sound that ended by itself is started again.
const AGAIN: Duration = Duration::from_millis(500);

/// The sound of an output, which can be changed for another's under way.
pub(crate) struct Sound {
    now: Mutex<Reading>,
    cmd: Option<String>,
}

struct Reading {
    monitor: String,
    child: Option<Child>,
    over: bool,
}

impl Sound {
    /// Gives the sound on in chunks, on a thread of its own, until it is
    /// stopped. An output that goes away is followed by the default one.
    pub(crate) fn start(monitor: &str, cmd: Option<String>, trouble: Trouble, mut on_sound: impl FnMut(&[u8]) + Send + 'static, on_end: impl FnOnce() + Send + 'static) -> Arc<Sound> {
        let sound = Arc::new(Sound { now: Mutex::new(Reading { monitor: monitor.into(), child: None, over: false }), cmd });
        let s = sound.clone();
        thread::spawn(move || {
            let mut failed = false;
            loop {
                let (from, out) = {
                    let mut now = s.now.lock().unwrap();
                    if now.over {
                        break;
                    }
                    let out = listener::audio_input(Some(&now.monitor), s.cmd.as_deref()).map(|mut child| {
                        let out = child.stdout.take();
                        now.child = Some(child);
                        out
                    });
                    (now.monitor.clone(), out)
                };
                match out {
                    Ok(Some(mut out)) => {
                        let mut buf = vec![0u8; 3200];
                        while let Ok(n @ 1..) = out.read(&mut buf) {
                            on_sound(&buf[..n]);
                        }
                    }
                    Err(e) if !std::mem::replace(&mut failed, true) => trouble(format!("could not hear the desktop's sound: {e}")),
                    _ => {}
                }
                let mut now = s.now.lock().unwrap();
                end(now.child.take());
                // Changed for another, which is read at once.
                if now.monitor != from {
                    continue;
                }
                if s.cmd.is_some() {
                    break;
                }
                now.monitor = DEFAULT.into();
                drop(now);
                thread::sleep(AGAIN);
            }
            on_end();
        });
        sound
    }

    /// Reads the output with this monitor from here on.
    pub(crate) fn follow(&self, monitor: &str) {
        let mut now = self.now.lock().unwrap();
        if self.cmd.is_none() && now.monitor != monitor {
            now.monitor = monitor.into();
            end(now.child.take());
        }
    }

    pub(crate) fn stop(&self) {
        let mut now = self.now.lock().unwrap();
        now.over = true;
        end(now.child.take());
    }
}

fn end(child: Option<Child>) {
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// A call being written down.
struct Scribe {
    transcript: Arc<Transcript>,
    tx: Sender<In>,
    writer: JoinHandle<()>,
    sound: Arc<Sound>,
    listener: Arc<Listener>,
}

impl Scribe {
    fn begin(folder: &Path, desktop: &Desktop, monitor: &str, paused: Arc<Paused>, trouble: Trouble) -> Result<Scribe, String> {
        let transcript = Transcript::begin(folder, listener::now_ms()).map_err(|e| format!("could not start the transcript: {e}"))?;
        let transcript = Arc::new(transcript);
        let (tx, rx) = channel();
        let writer = {
            let (t, trouble) = (transcript.clone(), trouble.clone());
            thread::spawn(move || write(rx, &t, &trouble))
        };
        let (theirs, told) = (tx.clone(), trouble.clone());
        let listener = Arc::new(Listener::spawn(desktop.url.clone(), move |e| {
            let sent = match &e {
                Event::Partial { .. } | Event::Utterance { .. } => Heard::from(&e.to_json(listener::now_ms())).map(In::Theirs),
                Event::SameSpeaker(map) => Some(In::Same(map.clone())),
                Event::Error { message, .. } => {
                    told(format!("the others on the call: {message}"));
                    None
                }
                Event::Status { .. } => None,
            };
            if let Some(s) = sent {
                let _ = theirs.send(s);
            }
        }));
        let (feed, over) = (listener.clone(), listener.clone());
        let on_sound = move |b: &[u8]| {
            // While Steer is paused nobody is listened to.
            if !paused.get() {
                feed.send(b.to_vec());
            }
        };
        let sound = Sound::start(monitor, desktop.cmd.clone(), trouble, on_sound, move || over.stop());
        Ok(Scribe { transcript, tx, writer, sound, listener })
    }

    /// Waits for the last words of both sides, and closes the transcript.
    fn end(self) -> Arc<Transcript> {
        self.sound.stop();
        self.listener.stop();
        let until = Instant::now() + LAST_WORDS;
        while !self.listener.is_closed() && Instant::now() < until {
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.tx.send(In::End);
        let _ = self.writer.join();
        self.transcript
    }

    /// Stops at once, and deletes the transcript once nothing can add to it.
    fn discard(self) -> std::io::Result<()> {
        self.sound.stop();
        self.listener.stop();
        let _ = self.tx.send(In::Discard);
        let _ = self.writer.join();
        self.transcript.delete()
    }
}

/// The thread that writes: it alone holds the desk, so the lines are numbered
/// in the order they are written.
fn write(rx: Receiver<In>, t: &Transcript, trouble: &Trouble) {
    let mut desk = Desk::default();
    let mut ending: Option<Instant> = None;
    let mut failed = false;
    loop {
        let mut results = vec![];
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(In::Mine(h)) => desk.mine(h, Instant::now()),
            Ok(In::Theirs(h)) => {
                if let Some(h) = desk.theirs(h) {
                    // A voice the service could not tell yet is the first.
                    results.push(t.line(h.said.at, h.said.ms, Who::Voice(h.voice.unwrap_or(1)), &h.said.text).map(|_| ()));
                }
            }
            Ok(In::Same(map)) => results.push(t.same(&map)),
            Ok(In::End) => ending = Some(Instant::now() + LAST_WORDS),
            Ok(In::Discard) => return,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => ending = Some(Instant::now()),
        }
        // At the end, the user's last utterance may still be on its way.
        let last = ending.is_some_and(|by| desk.saying.is_none_or(|at| at.elapsed() >= STILL) || Instant::now() >= by);
        for s in desk.settle(Instant::now(), last) {
            results.push(t.line(s.at, s.ms, Who::Me, &s.text).map(|_| ()));
        }
        if last {
            results.push(t.end(listener::now_ms()));
        }
        // A full disk is said once, not with every line.
        if let Some(e) = results.into_iter().find_map(Result::err) {
            if !std::mem::replace(&mut failed, true) {
                trouble(format!("could not write the transcript: {e}"));
            }
        }
        if last {
            return;
        }
    }
}

/// The calls of a session: the one that is on, and the last one.
pub struct Calls {
    folder: PathBuf,
    desktop: Desktop,
    trouble: Trouble,
    now: Mutex<Option<Scribe>>,
    /// The monitor of the output the call plays to, once it is known.
    plays: Mutex<Option<String>>,
    /// Where the user's words go, from when, and until when.
    on: Mutex<Option<(Sender<In>, u64, Option<u64>)>>,
    last: Mutex<Option<Arc<Transcript>>>,
    paused: Arc<Paused>,
}

impl Calls {
    pub fn new(folder: PathBuf, desktop: Desktop, paused: Arc<Paused>, trouble: Trouble) -> Calls {
        Calls { folder, desktop, trouble, now: Mutex::default(), plays: Mutex::default(), on: Mutex::default(), last: Mutex::default(), paused }
    }

    /// A call began. True when it is now being written down, and was not before.
    pub fn begin(&self) -> bool {
        let mut now = self.now.lock().unwrap();
        if now.is_some() {
            return false;
        }
        let plays = self.plays.lock().unwrap().clone();
        match Scribe::begin(&self.folder, &self.desktop, plays.as_deref().unwrap_or(DEFAULT), self.paused.clone(), self.trouble.clone()) {
            Ok(s) => {
                *self.on.lock().unwrap() = Some((s.tx.clone(), listener::now_ms(), None));
                *self.last.lock().unwrap() = Some(s.transcript.clone());
                *now = Some(s);
                true
            }
            Err(e) => {
                (self.trouble)(e);
                false
            }
        }
    }

    /// The call plays to the output with this monitor: the one under way, or
    /// the one about to begin.
    pub fn follow(&self, monitor: &str) {
        *self.plays.lock().unwrap() = Some(monitor.into());
        if let Some(s) = self.now.lock().unwrap().as_ref() {
            s.sound.follow(monitor);
        }
    }

    /// The call ended. Waits for its last words, some seconds at most, and
    /// gives its finished transcript.
    pub fn end(&self) -> Option<Arc<Transcript>> {
        let scribe = self.now.lock().unwrap().take()?;
        *self.plays.lock().unwrap() = None;
        if let Some((_, _, until)) = self.on.lock().unwrap().as_mut() {
            *until = Some(listener::now_ms());
        }
        let done = scribe.end();
        *self.on.lock().unwrap() = None;
        Some(done)
    }

    /// There was no call: what was written of it is deleted.
    pub fn discard(&self) {
        let Some(scribe) = self.now.lock().unwrap().take() else { return };
        *self.plays.lock().unwrap() = None;
        *self.on.lock().unwrap() = None;
        *self.last.lock().unwrap() = None;
        if let Err(e) = scribe.discard() {
            (self.trouble)(format!("could not delete the transcript: {e}"));
        }
    }

    /// Words from the microphone. True when they were said on a call, and so
    /// are the transcript's alone. An utterance that began before the call is
    /// not, to its end, nor one that began after it. "Voice 2 is Martina" names
    /// that voice, and is not written down.
    pub fn heard(&self, e: &Value) -> bool {
        let on = self.on.lock().unwrap();
        let (Some((tx, from, until)), Some(mut h)) = (on.as_ref(), Heard::from(e)) else { return false };
        if h.said.at < *from || until.is_some_and(|u| h.said.at > u) {
            return false;
        }
        if let Some((voice, name)) = transcript::naming(&h.said.text).filter(|_| h.whole) {
            if self.name(voice, &name) == Some(true) {
                h.said.text.clear();
            }
        }
        let _ = tx.send(In::Mine(h));
        true
    }

    /// The call [`Calls::name`] last named a voice of, or that is on or was last.
    pub fn last(&self) -> Option<Arc<Transcript>> {
        self.last.lock().unwrap().clone()
    }

    /// Names a voice of the call that is on, or else of the last one. The
    /// answer is whether there is such a voice; `None` when there is no call.
    pub fn name(&self, voice: u32, name: &str) -> Option<bool> {
        let mut last = self.last.lock().unwrap();
        if last.is_none() {
            *last = Transcript::latest(&self.folder).map(Arc::new);
        }
        match last.as_ref()?.name(voice, name) {
            Ok(named) => Some(named),
            Err(e) => {
                (self.trouble)(format!("could not write the name: {e}"));
                Some(false)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn heard(id: &str, at: u64, ms: u64, text: &str, whole: bool) -> Heard {
        Heard { id: id.into(), said: Said { at, ms, text: text.into() }, voice: Some(1), whole }
    }

    #[test]
    fn the_users_words_wait_for_the_others() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut d = Desk::default();
        // The echo is final before the voice it is an echo of.
        assert_eq!(d.theirs(heard("a", 10_000, 0, "the invoice is", false)), None);
        d.mine(heard("m", 10_100, 3000, "The invoice is nearly ready for you.", true), start);
        assert!(d.settle(after(3000), false).is_empty(), "the other's utterance is not whole yet");
        let whole = heard("a", 10_000, 3000, "The invoice is nearly ready for you.", true);
        assert_eq!(d.theirs(whole.clone()), Some(whole));
        assert!(d.settle(after(3100), false).is_empty());
        assert!(d.waiting.is_empty(), "it was the echo, and is gone");
        // With nobody else talking, the wait is short.
        d.mine(heard("n", 20_000, 900, "Thank you.", true), after(5000));
        assert!(d.settle(after(5900), false).is_empty());
        assert_eq!(d.settle(after(6300), false)[0].text, "Thank you.");
        // Someone who never stops does not hold it for good.
        d.theirs(heard("b", 30_000, 0, "and another thing", false));
        d.mine(heard("o", 30_000, 900, "Sorry, go on.", true), after(10_000));
        assert!(d.settle(after(19_000), false).is_empty());
        assert_eq!(d.settle(after(20_100), false).len(), 1);
    }

    #[test]
    fn only_words_said_on_the_call_are_the_calls() {
        let dir = std::env::temp_dir().join(format!("steer-scribe-{}", std::process::id()));
        let c = Calls::new(dir, Desktop { url: String::new(), cmd: None }, Arc::default(), Arc::new(|_| {}));
        let e = |began: u64| json!({ "type": "utterance", "id": "u", "text": "hello", "began": began, "duration_ms": 500, "at": began + 900 });
        assert!(!c.heard(&e(1000)));
        let (tx, rx) = channel();
        *c.on.lock().unwrap() = Some((tx, 2000, Some(9000)));
        assert!(!c.heard(&e(1500)), "it began before the call");
        assert!(c.heard(&e(2500)));
        assert!(!c.heard(&e(9500)), "it began after the call");
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn a_call_that_was_none_leaves_no_file() {
        let state = std::env::temp_dir().join(format!("steer-no-call-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        let folder = transcript::folder(&state);
        // Nothing answers at the address, and the sound never ends.
        let desktop = Desktop { url: "ws://127.0.0.1:9/".into(), cmd: Some("exec sleep 60".into()) };
        let c = Calls::new(folder.clone(), desktop, Arc::default(), Arc::new(|_| {}));
        let files = || -> Vec<String> { std::fs::read_dir(&folder).unwrap().flatten().map(|f| f.file_name().into_string().unwrap()).filter(|f| f != ".gitignore").collect() };
        assert!(c.begin());
        let now = listener::now_ms();
        assert!(c.heard(&json!({ "type": "utterance", "id": "u", "text": "The spare key is under the pot.", "began": now, "duration_ms": 100, "at": now + 100 })));
        let until = Instant::now() + Duration::from_secs(5);
        while c.last.lock().unwrap().as_ref().unwrap().lines().is_empty() {
            assert!(Instant::now() < until, "the words were never written");
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(files().len(), 2, "the records and the page");
        c.discard();
        assert_eq!(files(), Vec::<String>::new());
        assert!(c.name(1, "Bill").is_none(), "there is no last call");
        assert!(c.end().is_none());
        // The next call is written as ever.
        assert!(c.begin());
        assert_eq!(files().len(), 2);
        c.discard();
        let _ = std::fs::remove_dir_all(&state);
    }
}
