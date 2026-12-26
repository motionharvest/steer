//! Steer's running memory: what happened in this session, the things in play
//! on the computer, and what the user has taught it. It is kept behind the
//! scenes and never slows hearing or the worker.
//!
//! Three parts, each built on the one before:
//!
//!   1. The journal. Every session writes one file of JSON lines: what the
//!      person said, each list change, each command the worker's agents run,
//!      each message, and each window that opens, closes, takes focus or
//!      changes its title. The window changes come from watching the window
//!      manager's list (see [`crate::x11::watch_windows`]), so the worker never
//!      has to report them. Lines are handed to a writer thread over a
//!      channel, so whoever logs a line never waits on the disk.
//!   2. The graph of things in play: tasks, apps, windows, web pages and
//!      files, each with when it was last touched, and links between them
//!      such as "this task opened that window". A window that opens while a
//!      task is working is linked to the task that ran the latest command.
//!      The graph is saved as JSON beside the journals and loaded when Steer
//!      starts; windows from an earlier session load as gone. Its summary,
//!      most recent first and without gone things, is what a reading and an
//!      agent are shown to know what "it" means.
//!   3. Knowledge: teachings, corrections and the agents' own lessons, each a
//!      short record tied to the thing it is about and the request it came
//!      from. A record reaches a later agent only when that agent's request
//!      names the same thing: every word of the record's `about` is in the
//!      request.
//!
//! Everything lives in [`state_dir`]: `graph.json`, `knowledge.json` and
//! `journal/<session>.jsonl`. The newest [`JOURNALS_KEPT`] journals are kept.
//! Things not touched for [`FORGET_AFTER_MS`] are forgotten, and the graph
//! keeps at most [`MAX_NODES`] things.

use crate::x11::{WindowChange, WindowInfo};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BinaryHeap, HashMap};
use std::cmp::Reverse;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How many session journals are kept, newest first.
pub const JOURNALS_KEPT: usize = 30;
/// Things not touched for this long are forgotten: 30 days.
pub const FORGET_AFTER_MS: u64 = 30 * 24 * 3600 * 1000;
/// The most things the graph keeps; the least recently touched go first.
pub const MAX_NODES: usize = 400;
/// The most lines of the summary a reading or an agent is shown.
pub const SUMMARY_LINES: usize = 12;
/// A window that opens this long after a task's latest command is still
/// counted as that task's.
pub const OPENED_BY_MS: u64 = 30_000;
/// A question Steer asked is shown to readings for this long.
pub const ASKED_FOR_MS: u64 = 60_000;
/// A piece about the same thing kept again within this long replaces the
/// last one: it is the same saying, read again.
pub const SAID_AGAIN_MS: u64 = 30_000;
/// Lines wait this long in the writer, so lines stamped on different threads
/// go to the file in time order.
const REORDER: Duration = Duration::from_millis(300);

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// Where the memory lives: `STEER_STATE_DIR`, or `steer` under
/// `XDG_STATE_HOME`, or `~/.local/state/steer`.
pub fn state_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("STEER_STATE_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    if let Some(d) = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("steer");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join(".local").join("state").join("steer")
}

/// Where something was left on the desktop, kept between runs in this file.
pub fn saved_place(file: &str) -> Option<(f32, f32)> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(state_dir().join(file)).ok()?).ok()?;
    Some((v["x"].as_f64()? as f32, v["y"].as_f64()? as f32))
}

pub fn save_place(file: &str, (x, y): (f32, f32)) {
    let _ = std::fs::create_dir_all(state_dir());
    let _ = std::fs::write(state_dir().join(file), serde_json::json!({ "x": x, "y": y }).to_string());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Task,
    App,
    Window,
    Page,
    File,
}

/// One thing in play.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub key: String,
    pub kind: Kind,
    pub name: String,
    /// A task's status, or a window's app.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// When it was last touched, in milliseconds since the epoch; 0 for a
    /// window already open when Steer started, whose age is not known.
    pub touched: u64,
    /// A closed window, or a window from an earlier session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
    /// What last touched a window: opened, focused or retitled.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub did: String,
    /// The session it was last touched in.
    #[serde(default)]
    pub session: String,
}

/// A link between two things, such as a task that opened a window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub rel: String,
    pub to: String,
    pub at: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

fn age(now: u64, then: u64) -> String {
    if then == 0 {
        return "open since before Steer started".into();
    }
    let s = now.saturating_sub(then) / 1000;
    match s {
        0..=89 => format!("{s} s ago"),
        90..=5399 => format!("{} min ago", (s + 30) / 60),
        5400..=172_799 => format!("{} h ago", (s + 1800) / 3600),
        _ => format!("{} days ago", (s + 43_200) / 86_400),
    }
}

