//! Tries what Jev does at once with sample words, on the real Jev.
//!
//!   cargo run --example link_samples -- [--all] [--repeat <n>] [file]
//!
//! Each sample of test/link/samples.json is sent as Steer sends it, and what
//! comes of it is held against what is wanted. Two kinds of miss differ:
//! "left" went on to Haiku, which costs a second, and "wrong" was done.

use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use steer::intent::{Change, List, Place, Task, Tool};
use steer::link::{placed, Linker, Scene};
use steer::trace::{Act, Spot};

fn told(c: &Change) -> String {
    let t = |id: &str| format!("t{id}");
    match c {
        Change::Instruct { task, .. } => format!("detail {}", t(task)),
        Change::Skip { task } => format!("remove {}", t(task)),
        Change::GoTo { task } => format!("work_on {}", t(task)),
        Change::Tell { task } => format!("tell {}", t(task)),
        Change::Move { task, to } => format!("{} {}", match to { Place::Next => "do_next", Place::First => "do_first", Place::Last => "do_last" }, t(task)),
        Change::Item { item, act } => format!("{} i{item}", if *act == Act::Remove { "remove" } else { "hold" }),
        Change::Tool { tool } => match tool { Tool::StopListening => "stop_listening", Tool::ShowTrace => "show_outline", Tool::HideTrace => "hide_outline", Tool::Tidy => "clear_finished" }.into(),
        other => format!("{other:?}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let repeat = args.iter().position(|a| a == "--repeat").and_then(|i| args.get(i + 1)?.parse().ok()).unwrap_or(1usize);
    let v: Value = serde_json::from_str(&std::fs::read_to_string("test/link/samples.json").expect("the samples")).unwrap();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let tasks: Vec<Task> = v["tasks"].as_array().unwrap().iter().enumerate().map(|(i, t)| Task { id: (i + 1).to_string(), title: text(&t["title"]), state: text(&t["state"]), add: None, instructions: vec![], note: String::new() }).collect();
    let working: Vec<String> = tasks.iter().filter(|t| t.state == "working").map(|t| t.id.clone()).collect();
    let list = List { tasks, current: working.last().cloned(), working };
    let spots: Vec<Spot> = v["spots"].as_array().unwrap().iter().map(|s| Spot { item: s["item"].as_u64().unwrap() as u32, task: s["task"].as_u64().map(|t| t as u32), topic: text(&s["topic"]), text: text(&s["text"]), notes: s["notes"].as_array().into_iter().flatten().map(text).collect() }).collect();
    let samples: Vec<&Value> = v["samples"].as_array().unwrap().iter().cycle().take(v["samples"].as_array().unwrap().len() * repeat).collect();
    let linker = Linker::from_settings().unwrap_or_else(|e| panic!("{e}"));
    let (next, out) = (AtomicUsize::new(0), Mutex::new(vec![]));
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| while let Some(x) = samples.get(next.fetch_add(1, Ordering::SeqCst)) {
                let said = text(&x["said"]);
                let latest = x["latest"].as_str().unwrap_or("t2")[1..].to_string();
                let scene = Scene { latest: Some(latest), spots: spots.clone() };
                let l = linker.ask(&said, "", &list, &scene).unwrap_or_else(|e| panic!("{e}"));
                let did = placed(&l, &said, &list, &scene).map_or("haiku".into(), |c| told(&c));
                // A held task is held through its item in the trace.
                let did = if let Some(i) = did.strip_prefix("hold i").and_then(|i| i.parse::<u32>().ok()) { spots.iter().find(|s| s.item == i).and_then(|s| s.task).map_or(did, |t| format!("hold t{t}")) } else { did };
                out.lock().unwrap().push((said, text(&x["want"]), did, l));
            });
        }
    });
    let mut out = out.into_inner().unwrap();
    let mark = |want: &str, did: &str| if want == did { "right" } else if did == "haiku" { "left" } else { "wrong" };
    out.sort_by_key(|o| (mark(&o.1, &o.2), o.0.clone()));
    for (said, want, did, l) in out.iter().filter(|o| o.1 != o.2 || args.iter().any(|a| a == "--all")) {
        let p = |c: &Option<(String, f64)>| c.as_ref().map_or("-".into(), |c| format!("{} {:.2}", c.0, c.1));
        println!("{:<6}{said:?}: wanted {want}, did {did}\n      kind {}, about {}, tool {}, finished {:.2}, one {:.2}", mark(want, did), p(&l.kind), p(&l.target), p(&l.tool), l.finished, l.single);
    }
    let count = |m: &str| out.iter().filter(|o| mark(&o.1, &o.2) == m).count();
    let mut ms: Vec<u128> = out.iter().map(|o| o.3.ms).collect();
    ms.sort();
    println!("{} of {} right, {} left to Haiku, {} wrong; median {} ms", count("right"), out.len(), count("left"), count("wrong"), ms[ms.len() / 2]);
}
