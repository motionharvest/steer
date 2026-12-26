//! Reads requests that lean on Steer's memory with the live Haiku reader, and
//! checks each reading: "it" turned into the named thing, one short question
//! when two things fit, the answer to that question, a teaching kept without
//! a task, a correction that redirects its task and is kept, and asking what
//! Steer knows or telling it to forget.
//!
//! Then it times plain readings, with no "it" in them, asked with the memory
//! hook in place and without it, to show the memory costs them nothing.
//!
//!   cargo run --example memory_samples -- [--json out.json] [--times N]
//!
//! The memory each sample is read against is written out here, in the shape
//! the graph's summary has, so the samples do not depend on the desktop.

use serde_json::json;
use std::sync::Arc;
use std::time::Instant;
use steer::flag::Flag;
use steer::intent::{Change, List, Task};
use steer::memory::{reading_context, Knowledge};
use steer::read::{question_with, Ask, Reader, Remembers, Stretch};

struct Sample {
    name: &'static str,
    before: &'static str,
    stretch: &'static str,
    tasks: Vec<(&'static str, &'static str)>,
    things: Vec<&'static str>,
    taught: Vec<(&'static str, &'static str)>,
    asked: Option<&'static str>,
    /// Checks the changes; returns what is wrong.
    check: fn(&[Change]) -> Result<(), String>,
}

fn title_of(c: &[Change]) -> Vec<String> {
    c.iter()
        .flat_map(|c| match c {
            Change::Add { titles, .. } => titles.clone(),
            Change::Amend { title, .. } | Change::Rename { title, .. } => vec![title.clone()],
            Change::Instruct { text, .. } => vec![text.clone()],
            _ => vec![],
        })
        .collect()
}

