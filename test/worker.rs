//! The worker's cases, against a fake Codex agent and a fake use-linux tool.
//! The agent is test/fixtures/fake_agent.py; it runs its commands through the
//! real gate, which passes them to test/fake-tool, which logs each with the
//! time it ran.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use steer::intent::Place;
use steer::size::Size;
use steer::worker::{agent_command, codex_command, gate_folder, result_of, Event, Options, Status, Worker};

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("test")
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0
}

fn temp_dir(prefix: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("{prefix}{}-{n}-{}", std::process::id(), now_ms() as u64));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Setup {
    worker: Worker,
    events: Arc<Mutex<Vec<Event>>>,
    dir: PathBuf,
}

impl Setup {
    /// One task at a time, as the cases written before several ran at once.
    fn new(extra: &[(&str, &str)]) -> Setup {
        Setup::with(1, extra)
    }

    /// Each task said to be finished is checked by `judge`.
    fn judged(extra: &[(&str, &str)], judge: steer::judge::Judge) -> Setup {
        Setup::made(1, false, extra, Some(judge))
    }

    /// Up to `parallel` tasks working at once.
    fn with(parallel: usize, extra: &[(&str, &str)]) -> Setup {
        Setup::made(parallel, false, extra, None)
    }

    /// Agents rest once a command of theirs has waited `patience` for the user.
    fn patient(parallel: usize, extra: &[(&str, &str)], patience: Duration) -> Setup {
        Setup::whole(parallel, false, extra, None, patience)
    }

    fn made(parallel: usize, wait_for_ready: bool, extra: &[(&str, &str)], judge: Option<steer::judge::Judge>) -> Setup {
        Setup::whole(parallel, wait_for_ready, extra, judge, Options::default().patience)
    }

    /// Starts with the tasks of a session that closed.
    fn back(extra: &[(&str, &str)], kept: Vec<steer::worker::Kept>) -> Setup {
        Setup::all(1, false, extra, None, Options::default().patience, kept)
    }

    fn whole(parallel: usize, wait_for_ready: bool, extra: &[(&str, &str)], judge: Option<steer::judge::Judge>, patience: Duration) -> Setup {
        Setup::all(parallel, wait_for_ready, extra, judge, patience, vec![])
    }

    fn all(parallel: usize, wait_for_ready: bool, extra: &[(&str, &str)], judge: Option<steer::judge::Judge>, patience: Duration, kept: Vec<steer::worker::Kept>) -> Setup {
        Setup::tidied(parallel, wait_for_ready, extra, judge, patience, kept, None, temp_dir("steer-test-"))
    }

    #[allow(clippy::too_many_arguments)]
    fn tidied(parallel: usize, wait_for_ready: bool, extra: &[(&str, &str)], judge: Option<steer::judge::Judge>, patience: Duration, kept: Vec<steer::worker::Kept>, tidy: Option<steer::tidy::Tidy>, dir: PathBuf) -> Setup {
        Setup::run(extra, dir, Options { parallel, wait_for_ready, judge, patience, kept, tidy, ..Options::default() })
    }

    /// With each task handed back looked at by `review`, and the windows by `cleared`.
    fn reviewed(extra: &[(&str, &str)], review: steer::handback::Review, cleared: steer::handback::Cleared) -> Setup {
        Setup::run(extra, temp_dir("steer-test-"), Options { parallel: 1, review: Some(review), cleared: Some(cleared), ..Options::default() })
    }

    fn run(extra: &[(&str, &str)], dir: PathBuf, options: Options) -> Setup {
        let mut env: Vec<(String, String)> = vec![
            ("FAKE_TOOL_LOG".into(), dir.join("tool.jsonl").display().to_string()),
            ("FAKE_AGENT_LOG".into(), dir.join("agent.jsonl").display().to_string()),
            ("FAKE_STEPS".into(), "3".into()),
            ("FAKE_ENDING".into(), "RESULT: done".into()),
            ("STEP_MS".into(), "150".into()),
            ("FAKE_OFF_SCREEN_LOG".into(), dir.join("off.jsonl").display().to_string()),
            ("FAKE_TOOL_SPANS".into(), dir.join("spans.jsonl").display().to_string()),
        ];
        for (k, v) in extra {
            env.retain(|(name, _)| name != k);
            env.push((k.to_string(), v.to_string()));
        }
        let agent = here().join("fixtures").join("fake_agent.py").display().to_string();
        let (worker, rx) = Worker::new(Options {
            tool_dir: here().join("fake-tool"),
            agent_command: Box::new(move |thread, size| {
                let mut cmd = vec!["env".to_string(), format!("FAKE_MODEL={} {}", size.model(), size.effort()), "python3".to_string(), agent.clone()];
                cmd.extend(thread.map(str::to_string));
                cmd
            }),
            env,
            pointer: false,
            ..options
        });
        let events = Arc::new(Mutex::new(vec![]));
        let sink = events.clone();
        std::thread::spawn(move || {
            while let Ok(e) = rx.recv() {
                sink.lock().unwrap().push(e);
            }
        });
        Setup { worker, events, dir }
    }

    fn lines(&self, file: &str) -> Vec<Value> {
        std::fs::read_to_string(self.dir.join(file))
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// The fake tool's log of the agents' steps.
    fn steps(&self) -> Vec<Value> {
        self.lines("tool.jsonl").into_iter().filter(|l| l["args"][0].as_str().unwrap_or("").starts_with("step-")).collect()
    }

    fn messages(&self) -> Vec<(Status, u32, String)> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                Event::Message { kind, id, text, .. } => Some((*kind, *id, text.clone())),
                _ => None,
            })
            .collect()
    }

    fn until(&self, what: &str, mut ok: impl FnMut(&Setup) -> bool) {
        // Long, since the machine that runs the tests is shared.
        let end = Instant::now() + Duration::from_secs(20);
        while !ok(self) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The agents started so far whose brief names `text`, in start order.
    fn agent_for(&self, text: &str) -> Value {
        self.lines("agent.jsonl").into_iter().find(|a| a["prompt"].as_str().unwrap_or("").contains(&format!("Request: {text}"))).expect("an agent for the task")
    }

    /// The step commands each agent (by pid) ran, in order.
    fn steps_of(&self, agent: &Value) -> Vec<Value> {
        let pid = agent["pid"].to_string();
        self.steps().into_iter().filter(|st| st["agent"].as_str() == Some(pid.as_str())).collect()
    }

    fn statuses(&self) -> Vec<Status> {
        self.worker.tasks().iter().map(|t| t.status).collect()
    }
}

#[test]
fn reads_the_result_line() {
    let r = result_of("RESULT: done");
    assert_eq!((r.status, r.detail.as_str()), (Status::Done, ""));
    let r = result_of("RESULT: done: The seven arms listed average about 46 dollars.");
    assert_eq!((r.status, r.detail.as_str()), (Status::Done, "The seven arms listed average about 46 dollars"));
    let r = result_of("RESULT: held: the password");
    assert_eq!((r.status, r.detail.as_str()), (Status::Held, "the password"));
    assert_eq!(result_of("no line").status, Status::Stuck);
    let r = result_of("I can do that.\nWhat would you like me to do with the music?");
    assert_eq!(result_of("Opened the folder.\nRESULT: held: Which version should I play?").detail, "Which version should I play?");
    assert_eq!((r.status, r.detail.as_str()), (Status::Held, "What would you like me to do with the music?"));
}

/// An agent that answers above a bare done line, as the agents of
/// 2026-12-15 did, is heard: its answer is the task's message.
#[test]
fn an_answer_above_the_done_line_is_what_is_said() {
    let report = "The visible dual-arm listings average **about $46** across seven asking prices: $30, $35, $40 and $80.\n\n\
                  - VESA fit isn't confirmed for all of them\nLESSON: marketplace: Search at facebook.com/marketplace/search.\n\nRESULT: done";
    let r = result_of(report);
    assert_eq!(r.status, Status::Done);
    assert_eq!(r.detail, "The visible dual-arm listings average about $46 across seven asking prices: $30, $35, $40 and $80. VESA fit isn't confirmed for all of them");
    let a = Setup::new(&[("FAKE_STEPS", "1"), ("FAKE_ENDING", "A twin mattress is **38 by 75 inches**.\n\nRESULT: done")]);
    a.worker.add(["how wide is a twin mattress"]);
    a.until("a message", |s| !s.messages().is_empty());
    assert_eq!(a.messages()[0].2, "A twin mattress is 38 by 75 inches.");
}

#[test]
fn works_with_sonnet_thinking_as_hard_as_the_size_asks_for() {
    let has = |cmd: &[String], two: [&str; 2]| cmd.windows(2).any(|w| w == two);
    let fresh = agent_command(None, Size::Quick);
    assert_eq!(fresh[0], "claude");
    assert!(has(&fresh, ["--model", "claude-sonnet-5-6"]) && has(&fresh, ["--effort", "low"]) && !fresh.contains(&"--resume".to_string()));
    assert!(has(&fresh, ["--setting-sources", ""]), "the user's own hooks and instructions stay out");
    let resumed = agent_command(Some("t1"), Size::Large);
    assert!(has(&resumed, ["--effort", "high"]) && has(&resumed, ["--resume", "t1"]));
}

#[test]
fn another_model_runs_through_codex_resuming_by_session_id() {
    let fresh = codex_command(None, Size::Quick);
    assert_eq!(&fresh[..2], ["codex", "exec"]);
    assert!(fresh.contains(&"model_reasoning_effort=low".to_string()));
    assert!(fresh.contains(&"service_tier=fast".to_string()) && fresh.contains(&"--ignore-user-config".to_string()));
    assert_eq!(fresh.last().unwrap(), "-");
    let resumed = codex_command(Some("t1"), Size::Large);
    assert!(resumed.contains(&"model_reasoning_effort=high".to_string()));
    assert_eq!(&resumed[..3], ["codex", "exec", "resume"]);
    assert_eq!(&resumed[resumed.len() - 2..], ["t1", "-"]);
}

