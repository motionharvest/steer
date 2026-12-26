//! Whether the judge tells finished tasks from ones only looked at, whether a
//! task handed back is sent on or put to the user, and whether windows show
//! that the user did their part, with the real Haiku. All, or those whose name
//! holds a word: `cargo test --release --test judge -- [word]`.

use serde_json::Value;
use std::sync::Mutex;
use steer::handback::{cleared, review};
use steer::judge::{judge, Ended};

/// Samples asked about at the same time.
const AT_ONCE: usize = 6;

fn texts(v: &Value) -> Vec<String> {
    serde_json::from_value(v.clone()).unwrap_or_default()
}

fn main() {
    let word = std::env::args().skip(1).find(|a| !a.starts_with('-')).unwrap_or_default();
    let read = |file: &str| -> Vec<Value> { serde_json::from_str(&std::fs::read_to_string(format!("test/judge/{file}.json")).unwrap()).unwrap() };
    let all: Vec<(&str, Value)> = ["samples", "handbacks", "windows"].into_iter().flat_map(|f| read(f).into_iter().map(move |s| (f, s))).filter(|(f, s)| format!("{f}: {}", s["name"].as_str().unwrap()).contains(&word)).collect();
    let (judge, review, cleared) = (judge(), review(), cleared());
    let (next, wrong) = (Mutex::new(all.iter()), Mutex::new(0));
    std::thread::scope(|scope| {
        for _ in 0..AT_ONCE {
            scope.spawn(|| loop {
                let Some((kind, s)) = next.lock().unwrap().next() else { return };
                let (request, words) = (s["request"].as_str().unwrap(), s["words"].as_str().unwrap_or_default());
                let (commands, added) = (texts(&s["commands"]), texts(&s["added"]));
                let ended = Ended { request, instructions: &added, commands: &commands, words };
                let t = std::time::Instant::now();
                let (ok, said) = match *kind {
                    "samples" => {
                        let left = judge(&ended);
                        (left.is_none() == s["finished"].as_bool().unwrap(), left.unwrap_or_default())
                    }
                    "handbacks" => {
                        let next = review(&ended, &texts(&s["said"]));
                        (next.is_none() == (s["who"] == "person"), next.unwrap_or("(asks the user)".into()))
                    }
                    _ => {
                        let done = cleared(request, words, &texts(&s["windows"]));
                        (done == s["done"].as_bool().unwrap(), done.to_string())
                    }
                };
                *wrong.lock().unwrap() += usize::from(!ok);
                println!("{} {:.1} s {kind}: {}: {said}", if ok { "ok  " } else { "FAIL" }, t.elapsed().as_secs_f32(), s["name"].as_str().unwrap());
            });
        }
    });
    let failed = *wrong.lock().unwrap();
    println!("{} of {} right", all.len() - failed, all.len());
    std::process::exit(i32::from(failed > 0));
}
