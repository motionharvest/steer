//! Checks that Steer opens the mailbox the user means, with the live Haiku
//! reader and real Codex agents: spoken words become a task, and its agent,
//! on the stand-in desktop (test/act/desktop), opens a mailbox or asks. The
//! mailboxes are made up, and nothing real is opened. The cases run side by
//! side; it uses the Haiku and Codex plans.
//!
//!   cargo run --example account_samples
//!
//! `account_samples --settle "<spoken words>" ...` reads the user's own
//! accounts.json instead and only prints which mailbox the words mean now, by
//! name. It starts no agent and opens nothing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use steer::accounts::{Accounts, Book, Moment};
use steer::brief::Remembered;
use steer::flag::Flag;
use steer::intent::{Change, List};
use steer::read::{Ask, Reader, Stretch};
use steer::worker::{agent_command, sandboxed, tool_dir, Event, Options, Worker};

const BOOK: &str = r#"{
  "accounts": [
    { "name": "Work", "names": ["work", "outlook"], "open": "WebApp-Example.desktop" },
    { "name": "Home", "names": ["gmail", "personal"], "open": "https://mail.example/?user=home" },
    { "name": "Garden", "names": ["garden", "garden club"], "open": "https://mail.example/?user=garden" },
    { "name": "Choir", "names": ["choir"], "open": "https://mail.example/?user=choir" }
  ],
  "hours": [{ "days": "weekdays", "from": "09:00", "to": "17:00", "account": "Work" }]
}"#;

const TUESDAY_AT_10: Moment = Moment { weekday: 2, minute: 10 * 60 };
const TUESDAY_AT_20: Moment = Moment { weekday: 2, minute: 20 * 60 };
const THURSDAY_AT_22: Moment = Moment { weekday: 4, minute: 22 * 60 };

/// One thing said: when, what must open, and the answer to give when it asks.
struct Said {
    words: &'static str,
    when: Moment,
    opens: &'static str,
    answer: Option<&'static str>,
}

fn title(reader: &Reader, words: &str) -> Result<String, String> {
    let n = words.split_whitespace().count();
    let flag = Flag { id: 1, start: 0, end: n - 1, text: words.into(), grew: false, seen: n };
    let reading = reader.read(&Stretch { flag, before: String::new(), after: String::new(), last: true, sure: false }, &List { tasks: vec![], current: None, working: vec![] })?;
    let titles: Vec<String> = reading.changes.iter().flat_map(|c| if let Change::Add { titles, .. } = c { titles.clone() } else { vec![] }).collect();
    match &titles[..] {
        [one] => Ok(one.clone()),
        _ => Err(format!("{words:?} became {titles:?}, not one task")),
    }
}