#[test]
fn add_works_the_list_in_order_and_posts_a_message_as_each_task_ends() {
    let s = Setup::new(&[
        ("FAKE_ENDING", "RESULT: done: I've saved the draft in your notes."),
        ("FAKE_ENDING_IF", "Request: count the drafts|RESULT: done: There are three drafts."),
    ]);
    s.worker.add(["save this draft", "count the drafts"]);
    s.until("two messages", |s| s.messages().len() == 2);
    let msgs: Vec<_> = s.messages().into_iter().map(|(k, _, t)| (k, t)).collect();
    assert_eq!(msgs, [
        (Status::Done, "I've saved the draft in your notes.".to_string()),
        (Status::Done, "There are three drafts.".to_string()),
    ]);
    assert_eq!(s.statuses(), [Status::Done, Status::Done]);
}

#[test]
fn only_what_the_user_asked_to_know_is_an_answer() {
    let s = Setup::new(&[
        ("FAKE_ENDING", "RESULT: done: The draft is in your notes."),
        ("FAKE_ENDING_IF", "Request: count the drafts|RESULT: answer: There are three drafts."),
    ]);
    s.worker.add(["save this draft", "count the drafts"]);
    s.until("two messages", |s| s.messages().len() == 2);
    let answers: Vec<_> = s.events.lock().unwrap().iter().filter_map(|e| match e {
        Event::Message { kind: Status::Done, text, answer, .. } => Some((text.clone(), *answer)),
        _ => None,
    }).collect();
    assert_eq!(answers, [("The draft is in your notes.".to_string(), false), ("There are three drafts.".to_string(), true)]);
}

/// Closes `s` in the middle of its work, as a crash would, and starts again.
fn again(s: &Setup, extra: &[(&str, &str)]) -> Setup {
    let kept = serde_json::to_string(&s.worker.keep()).unwrap();
    s.worker.stop().wait();
    Setup::back(extra, serde_json::from_str(&kept).unwrap())
}

#[test]
fn work_comes_back_paused_and_goes_on_in_its_own_session() {
    let s = Setup::with(1, &[("FAKE_STEPS", "30"), ("STEP_MS", "50")]);
    s.worker.add(["find a campsite"]);
    s.worker.add(["rent a canoe"]);
    s.until("the first at work", |s| s.steps().len() > 2);
    s.until("its session is known", |s| s.worker.keep().first().is_some_and(|t| t.thread().is_some()));
    let session = s.worker.keep()[0].thread().unwrap().to_string();
    let b = again(&s, &[("STEP_MS", "10")]);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(b.statuses(), [Status::Frozen, Status::Frozen]);
    assert!(prompts(&b).is_empty(), "nothing starts by itself");
    b.worker.add(["water the plants"]);
    b.until("a new request runs beside them", |b| b.statuses().get(2) == Some(&Status::Done));
    b.worker.thaw(1);
    b.until("the first goes on", |b| b.statuses()[0] == Status::Done);
    let brief = prompts(&b)[1].0.clone();
    assert!(brief.contains("Steer was closed while you worked"), "{brief}");
    assert_eq!(b.lines("agent.jsonl")[1]["threadId"], session.as_str());
    b.worker.thaw(2);
    b.until("the second starts afresh", |b| b.statuses()[1] == Status::Done);
    assert!(!prompts(&b)[2].0.contains("Steer was closed"));
}

#[test]
fn a_session_that_is_gone_is_taken_over_by_a_new_agent() {
    let s = Setup::with(1, &[("FAKE_STEPS", "30"), ("STEP_MS", "50")]);
    s.worker.add(["find a campsite"]);
    s.until("a session and steps", |s| s.worker.keep().first().is_some_and(|t| t.thread().is_some()) && s.steps().len() > 2);
    let b = again(&s, &[("FAKE_NO_SESSION", "1"), ("STEP_MS", "10")]);
    b.worker.thaw(1);
    b.until("it is done all the same", |b| b.statuses() == [Status::Done]);
    let last = prompts(&b).last().unwrap().0.clone();
    assert!(last.contains("Another agent began this request before Steer was closed"), "{last}");
}

#[test]
fn a_long_list_leaves_a_place_for_a_separate_request() {
    let s = Setup::with(3, &[("FAKE_STEPS", "7"), ("STEP_MS", "100")]);
    s.worker.add_list(["one", "two", "three", "four"].map(String::from));
    s.until("two of the list at work", |s| s.lines("agent.jsonl").len() == 2);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.statuses(), [Status::Working, Status::Working, Status::Waiting, Status::Waiting]);
    s.worker.add(["open my music"]);
    s.until("the request started at once", |s| s.statuses().get(4) == Some(&Status::Working));
    assert_eq!(s.statuses()[..4], [Status::Working, Status::Working, Status::Waiting, Status::Waiting]);
    s.until("the list goes on by itself", |s| s.statuses()[..4] == [Status::Done; 4]);
}

#[test]
fn a_task_that_only_looked_is_sent_back_and_never_crossed_out_unfinished() {
    let judge: steer::judge::Judge = Arc::new(|e| {
        assert!(e.commands.iter().any(|c| c.contains("step-1")));
        // The second time round "fix the export" is really done.
        (e.request.contains("impossible") || e.commands.len() < 5).then(|| "Fix the export.".to_string())
    });
    let s = Setup::judged(&[("FAKE_ENDING", "RESULT: done: I opened the project. Next step is the export.")], judge);
    s.worker.add(["fix the export"]);
    s.until("the end", |s| !s.messages().is_empty());
    assert_eq!(s.worker.tasks()[0].status, Status::Done);
    let told = prompts(&s);
    assert_eq!(told.len(), 2);
    assert!(told[1].0.contains("Still to do: Fix the export."));
    s.worker.add(["do the impossible"]);
    s.until("its end", |s| s.messages().len() == 2);
    assert_eq!((s.worker.tasks()[1].status, prompts(&s).len()), (Status::Stuck, 5), "sent back twice, then the user hears");
}

#[test]
fn a_task_handed_back_with_a_way_on_goes_on_before_the_user_is_asked() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let looks = seen.clone();
    let s = Setup::reviewed(
        &[("FAKE_ENDING", "RESULT: held: Please open the garden account."), ("FAKE_ENDING_IF", "account menu|RESULT: done: The message is sent")],
        Arc::new(move |e, _| {
            looks.lock().unwrap().push(e.words.to_string());
            e.request.contains("message").then(|| "Choose the garden account in the account menu.".to_string())
        }),
        Arc::new(|_, _, _| false),
    );
    s.worker.add(["message Ann from the garden account"]);
    s.until("the end", |s| !s.messages().is_empty());
    assert_eq!((s.messages().len(), s.messages()[0].0), (1, Status::Done), "the question never reached the user: {:?} {:#?}", s.messages(), prompts(&s).iter().map(|p| p.0.chars().rev().take(1500).collect::<String>().chars().rev().collect::<String>()).collect::<Vec<_>>());
    let told = prompts(&s);
    assert!(told.len() == 2 && told[1].0.contains("Please open the garden account") && told[1].0.contains("do this next: Choose the garden account"));
    assert_eq!(seen.lock().unwrap().len(), 1);
    // The user's move: they are asked at once.
    s.worker.add(["sign in to the bank"]);
    s.until("the question", |s| s.messages().len() == 2);
    assert_eq!((s.messages()[1].0, prompts(&s).len()), (Status::Held, 3));
}

#[test]
fn an_agent_that_was_killed_is_started_again_and_the_user_hears_nothing_of_it() {
    let s = Setup::new(&[("FAKE_DIES", "1")]);
    s.worker.add(["press the button"]);
    s.until("the end", |s| !s.messages().is_empty());
    assert_eq!((s.messages().len(), s.messages()[0].0, prompts(&s).len()), (1, Status::Done, 2));
    let s = Setup::new(&[("FAKE_DIES", "9")]);
    s.worker.add(["press the button"]);
    s.until("the end", |s| !s.messages().is_empty());
    assert_eq!((s.messages()[0].0, prompts(&s).len()), (Status::Stuck, 3), "not for ever");
}

#[test]
fn a_task_that_keeps_coming_back_reaches_the_user_in_the_end() {
    let s = Setup::reviewed(&[("FAKE_ENDING", "RESULT: stuck: the button is not there")], Arc::new(|_, _| Some("Try the web page.".into())), Arc::new(|_, _, _| false));
    s.worker.add(["press the button"]);
    s.until("the end", |s| !s.messages().is_empty());
    assert_eq!((s.messages()[0].0, prompts(&s).len()), (Status::Stuck, 3), "{:?} {:?}", s.messages(), s.lines("agent.jsonl").iter().map(|a| a["pid"].clone()).collect::<Vec<_>>());
}

#[test]
fn a_waiting_task_goes_on_once_a_window_shows_the_user_did_their_part() {
    let looked: Arc<Mutex<Vec<String>>> = Arc::default();
    let looks = looked.clone();
    let s = Setup::reviewed(
        &[("FAKE_ENDING", "RESULT: held: Please sign in to the garden account."), ("FAKE_ENDING_IF", "Inbox|RESULT: done: The message is sent")],
        Arc::new(|_, _| None),
        Arc::new(move |request, asked, windows| {
            assert!(request.contains("Ann") && asked.contains("sign in"));
            looks.lock().unwrap().extend(windows.to_vec());
            windows.iter().any(|w| w.contains("Inbox"))
        }),
    );
    s.worker.saw("Inbox - before anything waited");
    s.worker.add(["message Ann from the garden account"]);
    s.until("the question", |s| !s.messages().is_empty());
    for t in ["\u{2838} Notes", "\u{2834} Notes", "Sign in - Mail"] {
        s.worker.saw(t);
    }
    s.until("a look", |_| looked.lock().unwrap().len() == 2);
    assert_eq!(s.statuses(), [Status::Held], "a sign-in page is not the end of it, and a turning sign is looked at once");
    s.worker.saw("Inbox (3) - ann@garden.example - Mail");
    s.until("the end", |s| s.statuses() == [Status::Done]);
    let told = prompts(&s);
    assert!(told.len() == 2 && told[1].0.contains("They seem to have done it") && told[1].0.contains("Inbox (3)"));
}

/// The model each agent ran on and the session it went on in, in start order.
fn models(s: &Setup) -> Vec<(String, bool)> {
    s.lines("agent.jsonl").iter().map(|a| (a["model"].as_str().unwrap().to_string(), a["threadId"].is_string())).collect()
}

const QUICK: &str = "claude-sonnet-5-6 low";
const CHANGE: &str = "claude-sonnet-5-6 medium";
const LARGE: &str = "claude-sonnet-5-6 high";

