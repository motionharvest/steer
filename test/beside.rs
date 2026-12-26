//! Commands in a window the user is not using, through the real gate, with the
//! stand-in tool and desktop.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

struct Desk(PathBuf);

impl Desk {
    fn new(name: &str) -> Desk {
        let dir = std::env::temp_dir().join(format!("steer-beside-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("gate")).unwrap();
        let window = |pid: u32| json!({ "title": "", "app": "", "pid": pid });
        std::fs::write(dir.join("desk.json"), json!({ "active": 1, "windows": { "1": window(10), "2": window(20), "3": window(30) } }).to_string()).unwrap();
        Desk(dir)
    }

    fn mark(&self, name: &str, on: bool) {
        let path = self.0.join(name);
        if on { std::fs::write(path, std::process::id().to_string()).unwrap() } else { std::fs::remove_file(path).unwrap() }
    }

    fn command(&self, args: &[&str]) -> Command {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut c = Command::new("python3");
        c.args(["-m", "use_linux"]).args(args).current_dir(root.join("gate"));
        for (k, f) in [("STEER_GATE_DIR", "gate"), ("STEER_SCREEN_LOCK", "lock"), ("STEER_PERSON", "person"), ("STEER_TALKING", "talking"), ("STEER_HANDS", "hands"), ("STEER_WINDOWS", "desk.json"), ("FAKE_TOOL_LOG", "log")] {
            c.env(k, self.0.join(f));
        }
        c.env("STEER_USE_LINUX_DIR", root.join("test/fake-tool")).env("FAKE_BESIDE", "1").env_remove("STEER_OWN").env_remove("STEER_QUIET_SOCKET");
        c
    }

    fn run(&self, args: &[&str]) -> (String, Duration) {
        let at = Instant::now();
        let out = self.command(args).output().unwrap();
        assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
        (String::from_utf8(out.stdout).unwrap(), at.elapsed())
    }

    fn ran(&self, command: &str) -> usize {
        let log = std::fs::read_to_string(self.0.join("log")).unwrap_or_default();
        log.lines().filter(|l| serde_json::from_str::<Value>(l).unwrap()["args"][0] == command).count()
    }
}

const FILL: [&str; 6] = ["type", "Ann", "--window", "2", "--background", "--field=Name"];

#[test]
fn a_command_in_another_window_runs_while_their_hands_are_at_work_and_waits_while_they_talk() {
    let d = Desk::new("hands");
    d.mark("person", true);
    let (out, took) = d.run(&FILL);
    assert!(took < Duration::from_secs(2) && d.ran("type") == 1, "{out} after {took:?}");
    d.mark("talking", true);
    let mut c = d.command(&FILL).stdout(std::process::Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(d.ran("type"), 1, "what they say may change it");
    d.mark("talking", false);
    c.wait().unwrap();
    assert_eq!(d.ran("type"), 2, "it goes on as they fall quiet, though their hands do not rest");
}

#[test]
fn a_command_that_needs_the_mouse_is_offered_the_other_way_once_and_then_waits() {
    let d = Desk::new("offer");
    d.mark("person", true);
    let (out, _) = d.run(&["click", "5", "5"]);
    assert!(out.contains("--background") && out.contains("notes.txt") && d.ran("click") == 0, "{out}");
    let mut c = d.command(&["click", "5", "5"]).stdout(std::process::Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(3500));
    assert_eq!(d.ran("click"), 0, "it is not told again");
    d.mark("person", false);
    c.wait().unwrap();
    assert_eq!(d.ran("click"), 1);
    assert!(!d.0.join("gate/offered").exists(), "another time it is told again");
}

#[test]
fn without_a_way_to_work_beside_them_a_command_only_waits() {
    let d = Desk::new("none");
    d.mark("person", true);
    let mut c = d.command(&["click", "5", "5"]).env_remove("FAKE_BESIDE").stdout(std::process::Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(3500));
    assert!(c.try_wait().unwrap().is_none());
    d.mark("person", false);
    c.wait().unwrap();
    assert_eq!(d.ran("click"), 1);
}

#[test]
fn the_app_worked_in_is_sent_back_behind_and_a_window_they_chose_stays() {
    for (raised, left) in [(2, 1), (3, 3)] {
        let d = Desk::new(&format!("front-{raised}"));
        d.mark("person", true);
        d.run(&["find", "the New tab button", "--window", "2", "--click", "--background", &json!({ "active": raised }).to_string()]);
        let desk: Value = serde_json::from_str(&std::fs::read_to_string(d.0.join("desk.json")).unwrap()).unwrap();
        assert_eq!(desk["active"], left);
    }
}

#[test]
fn a_steer_that_has_ended_lets_nothing_through() {
    let d = Desk::new("ended");
    std::fs::write(d.0.join("person"), "999999999").unwrap();
    let (out, _) = d.run(&FILL);
    assert!(out.contains("Steer has ended") && d.ran("type") == 0, "{out}");
}
