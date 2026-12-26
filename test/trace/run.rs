//! Whole conversations read into the trace by the real Haiku, judged by the
//! tree they end with. Each `test/trace/*.json` holds a list of them:
//!
//! { "name": "...", "steps": [ {"say": "..."}, {"task": 1, "text": "..."},
//!   {"done": 1}, {"skip": 1}, {"found": 1, "text": "..."}, {"tidy": true} ],
//!   "has": ["regex over the outline", ...], "lacks": [...], "stops": [1],
//!   "closed": true, "organize": true }
//!
//! "closed" is for a box that stays closed throughout, and "organize" for a
//! tree that is put in order as a whole once it stands still.
//!
//! `{"call": "the garden fence", "agreed": [["", "Ring the yard"], ["Martina",
//! "Send the quote"]]}` adds a call that is over; no name is the user.
//! "folds" is how many tasks must be given up for the one they are part of.
//! `{"start": "slides"}` starts the topic whose name holds the word, and "starts"
//! is how many tasks that must make.
//! `{"speak": "..."}` says it a few words at a time, as the listener hears it.
//! Each other step waits for the reading of the one before it. Run all, or those
//! whose file or name holds a word:
//!
//!     cargo test --release --test trace_reading -- [word]

use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use steer::agreed::{Agreed, Reading};
use steer::trace::{Trace, Work};
use steer::transcript::{Transcript, Who};
use steer::worker::Status;

fn main() {
    let word = std::env::args().skip(1).find(|a| !a.starts_with('-')).unwrap_or_default();
    let (mut ran, mut failed) = (0, 0);
    let mut files: Vec<_> = std::fs::read_dir("test/trace").unwrap().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    files.sort();
    for file in files {
        let list: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        for c in list {
            let name = format!("{}: {}", file.file_stem().unwrap().to_string_lossy(), c["name"].as_str().unwrap());
            if !name.contains(&word) {
                continue;
            }
            ran += 1;
            let wrong = run(&c);
            println!("{} {name}", if wrong.is_empty() { "ok  " } else { "FAIL" });
            for w in &wrong {
                println!("     {w}");
            }
            failed += usize::from(!wrong.is_empty());
        }
    }
    println!("{} of {ran} passed", ran - failed);
    std::process::exit(i32::from(failed > 0));
}

