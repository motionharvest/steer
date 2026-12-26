//! Whether the person is on a call.
//!
//! No program says "a call began", so this reads the two things every call
//! does: one program uses the microphone and plays sound, both without a
//! break. The audio server knows which programs do ([`streams`] asks `pactl`),
//! so a call is found in any app or browser, and no sound is listened to here.
//! It says too which output the program plays to, for whoever listens there.
//!
//! What else looks like that, and is no call:
//!
//! - Screen Prompt 3 holds the microphone all day and speaks its replies, so
//!   it is left out by name, with a few recorders ([`NEVER`]).
//! - Any other program that has held the microphone for [`ALL_DAY`] before it
//!   made a sound is a dictation app too, until it lets go of the microphone.
//! - A sound that was already playing well before the microphone was opened,
//!   such as music in the browser a page now listens in, is not the call's.
//! - A chime is over before both have gone on for [`STEADY`].
//!
//! Firefox plays a silent stream of its own whenever a page listens, so there a
//! page that uses the microphone for more than [`STEADY`] counts as a call,
//! even before anyone else is heard.
//!
//! A muted person may have no microphone open at all. So a call goes on while its program uses the microphone or still plays the
//! call's sound, and ends once both have been gone for [`GONE`], which also
//! carries it over a change of headphones.

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How long one program must use the microphone and play sound to be on a call.
pub const STEADY: Duration = Duration::from_secs(3);
/// How long both must be gone before the call is over.
pub const GONE: Duration = Duration::from_secs(6);
/// How long a program that is not on a call must be off the microphone to have
/// let go of it. Firefox changes streams in less as a page goes on listening.
const LET_GO: Duration = Duration::from_secs(1);
/// How long before the microphone opens the call's own sound may begin.
const BEFORE: Duration = Duration::from_secs(60);
/// A program that held the microphone this long without a sound is no call.
const ALL_DAY: Duration = Duration::from_secs(30 * 60);
/// Programs that use the microphone and play sound without being on a call,
/// as their names' first words.
const NEVER: &[&str] = &["screen prompt", "steer", "obs", "audacity", "ardour"];

/// How soon after a change the streams are read, so a burst is read once.
const SETTLE: Duration = Duration::from_millis(250);
/// How often they are read while a call may be about to begin or end, and
/// otherwise, in case a change went unheard.
const SOON: Duration = Duration::from_millis(500);
const LATER: Duration = Duration::from_secs(20);

/// A program using a microphone or playing sound at this moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    /// The audio server's number for it, never used for another.
    pub id: u64,
    /// True for the microphone, false for sound played.
    pub mic: bool,
    pub name: String,
    pub binary: String,
    pub pid: Option<u32>,
    /// The number of the output a sound is played to, and the output.
    pub sink: Option<u64>,
    pub output: Option<Output>,
}

/// Something sound is played to, such as speakers or headphones.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    /// The source that gives what it plays, for recording.
    pub monitor: String,
    /// Whether it is the computer's default one.
    pub default: bool,
}

/// What the watcher tells.
#[derive(Debug, Clone, PartialEq)]
pub enum Told {
    /// The call's program plays to the output with this monitor: told before
    /// the call is, and again when it changes.
    Plays(String),
    /// A call began, or is over.
    On(bool),
}

impl Stream {
    /// Whether two streams are one program's. Chromium names its two streams
    /// differently and has one process for both.
    fn same(&self, other: &Stream) -> bool {
        (self.pid.is_some() && self.pid == other.pid) || (!self.binary.is_empty() && self.name == other.name && self.binary == other.binary)
    }

    fn never(&self) -> bool {
        let starts = |s: &str| NEVER.iter().any(|n| s.to_lowercase().strip_prefix(n).is_some_and(|rest| !rest.starts_with(char::is_alphanumeric)));
        starts(&self.name) || starts(&self.binary)
    }
}

/// The call under way.
struct Call {
    /// The microphone stream it began with, which says whose call it is.
    by: Stream,
    sounds: HashSet<u64>,
    gone: Option<Instant>,
}

/// Turns what the streams are, look by look, into calls that begin and end.
#[derive(Default)]
pub struct Calls {
    since: HashMap<(bool, u64), Instant>,
    call: Option<Call>,
    /// Programs the person said are not on a call, for as long as they keep
    /// the microphone, each with when it was last seen to have let go.
    not: Vec<(Stream, Option<Instant>)>,
    /// The monitor of the output the call's program plays to.
    plays: Option<String>,
    /// Something may be about to begin or end, so the next look comes soon.
    soon: bool,
}

