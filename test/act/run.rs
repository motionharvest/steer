//! Measures how soon the worker acts: a real Codex agent, given the worker's
//! own brief, on a stand-in desktop (test/act/desktop) that answers at once and
//! touches nothing. It uses the Codex plan.
//!
//!   cargo run --example act_times [runs of each request, 2 by default] [only requests with these words, or a request of your own]
//!
//! `act_times --brief "<request>"` prints the brief the real desktop gives instead,
//! and how long the look at it took. It only reads the desktop.
//!
//! `act_times 1 "Close the calculator; Close paint"` asks for several at once.
//!
//! The agent runs inside Codex's own sandbox here, which the stand-in allows.
//! An app's own opening time is not in these numbers.

use std::path::Path;
use std::time::Instant;
use steer::brief;
use steer::worker::{agent_command, sandboxed, tool_dir, Event, Options, Status, Worker};

const REQUESTS: [&str; 5] = [
    "Open up a text editor",
    "Open up a text editor and write a small haiku",
    "Open the calculator and work out 12 times 7",
    "Open my music folder",
    "Close the music player",
];
const ACTS: [&str; 10] = [" open ", "ready ", "launch ", "focus ", "close ", "key ", "type ", "click ", "file-dialog ", "minimize "];

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    if v.is_empty() { f64::NAN } else { (v[(v.len() - 1) / 2] + v[v.len() / 2]) / 2.0 }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, request] = &args[..] {
        if flag == "--brief" {
            let t = Instant::now();
            let look = brief::look(&tool_dir(), &[], request, &std::env::temp_dir());
            eprintln!("the look took {} ms", t.elapsed().as_millis());
            println!("{}", brief::brief(&tool_dir(), request, &[], &look, &brief::Around::default()));
            return;
        }
    }
    let runs: usize = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(2);
    let only = std::env::args().nth(2).unwrap_or_default();
    let desk = std::env::temp_dir().join(format!("steer-act-{}", std::process::id()));
    let guide = desk.join("skills").join("use-linux");
    std::fs::create_dir_all(&guide).unwrap();
    std::fs::create_dir_all(desk.join("use_linux")).unwrap();
    std::fs::copy(tool_dir().join("skills/use-linux/SKILL.md"), guide.join("SKILL.md")).unwrap();
    for f in ["__init__.py", "__main__.py"] {
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("test/act/desktop/use_linux").join(f), desk.join("use_linux").join(f)).unwrap();
    }
    // The gate opens files with xdg-open; this one only notes what it was asked.
    let opener = desk.join("bin").join("xdg-open");
    std::fs::create_dir_all(opener.parent().unwrap()).unwrap();
    std::fs::write(&opener, format!("#!/bin/sh\nprintf '%s' \"$1\" > '{}'\n", desk.join("opened").display())).unwrap();
    std::fs::set_permissions(&opener, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", opener.parent().unwrap().display(), std::env::var("PATH").unwrap_or_default());
    let mut requests: Vec<&str> = REQUESTS.into_iter().filter(|r| r.contains(&only)).collect();
    if requests.is_empty() {
        requests.push(&only);
    }
    let (mut acts, mut ends) = (vec![], vec![]);
    for request in requests {
        for _ in 0..runs {
            let _ = std::fs::remove_file(desk.join("opened"));
            // `KEEP=<file>`: the first run keeps its task there and crashes after
            // two commands; the next brings it back and resumes it.
            let keep = std::env::var("KEEP").ok();
            let kept: Vec<steer::worker::Kept> = keep.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).map(|t| serde_json::from_str(&t).unwrap()).unwrap_or_default();
            let back = !kept.is_empty();
            let (worker, events) = Worker::new(Options {
                kept,
                tool_dir: desk.clone(),
                env: vec![("PATH".into(), path.clone())],
                agent_command: Box::new({
            let desk = desk.to_path_buf();
            move |thread, size| sandboxed(agent_command(thread, size), &desk)
        }),
                judge: Some({
                    let judge = steer::judge::judge();
                    std::sync::Arc::new(move |e| {
                        let left = judge(e);
                        println!("  judged after {} commands: {}", e.commands.len(), left.as_deref().unwrap_or("finished"));
                        left
                    })
                }),
                ..Options::default()
            });
            let t = Instant::now();
            if back {
                println!("  came back {:?}", worker.tasks()[0].status);
                worker.thaw(1);
            } else {
                worker.add(request.split("; "));
            }
            // `FREEZE=1`: the task is frozen after its second command, left for
            // six seconds and resumed, to see its agent stop and carry on.
            let mut freeze = std::env::var("FREEZE").is_ok();
            let mut commands = 0;
            let (mut act, mut steps) = (None, vec![]);
            let (end, said) = loop {
                match events.recv().unwrap() {
                    Event::Step { command, .. } => {
                        commands += 1;
                        if let Some(f) = keep.as_ref().filter(|_| !back && commands == 2) {
                            std::fs::write(f, serde_json::to_string(&worker.keep()).unwrap()).unwrap();
                            println!("  crashing now");
                            std::process::abort();
                        }
                        if freeze && commands == 2 {
                            freeze = false;
                            worker.freeze(1).wait();
                            let (at, status) = (t.elapsed().as_secs_f64(), worker.tasks()[0].status);
                            std::thread::sleep(std::time::Duration::from_secs(6));
                            let ran = events.try_iter().filter(|e| matches!(e, Event::Step { .. })).count();
                            println!("  {at:.1} {status:?}; {ran} more commands in 6 s; resumed");
                            worker.thaw(1);
                        }
                        let short = command.split_once("use_linux").map_or(command.as_str(), |c| c.1).replace('\n', " | ");
                        if act.is_none() && ACTS.iter().any(|a| short.contains(a)) && !short.contains("SKILL.md") {
                            act = Some(t.elapsed().as_secs_f64());
                        }
                        steps.push(format!("{:.1} {}", t.elapsed().as_secs_f64(), short.chars().take(260).collect::<String>()));
                    }
                    Event::Message { id, text, .. } if worker.tasks().iter().any(|t| matches!(t.status, Status::Waiting | Status::Working)) => println!("  {:.1} task {id}: {text}", t.elapsed().as_secs_f64()),
                    Event::Message { text, answer, .. } => break (t.elapsed().as_secs_f64(), format!("{}{text}", if answer { "(answer, said aloud) " } else { "(done, not said) " })),
                    _ => {}
                }
            };
            println!("size {:?}", worker.tasks()[0].size);
            println!("{request}: first action {:.1} s, told after {end:.1} s: {said}", act.unwrap_or(f64::NAN));
            steps.iter().for_each(|s| println!("    {s}"));
            acts.extend(act);
            ends.push(end);
            worker.stop().wait();
        }
    }
    let n = ends.len();
    println!("median first action {:.1} s, median told {:.1} s, over {n} runs", median(acts), median(ends));
    let _ = std::fs::remove_dir_all(&desk);
}