impl Graph {
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.key == key)
    }

    /// Adds a thing, or touches it again: it is no longer gone, and ranks
    /// first. A touch never moves a thing back in time.
    pub fn touch(&mut self, key: &str, kind: Kind, name: &str, at: u64, session: &str) -> &mut Node {
        let i = match self.nodes.iter().position(|n| n.key == key) {
            Some(i) => i,
            None => {
                self.nodes.push(Node { key: key.into(), kind, name: name.into(), detail: String::new(), touched: at, gone: false, did: String::new(), session: session.into() });
                self.nodes.len() - 1
            }
        };
        let n = &mut self.nodes[i];
        if !name.is_empty() {
            n.name = name.into();
        }
        n.touched = n.touched.max(at);
        n.gone = false;
        n.session = session.into();
        n
    }

    pub fn link(&mut self, from: &str, rel: &str, to: &str, at: u64) {
        match self.edges.iter_mut().find(|e| e.from == from && e.rel == rel && e.to == to) {
            Some(e) => e.at = at,
            None => self.edges.push(Edge { from: from.into(), rel: rel.into(), to: to.into(), at }),
        }
    }

    pub fn gone(&mut self, key: &str, at: u64) {
        if let Some(n) = self.nodes.iter_mut().find(|n| n.key == key) {
            n.gone = true;
            n.touched = n.touched.max(at);
        }
    }

    /// After a restart: every window is from an earlier session, so gone.
    pub fn restarted(&mut self) {
        for n in self.nodes.iter_mut().filter(|n| n.kind == Kind::Window) {
            n.gone = true;
        }
    }

    /// Forgets what was not touched for [`FORGET_AFTER_MS`], gone windows of
    /// earlier sessions, and the oldest things past [`MAX_NODES`], with their links.
    pub fn prune(&mut self, now: u64, session: &str) {
        self.nodes.retain(|n| now.saturating_sub(n.touched) < FORGET_AFTER_MS || (n.touched == 0 && !n.gone));
        self.nodes.retain(|n| !(n.kind == Kind::Window && n.gone && n.session != session));
        if self.nodes.len() > MAX_NODES {
            self.nodes.sort_by_key(|n| Reverse(n.touched));
            self.nodes.truncate(MAX_NODES);
        }
        let keys: Vec<&String> = self.nodes.iter().map(|n| &n.key).collect();
        self.edges.retain(|e| keys.contains(&&e.from) && keys.contains(&&e.to));
    }

    /// The things not gone, most recently touched first.
    pub fn ranked(&self) -> Vec<&Node> {
        let mut live: Vec<&Node> = self.nodes.iter().filter(|n| !n.gone).collect();
        live.sort_by_key(|n| Reverse(n.touched));
        live
    }

    fn name_of(&self, key: &str) -> String {
        self.get(key).map(|n| n.name.clone()).unwrap_or_default()
    }

    /// One short line per thing in play, most recent first, at most `limit`.
    /// An app is listed only when none of its windows is.
    pub fn summary(&self, now: u64, session: &str, limit: usize) -> Vec<String> {
        let ranked = self.ranked();
        let mut lines = vec![];
        for n in &ranked {
            if lines.len() >= limit {
                break;
            }
            let by = |rel: &str| self.edges.iter().filter(|e| e.to == n.key && e.rel == rel).max_by_key(|e| e.at).map(|e| self.name_of(&e.from));
            let when = age(now, n.touched);
            let line = match n.kind {
                Kind::Window => {
                    let opened = by("opened").map(|t| format!(", opened by task \"{t}\"")).unwrap_or_default();
                    let did = if n.did.is_empty() || n.touched == 0 { String::new() } else { format!("{} ", n.did) };
                    format!("window \"{}\" ({}){opened}, {did}{when}", n.name, n.detail)
                }
                Kind::App => {
                    let shown = ranked.iter().any(|w| w.kind == Kind::Window && w.detail.eq_ignore_ascii_case(&n.name));
                    if shown {
                        continue;
                    }
                    format!("app {}, {when}", n.name)
                }
                Kind::Task => {
                    let earlier = if n.session == session { "" } else { ", in an earlier session" };
                    let made: Vec<String> = self
                        .edges
                        .iter()
                        .filter(|e| e.from == n.key && e.rel == "opened")
                        .filter_map(|e| self.get(&e.to))
                        .map(|t| match t.kind {
                            Kind::Window if t.gone => format!("window \"{}\", since closed", t.name),
                            Kind::Window => format!("window \"{}\"", t.name),
                            _ => t.name.clone(),
                        })
                        .collect();
                    let made = if made.is_empty() { String::new() } else { format!(", opened {}", made.join(", ")) };
                    format!("task \"{}\" ({}){made}{earlier}, {when}", n.name, n.detail)
                }
                Kind::Page | Kind::File => {
                    let opened = by("opened").map(|t| format!(", opened by task \"{t}\"")).unwrap_or_default();
                    let kind = if n.kind == Kind::Page { "page" } else { "file" };
                    format!("{kind} {}{opened}, {when}", n.name)
                }
            };
            lines.push(line);
        }
        lines
    }
}