#[test]
fn each_task_runs_at_its_size_and_never_waits_for_it() {
    let s = Setup::made(3, true, &[("FAKE_STEPS", "1")], None);
    let (ids, _) = s.worker.add_with_ids(["open the calculator", "fix the login code", "plan the summer"]);
    // Only the last is answered in time; the others go by their words.
    s.worker.size(ids[2], Size::Large).wait();
    assert_eq!(s.worker.tasks().iter().map(|t| t.size).collect::<Vec<_>>(), [None, None, Some(Size::Large)]);
    s.worker.ready(ids.clone()).wait();
    s.until("the first at work", |s| s.lines("agent.jsonl").len() == 1);
    s.worker.size(ids[0], Size::Large).wait();
    s.until("the end", |s| s.messages().len() == 3);
    assert_eq!(models(&s), [(QUICK.into(), false), (CHANGE.into(), false), (LARGE.into(), false)]);
    assert_eq!(s.worker.tasks()[0].size, Some(Size::Quick), "an answer after the start is let go");
    let list = s.events.lock().unwrap().iter().rev().find_map(|e| matches!(e, Event::List { .. }).then(|| serde_json::to_value(e).unwrap())).unwrap();
    assert_eq!(list["tasks"][2]["size"], "large", "the journal shows it");
    assert_eq!(serde_json::to_value(&s.worker.keep()[2]).unwrap()["size"], "large");
}

#[test]
fn a_piece_of_a_large_topic_that_takes_thought_runs_on_the_largest_model() {
    let s = Setup::made(4, true, &[("FAKE_STEPS", "1")], None);
    let ids = s.worker.add_list(["open the home page", "write the welcome text", "plan the summer", "write the footer"].map(String::from));
    let sizes = |s: &Setup| s.worker.tasks().iter().map(|t| t.size).collect::<Vec<_>>();
    // Answers come before and after the whole's; the third is never answered.
    s.worker.size(ids[1], Size::Change).wait();
    s.worker.instruct("keep it quick", Some(ids[3])).wait();
    s.worker.whole(ids.clone(), Size::Large).wait();
    s.worker.size(ids[0], Size::Quick).wait();
    assert_eq!(sizes(&s), [Some(Size::Quick), Some(Size::Large), None, Some(Size::Quick)]);
    s.worker.size(ids[1], Size::Change).wait();
    assert_eq!(sizes(&s)[1], Some(Size::Large));
    assert_eq!(serde_json::to_value(&s.worker.keep()[1]).unwrap()["whole"], "large");
    s.worker.ready(ids).wait();
    s.until("the end", |s| s.messages().len() == 4);
    assert_eq!(sizes(&s), [Some(Size::Quick), Some(Size::Large), Some(Size::Large), Some(Size::Quick)]);
}

const FIVE: [&str; 5] = ["Close the calculator", "Close paint", "Close maps", "Close photos", "Write a letter"];

#[test]
fn one_agent_does_several_quick_actions_of_a_kind_and_crosses_each_out_as_it_goes() {
    let s = Setup::made(3, true, &[("FAKE_MARKS", "1"), ("STEP_MS", "300")], None);
    let (ids, _) = s.worker.add_with_ids(FIVE);
    s.worker.ready(ids.clone()).wait();
    s.until("the first crossed out", |s| s.messages().len() == 1);
    let states = s.worker.tasks().iter().map(|t| t.status).collect::<Vec<_>>();
    assert_eq!(states, [Status::Done, Status::Working, Status::Working, Status::Working, Status::Waiting]);
    s.until("the end", |s| s.messages().len() == 5);
    assert_eq!(s.messages().iter().map(|m| (m.0, m.1)).collect::<Vec<_>>(), ids.iter().map(|&i| (Status::Done, i)).collect::<Vec<_>>());
    assert_eq!(s.lines("agent.jsonl").len(), 2);
}

#[test]
fn what_an_agent_with_several_leaves_undone_is_done_by_another() {
    let s = Setup::made(3, true, &[("FAKE_MARKS", "1"), ("FAKE_UNMARKED", "maps"), ("FAKE_STEPS", "1")], None);
    let (ids, _) = s.worker.add_with_ids(FIVE[..4].to_vec());
    s.worker.ready(ids.clone()).wait();
    s.until("the end", |s| s.messages().len() == 4);
    assert!(s.worker.tasks().iter().all(|t| t.status == Status::Done));
    assert_eq!(s.lines("agent.jsonl").len(), 2);
}

#[test]
fn a_question_goes_to_the_one_that_is_not_crossed_out() {
    let s = Setup::made(3, true, &[("FAKE_MARKS", "1"), ("FAKE_UNMARKED", "maps"), ("FAKE_ENDING", "RESULT: held: Save the map first?")], None);
    let (ids, _) = s.worker.add_with_ids(FIVE[..4].to_vec());
    s.worker.ready(ids.clone()).wait();
    s.until("the question", |s| s.messages().len() == 4);
    assert_eq!(s.worker.tasks().iter().map(|t| t.status).collect::<Vec<_>>(), [Status::Done, Status::Done, Status::Held, Status::Done]);
}

#[test]
fn one_of_several_skipped_is_left_alone_and_the_rest_go_on() {
    let s = Setup::made(3, true, &[("FAKE_MARKS", "1"), ("STEP_MS", "500")], None);
    let (ids, _) = s.worker.add_with_ids(FIVE[..4].to_vec());
    s.worker.ready(ids.clone()).wait();
    s.until("the first crossed out", |s| s.messages().len() == 1);
    s.worker.skip(Some(ids[3])).wait();
    s.until("the end", |s| s.messages().len() == 3);
    assert_eq!(s.worker.tasks().iter().map(|t| t.status).collect::<Vec<_>>(), [Status::Done, Status::Done, Status::Done, Status::Skipped]);
    assert!(s.steps().iter().all(|l| l["args"][0] != format!("step-{}", ids[3]).as_str()));
}

