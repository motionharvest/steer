//! Speaks every sample in test/flag/samples.json into the live flagger, a word
//! at a time as partials and each utterance as final, at a speaking pace, and
//! checks the flags Jev raises against the commands marked in [ ].
//!
//! A command counts as flagged when one flag covers all but at most one of its
//! words and adds at most two words of talk. A flag that covers no command is
//! plain talk flagged. The delay of a command is from the moment its last word
//! arrived to the first flag that reached that word (or, when the final flag
//! stops one word short, from that word). Exits 1 when any command
//! is missed, any talk is flagged, or any delay is over 500 ms. Usage:
//!   cargo run --example flag_samples -- [--json out.json] [--only name]

use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use steer::flag::{Flag, Flagger, Out};

const LIMIT_MS: u128 = 500;

struct Word {
    text: String,
    utterance: usize,
}

fn parse(say: &[Value]) -> (Vec<Word>, Vec<(usize, usize)>) {
    let mut words = vec![];
    let mut want = vec![];
    let mut open = None;
    for (u, s) in say.iter().enumerate() {
        for w in s.as_str().unwrap().split_whitespace() {
            let i = words.len();
            let starts = w.starts_with('[');
            let ends = w.ends_with(']');
            if starts {
                open = Some(i);
            }
            if ends {
                want.push((open.take().unwrap(), i));
            }
            words.push(Word { text: w.trim_matches(['[', ']']).to_string(), utterance: u });
        }
    }
    (words, want)
}

fn covers(f: &Flag, (s, e): (usize, usize)) -> bool {
    let missed = s.max(f.start).saturating_sub(s) + e.saturating_sub(f.end.min(e));
    let extra = s.saturating_sub(f.start) + f.end.saturating_sub(e);
    f.start <= e && s <= f.end && missed <= 1 && extra <= 2
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/test/flag/samples.json");
    let data: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let pace = Duration::from_millis(data["ms_per_word"].as_u64().unwrap());
    let pause = Duration::from_millis(data["pause_ms"].as_u64().unwrap());
    let key = steer::keys::jev_key();
    let (mut commands, mut caught, mut talk_flags, mut slow) = (0, 0, 0, 0);
    let mut delays = vec![];
    let mut rows = vec![];
    for sample in data["samples"].as_array().unwrap() {
        let name = sample["name"].as_str().unwrap();
        if arg("--only").is_some_and(|o| o != name) {
            continue;
        }
        let (words, want) = parse(sample["say"].as_array().unwrap());
        let t0 = Instant::now();
        let events: Arc<Mutex<Vec<(u128, Flag)>>> = Arc::default();
        let reads: Arc<Mutex<Vec<Value>>> = Arc::default();
        let (ev, rd) = (events.clone(), reads.clone());
        let flagger = Flagger::new(key.clone(), move |o| match o {
            Out::Flag(f) => ev.lock().unwrap().push((t0.elapsed().as_millis(), f)),
            Out::Read { seen, answers, ms } => rd.lock().unwrap().push(json!({ "at": t0.elapsed().as_millis() as u64, "seen": seen, "ms": ms as u64, "request": answers.request, "start": answers.start, "end": answers.end, "continues": answers.continues })),
            Out::Error(e) => eprintln!("error: {e}"),
        })
        .unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(2)
        });
        let mut arrived = vec![0u128; words.len()];
        let mut i = 0;
        while i < words.len() {
            let u = words[i].utterance;
            let from = i;
            while i < words.len() && words[i].utterance == u {
                std::thread::sleep(pace);
                arrived[i] = t0.elapsed().as_millis();
                flagger.partial(&words[from..=i].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "));
                i += 1;
            }
            std::thread::sleep(Duration::from_millis(150));
            flagger.utterance(&words[from..i].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "));
            std::thread::sleep(pause);
        }
        while flagger.busy() {
            std::thread::sleep(Duration::from_millis(50));
        }
        let flags = flagger.flags();
        let events = events.lock().unwrap().clone();
        let mut lines = vec![];
        let mut ok = true;
        for &(s, e) in &want {
            commands += 1;
            let text = words[s..=e].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            let hit = flags.iter().any(|f| covers(f, (s, e)));
            // The word the flag must reach: the command's last word, or the
            // last word of the final flag when it stops one word short.
            let reach = flags.iter().find(|f| covers(f, (s, e))).map_or(e, |f| f.end.min(e));
            let first = events.iter().find(|(_, f)| f.start <= e && s <= f.end && f.end >= reach).map(|(at, _)| at.saturating_sub(arrived[reach]));
            if hit {
                caught += 1;
            }
            if let Some(d) = first {
                delays.push(d);
                if d > LIMIT_MS {
                    slow += 1;
                }
            }
            ok &= hit && first.is_some_and(|d| d <= LIMIT_MS);
            lines.push(format!("    {} [{text}]  {}", if hit { "flagged" } else { "MISSED " }, first.map(|d| format!("{d} ms after its last word")).unwrap_or("no flag".into())));
        }
        for f in &flags {
            if !want.iter().any(|&(s, e)| f.start <= e && s <= f.end) {
                talk_flags += 1;
                ok = false;
                lines.push(format!("    TALK FLAGGED  \"{}\"", f.text));
            } else if !want.iter().any(|&w| covers(f, w)) {
                lines.push(format!("    loose flag  \"{}\"", f.text));
            }
        }
        println!("{} {name}", if ok { "pass" } else { "FAIL" });
        for l in lines {
            println!("{l}");
        }
        rows.push(json!({
            "name": name, "ok": ok,
            "want": want.iter().map(|&(s, e)| json!({ "start": s, "end": e, "last_word_ms": arrived[e] as u64 })).collect::<Vec<_>>(),
            "flags": flags, "events": events.iter().map(|(at, f)| json!({ "at": *at as u64, "flag": f })).collect::<Vec<_>>(),
            "reads": reads.lock().unwrap().clone(),
        }));
    }
    delays.sort();
    let read_ms: Vec<u64> = rows.iter().flat_map(|r| r["reads"].as_array().unwrap().iter().filter_map(|x| x["ms"].as_u64()).collect::<Vec<_>>()).collect();
    let mut rm = read_ms.clone();
    rm.sort();
    println!("\n{caught}/{commands} commands flagged, {talk_flags} flags on plain talk");
    println!("delay after the last word: slowest {} ms, median {} ms, {slow} over {LIMIT_MS} ms", delays.last().unwrap_or(&0), delays.get(delays.len() / 2).unwrap_or(&0));
    println!("Jev readings: {}, median {} ms, slowest {} ms", rm.len(), rm.get(rm.len() / 2).unwrap_or(&0), rm.last().unwrap_or(&0));
    if let Some(out) = arg("--json") {
        std::fs::write(out, serde_json::to_string_pretty(&json!({ "commands": commands, "caught": caught, "talk_flags": talk_flags, "slow": slow, "delays": delays.iter().map(|d| *d as u64).collect::<Vec<_>>(), "rows": rows })).unwrap()).unwrap();
    }
    std::process::exit(if caught == commands && talk_flags == 0 && slow == 0 && delays.len() == commands { 0 } else { 1 });
}
