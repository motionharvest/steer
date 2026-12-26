//! Whether requests get the size they need, and how soon, with the real Haiku:
//! `cargo run --example size_samples [runs, 2 by default]`.

use serde_json::Value;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use steer::size::{guess, haiku, Asked, Size};

fn main() {
    let runs: usize = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(2);
    let list: Vec<Value> = serde_json::from_str(include_str!("samples.json")).unwrap();
    let all: Vec<&Value> = list.iter().cycle().take(list.len() * runs).collect();
    let mut ask = haiku();
    let (mut right, mut times) = (0, vec![]);
    // Four at a time, as many as a topic's tasks ask at once.
    for some in all.chunks(4) {
        let (tx, rx) = channel();
        let start = Instant::now();
        for (n, s) in some.iter().enumerate() {
            let texts = |k: &str| s[k].as_array().map(|l| l.iter().map(|t| t.as_str().unwrap().to_string()).collect()).unwrap_or_default();
            let asked = Asked {
                request: s["request"].as_str().unwrap().into(),
                added: texts("added"),
                topic: s["topic"].as_str().unwrap_or_default().into(),
                noted: texts("noted"),
                related: s["related"].as_u64().unwrap_or(0) as usize,
            };
            let tx = tx.clone();
            ask(&asked, Box::new(move |size| {
                let _ = tx.send((n, size));
            }));
        }
        let mut got: Vec<Option<(Size, f32)>> = vec![None; some.len()];
        while let Some((n, size)) = got.iter().any(Option::is_none).then(|| rx.recv_timeout(Duration::from_secs(9)).ok()).flatten() {
            got[n] = Some((size, start.elapsed().as_secs_f32()));
        }
        for (s, got) in some.iter().zip(got) {
            let want = |k: &str, size: Size| serde_json::from_value::<Size>(s[k].clone()).is_ok_and(|w| w == size);
            let ok = got.is_some_and(|(size, _)| want("size", size) || want("or", size));
            right += usize::from(ok);
            times.extend(got.map(|g| g.1));
            println!("{} {:?} wants {}, by its words {:?}: {}", if ok { "ok  " } else { "FAIL" }, got, s["size"], guess(s["request"].as_str().unwrap()), s["request"].as_str().unwrap());
        }
    }
    times.sort_by(f32::total_cmp);
    println!("{right} of {} right, median {:.1} s, longest {:.1} s", all.len(), times[times.len() / 2], times[times.len() - 1]);
}