/// Runs a task whose agent opens one window, and gives the desktop it leaves
/// and what the choice was made from.
fn tidied(extra: &[(&str, &str)], act: impl Fn(&Setup)) -> (Value, Vec<(String, &'static str)>, Setup) {
    let dir = temp_dir("steer-test-");
    let desk = dir.join("desk.json");
    std::fs::write(&desk, r#"{"active": 1, "windows": {"1": {"title": "Garden news", "app": "Browser", "pid": 1}}}"#).unwrap();
    let first = r#"["launch", "{\"windows\": {\"5\": {\"title\": \"Settings\", \"app\": \"Settings\", \"pid\": 50}}, \"active\": 5}"]"#;
    let path = desk.display().to_string();
    let mut env = vec![("STEER_WINDOWS", path.as_str()), ("FAKE_FIRST", first), ("FAKE_STEPS", "1")];
    env.extend(extra);
    let asked: Arc<Mutex<Vec<(String, &'static str)>>> = Arc::default();
    let choose: steer::tidy::Tidy = {
        let asked = asked.clone();
        Arc::new(move |e| {
            asked.lock().unwrap().push((e.request.clone(), e.how));
            Some(steer::tidy::Choice { close: e.opened.as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().to_string()).collect(), back: true })
        })
    };
    let s = Setup::tidied(1, false, &env, None, Options::default().patience, vec![], Some(choose), dir);
    act(&s);
    let asked = asked.lock().unwrap().clone();
    (serde_json::from_str(&std::fs::read_to_string(&desk).unwrap()).unwrap(), asked, s)
}

fn closed(s: &Setup) -> bool {
    let opened = s.lines("tool.jsonl").iter().any(|l| l["args"][0] == "launch");
    let desk = std::fs::read_to_string(s.dir.join("desk.json")).unwrap();
    opened && s.messages().len() + s.steps().len() > 0 && !desk.contains("Settings")
}

#[test]
fn what_a_task_opened_for_its_work_is_closed_however_it_ends() {
    for (ending, how) in [("RESULT: done: The clock is set.", "done"), ("RESULT: stuck: There is no clock", "failed")] {
        let (desk, asked, _s) = tidied(&[("FAKE_ENDING", ending)], |s| {
            s.worker.add(["set the clock"]);
            s.until("the cleaning up", |s| closed(s));
            std::thread::sleep(Duration::from_millis(300));
        });
        assert_eq!(asked, [("set the clock".to_string(), how)]);
        assert_eq!(desk["active"], 1, "the user's window is in front again");
    }
    // Dropped while it works.
    let (_, asked, _s) = tidied(&[("FAKE_STEPS", "40")], |s| {
        s.worker.add(["set the clock"]);
        s.until("a step", |s| !s.steps().is_empty());
        s.worker.skip(None).wait();
        s.until("the cleaning up", |s| closed(s));
    });
    assert_eq!(asked, [("set the clock".to_string(), "dropped")]);
}

#[test]
fn a_task_that_waits_for_an_answer_keeps_what_it_opened() {
    let (desk, asked, _s) = tidied(&[("FAKE_ENDING", "RESULT: held: Which time zone?")], |s| {
        s.worker.add(["set the clock"]);
        s.until("the question", |s| !s.messages().is_empty());
        std::thread::sleep(Duration::from_millis(700));
    });
    assert!(asked.is_empty());
    assert_eq!(desk["windows"]["5"]["title"], "Settings");
}

#[test]
fn a_window_with_unsaved_work_is_told_of_and_left() {
    let first = r#"["launch", "{\"windows\": {\"5\": {\"title\": \"*Settings\", \"app\": \"Editor\", \"pid\": 50}}, \"active\": 5}"]"#;
    let left = |s: &Setup| s.events.lock().unwrap().iter().find_map(|e| if let Event::Left { text, .. } = e { Some(text.clone()) } else { None });
    let (desk, _, s) = tidied(&[("FAKE_FIRST", first)], |s| {
        s.worker.add(["set the clock"]);
        s.until("the word", |s| left(s).is_some());
    });
    assert_eq!(left(&s).unwrap(), "I left Settings open, because it may hold work that isn't saved.");
    assert_eq!(desk["windows"]["5"]["title"], "*Settings");
}

#[test]
fn plain_words_decide_the_size_with_the_request_or_while_it_waits() {
    let s = Setup::made(3, true, &[("FAKE_STEPS", "1")], None);
    let sizes = |s: &Setup| s.worker.tasks().iter().map(|t| t.size).collect::<Vec<_>>();
    // With the request, in the same breath.
    s.worker.heard("Open the budget, and think hard about this.", true);
    let (a, _) = s.worker.add_with_ids(["Open the budget, and think hard about this"]);
    // While it waits, and about the newest alone; no reading undoes it.
    let (b, wait) = s.worker.add_with_ids(["write the grant letter"]);
    wait.wait();
    s.worker.heard("Keep it quick.", true);
    s.worker.size(b[0], Size::Large).wait();
    assert_eq!(sizes(&s), [Some(Size::Large), Some(Size::Quick)]);
    // Read as an instruction it says nothing more to the agent.
    s.worker.instruct("take your time", Some(b[0])).wait();
    assert_eq!(sizes(&s)[1], Some(Size::Large));
    // The request was added while its sentence was still being said.
    s.worker.heard("Look up the ferry", false);
    s.worker.add(["look up the ferry"]).wait();
    s.worker.heard("Look up the ferry times and take your time.", true);
    s.worker.amend(3, "Look up the ferry times and take your time").wait();
    assert_eq!(sizes(&s)[2], Some(Size::Large));
    // Other words are about no size, and the next request has its own.
    s.worker.add(["open the calculator"]).wait();
    assert_eq!(sizes(&s)[3], None);
    let tasks = s.worker.tasks();
    assert_eq!(tasks.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["Open the budget", "write the grant letter", "Look up the ferry times", "open the calculator"]);
    assert!(tasks.iter().all(|t| t.instructions.is_empty()));
    s.worker.ready(a).wait();
    s.until("its end", |s| s.messages().len() == 1);
    assert_eq!(models(&s), [(LARGE.into(), false)]);
}

#[test]
fn work_sent_back_goes_on_one_size_up_in_the_same_session() {
    let judge: steer::judge::Judge = Arc::new(|e| (e.commands.len() < 9).then(|| "Fix the export.".to_string()));
    let s = Setup::judged(&[], judge);
    s.worker.add(["tidy the desktop"]);
    s.until("the end", |s| !s.messages().is_empty());
    assert_eq!(models(&s), [(QUICK.into(), false), (CHANGE.into(), true), (LARGE.into(), true)]);
    assert_eq!((s.worker.tasks()[0].status, s.worker.tasks()[0].size), (Status::Done, Some(Size::Large)));
}

#[test]
fn a_task_whose_model_the_plan_does_not_have_is_stuck_after_one_try() {
    let s = Setup::new(&[("FAKE_REFUSED", "sonnet")]);
    s.worker.add(["open the calculator"]);
    s.until("the end", |s| !s.messages().is_empty());
    assert_eq!((s.statuses(), models(&s).len()), (vec![Status::Stuck], 1));
}

#[test]
fn a_bare_success_never_reads_the_command_aloud() {
    let s = Setup::new(&[("FAKE_STEPS", "1")]);
    s.worker.add(["open the calculator"]);
    s.until("a message", |s| !s.messages().is_empty());
    assert_eq!(s.messages()[0].2, "I've taken care of that.");
}

#[test]
fn a_fresh_brief_holds_the_guide_the_desktop_and_the_apps_and_a_resumed_one_the_desktop() {
    let s = Setup::new(&[("FAKE_STEPS", "20")]);
    s.worker.add(["tidy my notes"]);
    s.until("a step", |s| !s.steps().is_empty());
    let fresh = s.lines("agent.jsonl")[0]["prompt"].as_str().unwrap().to_string();
    for part in [
        "A stand-in guide",
        "Text Editor = org.x.editor.desktop",
        "7 | Xed | notes.txt | 300x200+10+20 | active",
        "no stored procedure fits",
        "Request: tidy my notes",
        "RESULT: answer: <what they asked to know>",
        "RESULT: done: <what you changed>",
    ] {
        assert!(fresh.contains(part), "the brief lacks {part:?}:\n{fresh}");
    }
    assert!(!fresh.lines().any(|line| line.trim() == "RESULT: done"));
    s.worker.instruct("only the old ones", None);
    s.until("the resumed agent", |s| s.lines("agent.jsonl").len() == 2);
    let resumed = s.lines("agent.jsonl")[1]["prompt"].as_str().unwrap().to_string();
    assert!(resumed.contains("new instruction: only the old ones") && resumed.contains("7 | Xed"), "{resumed}");
    assert!(!resumed.contains("A stand-in guide"), "the guide is in the session already");
    s.worker.stop().wait();
    // Steer draws nothing of the tool's over the screen: no overlay is started.
    assert!(!s.lines("tool.jsonl").iter().any(|l| l["args"][0] == "overlay"));
}

#[test]
fn a_task_ends_with_the_agents_last_word_not_its_exit() {
    let s = Setup::new(&[("FAKE_STEPS", "1"), ("STEP_MS", "0"), ("FAKE_LINGER_MS", "4000")]);
    // Separate requests, so none waits for another.
    for t in ["quick", "next"] {
        s.worker.add([t]);
    }
    s.until("both messages", |s| s.messages().len() == 2);
    let ran = s.steps().last().unwrap()["at"].as_f64().unwrap();
    assert!(now_ms() - ran < 1000.0, "the last message came {} ms after its step", now_ms() - ran);
    assert_eq!(s.statuses(), [Status::Done, Status::Done]);
}

fn prompts(s: &Setup) -> Vec<(String, bool)> {
    s.lines("agent.jsonl").iter().map(|l| (l["prompt"].as_str().unwrap().to_string(), l["threadId"].is_string())).collect()
}

#[test]
fn an_agent_stopped_before_it_took_in_its_request_starts_over_with_all_of_it() {
    let s = Setup::new(&[("FAKE_THINK_MS", "1500"), ("FAKE_STEPS", "1")]);
    s.worker.add(["play the jazz record"]);
    s.until("the first agent", |s| prompts(s).len() == 1);
    s.worker.instruct("from my music folder", None);
    s.until("the task to end", |s| s.statuses() == [Status::Done]);
    let (last, resumed) = prompts(&s).pop().unwrap();
    assert!(!resumed, "the first session holds nothing worth resuming");
    assert!(last.contains("Request: play the jazz record") && last.contains("The user added: from my music folder"), "{last}");
}

#[test]
fn words_for_a_task_that_ended_have_it_worked_again() {
    let s = Setup::new(&[("FAKE_STEPS", "1"), ("STEP_MS", "0")]);
    let (ids, _) = s.worker.add_with_ids(["set a reminder"]);
    let id = ids[0];
    s.until("the task to end", |s| s.statuses() == [Status::Done]);
    s.worker.amend(id, "Set a reminder for Friday at nine to call Sam").wait();
    s.until("a second agent to end", |s| prompts(s).len() == 2 && s.statuses() == [Status::Done]);
    let (last, resumed) = prompts(&s).pop().unwrap();
    assert!(resumed && last.contains("It is now: Set a reminder for Friday at nine to call Sam"), "{last}");
    s.worker.instruct("make it repeat", Some(id)).wait();
    s.until("a third agent to end", |s| prompts(s).len() == 3 && s.statuses() == [Status::Done]);
    let (last, _) = prompts(&s).pop().unwrap();
    assert!(last.contains("new instruction: make it repeat") && !last.contains("It is now"), "{last}");
    // The same request in other words is not more of it.
    s.worker.amend(id, "Set the reminder for Friday at nine, to call Sam").wait();
    assert_eq!((s.statuses(), prompts(&s).len()), (vec![Status::Done], 3));
}

#[test]
fn a_brief_holds_what_was_said_lately_and_the_other_tasks() {
    let s = Setup::new(&[("FAKE_STEPS", "1"), ("STEP_MS", "0")]);
    s.worker.heard("open up my email", true);
    s.worker.add(["open my email"]);
    s.until("the first to end", |s| s.statuses() == [Status::Done]);
    s.worker.heard("can you navigate to december the twenty", false);
    s.worker.add(["navigate to december the twenty"]);
    s.until("both to end", |s| s.statuses() == [Status::Done, Status::Done]);
    let (last, _) = prompts(&s).pop().unwrap();
    for part in ["ago: open up my email", "now: can you navigate to december the twenty", "- open my email (done)"] {
        assert!(last.contains(part), "the brief lacks {part:?}:\n{last}");
    }
}

#[test]
fn posts_when_it_is_stuck_or_needs_the_user() {
    let a = Setup::new(&[("FAKE_STEPS", "1"), ("FAKE_ENDING", "RESULT: held: the site wants a password")]);
    a.worker.add(["sign in"]);
    a.until("a message", |s| !s.messages().is_empty());
    assert_eq!(a.messages()[0].2, "I need you for sign in: the site wants a password.");
    let b = Setup::new(&[("FAKE_STEPS", "1"), ("FAKE_ENDING", "no result line")]);
    b.worker.add(["open it"]);
    b.until("a message", |s| !s.messages().is_empty());
    assert_eq!(b.messages()[0].0, Status::Stuck);
}

#[test]
fn the_gate_refuses_a_command_once_closed_and_lets_it_through_when_open() {
    let dir = temp_dir("steer-gate-case-");
    let gate = dir.join("gate");
    std::fs::create_dir_all(&gate).unwrap();
    let log = dir.join("tool.jsonl");
    let run = || {
        Command::new("python3")
            .args(["-m", "use_linux", "click", "x"])
            .current_dir(gate_folder())
            .env("STEER_GATE_DIR", &gate)
            .env("STEER_USE_LINUX_DIR", here().join("fake-tool"))
            .env("FAKE_TOOL_LOG", &log)
            .output()
            .unwrap()
    };
    let logged = || std::fs::read_to_string(&log).map(|s| s.lines().count()).unwrap_or(0);
    assert!(run().status.success());
    assert_eq!(logged(), 1);
    std::fs::write(gate.join("closed"), "skip this task").unwrap();
    let refused = run();
    assert_eq!(refused.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&refused.stdout).contains("Stopped by the user: skip this task"));
    assert_eq!(logged(), 1, "the refused command never reached the tool");
    let mut left: Vec<_> = std::fs::read_dir(&gate).unwrap().flatten().map(|e| e.file_name()).collect();
    left.sort();
    assert_eq!(left, ["closed", "looked"], "no busy mark is left behind");
}

#[test]
fn skip_lands_before_the_next_action_and_moves_to_the_next_task() {
    let s = Setup::new(&[("FAKE_STEPS", "20")]);
    // Separate requests, so none waits for another.
    for t in ["long one", "after"] {
        s.worker.add([t]);
    }
    s.until("two steps", |s| s.steps().len() >= 2);
    let first = s.lines("agent.jsonl")[0]["pid"].as_u64().unwrap().to_string();
    s.worker.skip(None).wait();
    let landed = now_ms();
    s.until("a second agent", |s| s.lines("agent.jsonl").len() == 2);
    std::thread::sleep(Duration::from_millis(500));
    let of_first: Vec<_> = s.steps().into_iter().filter(|st| st["agent"].as_str() == Some(first.as_str())).collect();
    assert!(of_first.len() < 20);
    // The skip lands on the list at once; a step already under way may end, nothing after it starts.
    assert!(of_first.iter().filter(|st| st["at"].as_f64().unwrap() > landed).count() <= 1, "the skipped task ran nothing after its step");
    assert_eq!(s.statuses(), [Status::Skipped, Status::Working]);
    s.worker.stop().wait();
    assert!(!s.messages().iter().any(|(_, id, _)| *id == 1), "a skipped task posts no message");
}

#[test]
fn instruct_lands_before_the_next_action_and_resumes_the_same_session() {
    let s = Setup::new(&[("FAKE_STEPS", "20"), ("STEP_MS", "200")]);
    s.worker.add(["open a page"]);
    s.until("two steps", |s| s.steps().len() >= 2);
    let first = s.lines("agent.jsonl")[0].clone();
    s.worker.instruct("use the second tab", None).wait();
    let landed = now_ms();
    s.until("a resumed agent", |s| s.lines("agent.jsonl").len() == 2);
    std::thread::sleep(Duration::from_millis(500));
    let second = s.lines("agent.jsonl")[1].clone();
    assert_eq!(second["threadId"].as_str().unwrap(), format!("thread-{}", first["pid"]), "resumed by session id");
    assert!(second["prompt"].as_str().unwrap().contains("use the second tab"));
    let steps = s.steps();
    let by = |pid: &Value| steps.iter().filter(move |st| st["agent"].as_str() == Some(pid.to_string().as_str())).cloned().collect::<Vec<_>>();
    assert!(by(&first["pid"]).iter().filter(|st| st["at"].as_f64().unwrap() > landed).count() <= 1, "nothing after the step under way");
    assert!(!by(&second["pid"]).is_empty(), "the resumed agent carries on");
    s.worker.stop().wait();
}

#[test]
fn go_sets_the_current_task_back_to_waiting() {
    let s = Setup::new(&[("FAKE_STEPS", "20")]);
    // Separate requests, so none waits for another.
    for t in ["one", "two", "three"] {
        s.worker.add([t]);
    }
    s.until("the first task working", |s| s.statuses().first() == Some(&Status::Working));
    s.worker.go(3).wait();
    assert_eq!(s.statuses(), [Status::Waiting, Status::Waiting, Status::Working]);
    s.worker.stop().wait();
}

#[test]
fn move_retitle_and_instruct_tasks_waiting_or_running() {
    let s = Setup::new(&[("FAKE_STEPS", "20")]);
    // Separate requests, so none waits for another.
    for t in ["one", "two", "three"] {
        s.worker.add([t]);
    }
    s.until("the first task working", |s| s.statuses().first() == Some(&Status::Working));
    s.worker.move_to(3, Place::Next).wait();
    let texts = |s: &Setup| s.worker.tasks().iter().map(|t| t.text.clone()).collect::<Vec<_>>();
    assert_eq!(texts(&s), ["one", "three", "two"]);
    s.worker.retitle(2, "two, reworded").wait();
    // A running task's title changes on the list too; its agent goes on.
    s.worker.retitle(1, "one, while working").wait();
    s.worker.instruct("in the blue folder", Some(3)).wait();
    let want: Vec<(String, Vec<String>)> = vec![
        ("one, while working".into(), vec![]),
        ("three".into(), vec!["in the blue folder".into()]),
        ("two, reworded".into(), vec![]),
    ];
    // Events reach the test on another thread, so wait for the last list posted.
    let last = |s: &Setup| {
        s.events.lock().unwrap().iter().rev().find_map(|e| match e {
            Event::List { tasks, .. } => Some(tasks.iter().map(|t| (t.text.clone(), t.instructions.clone())).collect::<Vec<_>>()),
            _ => None,
        })
    };
    s.until("the list posted with the changes", |s| last(s).as_ref() == Some(&want));
    assert_eq!(last(&s).unwrap(), want);
    s.worker.stop().wait();
}

#[test]
fn a_finished_task_cannot_be_skipped() {
    let s = Setup::new(&[("FAKE_STEPS", "1")]);
    s.worker.add(["quick"]);
    s.until("the task done", |s| s.statuses().first() == Some(&Status::Done));
    s.worker.skip(Some(1)).wait();
    assert_eq!(s.statuses(), [Status::Done]);
}

#[test]
fn stop_ends_the_agent_at_once_even_mid_step_and_with_a_change_queued() {
    let s = Setup::new(&[("FAKE_STEPS", "50"), ("STEP_MS", "3000")]);
    // Separate requests, so none waits for another.
    for t in ["slow", "next"] {
        s.worker.add([t]);
    }
    s.until("the first task working", |s| s.statuses().first() == Some(&Status::Working));
    std::thread::sleep(Duration::from_millis(300));
    let _queued = s.worker.instruct("do it differently", None);
    let t = Instant::now();
    s.worker.stop().wait();
    assert!(t.elapsed() < Duration::from_secs(2), "stop took {:?}", t.elapsed());
    s.worker.idle().wait();
    assert!(s.statuses().iter().all(|x| *x != Status::Working), "{:?}", s.statuses());
}

#[test]
fn an_add_right_after_a_skip_reaches_the_list_without_waiting_for_the_step() {
    // Each step holds the gate busy for 3 s, as a slow desktop action does.
    let s = Setup::new(&[("FAKE_STEPS", "20"), ("STEP_MS", "50"), ("FAKE_STEP_BUSY_MS", "3000")]);
    s.worker.add(["long one"]);
    s.until("a step under way", |s| s.steps().len() == 1);
    let first = s.lines("agent.jsonl")[0]["pid"].as_u64().unwrap().to_string();
    let t = Instant::now();
    s.worker.skip(None);
    s.worker.add(["right after"]);
    let shown = |s: &Setup| {
        s.events.lock().unwrap().iter().any(|e| match e {
            Event::List { tasks, .. } => tasks.len() == 2 && tasks[0].status == Status::Skipped,
            _ => false,
        })
    };
    s.until("the skip and the add on the list", shown);
    let listed = t.elapsed();
    assert!(listed < Duration::from_millis(500), "the list changed after {listed:?}");
    // The next task's agent starts at once, but the skipped agent still ends
    // its step, which holds the screen, before the next one's first command.
    s.until("the next task's agent", |s| s.lines("agent.jsonl").len() == 2);
    assert!(t.elapsed() < Duration::from_millis(1500), "the next agent waited {:?} for the skipped one", t.elapsed());
    let second = s.lines("agent.jsonl")[1]["pid"].as_u64().unwrap().to_string();
    s.until("the next task's first step", |s| s.steps().iter().any(|st| st["agent"].as_str() == Some(second.as_str())));
    let at = |who: &str| s.steps().into_iter().find(|st| st["agent"].as_str() == Some(who)).unwrap()["at"].as_f64().unwrap();
    assert!(at(&second) - at(&first) > 2500.0, "the next task's first step began before the skipped step let go of the screen");
    let of_first = s.steps().into_iter().filter(|st| st["agent"].as_str() == Some(first.as_str())).count();
    assert_eq!(of_first, 1, "the skipped task ran no further step");
    assert_eq!(s.statuses(), [Status::Skipped, Status::Working]);
    s.worker.stop().wait();
}

/// The last list the worker posted.
fn last_list(s: &Setup) -> Option<(Vec<Status>, Vec<u32>, Option<u32>)> {
    s.events.lock().unwrap().iter().rev().find_map(|e| match e {
        Event::List { tasks, working, current, .. } => Some((tasks.iter().map(|t| t.status).collect(), working.clone(), *current)),
        _ => None,
    })
}

#[test]
fn two_tasks_work_at_the_same_time() {
    let s = Setup::with(3, &[("FAKE_STEPS", "20")]);
    // Separate requests, so none waits for another.
    for t in ["one", "two"] {
        s.worker.add([t]);
    }
    let both = |s: &Setup| last_list(s) == Some((vec![Status::Working, Status::Working], vec![1, 2], Some(2)));
    s.until("both tasks working on the posted list", both);
    s.until("an agent for each", |s| s.lines("agent.jsonl").len() == 2);
    let agents = s.lines("agent.jsonl");
    s.until("steps from both agents", |s| agents.iter().all(|a| !s.steps_of(a).is_empty()));
    assert!(s.messages().is_empty(), "neither has ended: they ran side by side");
    assert_eq!(s.worker.current(), Some(2), "the most recently started is the current one");
    s.worker.stop().wait();
}

#[test]
fn a_task_past_the_cap_waits_and_starts_when_one_ends() {
    let s = Setup::with(2, &[("FAKE_STEPS", "2"), ("STEP_MS", "100")]);
    // Separate requests, so none waits for another.
    for t in ["one", "two", "three"] {
        s.worker.add([t]);
    }
    s.until("two working", |s| s.statuses() == [Status::Working, Status::Working, Status::Waiting]);
    s.until("all three done", |s| s.statuses() == [Status::Done, Status::Done, Status::Done]);
    assert_eq!(s.lines("agent.jsonl").len(), 3);
}

#[test]
fn skipping_one_running_task_leaves_the_other_working() {
    let s = Setup::with(3, &[("FAKE_STEPS", "30"), ("STEP_MS", "100")]);
    // Separate requests, so none waits for another.
    for t in ["skipped one", "kept one"] {
        s.worker.add([t]);
    }
    s.until("an agent for each", |s| s.lines("agent.jsonl").len() == 2);
    // They start together, so their log order is not the list's order.
    let agents = [s.agent_for("skipped one"), s.agent_for("kept one")];
    s.until("steps from both", |s| agents.iter().all(|a| s.steps_of(a).len() >= 2));
    s.worker.skip(Some(1)).wait();
    let landed = now_ms();
    assert_eq!(s.statuses(), [Status::Skipped, Status::Working]);
    let kept_before = s.steps_of(&agents[1]).len();
    std::thread::sleep(Duration::from_millis(900));
    let after = |a: &Value| s.steps_of(a).iter().filter(|st| st["at"].as_f64().unwrap() > landed).count();
    assert!(after(&agents[0]) <= 1, "the skipped task ran nothing after its step under way");
    // However slow the machine, it goes on; a stopped agent never would.
    s.until("the other agent to keep working", |s| s.steps_of(&agents[1]).len() >= kept_before + 3);
    assert_eq!(s.lines("agent.jsonl").len(), 2, "the other task's agent was never restarted");
    assert_eq!(s.statuses(), [Status::Skipped, Status::Working]);
    s.until("the skip on the posted list", |s| last_list(s).map(|l| l.1) == Some(vec![2]));
    s.worker.stop().wait();
}

/// Two tasks at work are given up together, and each is skipped twice at once,
/// as when both the list and the trace hear "forget the mountains".
#[test]
fn tasks_skipped_twice_at_once_end_their_agents_and_nothing_else() {
    let s = Setup::with(3, &[("FAKE_STEPS", "40"), ("STEP_MS", "100")]);
    for t in ["mountain trails", "mountain cabins", "lake campsite"] {
        s.worker.add([t]);
    }
    s.until("three agents at work", |s| s.lines("agent.jsonl").len() == 3 && !s.steps().is_empty());
    let pid = |text: &str| s.agent_for(text)["pid"].as_u64().unwrap();
    let (trails, cabins, lake) = (pid("mountain trails"), pid("mountain cabins"), pid("lake campsite"));
    let runs = |pid: u64| std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "));
    std::thread::scope(|both| {
        for _ in 0..2 {
            both.spawn(|| [1, 2].map(|id| s.worker.skip(Some(id)).wait()));
        }
    });
    assert_eq!(s.statuses(), [Status::Skipped, Status::Skipped, Status::Working]);
    s.until("both agents ended", |_| !runs(trails) && !runs(cabins));
    let before = s.steps_of(&s.agent_for("lake campsite")).len();
    s.until("the other task goes on", |s| s.steps_of(&s.agent_for("lake campsite")).len() > before);
    assert!(runs(lake));
    assert_eq!(s.lines("agent.jsonl").len(), 3, "no agent was started for it");
    assert!(s.messages().is_empty(), "nothing is said for it: {:?}", s.messages());
    s.worker.stop().wait();
}

#[test]
fn instructing_one_running_task_leaves_the_other_working() {
    let s = Setup::with(3, &[("FAKE_STEPS", "30"), ("STEP_MS", "100")]);
    // Separate requests, so none waits for another.
    for t in ["first task", "second task"] {
        s.worker.add([t]);
    }
    s.until("an agent for each", |s| s.lines("agent.jsonl").len() == 2);
    let agents = [s.agent_for("first task"), s.agent_for("second task")];
    s.until("steps from both", |s| agents.iter().all(|a| s.steps_of(a).len() >= 2));
    s.worker.instruct("use the second tab", Some(1)).wait();
    let kept_before = s.steps_of(&agents[1]).len();
    s.until("the instructed task resumed", |s| s.lines("agent.jsonl").len() == 3);
    let resumed = s.lines("agent.jsonl")[2].clone();
    assert_eq!(resumed["threadId"].as_str().unwrap(), format!("thread-{}", agents[0]["pid"]), "resumed by its own session id");
    assert!(resumed["prompt"].as_str().unwrap().contains("use the second tab"));
    std::thread::sleep(Duration::from_millis(900));
    // However slow the machine, it goes on; a stopped agent never would.
    s.until("the other agent to keep working", |s| s.steps_of(&agents[1]).len() >= kept_before + 3);
    assert!(!s.steps_of(&resumed).is_empty(), "the instructed task carries on");
    assert_eq!(s.statuses(), [Status::Working, Status::Working]);
    assert_eq!(s.worker.tasks()[1].instructions, Vec::<String>::new(), "the other task got no instruction");
    s.worker.stop().wait();
}

#[test]
fn desktop_commands_from_two_tasks_never_overlap() {
    // Each command holds the screen for 120 ms; the agents pause only 20 ms
    // between commands, so without the lock their commands would overlap.
    let s = Setup::with(3, &[("FAKE_STEPS", "5"), ("STEP_MS", "20"), ("FAKE_STEP_BUSY_MS", "120")]);
    // Separate requests, so none waits for another.
    for t in ["one", "two", "three"] {
        s.worker.add([t]);
    }
    s.until("three messages", |s| s.messages().len() == 3);
    let mut spans: Vec<Value> = s.lines("spans.jsonl").into_iter().filter(|l| l["args"][0].as_str().unwrap_or("").starts_with("step-")).collect();
    assert_eq!(spans.len(), 15);
    spans.sort_by(|a, b| a["start"].as_f64().partial_cmp(&b["start"].as_f64()).unwrap());
    for w in spans.windows(2) {
        assert!(w[1]["start"].as_f64().unwrap() >= w[0]["end"].as_f64().unwrap(), "two desktop commands overlapped: {} and {}", w[0], w[1]);
    }
    // They took turns between steps rather than one task running to its end.
    let order: Vec<&str> = spans.iter().map(|sp| sp["agent"].as_str().unwrap()).collect();
    let switches = order.windows(2).filter(|w| w[0] != w[1]).count();
    assert!(switches > 2, "the tasks did not take turns: {order:?}");
    assert_eq!(s.statuses(), [Status::Done, Status::Done, Status::Done]);
}

#[test]
fn go_at_the_cap_takes_the_slot_of_the_most_recently_started_task() {
    let s = Setup::with(2, &[("FAKE_STEPS", "30")]);
    // Separate requests, so none waits for another.
    for t in ["one", "two", "three"] {
        s.worker.add([t]);
    }
    s.until("two working", |s| s.statuses() == [Status::Working, Status::Working, Status::Waiting]);
    s.worker.go(3).wait();
    assert_eq!(s.statuses(), [Status::Working, Status::Waiting, Status::Working]);
    assert_eq!(s.worker.working(), [1, 3]);
    assert_eq!(s.worker.current(), Some(3));
    s.worker.stop().wait();
}

/// What the user says while an agent works reaches it with the result of its
/// next command, once, without stopping it.
#[test]
fn an_agent_at_work_hears_what_is_said_with_its_next_command() {
    let s = Setup::new(&[("FAKE_STEPS", "6"), ("STEP_MS", "300")]);
    s.worker.add(["make a map"]);
    s.until("the agent's first command", |s| !s.lines("agent.jsonl.out").is_empty());
    s.worker.heard("around Hamden, Connecticut", true);
    s.until("the task's end", |s| !s.messages().is_empty());
    let outputs: Vec<String> = s.lines("agent.jsonl.out").iter().filter_map(|l| l["output"].as_str().map(str::to_string)).collect();
    let told: Vec<_> = outputs.iter().filter(|o| o.contains("\"around Hamden, Connecticut\"")).collect();
    assert_eq!(told.len(), 1, "handed over once: {outputs:?}");
    assert!(told[0].contains("Steer: while you worked, the user said"));
    assert_eq!(s.lines("agent.jsonl").len(), 1, "the agent was never stopped");
    assert_eq!(s.messages()[0].0, Status::Done);
}

/// An agent waiting on its question hears what is said next: words that
/// answer it let it carry on, and other words leave the question unsaid again.
#[test]
fn a_task_waiting_on_its_question_carries_on_when_the_user_answers() {
    let s = Setup::new(&[
        ("FAKE_STEPS", "1"),
        ("STEP_MS", "0"),
        ("FAKE_ENDING", "RESULT: held: What area should the map cover?"),
        ("FAKE_ENDING_IF", "Hamden|RESULT: done"),
    ]);
    s.worker.add(["grab a map of the area"]);
    s.until("the question", |s| s.messages().len() == 1);
    assert_eq!(s.messages()[0].2, "What area should the map cover?");
    s.worker.heard("and tell me the price of monitor arms", true);
    let resumed = |s: &Setup, n: usize| s.lines("agent.jsonl").len() == n;
    s.until("a resume", |s| resumed(s, 2) && s.worker.tasks()[0].status == Status::Held);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.messages().len(), 1, "the same question is not said again");
    let prompt = s.lines("agent.jsonl").last().unwrap()["prompt"].as_str().unwrap_or_default().to_string();
    let prompts: Vec<String> = s.lines("agent.jsonl").iter().filter_map(|l| l["prompt"].as_str().map(str::to_string)).collect();
    assert!(prompts[1].contains("You asked the user: What area should the map cover?") && prompts[1].contains("- and tell me the price of monitor arms"), "{prompt}");
    s.worker.heard("ten miles around Hamden", true);
    s.until("done", |s| s.messages().len() == 2);
    assert_eq!(s.messages()[1].0, Status::Done);
}

