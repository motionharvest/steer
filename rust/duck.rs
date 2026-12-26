//! Turns other programs' sound down while the user talks, such as a video.
//!
//! The first sound of a voice turns it down, for a moment; the words that
//! follow keep it down until the user has been quiet for the quiet time, the
//! one a request waits for (see [`crate::ready`]), so it stays down through
//! their pauses. A sound without words, such as a cough, is soon over.
//!
//! What is changed is `softVolumes`, the gain PipeWire applies to one stream,
//! and never the volume the desktop shows. That one is remembered for each
//! program, so a video that ended while it was turned down would leave the
//! next one quiet. The way of undoing it, and the reason, are Screen Prompt
//! 3's (`duck_guard` in its `audio/talk.sh`), which turns other programs down
//! while an agent's reply is read aloud. When both do, whoever ends last puts
//! the sound back.

use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How loud other programs stay, as a part of their own loudness, unless
/// `STEER_DUCK` says otherwise.
const LEVEL: f64 = 0.2;
/// How often new streams are looked for while the sound is down.
const LOOK: Duration = Duration::from_millis(250);

/// One program's sound, by its PipeWire number.
#[derive(Debug, Clone, PartialEq)]
struct Stream {
    /// Never used again for another stream, as the number is.
    serial: u64,
    pid: Option<u32>,
    /// Its own volume, for each channel.
    volume: Vec<f64>,
}

type Streams = BTreeMap<u64, Stream>;

enum Order {
    /// Down until then, or longer when it already is.
    Down(Instant),
    Up,
    Stop,
}

/// The one who turns the sound down and up, on a thread of its own.
#[derive(Default)]
pub struct Duck(Option<(Mutex<Sender<Order>>, Mutex<Option<JoinHandle<()>>>)>);

/// The level `STEER_DUCK` asks for; `None` when it is `off`.
fn level(set: Option<&str>) -> Option<f64> {
    match set.map(str::trim) {
        Some("off") => None,
        Some(s) => Some(s.parse::<f64>().ok().filter(|l| (0.0..=1.0).contains(l)).unwrap_or(LEVEL)),
        None => Some(LEVEL),
    }
}

impl Duck {
    /// What was turned down is written to `file` until it is put back, so
    /// that a Steer that was killed puts it back when it starts again.
    pub fn new(file: PathBuf) -> Duck {
        match level(std::env::var("STEER_DUCK").ok().as_deref()) {
            Some(level) => Duck::with(file, level, |s| !ours(s)),
            None => Duck::default(),
        }
    }