fn run(c: &Value) -> Vec<String> {
    let stops: Arc<Mutex<Vec<u64>>> = Arc::default();
    let stopped = stops.clone();
    let started: Arc<Mutex<Vec<String>>> = Arc::default();
    let adds = started.clone();
    let folded: Arc<Mutex<Vec<String>>> = Arc::default();
    let made_one = folded.clone();
    let work = Work {
        stop: Box::new(move |t| stopped.lock().unwrap().push(t.into())),
        // Tasks a start makes are numbered from 101.
        add: Box::new(move |titles| {
            let mut a = adds.lock().unwrap();
            titles.into_iter().map(|t| { a.push(t); 100 + a.len() as u32 }).collect()
        }),
        freeze: Box::new(|_, _| {}),
        whole: Box::new(|ids, size| println!("the whole of tasks {ids:?} is {size:?}")),
        fold: Box::new(move |later, first, request| made_one.lock().unwrap().push(format!("{later} into {first}: {request}"))),
    };
    let trace = Trace::new(Arc::new(|_| {}), work);
    trace.open(c["closed"] != true);
    // With STEER_ORGANIZE set, every conversation is also put in order.
    let organize = c["organize"] == true || std::env::var_os("STEER_ORGANIZE").is_some();
    if organize {
        trace.organize();
    }
    let mut texts = std::collections::HashMap::new();
    let mut slowest = Duration::ZERO;
    for s in c["steps"].as_array().unwrap() {
        let text = s["text"].as_str().unwrap_or_default().to_string();
        let mut status = |key: &str, status: Status| {
            if let Some(id) = s[key].as_u64() {
                if !text.is_empty() {
                    texts.insert(id, text.clone());
                }
                trace.tasks(&[(id as u32, texts.get(&id).cloned().unwrap_or_default(), status)]);
            }
        };
        status("task", Status::Working);
        status("done", Status::Done);
        status("skip", Status::Skipped);
        if let Some(id) = s["found"].as_u64() {
            trace.found(id as u32, &text);
        }
        if let Some(about) = s["call"].as_str() {
            call(&trace, about, s["agreed"].as_array().unwrap());
        }
        if let Some(say) = s["say"].as_str() {
            trace.heard(say, true);
        }
        if let Some(name) = s["start"].as_str() {
            let topic = trace.topics().into_iter().find(|t| t["name"].as_str().unwrap().to_lowercase().contains(name));
            match topic {
                Some(t) => drop(trace.start(t["topic"].as_u64().unwrap() as u32, &format!("Start on {name}"))),
                None => return vec![format!("no topic {name}; the tree:\n{}", trace.outline())],
            }
        }
        // Spoken: the words come a few at a time and are read while they do.
        if let Some(speak) = s["speak"].as_str() {
            let words: Vec<&str> = speak.split_whitespace().collect();
            for n in (2..words.len()).step_by(2) {
                trace.heard(&words[..n].join(" "), false);
                std::thread::sleep(Duration::from_millis(600));
            }
            trace.heard(speak, true);
            // The next sentence follows on without waiting for the reading.
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        if s["tidy"] == true {
            trace.tidy();
        }
        let t = Instant::now();
        while !trace.settled() && t.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
        }
        slowest = slowest.max(t.elapsed());
    }
    let t = Instant::now();
    std::thread::sleep(Duration::from_millis(100));
    while !trace.settled() && t.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(20));
    }
    while organize && !(trace.settled() && trace.ordered()) && t.elapsed() < Duration::from_secs(45) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let outline = trace.outline();
    if c["organize"] == true {
        println!("{outline}");
    }
    let holds = |p: &Value| regex::Regex::new(&format!("(?i){}", p.as_str().unwrap())).unwrap().is_match(&outline);
    let list = |k: &str| c[k].as_array().cloned().unwrap_or_default();
    let mut wrong: Vec<String> = list("has").iter().filter(|p| !holds(p)).map(|p| format!("lacks {p}")).collect();
    wrong.extend(list("lacks").iter().filter(|p| holds(p)).map(|p| format!("holds {p}")));
    let made = started.lock().unwrap().clone();
    if c["starts"].as_u64().is_some_and(|n| n as usize != made.len()) {
        wrong.push(format!("started {}: {made:?}", made.len()));
    }
    // "folds" is how many tasks must have become part of another.
    let folded = folded.lock().unwrap().clone();
    if folded.len() as u64 != c["folds"].as_u64().unwrap_or(0) {
        wrong.push(format!("made one: {folded:?}"));
    }
    let want: Vec<u64> = list("stops").iter().filter_map(Value::as_u64).collect();
    if *stops.lock().unwrap() != want {
        wrong.push(format!("stopped {:?}, not {want:?}", stops.lock().unwrap()));
    }
    if !wrong.is_empty() {
        wrong.push(format!("slowest reading {:.1} s; the tree:\n{outline}", slowest.as_secs_f32()));
    }
    wrong
}

/// Adds a call that is over to the trace, as its transcript was read.
fn call(trace: &Trace, about: &str, list: &[Value]) {
    let folder = std::env::temp_dir().join(format!("steer-trace-call-{}", std::process::id()));
    let t = Transcript::begin(&folder, 1_700_000_000_000).unwrap();
    let agreed = list
        .iter()
        .enumerate()
        .map(|(n, a)| {
            let (name, what) = (a[0].as_str().unwrap(), a[1].as_str().unwrap());
            let who = if name.is_empty() { Who::Me } else { Who::Voice(n as u32 + 1) };
            let line = t.line(1_700_000_000_000 + n as u64 * 1000, 900, who, what).unwrap();
            if !name.is_empty() {
                t.name(n as u32 + 1, name).unwrap();
            }
            Agreed { who, what: what.into(), when: None, line }
        })
        .collect();
    trace.call(&t, Some(&Reading { about: about.into(), agreed }));
    let _ = std::fs::remove_dir_all(folder);
}