/// Tasks made together are steps of one request: each waits for the one
/// before it, even with room to work them all at once.
#[test]
fn the_steps_of_one_request_run_in_order() {
    let s = Setup::with(3, &[("FAKE_STEPS", "2"), ("STEP_MS", "100")]);
    let (ids, _) = s.worker.add_with_ids(["make a document", "grab a map"]);
    let (more, _) = s.worker.add_after(["map the places"], ids.last().copied());
    s.worker.add(["check the weather"]);
    s.until("a list with the weather working", |s| s.worker.working().len() == 2);
    assert_eq!(s.worker.working(), [ids[0], 4], "the second step waits while an unrelated request works beside the first");
    s.until("all four ended", |s| s.messages().len() == 4);
    let order: Vec<u32> = s.messages().iter().map(|m| m.1).filter(|id| *id != 4).collect();
    assert_eq!(order, [ids[0], ids[1], more[0]]);
}

/// A request is on the list at once, and starts only when it is ready; until
/// then it can be reworded or taken back without its agent ever running.
#[test]
fn a_request_starts_once_it_is_ready() {
    let s = Setup::made(3, true, &[("FAKE_STEPS", "1"), ("STEP_MS", "0")], None);
    let (ids, _) = s.worker.add_with_ids(["find a campsite"]);
    let (more, _) = s.worker.add_with_ids(["rent bikes"]);
    let (last, _) = s.worker.add_with_ids(["check the slides"]);
    let (campsite, bikes, slides) = (ids[0], more[0], last[0]);
    s.worker.amend(campsite, "find a campsite with a fire pit").wait();
    s.worker.skip(Some(bikes)).wait();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.worker.unready(), [campsite, slides]);
    assert!(s.lines("agent.jsonl").is_empty(), "no agent ran");
    s.worker.ready(vec![campsite]).wait();
    s.until("the campsite's end", |s| s.messages().len() == 1);
    assert_eq!(s.worker.unready(), [slides], "the other still waits");
    assert_eq!(s.lines("agent.jsonl").len(), 1, "one agent, with the last words of the request");
    // Asked for again once it is over, it is a new request.
    s.worker.instruct("one by the lake", Some(campsite)).wait();
    assert_eq!(s.worker.unready(), [campsite, slides]);
    // "Do the slides now" names it, and waits for nothing.
    s.worker.go(slides).wait();
    s.until("the slides' end", |s| s.messages().len() == 2);
    assert_eq!(s.worker.unready(), [campsite]);
}