/// A desktop of its own for one case, so what each opens is told apart.
fn desk(name: &str) -> PathBuf {
    let desk = std::env::temp_dir().join(format!("steer-accounts-{}-{name}", std::process::id()));
    let guide = desk.join("skills/use-linux");
    for d in [&guide, &desk.join("use_linux"), &desk.join("bin"), &desk.join("gate")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::copy(tool_dir().join("skills/use-linux/SKILL.md"), guide.join("SKILL.md")).unwrap();
    for f in ["__init__.py", "__main__.py"] {
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("test/act/desktop/use_linux").join(f), desk.join("use_linux").join(f)).unwrap();
    }
    let opener = desk.join("bin/xdg-open");
    std::fs::write(&opener, format!("#!/bin/sh\nprintf '%s' \"$1\" > '{}'\n", desk.join("opened").display())).unwrap();
    std::fs::set_permissions(&opener, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::write(desk.join("accounts.json"), BOOK).unwrap();
    desk
}

/// Says one thing to a fresh Steer worker. Returns the commands its agent ran
/// and what it asked, or what went wrong.
fn say(desk: &Path, title: &str, said: &Said) -> Result<(Vec<String>, Option<String>), String> {
    let _ = std::fs::remove_file(desk.join("opened"));
    // Read from the file each time, as after a restart.
    let accounts = Arc::new(Accounts::new(&desk.join("accounts.json")));
    let (told, when) = (accounts.clone(), said.when);
    let path = format!("{}:{}", desk.join("bin").display(), std::env::var("PATH").unwrap_or_default());
    let (worker, events) = Worker::new(Options {
        tool_dir: desk.to_path_buf(),
        gate_dir: desk.join("gate"),
        env: vec![("PATH".into(), path)],
        agent_command: Box::new({
            let desk = desk.to_path_buf();
            move |thread, size| sandboxed(agent_command(thread, size), &desk)
        }),
        recall: Some(Arc::new(move |task, request: &str| Remembered { mailbox: accounts.for_request(task, request, when), ..Default::default() })),
        ..Options::default()
    });
    // The agent hears the words themselves too, as in a session.
    worker.heard(said.words, true);
    worker.add([title]);
    let (mut steps, mut asked) = (vec![], None);
    let until = Instant::now() + Duration::from_secs(100);
    let end = loop {
        let Ok(e) = events.recv_timeout(until.saturating_duration_since(Instant::now())) else { break Err("it took over 100 seconds".to_string()) };
        match e {
            Event::Step { command, .. } => steps.push(command),
            Event::Account { id, called, account, .. } => {
                if !told.learn(id, &called, &account) {
                    break Err(format!("{called} = {account} was not kept"));
                }
            }
            Event::Message { text, .. } if text.ends_with('?') => match (said.answer, asked.is_some()) {
                (Some(answer), false) => {
                    if steps.iter().any(|s| opens(s)) {
                        break Err(format!("it opened something before it asked: {steps:?}"));
                    }
                    asked = Some(text);
                    worker.heard(answer, true);
                }
                _ => break Err(format!("it asked {text:?}")),
            },
            Event::Message { kind, text, .. } if !steps.iter().any(|s| opens(s)) => break Err(format!("it ended {kind:?} with nothing opened: {text}")),
            Event::Message { .. } => break Ok(()),
            _ => {}
        }
    };
    worker.stop().wait();
    end.map(|_| (steps, asked))
}


fn opens(step: &str) -> bool {
    step.contains("mail.example") || step.contains("WebApp-Example")
}

/// Every mailbox the commands name must be the one meant.
fn right(steps: &[String], want: &str) -> Result<(), String> {
    let all = ["WebApp-Example", "user=home", "user=garden", "user=choir"];
    let named: Vec<&str> = all.into_iter().filter(|m| steps.iter().any(|s| s.contains(m))).collect();
    if named == [want] { Ok(()) } else { Err(format!("it opened {named:?}, not only {want}: {steps:?}")) }
}

fn settle(said: &[String]) {
    let state = std::env::var_os("STEER_STATE_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap()).join(".local/state/steer"));
    let book: Book = serde_json::from_str(&std::fs::read_to_string(state.join("accounts.json")).unwrap()).unwrap();
    let reader = Reader::new();
    for words in said {
        let title = title(&reader, words).unwrap_or_else(|e| e);
        let by_name = book.named(&title).map(|a| a.name.as_str());
        println!("{words:?} became {title:?}: by name {by_name:?}; on Tuesday at 10 with no name {:?}", book.at(TUESDAY_AT_10).map(|a| a.name.as_str()).map_err(|g| g.label));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--settle") {
        return settle(&args[1..]);
    }
    let one = |words, when, opens| vec![Said { words, when, opens, answer: None }];
    // In the last two the first is asked about, and the second must not be.
    let cases: HashMap<&str, Vec<Said>> = HashMap::from([
        ("hour", one("check my email", TUESDAY_AT_10, "WebApp-Example")),
        ("gmail", one("check my Gmail", TUESDAY_AT_10, "user=home")),
        ("garden", one("open my Garden mail", TUESDAY_AT_10, "user=garden")),
        ("choir", one("can you check my Choir email", TUESDAY_AT_10, "user=choir")),
        // The service is named too, and it is not the mailbox that goes by its name.
        ("chat", one("message Ann on the Garden group chat, direct message her inside of the Gmail account, tell her I am on my way", TUESDAY_AT_10, "user=garden")),
        (
            "evening",
            vec![
                Said { words: "check my email", when: TUESDAY_AT_20, opens: "user=home", answer: Some("my Gmail") },
                Said { words: "check my email", when: THURSDAY_AT_22, opens: "user=home", answer: None },
            ],
        ),
        (
            "school",
            vec![
                Said { words: "check my school email", when: TUESDAY_AT_10, opens: "user=choir", answer: Some("that's the choir one") },
                Said { words: "open my school email", when: TUESDAY_AT_10, opens: "user=choir", answer: None },
            ],
        ),
    ]);
    let reader = Reader::new();
    let t = Instant::now();
    let failed: usize = std::thread::scope(|s| {
        let runs: Vec<_> = cases
            .iter()
            .map(|(name, said)| {
                let reader = &reader;
                s.spawn(move || {
                    let desk = desk(name);
                    let mut failed = 0;
                    for said in said {
                        let title = title(reader, said.words);
                        let run = title.clone().and_then(|t| say(&desk, &t, said));
                        let run = run.and_then(|(steps, asked)| right(&steps, said.opens).map(|_| asked)).and_then(|asked| match (&asked, said.answer) {
                            (None, Some(_)) => Err("it did not ask".into()),
                            _ => Ok(asked),
                        });
                        let title = title.unwrap_or_default();
                        match run {
                            Ok(asked) => {
                                let asked = asked.map(|q| format!(", after it asked {q:?} and heard {:?}", said.answer.unwrap())).unwrap_or_default();
                                println!("ok    {:?} (day {}, {}:00), as {title:?}: opened only {}{asked}", said.words, said.when.weekday, said.when.minute / 60, said.opens);
                            }
                            Err(e) => {
                                failed += 1;
                                println!("WRONG {:?} (day {}, {}:00), as {title:?}: {e}", said.words, said.when.weekday, said.when.minute / 60);
                                break;
                            }
                        }
                    }
                    let _ = std::fs::remove_dir_all(&desk);
                    failed
                })
            })
            .collect();
        runs.into_iter().map(|r| r.join().unwrap_or(1)).sum()
    });
    println!("{failed} wrong, in {:.0} s", t.elapsed().as_secs_f64());
    std::process::exit(i32::from(failed > 0));
}
