//! Reads invented calls as Steer does when one is over, and checks who agreed
//! to do what, when, and at which line.
//!
//!   cargo run --example agreed_samples [-- <times> [<lines of small talk before and after>]]
//!   cargo run --example agreed_samples -- topic <folder>
//!
//! The second writes the first call's transcript in the folder, adds it to a
//! trace as Steer does, names a voice, starts the topic, and prints each event,
//! which `steer --script -` shows, and each task as it is asked for.
use serde_json::Value;
use steer::transcript::{Transcript, Who};

fn main() {
    if std::env::args().nth(1).as_deref() == Some("topic") {
        return topic();
    }
    let times: usize = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(1);
    let talk: u32 = std::env::args().nth(2).and_then(|n| n.parse().ok()).unwrap_or(0);
    const TALK: &[&str] = &["It rained here all morning.", "Same here, the cat would not go out.", "We went to that new cafe on Sunday.", "Oh, how was it?", "Fine, a bit loud. The soup was good.", "My train was late again yesterday.", "They have been working on that line for months.", "Did you see the match?", "Only the end of it.", "That last goal was lucky."];
    let calls: Vec<Value> = serde_json::from_str(include_str!("calls.json")).unwrap();
    let who = |v: &Value| v.as_str().unwrap().parse().map_or(Who::Me, Who::Voice);
    let dir = std::env::temp_dir().join(format!("steer-agreed-samples-{}", std::process::id()));
    let results: Vec<(bool, String)> = std::thread::scope(|s| {
        let jobs: Vec<_> = calls
            .iter()
            .flat_map(|c| (0..times).map(move |n| (c, n)))
            .map(|(c, n)| {
                let t = Transcript::begin(&dir, 1_700_000_000_000 + 1000 * n as u64).unwrap();
                let chat = |k: u32| (if k % 3 == 0 { Who::Me } else { Who::Voice(k % 3) }, TALK[k as usize % TALK.len()]);
                let said = c["lines"].as_array().unwrap().iter().map(|l| (who(&l[0]), l[1].as_str().unwrap()));
                for (n, (who, text)) in (0..talk).map(chat).chain(said).chain((0..talk).map(chat)).enumerate() {
                    t.line(1_700_000_000_000 + 4000 * n as u64, 3000, who, text).unwrap();
                }
                s.spawn(move || {
                    let start = std::time::Instant::now();
                    let Some(r) = steer::agreed::read(&t) else { return (false, format!("FAIL {}: no answer", c["name"])) };
                    let want = c["agreed"].as_array().unwrap();
                    let found = want.iter().all(|w| {
                        r.agreed.iter().any(|a| {
                            a.who == who(&w[0])
                                && a.what.to_lowercase().contains(w[1].as_str().unwrap())
                                && a.when.clone().unwrap_or_default().to_lowercase().contains(w[2].as_str().unwrap())
                                && w[3].as_array().unwrap().iter().any(|l| l.as_u64() == a.line.checked_sub(talk).map(u64::from))
                        })
                    });
                    let ok = found && r.agreed.len() == want.len();
                    let mut out = format!("{} {}, {:.1} s: Call about {}\n", if ok { "ok  " } else { "FAIL" }, c["name"], start.elapsed().as_secs_f32(), r.about);
                    for a in &r.agreed {
                        out.push_str(&format!("       {:?} | {} | {} | line {}\n", a.who, a.what, a.when.as_deref().unwrap_or("-"), a.line));
                    }
                    (ok, out)
                })
            })
            .collect();
        jobs.into_iter().map(|j| j.join().unwrap()).collect()
    });
    let _ = std::fs::remove_dir_all(&dir);
    results.iter().for_each(|(_, out)| print!("{out}"));
    let good = results.iter().filter(|r| r.0).count();
    println!("{good} of {} calls read right", results.len());
    std::process::exit(i32::from(good != results.len()));
}

fn topic() {
    use std::sync::{Arc, Mutex};
    use steer::trace::{Trace, Work};
    let folder = std::env::args().nth(2).expect("a folder");
    let calls: Vec<Value> = serde_json::from_str(include_str!("calls.json")).unwrap();
    let t = Transcript::begin(folder.as_ref(), 1_700_000_000_000).unwrap();
    for (n, l) in calls[0]["lines"].as_array().unwrap().iter().enumerate() {
        let who = l[0].as_str().unwrap().parse().map_or(Who::Me, Who::Voice);
        t.line(1_700_000_000_000 + 40_000 * n as u64, 3000, who, l[1].as_str().unwrap()).unwrap();
    }
    let made: Arc<Mutex<Vec<String>>> = Arc::default();
    let add = {
        let made = made.clone();
        move |titles: Vec<String>| {
            let mut m = made.lock().unwrap();
            let ids = (0..titles.len()).map(|n| (m.len() + n + 1) as u32).collect();
            m.extend(titles);
            ids
        }
    };
    let trace = Trace::new(Arc::new(|e| println!("{e}")), Work { stop: Box::new(|_| {}), add: Box::new(add), freeze: Box::new(|_, _| {}), whole: Box::new(|_, _| {}), fold: Box::new(|_, _, _| {}) });
    trace.open(true);
    trace.call(&t, steer::agreed::read(&t).as_ref());
    t.name(1, "Mara").unwrap();
    trace.names(&t);
    std::thread::sleep(std::time::Duration::from_secs(3));
    eprintln!("tasks before it is asked for: {:?}", made.lock().unwrap());
    let topics = trace.topics();
    eprintln!("topics a request can start: {}", Value::from(topics.clone()));
    trace.start(topics[0]["topic"].as_u64().unwrap() as u32, "Start on the call list");
    std::thread::sleep(std::time::Duration::from_secs(8));
    eprintln!("tasks after \"Start on the call list\": {:?}", made.lock().unwrap());
}