#[test]
fn a_frozen_task_holds_no_place_and_nothing_starts_it_until_it_is_resumed_in_its_session() {
    let s = Setup::new(&[]);
    s.worker.add(["Open the calculator"]).wait();
    s.worker.add(["Open the clock"]).wait();
    s.until("the first step", |s| !s.steps().is_empty());
    let first = s.agent_for("Open the calculator");
    s.worker.freeze(1).wait();
    assert_eq!(s.statuses(), [Status::Frozen, Status::Working], "its place goes to the next task");
    s.until("the next task to end", |s| s.statuses()[1] == Status::Done);
    let before = s.steps_of(&first).len();
    assert!(before < 3, "it was stopped before its last step");
    // Nothing said about it starts it, though there is room.
    s.worker.instruct("use the big buttons", Some(1)).wait();
    s.worker.amend(1, "Open the scientific calculator").wait();
    s.worker.heard("and the calculator too", true);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(s.statuses()[0], Status::Frozen);
    assert_eq!((s.lines("agent.jsonl").len(), s.steps_of(&first).len()), (2, before));
    s.worker.thaw(1).wait();
    assert_eq!(s.statuses()[0], Status::Working);
    s.until("it to end", |s| s.statuses()[0] == Status::Done);
    let agents = s.lines("agent.jsonl");
    assert_eq!(agents.len(), 3);
    assert_eq!(agents[2]["threadId"], format!("thread-{}", first["pid"]), "the same session");
    let told = agents[2]["prompt"].as_str().unwrap();
    assert!(told.contains("You carry on") && told.contains("scientific calculator") && told.contains("use the big buttons"), "{told}");
    // A finished task has nothing to freeze.
    s.worker.freeze(2).wait();
    assert_eq!(s.statuses()[1], Status::Done);
}