fn samples() -> Vec<Sample> {
    let calc = vec![
        "window \"Calculator\" (gnome-calculator), opened by task \"Open the calculator\", 6 s ago",
        "task \"Open the calculator\" (done), opened window \"Calculator\", 7 s ago",
        "window \"Home\" (org.gnome.Nautilus), open since before Steer started",
    ];
    vec![
        Sample {
            name: "close it now names the calculator",
            before: "open the calculator",
            stretch: "okay close it now",
            tasks: vec![("Open the calculator", "done")],
            things: calc.clone(),
            taught: vec![],
            asked: None,
            check: |c| {
                let t = title_of(c);
                match (c, t.first()) {
                    ([Change::Add { .. }], Some(t)) if t.to_lowercase().contains("calculator") && t.to_lowercase().contains("close") => Ok(()),
                    _ => Err(format!("wanted one add closing the calculator, got {c:?}")),
                }
            },
        },
        Sample {
            name: "close it after a while still names the calculator",
            before: "open the calculator so anyway I was thinking about lunch",
            stretch: "you can close it",
            tasks: vec![("Open the calculator", "done")],
            things: calc.clone(),
            taught: vec![],
            asked: None,
            check: |c| match title_of(c).first() {
                Some(t) if t.to_lowercase().contains("calculator") => Ok(()),
                _ => Err(format!("{c:?}")),
            },
        },
        Sample {
            name: "two windows fit, so Steer asks",
            before: "open the calculator and a text editor",
            stretch: "close that window",
            tasks: vec![("Open the calculator", "done"), ("Open a text editor", "done")],
            things: vec![
                "window \"Untitled Document 1 - gedit\" (gedit), opened by task \"Open a text editor\", 5 s ago",
                "window \"Calculator\" (gnome-calculator), opened by task \"Open the calculator\", 5 s ago",
                "task \"Open a text editor\" (done), opened window \"Untitled Document 1 - gedit\", 5 s ago",
                "task \"Open the calculator\" (done), opened window \"Calculator\", 5 s ago",
            ],
            taught: vec![],
            asked: None,
            check: |c| match c {
                [Change::Ask { text }] if text.ends_with('?') && text.split_whitespace().count() <= 12 => Ok(()),
                _ => Err(format!("wanted one short question, got {c:?}")),
            },
        },
        Sample {
            name: "the answer to Steer's question finishes the request",
            before: "open the calculator and a text editor close that window",
            stretch: "the calculator",
            tasks: vec![("Open the calculator", "done"), ("Open a text editor", "done")],
            things: vec![
                "window \"Untitled Document 1 - gedit\" (gedit), opened by task \"Open a text editor\", 9 s ago",
                "window \"Calculator\" (gnome-calculator), opened by task \"Open the calculator\", 9 s ago",
            ],
            taught: vec![],
            asked: Some("Which window should I close?"),
            check: |c| match (c, title_of(c).first()) {
                ([Change::Add { .. }], Some(t)) if t.to_lowercase().contains("close") && t.to_lowercase().contains("calculator") => Ok(()),
                _ => Err(format!("wanted an add closing the calculator, got {c:?}")),
            },
        },
        Sample {
            name: "a teaching is kept and starts no task",
            before: "",
            stretch: "by the way when you open the calculator always put it in advanced mode",
            tasks: vec![],
            things: vec![],
            taught: vec![],
            asked: None,
            check: |c| match c {
                [Change::Remember { about, task: None, .. }] if about.to_lowercase().contains("calculator") => Ok(()),
                _ => Err(format!("wanted only a remember about the calculator, got {c:?}")),
            },
        },
        Sample {
            name: "a correction redirects the running task and is kept",
            before: "open my budget spreadsheet",
            stretch: "no not that one the one from March",
            tasks: vec![("Open my budget spreadsheet", "working")],
            things: vec![],
            taught: vec![],
            asked: None,
            check: |c| {
                let redirect = c.iter().any(|c| matches!(c, Change::Instruct { task, .. } | Change::Amend { task, .. } if task == "1"));
                let kept = c.iter().any(|c| matches!(c, Change::Remember { task: Some(t), about, .. } if t == "1" && about.to_lowercase().contains("budget")));
                let added = c.iter().any(|c| matches!(c, Change::Add { .. }));
                if redirect && kept && !added { Ok(()) } else { Err(format!("wanted an instruct or amend for task 1 and a remember tied to it, got {c:?}")) }
            },
        },
        Sample {
            name: "asked what it knows, Steer recalls",
            before: "",
            stretch: "what do you know about the calculator",
            tasks: vec![],
            things: vec![],
            taught: vec![("calculator", "Open the calculator in advanced mode.")],
            asked: None,
            check: |c| match c {
                [Change::Recall { about }] if about.to_lowercase().contains("calculator") => Ok(()),
                _ => Err(format!("{c:?}")),
            },
        },
        Sample {
            name: "told to forget a piece, Steer forgets it",
            before: "",
            stretch: "forget what I told you about the calculator",
            tasks: vec![],
            things: vec![],
            taught: vec![("notes", "Aaron's notes are in Obsidian."), ("calculator", "Open the calculator in advanced mode.")],
            asked: None,
            check: |c| match c {
                [Change::Forget { record }] if record == "2" => Ok(()),
                _ => Err(format!("wanted forget 2, got {c:?}")),
            },
        },
        Sample {
            name: "a forget cut off before its thing waits for the rest",
            before: "",
            stretch: "forget what I told you",
            tasks: vec![],
            things: vec![],
            taught: vec![("notes", "Aaron's notes are in Obsidian."), ("calculator", "Open the calculator in advanced mode.")],
            asked: None,
            check: |c| if c.is_empty() { Ok(()) } else { Err(format!("wanted nothing yet (unfinished), got {c:?}")) },
        },
        Sample {
            name: "a change of a piece forgets the old and keeps the new",
            before: "",
            stretch: "actually my notes are in Logseq now",
            tasks: vec![],
            things: vec![],
            taught: vec![("notes", "Aaron's notes are in Obsidian.")],
            asked: None,
            check: |c| {
                let forgot = c.iter().any(|c| matches!(c, Change::Forget { record } if record == "1"));
                let kept = c.iter().any(|c| matches!(c, Change::Remember { text, .. } if text.contains("Logseq")));
                if forgot && kept && !c.iter().any(|c| matches!(c, Change::Add { .. })) { Ok(()) } else { Err(format!("{c:?}")) }
            },
        },
    ]
}

fn list(tasks: &[(&str, &str)]) -> List {
    let tasks: Vec<Task> = tasks.iter().enumerate().map(|(i, (t, s))| Task { id: (i + 1).to_string(), title: t.to_string(), state: s.to_string(), add: None, instructions: vec![], note: String::new() }).collect();
    let working: Vec<String> = tasks.iter().filter(|t| t.state == "working").map(|t| t.id.clone()).collect();
    List { current: working.last().cloned(), working, tasks }
}

