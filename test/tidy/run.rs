//! Asks Haiku what to close in each sample, with the prompt Steer uses.
//!
//!   cargo test --release --test tidying [-- "part of a name"]

use serde_json::Value;
use steer::tidy::{tidy, Ended};

fn main() {
    let only = std::env::args().skip(1).find(|a| !a.starts_with("--")).unwrap_or_default();
    let samples: Vec<Value> = serde_json::from_str(include_str!("samples.json")).unwrap();
    let samples: Vec<Value> = samples.into_iter().filter(|s| s["name"].as_str().unwrap().contains(&only)).collect();
    let all = samples.len();
    let runs: Vec<_> = samples
        .chunks(all.div_ceil(4).max(1))
        .map(|part| {
            let part = part.to_vec();
            std::thread::spawn(move || {
                let choose = tidy();
                part.iter().filter(|s| judge(&choose, s)).count()
            })
        })
        .collect();
    let right: usize = runs.into_iter().map(|r| r.join().unwrap()).sum();
    println!("{right} of {all} right");
}

fn judge(choose: &steer::tidy::Tidy, s: &Value) -> bool {
    let how = ["done", "failed", "dropped"].into_iter().find(|h| s["ended"] == *h).unwrap();
    let ended = Ended { request: s["request"].as_str().unwrap().into(), added: vec![], how, words: s["words"].as_str().unwrap().into(), opened: s["opened"].clone(), front: s["front"].clone() };
    let t = std::time::Instant::now();
    let c = choose(&ended);
    let ok = c.as_ref().is_some_and(|c| {
        let mut close = c.close.clone();
        close.sort();
        serde_json::json!(close) == s["close"] && (s["back"].is_null() || s["back"] == c.back)
    });
    println!("{} {:.1}s {}: {c:?}", if ok { "pass" } else { "FAIL" }, t.elapsed().as_secs_f64(), s["name"].as_str().unwrap());
    ok
}
