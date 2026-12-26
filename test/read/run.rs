//! Speaks samples into the live flagger and reads each flag with Haiku, then
//! checks the list changes against what each sample should make. It runs
//! every intent sample in test/intent/samples.json, each said as one
//! utterance, and every sample in test/read/samples.json, said as the
//! utterances Velma would send, so a sentence split in two is covered.
//!
//! Words arrive one at a time as partials at a speaking pace and each
//! utterance is sent as final after its last word, as in the flag samples.
//! The changes of all flags in a sample are added up, adds merged into one,
//! and compared with the expected list. Exits 1 when any sample is wrong.
//! Usage:
//!   cargo run --example read_samples -- [--json out.json] [--only text] [--conversations] [--jev] [--link] [--lumps] [--part i/n]

use serde_json::{json, Value};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use steer::flag::{Flagger, Out};
use steer::intent::{apply, Change, List};
use steer::read::{run, Event, Follow};

const PACE: Duration = Duration::from_millis(330);
const PAUSE: Duration = Duration::from_millis(700);

/// All adds merged into one, each with its latest titles after any retitle,
/// only the last rename of each task, other changes as they came.
fn merged(changes: &[Change]) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    let mut adds: Vec<(String, Vec<String>)> = vec![];
    for c in changes {
        match c {
            Change::Add { id, titles, .. } => {
                if adds.is_empty() {
                    out.push(json!({ "type": "add" }));
                }
                adds.push((id.clone(), titles.clone()));
            }
            Change::Retitle { add, titles } => {
                if let Some(a) = adds.iter_mut().find(|a| &a.0 == add) {
                    a.1 = titles.clone();
                }
            }
            // Only the last rename of a task shows on the list.
            Change::Rename { task, .. } => {
                out.retain(|o| !(o["type"] == "rename" && o["task"] == task.as_str()));
                out.push(serde_json::to_value(c).unwrap());
            }
            other => out.push(serde_json::to_value(other).unwrap()),
        }
    }
    let titles: Vec<String> = adds.into_iter().flat_map(|a| a.1).collect();
    for o in out.iter_mut().filter(|o| o["type"] == "add") {
        o["count"] = titles.len().into();
        o["titles"] = titles.clone().into();
    }
    out
}