impl Calls {
    /// The person says the call under way is none.
    pub fn not_a_call(&mut self) {
        if let Some(call) = self.call.take() {
            self.not.push((call.by, None));
        }
    }

    /// What there is to tell after a look at the streams as they are now.
    fn tell(&mut self, streams: &[Stream], now: Instant) -> Vec<Told> {
        let change = self.look(streams, now);
        let mut told = vec![];
        let plays = self.call.as_ref().and_then(|c| playing(streams, &c.by));
        if let Some(p) = plays.as_ref().filter(|_| plays != self.plays) {
            told.push(Told::Plays(p.clone()));
        }
        // Without a sound there is none, so that one that comes back is told.
        self.plays = plays;
        told.extend(change.map(Told::On));
        told
    }

    /// Takes in the streams as they are now. `Some(true)` when a call has
    /// begun and `Some(false)` when it is over, each once.
    pub fn look(&mut self, streams: &[Stream], now: Instant) -> Option<bool> {
        self.since.retain(|k, _| streams.iter().any(|s| (s.mic, s.id) == *k));
        for s in streams {
            self.since.entry((s.mic, s.id)).or_insert(now);
        }
        self.soon = false;
        let (mics, sounds): (Vec<&Stream>, Vec<&Stream>) = streams.iter().partition(|s| s.mic);
        self.not.retain_mut(|(by, gone)| {
            if gone.is_some_and(|at| now.duration_since(at) >= LET_GO) {
                return false;
            }
            if mics.iter().any(|m| m.same(by)) {
                *gone = None;
            } else {
                gone.get_or_insert(now);
            }
            true
        });
        match &mut self.call {
            None => {
                let since = |s: &Stream| self.since[&(s.mic, s.id)];
                for mic in mics.into_iter().filter(|m| !m.never() && !self.not.iter().any(|(by, _)| m.same(by))) {
                    let opened = since(mic);
                    let theirs: Vec<&Stream> = sounds.iter().copied().filter(|s| s.same(mic) && !s.never() && since(s) + BEFORE >= opened && since(s) < opened + ALL_DAY).collect();
                    let Some(first) = theirs.iter().map(|s| since(s)).min() else { continue };
                    if now.duration_since(first.max(opened)) < STEADY {
                        self.soon = true;
                        continue;
                    }
                    self.call = Some(Call { by: mic.clone(), sounds: theirs.iter().map(|s| s.id).collect(), gone: None });
                    self.soon = false;
                    return Some(true);
                }
                None
            }
            Some(call) => {
                let mic = mics.iter().any(|m| m.same(&call.by));
                call.sounds.retain(|id| sounds.iter().any(|s| s.id == *id));
                // The call's sound moves to a new stream with the headphones.
                // A video begun beside a call that still sounds is not its own.
                if mic && call.sounds.is_empty() {
                    call.sounds = sounds.iter().filter(|s| s.same(&call.by)).map(|s| s.id).collect();
                }
                if mic || !call.sounds.is_empty() {
                    call.gone = None;
                    return None;
                }
                if now.duration_since(*call.gone.get_or_insert(now)) < GONE {
                    self.soon = true;
                    return None;
                }
                self.call = None;
                Some(false)
            }
        }
    }
}

/// The monitor of the output the program `by` plays to. When it plays to more
/// than one, the call is on the one that is not the default: a call's page or
/// program lets its output be chosen, while other sounds of the same program,
/// such as a video or Firefox's silent stream, go to the default. Of several,
/// the newest counts.
fn playing(streams: &[Stream], by: &Stream) -> Option<String> {
    let theirs = streams.iter().filter(|s| !s.mic && s.same(by));
    theirs.filter_map(|s| Some((s.output.as_ref()?, s.id))).max_by_key(|(o, id)| (!o.default, *id)).map(|(o, _)| o.monitor.clone())
}

/// The monitor of the output that is heard: the default one when anything
/// plays to it, and otherwise the one the newest sound goes to.
fn sounding(streams: &[Stream]) -> Option<String> {
    let all = streams.iter().filter(|s| !s.mic).filter_map(|s| Some((s.output.as_ref()?, s.id)));
    all.max_by_key(|(o, id)| (o.default, *id)).map(|(o, _)| o.monitor.clone())
}

