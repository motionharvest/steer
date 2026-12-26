//! Whether Haiku tells what a person wants from thinking aloud, with the real
//! Haiku: `cargo run --example want_samples [runs, 2 by default]`. Each `want`
//! in the samples is the words a title may hold, any one of them.

use serde_json::Value;
use std::time::Instant;
use steer::wants::{asked, chat_question, haiku, question, replied, talker};

fn main() {
    let runs: usize = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(2);
    let list: Vec<Value> = serde_json::from_str(include_str!("samples.json")).unwrap();
    let all: Vec<&Value> = list.iter().cycle().take(list.len() * runs).collect();
    let run = |some: Vec<&Value>| {
        let (mut ask, mut talk, mut right) = (haiku(), talker(), 0);
        for s in some {
            let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
            let handled: Vec<String> = s["handled"].as_array().unwrap().iter().map(text).collect();
            let tasks: Vec<(String, String)> = s["tasks"].as_array().unwrap().iter().map(|t| (text(&t["title"]), text(&t["state"]))).collect();
            let start = Instant::now();
            let got = asked(&mut ask, &question(&text(&s["words"]), &handled, &text(&s["before"]), &tasks));
            let want = s["want"].as_array().unwrap();
            // `reply` says whether Steer is to say something back, where the sample has it.
            let said = replied(&mut talk, &chat_question(&text(&s["words"]), &handled, &text(&s["before"]), &tasks, &text(&s["outline"])));
            let spoken = s["reply"].as_bool().is_none_or(|r| said.as_ref().is_some_and(|said| r != said.is_empty()));
            let ok = spoken && got.as_ref().is_some_and(|got| got.len() == want.len() && got.iter().zip(want).all(|(g, w)| text(w).split('|').any(|w| g.to_lowercase().contains(w))));
            right += usize::from(ok);
            println!("{} {:.1}s  {} -> {got:?}", if ok { "ok  " } else { "FAIL" }, start.elapsed().as_secs_f32(), s["words"]);
            if let Some(said) = said.filter(|s| !s.is_empty()) {
                println!("          says: {said}");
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
