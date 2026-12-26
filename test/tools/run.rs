//! Shows that real agents use the user's tool servers: two stand-ins are added
//! as the Tools settings add them, and real agents get requests for them. It
//! uses the Claude plan. Nothing reaches the desktop: the gate is a stand-in,
//! and the agents run in their own sandbox.
//!
//!   cargo run --example tools_real
//!
//! The key goes into a set of its own in the keyring, and is taken out again.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use steer::size::Size;
use steer::tools;
use steer::worker::{agent_command, sandboxed, Event, Options, Worker};

const KEY: &str = "made-up-lantern-key";

fn web(test: &Path, port: &str, out: &Path) -> (Child, String) {
    let mut web = Command::new("python3").arg(test.join("web.py")).args([port, KEY]).arg(out).stdout(Stdio::piped()).spawn().unwrap();
    let mut port = String::new();
    BufReader::new(web.stdout.take().unwrap()).read_line(&mut port).unwrap();
    (web, port.trim().to_string())
}

/// Whether the key shows in any command line, or in what an agent's program was given.
fn shows() -> Option<String> {
    for p in std::fs::read_dir("/proc").unwrap().flatten() {
        let read = |f: &str| std::fs::read(p.path().join(f)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let line = read("cmdline");
        if line.contains(KEY) && !line.contains("web.py") || line.starts_with("claude") && read("environ").contains(KEY) {
            return Some(line.chars().take(200).collect());
        }
    }
    None
}

/// Waits for what these tasks said at their end.
fn ends(events: &std::sync::mpsc::Receiver<Event>, ids: &[u32], from: Instant) -> Vec<String> {
    let mut said = vec![String::new(); ids.len()];
    while said.iter().any(String::is_empty) {
        if let Event::Message { id, text, .. } = events.recv_timeout(Duration::from_secs(100)).expect("an answer") {
            if let Some(i) = ids.iter().position(|x| *x == id) {
                println!("  after {:.1} s: {text}", from.elapsed().as_secs_f64());
                said[i] = text;
            }
        }
    }
    said
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--tool", id] => return eprintln!("{}", tools::become_server(id)),
        ["--tool-key", id] => return println!("{}", tools::headers(id)),
        _ => {}
    }
    let root = std::env::var_os("STEER_ROOT").map(PathBuf::from).unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    let (test, desk) = (root.join("test/tools"), std::env::temp_dir().join(format!("steer-tools-{}", std::process::id())));
    std::fs::create_dir_all(&desk).unwrap();
    std::env::set_var("STEER_STATE_DIR", desk.join("state"));
    std::env::set_var("STEER_KEYRING", "steer-trial");
    let (lamps, builds) = (desk.join("lamps"), desk.join("builds"));
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();

    let (mut server, port) = web(&test, "0", &builds);
    let backwards: String = KEY.chars().rev().collect();
    tools::add("Lamps", &format!("WANT={backwards} OUT={} python3 {}", lamps.display(), test.join("standin.py").display()), KEY).unwrap();
    tools::add("Builds", &format!("http://127.0.0.1:{port}/mcp"), KEY).unwrap();
    println!("added: {:?}", tools::on().iter().map(|s| (s.name.clone(), s.tools.clone())).collect::<Vec<_>>());
    println!("key in the settings file: {}", read(&desk.join("state/settings.json")).contains(KEY));

    let (worker, events) = Worker::new(Options {
        tool_dir: root.join("test/fake-tool"),
        gate_folder: desk.clone(),
        env: vec![("DISPLAY".into(), ":none".into())],
        agent_command: Box::new({
            let desk = desk.clone();
            move |thread, size| {
                let command = sandboxed(agent_command(thread, size), &desk);
                command.into_iter().map(|a| if a == "Bash,Read" { "Bash,Read,mcp__lamps,mcp__builds".into() } else { a }).collect()
            }
        }),
        wait_for_ready: true,
        ..Options::default()
    });
    let over = Arc::new(AtomicBool::new(false));
    let watch = std::thread::spawn({
        let over = over.clone();
        move || loop {
            if let Some(line) = shows() {
                return Some(line);
            }
            if over.load(Ordering::SeqCst) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });

    println!("1. Both are used, one by an agent that got ready before it was let go");
    let (ids, _) = worker.add_with_ids(["Turn on the lamp in the kitchen", "How did the last software build go?"]);
    worker.size(ids[0], Size::Quick).wait();
    worker.ahead(ids[..1].to_vec()).wait();
    std::thread::sleep(Duration::from_secs(12));
    let held = read(&lamps).is_empty();
    let t = Instant::now();
    worker.ready(ids.clone()).wait();
    let said = ends(&events, &ids, t);
    let one = held && read(&lamps).contains("lamp_on {\"room\": \"kitchen\"}") && said[1].contains("pass");
    println!("  held until then: {held}; both used: {one}");

    println!("2. Off counts from the next task, on too, also for an agent that was already prepared");
    tools::switch("lamps", false).unwrap();
    let (ids, _) = worker.add_with_ids(["Turn off the lamp in the hall"]);
    worker.size(ids[0], Size::Quick).wait();
    worker.ahead(ids.clone()).wait();
    std::thread::sleep(Duration::from_secs(6));
    tools::switch("lamps", true).unwrap();
    let t = Instant::now();
    worker.ready(ids.clone()).wait();
    ends(&events, &ids, t);
    let two = read(&lamps).contains("lamp_off {\"room\": \"hall\"}");
    println!("  used once it was on: {two}");

    println!("3. One hangs, then is gone");
    unsafe { libc::kill(server.id() as i32, libc::SIGSTOP) };
    let (ids, _) = worker.add_with_ids(["Turn on the lamp in the attic"]);
    let t = Instant::now();
    worker.ready(ids.clone()).wait();
    ends(&events, &ids, t);
    let hung = read(&lamps).contains("attic");
    let _ = server.kill();
    let _ = server.wait();
    let (ids, _) = worker.add_with_ids(["How did the last software build go?"]);
    let t = Instant::now();
    worker.ready(ids.clone()).wait();
    let said = ends(&events, &ids, t);
    let three = hung && said[0].contains("Builds");
    println!("  the task went on: {hung}; the agent said so: {}", said[0].contains("Builds"));

    worker.stop().wait();
    over.store(true, Ordering::SeqCst);
    let seen = watch.join().unwrap();
    println!("key seen in a command line or an agent's environment: {seen:?}");
    let gone = ["lamps", "builds"].iter().all(|id| tools::remove(id).is_ok() && tools::headers(id) == "{}");
    println!("taken out, their keys too: {gone}");
    let _ = std::fs::remove_dir_all(&desk);
    std::process::exit(!(one && two && three && gone && seen.is_none()) as i32);
}