/// The programs using a microphone or playing sound now, from the audio
/// server; `None` when it does not answer.
pub fn streams() -> Option<Vec<Stream>> {
    let ask = |args: &[&str]| -> Option<Value> {
        let out = Command::new("pactl").env("LC_ALL", "C.UTF-8").arg("--format=json").args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        out.status.success().then(|| serde_json::from_slice(&out.stdout).ok())?
    };
    let mut all = running(&ask(&["list", "sources"])?, &ask(&["list", "source-outputs"])?, &ask(&["list", "sink-inputs"])?);
    // Only which output is heard hangs on these, so a call is found without.
    if all.iter().any(|s| !s.mic) {
        if let (Some(sinks), Some(info)) = (ask(&["list", "sinks"]), ask(&["info"])) {
            let outputs = outputs(&sinks, &info);
            for s in all.iter_mut().filter(|s| !s.mic) {
                s.output = s.sink.and_then(|n| outputs.get(&n).cloned());
            }
        }
    }
    Some(all)
}

/// The outputs by their numbers.
fn outputs(sinks: &Value, info: &Value) -> HashMap<u64, Output> {
    let output = |s: &Value| Some((s["index"].as_u64()?, Output { monitor: s["monitor_source"].as_str()?.to_string(), default: s["name"] == info["default_sink_name"] }));
    sinks.as_array().into_iter().flatten().filter_map(output).collect()
}

/// The streams at work among `pactl`'s lists. A paused one is not, and neither
/// is one that reads a sound output (a recording of the desktop) or only its
/// level (a volume meter).
fn running(sources: &Value, records: &Value, plays: &Value) -> Vec<Stream> {
    let outputs: HashSet<u64> =
        sources.as_array().into_iter().flatten().filter(|s| s["properties"]["device.class"] == "monitor" || s["name"].as_str().is_some_and(|n| n.ends_with(".monitor"))).filter_map(|s| s["index"].as_u64()).collect();
    let read = |list: &Value, mic: bool| -> Vec<Stream> {
        list.as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["corked"] != true)
            .filter(|s| !mic || (s["properties"]["stream.monitor"] != "true" && !s["source"].as_u64().is_some_and(|n| outputs.contains(&n))))
            .filter_map(|s| {
                let p = |k: &str| s["properties"][k].as_str().unwrap_or("").to_string();
                Some(Stream { id: s["index"].as_u64()?, mic, name: p("application.name"), binary: p("application.process.binary"), pid: p("application.process.id").parse().ok(), sink: s["sink"].as_u64(), output: None })
            })
            .collect()
    };
    let mut all = read(records, true);
    all.extend(read(plays, false));
    all
}