    fn with(file: PathBuf, level: f64, which: impl Fn(&Stream) -> bool + Send + 'static) -> Duck {
        let (tx, rx) = channel();
        let thread = thread::spawn(move || {
            let mut down = Down { level, held: read(&file), left: HashSet::new(), theirs: HashSet::new(), file };
            down.put_back();
            let mut until: Option<Instant> = None;
            let mut looked = Instant::now();
            loop {
                let wait = match until {
                    Some(t) => t.saturating_duration_since(Instant::now()).min(LOOK),
                    None => Duration::from_secs(3600),
                };
                match rx.recv_timeout(wait) {
                    Ok(Order::Down(t)) => {
                        let was = until.replace(until.map_or(t, |u| u.max(t)));
                        if was.is_some() && looked.elapsed() < LOOK {
                            continue;
                        }
                    }
                    Ok(Order::Up) => until = until.map(|_| Instant::now()),
                    Ok(Order::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => {}
                }
                match until {
                    Some(t) if t <= Instant::now() => {
                        until = None;
                        down.put_back();
                        down.left.clear();
                    }
                    Some(_) => {
                        looked = Instant::now();
                        down.look(&which)
                    }
                    None => {}
                }
            }
            down.put_back();
        });
        Duck(Some((Mutex::new(tx), Mutex::new(Some(thread)))))
    }

    fn order(&self, o: Order) {
        if let Some((tx, _)) = &self.0 {
            let _ = tx.lock().unwrap().send(o);
        }
    }

    /// The user talks: the sound goes down, or stays down, for `time` more.
    pub fn down(&self, time: Duration) {
        self.order(Order::Down(Instant::now() + time));
    }

    /// Puts the sound back now.
    pub fn up(&self) {
        self.order(Order::Up);
    }

    /// Puts the sound back, and waits until it is.
    pub fn stop(&self) {
        self.order(Order::Stop);
        if let Some(t) = self.0.as_ref().and_then(|(_, t)| t.lock().unwrap().take()) {
            let _ = t.join();
        }
    }
}

/// What is turned down.
struct Down {
    level: f64,
    /// Each stream with the volume it had.
    held: Streams,
    /// Streams the user has set the volume of meanwhile, which stay as they are.
    left: HashSet<u64>,
    /// Streams Screen Prompt 3 had turned down at the last look.
    theirs: HashSet<u64>,
    file: PathBuf,
}

impl Down {
    fn look(&mut self, which: &impl Fn(&Stream) -> bool) {
        let Some(now) = streams() else { return };
        let theirs = theirs();
        let (left, held) = (&mut self.left, &mut self.held);
        held.retain(|id, was| match now.get(id) {
            Some(s) if s.serial == was.serial && same(&s.volume, &was.volume) => true,
            Some(s) if s.serial == was.serial => {
                left.insert(was.serial);
                false
            }
            _ => false,
        });
        let new: Vec<u64> = now.iter().filter(|(id, s)| !held.contains_key(id) && !left.contains(&s.serial) && which(s)).map(|(id, _)| *id).collect();
        held.extend(new.iter().map(|id| (*id, now[id].clone())));
        // Written before the change, so that it can always be undone.
        self.write();
        for (id, s) in &self.held {
            // Screen Prompt 3 has just put this one back, at its full volume.
            if new.contains(id) || self.theirs.contains(&s.serial) && !theirs.contains(&s.serial) {
                set(*id, "softVolumes", s.volume.iter().map(|v| v * self.level));
            }
        }
        self.theirs = theirs;
    }

    fn put_back(&mut self) {
        for _ in 0..8 {
            if self.held.is_empty() {
                break;
            }
            if let Some(now) = streams() {
                let theirs = theirs();
                self.held.retain(|id, was| match now.get(id) {
                    // One Screen Prompt 3 still wants down is left for it to put back.
                    Some(s) => s.serial == was.serial && same(&s.volume, &was.volume) && !theirs.contains(&s.serial) && !restore(s),
                    None => false,
                });
            }
            if !self.held.is_empty() {
                thread::sleep(Duration::from_millis(200));
            }
        }
        self.theirs.clear();
        // What could not be put back stays written, and is tried again.
        self.write();
    }

    fn write(&self) {
        if self.held.is_empty() {
            let _ = std::fs::remove_file(&self.file);
            return;
        }
        let all: Vec<Value> = self.held.iter().map(|(id, s)| json!({ "id": id, "serial": s.serial, "vol": s.volume })).collect();
        let part = self.file.with_extension("part");
        if std::fs::write(&part, Value::from(all).to_string()).is_ok() {
            let _ = std::fs::rename(part, &self.file);
        }
    }
}

/// The streams written in a file, which Screen Prompt 3 writes in the same shape.
fn read(file: &Path) -> Streams {
    let all: Value = std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let volume = |v: &Value| v.as_array().map(|v| v.iter().filter_map(Value::as_f64).collect());
    all.as_array().into_iter().flatten().filter_map(|e| Some((e["id"].as_u64()?, Stream { serial: e["serial"].as_u64()?, pid: None, volume: volume(&e["vol"])? }))).collect()
}

/// What Screen Prompt 3 has turned down now.
fn theirs() -> HashSet<u64> {
    read(&crate::kokoro::state_dir().join("duck.json")).values().map(|s| s.serial).collect()
}

fn same(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
}

/// Whether a stream is Steer's own, such as its voice.
fn ours(s: &Stream) -> bool {
    let me = std::process::id();
    let parent = |pid: u32| -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit(')').next()?.split_whitespace().nth(1)?.parse().ok()
    };
    s.pid.is_some_and(|p| p == me || parent(p) == Some(me))
}