fn matches(got: &[Value], want: &[Value]) -> bool {
    got.len() == want.len() && want.iter().zip(got).all(|(w, g)| w.as_object().unwrap().iter().all(|(k, v)| &g[k] == v))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let has = |f: &str| args.iter().any(|a| a == f);
    let (show_jev, only_conversations) = (has("--jev"), has("--conversations"));
    let root = env!("CARGO_MANIFEST_DIR");
    let intent: Value = serde_json::from_str(&std::fs::read_to_string(format!("{root}/test/intent/samples.json")).unwrap()).unwrap();
    let split: Value = serde_json::from_str(&std::fs::read_to_string(format!("{root}/test/read/samples.json")).unwrap()).unwrap();
    let mut start: List = serde_json::from_value(intent["list"].clone()).unwrap();
    // The samples give each task's state; the working set follows them, as
    // it does on the worker's own list and after every `apply`.
    start.working = start.tasks.iter().filter(|t| t.state == "working").map(|t| t.id.clone()).collect();
    let mut samples: Vec<(String, Vec<Value>, Vec<Value>, Option<Vec<Vec<Value>>>)> = vec![];
    for s in intent["samples"].as_array().unwrap() {
        let say = s["say"].as_str().unwrap().to_string();
        samples.push((say.clone(), vec![say.into()], s["expect"].as_array().unwrap().clone(), None));
    }
    for s in split["samples"].as_array().unwrap() {
        samples.push((s["name"].as_str().unwrap().to_string(), s["say"].as_array().unwrap().clone(), s["expect"].as_array().unwrap().clone(), None));
    }
    // A conversation starts with an empty list and is judged by the list it ends with.
    for s in split["conversations"].as_array().unwrap() {
        samples.push((s["name"].as_str().unwrap().to_string(), s["say"].as_array().unwrap().clone(), vec![],
            Some([&s["list"], &s["or"]].iter().filter_map(|l| l.as_array().cloned()).collect())));
    }
    let key = steer::keys::jev_key();
    // --link has Jev link each stretch to a task on the list before Haiku reads it.
    // Some samples are read with topics of the trace, or the things open on the computer.
    let topics: Arc<Mutex<Value>> = Arc::default();
    let shown = topics.clone();
    let mut follow = Follow::with_reader(Arc::new(steer::read::Reader::new().remembering(Arc::new(move |_| {
        let t = shown.lock().unwrap().clone();
        let mut more = serde_json::Map::new();
        for k in ["topics", "memory"] {
            if t[k].is_array() {
                more.insert(k.into(), t[k].clone());
            }
        }
        (!more.is_empty()).then(|| Value::Object(more))
    }))));
    let link = args.iter().any(|a| a == "--link");
    let lumps = has("--lumps");
    let (mut passed, mut total) = (0, 0);
    let mut ms = vec![];
    let mut rows = vec![];
    if only_conversations {
        samples.retain(|s| s.3.is_some());
    }
    // `--part 2/6` runs the second of six parts, so all can run side by side.
    if let Some((i, n)) = arg("--part").and_then(|p| p.split_once('/').and_then(|(i, n)| Some((i.parse::<usize>().ok()?, n.parse::<usize>().ok()?)))) {
        let mut at = 0;
        samples.retain(|_| { at += 1; (at - 1) % n == i - 1 });
    }
    for (name, say, want, ends) in samples {
        if arg("--only").is_some_and(|o| !name.contains(&o)) {
            continue;
        }
        total += 1;
        *topics.lock().unwrap() = split["samples"].as_array().unwrap().iter().chain(split["conversations"].as_array().unwrap()).find(|s| s["name"] == name.as_str()).cloned().unwrap_or_default();
        let (tx, rx) = channel();
        // The flagger's sender is taken back at the end so the reader stops.
        let ftx = Arc::new(Mutex::new(Some(tx.clone())));
        let hold = ftx.clone();
        let flagger = Flagger::new(key.clone(), move |o| {
            match o {
                Out::Flag(f) => {
                    if let Some(t) = ftx.lock().unwrap().as_ref() {
                        let _ = t.send(Event::Flag(f));
                    }
                }
                Out::Read { seen, answers, .. } if show_jev => println!("    jev at {seen} words: {answers:?}"),
                _ => {}
            }
        })
        .unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(2)
        });
        // Haiku's reader works the flags in order, beside the speaking.
        let begin = if ends.is_some() { List { tasks: vec![], current: None, working: vec![] } } else { start.clone() };
        let list = Arc::new(Mutex::new(begin));
        let log: Arc<Mutex<Vec<Value>>> = Arc::default();
        let made: Arc<Mutex<Vec<Change>>> = Arc::default();
        let t0 = Instant::now();
        let reader = {
            let (f, list, log, made) = (flagger.clone(), list.clone(), log.clone(), made.clone());
            let mut follow = std::mem::take(&mut follow);
            let mut ids = 100;
            follow.reset();
            if link {
                follow = follow.with_linker(steer::link::Linker::from_settings().unwrap());
            }
            std::thread::spawn(move || {
                let (w, n, g, l) = (f.clone(), f.clone(), f.clone(), list.clone());
                run(rx, &mut follow, &|a, b| w.words(a, b), &|| n.len(), &|| g.going(), &|| l.lock().unwrap().clone(), &mut |ev, r| {
                    let what = match ev {
                        Event::Flag(flag) => json!({ "flag": flag.text }),
                        Event::Heard(n) => json!({ "heard": n }),
                    };
                    match r {
                        Ok(r) => {
                                                        let now = list.lock().unwrap().clone();
                            *list.lock().unwrap() = apply(&now, &r.changes, &mut || { ids += 1; format!("n{ids}") });
                            made.lock().unwrap().extend(r.changes.iter().cloned());
                            log.lock().unwrap().push(json!({ "at": t0.elapsed().as_millis() as u64, "read": what, "ms": r.ms as u64, "unfinished": r.unfinished, "reply": r.reply, "linked": r.linked, "changes": r.changes }));
                        }
                        Err(e) => log.lock().unwrap().push(json!({ "read": what, "error": e })),
                    }
                });
                follow
            })
        };
        for u in &say {
            // Between utterances a conversation can wait, or have a task end.
            if let Some(ms) = u["wait"].as_u64() {
                std::thread::sleep(Duration::from_millis(ms));
            }
            if let Some(state) = u["state"].as_str() {
                let (mut l, note) = (list.lock().unwrap(), u["note"].as_str().unwrap_or(""));
                (l.current, l.working) = (None, vec![]);
                if let Some(t) = l.tasks.last_mut() {
                    (t.state, t.note) = (state.to_string(), note.to_string());
                    flagger.asked((state != "done").then(|| format!("I need you for {}: {note}.", t.title)).as_deref());
                }
            }
            let Some(u) = u.as_str() else { continue };
            let w: Vec<&str> = u.split_whitespace().collect();
            for i in 0..w.len() {
                std::thread::sleep(PACE);
                // The real listener sends a sentence in a few pieces, so Jev has
                // far fewer chances to hear a request in it.
                if !lumps || i + 1 == w.len() || i + 1 == w.len() * 3 / 4 {
                    flagger.partial(&w[..=i].join(" "));
                }
            }
            std::thread::sleep(Duration::from_millis(150));
            flagger.utterance(u);
            // As the session does, "go ahead" alone is read whole.
            if steer::ready::only_go_ahead(u) {
                let (len, id) = (flagger.len(), u32::MAX - total as u32);
                let _ = tx.send(Event::Flag(steer::flag::Flag { id, start: len - w.len(), end: len - 1, text: u.to_string(), grew: false, seen: len }));
            }
            let _ = tx.send(Event::Heard(flagger.len()));
            std::thread::sleep(PAUSE);
        }
        while flagger.busy() {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(100));
        drop(tx);
        hold.lock().unwrap().take();
        follow = reader.join().unwrap();
        let got = merged(&made.lock().unwrap());
        // The list itself must hold exactly the tasks the sample asks to add.
        let tasks = list.lock().unwrap().tasks.clone();
        let grew = tasks.len() - if ends.is_some() { 0 } else { start.tasks.len() };
        let want_new: usize = want.iter().filter_map(|w| w["count"].as_u64()).sum::<u64>() as usize;
        // A conversation's list holds exactly these tasks, each with its words
        // in its title or instructions; "a|b" takes either.
        let holds = |t: &steer::intent::Task, w: &Value| {
            let text = format!("{} {}", t.title, t.instructions.join(" ")).to_lowercase();
            w["has"].as_array().unwrap().iter().all(|h| h.as_str().unwrap().split('|').any(|h| text.contains(h)))
                && w["state"].as_str().is_none_or(|s| s == t.state)
        };
        let ok = match &ends {
            Some(lists) => lists.iter().any(|l| l.len() == tasks.len() && l.iter().zip(&tasks).all(|(w, t)| holds(t, w))),
            None => matches(&got, &want) && grew == want_new,
        };
        passed += ok as usize;
        let log = log.lock().unwrap().clone();
        ms.extend(log.iter().filter_map(|l| l["ms"].as_u64()));
        println!("{} {name}", if ok { "pass" } else { "FAIL" });
        for l in &log {
            println!("    {} -> {}", l["read"], l.get("changes").or(l.get("error")).unwrap_or(&Value::Null));
            if show_jev {
                println!("      reply {}", l["reply"]);
            }
        }
        if !ok {
            println!("    wanted {}", ends.as_ref().map_or_else(|| Value::from(want.clone()), |l| json!(l)));
            println!("    list {}", serde_json::to_string(&tasks).unwrap());
        }
        rows.push(json!({ "name": name, "say": say, "ok": ok, "tasks_added": grew, "want": want, "got": got, "reads": log }));
    }
    ms.sort();
    println!("\n{passed}/{total} samples right");
    println!("Haiku readings: {}, median {} ms, slowest {} ms", ms.len(), ms.get(ms.len() / 2).unwrap_or(&0), ms.last().unwrap_or(&0));
    if let Some(out) = arg("--json") {
        std::fs::write(out, serde_json::to_string_pretty(&json!({ "passed": passed, "total": total, "haiku_ms": ms, "rows": rows })).unwrap()).unwrap();
    }
    std::process::exit(if passed == total { 0 } else { 1 });
}
