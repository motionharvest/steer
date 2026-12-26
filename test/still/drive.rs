//! The worker alone, driven by lines on its input, for test/still/run.py:
//!
//!   add <request>      a new task
//!   say <words>        words the user has finished saying
//!   talk <quiet ms>    the user is talking; the quiet time from now on
//!   go                 the user said "go ahead"
//!   voice              a voice is heard, with no words yet
//!
//! It prints each event as one JSON line with the time. STILL_AGENT names a
//! script to use in place of the agent.

use serde_json::json;
use std::io::BufRead;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use steer::worker::{agent_command, Options, Worker};

fn main() {
    let (worker, events) = Worker::new(Options {
        agent_command: Box::new(|thread, size| match std::env::var("STILL_AGENT") {
            Ok(script) => ["python3".to_string(), script].into_iter().chain(thread.map(str::to_string)).collect(),
            Err(_) => agent_command(thread, size),
        }),
        ..Options::default()
    });
    std::thread::spawn(move || {
        while let Ok(e) = events.recv() {
            let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
            println!("{}", json!({ "t": at, "event": e }));
        }
    });
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        match line.split_once(' ') {
            Some(("add", text)) => {
                worker.add([text]);
            }
            Some(("say", words)) => worker.heard(words, true),
            Some(("talk", ms)) => worker.talking(Duration::from_millis(ms.parse().unwrap())),
            _ if line == "go" => worker.go_ahead(),
            _ if line == "voice" => worker.voice_heard(),
            _ => eprintln!("not understood: {line}"),
        }
    }
    worker.stop().wait();
}
