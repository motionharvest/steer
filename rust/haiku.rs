//! Haiku on a Claude process started ahead of time.
//!
//! Starting `claude` costs more than Haiku's own turn, so a few processes
//! always wait on their input with the system prompt already given. A question
//! goes to the longest-waiting one, and a fresh one is started at once in its
//! place, so questions asked close together each find one ready. Each process
//! answers once and is then stopped, so no question sees another's words.
//!
//! Haiku's answer time varies: most answers take about a second, a few take
//! two and a half. [`Haiku::ask_first`] asks [`HEDGE`] processes the same
//! question and takes whichever answers first, so one slow answer no longer
//! decides how long a reading takes.
//! [`best`] waits on past a first answer that a caller judges weaker, such as
//! a reading that finds no request where the other copy finds one.

use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MODEL: &str = "claude-haiku-5-5";
/// Processes asked the same question at once by [`Haiku::ask_first`].
pub const HEDGE: usize = 2;
/// Processes kept started ahead of questions.
pub const WARM: usize = 2;

/// One question in flight: Haiku's reply text, or `None` when it failed or
/// was cancelled.
pub struct Job {
    pub rx: Receiver<Option<String>>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Job {
    pub fn cancel(&self) {
        if let Ok(mut c) = self.child.lock() {
            if let Some(c) = c.as_mut() {
                let _ = c.kill();
            }
        }
    }

    /// Waits for the reply. `Err(())` means the wait ran out and the job is
    /// still going.
    pub fn wait(&self, limit: Duration) -> Result<Option<String>, ()> {
        match self.rx.recv_timeout(limit) {
            Ok(r) => Ok(r),
            Err(RecvTimeoutError::Timeout) => Err(()),
            Err(RecvTimeoutError::Disconnected) => Ok(None),
        }
    }
}

/// Asks Haiku questions under one system prompt.
pub struct Haiku {
    system: String,
    warm: VecDeque<Child>,
}

impl Haiku {
    pub fn new(system: &str) -> Self {
        Self::keeping(system, WARM)
    }

    /// Keeps `keep` processes started ahead instead of [`WARM`].
    pub fn keeping(system: &str, keep: usize) -> Self {
        let system = system.to_string();
        let warm = (0..keep).filter_map(|_| Self::spawn(&system)).collect();
        Haiku { system, warm }
    }