/// A stretch read a last time, as a finished utterance, unless its words
/// stop short of a thing, as the cut-off forget does.
fn stretch(before: &str, text: &str) -> Stretch {
    let n = text.split_whitespace().count();
    let last = text != "forget what I told you";
    Stretch { flag: Flag { id: 1, start: 0, end: n.saturating_sub(1), text: text.into(), grew: false, seen: n }, before: before.into(), after: String::new(), last, sure: false }
}

fn hook(things: Vec<String>, knowledge: Knowledge, asked: Option<String>) -> Remembers {
    Arc::new(move |s: &Stretch| reading_context(&s.flag.text, &things, &knowledge, asked.as_deref()))
}

fn median(mut v: Vec<u128>) -> u128 {
    v.sort();
    v[v.len() / 2]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = args.iter().position(|a| a == "--json").and_then(|i| args.get(i + 1)).cloned();
    let times: usize = args.iter().position(|a| a == "--times").and_then(|i| args.get(i + 1)).and_then(|n| n.parse().ok()).unwrap_or(8);
    let plain = Reader::new();
    let mut report = vec![];
    let mut wrong = 0;
    for s in samples() {
        let mut k = Knowledge::default();
        for (about, text) in &s.taught {
            k.add("teaching", about, text, "", "earlier", 1);
        }
        let h = hook(s.things.iter().map(|t| t.to_string()).collect(), k, s.asked.map(str::to_string));
        let reader = Reader::new().remembering(h.clone());
        let l = list(&s.tasks);
        let st = stretch(s.before, s.stretch);
        let q = question_with(&st, &l, Some(&h));
        let r = reader.read(&st, &l);
        let (ok, changes, ms, reply) = match &r {
            Ok(r) => ((s.check)(&r.changes), r.changes.clone(), r.ms, r.reply.clone()),
            Err(e) => (Err(e.clone()), vec![], 0, String::new()),
        };
        if ok.is_err() {
            wrong += 1;
        }
        println!("{} {:>5} ms  {}{}", if ok.is_ok() { "ok   " } else { "WRONG" }, ms, s.name, ok.as_ref().err().map(|e| format!("\n        {e}")).unwrap_or_default());
        report.push(json!({ "name": s.name, "ok": ok.is_ok(), "problem": ok.err(), "question": q, "reply": reply, "changes": changes, "ms": ms }));
    }

    // Plain readings: no "it", nothing taught about what they name. The hook
    // adds nothing to their question, so they are asked exactly as before.
    let plain_stretches = ["add a task to check the weather in Boston", "find a dentist open on Saturdays", "back up the projects folder to the external drive", "play some jazz from my music folder"];
    let things: Vec<String> = samples()[0].things.iter().map(|t| t.to_string()).collect();
    let mut k = Knowledge::default();
    k.add("teaching", "calculator", "Open the calculator in advanced mode.", "", "earlier", 1);
    let h = hook(things, k, None);
    let with = Reader::new().remembering(h.clone());
    let (mut a, mut b) = (vec![], vec![]);
    let empty = list(&[]);
    for i in 0..times {
        let st = stretch("", plain_stretches[i % plain_stretches.len()]);
        assert_eq!(question_with(&st, &empty, Some(&h)), question_with(&st, &empty, None), "a plain reading's question is unchanged");
        // Alternate which goes first, so neither always finds the warmer process.
        let (first, second): (&Reader, &Reader) = if i % 2 == 0 { (&plain, &with) } else { (&with, &plain) };
        let t = Instant::now();
        let _ = first.read(&st, &empty);
        let t1 = t.elapsed().as_millis();
        let t = Instant::now();
        let _ = second.read(&st, &empty);
        let t2 = t.elapsed().as_millis();
        if i % 2 == 0 {
            a.push(t1);
            b.push(t2);
        } else {
            b.push(t1);
            a.push(t2);
        }
    }
    let (ma, mb) = (median(a.clone()), median(b.clone()));
    println!("plain readings, median of {times}: {ma} ms without the memory hook, {mb} ms with it");
    let summary = json!({ "samples": report, "wrong": wrong, "plain_ms_without": a, "plain_ms_with": b, "median_without": ma, "median_with": mb });
    if let Some(path) = out {
        std::fs::write(&path, serde_json::to_string_pretty(&summary).unwrap()).unwrap();
        println!("{path}");
    }
    std::process::exit(if wrong > 0 { 1 } else { 0 });
}