#[test]
fn a_frozen_question_is_asked_again_when_resumed_and_a_frozen_step_holds_the_next() {
    let s = Setup::new(&[("FAKE_ENDING", "RESULT: held: Which account?"), ("FAKE_STEPS", "1")]);
    s.worker.add(["Open the mail"]).wait();
    s.until("the question", |s| !s.messages().is_empty());
    s.worker.freeze(1).wait();
    s.worker.heard("the first one", true);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!((s.statuses(), s.lines("agent.jsonl").len()), (vec![Status::Frozen], 1), "an answer does not start it");
    s.worker.thaw(1).wait();
    assert_eq!(s.statuses(), [Status::Held]);
    s.until("the question again", |s| s.messages().len() == 2);
    assert_eq!(s.messages()[0], s.messages()[1]);

    let s = Setup::with(3, &[]);
    let (first, wait) = s.worker.add_after(["Write the letter"], None);
    wait.wait();
    s.worker.add_after(["Print the letter"], first.last().copied()).1.wait();
    s.worker.freeze(1).wait();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.statuses(), [Status::Frozen, Status::Waiting]);
    // Frozen and resumed at once, while its agent still ends its step.
    s.worker.thaw(1).wait();
    s.worker.freeze(1).wait();
    s.worker.thaw(1).wait();
    s.until("both to end", |s| s.statuses() == [Status::Done, Status::Done]);
}