    fn spawn(system: &str) -> Option<Child> {
        // Only Steer's own prompt goes with a question. Without these flags each
        // one also carried the user's settings, instructions and every connected
        // tool server, about 260,000 tokens, and Haiku got 15 of 26 readings
        // right where it gets 26 without them.
        let mut cmd = Command::new("claude");
        crate::keys::sign(&mut cmd, crate::keys::Service::Claude);
        cmd.args(["-p", "--model", MODEL, "--input-format", "stream-json", "--output-format", "stream-json"])
            .args(["--verbose", "--system-prompt", system, "--tools", "", "--no-session-persistence"])
            .args(["--strict-mcp-config", "--setting-sources", "", "--effort", "low"])
            .current_dir("/tmp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()
    }

    /// Sends `text` to [`HEDGE`] processes. Wait on the jobs with [`first`].
    pub fn ask_first(&mut self, text: &str) -> Vec<Job> {
        (0..HEDGE).map(|_| self.ask(text)).collect()
    }

    /// Sends `text` to the longest-waiting process and starts one in its place.
    pub fn ask(&mut self, text: &str) -> Job {
        let (tx, rx) = channel();
        let taken = self.warm.pop_front();
        if let Some(c) = Self::spawn(&self.system) {
            self.warm.push_back(c);
        }
        let Some(mut child) = taken else {
            let _ = tx.send(None);
            return Job { rx, child: Arc::new(Mutex::new(None)) };
        };
        let stdout = child.stdout.take();
        if let Some(stdin) = child.stdin.as_mut() {
            let line = json!({ "type": "user", "message": { "role": "user", "content": text } });
            let _ = writeln!(stdin, "{line}");
            let _ = stdin.flush();
        }
        let child = Arc::new(Mutex::new(Some(child)));
        let held = child.clone();
        std::thread::spawn(move || {
            let mut reply = None;
            if let Some(out) = stdout {
                for line in BufReader::new(out).lines() {
                    let Ok(line) = line else { break };
                    let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
                    if m.get("type").and_then(Value::as_str) == Some("result") {
                        reply = m.get("result").and_then(Value::as_str).map(str::to_string);
                        break;
                    }
                }
            }
            if let Ok(mut c) = held.lock() {
                if let Some(c) = c.as_mut() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
            let _ = tx.send(reply);
        });
        Job { rx, child }
    }
}

impl Drop for Haiku {
    fn drop(&mut self) {
        for c in self.warm.iter_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Waits for the first of `jobs` to answer, then cancels them all. `Ok(None)`
/// when none answered; `Err(())` when `limit` ran out first.
pub fn first(jobs: &[Job], limit: Duration) -> Result<Option<String>, ()> {
    best(jobs, limit, |_| true)
}

/// Like [`first`], but an answer that does not pass `wins` is kept only
/// until another job's answer does: the first passing answer is taken, and
/// when none passes, the first answer of all is, once every job has answered
/// or `limit` has run out.
pub fn best(jobs: &[Job], limit: Duration, wins: impl Fn(&str) -> bool) -> Result<Option<String>, ()> {
    let until = Instant::now() + limit;
    let mut open: Vec<&Job> = jobs.iter().collect();
    let mut kept = None;
    let out = loop {
        let mut won = None;
        open.retain(|j| match j.rx.try_recv() {
            Ok(Some(r)) => {
                if won.is_none() && wins(&r) {
                    won = Some(r);
                } else {
                    kept.get_or_insert(r);
                }
                false
            }
            Ok(None) | Err(TryRecvError::Disconnected) => false,
            Err(TryRecvError::Empty) => true,
        });
        if won.is_some() {
            break Ok(won);
        }
        if open.is_empty() {
            break Ok(kept);
        }
        if Instant::now() >= until {
            break kept.map(Some).ok_or(());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    for j in jobs {
        j.cancel();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answering(after: u64, reply: Option<&str>) -> Job {
        let (tx, rx) = channel();
        let reply = reply.map(str::to_string);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(after));
            let _ = tx.send(reply);
        });
        Job { rx, child: Arc::new(Mutex::new(None)) }
    }

    #[test]
    fn the_first_answer_wins() {
        let t0 = Instant::now();
        let jobs = [answering(1500, Some("slow")), answering(50, Some("fast"))];
        assert_eq!(first(&jobs, Duration::from_secs(5)), Ok(Some("fast".into())));
        assert!(t0.elapsed() < Duration::from_millis(500), "it did not wait for the slow answer");
    }

    #[test]
    fn a_failed_job_leaves_the_others_to_answer() {
        let jobs = [answering(10, None), answering(100, Some("late"))];
        assert_eq!(first(&jobs, Duration::from_secs(5)), Ok(Some("late".into())));
        let none = [answering(10, None), answering(20, None)];
        assert_eq!(first(&none, Duration::from_secs(5)), Ok(None));
        assert_eq!(first(&[answering(500, Some("x"))], Duration::from_millis(50)), Err(()));
    }

    #[test]
    fn best_waits_past_an_answer_that_does_not_win() {
        let wins = |r: &str| r != "talk";
        let jobs = [answering(10, Some("talk")), answering(80, Some("add"))];
        assert_eq!(best(&jobs, Duration::from_secs(2), wins), Ok(Some("add".into())));
        let jobs = [answering(10, Some("talk")), answering(30, Some("talk"))];
        assert_eq!(best(&jobs, Duration::from_secs(2), wins), Ok(Some("talk".into())));
        let jobs = [answering(10, Some("talk")), answering(5000, Some("add"))];
        assert_eq!(best(&jobs, Duration::from_millis(200), wins), Ok(Some("talk".into())));
        let jobs = [answering(10, Some("add")), answering(30, Some("talk"))];
        assert_eq!(best(&jobs, Duration::from_secs(2), wins), Ok(Some("add".into())));
    }
}