/// What a command of the agent names: apps it brings up and files or pages
/// it opens.
pub fn named_in(command: &str) -> Vec<(Kind, String)> {
    static APP: OnceLock<Regex> = OnceLock::new();
    static OPEN: OnceLock<Regex> = OnceLock::new();
    let app = APP.get_or_init(|| Regex::new(r#"\b(?:ready|launch)\s+\\?["']?([A-Za-z0-9][\w.\-]*)"#).unwrap());
    let open = OPEN.get_or_init(|| Regex::new(r#"\buse_linux\s+open\s+\\?["']([^"'\\]+)"#).unwrap());
    let mut out = vec![];
    for c in app.captures_iter(command) {
        out.push((Kind::App, c[1].trim_end_matches(".desktop").to_string()));
    }
    for c in open.captures_iter(command) {
        let target = c[1].trim().to_string();
        let kind = if target.starts_with("http://") || target.starts_with("https://") { Kind::Page } else { Kind::File };
        out.push((kind, target));
    }
    out
}

/// Words that carry the meaning of a phrase: lower case, small words left
/// out, and a plural's final s dropped.
pub fn content_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !crate::worker::SMALL.contains(w))
        .map(|w| if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") { w[..w.len() - 1].to_string() } else { w.to_string() })
        .collect()
}

/// One remembered piece.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: u32,
    /// `teaching`, `correction` or `lesson` (an agent's own).
    pub kind: String,
    /// The thing it is about, in the user's words, such as "calculator".
    pub about: String,
    pub text: String,
    /// The request it came from, when it came from one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub request: String,
    pub session: String,
    pub at: u64,
    #[serde(default)]
    pub used: u32,
}

impl Record {
    /// True when `request` names the thing this record is about: every
    /// word of its `about` is in the request. A record about nothing applies
    /// to nothing, so no piece leaks into requests about something else.
    pub fn fits(&self, request: &str) -> bool {
        let about = content_words(&self.about);
        let words = content_words(request);
        !about.is_empty() && about.iter().all(|w| words.contains(w))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Knowledge {
    pub records: Vec<Record>,
    #[serde(default)]
    pub next: u32,
}

impl Knowledge {
    /// Keeps a piece. The same words about the same thing again only renew
    /// it, so repeats never pile up. Returns its id.
    pub fn add(&mut self, kind: &str, about: &str, text: &str, request: &str, session: &str, at: u64) -> u32 {
        let same = |r: &Record| content_words(&r.about) == content_words(about) && content_words(&r.text) == content_words(text);
        // The same thing said again moments later, in other words, is one piece.
        let again = |r: &Record| r.kind == kind && content_words(&r.about) == content_words(about) && at.saturating_sub(r.at) < SAID_AGAIN_MS;
        if let Some(r) = self.records.iter_mut().find(|r| same(r) || again(r)) {
            r.text = text.trim().into();
            r.at = at;
            r.session = session.into();
            return r.id;
        }
        self.next = self.next.max(self.records.iter().map(|r| r.id).max().unwrap_or(0)) + 1;
        self.records.push(Record { id: self.next, kind: kind.into(), about: about.trim().into(), text: text.trim().into(), request: request.into(), session: session.into(), at, used: 0 });
        self.next
    }

    pub fn forget(&mut self, id: u32) -> Option<Record> {
        let at = self.records.iter().position(|r| r.id == id)?;
        Some(self.records.remove(at))
    }

    /// The pieces a request names, newest first.
    pub fn fitting(&self, request: &str) -> Vec<&Record> {
        let mut out: Vec<&Record> = self.records.iter().filter(|r| r.fits(request)).collect();
        out.sort_by_key(|r| Reverse(r.at));
        out
    }

    /// The pieces about a thing, by the words of its name; every piece when
    /// `about` is empty.
    pub fn about(&self, about: &str) -> Vec<&Record> {
        let words = content_words(about);
        self.records
            .iter()
            .filter(|r| {
                let mine = content_words(&r.about);
                words.is_empty() || words.iter().all(|w| mine.contains(w)) || mine.iter().all(|w| words.contains(w))
            })
            .collect()
    }
}

/// What a reading should know beyond the list, or `None` when the stretch
/// needs nothing more, so a plain reading is asked exactly as before.
pub fn reading_context(stretch: &str, things: &[String], knowledge: &Knowledge, asked: Option<&str>) -> Option<Value> {
    static REFERS: OnceLock<Regex> = OnceLock::new();
    static MEMORY: OnceLock<Regex> = OnceLock::new();
    let refers = REFERS.get_or_init(|| Regex::new(r"(?i)\b(it|its|that|this|those|these|them|there|other one|same one|the one)\b").unwrap());
    let memory = MEMORY.get_or_init(|| Regex::new(r"(?i)\b(know|knew|remember\w*|forget|forgot|learn\w*|taught|teach\w*)\b").unwrap());
    let mut extra = serde_json::Map::new();
    if refers.is_match(stretch) && !things.is_empty() {
        extra.insert("memory".into(), json!(things));
    }
    let shown: Vec<&Record> = if memory.is_match(stretch) { knowledge.records.iter().rev().take(40).collect() } else { knowledge.records.iter().filter(|r| !content_words(&r.about).is_empty() && content_words(&r.about).iter().all(|w| content_words(stretch).contains(w))).collect() };
    if !shown.is_empty() {
        extra.insert("remembered".into(), json!(shown.iter().map(|r| json!({ "number": r.id, "about": r.about, "text": r.text })).collect::<Vec<_>>()));
    }
    if let Some(q) = asked {
        extra.insert("steer_asked".into(), json!(q));
    }
    (!extra.is_empty()).then_some(Value::Object(extra))
}

/// What the writer thread is handed.
enum Write_ {
    Line(Value),
    Save,
    Flush(Sender<()>),
}

/// The memory's state, shared by the session's threads.
struct State {
    graph: Graph,
    knowledge: Knowledge,
    /// Task ids of this session, by their title.
    titles: HashMap<u32, String>,
    statuses: HashMap<u32, String>,
    working: Vec<u32>,
    /// The task whose agent ran the latest command, and when.
    last_step: Option<(u32, u64)>,
    asked: Option<(String, u64)>,
    /// Steer asked something and no utterance has answered it yet.
    awaiting: bool,
    answers: u32,
}

/// The running memory of one session. Cheap to share; every method returns
/// at once, and the disk is written on a thread of its own.
pub struct Memory {
    state: Mutex<State>,
    writer: Mutex<Sender<Write_>>,
    pub dir: PathBuf,
    pub session: String,
    pub journal: PathBuf,
}

fn read_json<T: for<'a> Deserialize<'a> + Default>(path: &Path) -> T {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn write_atomic(path: &Path, text: &str) {
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// The session's name: its start time, in UTC, as a file name.
fn session_name(at: u64) -> String {
    let secs = at / 1000;
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}-{:02}-{:02}-{:03}", rem / 3600, rem % 3600 / 60, rem % 60, at % 1000)
}

/// Deletes all but the newest `keep` journals.
fn prune_journals(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
    files.sort();
    let extra = files.len().saturating_sub(keep);
    for f in &files[..extra] {
        let _ = std::fs::remove_file(f);
    }
}

impl Memory {
    /// Opens the memory kept in `dir`, starts this session's journal, and
    /// starts the thread that writes it.
    pub fn open(dir: &Path) -> Arc<Memory> {
        let now = now_ms();
        let session = session_name(now);
        let journals = dir.join("journal");
        let _ = std::fs::create_dir_all(&journals);
        let mut graph: Graph = read_json(&dir.join("graph.json"));
        graph.restarted();
        graph.prune(now, &session);
        let knowledge: Knowledge = read_json(&dir.join("knowledge.json"));
        let journal = journals.join(format!("{session}.jsonl"));
        let (tx, rx) = channel::<Write_>();
        let memory = Arc::new(Memory {
            state: Mutex::new(State { graph, knowledge, titles: HashMap::new(), statuses: HashMap::new(), working: vec![], last_step: None, asked: None, awaiting: false, answers: 0 }),
            writer: Mutex::new(tx),
            dir: dir.to_path_buf(),
            session: session.clone(),
            journal: journal.clone(),
        });
        prune_journals(&journals, JOURNALS_KEPT - 1);
        let weak = Arc::downgrade(&memory);
        let dir = dir.to_path_buf();
        std::thread::spawn(move || {
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&journal).ok();
            // Lines wait REORDER in a heap by time, then go out oldest first.
            let mut held: BinaryHeap<Reverse<(u64, u64, String)>> = BinaryHeap::new();
            let mut n = 0u64;
            let mut save_due = false;
            let mut flushes: Vec<Sender<()>> = vec![];
            loop {
                let msg = rx.recv_timeout(Duration::from_millis(100));
                let closed = matches!(msg, Err(RecvTimeoutError::Disconnected));
                match msg {
                    Ok(Write_::Line(v)) => {
                        let at = v["at"].as_u64().unwrap_or_else(now_ms);
                        n += 1;
                        held.push(Reverse((at, n, v.to_string())));
                    }
                    Ok(Write_::Save) => save_due = true,
                    Ok(Write_::Flush(done)) => flushes.push(done),
                    Err(_) => {}
                }
                let cutoff = if closed || !flushes.is_empty() { u64::MAX } else { now_ms().saturating_sub(REORDER.as_millis() as u64) };
                let mut wrote = false;
                while held.peek().is_some_and(|Reverse((at, ..))| *at <= cutoff) {
                    let Reverse((_, _, line)) = held.pop().unwrap();
                    if let Some(f) = file.as_mut() {
                        let _ = writeln!(f, "{line}");
                        wrote = true;
                    }
                }
                if wrote {
                    if let Some(f) = file.as_mut() {
                        let _ = f.flush();
                    }
                }
                if save_due || closed || !flushes.is_empty() {
                    save_due = false;
                    if let Some(m) = weak.upgrade() {
                        m.save_now(&dir);
                    }
                }
                for done in flushes.drain(..) {
                    let _ = done.send(());
                }
                if closed {
                    return;
                }
            }
        });
        memory
    }

    fn send(&self, w: Write_) {
        let _ = self.writer.lock().unwrap().send(w);
    }

    fn save_now(&self, dir: &Path) {
        let (graph, knowledge) = {
            let s = self.state.lock().unwrap();
            (serde_json::to_string_pretty(&s.graph).unwrap_or_default(), serde_json::to_string_pretty(&s.knowledge).unwrap_or_default())
        };
        write_atomic(&dir.join("graph.json"), &graph);
        write_atomic(&dir.join("knowledge.json"), &knowledge);
    }

    /// Writes out every line and the saved state, and waits until it is done.
    pub fn flush(&self) {
        let (done, wait) = channel();
        self.send(Write_::Flush(done));
        let _ = wait.recv_timeout(Duration::from_secs(5));
    }

    /// Writes one line to the journal.
    pub fn log(&self, mut line: Value) {
        if line.get("at").is_none() {
            line["at"] = json!(now_ms());
        }
        self.send(Write_::Line(line));
    }

    fn task_key(&self, id: u32) -> String {
        format!("task:{}:{id}", self.session)
    }

    /// One session event: journalled when it belongs in the journal, and
    /// taken into the graph and the knowledge.
    pub fn event(&self, e: &Value) {
        let kind = e["type"].as_str().unwrap_or("");
        let keep = match kind {
            "heard" => e["final"].as_bool() == Some(true),
            "command" | "talk" | "list" | "step" | "message" | "learned" | "error" | "ask" | "remembered" | "forgot" | "paused" | "ready" | "call" | "chat" | "want" => true,
            _ => false,
        };
        if keep {
            self.log(e.clone());
        }
        let at = e["at"].as_u64().unwrap_or_else(now_ms);
        let mut changed = false;
        {
            let mut s = self.state.lock().unwrap();
            match kind {
                "list" => {
                    s.working = e["working"].as_array().into_iter().flatten().filter_map(|v| v.as_u64()).map(|v| v as u32).collect();
                    for t in e["tasks"].as_array().into_iter().flatten() {
                        let (Some(id), Some(text)) = (t["id"].as_u64(), t["text"].as_str()) else { continue };
                        let id = id as u32;
                        let status = t["status"].as_str().unwrap_or("").to_string();
                        let new = s.titles.get(&id).map(String::as_str) != Some(text) || s.statuses.get(&id) != Some(&status);
                        if new {
                            let key = self.task_key(id);
                            let n = s.graph.touch(&key, Kind::Task, text, at, &self.session);
                            n.detail = status.clone();
                            s.titles.insert(id, text.to_string());
                            s.statuses.insert(id, status);
                            changed = true;
                        }
                    }
                }
                "step" => {
                    if let Some(id) = e["id"].as_u64() {
                        let id = id as u32;
                        s.last_step = Some((id, at));
                        let key = self.task_key(id);
                        let name = s.titles.get(&id).cloned().unwrap_or_default();
                        s.graph.touch(&key, Kind::Task, &name, at, &self.session);
                        for (kind, name) in named_in(e["command"].as_str().unwrap_or("")) {
                            let thing = match kind {
                                Kind::App => format!("app:{}", name.to_lowercase()),
                                Kind::Page => format!("page:{name}"),
                                _ => format!("file:{name}"),
                            };
                            s.graph.touch(&thing, kind, &name, at, &self.session);
                            let rel = if kind == Kind::App { "used" } else { "opened" };
                            s.graph.link(&key, rel, &thing, at);
                        }
                        changed = true;
                    }
                }
                "learned" => {
                    let request = e["id"].as_u64().and_then(|id| s.titles.get(&(id as u32)).cloned()).unwrap_or_default();
                    let (about, text) = (e["about"].as_str().unwrap_or(""), e["text"].as_str().unwrap_or(""));
                    if !text.is_empty() {
                        s.knowledge.add("lesson", about, text, &request, &self.session, at);
                        changed = true;
                    }
                }
                _ => {}
            }
        }
        if changed {
            self.send(Write_::Save);
        }
    }

    /// Steer's own windows and the overlay are not things in play.
    pub fn ours(w: &WindowInfo) -> bool {
        let app = w.app.to_lowercase();
        app == "steer" || w.title == "Steer" || w.title == "Steer question" || app.contains("overlay") || w.title.to_lowercase().contains("use-linux overlay")
    }

    /// One change of the window list, from the window watch.
    pub fn window(&self, change: &WindowChange) {
        let (what, w) = match change {
            WindowChange::Present(w) => ("present", w),
            WindowChange::Opened(w) => ("opened", w),
            WindowChange::Closed(w) => ("closed", w),
            WindowChange::Focused(w) => ("focused", w),
            WindowChange::Retitled(w) => ("retitled", w),
        };
        if Memory::ours(w) {
            return;
        }
        let at = now_ms();
        let key = format!("window:{}", w.id);
        let app = format!("app:{}", w.app.to_lowercase());
        let mut s = self.state.lock().unwrap();
        let mut by = None;
        match change {
            WindowChange::Present(_) => {
                // Its age is not known: it ranks after everything touched since.
                let n = s.graph.touch(&key, Kind::Window, &w.title, 0, &self.session);
                n.detail = w.app.clone();
                if !w.app.is_empty() {
                    s.graph.touch(&app, Kind::App, &w.app, 0, &self.session);
                    s.graph.link(&key, "of", &app, at);
                }
            }
            WindowChange::Opened(_) => {
                let n = s.graph.touch(&key, Kind::Window, &w.title, at, &self.session);
                n.detail = w.app.clone();
                n.did = "opened".into();
                if !w.app.is_empty() {
                    s.graph.touch(&app, Kind::App, &w.app, at, &self.session);
                    s.graph.link(&key, "of", &app, at);
                }
                // Opened while a task works: the task that ran the latest command.
                let task = match s.last_step {
                    Some((t, when)) if s.working.contains(&t) && at.saturating_sub(when) < OPENED_BY_MS => Some(t),
                    _ => s.working.last().copied(),
                };
                if let Some(t) = task {
                    let tk = self.task_key(t);
                    s.graph.link(&tk, "opened", &key, at);
                    if !w.app.is_empty() {
                        s.graph.link(&tk, "used", &app, at);
                    }
                    by = Some(t);
                }
            }
            WindowChange::Closed(_) => {
                s.graph.gone(&key, at);
                // Closed while a task works: the task whose latest command did it.
                if let Some((t, _)) = s.last_step.filter(|(t, when)| s.working.contains(t) && at.saturating_sub(*when) < OPENED_BY_MS) {
                    s.graph.link(&self.task_key(t), "closed", &key, at);
                    by = Some(t);
                }
            }
            WindowChange::Focused(_) | WindowChange::Retitled(_) => {
                let n = s.graph.touch(&key, Kind::Window, &w.title, at, &self.session);
                n.detail = w.app.clone();
                n.did = what.into();
            }
        }
        drop(s);
        let mut line = json!({ "type": "window", "change": what, "window": w.id, "app": w.app, "title": w.title, "at": at });
        if let Some(t) = by {
            line["task"] = json!(t);
        }
        self.log(line);
        self.send(Write_::Save);
    }

    /// The things in play, most recent first, for a reading or an agent.
    pub fn summary(&self) -> Vec<String> {
        self.state.lock().unwrap().graph.summary(now_ms(), &self.session, SUMMARY_LINES)
    }

    pub fn graph(&self) -> Graph {
        self.state.lock().unwrap().graph.clone()
    }

    pub fn knowledge(&self) -> Knowledge {
        self.state.lock().unwrap().knowledge.clone()
    }

    /// What a reading of `stretch` should be shown beyond the list.
    pub fn reading_context(&self, stretch: &str) -> Option<Value> {
        let summary = self.summary();
        let s = self.state.lock().unwrap();
        let asked = s.asked.as_ref().filter(|(_, at)| now_ms().saturating_sub(*at) < ASKED_FOR_MS).map(|(q, _)| q.as_str());
        reading_context(stretch, &summary, &s.knowledge, asked)
    }

    /// Steer asked the person something; the next readings are shown it.
    pub fn asked(&self, question: &str) {
        let mut s = self.state.lock().unwrap();
        s.asked = Some((question.to_string(), now_ms()));
        s.awaiting = true;
    }

    /// When Steer's question is still open, a flag id for the utterance that
    /// answers it, and the question is then answered. Flag ids for answers
    /// count down from the top, apart from the flagger's own.
    /// `anyway` gives one for words that are read whole without a question.
    pub fn answer(&self, anyway: bool) -> Option<u32> {
        let mut s = self.state.lock().unwrap();
        let fresh = s.asked.as_ref().is_some_and(|(_, at)| now_ms().saturating_sub(*at) < ASKED_FOR_MS);
        if !(std::mem::take(&mut s.awaiting) && fresh || anyway) {
            return None;
        }
        s.answers += 1;
        Some(u32::MAX - s.answers)
    }

    /// Keeps a teaching or a correction. `task` is the task it corrected,
    /// with its request.
    pub fn remember(&self, about: &str, text: &str, task: Option<(u32, &str)>) -> u32 {
        let at = now_ms();
        let id = {
            let mut s = self.state.lock().unwrap();
            let request = task.map(|(_, r)| r.to_string()).unwrap_or_default();
            let kind = if task.is_some() { "correction" } else { "teaching" };
            s.knowledge.add(kind, about, text, &request, &self.session, at)
        };
        self.log(json!({ "type": "remembered", "record": id, "about": about, "text": text, "task": task.map(|(t, _)| t), "at": at }));
        self.send(Write_::Save);
        id
    }

    pub fn forget(&self, id: u32) -> Option<Record> {
        let r = self.state.lock().unwrap().knowledge.forget(id);
        if let Some(r) = &r {
            self.log(json!({ "type": "forgot", "record": id, "about": r.about, "text": r.text }));
            self.send(Write_::Save);
        }
        r
    }

    /// What Steer remembers about a thing, or about everything, as one
    /// spoken answer.
    pub fn recall(&self, about: &str) -> String {
        let s = self.state.lock().unwrap();
        let found = s.knowledge.about(about);
        if found.is_empty() {
            return if about.trim().is_empty() { "I haven't been taught anything yet.".into() } else { format!("I don't know anything about {} yet.", about.trim()) };
        }
        let parts: Vec<String> = found.iter().map(|r| r.text.trim_end_matches('.').to_string()).collect();
        format!("I know {} thing{}: {}.", found.len(), if found.len() == 1 { "" } else { "s" }, parts.join(". "))
    }

    /// The pieces an agent working on `request` should follow, newest first,
    /// each counted as used and journalled.
    pub fn for_request(&self, task: u32, request: &str) -> Vec<String> {
        let (lines, ids) = {
            let mut s = self.state.lock().unwrap();
            let ids: Vec<u32> = s.knowledge.fitting(request).iter().map(|r| r.id).collect();
            let mut lines = vec![];
            for r in s.knowledge.records.iter_mut().filter(|r| ids.contains(&r.id)) {
                r.used += 1;
                let from = if r.request.is_empty() { String::new() } else { format!(" (said about \"{}\")", r.request) };
                lines.push(format!("about {}: {}{from}", r.about, r.text));
            }
            (lines, ids)
        };
        if !ids.is_empty() {
            self.log(json!({ "type": "applied", "task": task, "request": request, "records": ids }));
            self.send(Write_::Save);
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("steer-memory-test-{name}-{}-{}", std::process::id(), now_ms()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn win(id: u32, app: &str, title: &str) -> WindowInfo {
        WindowInfo { id, app: app.into(), title: title.into() }
    }

    fn list(tasks: &[(u32, &str, &str)], working: &[u32]) -> Value {
        json!({ "type": "list", "tasks": tasks.iter().map(|(id, text, status)| json!({ "id": id, "text": text, "status": status, "instructions": [] })).collect::<Vec<_>>(), "working": working, "current": working.last() })
    }

    fn journal(m: &Memory) -> Vec<Value> {
        m.flush();
        std::fs::read_to_string(&m.journal).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn the_journal_holds_speech_list_steps_and_windows_in_time_order() {
        let dir = temp("journal");
        let m = Memory::open(&dir);
        let t0 = now_ms();
        // Stamped on different threads, they arrive a little out of order;
        // the writer holds lines briefly and writes them by time.
        m.event(&json!({ "type": "heard", "id": "u1", "text": "open the calculator", "final": true, "at": t0 - 60 }));
        m.event(&json!({ "type": "heard", "id": "u1", "text": "open the", "final": false, "at": t0 - 65 }));
        m.event(&list(&[(1, "Open the calculator", "working")], &[1]).as_object().unwrap().clone().into_iter().chain([("at".to_string(), json!(t0 - 40))]).collect());
        m.event(&json!({ "type": "step", "id": 1, "command": "python3 -m use_linux ready org.gnome.Calculator", "at": t0 - 20 }));
        m.event(&json!({ "type": "message", "kind": "done", "id": 1, "text": "Done: Open the calculator.", "at": t0 - 10 }));
        m.event(&json!({ "type": "command", "id": 2, "label": "add a task", "at": t0 - 30 }));
        std::thread::sleep(Duration::from_millis(5));
        m.window(&WindowChange::Opened(win(77, "gnome-calculator", "Calculator")));
        let lines = journal(&m);
        let kinds: Vec<&str> = lines.iter().map(|l| l["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["heard", "list", "command", "step", "message", "window"], "partials are left out, and lines are in time order");
        let ats: Vec<u64> = lines.iter().map(|l| l["at"].as_u64().unwrap()).collect();
        assert!(ats.windows(2).all(|w| w[0] <= w[1]), "{ats:?}");
        assert_eq!(lines[5]["change"], "opened");
        assert_eq!(lines[5]["task"], 1, "the window is put down to the task that was working");
    }

    #[test]
    fn logging_never_waits_on_the_disk() {
        let dir = temp("fast");
        let m = Memory::open(&dir);
        let t = std::time::Instant::now();
        for i in 0..2000 {
            m.event(&json!({ "type": "step", "id": 1, "command": format!("python3 -m use_linux step-{i}") }));
        }
        let took = t.elapsed();
        eprintln!("2000 events were handed to the journal in {took:?}");
        assert!(took < Duration::from_millis(200), "2000 events took {took:?} to hand over");
        assert_eq!(journal(&m).len(), 2000);
    }

    #[test]
    fn an_app_opened_by_a_task_is_linked_to_it_and_a_closed_window_is_no_longer_offered() {
        let dir = temp("graph");
        let m = Memory::open(&dir);
        m.window(&WindowChange::Present(win(5, "org.gnome.Nautilus", "Home")));
        m.event(&list(&[(1, "Open the calculator", "working")], &[1]));
        m.event(&json!({ "type": "step", "id": 1, "command": "python3 -m use_linux do 'ready org.gnome.Calculator'" }));
        m.window(&WindowChange::Opened(win(9, "gnome-calculator", "Calculator")));
        m.event(&list(&[(1, "Open the calculator", "done")], &[]));
        let g = m.graph();
        let task = format!("task:{}:1", m.session);
        assert!(g.edges.iter().any(|e| e.from == task && e.rel == "opened" && e.to == "window:9"), "{:?}", g.edges);
        assert!(g.edges.iter().any(|e| e.from == task && e.rel == "used" && e.to == "app:gnome-calculator"));
        assert!(g.edges.iter().any(|e| e.from == "window:9" && e.rel == "of" && e.to == "app:gnome-calculator"));
        let s = m.summary();
        assert!(s[0].starts_with("task \"Open the calculator\" (done), opened window \"Calculator\""), "{s:?}");
        assert!(s[1].starts_with("window \"Calculator\" (gnome-calculator), opened by task \"Open the calculator\", opened "), "{s:?}");
        assert!(s.last().unwrap().contains("open since before Steer started"), "a window of unknown age ranks last: {s:?}");

        m.event(&list(&[(1, "Open the calculator", "done"), (2, "Close the Calculator window", "working")], &[2]));
        m.event(&json!({ "type": "step", "id": 2, "command": "python3 -m use_linux do 'close 9'" }));
        m.window(&WindowChange::Closed(win(9, "gnome-calculator", "Calculator")));
        assert!(m.graph().edges.iter().any(|e| e.from == format!("task:{}:2", m.session) && e.rel == "closed" && e.to == "window:9"));
        let s = m.summary();
        assert!(!s.iter().any(|l| l.starts_with("window \"Calculator\"")), "a closed window is not offered: {s:?}");
        assert!(s.iter().any(|l| l.contains("since closed")), "the task still says what it opened: {s:?}");
    }

    #[test]
    fn the_graph_carries_over_a_restart_with_its_windows_gone() {
        let dir = temp("restart");
        {
            let m = Memory::open(&dir);
            m.event(&list(&[(1, "Open the calculator", "working")], &[1]));
            m.window(&WindowChange::Opened(win(9, "gnome-calculator", "Calculator")));
            m.window(&WindowChange::Present(win(4, "firefox", "News")));
            m.flush();
        }
        std::thread::sleep(Duration::from_millis(5));
        let m = Memory::open(&dir);
        let g = m.graph();
        assert!(g.nodes.iter().any(|n| n.kind == Kind::Task && n.name == "Open the calculator"), "the task is still known");
        assert!(g.nodes.iter().filter(|n| n.kind == Kind::Window).all(|n| n.gone || n.session == m.session), "windows from the last session load gone");
        let s = m.summary();
        assert!(s.iter().any(|l| l.contains("in an earlier session")), "{s:?}");
        assert!(!s.iter().any(|l| l.starts_with("window")), "{s:?}");
        // The calculator still open after the restart is seen again as present.
        m.window(&WindowChange::Present(win(9, "gnome-calculator", "Calculator")));
        assert!(m.summary().iter().any(|l| l.starts_with("window \"Calculator\"")));
    }

    #[test]
    fn the_summary_fits_a_reading() {
        let dir = temp("summary");
        let m = Memory::open(&dir);
        for i in 0..60u32 {
            m.event(&list(&[(i, &format!("Open the report number {i} from the shared drive"), "done")], &[]));
            m.window(&WindowChange::Opened(win(100 + i, "libreoffice-writer", &format!("report {i}.odt - LibreOffice Writer"))));
        }
        let s = m.summary();
        assert_eq!(s.len(), SUMMARY_LINES);
        let size: usize = s.iter().map(|l| l.len()).sum();
        assert!(size < 2000, "the summary is {size} characters");
    }

    #[test]
    fn commands_name_the_apps_pages_and_files_they_open() {
        assert_eq!(named_in("python3 -m use_linux do 'ready org.gnome.Calculator\nclick 3 4'"), vec![(Kind::App, "org.gnome.Calculator".into())]);
        assert_eq!(named_in(r#"python3 -m use_linux open "https://example.com/a""#), vec![(Kind::Page, "https://example.com/a".into())]);
        assert_eq!(named_in(r#"python3 -m use_linux open "/home/a/budget.ods""#), vec![(Kind::File, "/home/a/budget.ods".into())]);
        assert!(named_in("python3 -m use_linux state").is_empty());
    }

    #[test]
    fn a_piece_reaches_only_requests_about_the_same_thing_in_a_later_session() {
        let dir = temp("knowledge");
        {
            let m = Memory::open(&dir);
            m.remember("budget spreadsheet", "The budget spreadsheet Aaron means is ~/Documents/budget-march.ods.", Some((1, "Open the budget spreadsheet")));
            m.remember("calculator", "Open the calculator in Advanced mode.", None);
            m.remember("calculator", "Open the calculator in advanced mode", None);
            m.flush();
        }
        let m = Memory::open(&dir);
        assert_eq!(m.knowledge().records.len(), 2, "a repeat only renews a piece");
        let mut k = Knowledge::default();
        k.add("teaching", "calculator", "Whenever Aaron opens the calculator, switch it to advanced mode.", "", "s", 1_000);
        k.add("teaching", "calculator", "Whenever the calculator is opened, switch it to advanced mode.", "", "s", 1_200);
        assert_eq!(k.records.len(), 1, "the same saying read twice is one piece");
        k.add("teaching", "calculator", "Use the dark theme in the calculator.", "", "s", 100_000);
        assert_eq!(k.records.len(), 2, "a later piece about the same thing is its own");
        assert_eq!(m.knowledge().records[0].kind, "correction");
        assert_eq!(m.knowledge().records[0].request, "Open the budget spreadsheet");
        assert_eq!(m.for_request(1, "Open my budget spreadsheets").len(), 1);
        assert!(m.for_request(2, "Email the budget to Sam").is_empty(), "a request about something else gets nothing");
        assert!(m.for_request(3, "Open the calendar").is_empty());
        let calc = m.for_request(4, "open the calculator");
        assert_eq!(calc, ["about calculator: Open the calculator in advanced mode"]);
        assert!(journal(&m).iter().any(|l| l["type"] == "applied" && l["task"] == 4));
        assert!(m.recall("calculator").contains("advanced mode"));
        assert!(m.forget(2).is_some());
        assert!(m.for_request(5, "open the calculator").is_empty(), "a forgotten piece is gone");
    }

    #[test]
    fn a_plain_reading_is_asked_exactly_as_before() {
        let things = vec!["window \"Calculator\" (gnome-calculator), 3 s ago".to_string()];
        let k = Knowledge::default();
        assert_eq!(reading_context("add a task to check the weather in Boston", &things, &k, None), None);
        let c = reading_context("okay close it now", &things, &k, None).unwrap();
        assert_eq!(c["memory"][0], things[0]);
        let mut k = Knowledge::default();
        k.add("teaching", "notes", "Aaron's notes are in Obsidian.", "", "s", 1);
        let c = reading_context("actually my notes moved to Logseq", &[], &k, None).unwrap();
        assert_eq!(c["remembered"][0]["number"], 1, "a piece about a thing named is shown, so it can be changed");
        assert!(reading_context("what do you know", &[], &k, None).unwrap()["remembered"].is_array());
    }

    #[test]
    fn journals_past_the_kept_number_are_removed() {
        let dir = temp("prune").join("journal");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..35 {
            std::fs::write(dir.join(format!("2026-01-{i:02}.jsonl")), "").unwrap();
        }
        prune_journals(&dir, JOURNALS_KEPT);
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left.len(), JOURNALS_KEPT);
        assert_eq!(left[0], "2026-01-05.jsonl");
    }

    #[test]
    fn only_the_first_utterance_after_steers_question_answers_it() {
        let m = Memory::open(&temp("answer"));
        assert_eq!(m.answer(false), None, "nothing was asked");
        m.asked("Which window should I close, the calculator or the text editor?");
        let id = m.answer(false).expect("the next utterance answers");
        assert!(id > 1_000_000);
        assert_eq!(m.answer(false), None, "the question is answered once");
        assert!(m.answer(true).is_some_and(|next| next < id), "go ahead is read whole without a question");
    }

    #[test]
    fn session_names_are_dates() {
        assert_eq!(session_name(1_797_334_494_123), "2026-12-15T11-34-54-123");
    }
}