/// Looks each time `changes` says the streams changed, until it closes or
/// `stop` is set. Streams that cannot be read change nothing.
fn serve(calls: &Mutex<Calls>, read: impl Fn() -> Option<Vec<Stream>>, changes: Receiver<()>, stop: &AtomicBool, on: impl Fn(Told)) {
    while !stop.load(Ordering::SeqCst) {
        let told = read().map(|s| calls.lock().unwrap().tell(&s, Instant::now()));
        for t in told.into_iter().flatten() {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            on(t);
        }
        let soon = calls.lock().unwrap().soon;
        match changes.recv_timeout(if soon { SOON } else { LATER }) {
            Ok(()) => {
                thread::sleep(SETTLE);
                while changes.try_recv().is_ok() {}
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Watches for calls until it is stopped.
pub struct Watch {
    calls: Arc<Mutex<Calls>>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Watch {
    /// `on` is called with what there is to tell of each call, and `output`
    /// with the monitor of the output sound is played to, when that changes.
    pub fn start(on: impl Fn(Told) + Send + 'static, output: impl Fn(&str) + Send + 'static) -> Watch {
        let (stop, child) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None::<Child>)));
        let calls: Arc<Mutex<Calls>> = Arc::default();
        let (tx, rx) = channel();
        {
            // The audio server tells of each change, so nothing is polled.
            let (stop, child) = (stop.clone(), child.clone());
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let started = Command::new("pactl").env("LC_ALL", "C").arg("subscribe").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
                    if let Ok(mut c) = started {
                        let out = c.stdout.take();
                        *child.lock().unwrap() = Some(c);
                        // A stop that came before the child was there to end.
                        if stop.load(Ordering::SeqCst) {
                            end(&child);
                        }
                        for line in out.into_iter().flat_map(|o| BufReader::new(o).lines()).map_while(Result::ok) {
                            // Its own looks show up as clients, which are left out.
                            if (line.contains("source-output") || line.contains("sink-input")) && tx.send(()).is_err() {
                                break;
                            }
                        }
                        end(&child);
                    }
                    // The audio server is away, or restarting.
                    for _ in 0..20 {
                        if stop.load(Ordering::SeqCst) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            });
        }
        {
            let (calls, stop) = (calls.clone(), stop.clone());
            let last = Mutex::new(None);
            let look = move || {
                let all = streams()?;
                let mut last = last.lock().unwrap();
                if let Some(now) = sounding(&all).filter(|now| last.as_ref() != Some(now)) {
                    output(&now);
                    *last = Some(now);
                }
                Some(all)
            };
            thread::spawn(move || serve(&calls, look, rx, &stop, on));
        }
        Watch { calls, stop, child }
    }

    /// The call under way is none, and its program is not taken to be on one
    /// until it has let go of the microphone. `on` is not called for it.
    pub fn not_a_call(&self) {
        self.calls.lock().unwrap().not_a_call();
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        end(&self.child);
    }
}

fn end(child: &Mutex<Option<Child>>) {
    if let Some(mut c) = child.lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stream(mic: bool, id: u64, name: &str, pid: u32) -> Stream {
        Stream { id, mic, name: name.into(), binary: name.to_lowercase(), pid: Some(pid), sink: None, output: None }
    }
    fn mic(id: u64, name: &str, pid: u32) -> Stream {
        stream(true, id, name, pid)
    }
    fn sound(id: u64, name: &str, pid: u32) -> Stream {
        stream(false, id, name, pid)
    }

    /// Looks twice a second for `secs`, and gives when each change came.
    struct Day {
        calls: Calls,
        start: Instant,
        at: f32,
    }
    impl Day {
        fn new() -> Day {
            Day { calls: Calls::default(), start: Instant::now(), at: 0.0 }
        }
        fn go(&mut self, secs: f32, streams: &[Stream]) -> Vec<(bool, f32)> {
            let (mut out, from) = (vec![], self.at);
            while self.at < from + secs {
                if let Some(on) = self.calls.look(streams, self.start + Duration::from_secs_f32(self.at)) {
                    out.push((on, self.at - from));
                }
                self.at += 0.5;
            }
            out
        }
    }

    #[test]
    fn a_program_that_listens_and_plays_is_a_call_until_it_does_neither() {
        let mut d = Day::new();
        let (m, s) = (mic(1, "Zoom", 7), sound(2, "Zoom", 7));
        assert_eq!(d.go(60.0, &[]), []);
        assert_eq!(d.go(20.0, &[m.clone()]), [], "waiting for the others to come");
        assert_eq!(d.go(600.0, &[m.clone(), s.clone()]), [(true, 3.0)], "once, a moment after both");
        assert_eq!(d.go(60.0, &[]), [(false, 6.0)], "once, a moment after both are gone");
    }

    #[test]
    fn a_dictation_app_that_holds_the_microphone_all_day_is_no_call() {
        let mut d = Day::new();
        let held = mic(1, "Screen Prompt 3", 7);
        assert_eq!(d.go(30.0, &[held.clone(), sound(2, "Screen Prompt 3", 7)]), [], "it speaks as Steer starts");
        assert_eq!(d.go(3600.0, &[held.clone()]), []);
        assert_eq!(d.go(60.0, &[held.clone(), sound(3, "Screen Prompt 3", 7)]), [], "it speaks later");

        // One it does not know by name.
        let mut d = Day::new();
        let held = mic(1, "Dictate", 7);
        assert_eq!(d.go(3600.0, &[held.clone()]), []);
        assert_eq!(d.go(60.0, &[held.clone(), sound(3, "Dictate", 7)]), []);
        // A call beside it is still found.
        let on = [held.clone(), mic(4, "Chromium input", 9), sound(5, "Chromium", 9)];
        assert_eq!(d.go(60.0, &on), [(true, 3.0)]);
        assert_eq!(d.go(60.0, &[held]), [(false, 6.0)]);
    }

    #[test]
    fn two_programs_a_chime_and_music_from_before_are_no_call() {
        let mut d = Day::new();
        assert_eq!(d.go(60.0, &[mic(1, "Recorder", 7), sound(2, "Player", 8)]), []);
        assert_eq!(d.go(2.0, &[mic(3, "Firefox", 9), sound(4, "Firefox", 9)]), [], "a chime");
        assert_eq!(d.go(60.0, &[mic(3, "Firefox", 9)]), []);
        let music = sound(5, "Firefox", 9);
        assert_eq!(d.go(600.0, &[music.clone()]), []);
        assert_eq!(d.go(60.0, &[music.clone(), mic(6, "Firefox", 9)]), [], "a page listens while music plays");
        assert_eq!(d.go(60.0, &[music, mic(6, "Firefox", 9), sound(7, "Firefox", 9)]), [(true, 3.0)], "a call beside the music");
    }

    #[test]
    fn muting_and_changing_headphones_do_not_end_a_call() {
        let mut d = Day::new();
        let (m, s) = (mic(1, "Firefox", 9), sound(2, "Firefox", 9));
        assert_eq!(d.go(10.0, &[m.clone(), s.clone()]), [(true, 3.0)]);
        assert_eq!(d.go(600.0, &[s.clone()]), [], "muted, with the microphone closed");
        assert_eq!(d.go(10.0, &[mic(3, "Firefox", 9), s]), []);
        assert_eq!(d.go(4.0, &[]), [], "both move to the headphones");
        assert_eq!(d.go(60.0, &[mic(4, "Firefox", 9), sound(5, "Firefox", 9)]), []);
        // A video begun during the call plays on after it.
        let video = sound(6, "Firefox", 9);
        assert_eq!(d.go(60.0, &[mic(4, "Firefox", 9), sound(5, "Firefox", 9), video.clone()]), []);
        assert_eq!(d.go(60.0, &[video]), [(false, 6.0)]);
    }

    #[test]
    fn the_output_the_calls_program_plays_to_is_told_as_it_changes() {
        let sinks = json!([
            { "index": 54, "name": "usb", "monitor_source": "usb.monitor" },
            { "index": 56, "name": "speakers", "monitor_source": "speakers.monitor" }
        ]);
        let known = outputs(&sinks, &json!({ "default_sink_name": "speakers" }));
        let to = |id: u64, name: &str, pid: u32, sink: u64| Stream { output: known.get(&sink).cloned(), ..sound(id, name, pid) };
        let mut c = Calls::default();
        let start = Instant::now();
        let mut look = |secs: u64, streams: &[Stream]| c.tell(streams, start + Duration::from_secs(secs));
        let plays = |m: &str| Told::Plays(m.into());
        let (m, silent, music) = (mic(1, "Firefox", 9), to(2, "Firefox", 9, 56), to(3, "Player", 8, 54));
        assert_eq!(look(0, &[m.clone(), silent.clone(), music.clone()]), []);
        assert_eq!(look(3, &[m.clone(), silent.clone(), music.clone()]), [plays("speakers.monitor"), Told::On(true)], "another program's output is not the call's");
        assert_eq!(look(4, &[m.clone(), silent.clone()]), []);
        // The others are heard on the headphones, beside the page's silent stream.
        let usb = to(4, "Firefox", 9, 54);
        assert_eq!(look(5, &[m.clone(), silent.clone(), usb.clone()]), [plays("usb.monitor")]);
        // A video begun later on the speakers takes nothing away.
        assert_eq!(look(6, &[m.clone(), silent, usb.clone(), to(5, "Firefox", 9, 56)]), []);
        // Moved, gone for a moment, and back.
        assert_eq!(look(7, &[m.clone(), to(4, "Firefox", 9, 56)]), [plays("speakers.monitor")]);
        assert_eq!(look(8, &[m.clone()]), []);
        assert_eq!(look(9, &[m.clone(), to(6, "Firefox", 9, 56)]), [plays("speakers.monitor")]);
        // An output that cannot be told changes nothing.
        assert_eq!(look(10, &[m, sound(7, "Firefox", 9)]), []);
        assert_eq!(look(11, &[]), []);
        assert_eq!(look(17, &[]), [Told::On(false)]);
    }

    #[test]
    fn a_program_said_not_to_be_on_a_call_is_none_until_it_lets_go_of_the_microphone() {
        let mut d = Day::new();
        let page = [mic(1, "Firefox", 9), sound(2, "Firefox", 9)];
        assert_eq!(d.go(10.0, &page), [(true, 3.0)]);
        d.calls.not_a_call();
        assert_eq!(d.go(600.0, &page), [], "it keeps listening");
        assert_eq!(d.go(0.5, &[]), []);
        assert_eq!(d.go(600.0, &[mic(3, "Firefox", 9), sound(4, "Firefox", 9)]), [], "it only changed streams");
        // Another program's call is still found, and is not this one's to end.
        let zoom = [mic(3, "Firefox", 9), sound(4, "Firefox", 9), mic(5, "Zoom", 7), sound(6, "Zoom", 7)];
        assert_eq!(d.go(60.0, &zoom), [(true, 3.0)]);
        assert_eq!(d.go(60.0, &zoom[..2]), [(false, 6.0)]);
        assert_eq!(d.go(5.0, &[]), [], "it lets go");
        assert_eq!(d.go(60.0, &[mic(7, "Firefox", 9), sound(8, "Firefox", 9)]), [(true, 3.0)]);
    }

    #[test]
    fn a_call_under_way_when_steer_starts_is_found() {
        assert_eq!(Day::new().go(10.0, &[mic(1, "Zoom", 7), sound(2, "Zoom", 7)]), [(true, 3.0)]);
    }

    #[test]
    fn paused_streams_meters_and_desktop_recordings_are_left_out() {
        let props = |name: &str, more: Value| {
            let mut p = json!({ "application.name": name, "application.process.id": "7", "application.process.binary": "app" });
            p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            p
        };
        let sources = json!([
            { "index": 54, "name": "out.monitor", "properties": { "device.class": "monitor" } },
            { "index": 55, "name": "mic", "properties": { "device.class": "sound" } }
        ]);
        let records = json!([
            { "index": 1, "source": 55, "corked": false, "properties": props("Call", json!({})) },
            { "index": 2, "source": 55, "corked": true, "properties": props("Muted", json!({})) },
            { "index": 3, "source": 54, "corked": false, "properties": props("Desktop recorder", json!({})) },
            { "index": 4, "source": 55, "corked": false, "properties": props("Meter", json!({ "stream.monitor": "true" })) }
        ]);
        let plays = json!([
            { "index": 5, "sink": 56, "corked": false, "properties": props("Call", json!({})) },
            { "index": 6, "sink": 56, "corked": true, "properties": props("Paused video", json!({})) }
        ]);
        let found: Vec<(u64, bool, String)> = running(&sources, &records, &plays).into_iter().map(|s| (s.id, s.mic, s.name)).collect();
        assert_eq!(found, [(1, true, "Call".to_string()), (5, false, "Call".to_string())]);
    }

    #[test]
    fn the_watcher_tells_once_of_each_change_and_nothing_after_it_is_stopped() {
        let now: Arc<Mutex<Option<Vec<Stream>>>> = Arc::new(Mutex::new(Some(vec![])));
        let (tx, rx) = channel();
        let (told_tx, told) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let t = {
            let (now, stop) = (now.clone(), stop.clone());
            thread::spawn(move || serve(&Mutex::default(), move || now.lock().unwrap().clone(), rx, &stop, move |on| told_tx.send(on).unwrap()))
        };
        *now.lock().unwrap() = Some(vec![mic(1, "Zoom", 7), sound(2, "Zoom", 7)]);
        tx.send(()).unwrap();
        assert_eq!(told.recv_timeout(STEADY + Duration::from_secs(3)), Ok(Told::On(true)));
        *now.lock().unwrap() = None;
        tx.send(()).unwrap();
        assert!(told.recv_timeout(Duration::from_secs(1)).is_err(), "an audio server that does not answer ends no call");
        *now.lock().unwrap() = Some(vec![]);
        tx.send(()).unwrap();
        assert_eq!(told.recv_timeout(GONE + Duration::from_secs(3)), Ok(Told::On(false)));
        stop.store(true, Ordering::SeqCst);
        drop(tx);
        t.join().unwrap();
        assert!(told.try_recv().is_err());
    }

    /// Prints what the audio server says for `STEER_WATCH_SECS`, to try the
    /// watcher against a program on a call.
    #[test]
    #[ignore]
    fn watch_the_real_audio_server() {
        let secs = std::env::var("STEER_WATCH_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(30);
        let start = Instant::now();
        let watch = Watch::start(move |on| println!("{:5.1} {on:?}", start.elapsed().as_secs_f32()), |_| ());
        let mut last = None;
        while start.elapsed() < Duration::from_secs(secs) {
            let now = streams();
            if now != last {
                println!("{:5.1} {:?}", start.elapsed().as_secs_f32(), now.iter().flatten().map(|s| (if s.mic { "mic" } else { "sound" }, s.id, s.name.as_str(), s.pid)).collect::<Vec<_>>());
                last = now;
            }
            thread::sleep(Duration::from_millis(500));
        }
        watch.stop();
    }
}