/// The menu's Stop and Resume on a topic, through the trace, to agents at work.
#[test]
fn stop_on_a_topic_stops_all_under_it_and_resume_picks_it_up_again() {
    use steer::trace::{Act, Trace, Work};
    // A list leaves one place for a separate request, so two of three work.
    let s = Arc::new(Setup::with(3, &[]));
    let shown = Arc::new(Mutex::new(Value::Null));
    let (last, adds, turns, ends) = (shown.clone(), Arc::downgrade(&s), Arc::downgrade(&s), Arc::downgrade(&s));
    let trace = Trace::reading_with(
        Arc::new(move |e| *last.lock().unwrap() = e),
        Work {
            stop: Box::new(move |t| drop(ends.upgrade().unwrap().worker.skip(Some(t)))),
            add: Box::new(move |titles| adds.upgrade().unwrap().worker.add_list(titles)),
            freeze: Box::new(move |t, on| {
                let s = turns.upgrade().unwrap();
                drop(if on { s.worker.freeze(t) } else { s.worker.thaw(t) });
            }),
            whole: Box::new(|_, _| {}),
            fold: Box::new(|_, _, _| {}),
        },
        Box::new(|_| Box::new(|_| Some(r#"{"tasks":[{"item":2,"title":"Find a campsite"},{"item":3,"title":"Rent a canoe"}],"leave":[]}"#.into()))),
    );
    let tree = r#"{"open":true,"tree":{"next":4,"items":[{"id":1,"text":"Camping trip"},{"id":2,"under":1,"text":"Find a campsite"},{"id":3,"under":1,"text":"Rent a canoe"}]}}"#;
    trace.restore(serde_json::from_str(tree).unwrap(), &[]);
    // The worker's list reaches the trace, as in the session.
    let items = |s: &Setup| {
        trace.list(&s.worker.tasks());
        shown.lock().unwrap()["items"].as_array().unwrap().clone()
    };
    let all = |s: &Setup, key: &str| items(s).iter().filter(|i| i[key] == true).map(|i| i["id"].as_u64().unwrap()).collect::<Vec<_>>();
    assert!(trace.start(1, "Start on the camping trip"));
    s.until("both to work", |s| s.steps().len() >= 2 && all(s, "working") == [2, 3]);

    trace.act(1, Act::Stop);
    s.until("both to stop", |s| s.statuses() == [Status::Frozen, Status::Frozen]);
    assert_eq!(all(&s, "frozen"), [1, 2, 3], "all stay in the trace, set aside");
    assert!(all(&s, "working").is_empty());
    // A command already running may still end; after it nothing more runs.
    std::thread::sleep(Duration::from_millis(500));
    let ran = s.steps().len();
    assert!(ran < 6, "stopped before their last steps");
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!((s.steps().len(), s.lines("agent.jsonl").len()), (ran, 2), "nothing works while it is stopped");

    trace.act(1, Act::Resume);
    s.until("both to end", |s| s.statuses() == [Status::Done, Status::Done]);
    assert!(all(&s, "frozen").is_empty());
    assert_eq!(all(&s, "done"), [1, 2, 3]);
    let agents = s.lines("agent.jsonl");
    let mut before: Vec<String> = agents[..2].iter().map(|a| format!("thread-{}", a["pid"])).collect();
    let mut after: Vec<String> = agents[2..].iter().map(|a| a["threadId"].as_str().unwrap().to_string()).collect();
    (before.sort(), after.sort());
    assert_eq!(before, after, "each goes on in its own session");
}

#[test]
fn a_stopped_task_is_told_as_stopped_and_one_kept_as_frozen_still_comes_back() {
    assert_eq!(serde_json::to_string(&Status::Frozen).unwrap(), r#""stopped""#);
    assert_eq!(serde_json::from_str::<Status>(r#""frozen""#).unwrap(), Status::Frozen);
}

/// The quiet time in the cases below.
const QUIET: Duration = Duration::from_millis(600);

/// Talks for `ms`, a word every 100 milliseconds; gives when it began and ended.
fn talk(s: &Setup, ms: u64) -> (f64, f64) {
    let from = now_ms();
    for _ in 0..ms / 100 {
        s.worker.talking(QUIET);
        std::thread::sleep(Duration::from_millis(100));
    }
    s.worker.talking(QUIET);
    (from, now_ms())
}

fn times(lines: &[Value]) -> Vec<f64> {
    lines.iter().map(|l| l["at"].as_f64().unwrap()).collect()
}

/// While the user talks, no command reaches the screen, and a task that needs
/// no screen goes on. Once they have been quiet for the quiet time the paused
/// command's agent is given the windows and their words, and goes on.
#[test]
fn the_screen_is_left_alone_while_the_user_talks_and_other_work_goes_on() {
    let s = Setup::with(2, &[("FAKE_STEPS", "14"), ("STEP_MS", "100")]);
    s.worker.add(["fill in the form"]);
    s.worker.add(["count the files off screen"]);
    s.until("both at work", |s| s.steps().len() >= 2 && s.lines("off.jsonl").len() >= 2);
    let (from, to) = talk(&s, 700);
    s.worker.heard("and use my work address", true);
    s.until("the form goes on", |s| times(&s.steps()).iter().any(|t| *t > to));
    let steps = times(&s.steps());
    assert!(steps.iter().all(|t| *t < from + 30.0 || *t >= to + QUIET.as_millis() as f64 - 5.0), "no step between {from} and {to}: {steps:?}");
    let first = steps.iter().find(|t| **t > to).unwrap() - to;
    assert!(first < 1500.0, "it goes on soon after the quiet time: {first}");
    let off = times(&s.lines("off.jsonl")).iter().filter(|t| **t > from && **t < to).count();
    assert!(off >= 4, "the other task went on while he talked: {off}");
    let told: Vec<String> = s.lines("agent.jsonl.out").iter().filter_map(|l| l["output"].as_str().map(str::to_string)).filter(|o| o.starts_with("Steer: paused")).collect();
    assert_eq!(told.len(), 1);
    assert!(told[0].contains("Your command was not run") && told[0].contains("notes.txt") && told[0].contains("- \"and use my work address\""), "{}", told[0]);
    s.until("both done", |s| s.statuses() == [Status::Done, Status::Done]);
    assert_eq!(s.lines("agent.jsonl").len(), 2, "a short pause stops no agent");
}

/// A long pause stops the agent, which leaves its slot to other work and goes
/// on in the same session, with a fresh look and all that was said meanwhile.
#[test]
fn a_long_pause_rests_the_agent_and_it_goes_on_where_it_was() {
    let s = Setup::patient(1, &[("FAKE_STEPS", "3")], Duration::from_millis(300));
    s.worker.add(["fill in the form"]);
    s.worker.add(["count the files off screen"]);
    s.until("the first step", |s| !s.steps().is_empty());
    let before = s.steps().len();
    talk(&s, 300);
    s.worker.heard("use my work address", true);
    let (_, to) = {
        talk(&s, 700);
        s.worker.heard("and leave the phone number out", true);
        talk(&s, 600)
    };
    assert!(s.steps().len() <= before + 1, "nothing more reached the screen");
    assert_eq!(s.statuses()[0], Status::Waiting);
    assert!(!s.lines("off.jsonl").is_empty(), "its slot went to the task that needs no screen");
    assert_eq!(s.worker.working()[0], 1, "it keeps its place among the working");
    s.until("both done", |s| s.statuses() == [Status::Done, Status::Done]);
    let agents: Vec<Value> = s.lines("agent.jsonl").into_iter().filter(|a| a["prompt"].as_str().unwrap().contains("Request: fill in the form")).collect();
    assert_eq!(agents.len(), 2);
    assert_eq!(agents[1]["threadId"].as_str(), Some(format!("thread-{}", agents[0]["pid"]).as_str()), "the same session");
    let brief = agents[1]["prompt"].as_str().unwrap();
    assert!(brief.contains("Look at the screen afresh") && brief.contains("notes.txt"), "{brief}");
    assert!(brief.contains("- use my work address\n- and leave the phone number out"), "{brief}");
    let again = times(&s.steps()).into_iter().find(|t| *t > to).unwrap();
    assert!(again >= to + QUIET.as_millis() as f64 - 5.0, "not before the quiet time");
}

/// "This" is still the task that rests, so what he says while Steer waits for
/// him changes it, and it can be skipped.
#[test]
fn a_resting_task_takes_instructions_and_a_skip() {
    let s = Setup::patient(1, &[("FAKE_STEPS", "3")], Duration::from_millis(200));
    s.worker.add(["fill in the form"]);
    s.until("the first step", |s| !s.steps().is_empty());
    talk(&s, 900);
    assert_eq!((s.statuses()[0], s.worker.current()), (Status::Waiting, Some(1)));
    s.worker.instruct("make it Saturday", None).wait();
    assert_eq!(s.worker.tasks().len(), 1);
    assert_eq!(s.lines("agent.jsonl").len(), 1, "it does not start while he is there");
    s.until("a second agent", |s| s.lines("agent.jsonl").len() == 2);
    assert!(s.lines("agent.jsonl")[1]["prompt"].as_str().unwrap().contains("The user's new instruction: make it Saturday"));
    talk(&s, 900);
    s.until("rested again", |s| s.statuses() == [Status::Waiting]);
    s.worker.skip(None).wait();
    std::thread::sleep(QUIET * 2);
    assert_eq!((s.statuses()[0], s.lines("agent.jsonl").len()), (Status::Skipped, 2));
}

#[test]
fn new_tasks_take_their_whole_requests_and_two_become_one() {
    use steer::whole::Whole;
    let s = Setup::made(1, true, &[("FAKE_STEPS", "1")], None);
    let (ids, added) = s.worker.add_with_ids(["set a timer for 4", "call it eggs", "play some jazz"]);
    added.wait();
    s.worker.instruct("no, forty five", Some(ids[0])).wait();
    s.worker.settle(vec![Whole { id: ids[0], title: "set a timer for 45 minutes called eggs".into(), joined: vec![ids[1]] }]).wait();
    let tasks = s.worker.tasks();
    assert_eq!(tasks.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["set a timer for 45 minutes called eggs", "play some jazz"]);
    assert!(tasks[0].instructions.is_empty(), "the request holds them");
    s.worker.amend(ids[1], "call it toast").wait();
    assert_eq!(s.worker.tasks().len(), 2, "one that was joined is not woken");
    // One that may start keeps its words.
    s.worker.ready(vec![ids[2]]).wait();
    s.worker.settle(vec![Whole { id: ids[2], title: "play the blues".into(), joined: vec![] }, Whole { id: ids[0], title: "all of it".into(), joined: vec![ids[2]] }]).wait();
    s.until("the end", |s| !s.messages().is_empty());
    let tasks = s.worker.tasks();
    assert_eq!(tasks.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["set a timer for 45 minutes called eggs", "play some jazz"]);
}

/// A worker whose tasks wait to be ready, and whose agents can be held.
fn waiting_with_held_agents() -> Setup {
    Setup::run(&[("FAKE_STEPS", "1")], temp_dir("steer-test-"), Options { wait_for_ready: true, held_back: Some, ..Options::default() })
}

#[test]
fn an_agent_started_ahead_does_nothing_until_its_task_starts_and_then_goes_on() {
    let s = waiting_with_held_agents();
    let (ids, added) = s.worker.add_with_ids(["open the calculator"]);
    added.wait();
    s.worker.ahead(ids.clone()).wait();
    assert_eq!(s.lines("agent.jsonl").len(), 0, "how large it is comes first");
    s.worker.size(ids[0], Size::Quick).wait();
    s.worker.ahead(ids.clone()).wait();
    s.until("it has its brief", |s| s.lines("agent.jsonl").len() == 1);
    s.worker.ahead(ids.clone()).wait();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.statuses(), [Status::Waiting]);
    assert!(s.events.lock().unwrap().iter().all(|e| !matches!(e, Event::Step { .. })), "nothing is done, and nothing shown");
    s.worker.ready(ids).wait();
    s.until("the end", |s| !s.messages().is_empty());
    assert_eq!((s.statuses(), s.lines("agent.jsonl").len()), (vec![Status::Done], 1), "one agent did it all");
    assert!(s.events.lock().unwrap().iter().any(|e| matches!(e, Event::Step { .. })));
}

#[test]
fn an_agent_started_ahead_is_let_go_once_anything_was_said_or_changed() {
    let s = waiting_with_held_agents();
    let (ids, added) = s.worker.add_with_ids(["open the calculator"]);
    added.wait();
    s.worker.size(ids[0], Size::Quick).wait();
    let mut agents = 0;
    for change in 0..3 {
        s.worker.ahead(ids.clone()).wait();
        agents += 1;
        s.until("it has its brief", |s| s.lines("agent.jsonl").len() == agents);
        match change {
            0 => s.worker.heard("in advanced mode", true),
            1 => drop(s.worker.instruct("in advanced mode", Some(ids[0])).wait()),
            _ => s.worker.heard("on the left", true),
        };
    }
    s.worker.ready(ids).wait();
    s.until("the end", |s| !s.messages().is_empty());
    let prompts = prompts(&s);
    assert_eq!(prompts.len(), 4);
    assert!(prompts[3].0.contains("on the left") && prompts[3].0.contains("The user added: in advanced mode"));
    let pids: Vec<i64> = s.lines("agent.jsonl").iter().map(|a| a["pid"].as_i64().unwrap()).collect();
    assert!(pids[..3].iter().all(|p| !std::path::Path::new(&format!("/proc/{p}")).exists()), "none is left behind");

    // One that is dropped takes its agent with it.
    let (ids, added) = s.worker.add_with_ids(["open the map"]);
    added.wait();
    s.worker.size(ids[0], Size::Quick).wait();
    s.worker.ahead(ids.clone()).wait();
    s.until("it has its brief", |s| s.lines("agent.jsonl").len() == 5);
    let pid = s.lines("agent.jsonl")[4]["pid"].as_i64().unwrap();
    s.worker.skip(Some(ids[0])).wait();
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn a_held_agents_act_waits_for_its_task_and_is_refused_rather_than_let_through() {
    let command = steer::worker::held_back(steer::worker::claude_command(None, Size::Quick)).unwrap();
    let at = command.iter().position(|a| a == "--settings").unwrap();
    let settings: serde_json::Value = serde_json::from_str(&command[at + 1]).unwrap();
    let hook = &settings["hooks"]["PreToolUse"][0]["hooks"][0];
    assert!(settings["hooks"]["PreToolUse"][0]["matcher"].is_null(), "every tool is held");
    let dir = temp_dir("steer-hold-");
    let act = |hold: &str, input: &str| {
        use std::io::Write;
        let mut hook = std::process::Command::new("sh").args(["-c", hook["command"].as_str().unwrap()]).env("STEER_GATE_DIR", &dir).env("STEER_OWN", "/tmp/own").env("STEER_HOLD", hold).stdin(std::process::Stdio::piped()).spawn().unwrap();
        hook.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        hook.wait().unwrap().code()
    };
    let run = |hold: &str| act(hold, r#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#);
    std::fs::write(dir.join("ahead"), "").unwrap();
    assert_eq!(run("2"), Some(2), "one that waited too long is refused");
    for (input, code) in [
        (r#"{"tool_name":"Read","tool_input":{"file_path":"/tmp/own/tmp/front.png"}}"#, 0),
        (r#"{"tool_name":"Read","tool_input":{"file_path":"/home/someone/.claude/skills/decomp/SKILL.md"}}"#, 0),
        (r#"{"tool_name":"Read","tool_input":{"file_path":"/home/someone/notes.txt"}}"#, 2),
        (r#"{"tool_name":"Bash","tool_input":{"command":"cat /tmp/own/tmp/front.png"}}"#, 2),
    ] {
        assert_eq!(act("2", input), Some(code), "{input}");
    }
    let go = dir.join("ahead");
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        std::fs::remove_file(go).unwrap();
    });
    let began = std::time::Instant::now();
    assert_eq!(run("6000"), Some(0));
    assert!(began.elapsed() >= Duration::from_millis(250));
    let _ = std::fs::remove_dir_all(&dir);
}
