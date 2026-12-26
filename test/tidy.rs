//! What the gate says a task opened, and what it closes, on a stand-in desktop.

use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

struct Desk {
    dir: PathBuf,
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64()
}

impl Desk {
    /// The user has a browser with their own page in front, and a mail window.
    fn new() -> Desk {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("steer-tidy-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(dir.join("own/tmp")).unwrap();
        std::fs::create_dir_all(dir.join("gate")).unwrap();
        let d = Desk { dir };
        d.set(json!({ "active": 1, "windows": {
            "1": { "title": "Garden news", "app": "Browser", "pid": 1, "tabs": ["Garden news"] },
            "2": { "title": "Inbox", "app": "Mail", "pid": 2 },
        } }));
        d
    }

    fn set(&self, desk: Value) {
        std::fs::write(self.dir.join("desk.json"), desk.to_string()).unwrap();
    }

    fn get(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join("desk.json")).unwrap()).unwrap()
    }

    /// The user changes the desktop, between two commands.
    fn change(&self, f: impl FnOnce(&mut Value)) {
        let mut d = self.get();
        f(&mut d);
        self.set(d);
    }

    fn command(&self) -> Command {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut c = Command::new("python3");
        c.args(["-m", "use_linux"]).current_dir(root.join("gate"));
        for (k, f) in [("STEER_GATE_DIR", "gate"), ("STEER_SCREEN_LOCK", "lock"), ("STEER_OWN", "own"), ("STEER_USED", "used"), ("STEER_HANDS", "hands"), ("STEER_WINDOWS", "desk.json"), ("FAKE_TOOL_LOG", "log")] {
            c.env(k, self.dir.join(f));
        }
        c.env("STEER_USE_LINUX_DIR", root.join("test/fake-tool")).env_remove("STEER_PERSON").env_remove("STEER_QUIET_SOCKET");
        c
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = self.command().args(args).output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
    }

    /// A command of the agent that changes the desktop.
    fn agent(&self, name: &str, change: Value) {
        self.run(&[name, &change.to_string()]);
    }

    fn opened(&self) -> Vec<String> {
        self.run(&["tidy", "list"])["opened"].as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().to_string()).collect()
    }

    fn windows(&self) -> Vec<String> {
        self.get()["windows"].as_object().unwrap().keys().cloned().collect()
    }

    fn hands(&self) {
        std::fs::write(self.dir.join("hands"), now().to_string()).unwrap();
    }

    fn uses(&self, window: u32) {
        std::fs::write(self.dir.join("used"), format!("{window} {}\n", now())).unwrap();
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn window(title: &str, app: &str, pid: u32) -> Value {
    json!({ "title": title, "app": app, "pid": pid })
}

#[test]
fn a_window_a_command_opened_is_closed_and_the_users_comes_back_in_front() {
    let d = Desk::new();
    d.agent("launch", json!({ "windows": { "5": window("Settings", "Settings", 50) }, "active": 5 }));
    assert_eq!(d.opened(), ["w5"]);
    assert_eq!(d.run(&["tidy", "list"])["front"]["id"], 1);
    assert_eq!(d.run(&["tidy", "close", "back", "w5"])["left"], json!([]));
    assert_eq!((d.windows(), d.get()["active"].clone()), (vec!["1".to_string(), "2".to_string()], json!(1)));
}

#[test]
fn what_the_user_opened_or_used_is_never_offered_nor_closed_when_asked() {
    let d = Desk::new();
    d.agent("launch", json!({ "windows": { "5": window("Terminal", "Terminal", 50) }, "active": 5 }));
    // They open a window of their own between two commands.
    d.change(|desk| desk["windows"]["6"] = window("My letter", "Editor", 60));
    d.agent("click", json!({}));
    assert_eq!(d.opened(), ["w5"]);
    // Then they go on in the terminal the task opened.
    d.uses(5);
    assert!(d.opened().is_empty());
    d.run(&["tidy", "close", "back", "w5", "w6", "w1", "w2"]);
    assert_eq!(d.windows(), ["1", "2", "5", "6"]);
}

#[test]
fn a_window_that_came_while_the_users_hands_were_at_work_is_left() {
    let d = Desk::new();
    let mut c = d.command();
    c.args(["launch", &json!({ "windows": { "5": window("Notes", "Notes", 50) }, "active": 5 }).to_string()]);
    // Their hands are noted after the command began.
    std::fs::write(d.dir.join("hands"), (now() + 60.0).to_string()).unwrap();
    std::fs::write(d.dir.join("gate/looked"), (now() + 90.0).to_string()).unwrap();
    c.output().unwrap();
    assert_eq!(d.windows(), ["1", "2", "5"]);
    assert!(d.opened().is_empty());
}

#[test]
fn a_window_of_a_program_the_command_had_nothing_to_do_with_is_left() {
    let d = Desk::new();
    // A mail comes in as the agent clicks in the browser.
    d.agent("click", json!({ "windows": { "7": window("New message", "Mail", 2) } }));
    assert!(d.opened().is_empty());
}

#[test]
fn a_browser_that_brings_back_several_windows_keeps_them() {
    let d = Desk::new();
    let mut a = Command::new("sleep").arg("20").spawn().unwrap();
    let pid = a.id();
    d.agent("launch", json!({ "windows": { "8": window("One", "Other browser", pid), "9": window("Two", "Other browser", pid) }, "active": 9 }));
    assert!(d.opened().is_empty());
    let _ = a.kill();
    let _ = a.wait();
}

#[test]
fn unsaved_work_is_left_and_named() {
    let d = Desk::new();
    let mut asks = window("Budget", "Editor", 50);
    asks["unsaved"] = json!(true);
    d.agent("launch", json!({ "windows": { "5": window("*List", "Editor", 51), "6": asks }, "active": 5 }));
    let left = d.run(&["tidy", "close", "stay", "w5", "w6"]);
    let titles: Vec<&str> = left["left"].as_array().unwrap().iter().map(|w| w["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["Budget", "*List"]);
    assert_eq!(d.windows(), ["1", "2", "5", "6"]);
}

#[test]
fn a_tab_is_closed_only_while_its_window_still_shows_it() {
    let tab = json!({ "windows": { "1": { "title": "Seed prices", "tabs": ["Garden news", "Seed prices"] } } });
    let d = Desk::new();
    d.agent("key", json!({}));
    d.run(&["key", "ctrl+t", &tab.to_string()]);
    assert_eq!(d.opened(), ["t0"]);
    d.run(&["tidy", "close", "stay", "t0"]);
    assert_eq!(d.get()["windows"]["1"]["title"], "Garden news");

    // The agent went back to the user's tab: which one shows is unclear now.
    let d = Desk::new();
    d.run(&["key", "ctrl+t", &tab.to_string()]);
    d.agent("key", json!({ "windows": { "1": { "title": "Garden news" } } }));
    assert!(d.opened().is_empty());

    // The user went to their own tab in that window.
    let d = Desk::new();
    d.run(&["key", "ctrl+t", &tab.to_string()]);
    d.hands();
    d.change(|desk| desk["windows"]["1"]["title"] = json!("Garden news"));
    d.run(&["tidy", "close", "stay", "t0"]);
    assert_eq!(d.get()["windows"]["1"]["tabs"].as_array().unwrap().len(), 2);
}

fn child(d: &Desk, own: bool) -> Child {
    let mut c = Command::new("sleep");
    c.arg("30");
    if own {
        c.env("STEER_OWN", d.dir.join("own"));
    }
    c.spawn().unwrap()
}

#[test]
fn only_the_tasks_own_background_programs_are_ended() {
    let d = Desk::new();
    let (mut mine, mut theirs) = (child(&d, true), child(&d, false));
    let (m, t) = (format!("p{}", mine.id()), format!("p{}", theirs.id()));
    assert_eq!(d.opened(), [m.clone()]);
    d.run(&["tidy", "close", "stay", &m, &t]);
    assert!(!mine.wait().unwrap().success());
    assert!(theirs.try_wait().unwrap().is_none());
    let _ = theirs.kill();
    let _ = theirs.wait();
}

#[test]
fn no_program_is_ended_while_a_windows_program_is_not_known() {
    let d = Desk::new();
    let mut mine = child(&d, true);
    d.change(|desk| desk["windows"]["7"] = window("Budget", "Editor", 0));
    assert!(d.opened().is_empty());
    let _ = mine.kill();
    let _ = mine.wait();
}

#[test]
fn the_window_stays_in_front_that_the_user_went_to_themselves_or_asked_to_see() {
    let d = Desk::new();
    d.agent("click", json!({ "active": 2 }));
    d.hands();
    d.run(&["tidy", "close", "back"]);
    assert_eq!(d.get()["active"], 2);

    let d = Desk::new();
    d.agent("launch", json!({ "windows": { "5": window("Calculator", "Calculator", 50) }, "active": 5 }));
    d.run(&["tidy", "close", "back"]);
    assert_eq!(d.get()["active"], 5);
}
