//! Runs every sample utterance through the live intent layer (Jev, and Haiku
//! for new task titles) and checks each against the list change it should
//! make. Prints one line per sample and a summary; exits 1 when any sample
//! fails or a change takes two seconds or longer. Usage:
//!   cargo run --example intent_samples -- [--json out.json] [--deadline ms]
//! --deadline shortens the wait for Haiku's titles, to exercise draft adds.

use serde_json::{json, Value};
use std::time::Duration;
use steer::intent::{apply, Change, Intent, List};

const LIMIT_MS: u128 = 2000;

fn matches(got: &[Change], want: &[Value]) -> bool {
    got.len() == want.len()
        && want.iter().zip(got).all(|(w, g)| {
            let g = serde_json::to_value(g).unwrap();
            if g["type"] != w["type"] {
                return false;
            }
            if w["type"] == "add" {
                return g["titles"].as_array().map(Vec::len) == w["count"].as_u64().map(|n| n as usize);
            }
            w.as_object().unwrap().iter().all(|(k, v)| &g[k] == v)
        })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/test/intent/samples.json");
    let data: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let list: List = serde_json::from_value(data["list"].clone()).unwrap();
    let samples = data["samples"].as_array().unwrap();
    let deadline = arg("--deadline").map(|d| Duration::from_millis(d.parse().unwrap())).unwrap_or(steer::intent::TITLE_DEADLINE);
    let mut intent = Intent::new(steer::keys::jev_key(), true, deadline).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2)
    });
    std::thread::sleep(Duration::from_secs(4)); // let the first title process start
    let mut n = 0;
    let mut new_id = move || {
        n += 1;
        format!("new{n}")
    };
    let mut rows = vec![];
    for s in samples {
        let say = s["say"].as_str().unwrap();
        let want = s["expect"].as_array().unwrap();
        let r = match intent.decide(say, &list.tasks, list.current.as_deref()) {
            Ok(r) => r,
            Err(e) => {
                println!("FAIL  error  {say}  ->  {e}");
                rows.push(json!({ "say": say, "ok": false, "error": e }));
                continue;
            }
        };
        let after = apply(&list, &r.changes, &mut new_id);
        let later = r.later.and_then(|l| l.wait()); // a draft add's retitle, when Haiku was late
        let retitled = later.as_ref().map(|l| {
            let add = match l {
                Change::Retitle { add, .. } => add.clone(),
                _ => unreachable!(),
            };
            apply(&after, std::slice::from_ref(l), &mut new_id).tasks.into_iter().filter(|t| t.add.as_ref() == Some(&add)).map(|t| t.title).collect::<Vec<_>>()
        });
        let unchanged = after == list;
        let ok = matches(&r.changes, want) && (!want.is_empty() || unchanged);
        let changes = serde_json::to_string(&r.changes).unwrap();
        let then = retitled.as_ref().map(|t| format!("  then retitled {}", serde_json::to_string(t).unwrap())).unwrap_or_default();
        println!("{} {:>5} ms  {say}  ->  {changes}{then}", if ok { "pass" } else { "FAIL" }, r.ms);
        rows.push(json!({ "say": say, "ok": ok, "ms": r.ms as u64, "kind": r.kind, "confidence": r.confidence, "changes": r.changes, "retitled": retitled, "list_unchanged": unchanged, "talk": want.is_empty() }));
        std::thread::sleep(Duration::from_secs(3)); // a speaker's pause; the next title process warms
    }
    drop(intent);
    let passed = rows.iter().filter(|r| r["ok"] == true).count();
    let mut ms: Vec<u64> = rows.iter().filter_map(|r| r["ms"].as_u64()).collect();
    ms.sort();
    let slow = ms.iter().filter(|m| **m as u128 >= LIMIT_MS).count();
    let talk: Vec<_> = rows.iter().filter(|r| r["talk"] == true).collect();
    let still = talk.iter().filter(|r| r["list_unchanged"] == true && r["changes"].as_array().is_some_and(Vec::is_empty)).count();
    println!("\n{passed}/{} samples map to the expected change", rows.len());
    println!("slowest {} ms, median {} ms, {slow} at or over {LIMIT_MS} ms", ms.last().unwrap_or(&0), ms.get(ms.len() / 2).unwrap_or(&0));
    println!("{still}/{} non-command samples left the list unchanged", talk.len());
    if let Some(out) = arg("--json") {
        std::fs::write(out, serde_json::to_string_pretty(&json!({ "passed": passed, "total": rows.len(), "rows": rows })).unwrap()).unwrap();
    }
    std::process::exit(if passed == rows.len() && slow == 0 { 0 } else { 1 });
}