fn run(program: &str, args: &[String]) -> Option<Vec<u8>> {
    let out = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then_some(out.stdout)
}

fn set(id: u64, key: &str, volumes: impl Iterator<Item = f64>) -> bool {
    let all: Vec<String> = volumes.map(|v| format!("{v:.6}")).collect();
    run("pw-cli", &["set-param".into(), id.to_string(), "Props".into(), format!("{{ {key}: [ {} ] }}", all.join(", "))]).is_some()
}

/// Puts a stream's own volume back in charge, by moving it a hair and back, as
/// a hand on its slider would. Setting the gain back is reported and not done.
fn restore(s: &Stream) -> bool {
    // The volume `pactl` takes is the cube root of the gain.
    let raw: Vec<u64> = s.volume.iter().map(|v| ((65536.0 * v.max(0.0).cbrt()).round() as u64).max(1)).collect();
    let to = |less: u64| {
        let mut args = vec!["set-sink-input-volume".to_string(), s.serial.to_string()];
        args.extend(raw.iter().map(|r| (r - less).to_string()));
        run("pactl", &args).is_some()
    };
    to(1) && to(0)
}

/// Every program's sound there is now.
fn streams() -> Option<Streams> {
    parse(&run("pw-dump", &[])?)
}

/// `pw-dump` writes a list, and another one for whatever changes while it
/// runs: a later entry adds to the one before, or says that it is gone.
fn parse(dump: &[u8]) -> Option<Streams> {
    let mut all: BTreeMap<u64, Value> = BTreeMap::new();
    for list in serde_json::Deserializer::from_slice(dump).into_iter::<Value>() {
        for o in list.ok()?.as_array_mut()?.drain(..) {
            let Some(id) = o["id"].as_u64() else { continue };
            match (o["info"].as_object(), all.get_mut(&id)) {
                (None, _) => drop(all.remove(&id)),
                (Some(info), Some(was)) => info.iter().for_each(|(k, v)| was["info"][k] = v.clone()),
                (Some(_), None) => drop(all.insert(id, o)),
            }
        }
    }
    let number = |v: &Value| v.as_u64().or_else(|| v.as_str()?.parse().ok());
    let streams = all.iter().filter(|(_, o)| o["type"] == "PipeWire:Interface:Node" && o["info"]["props"]["media.class"] == "Stream/Output/Audio");
    let streams = streams.filter_map(|(id, o)| {
        let props = &o["info"]["props"];
        let volume = o["info"]["params"]["Props"].as_array()?.iter().find_map(|p| p["channelVolumes"].as_array().filter(|v| !v.is_empty()))?;
        let client = number(&props["client.id"]).and_then(|c| all.get(&c));
        let pid = number(&props["application.process.id"]).or_else(|| number(&client?["info"]["props"]["application.process.id"]));
        Some((*id, Stream { serial: number(&props["object.serial"])?, pid: pid.map(|p| p as u32), volume: volume.iter().filter_map(Value::as_f64).collect() }))
    });
    Some(streams.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_is_read() {
        assert_eq!([level(None), level(Some("off")), level(Some("0.5")), level(Some("loud"))], [Some(LEVEL), None, Some(0.5), Some(LEVEL)]);
    }

    #[test]
    fn the_programs_playing_are_read_with_what_changed_meanwhile() {
        let node = |id: u64, class: &str, volume: f64| json!({ "id": id, "type": "PipeWire:Interface:Node", "info": { "props": { "media.class": class, "object.serial": id + 100, "client.id": 7 }, "params": { "Props": [{ "channelVolumes": [volume, volume] }] } } });
        let first = json!([{ "id": 7, "type": "PipeWire:Interface:Client", "info": { "props": { "application.process.id": 42 } } }, node(1, "Stream/Output/Audio", 1.0), node(2, "Stream/Input/Audio", 1.0), node(3, "Stream/Output/Audio", 1.0)]);
        let later = json!([{ "id": 3, "info": null }, { "id": 1, "info": { "params": { "Props": [{ "channelVolumes": [0.5, 0.5] }] } } }]);
        let all = parse(format!("{first}\n{later}\n").as_bytes()).unwrap();
        assert_eq!(all, BTreeMap::from([(1, Stream { serial: 101, pid: Some(42), volume: vec![0.5, 0.5] })]));
        assert_eq!(parse(b"[{"), None);
    }

    /// The real audio server, with a sound of the test's own that goes to an
    /// output nobody hears: `cargo test --lib duck -- --ignored`.
    #[test]
    #[ignore]
    fn a_sound_goes_down_while_the_user_talks_and_comes_back() {
        let load = Command::new("pactl").args(["load-module", "module-null-sink", "sink_name=steer_duck_test"]).output().unwrap();
        let module = String::from_utf8(load.stdout).unwrap().trim().to_string();
        let mut player = Command::new("bash").args(["-c", "exec pacat --raw --rate=16000 --channels=1 --format=s16le --device=steer_duck_test < <(python3 -c \"import sys,math,struct\nsys.stdout.buffer.write(b''.join(struct.pack('<h',int(9000*math.sin(i*.2))) for i in range(16000*20)))\")"]).spawn().unwrap();
        thread::sleep(Duration::from_millis(1200));
        let loud = || {
            let out = Command::new("timeout").args(["0.6", "parecord", "--raw", "--rate=16000", "--channels=1", "--format=s16le", "--latency-msec=20", "--device=steer_duck_test.monitor"]).output().unwrap().stdout;
            let s: Vec<f64> = out.chunks_exact(2).map(|p| i16::from_le_bytes([p[0], p[1]]) as f64).collect();
            let s = &s[s.len() / 2..];
            (s.iter().map(|v| v * v).sum::<f64>() / s.len() as f64).sqrt()
        };
        let file = std::env::temp_dir().join(format!("steer-duck-{}.json", std::process::id()));
        let pid = player.id();
        let duck = || Duck::with(file.clone(), 0.2, move |s| s.pid == Some(pid));
        let result = std::panic::catch_unwind(|| {
            let whole = loud();
            let near = |v: f64, part: f64| assert!((v / whole - part).abs() < 0.03, "{v} of {whole}, not {part}");
            let d = duck();
            let asked = Instant::now();
            d.down(Duration::from_millis(1500));
            while !file.exists() {
                thread::sleep(Duration::from_millis(1));
            }
            println!("down after {:?}", asked.elapsed());
            near(loud(), 0.2);
            thread::sleep(Duration::from_millis(1200));
            near(loud(), 1.0);
            assert!(!file.exists());
            // Stopped while down, and killed while down.
            d.down(Duration::from_secs(60));
            near(loud(), 0.2);
            d.stop();
            near(loud(), 1.0);
            let d = duck();
            d.down(Duration::from_secs(60));
            near(loud(), 0.2);
            let kept = std::fs::read(&file).unwrap();
            d.stop();
            let (id, s) = read_bytes(&kept);
            assert!(set(id, "softVolumes", s.volume.iter().map(|v| v * 0.2)));
            near(loud(), 0.2);
            std::fs::write(&file, kept).unwrap();
            let d = duck();
            thread::sleep(Duration::from_millis(300));
            near(loud(), 1.0);
            // The user moves its volume while it is down: it is theirs.
            d.down(Duration::from_secs(60));
            near(loud(), 0.2);
            let half = |v: &str| Command::new("pactl").args(["set-sink-input-volume", &s.serial.to_string(), v]).status().unwrap();
            half("80%");
            thread::sleep(Duration::from_millis(600));
            near(loud(), 0.512);
            d.stop();
            near(loud(), 0.512);
            half("100%");
        });
        let _ = player.kill();
        let _ = player.wait();
        let _ = Command::new("pactl").args(["unload-module", &module]).status();
        let _ = std::fs::remove_file(&file);
        result.unwrap();
    }

    fn read_bytes(kept: &[u8]) -> (u64, Stream) {
        let file = std::env::temp_dir().join(format!("steer-duck-kept-{}.json", std::process::id()));
        std::fs::write(&file, kept).unwrap();
        let one = read(&file).into_iter().next().unwrap();
        let _ = std::fs::remove_file(file);
        one
    }
}
