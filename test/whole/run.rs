//! Whether Haiku puts new requests right against what was said, with the real
//! Haiku: `cargo run --release --example whole_samples [runs, 2 by default]`.
//! Each `want` is the notes a task is made from, words its title must hold (any
//! of those between bars), and words it must not.

use serde_json::Value;
use std::time::Instant;
use steer::whole::{haiku, parse, question, New};

fn texts(v: &Value) -> Vec<String> {
    serde_json::from_value(v.clone()).unwrap()
}

fn main() {
    let runs: usize = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(2);
    let list: Vec<Value> = serde_json::from_str(include_str!("samples.json")).unwrap();
    let all: Vec<&Value> = list.iter().cycle().take(list.len() * runs).collect();
    let run = |some: Vec<&Value>| {
        let (mut ask, mut right) = (haiku(), 0);
        for s in some {
            let new: Vec<New> = s["notes"].as_array().unwrap().iter().zip(1..).map(|(n, id)| (id, n["title"].as_str().unwrap().to_string(), texts(&n["added"]))).collect();
            let start = Instant::now();
            let reply = ask(&question(&texts(&s["words"]), &[s["before"].as_str().unwrap().to_string()], &new, &texts(&s["others"]))).unwrap_or_default();
            let took = start.elapsed().as_secs_f32();
            // What each task is afterwards: its notes and its title.
            let after: Option<Vec<(Vec<u32>, String)>> = parse(&reply, &new).map(|all| {
                let joined: Vec<u32> = all.iter().flat_map(|w| w.joined.clone()).collect();
                new.iter().filter(|n| !joined.contains(&n.0)).map(|n| all.iter().find(|w| w.id == n.0).map(|w| ([vec![w.id], w.joined.clone()].concat(), w.title.clone())).unwrap_or((vec![n.0], n.1.clone()))).collect()
            });
            let ok = after.as_ref().is_some_and(|got| {
                let want = s["want"].as_array().unwrap();
                got.len() == want.len()
                    && got.iter().zip(want).all(|((from, title), w)| {
                        let title = title.to_lowercase();
                        serde_json::json!(from) == w[0] && texts(&w[1]).iter().all(|t| t.split('|').any(|t| title.contains(t))) && !texts(&w[2]).iter().any(|t| title.contains(t.as_str()))
                    })
            });
            right += usize::from(ok);
            println!("{} {took:.1}s  {} -> {after:?}", if ok { "ok  " } else { "FAIL" }, s["words"]);
            if after.is_none() {
                println!("     {reply}");
            }
        }
        right
    };
    // Four askers side by side.
    let right: usize = std::thread::scope(|scope| {
        let all: Vec<_> = (0..4).map(|n| all.iter().skip(n).step_by(4).copied().collect()).map(|some| scope.spawn(move || run(some))).collect();
        all.into_iter().map(|t| t.join().unwrap()).sum()
    });
    println!("{right} of {} right", all.len());
    std::process::exit(i32::from(right < all.len()));
}
