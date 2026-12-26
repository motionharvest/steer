//! Steer's computer-use worker. It keeps the task list and works several of
//! its tasks at once, each with the model and the effort that fit its size
//! (`size.rs`), which runs as `claude -p` on the Claude plan and works the
//! desktop through use-linux's shell commands. A model that is not Claude's
//! runs as `codex exec` instead.
//!
//! Every task starts its own agent when it is added, up to [`Options::parallel`]
//! working at once (`STEER_PARALLEL`, 3 by default); a task past the cap waits
//! and starts when one ends. Nothing predicts which tasks need the screen. The
//! screen is a lock taken in the gate: a desktop command holds it for that one
//! command, so tasks that drive the desktop take turns between steps, and a
//! task that never runs one never waits for it.
//!
//! Each run can be steered between steps. The agent runs in the `gate` folder,
//! so its `python3 -m use_linux` passes through Steer's gate (gate/use_linux),
//! and each run has its own gate files. A skip, a switch or a new instruction
//! first closes that run's gate, so its agent's next command is refused, then
//! waits for its own command already running to end, and only then stops that
//! agent. The other runs go on. A new instruction resumes the same
//! session with the instruction added, so the agent keeps what it has seen.
//!
//! An agent starts ready to act. The worker looks at the desktop while it
//! starts up, and the brief it then hands over (brief.rs) holds the tool's guide,
//! the open windows and the installed apps. The task ends with the agent's last
//! word, not when it has exited.
//!
//! While a task still waits for the user to finish talking, its agent is
//! already started ([`Worker::ahead`]): it reads its brief and decides what to
//! do first, and is held there, before it has done anything. When the task then
//! starts with the same words, that agent goes on. When anything was said or
//! changed meanwhile it is ended, and a new one starts as if it had never been.
//!
//! Controls, the methods of [`Worker`], mirror the intent layer's changes:
//!   add(texts)       put tasks at the end of the list
//!   skip(id?)        drop a task, the current one when no id is given
//!   go(id)           start this task now; at the cap it takes the slot of the
//!                    most recently started task, which goes back to waiting
//!   instruct(text, id?) add an instruction to a task, the current one when no id
//!                    is given (a new task when idle); a waiting task keeps it for
//!                    when it starts
//!   move_to(id, to)  put a task next (before the first waiting one), first or last
//!   retitle(id, text) reword a task that has not started yet
//!   stop()           stop every agent and end
//!
//! Several quick actions of one kind on the screen, such as closing five
//! windows, go to one agent ([`Inner::batch`]). It is started for the first of
//! them and told of the rest, and after each it runs the gate's own command
//! `done <id>`, which crosses that one out while it goes on. The others show as
//! working and take no slot. When their agent ends or is stopped, those not
//! crossed out wait again, and are done like any other task.
//!
//! The current task is the most recently started working one, so "this" and
//! "it" name one task while several work.
//!
//! Controls run one at a time, in the order they came, on the worker's own
//! thread. Each returns a [`Pending`] that a caller may wait on.
//!
//! Events, each with `type` and `at` (milliseconds since the epoch), come out
//! of the receiver [`Worker::new`] returns; see [`Event`].

use crate::brief;
use crate::quiet::Quiet;
use crate::still::Presence;
use crate::intent::Place;
use crate::handback::{steady, Cleared, Review};
use crate::judge::{self, Ended, Judge};
use crate::size::{self, Size};
use crate::tidy::{self, Tidy};
use regex::Regex;
use crate::whole::{self, Whole};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Codex's service tier for every turn.
pub const TIER: &str = "fast";
/// How many utterances, and how far back, an agent is shown of what was said.
const HEARD: usize = 8;
const HEARD_FOR: Duration = Duration::from_secs(180);
/// How many other tasks an agent is shown.
const OTHERS: usize = 5;
/// The most quick actions one agent is given at once.
const BATCH: usize = 12;
/// How often an agent with several of them is looked at for one that is done.
const MARKS_EVERY: Duration = Duration::from_millis(100);
/// How long an agent that has finished its turn may take to exit by itself.
const EXIT_GRACE: Duration = Duration::from_secs(10);
/// As in use-linux drive: the longest of its nine test tasks took 17 on Terra.
/// Real work on a project takes far more, so these only end a run that is lost.
pub const MAX_COMMANDS: u32 = 400;
pub const TIMEOUT: Duration = Duration::from_secs(3600);
/// How often an agent that ended too early is sent back before the user is told.
const SENT_BACK: u32 = 2;
/// How long words such as "think hard about this" wait for the request they are about.
const WISH_FOR: Duration = Duration::from_secs(10);

/// The folder the agent runs in, so `python3 -m use_linux` finds the gate.
pub fn gate_folder() -> PathBuf {
    std::env::var_os("STEER_GATE_FOLDER")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("gate"))
}

/// The real use-linux tool's folder.
pub fn tool_dir() -> PathBuf {
    std::env::var_os("STEER_USE_LINUX_DIR").map(PathBuf::from).unwrap_or_else(|| {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        home.join("lab").join("screen-prompt-3").join("use-linux")
    })
}

/// How long a task waiting on its question waits after new words before its
/// agent hears them, so a reading that instructs it goes first.
const RECHECK_AFTER: Duration = Duration::from_millis(2500);

/// How long after a window changed a waiting task looks at it: a sign-in goes
/// through several pages.
const LOOK_AFTER: Duration = Duration::from_secs(3);
/// A request of more words than this is not said back with a question or a fault.
const SAID_BACK: usize = 8;

/// How long an agent's command waits at the gate for the user before the agent
/// is stopped, to start again once they are quiet and still. Most waits are
/// one quiet time and end sooner. Codex would sit out a longer one, but the
/// agent would hold a slot, and its run's time would go on counting.
const PATIENCE: Duration = Duration::from_secs(8);

/// Leaves words in a run's gate, which hands them to its agent with the
/// result of its next command.
fn hand_over(gate: &Path, text: &str) {
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(gate.join("heard")) {
        let _ = writeln!(f, "{}", text.replace('\n', " "));
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    #[default]
    Waiting,
    Working,
    Done,
    /// It needs the user.
    Held,
    Stuck,
    Skipped,
    /// Set aside by the user, until they resume it. Told as "stopped", the
    /// menu's own word; what was kept before then says "frozen".
    #[serde(rename = "stopped", alias = "frozen")]
    Frozen,
}

/// How a task's run ended, read from the agent's last line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub status: Status,
    pub detail: String,
    /// The task found out something the user asked for, in `detail`.
    pub answer: bool,
}

pub fn result_of(report: &str) -> Outcome {
    static LINE: OnceLock<Regex> = OnceLock::new();
    static EDGES: OnceLock<Regex> = OnceLock::new();
    let line = LINE.get_or_init(|| Regex::new(r"(?im)^\W*RESULT:\s*(answer|done|held|stuck)\b[\s:.-]*(.*)$").unwrap());
    let Some(found) = line.captures_iter(report).last() else {
        // An agent that asks something in place of a result waits for the user.
        return match report.lines().map(str::trim).rev().find(|l| l.ends_with('?')) {
            Some(question) => Outcome { status: Status::Held, detail: question.trim_end_matches('?').to_string() + "?", answer: false },
            None => Outcome { status: Status::Stuck, detail: "it gave no result".into(), answer: false },
        };
    };
    let kind = found[1].to_lowercase();
    let status = match kind.as_str() {
        "answer" | "done" => Status::Done,
        "held" => Status::Held,
        _ => Status::Stuck,
    };
    let edges = EDGES.get_or_init(|| Regex::new(r"^[\s*_`]+|[\s*_`.]+$").unwrap());
    let mut detail = edges.replace_all(&found[2], "").into_owned();
    // An agent that gave its words above a bare result line still gave them.
    if status == Status::Done && detail.is_empty() {
        detail = spoken(&report[..found.get(0).unwrap().start()]);
    }
    Outcome { status, answer: kind == "answer", detail }
}

/// An agent's words made fit to say aloud: its lessons, account lines and markdown left out,
/// its lines and paragraphs run together.
fn spoken(text: &str) -> String {
    static MARKS: OnceLock<Regex> = OnceLock::new();
    let marks = MARKS.get_or_init(|| Regex::new(r"\*\*|__|`|^\s*(?:[-*•]|\d+\.|#+)\s+").unwrap());
    let lines: Vec<String> = text
        .lines()
        .map(|l| marks.replace_all(l.trim(), "").trim().to_string())
        .filter(|l| !l.is_empty() && !["LESSON:", "ACCOUNT:"].iter().any(|k| l.to_uppercase().starts_with(k)))
        .collect();
    let joined = lines.iter().map(|l| if l.ends_with(['.', '!', '?', ':', ',']) { l.clone() } else { format!("{l}.") }).collect::<Vec<_>>().join(" ");
    joined.trim_end_matches('.').to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Task {
    pub id: u32,
    pub text: String,
    pub status: Status,
    pub instructions: Vec<String>,
    /// How large it is, once that is known, and so which model does it.
    pub size: Option<Size>,
    /// The person said so themselves, so no reading changes it.
    #[serde(skip)]
    wished: bool,
    /// How large the topic is that it was started with, when it was.
    #[serde(skip)]
    whole: Option<Size>,
    /// The folder of its own that holds what it opened and its temporary files.
    #[serde(skip)]
    own: Option<PathBuf>,
    /// The task whose agent does this one too, while it does.
    #[serde(skip)]
    batch: Option<u32>,
    /// What it waits for, or why it stopped, in its agent's words.
    #[serde(skip)]
    pub detail: String,
    /// False while the person may still be talking about it; it starts once
    /// it is ready (see `ready.rs`).
    #[serde(skip)]
    pub ready: bool,
    /// Its agent's session, once that session holds the request.
    #[serde(skip)]
    pub thread_id: Option<String>,
    /// What that session has been told, so a later start tells it the rest.
    #[serde(skip)]
    told: Told,
    /// The task that must end first: the step before it in the same request.
    #[serde(skip)]
    pub after: Option<u32>,
    /// The question its agent is waiting on, when it waits on one.
    #[serde(skip)]
    asked: Option<String>,
    /// What the user said while it waited on that question, or rested, for its agent.
    #[serde(skip)]
    heard_since: Vec<String>,
    /// The windows that opened or changed while it waited on that question, by
    /// what stays the same of each, and those not looked at yet.
    #[serde(skip)]
    windows: (HashSet<String>, Vec<String>),
    /// Those that show the user has done what it waits for.
    #[serde(skip)]
    seen: Vec<String>,
    /// The commands its agents ran and the files they changed, over all its runs.
    #[serde(skip)]
    did: Vec<String>,
    /// What its agent left undone when it said it was finished, and how often.
    #[serde(skip)]
    left: Option<String>,
    #[serde(skip)]
    sent_back: u32,
    /// What a frozen task was when it was frozen.
    #[serde(skip)]
    was: Option<Status>,
    /// Its agent was stopped because the user was there, and has not started again.
    #[serde(skip)]
    rested: bool,
    /// The command cut short as it was stopped, and how far that had come,
    /// since a stopped agent never hears its last command's answer.
    #[serde(skip)]
    cut: Option<String>,
    /// It came back after a restart, and its agent has not started since.
    #[serde(skip)]
    closed: bool,
    /// The command that ran as Steer closed.
    #[serde(skip)]
    doing: Option<String>,
}

impl Task {
    /// Whether it waits for its first start, and is not ready for it.
    fn new(&self) -> bool {
        self.status == Status::Waiting && !self.ready && !self.rested && !self.closed && self.thread_id.is_none() && self.did.is_empty() && self.asked.is_none()
    }
}

/// A task as it is kept across a restart (see `keep.rs`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    pub id: u32,
    pub text: String,
    pub status: Status,
    instructions: Vec<String>,
    size: Option<Size>,
    wished: bool,
    whole: Option<Size>,
    detail: String,
    thread_id: Option<String>,
    told: Told,
    after: Option<u32>,
    asked: Option<String>,
    heard_since: Vec<String>,
    did: Vec<String>,
    left: Option<String>,
    sent_back: u32,
    was: Option<Status>,
    closed: bool,
    doing: Option<String>,
    listed: bool,
    own: Option<PathBuf>,
}

impl Kept {
    /// Whether it was running or waiting, and so comes back paused.
    pub fn unfinished(&self) -> bool {
        matches!(self.status, Status::Working | Status::Waiting)
    }

    /// Its agent's session, when it has one.
    pub fn thread(&self) -> Option<&str> {
        self.thread_id.as_deref()
    }

    /// The task as it comes back: nothing works, and what did is set aside.
    fn back(self) -> Task {
        let unfinished = self.unfinished();
        let (status, was) = if unfinished { (Status::Frozen, Some(Status::Waiting)) } else { (self.status, self.was) };
        // One with a session was under way, unless it was held, stuck or set aside.
        let closed = self.closed || (unfinished && self.thread_id.is_some());
        Task {
            id: self.id,
            text: self.text,
            status,
            instructions: self.instructions,
            size: self.size,
            wished: self.wished,
            whole: self.whole,
            own: self.own,
            batch: None,
            detail: self.detail,
            ready: true,
            thread_id: self.thread_id,
            told: self.told,
            after: self.after,
            asked: self.asked,
            heard_since: self.heard_since,
            windows: Default::default(),
            seen: vec![],
            did: self.did,
            left: self.left,
            sent_back: self.sent_back,
            was,
            rested: false,
            cut: None,
            closed,
            doing: self.doing,
        }
    }
}

impl Task {
    /// Keeps the session of an agent that has ended, with what it was told. An
    /// agent stopped before it took in its brief leaves nothing behind: a
    /// fresh one starts over, and a resumed session is told the same again.
    fn remember(&mut self, run: &RunState) {
        self.did = run.did.clone();
        if run.took_in {
            self.thread_id = run.thread_id.clone();
            self.told = run.given.clone();
        }
    }

    /// Gives back what a start took for its agent's brief, when Codex would
    /// not run that agent and another is told the same.
    fn give_back(&mut self, was: Task) {
        self.heard_since.splice(0..0, was.heard_since);
        self.seen = was.seen;
        (self.left, self.rested, self.cut, self.closed, self.doing) = (was.left, was.rested, was.cut, was.closed, was.doing);
    }

    fn wish(&mut self, size: Size) {
        (self.size, self.wished) = (Some(size), true);
    }
}

/// The request and how many of the instructions an agent's session holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Told {
    text: String,
    instructions: usize,
}

/// Words that carry no detail of a request, and the empty word.
pub const SMALL: [&str; 25] = [
    "", "a", "an", "the", "my", "your", "to", "of", "for", "in", "on", "at", "up", "and", "or", "please", "it", "that", "this", "with", "from", "is", "me", "some", "by",
];

/// True when `new` asks for something `old` does not say: a word that is not
/// in `old` and carries meaning. "Open my email" adds nothing to "Open email".
pub fn says_more(old: &str, new: &str) -> bool {
    let words = |t: &str| t.to_lowercase().split(|c: char| !c.is_alphanumeric()).map(str::to_string).collect::<Vec<_>>();
    let had = words(old);
    words(new).iter().any(|w| !SMALL.contains(&w.as_str()) && !had.contains(w))
}

/// The command that starts the agent for a size: `claude` or `codex`, by its model.
pub fn agent_command(thread_id: Option<&str>, size: Size) -> Vec<String> {
    if size::claude(&size.model()) { claude_command(thread_id, size) } else { codex_command(thread_id, size) }
}

/// Lets an agent do as it likes, as Steer's own agents may.
const CLAUDE_FREE: &str = "--dangerously-skip-permissions";
const CODEX_FREE: &str = "--dangerously-bypass-approvals-and-sandbox";
const CLAUDE_TOOLS: &str = "Bash,Read,Edit,Write,WebSearch,WebFetch";
const CLAUDE_SYSTEM: &str = "You are Steer's agent. You carry out one request on a person's computer through its shell, as the first message says. To look at a picture, such as a screenshot, use Read on its file.";

/// The Claude command for a fresh task, or for resuming its session. It takes
/// its brief as a message on its input, for which it waits.
///
/// The user's own Claude settings are left out: their instructions are for
/// other work, and their hooks would speak each answer aloud a second time.
pub fn claude_command(thread_id: Option<&str>, size: Size) -> Vec<String> {
    claude_with(thread_id, size, &crate::tools::on())
}

/// The same, with these tool servers and no others.
fn claude_with(thread_id: Option<&str>, size: Size, servers: &[crate::tools::Server]) -> Vec<String> {
    let model = size.model();
    let system = format!("{CLAUDE_SYSTEM} {}", crate::doing::ASKED);
    let (system, given) = match servers.is_empty() {
        true => (system, None),
        false => (format!("{system}\n\n{}", crate::tools::told(servers)), Some(crate::tools::for_claude(servers))),
    };
    let mut cmd = vec!["claude", "-p", "--model", &model, "--effort", size.effort(), "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"];
    cmd.extend([CLAUDE_FREE, "--tools", CLAUDE_TOOLS, "--system-prompt", &system, "--setting-sources", ""]);
    // None but the servers added in Steer's own settings.
    cmd.extend(given.iter().flat_map(|g| ["--mcp-config", g.as_str()]));
    cmd.push("--strict-mcp-config");
    cmd.extend(thread_id.into_iter().flat_map(|t| ["--resume", t]));
    cmd.into_iter().map(str::to_string).collect()
}

/// The same command with the agent held before the first thing it does, for as
/// long as its gate folder has the file `ahead`. `None` for one that cannot be.
///
/// Two things it may read meanwhile, which change nothing: the picture in its
/// brief and the `decomp` skill.
///
/// Claude lets an act go on when its hook runs out of time, so the hook ends
/// well before that and refuses the act; the next one is held again.
pub fn held_back(mut command: Vec<String>) -> Option<Vec<String>> {
    if command[0] != "claude" {
        return None;
    }
    let wait = "case \"$(cat)\" in *'\"tool_name\":\"Read\"'*'\"file_path\":\"'\"$STEER_OWN\"'/tmp/front.png\"'* | *'\"tool_name\":\"Read\"'*'/skills/decomp/SKILL.md\"'*) exit 0;; esac; n=0; while [ -e \"$STEER_GATE_DIR/ahead\" ]; do n=$((n+1)); [ $n -gt ${STEER_HOLD:-6000} ] && { echo 'The user is not done talking yet. Try the same again.' >&2; exit 2; }; sleep 0.05; done";
    let hook = json!({ "PreToolUse": [{ "hooks": [{ "type": "command", "command": wait, "timeout": 600 }] }] });
    match command.iter().position(|a| a == "--settings") {
        Some(at) => {
            let mut settings: Value = serde_json::from_str(&command[at + 1]).ok()?;
            settings["hooks"] = hook;
            command[at + 1] = settings.to_string();
        }
        None => command.extend(["--settings".to_string(), json!({ "hooks": hook }).to_string()]),
    }
    Some(command)
}

/// The same command in the agent's own sandbox, for samples with real agents:
/// it writes only in `folder`.
pub fn sandboxed(command: Vec<String>, folder: &Path) -> Vec<String> {
    let settings = json!({ "sandbox": { "enabled": true, "autoAllowBashIfSandboxed": true, "allowUnsandboxedCommands": false, "filesystem": { "allowWrite": [folder] } } }).to_string();
    let instead = |a: String| match a.as_str() {
        CLAUDE_FREE => ["--permission-mode", "dontAsk", "--allowedTools", "Bash,Read", "--settings", &settings].map(str::to_string).to_vec(),
        CODEX_FREE => ["-c", "sandbox_mode=\"workspace-write\""].map(str::to_string).to_vec(),
        _ => vec![a],
    };
    command.into_iter().flat_map(instead).collect()
}

/// The Codex command for a fresh task, or for resuming its session. The `-`
/// at its end has Codex read the brief from its input.
///
/// The user's own Codex settings are left out, since they start a computer-use
/// server of their own beside use-linux. The fast tier answers each turn in
/// about half the time.
/// A session goes on under another model than it began with, when its task's
/// size has changed.
pub fn codex_command(thread_id: Option<&str>, size: Size) -> Vec<String> {
    let mut cmd: Vec<String> = vec!["codex".into(), "exec".into()];
    if thread_id.is_some() {
        cmd.push("resume".into());
    }
    cmd.extend([
        CODEX_FREE.to_string(),
        "--ignore-user-config".into(),
        "-m".into(),
        size.model(),
        "-c".into(),
        format!("model_reasoning_effort={}", size.effort()),
        "-c".into(),
        format!("service_tier={TIER}"),
        // Codex may be given an API key, which its commands have no need to see.
        "-c".into(),
        format!("shell_environment_policy.exclude=[\"{}\",\"{}\"]", crate::keys::CODEX_VARIABLE, crate::tools::HIDDEN),
        "--skip-git-repo-check".into(),
        "--json".into(),
    ]);
    cmd.extend(crate::tools::for_codex(&crate::tools::on()).into_iter().flat_map(|s| ["-c".into(), s]));
    cmd.extend(thread_id.map(str::to_string));
    cmd.push("-".into());
    cmd
}

/// What the worker keeps of one agent run, filled from its event lines.
#[derive(Debug, Default)]
pub struct RunState {
    pub thread_id: Option<String>,
    pub commands: u32,
    pub report: String,
    pub error: Option<String>,
    /// The agent has given its last word. Codex takes about two seconds more
    /// to exit, which nothing waits for.
    pub ended: bool,
    /// The agent has answered, so its session holds the brief it was given.
    pub took_in: bool,
    given: Told,
    /// The commands run and the files changed for the task so far, in this run
    /// and before it.
    did: Vec<String>,
    /// What is left to do, when it said it was finished and was not.
    left: Option<String>,
    /// How it can go on by itself, when it handed the task back.
    next: Option<String>,
    exited: bool,
    /// The command under way.
    doing: Option<String>,
    /// What it is doing in words, until that is told, and whether it has ever
    /// used words of its own, which are better than any made here.
    says: Option<String>,
    spoke: bool,
    /// Claude's uses of its tools that have not answered yet, by their ids:
    /// whether each is a command, and what to keep of it.
    asked: HashMap<String, (bool, String)>,
    /// It goes on in a session from before a restart, which may be gone.
    reopened: bool,
}

impl RunState {
    /// A command has ended: what it answered is kept beside it.
    fn answered(&mut self, command: &str, output: &str, code: Option<i64>) {
        self.commands += 1;
        self.doing = None;
        let came = judge::came(output, code);
        if let Some(did) = self.did.iter_mut().rev().find(|d| *d == command).filter(|_| !came.is_empty()) {
            did.push_str(judge::CAME);
            did.push_str(&came);
        }
    }
}

/// The tasks an agent has crossed out itself, each with what it changed, from
/// the gate's `done` command. A line still being written is left for later.
fn marks(gate: &Path) -> Vec<(u32, String)> {
    let text = std::fs::read_to_string(gate.join("done")).unwrap_or_default();
    text.split_inclusive('\n').filter(|l| l.ends_with('\n')).filter_map(|l| l.trim().split_once('\t')).filter_map(|(id, what)| Some((id.parse().ok()?, what.trim().trim_end_matches('.').to_string()))).collect()
}

impl RunState {
    /// Words made here are only for an agent that gives none itself.
    fn is_doing(&mut self, (text, own): (String, bool)) {
        if own || !self.spoke {
            self.says = Some(text);
            self.spoke |= own;
        }
    }
}

/// Reads one line of what an agent prints, Claude or Codex. Returns the command
/// when it starts one.
pub fn read_agent(event: &Value, run: &mut RunState) -> Option<String> {
    match event["type"].as_str() {
        Some("system" | "assistant" | "user" | "result") => read_claude(event, run),
        _ => read_codex(event, run),
    }
}

/// Reads one line of `claude -p --output-format stream-json`.
fn read_claude(event: &Value, run: &mut RunState) -> Option<String> {
    // Only what the agent itself does counts, not what a helper of its does.
    if event["parent_tool_use_id"].is_string() {
        return None;
    }
    let mut started = None;
    match event["type"].as_str()? {
        "system" if event["subtype"] == "init" => run.thread_id = event["session_id"].as_str().map(str::to_string),
        "assistant" => {
            run.took_in = true;
            for part in event["message"]["content"].as_array().into_iter().flatten() {
                let (input, id) = (&part["input"], part["id"].as_str().unwrap_or_default().to_string());
                match (part["type"].as_str(), part["name"].as_str()) {
                    (Some("text"), _) => run.report = part["text"].as_str().unwrap_or_default().to_string(),
                    (Some("tool_use"), Some("Bash")) => {
                        run.is_doing(crate::doing::of("Bash", input));
                        let command = input["command"].as_str().unwrap_or_default().to_string();
                        run.did.push(command.clone());
                        run.doing = Some(command.clone());
                        run.asked.insert(id, (true, command.clone()));
                        started = Some(command);
                    }
                    (Some("tool_use"), Some(tool)) => {
                        run.is_doing(crate::doing::of(tool, input));
                        let how = match tool {
                            "Edit" => "edited",
                            "Write" => "wrote",
                            "Read" => "read",
                            t if t.starts_with("mcp__") => {
                                let args: String = input.to_string().chars().take(200).collect();
                                run.asked.insert(id, (false, format!("used {} with {args}", t[5..].replacen("__", ": ", 1))));
                                continue;
                            }
                            _ => "looked up",
                        };
                        let what = ["file_path", "query", "url"].iter().find_map(|k| input[*k].as_str()).unwrap_or_default();
                        run.asked.insert(id, (false, format!("{how} {what}")));
                    }
                    _ => {}
                }
            }
        }
        "user" => {
            for part in event["message"]["content"].as_array().into_iter().flatten() {
                let Some((command, what)) = part["tool_use_id"].as_str().and_then(|id| run.asked.remove(id)) else { continue };
                let failed = part["is_error"] == true;
                if !command {
                    // What it did with another tool is no command, but it is work done.
                    if !failed {
                        run.did.push(what);
                    }
                    continue;
                }
                let said = match &part["content"] {
                    Value::String(s) => s.clone(),
                    parts => parts.as_array().into_iter().flatten().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
                };
                run.answered(&what, &said, failed.then_some(1));
            }
        }
        // A session that is not there any more fails before the agent took
        // anything in; its exit then says so.
        "result" if event["is_error"] == true && !run.took_in && event["num_turns"] == 0 => {}
        "result" => {
            run.ended = true;
            if event["is_error"] == true {
                let said = event["result"].as_str().filter(|r| !r.is_empty()).or(event["errors"][0].as_str());
                run.error = Some(said.unwrap_or("the turn failed").to_string());
            }
        }
        _ => {}
    }
    started
}

/// Reads one line of `codex exec --json`. Returns the command when the agent
/// starts one.
pub fn read_codex(event: &Value, run: &mut RunState) -> Option<String> {
    let item = event.get("item").cloned().unwrap_or(Value::Null);
    let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
    let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    // A warning, such as that the session began with another model, comes as an
    // item before the turn does.
    run.took_in |= kind.starts_with("item.") && item_type != "error";
    match (kind, item_type) {
        ("thread.started", _) => run.thread_id = event.get("thread_id").and_then(Value::as_str).map(str::to_string),
        ("item.started", "command_execution") => {
            run.did.push(text(&item, "command"));
            run.doing = run.did.last().cloned();
            run.is_doing((crate::doing::command(&text(&item, "command")).into(), false));
            return run.did.last().cloned();
        }
        ("item.completed", "command_execution") => {
            run.answered(&text(&item, "command"), &text(&item, "aggregated_output"), item["exit_code"].as_i64());
        }
        ("item.started", "mcp_tool_call") => run.is_doing((crate::doing::using(&text(&item, "server")), false)),
        ("item.completed", "mcp_tool_call") if item["status"] == "completed" => {
            let args: String = item["arguments"].to_string().chars().take(200).collect();
            run.did.push(format!("used {}: {} with {args}", text(&item, "server"), text(&item, "tool")));
        }
        // An edit made with Codex's patch tool is no command, but it is work done.
        ("item.completed", "file_change") if item["status"] == "completed" => {
            for c in item["changes"].as_array().into_iter().flatten() {
                let how = match c["kind"].as_str() {
                    Some("add") => "added",
                    Some("delete") => "deleted",
                    _ => "edited",
                };
                run.did.push(format!("{how} {}", text(c, "path")));
            }
        }
        ("item.completed", "agent_message") => run.report = text(&item, "text"),
        ("turn.completed", _) => run.ended = true,
        ("turn.failed", _) => {
            run.ended = true;
            let msg = event.get("error").map(|e| text(e, "message")).unwrap_or_default();
            run.error = Some(if msg.is_empty() { "the turn failed".into() } else { msg });
        }
        _ => {}
    }
    None
}

/// What the worker posts.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    /// After every change. `working` holds every working task, oldest start
    /// first; `current` is the most recently started of them.
    List { tasks: Vec<Task>, working: Vec<u32>, current: Option<u32>, at: u64 },
    /// The agent started a command.
    Step { id: u32, command: String, at: u64 },
    /// What its agent is doing now, in plain words (see `doing.rs`).
    Doing { id: u32, text: String, at: u64 },
    /// A short line for the user; kind is done, held or stuck. `answer` is
    /// true when a finished task found out something the user asked for.
    Message { kind: Status, id: u32, text: String, answer: bool, at: u64 },
    /// Something the agent learned for later agents, from a `LESSON:` line.
    Learned { id: u32, about: String, text: String, at: u64 },
    /// Which mailbox a name or a time of day means, as the user told the
    /// agent, from an `ACCOUNT:` line (see [`crate::accounts`]).
    Account { id: u32, called: String, account: String, at: u64 },
    /// A window the task opened for its work and that could not be closed.
    Left { id: u32, text: String, at: u64 },
    Error { message: String, at: u64 },
}

fn bare(text: &str) -> &str {
    text.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '!' | '?'))
}

fn say(status: Status, task: &Task, detail: &str) -> String {
    let t = bare(&task.text);
    match status {
        // Older workers may give only a status. Never read an instruction back as a result.
        Status::Done if !detail.is_empty() => format!("{}.", bare(detail)),
        Status::Done => "I've taken care of that.".into(),
        // A question is said as it is drawn on the screen, and nothing more.
        Status::Held if detail.ends_with('?') => detail.to_string(),
        Status::Held | Status::Stuck if !detail.is_empty() && t.split_whitespace().count() > SAID_BACK => {
            let mut c = bare(detail).chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default() + "."
        }
        Status::Held => format!("I need you for {t}: {}.", if detail.is_empty() { "a step waits for you" } else { detail }),
        _ => format!("I'm stuck on {t}: {}.", if detail.is_empty() { "I could not finish" } else { detail }),
    }
}

/// Builds the agent's command line from the session to resume, if any. The
/// agent reads its brief from its input.
pub type AgentCommand = Box<dyn Fn(Option<&str>, Size) -> Vec<String> + Send>;

/// Gives what Steer's memory holds for a task, by its id and request, when
/// its agent starts.
pub type Recall = Arc<dyn Fn(u32, &str) -> brief::Remembered + Send + Sync>;

/// The lessons an agent's last message names: `LESSON: <thing>: <text>` lines.
pub fn lessons(report: &str) -> Vec<(String, String)> {
    static LINE: OnceLock<Regex> = OnceLock::new();
    let line = LINE.get_or_init(|| Regex::new(r"(?im)^\W*LESSON:\s*([^:\n]+?)\s*:\s*(.+?)\s*$").unwrap());
    line.captures_iter(report).map(|c| (c[1].trim_matches(|ch: char| ch == '`' || ch == '*').to_string(), c[2].trim_end_matches(['`', '*']).to_string())).collect()
}

/// How many tasks work at once: `STEER_PARALLEL`, or 3.
pub fn parallel() -> usize {
    std::env::var("STEER_PARALLEL").ok().and_then(|v| v.trim().parse().ok()).filter(|n| *n > 0).unwrap_or(3)
}

pub struct Options {
    pub agent_command: AgentCommand,
    /// Makes of that command one that is held at its first act, or `None`.
    pub held_back: fn(Vec<String>) -> Option<Vec<String>>,
    pub tool_dir: PathBuf,
    /// Holds each run's own gate folder and the screen lock they share.
    pub gate_dir: PathBuf,
    pub gate_folder: PathBuf,
    pub max_commands: u32,
    pub timeout: Duration,
    /// The most tasks working at once.
    pub parallel: usize,
    /// Added to the environment of the agent and the tool.
    pub env: Vec<(String, String)>,
    /// What the memory holds for a task, put in its agent's brief.
    pub recall: Option<Recall>,
    /// Checks that a task said to be finished is; without it the agent's word stands.
    pub judge: Option<Judge>,
    /// Checks that a task handed back needs the user; without it they are asked.
    pub review: Option<Review>,
    /// Tells from the windows that the user has done what a task waits for.
    pub cleared: Option<Cleared>,
    /// Says what an ended task opened only for its work; without it nothing is closed.
    pub tidy: Option<Tidy>,
    /// The tasks of the last session, which come back with nothing working.
    pub kept: Vec<Kept>,
    /// Turn the real pointer orange while an agent drives input; off when no
    /// agent touches the desktop, as in a rehearsal.
    pub pointer: bool,
    /// Tasks start only once [`Worker::ready`] says so, not as they are added.
    pub wait_for_ready: bool,
    /// How long a command waits for the user before its agent rests.
    pub patience: Duration,
}

impl Default for Options {
    fn default() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let gate_dir = std::env::temp_dir().join(format!(
            "steer-gate-{}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst),
            now_ms()
        ));
        Options {
            agent_command: Box::new(agent_command),
            held_back,
            tool_dir: tool_dir(),
            gate_dir,
            gate_folder: gate_folder(),
            max_commands: MAX_COMMANDS,
            timeout: TIMEOUT,
            parallel: parallel(),
            env: vec![],
            recall: None,
            judge: None,
            review: None,
            cleared: None,
            tidy: None,
            kept: vec![],
            pointer: true,
            wait_for_ready: false,
            patience: PATIENCE,
        }
    }
}

/// A control's completion, to wait on when the caller needs it done.
pub struct Pending<T = ()>(Receiver<T>);

impl<T> Pending<T> {
    /// Blocks until the control has run. `None` when the worker has gone.
    pub fn wait(self) -> Option<T> {
        self.0.recv().ok()
    }
}

/// One agent run on one task, with its own gate.
struct Run {
    id: u64,
    task: u32,
    pgid: i32,
    gate: PathBuf,
    state: Arc<Mutex<RunState>>,
    interrupted: Arc<AtomicBool>,
    size: Size,
    /// The task as it was before this start.
    before: Box<Task>,
}

/// All that a task's agent was told as it was started ahead: when any of it
/// has changed, that agent is of no use.
#[derive(Debug, Clone, PartialEq)]
struct Known {
    text: String,
    instructions: Vec<String>,
    size: Size,
    /// When the user last said something.
    heard: Option<Instant>,
    others: Vec<(u32, String)>,
}

/// An agent started before its task may be, and held at its first act.
struct Ahead {
    known: Known,
    /// How it was started, which changes with the user's tool servers.
    argv: Vec<String>,
    run: u64,
    gate: PathBuf,
    child: std::process::Child,
    guard: Option<std::process::Child>,
}

impl Ahead {
    /// Ends it. It has done nothing, so nothing is left of it.
    fn end(mut self) {
        kill_group(self.child.id() as i32);
        let _ = self.child.wait();
        if let Some(mut g) = self.guard.take() {
            let _ = g.kill();
            let _ = g.wait();
        }
        let _ = std::fs::remove_dir_all(&self.gate);
    }
}

/// An agent set aside by a change of plan, still finishing its step.
struct Stopping {
    run: u64,
    task: u32,
    pgid: i32,
    state: Arc<Mutex<RunState>>,
}

struct Inner {
    tasks: Vec<Task>,
    /// The working tasks, oldest start first. The last is the current one.
    working: Vec<u32>,
    /// Those of them whose agents were stopped because they need the screen
    /// while the user is there. They keep their place, but take no slot.
    resting: Vec<u32>,
    runs: Vec<Run>,
    /// Agents a skip, go or instruction stopped, until each has ended. The
    /// list changes at once; only the same task's next start waits for its
    /// old agent, so the session it resumes is known.
    stopping: Vec<Stopping>,
    /// Working tasks whose start is held until their own stopped agent has
    /// ended.
    after: Vec<u32>,
    /// Tasks of a topic's whole list, which leave one place free.
    listed: HashSet<u32>,
    /// What the user said lately, oldest first, each with when it was heard;
    /// and the words being said now.
    heard: VecDeque<(Instant, String)>,
    saying: String,
    /// When the words being said now began.
    began: Option<Instant>,
    /// The tasks added last, and when.
    newest: (Vec<u32>, Option<Instant>),
    /// The size the user asked for, until the request it is about is read.
    wished: Option<(Instant, Size)>,
    stopped: bool,
    next_id: u32,
}

impl Inner {
    /// Whether a task may start now: there is a place, and one of a topic's
    /// list leaves the last one free.
    fn room(&self, id: u32, parallel: usize) -> bool {
        let lists = self.working.iter().filter(|t| self.listed.contains(t) && !self.resting.contains(t)).count();
        self.slots() < parallel && (!self.listed.contains(&id) || lists + 1 < parallel.max(2))
    }

    /// True when the task is ready and the step before it, if any, has ended:
    /// done, or skipped.
    fn free(&self, task: &Task) -> bool {
        task.ready && task.after.is_none_or(|a| self.tasks.iter().find(|t| t.id == a).is_none_or(|t| matches!(t.status, Status::Done | Status::Skipped)))
    }

    fn current(&self) -> Option<u32> {
        self.working.last().copied()
    }

    /// How many tasks take a slot.
    fn slots(&self) -> usize {
        self.working.len() - self.resting.len()
    }

    /// What an agent started for a task now would know. `None` while its words
    /// are still coming, or how large it is.
    fn known(&self, id: u32) -> Option<Known> {
        let t = self.tasks.iter().find(|t| t.id == id)?;
        let others = self.tasks.iter().filter(|o| o.id != id).map(|o| (o.id, o.text.clone())).collect();
        self.saying.is_empty().then_some(())?;
        Some(Known { text: t.text.clone(), instructions: t.instructions.clone(), size: t.size?, heard: self.heard.back().map(|h| h.0), others })
    }

    /// What a task's agent should know of the session around it.
    fn around(&self, task: u32) -> brief::Around {
        let mut said: Vec<String> = self
            .heard
            .iter()
            .filter(|(at, _)| at.elapsed() < HEARD_FOR)
            .map(|(at, text)| format!("{} seconds ago: {text}", at.elapsed().as_secs()))
            .collect();
        if !self.saying.is_empty() {
            said.push(format!("now: {}", self.saying));
        }
        let others = self.tasks.iter().filter(|t| t.id != task && t.batch != Some(task)).rev().take(OTHERS).map(|t| {
            let state = serde_json::to_value(t.status).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            let more = if t.detail.is_empty() { String::new() } else { format!(": {}", t.detail) };
            format!("{} ({state}{more})", t.text)
        });
        brief::Around { said, others: others.collect::<Vec<_>>().into_iter().rev().collect(), ..brief::Around::default() }
    }

    /// Gives a task's agent the waiting tasks that are quick actions of the
    /// same kind, in their order on the list. One that waits for the step
    /// before it comes along when that step does.
    fn batch(&mut self, id: u32) -> Vec<(u32, String)> {
        let small = |t: &Task| t.size.unwrap_or_else(|| size::guess_within(&t.text, t.whole)) == Size::Quick;
        let Some(first) = self.tasks.iter().find(|t| t.id == id) else { return vec![] };
        let Some(kind) = size::kind(&first.text).filter(|_| small(first)) else { return vec![] };
        let mut ids = vec![id];
        for t in &self.tasks {
            let new = t.status == Status::Waiting && t.ready && t.thread_id.is_none() && !t.rested && !self.working.contains(&t.id);
            let next = self.free(t) || t.after.is_some_and(|a| ids.contains(&a));
            if ids.len() < BATCH && t.id != id && new && next && small(t) && size::kind(&t.text) == Some(kind) {
                ids.push(t.id);
            }
        }
        let mut out = vec![];
        for t in self.tasks.iter_mut().filter(|t| t.id != id && ids.contains(&t.id)) {
            (t.status, t.batch, t.size) = (Status::Working, Some(id), t.size.or(Some(Size::Quick)));
            t.detail.clear();
            let more = if t.instructions.is_empty() { String::new() } else { format!(" (the user added: {})", t.instructions.join(" Then: ")) };
            out.push((t.id, format!("{}{more}", t.text)));
        }
        out
    }

    /// The tasks an agent had besides its own, and had not crossed out, wait
    /// again.
    fn unbatch(&mut self, id: u32) -> Vec<u32> {
        let mut out = vec![];
        for t in self.tasks.iter_mut().filter(|t| t.batch == Some(id)) {
            t.batch = None;
            if t.status == Status::Working {
                t.status = Status::Waiting;
                out.push(t.id);
            }
        }
        out
    }

    fn take_wish(&mut self) -> Option<Size> {
        self.wished.take().filter(|(at, _)| at.elapsed() < WISH_FOR).map(|(_, size)| size)
    }

    fn keep(&mut self, text: &str) {
        self.heard.push_back((Instant::now(), text.to_string()));
        while self.heard.len() > HEARD {
            self.heard.pop_front();
        }
    }
}

/// A new task, with the one it waits for and the size the user asked for.
struct New {
    id: u32,
    text: String,
    after: Option<u32>,
    wish: Option<Size>,
}

enum Control {
    Add(Vec<New>),
    /// How large a task that waits is, as its words were read.
    Size(u32, Size),
    /// How large the user wants the newest request that still waits to be.
    Wish(Size),
    /// How large the topic is that these tasks were started with.
    Whole(Vec<u32>, Size),
    /// Words were heard while the task waited on its question.
    Recheck(u32),
    /// Windows changed while the task waited on its question.
    Look(u32),
    /// These windows show that what the task waits for is done.
    Cleared(u32, Vec<String>),
    Skip(Option<u32>),
    Freeze(u32),
    Thaw(u32),
    Go(u32),
    /// The person is done talking about these for now, so they may start.
    Ready(Vec<u32>),
    /// These will start once the person is done talking, so their agents may
    /// read what they are to do.
    Ahead(Vec<u32>),
    Instruct(String, Option<u32>),
    Amend(u32, String),
    Move(u32, Place),
    Retitle(u32, String),
    /// These new tasks were read as a whole.
    Settle(Vec<Whole>),
    Double(u32),
    WrapUp,
    /// The user shook the mouse to take it back: every working task is held.
    TakeBack,
    /// A run's command has long waited for the user, who is still there.
    /// An agent with several tasks has crossed out one more.
    Marks { run: u64 },
    Rest { run: u64 },
    /// The user has become quiet and still.
    Still,
    Exited { run: u64, code: Option<i32> },
    Stopped { run: u64 },
}

enum Msg {
    Control(Control, Option<Sender<()>>),
    Idle(Sender<bool>),
}

/// The worker: its list, its agents and the thread that runs its controls.
pub struct Worker {
    inner: Arc<Mutex<Inner>>,
    tx: Sender<Msg>,
    presence: Arc<Presence>,
}

/// The next run's number, and its gate folder.
fn new_gate(runs: &mut u64, dir: &Path) -> (u64, PathBuf) {
    *runs += 1;
    let gate = dir.join(format!("run-{runs}"));
    let _ = std::fs::create_dir_all(&gate);
    // The look in its brief, taken from here on, is what the agent knows of the screen.
    let _ = std::fs::write(gate.join("looked"), format!("{:.3}", now_ms() as f64 / 1000.0));
    (*runs, gate)
}

/// A brief as the agent takes it on its input.
fn spoken_to(claude: bool, brief: String) -> String {
    match claude {
        true => format!("{}\n", json!({ "type": "user", "message": { "role": "user", "content": brief } })),
        false => brief,
    }
}

fn kill_group(pgid: i32) {
    // SAFETY: kill only sends a signal; a stale group id fails with ESRCH.
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
}

impl Worker {
    pub fn new(mut opts: Options) -> (Worker, Receiver<Event>) {
        let kept = std::mem::take(&mut opts.kept);
        let next_id = kept.iter().map(|t| t.id + 1).max().unwrap_or(1);
        let listed = kept.iter().filter(|t| t.listed).map(|t| t.id).collect();
        let back = !kept.is_empty();
        let _ = std::fs::create_dir_all(&opts.gate_dir);
        let inner = Arc::new(Mutex::new(Inner {
            tasks: kept.into_iter().map(Kept::back).collect(),
            working: vec![],
            resting: vec![],
            runs: vec![],
            stopping: vec![],
            heard: VecDeque::new(),
            saying: String::new(),
            began: None,
            newest: (vec![], None),
            wished: None,
            after: vec![],
            listed,
            stopped: false,
            next_id,
        }));
        let (tx, rx) = channel::<Msg>();
        let (events_tx, events_rx) = channel();
        let mut env = vec![
            ("STEER_SCREEN_LOCK".to_string(), opts.gate_dir.join("screen.lock").display().to_string()),
            ("STEER_USE_LINUX_DIR".to_string(), opts.tool_dir.display().to_string()),
            ("USE_LINUX_OWNER".to_string(), format!("steer:{}", std::process::id())),
        ];
        env.extend(opts.env.iter().cloned());
        let quiet_socket = opts.gate_dir.join("quiet.sock");
        env.push(("STEER_QUIET_SOCKET".to_string(), quiet_socket.display().to_string()));
        let take_back: crate::quiet::OnTakeBack = {
            let tx = tx.clone();
            Arc::new(move || {
                let _ = tx.send(Msg::Control(Control::TakeBack, None));
            })
        };
        // While the user talks or uses the computer, no command acts on it.
        let presence = {
            let tx = tx.clone();
            Presence::new(&opts.gate_dir, move || {
                let _ = tx.send(Msg::Control(Control::Still, None));
            })
        };
        env.push(("STEER_PERSON".to_string(), presence.mark().display().to_string()));
        env.push(("STEER_TALKING".to_string(), presence.talk().display().to_string()));
        env.push(("STEER_USED".to_string(), presence.used().display().to_string()));
        env.push(("STEER_HANDS".to_string(), presence.hands().display().to_string()));
        std::thread::spawn({
            let (inner, presence, tx, patience) = (Arc::downgrade(&inner), presence.clone(), tx.clone(), opts.patience);
            move || rest_long_waits(inner, presence, tx, patience)
        });
        let quiet = match Quiet::start(&quiet_socket, opts.pointer, Some(presence.clone()), Some(take_back)) {
            Ok(q) => Some(q),
            Err(e) => {
                eprintln!("steer: could not listen for the tool's events: {e}");
                None
            }
        };
        let actor = Actor { quiet, presence: presence.clone(), inner: inner.clone(), opts, env, events: events_tx, tx: tx.clone(), runs: 0, refused: HashSet::new(), tidying: HashMap::new(), ahead: HashMap::new() };
        if back {
            actor.list();
        }
        std::thread::spawn(move || actor.serve(rx));
        (Worker { inner, tx, presence }, events_rx)
    }

    /// Every task as it stands now, to be kept: one whose agent works is
    /// given that agent's session, which the list itself learns only later.
    pub fn keep(&self) -> Vec<Kept> {
        let inner = self.inner.lock().unwrap();
        let state = |id: u32| {
            let run = inner.runs.iter().find(|r| r.task == id).map(|r| &r.state);
            run.or_else(|| inner.stopping.iter().find(|s| s.task == id).map(|s| &s.state))
        };
        let tasks = inner.tasks.iter().map(|t| {
            let mut t = t.clone();
            if let Some(s) = state(t.id) {
                let s = s.lock().unwrap();
                t.remember(&s);
                (t.left, t.doing) = (s.left.clone().or(t.left), s.doing.clone());
            }
            Kept {
                id: t.id,
                text: t.text,
                status: t.status,
                instructions: t.instructions,
                size: t.size,
                wished: t.wished,
                whole: t.whole,
                own: t.own,
                detail: t.detail,
                thread_id: t.thread_id,
                told: t.told,
                after: t.after,
                asked: t.asked,
                heard_since: t.heard_since,
                did: t.did,
                left: t.left,
                sent_back: t.sent_back,
                was: t.was,
                closed: t.closed,
                doing: t.doing,
                listed: inner.listed.contains(&t.id),
            }
        });
        tasks.collect()
    }

    fn send(&self, c: Control) -> Pending {
        let (done, wait) = channel();
        let _ = self.tx.send(Msg::Control(c, Some(done)));
        Pending(wait)
    }

    /// The list as it stands.
    pub fn tasks(&self) -> Vec<Task> {
        self.inner.lock().unwrap().tasks.clone()
    }

    /// The most recently started working task, the one "this" means.
    pub fn current(&self) -> Option<u32> {
        self.inner.lock().unwrap().current()
    }

    /// Every working task, oldest start first.
    pub fn working(&self) -> Vec<u32> {
        self.inner.lock().unwrap().working.clone()
    }

    pub fn add<S: Into<String>>(&self, texts: impl IntoIterator<Item = S>) -> Pending {
        self.add_with_ids(texts).1
    }

    /// Adds tasks and returns their ids at once, before the worker has taken
    /// the change, so a caller can name them later without waiting.
    pub fn add_with_ids<S: Into<String>>(&self, texts: impl IntoIterator<Item = S>) -> (Vec<u32>, Pending) {
        self.add_after(texts, None)
    }

    /// Adds more steps of a request whose last step so far is `after`: they
    /// start once it has ended.
    pub fn add_after<S: Into<String>>(&self, texts: impl IntoIterator<Item = S>, after: Option<u32>) -> (Vec<u32>, Pending) {
        let mut inner = self.inner.lock().unwrap();
        let wish = inner.take_wish();
        let texts = fresh(&mut inner, texts.into_iter().map(Into::into), after, wish);
        drop(inner);
        let ids = texts.iter().map(|t| t.id).collect();
        (ids, self.send(Control::Add(texts)))
    }

    /// Adds the tasks of a topic's whole list, which wait for nothing. They
    /// leave one of the places for work free, so that a request made meanwhile
    /// starts at once however long the list is.
    pub fn add_list(&self, texts: impl IntoIterator<Item = String>) -> Vec<u32> {
        let wish = self.inner.lock().unwrap().take_wish();
        let ids: Vec<u32> = texts
            .into_iter()
            .flat_map(|text| {
                let new = fresh(&mut self.inner.lock().unwrap(), [text], None, wish);
                let ids: Vec<u32> = new.iter().map(|t| t.id).collect();
                self.inner.lock().unwrap().listed.extend(&ids);
                self.send(Control::Add(new));
                ids
            })
            .collect();
        self.inner.lock().unwrap().newest.0 = ids.clone();
        ids
    }

    /// The tasks whose size is still to be found, or may be found again, with
    /// their requests and what was said about them since.
    pub fn to_size(&self) -> Vec<(u32, String, Vec<String>)> {
        let inner = self.inner.lock().unwrap();
        let open = |t: &&Task| !t.wished && !inner.working.contains(&t.id) && (t.status == Status::Waiting || (t.status == Status::Frozen && t.size.is_none()));
        inner.tasks.iter().filter(open).map(|t| (t.id, t.text.clone(), t.instructions.clone())).collect()
    }

    /// Says how large a task that has not started is. One under way keeps the
    /// size it has, and so does one whose size the user said.
    pub fn size(&self, id: u32, size: Size) -> Pending {
        self.send(Control::Size(id, size))
    }

    /// Says how large the topic is that these tasks were started with. One
    /// under way, or whose size the user said, keeps the size it has.
    pub fn whole(&self, ids: Vec<u32>, size: Size) -> Pending {
        self.send(Control::Whole(ids, size))
    }

    pub fn skip(&self, id: Option<u32>) -> Pending {
        self.send(Control::Skip(id))
    }

    /// Sets a task aside, its agent with it, until [`Worker::thaw`]: nothing
    /// said about it meanwhile starts it, and it takes no place.
    pub fn freeze(&self, id: u32) -> Pending {
        self.send(Control::Freeze(id))
    }

    /// Has a frozen task carry on, in the session its agent left.
    pub fn thaw(&self, id: u32) -> Pending {
        self.send(Control::Thaw(id))
    }

    pub fn go(&self, id: u32) -> Pending {
        self.send(Control::Go(id))
    }

    /// The number the next task will have, which changes as one is added.
    pub fn newest(&self) -> u32 {
        self.inner.lock().unwrap().next_id
    }

    /// Waiting tasks that are not ready to start yet.
    pub fn unready(&self) -> Vec<u32> {
        let inner = self.inner.lock().unwrap();
        if inner.stopped {
            return vec![];
        }
        inner.tasks.iter().filter(|t| t.status == Status::Waiting && !t.ready).map(|t| t.id).collect()
    }

    /// The tasks not ready yet that no agent has begun.
    pub fn new_ones(&self) -> Vec<whole::New> {
        self.inner.lock().unwrap().tasks.iter().filter(|t| t.new()).map(|t| (t.id, t.text.clone(), t.instructions.clone())).collect()
    }

    /// Gives new tasks their whole requests, and makes one of those that are one.
    pub fn settle(&self, all: Vec<Whole>) -> Pending {
        self.send(Control::Settle(all))
    }

    /// Takes a task no agent has begun off the list: another one is the same.
    pub fn double(&self, id: u32) -> Pending {
        self.send(Control::Double(id))
    }

    /// Lets tasks start, in the list's order and as there is room.
    pub fn ready(&self, ids: Vec<u32>) -> Pending {
        self.send(Control::Ready(ids))
    }

    /// Has the agents of tasks that are not ready yet prepare, as there is room.
    pub fn ahead(&self, ids: Vec<u32>) -> Pending {
        self.send(Control::Ahead(ids))
    }

    pub fn instruct(&self, text: impl Into<String>, id: Option<u32>) -> Pending {
        self.send(Control::Instruct(text.into(), id))
    }

    /// The task's whole request as it now stands, whatever state the task is
    /// in. Its agent is told, and a task that had ended is worked again.
    pub fn amend(&self, id: u32, text: impl Into<String>) -> Pending {
        self.send(Control::Amend(id, text.into()))
    }

    /// The user is talking, whatever the words are for. Until they have been
    /// quiet, and their hands still, for `quiet`, no agent acts on the screen
    /// (see `still.rs`).
    pub fn talking(&self, quiet: Duration) {
        self.presence.talking(quiet);
    }

    /// The user said something: no agent acts on the screen for `wait`, or for
    /// what is left of `quiet` since their hands last did something.
    pub fn said(&self, quiet: Duration, wait: Duration) {
        self.presence.said(quiet, wait);
    }

    /// Something sounds like the user's voice; words will tell.
    pub fn voice_heard(&self) {
        self.presence.voice(crate::onset::HOLD);
    }

    /// The user has said "go ahead": they are done, so work on the screen goes
    /// on at once, until they talk or use the computer again.
    pub fn go_ahead(&self) {
        self.presence.go_ahead();
    }

    /// What the user says, as it is heard: `last` when the utterance is over.
    /// Agents started later are shown the latest of it.
    ///
    /// A finished utterance reaches every agent at work: its gate hands the
    /// words over with the result of the agent's next command. An agent that
    /// waits on a question is given them too, a moment later, so a reading of
    /// the same words that instructs its task goes first.
    pub fn heard(&self, text: &str, last: bool) {
        let mut inner = self.inner.lock().unwrap();
        if !last {
            inner.saying = text.to_string();
            inner.began = inner.began.filter(|_| !text.is_empty()).or((!text.is_empty()).then(Instant::now));
            return;
        }
        inner.saying.clear();
        let began = inner.began.take();
        if let Some(size) = size::wish(text) {
            // Said by itself, or with a request that was added while it was
            // still being said, it is about the newest; else its reading comes.
            let added = began.zip(inner.newest.1).is_some_and(|(b, n)| n >= b);
            if added || size::plain(text).is_empty() {
                let _ = self.tx.send(Msg::Control(Control::Wish(size), None));
            } else {
                inner.wished = Some((Instant::now(), size));
            }
        }
        inner.keep(text);
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        for run in &inner.runs {
            hand_over(&run.gate, text);
        }
        let waiting: Vec<u32> = inner
            .tasks
            .iter_mut()
            .filter(|t| t.status == Status::Held && t.asked.is_some())
            .map(|t| {
                t.heard_since.push(text.to_string());
                t.id
            })
            .collect();
        for t in inner.tasks.iter_mut().filter(|t| t.rested) {
            t.heard_since.push(text.to_string());
        }
        drop(inner);
        for id in waiting {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(RECHECK_AFTER);
                let _ = tx.send(Msg::Control(Control::Recheck(id), None));
            });
        }
    }

    /// A window opened or has a new title. A task that waits for the user looks
    /// whether that was their part, once for each title.
    pub fn saw(&self, title: &str) {
        let what = steady(title);
        let mut inner = self.inner.lock().unwrap();
        let waiting = inner.tasks.iter_mut().filter(|t| t.status == Status::Held && t.asked.is_some());
        for t in waiting.filter(|_| !what.is_empty()) {
            if !t.windows.0.insert(what.clone()) {
                continue;
            }
            t.windows.1.push(title.trim().to_string());
            let (tx, id) = (self.tx.clone(), t.id);
            std::thread::spawn(move || {
                std::thread::sleep(LOOK_AFTER);
                let _ = tx.send(Msg::Control(Control::Look(id), None));
            });
        }
    }

    pub fn move_to(&self, id: u32, to: Place) -> Pending {
        self.send(Control::Move(id, to))
    }

    pub fn retitle(&self, id: u32, text: impl Into<String>) -> Pending {
        self.send(Control::Retitle(id, text.into()))
    }

    /// Ends every agent now, ahead of anything queued, so stopping Steer
    /// never leaves one running on the desktop.
    pub fn stop(&self) -> Pending {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.stopped = true;
            for run in &inner.runs {
                run.interrupted.store(true, Ordering::SeqCst);
                kill_group(run.pgid);
            }
            for s in inner.stopping.iter().filter(|s| s.pgid > 0) {
                kill_group(s.pgid);
            }
        }
        self.send(Control::WrapUp)
    }

    /// True once every control so far has run and no agent is working.
    pub fn idle(&self) -> Pending<bool> {
        let (done, wait) = channel();
        let _ = self.tx.send(Msg::Idle(done));
        Pending(wait)
    }
}

struct Actor {
    /// Stands in for use-linux's overlay: draws nothing, and turns the pointer
    /// orange while a command drives input (see quiet.rs). Ended at the stop.
    quiet: Option<Quiet>,
    presence: Arc<Presence>,
    inner: Arc<Mutex<Inner>>,
    opts: Options,
    env: Vec<(String, String)>,
    events: Sender<Event>,
    tx: Sender<Msg>,
    runs: u64,
    /// Models the plan refused in this session.
    /// The gate folder of the cleaning up after a task, to end it by.
    tidying: HashMap<u32, PathBuf>,
    refused: HashSet<String>,
    /// The agents started ahead, by their tasks.
    ahead: HashMap<u32, Ahead>,
}

impl Drop for Actor {
    fn drop(&mut self) {
        self.ahead.drain().for_each(|(_, a)| a.end());
    }
}

impl Actor {
    fn serve(mut self, rx: Receiver<Msg>) {
        while let Ok(msg) = rx.recv() {
            match msg {
                Msg::Control(c, done) => {
                    self.control(c);
                    self.let_go();
                    if let Some(done) = done {
                        let _ = done.send(());
                    }
                }
                Msg::Idle(reply) => {
                    let i = self.inner.lock().unwrap();
                    let _ = reply.send(i.runs.is_empty() && i.stopping.is_empty() && i.after.is_empty() && i.resting.is_empty());
                }
            }
        }
    }

    /// Ends the agents started ahead that no longer know what their task is.
    fn let_go(&mut self) {
        if self.ahead.is_empty() {
            return;
        }
        let of_use = {
            let inner = self.inner.lock().unwrap();
            let waits = |id: &u32| !inner.stopped && inner.tasks.iter().any(|t| t.id == *id && t.status == Status::Waiting);
            self.ahead.iter().filter(|(id, a)| waits(id) && inner.known(**id).as_ref() == Some(&a.known)).map(|(id, _)| *id).collect::<Vec<_>>()
        };
        let stale: Vec<u32> = self.ahead.keys().filter(|id| !of_use.contains(id)).copied().collect();
        stale.iter().filter_map(|id| self.ahead.remove(id)).collect::<Vec<_>>().into_iter().for_each(Ahead::end);
    }

    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    fn list(&self) {
        let inner = self.inner.lock().unwrap();
        // Each agent at work keeps the other tasks in its gate, so words handed
        // to it can be told apart from requests that are another task's.
        for run in &inner.runs {
            let others: Vec<String> = inner
                .tasks
                .iter()
                .filter(|t| t.id != run.task)
                .map(|t| format!("- {} ({})", t.text, serde_json::to_value(t.status).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()))
                .collect();
            let _ = std::fs::write(run.gate.join("others"), others.join("\n"));
        }
        self.emit(Event::List { tasks: inner.tasks.clone(), working: inner.working.clone(), current: inner.current(), at: now_ms() });
    }

    fn working(&self, id: u32) -> bool {
        self.inner.lock().unwrap().working.contains(&id)
    }

    fn control(&mut self, c: Control) {
        // A change to a task that another task's agent is doing stops that
        // agent, before it does what may no longer be wanted.
        if let Control::Skip(Some(id)) | Control::Freeze(id) | Control::Go(id) | Control::Instruct(_, Some(id)) | Control::Amend(id, _) = &c {
            self.part(*id);
        }
        match c {
            Control::Marks { run } => {
                self.cross_out(run);
                self.list();
            }
            Control::Add(texts) => {
                {
                    let mut inner = self.inner.lock().unwrap();
                    for New { id, text, after, wish } in texts {
                        inner.tasks.push(Task { id, text, status: Status::Waiting, instructions: vec![], size: wish, wished: wish.is_some(), whole: None, detail: String::new(), ready: !self.opts.wait_for_ready, thread_id: None, told: Told::default(), after, asked: None, heard_since: vec![], windows: Default::default(), seen: vec![], did: vec![], left: None, sent_back: 0, was: None, rested: false, cut: None, closed: false, doing: None, own: None, batch: None });
                    }
                }
                self.fill();
                self.list();
            }
            Control::Size(id, size) => {
                {
                    let mut inner = self.inner.lock().unwrap();
                    let working = inner.working.contains(&id);
                    let Some(task) = inner.tasks.iter_mut().find(|t| t.id == id) else { return };
                    if working || task.wished || !matches!(task.status, Status::Waiting | Status::Frozen) {
                        return;
                    }
                    let size = size.within(task.whole);
                    // Work that goes on in its session is not taken from a larger model.
                    let size = if task.thread_id.is_some() { task.size.max(Some(size)) } else { Some(size) };
                    if task.size == size {
                        return;
                    }
                    task.size = size;
                }
                self.list();
            }
            Control::Whole(ids, whole) => {
                {
                    let mut inner = self.inner.lock().unwrap();
                    let working = inner.working.clone();
                    let waits = |t: &&mut Task| ids.contains(&t.id) && !working.contains(&t.id) && !t.wished && matches!(t.status, Status::Waiting | Status::Frozen);
                    for task in inner.tasks.iter_mut().filter(waits) {
                        task.whole = Some(whole);
                        task.size = task.size.map(|s| s.within(task.whole));
                    }
                }
                self.list();
            }
            Control::Wish(size) => {
                {
                    let mut inner = self.inner.lock().unwrap();
                    let (newest, working) = (inner.newest.0.clone(), inner.working.clone());
                    let mut waits = inner.tasks.iter_mut().filter(|t| newest.contains(&t.id) && !working.contains(&t.id) && t.status == Status::Waiting).peekable();
                    if waits.peek().is_none() {
                        inner.wished = Some((Instant::now(), size));
                        return;
                    }
                    waits.for_each(|t| t.wish(size));
                }
                self.list();
            }
            Control::Skip(id) => {
                let Some(task) = id.or(self.inner.lock().unwrap().current()) else { return };
                // Its own part is done, so "skip it" means what its agent does now.
                if id.is_none() && self.status(task) == Some(Status::Done) {
                    let next = self.inner.lock().unwrap().tasks.iter().find(|t| t.batch == Some(task) && t.status == Status::Working).map(|t| t.id);
                    return if next.is_some() { self.control(Control::Skip(next)) } else { () };
                }
                let Some(status) = self.status(task) else { return };
                // Finished work stays as it ended.
                if matches!(status, Status::Done | Status::Skipped) {
                    return;
                }
                self.detach(task, "skip this task");
                self.set_status(task, Status::Skipped);
                self.tidy(task, None);
                self.fill();
                self.settle();
            }
            Control::Freeze(id) => {
                let Some(status) = self.status(id) else { return };
                if matches!(status, Status::Done | Status::Skipped | Status::Frozen) {
                    return;
                }
                self.detach(id, "the user stopped this task");
                if let Some(t) = self.inner.lock().unwrap().tasks.iter_mut().find(|t| t.id == id) {
                    (t.status, t.was) = (Status::Frozen, Some(status));
                }
                self.fill();
                self.settle();
            }
            Control::Thaw(id) => {
                let asks = {
                    let mut inner = self.inner.lock().unwrap();
                    let Some(t) = inner.tasks.iter_mut().find(|t| t.id == id && t.status == Status::Frozen) else { return };
                    // Resuming it says go, so it waits for no more talk.
                    t.ready = true;
                    // One that waited for an answer, or was stuck, still is.
                    t.status = match t.was.take() {
                        Some(Status::Held) if t.asked.is_some() => Status::Held,
                        Some(Status::Stuck) => Status::Stuck,
                        _ => Status::Waiting,
                    };
                    (t.status == Status::Held).then(|| say(Status::Held, t, &t.detail))
                };
                self.fill();
                self.list();
                if let Some(text) = asks {
                    self.emit(Event::Message { kind: Status::Held, id, text, answer: false, at: now_ms() });
                }
            }
            Control::Go(id) => {
                if self.status(id).is_none() {
                    return;
                }
                // Asked for by name, it waits for no earlier step.
                if let Some(t) = self.inner.lock().unwrap().tasks.iter_mut().find(|t| t.id == id) {
                    t.after = None;
                }
                // A task already working becomes the current one.
                if self.working(id) {
                    let mut inner = self.inner.lock().unwrap();
                    inner.working.retain(|t| *t != id);
                    inner.working.push(id);
                    drop(inner);
                    return self.list();
                }
                // At the cap, it takes the slot of the most recently started task.
                let full = {
                    let inner = self.inner.lock().unwrap();
                    let latest = inner.working.iter().rev().find(|t| !inner.resting.contains(t)).copied();
                    (inner.slots() >= self.opts.parallel).then_some(latest).flatten()
                };
                if let Some(was) = full {
                    self.detach(was, "switch to another task");
                    self.put_back(was, Status::Waiting);
                }
                self.start(id);
                self.list();
            }
            Control::Ready(ids) => {
                for t in self.inner.lock().unwrap().tasks.iter_mut().filter(|t| ids.contains(&t.id)) {
                    t.ready = true;
                }
                self.fill();
                self.list();
            }
            Control::Ahead(ids) => {
                for id in ids {
                    self.prepare(id);
                }
            }
            Control::Instruct(text, id) => {
                let target = id.or(self.inner.lock().unwrap().current());
                let Some(target) = target else {
                    let texts = fresh(&mut self.inner.lock().unwrap(), [text], None, None);
                    return self.control(Control::Add(texts));
                };
                {
                    let mut inner = self.inner.lock().unwrap();
                    let wish = size::wish(&text).or(inner.take_wish());
                    let Some(task) = inner.tasks.iter_mut().find(|t| t.id == target) else { return };
                    if let Some(size) = wish {
                        task.wish(size);
                    }
                    // "Think hard about this" says nothing more to an agent yet to start.
                    if task.status == Status::Waiting && !task.rested && size::plain(&text).is_empty() {
                        drop(inner);
                        return self.list();
                    }
                    task.instructions.push(text.clone());
                }
                self.carry_on(target, &format!("new instruction: {text}"));
            }
            Control::Amend(id, text) => {
                let more = {
                    let mut inner = self.inner.lock().unwrap();
                    let wish = size::wish(&text).or(inner.take_wish());
                    let Some(task) = inner.tasks.iter_mut().find(|t| t.id == id) else { return };
                    if let Some(size) = wish {
                        task.wish(size);
                    }
                    let text = &size::plain(&text);
                    if text.is_empty() || text == &task.text {
                        drop(inner);
                        return if wish.is_some() { self.list() } else { () };
                    }
                    let more = says_more(&task.text, text);
                    task.text = text.to_string();
                    more
                };
                // Other words for the same request change only the list.
                match more {
                    true => self.carry_on(id, "the request changed"),
                    false => self.list(),
                }
            }
            Control::Move(id, to) => {
                {
                    let mut inner = self.inner.lock().unwrap();
                    let Some(at) = inner.tasks.iter().position(|t| t.id == id) else { return };
                    if inner.working.contains(&id) {
                        return;
                    }
                    let task = inner.tasks.remove(at);
                    // The worker takes the first waiting task, so next is just before it.
                    let waiting = inner.tasks.iter().position(|t| t.status == Status::Waiting);
                    let at = match (to, waiting) {
                        (Place::First, _) => 0,
                        (Place::Next, Some(w)) => w,
                        _ => inner.tasks.len(),
                    };
                    inner.tasks.insert(at, task);
                }
                self.list();
            }
            Control::Retitle(id, text) => {
                {
                    let mut inner = self.inner.lock().unwrap();
                    let Some(task) = inner.tasks.iter_mut().find(|t| t.id == id) else { return };
                    // A running task's title changes on the list only; its agent goes on.
                    if !matches!(task.status, Status::Waiting | Status::Working) || text.trim().is_empty() {
                        return;
                    }
                    task.text = text.trim().to_string();
                }
                self.list();
            }
            Control::Settle(all) => {
                let mut inner = self.inner.lock().unwrap();
                let mut joined = vec![];
                for w in all {
                    // One that has begun meanwhile keeps its words, and so do all that belong with it.
                    if !std::iter::once(&w.id).chain(&w.joined).all(|id| inner.tasks.iter().any(|t| t.id == *id && t.new())) {
                        continue;
                    }
                    let wished = inner.tasks.iter().filter(|t| w.joined.contains(&t.id) && t.wished).filter_map(|t| t.size).max();
                    for t in inner.tasks.iter_mut().filter(|t| w.joined.contains(&t.id)) {
                        t.status = Status::Skipped;
                    }
                    let task = inner.tasks.iter_mut().find(|t| t.id == w.id).unwrap();
                    task.text = w.title;
                    // The request holds them now.
                    task.instructions.clear();
                    if let Some(size) = wished.filter(|_| !task.wished) {
                        task.wish(size);
                    }
                    joined.extend(w.joined);
                }
                drop(inner);
                self.list();
                // Shown as given up once, they are gone: nothing said later may wake them.
                if !joined.is_empty() {
                    self.inner.lock().unwrap().tasks.retain(|t| !joined.contains(&t.id));
                    self.list();
                }
            }
            Control::Double(id) => {
                let mut inner = self.inner.lock().unwrap();
                let Some(t) = inner.tasks.iter_mut().find(|t| t.id == id && t.new()) else { return };
                t.status = Status::Skipped;
                drop(inner);
                self.list();
                self.inner.lock().unwrap().tasks.retain(|t| t.id != id);
                self.list();
            }
            Control::WrapUp => {
                let working = self.inner.lock().unwrap().working.clone();
                for task in working {
                    self.detach(task, "stop");
                    self.put_back(task, Status::Waiting);
                }
                // A stop ends every agent at once, even mid-step.
                let stopping: Vec<_> = self.inner.lock().unwrap().stopping.iter().map(|s| (s.pgid, s.state.clone())).collect();
                for (pgid, state) in stopping {
                    if pgid > 0 {
                        kill_group(pgid);
                    }
                    while !state.lock().unwrap().exited {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                self.quiet = None;
                self.list();
            }
            Control::TakeBack => {
                let working: Vec<u32> = self.inner.lock().unwrap().working.clone();
                if working.is_empty() {
                    return;
                }
                let mut held = vec![];
                for id in working {
                    let others = self.detach(id, "the user took back the mouse");
                    // What its agent was at is held: its own task, or the next one after it.
                    let Some(id) = Some(id).filter(|id| self.status(*id) != Some(Status::Done)).or(others.first().copied()) else { continue };
                    held.push(id);
                    self.set_status(id, Status::Held);
                    if let Some(t) = self.inner.lock().unwrap().tasks.iter_mut().find(|t| t.id == id) {
                        t.detail = "you took the mouse back".into();
                        t.asked = None;
                    }
                }
                let Some(&id) = held.first() else { return self.settle() };
                let text = "The mouse is yours. Say carry on when I should go back to it.".to_string();
                self.emit(Event::Message { kind: Status::Held, id, text, answer: false, at: now_ms() });
                // No waiting task starts in their place: the mouse stays the user's.
                self.settle();
            }
            Control::Recheck(id) => {
                // Words already taken in, or a task no longer waiting on its question, need nothing.
                let ready = {
                    let inner = self.inner.lock().unwrap();
                    inner.tasks.iter().any(|t| t.id == id && t.status == Status::Held && t.asked.is_some() && !t.heard_since.is_empty())
                };
                if ready {
                    self.carry_on(id, "the user said more");
                }
            }
            Control::Look(id) => {
                let Some(cleared) = self.opts.cleared.clone() else { return };
                let (request, asked, windows) = {
                    let mut inner = self.inner.lock().unwrap();
                    let Some(t) = inner.tasks.iter_mut().find(|t| t.id == id && t.status == Status::Held && !t.windows.1.is_empty()) else { return };
                    let Some(asked) = t.asked.clone() else { return };
                    (t.text.clone(), asked, std::mem::take(&mut t.windows.1))
                };
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    if cleared(&request, &asked, &windows) {
                        let _ = tx.send(Msg::Control(Control::Cleared(id, windows), None));
                    }
                });
            }
            Control::Cleared(id, windows) => {
                // It may have been answered or dropped meanwhile.
                let waits = {
                    let mut inner = self.inner.lock().unwrap();
                    let t = inner.tasks.iter_mut().find(|t| t.id == id && t.status == Status::Held && t.asked.is_some());
                    t.map(|t| t.seen = windows).is_some()
                };
                if waits {
                    self.carry_on(id, "the user did their part");
                }
            }
            Control::Rest { run } => self.rest(run),
            Control::Still => {
                self.fill();
                self.settle();
            }
            Control::Exited { run, code } => self.finish(run, code),
            Control::Stopped { run } => self.stopped(run),
        }
    }

    fn status(&self, id: u32) -> Option<Status> {
        self.inner.lock().unwrap().tasks.iter().find(|t| t.id == id).map(|t| t.status)
    }

    fn set_status(&self, id: u32, status: Status) {
        if let Some(t) = self.inner.lock().unwrap().tasks.iter_mut().find(|t| t.id == id) {
            t.status = status;
        }
    }

    /// The status of a task whose agent was stopped. One that agent had crossed
    /// out stays done.
    fn put_back(&self, id: u32, status: Status) {
        if self.status(id) != Some(Status::Done) {
            self.set_status(id, status);
        }
    }

    /// Takes a task out of the hands of another task's agent. That agent stops,
    /// and the rest of what it had is done afresh.
    fn part(&mut self, id: u32) {
        let lead = self.inner.lock().unwrap().tasks.iter().find(|t| t.id == id && t.status == Status::Working).and_then(|t| t.batch);
        let Some(lead) = lead else { return };
        self.detach(lead, "the user changed one of these requests");
        if self.status(lead) != Some(Status::Done) {
            // It keeps its place, and goes on in its session.
            self.start(lead);
        }
    }

    /// Crosses out what a run's agent says it has done so far.
    fn cross_out(&mut self, run: u64) {
        let done: Vec<Task> = {
            let mut inner = self.inner.lock().unwrap();
            let Some((lead, gate)) = inner.runs.iter().find(|r| r.id == run).map(|r| (r.task, r.gate.clone())) else { return };
            marks(&gate)
                .into_iter()
                .filter_map(|(id, what)| {
                    let t = inner.tasks.iter_mut().find(|t| t.id == id && (t.id == lead || t.batch == Some(lead)) && t.status == Status::Working)?;
                    (t.status, t.detail, t.asked) = (Status::Done, what, None);
                    Some(t.clone())
                })
                .collect()
        };
        for t in done {
            self.emit(Event::Message { kind: Status::Done, id: t.id, text: say(Status::Done, &t, &t.detail), answer: false, at: now_ms() });
        }
    }

    /// Has a task's agent take in what the task now says. A waiting task's
    /// agent reads it when it starts. A working one is stopped after its
    /// current step and carries on in the same session. A task that had ended
    /// is worked again, at once when there is room; one that was finished or
    /// skipped is a new request, and waits until it is ready like any other. One that rests
    /// reads it when it goes on.
    fn carry_on(&mut self, id: u32, why: &str) {
        if let Some(t) = self.inner.lock().unwrap().tasks.iter_mut().find(|t| t.id == id) {
            t.sent_back = 0;
        }
        if self.inner.lock().unwrap().resting.contains(&id) {
            self.fill();
        } else if self.status(id) == Some(Status::Frozen) {
            // Its agent is told when the task is resumed.
        } else if self.working(id) {
            // The list shows the change at once, before the step ends.
            self.list();
            self.detach(id, why);
            self.start(id);
        } else if self.status(id) != Some(Status::Waiting) {
            let over = matches!(self.status(id), Some(Status::Done | Status::Skipped));
            self.set_status(id, Status::Waiting);
            let mut inner = self.inner.lock().unwrap();
            if let Some(t) = inner.tasks.iter_mut().find(|t| t.id == id) {
                t.ready = !(over && self.opts.wait_for_ready);
            }
            let free = inner.tasks.iter().find(|t| t.id == id).is_some_and(|t| inner.free(t));
            let room = inner.room(id, self.opts.parallel);
            drop(inner);
            if free && room {
                self.start(id);
            }
        }
        self.list();
    }

    /// Starts waiting tasks, first on the list first, until the cap is reached.
    /// Those that rested for the user go first, once the user is still.
    fn fill(&mut self) {
        loop {
            let next = {
                let inner = self.inner.lock().unwrap();
                if inner.stopped || inner.slots() >= self.opts.parallel {
                    return;
                }
                let rested = inner.working.iter().find(|t| inner.resting.contains(t)).copied();
                rested.filter(|_| !self.presence.here()).or_else(|| inner.tasks.iter().find(|t| t.status == Status::Waiting && !inner.working.contains(&t.id) && inner.free(t) && inner.room(t.id, self.opts.parallel)).map(|t| t.id))
            };
            match next {
                Some(id) => self.start(id),
                None => return,
            }
        }
    }

    /// Posts the list.
    fn settle(&mut self) {
        self.list();
    }

    /// Starts the agent of a task that is not ready, held at its first act.
    fn prepare(&mut self, id: u32) {
        let mut inner = self.inner.lock().unwrap();
        let (slots, stopping) = (inner.slots(), inner.stopping.iter().any(|s| s.task == id));
        let Some(known) = inner.known(id) else { return };
        let argv = (self.opts.agent_command)(None, known.size);
        if self.ahead.get(&id).is_some_and(|a| a.known == known && a.argv == argv) {
            return;
        }
        let stale = self.ahead.remove(&id);
        let first = inner.tasks.iter().find(|t| t.id == id).is_some_and(|t| t.status == Status::Waiting && t.thread_id.is_none() && t.asked.is_none() && t.after.is_none() && !t.rested && !t.closed);
        let room = first && !stopping && !inner.stopped && slots + self.ahead.len() < self.opts.parallel && !self.refused.contains(&known.size.model());
        let command = if room { (self.opts.held_back)(argv.clone()) } else { None };
        let Some(held) = command else {
            drop(inner);
            return stale.into_iter().for_each(Ahead::end);
        };
        let around = inner.around(id);
        let own = inner.tasks.iter_mut().find(|t| t.id == id).unwrap().own.get_or_insert_with(|| own_folder(id)).clone();
        drop(inner);
        stale.into_iter().for_each(Ahead::end);
        let (run, gate) = new_gate(&mut self.runs, &self.opts.gate_dir);
        let _ = std::fs::write(gate.join("ahead"), "");
        let Ok(mut child) = self.launch(&held, &gate, &own) else { return };
        if let Some(mut input) = child.stdin.take() {
            let (tool_dir, env, recall, known, claude) = (self.opts.tool_dir.clone(), self.env.clone(), self.opts.recall.clone(), known.clone(), held[0] == "claude");
            std::thread::spawn(move || {
                let about = std::iter::once(&known.text).chain(&known.instructions).cloned().collect::<Vec<_>>().join(". ");
                let around = brief::Around { remembered: recall.map(|r| r(id, &about)).unwrap_or_default(), ..around };
                let look = brief::look(&tool_dir, &env, &known.text, &own);
                let _ = input.write_all(spoken_to(claude, brief::brief(&tool_dir, &known.text, &known.instructions, &look, &around)).as_bytes());
            });
        }
        let guard = guard(child.id() as i32);
        self.ahead.insert(id, Ahead { known, argv, run, gate, child, guard });
    }

    /// Starts an agent's program, which then waits for its brief.
    fn launch(&self, argv: &[String], gate: &Path, own: &Path) -> std::io::Result<std::process::Child> {
        let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(own.join("tmp"));
        let mut cmd = Command::new(&argv[0]);
        crate::keys::sign(&mut cmd, if argv[0] == "claude" { crate::keys::Service::Claude } else { crate::keys::Service::OpenAi });
        if argv[0] == "codex" {
            crate::tools::sign_codex(&mut cmd);
        }
        cmd.args(&argv[1..])
            .current_dir(&self.opts.gate_folder)
            .envs(self.env.iter().cloned())
            .env("STEER_GATE_DIR", gate)
            .env("STEER_OWN", own)
            .env("TMPDIR", own.join("tmp"))
            // A tool server that hangs holds a task up no longer than this.
            .env("MCP_TIMEOUT", crate::tools::PATIENCE_MS)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
    }

    /// Marks a task working and starts its agent, or holds the start while
    /// its own stopped agent ends.
    fn start(&mut self, id: u32) {
        let mut inner = self.inner.lock().unwrap();
        // A change queued before the stop starts nothing.
        if inner.stopped {
            if let Some(t) = inner.tasks.iter_mut().find(|t| t.id == id) {
                t.status = Status::Waiting;
            }
            return;
        }
        let Some(task) = inner.tasks.iter_mut().find(|t| t.id == id) else { return };
        task.status = Status::Working;
        task.ready = true;
        task.detail.clear();
        // One that rested takes up its old place among the working.
        if inner.resting.contains(&id) {
            inner.resting.retain(|t| *t != id);
        } else {
            inner.working.retain(|t| *t != id);
            inner.working.push(id);
        }
        // It goes on with what it opened, so cleaning up after it ends.
        if let Some(gate) = self.tidying.remove(&id) {
            let _ = std::fs::write(gate.join("closed"), "it goes on");
        }
        // Its old agent's session is known only once that agent has ended, so
        // the task shows as working now and its agent starts then.
        if inner.stopping.iter().any(|s| s.task == id) {
            inner.after.retain(|t| *t != id);
            inner.after.push(id);
            return;
        }
        let known = inner.known(id);
        let others = inner.batch(id);
        let ahead = self.ahead.remove(&id);
        let (mut ahead, stale) = if others.is_empty() && ahead.as_ref().is_some_and(|a| Some(&a.known) == known.as_ref() && a.argv == (self.opts.agent_command)(None, a.known.size)) { (ahead, None) } else { (None, ahead) };
        stale.into_iter().for_each(Ahead::end);
        let task = inner.tasks.iter_mut().find(|t| t.id == id).unwrap();
        // No answer yet about how large it is: its words decide, and nothing waits.
        let size = task.size.unwrap_or_else(|| std::iter::once(&task.text).chain(&task.instructions).map(|t| size::guess_within(t, task.whole)).max().unwrap_or(Size::Quick));
        let size = std::iter::successors(Some(size), |s| s.down()).find(|s| !self.refused.contains(&s.model())).unwrap_or(size);
        task.size = Some(size);
        let before = Box::new(task.clone());
        let (text, instructions, told) = (task.text.clone(), task.instructions.clone(), task.told.clone());
        let (asked, since, seen) = (task.asked.clone(), std::mem::take(&mut task.heard_since), std::mem::take(&mut task.seen));
        let (did, left) = (task.did.clone(), task.left.take());
        let (rested, cut) = (std::mem::take(&mut task.rested), task.cut.take());
        let (closed, doing) = (std::mem::take(&mut task.closed), task.doing.take());
        let begun = if closed { did.clone() } else { vec![] };
        let own = task.own.get_or_insert_with(|| own_folder(id)).clone();
        let batch: Vec<(u32, String)> = if others.is_empty() { vec![] } else { std::iter::once((id, text.clone())).chain(others).collect() };
        if !batch.is_empty() {
            let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&own);
            let _ = std::fs::write(own.join("others"), batch[1..].iter().map(|(_, t)| format!("{t}\n")).collect::<String>());
        }
        let given = Told { text: text.clone(), instructions: instructions.len() };
        let thread_id = task.thread_id.clone();
        let argv = (self.opts.agent_command)(thread_id.as_deref(), size);
        let (run_id, gate) = ahead.as_ref().map(|a| (a.run, a.gate.clone())).unwrap_or_else(|| new_gate(&mut self.runs, &self.opts.gate_dir));
        let marked = gate.clone();
        let resumes = thread_id.is_some();
        let state = Arc::new(Mutex::new(RunState { thread_id, given, did, reopened: closed && resumes, ..Default::default() }));
        let interrupted = Arc::new(AtomicBool::new(false));
        let claude = argv[0] == "claude";
        // One that was started ahead has its brief, and goes on from its first act.
        let held = ahead.as_mut().and_then(|a| a.guard.take());
        let spawned = match ahead {
            Some(a) => {
                let _ = std::fs::remove_file(gate.join("ahead"));
                Ok(a.child)
            }
            None => self.launch(&argv, &gate, &own),
        };
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                // A run that never started ends at once, stuck.
                state.lock().unwrap().error = Some(format!("the agent could not start: {e}"));
                state.lock().unwrap().exited = true;
                inner.runs.push(Run { id: run_id, task: id, pgid: 0, gate, state, interrupted, size, before });
                drop(inner);
                let _ = self.tx.send(Msg::Control(Control::Exited { run: run_id, code: None }, None));
                return;
            }
        };
        let pgid = child.id() as i32;
        inner.runs.push(Run { id: run_id, task: id, pgid, gate, state: state.clone(), interrupted: interrupted.clone(), size, before });
        drop(inner);

        // The agent starts up while this looks at the desktop, then reads its
        // brief. An agent stopped meanwhile has closed its input, and the
        // brief goes nowhere.
        let request = (text.clone(), instructions.clone());
        if !batch.is_empty() {
            let (gate, tx, state) = (marked.clone(), self.tx.clone(), state.clone());
            std::thread::spawn(move || {
                let mut seen = 0;
                while !state.lock().unwrap().exited {
                    std::thread::sleep(MARKS_EVERY);
                    let now = marks(&gate).len();
                    if now > seen {
                        seen = now;
                        let _ = tx.send(Msg::Control(Control::Marks { run: run_id }, None));
                    }
                }
            });
        }
        if let Some(mut input) = child.stdin.take() {
            let (tool_dir, env) = (self.opts.tool_dir.clone(), self.env.clone());
            let inner = self.inner.clone();
            let recall = self.opts.recall.clone();
            std::thread::spawn(move || {
                // The memory is read for the request and every instruction it has.
                let about = std::iter::once(text.clone()).chain(instructions.iter().cloned()).collect::<Vec<_>>().join(". ");
                let remembered = recall.map(|r| r(id, &about)).unwrap_or_default();
                // What was said is read last, so it holds the newest words.
                let around = || brief::Around { remembered: remembered.clone(), ..inner.lock().unwrap().around(id) };
                let prompt = match resumes {
                    true => {
                        let look = brief::look_again(&tool_dir, &env);
                        let since = match (rested, asked.as_deref()) {
                            (true, _) => Some(brief::Since::Rested { said: &since, cut: cut.as_deref() }),
                            (false, Some(question)) => Some(brief::Since::Asked { question, said: &since, seen: &seen }),
                            (false, None) if closed => Some(brief::Since::Closed { doing: doing.as_deref() }),
                            (false, None) => None,
                        };
                        brief::resume_brief(&text, told.text != text, &instructions[told.instructions.min(instructions.len())..], since, left.as_deref(), &look, &around())
                    }
                    false => {
                        let look = brief::look(&tool_dir, &env, &text, &own);
                        let mut b = brief::brief(&tool_dir, &text, &instructions, &look, &around());
                        if !begun.is_empty() {
                            b.push_str(&brief::begun(&begun));
                        }
                        b
                    }
                };
                let prompt = if batch.is_empty() { prompt } else { prompt + &brief::batch(&batch) };
                let _ = input.write_all(spoken_to(claude, prompt).as_bytes());
            });
        }

        // The timer ends a run that goes on too long. The reader tells it when
        // the agent has given its last word, and drops `ended` when it exits.
        // An agent that then never exits is ended alone, not its group, which
        // may hold an app it opened for the user.
        let (ended, ended_rx) = channel::<()>();
        {
            let state = state.clone();
            let timeout = self.opts.timeout;
            std::thread::spawn(move || {
                match ended_rx.recv_timeout(timeout) {
                    Err(RecvTimeoutError::Timeout) => {
                        state.lock().unwrap().error = Some(format!("it ran past {} seconds", timeout.as_secs()));
                        kill_group(pgid);
                    }
                    Ok(()) => {
                        if let Err(RecvTimeoutError::Timeout) = ended_rx.recv_timeout(EXIT_GRACE) {
                            // SAFETY: kill only sends a signal; the reader has not reaped this child yet.
                            unsafe {
                                libc::kill(pgid, libc::SIGKILL);
                            }
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => {}
                }
            });
        }
        let guard = held.or_else(|| guard(pgid));
        let stdout = child.stdout.take();
        let events = self.events.clone();
        let tx = self.tx.clone();
        let max = self.opts.max_commands;
        let (judge, review, words) = (self.opts.judge.clone(), self.opts.review.clone(), self.inner.clone());
        std::thread::spawn(move || {
            let mut told = false;
            let mut sent = false;
            let mut tell = |code: Option<i32>| {
                if !std::mem::replace(&mut sent, true) && !interrupted.load(Ordering::SeqCst) {
                    let _ = tx.send(Msg::Control(Control::Exited { run: run_id, code }, None));
                }
            };
            if let Some(out) = stdout {
                for line in BufReader::new(out).lines() {
                    let Ok(line) = line else { break };
                    let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
                    let mut s = state.lock().unwrap();
                    if let Some(command) = read_agent(&event, &mut s) {
                        let _ = events.send(Event::Step { id, command, at: now_ms() });
                    }
                    if let Some(text) = s.says.take() {
                        let _ = events.send(Event::Doing { id, text, at: now_ms() });
                    }
                    if s.commands > max {
                        s.error = Some(format!("it ran past {max} commands"));
                        kill_group(pgid);
                    } else if s.ended {
                        drop(s);
                        let _ = ended.send(());
                        // A run set aside is not judged: nothing waits for it.
                        if !told && !interrupted.load(Ordering::SeqCst) {
                            let (did, report, failed) = {
                                let s = state.lock().unwrap();
                                (s.did.clone(), s.report.clone(), s.error.is_some())
                            };
                            // What it crossed out itself ended before its last word.
                            let crossed = marks(&marked).iter().any(|(t, _)| *t == id);
                            let ended = Ended { request: &request.0, instructions: &request.1, commands: &did, words: &report };
                            match result_of(&report).status {
                                _ if failed || crossed => {}
                                Status::Done => {
                                    let left = judge.as_ref().and_then(|j| j(&ended));
                                    state.lock().unwrap().left = left;
                                }
                                _ => {
                                    let said = words.lock().unwrap().around(id).said;
                                    let next = review.as_ref().and_then(|r| r(&ended, &said));
                                    state.lock().unwrap().next = next;
                                }
                            }
                        }
                        told = true;
                        tell(None);
                    }
                }
            }
            let code = child.wait().ok().and_then(|s| s.code());
            if let Some(mut g) = guard {
                let _ = g.kill();
                let _ = g.wait();
            }
            drop(ended);
            state.lock().unwrap().exited = true;
            tell(code);
        });
    }

    fn finish(&mut self, run_id: u64, code: Option<i32>) {
        self.cross_out(run_id);
        let (ran, task, outcome, learned, accounts, again) = {
            let mut inner = self.inner.lock().unwrap();
            let Some(at) = inner.runs.iter().position(|r| r.id == run_id) else { return };
            let mut run = inner.runs.remove(at);
            let (lead, ran) = (run.task, run.state.clone());
            inner.working.retain(|t| *t != run.task);
            let left = inner.unbatch(run.task);
            let _ = std::fs::remove_dir_all(&run.gate);
            let s = run.state.lock().unwrap();
            // The plan does not have this model, so the next size down does the
            // task, as if it had been that from the start.
            if !s.took_in && s.error.as_deref().is_some_and(size::refused) {
                self.refused.insert(run.size.model());
                if std::iter::successors(run.size.down(), |s| s.down()).any(|s| !self.refused.contains(&s.model())) {
                    drop(s);
                    let Some(task) = inner.tasks.iter_mut().find(|t| t.id == run.task) else { return };
                    task.give_back(*run.before);
                    let id = task.id;
                    drop(inner);
                    self.start(id);
                    self.settle();
                    return;
                }
            }
            // Its old session is gone: a new agent starts over, and is told
            // what the old one ran.
            if s.reopened && !s.took_in && code.is_some_and(|c| c != 0) {
                let did = s.did.clone();
                drop(s);
                let Some(task) = inner.tasks.iter_mut().find(|t| t.id == run.task) else { return };
                (task.thread_id, task.told, task.did, task.closed) = (None, Told::default(), did, true);
                let id = task.id;
                drop(inner);
                self.start(id);
                self.settle();
                return;
            }
            // Something ended it in the middle of its work, which is nothing to
            // tell the user: it takes up where it was.
            if !s.ended && s.report.is_empty() && s.error.is_none() && code.is_none_or(|c| c == 0) {
                let task = inner.tasks.iter_mut().find(|t| t.id == run.task && t.sent_back < SENT_BACK && t.status != Status::Done);
                if let Some(task) = task {
                    task.sent_back += 1;
                    task.remember(&s);
                    if s.took_in {
                        task.left = Some(brief::CUT_OFF.into());
                    } else {
                        task.give_back(*run.before);
                    }
                    let id = task.id;
                    drop(s);
                    drop(inner);
                    self.start(id);
                    self.settle();
                    return;
                }
            }
            let error = s.error.clone().or_else(|| code.filter(|c| *c != 0).map(|c| format!("it exited with status {c}")));
            let outcome = match error {
                Some(detail) => Outcome { status: Status::Stuck, detail, answer: false },
                None => result_of(&s.report),
            };
            // Its own task is crossed out already. A question or a fault is then
            // about the first of the others that is not.
            if inner.tasks.iter().any(|t| t.id == run.task && t.status == Status::Done) {
                match left.first().filter(|_| outcome.status != Status::Done) {
                    Some(&next) => run.task = next,
                    None => {
                        let learned = lessons(&s.report);
                        drop(s);
                        drop(inner);
                        for (about, text) in learned {
                            self.emit(Event::Learned { id: run.task, about, text, at: now_ms() });
                        }
                        self.tidy(lead, Some(ran));
                        self.fill();
                        return self.settle();
                    }
                }
            }
            let Some(task) = inner.tasks.iter_mut().find(|t| t.id == run.task) else { return };
            // It said it was finished and was not: it goes back to do the rest,
            // and when that does not help either, the user hears what is left.
            // One that handed it back with a way on still open goes back as well.
            let back = match outcome.status {
                Status::Done => s.left.as_deref().map(brief::undone),
                Status::Held | Status::Stuck => s.next.as_deref().map(|n| brief::go_on(&outcome.detail, n)),
                _ => None,
            };
            let outcome = match s.left.clone().filter(|_| outcome.status == Status::Done) {
                _ if back.is_some() && task.sent_back < SENT_BACK => {
                    task.sent_back += 1;
                    // What was too much for one model goes to the next, in the same session.
                    task.size = Some(run.size.up());
                    task.left = back;
                    task.remember(&s);
                    let id = task.id;
                    drop(s);
                    drop(inner);
                    self.start(id);
                    self.settle();
                    return;
                }
                Some(left) => Outcome { status: Status::Stuck, detail: format!("it is not finished yet. Still to do: {left}"), answer: false },
                None => outcome,
            };
            task.status = outcome.status;
            task.detail = outcome.detail.clone();
            task.remember(&s);
            // A question asked again after more words is not said again.
            let again = outcome.status == Status::Held && task.asked.as_deref() == Some(outcome.detail.as_str());
            task.asked = (outcome.status == Status::Held).then(|| outcome.detail.clone());
            // A new question is about other windows; the same one has seen these.
            if !again {
                task.windows = Default::default();
            }
            ((lead, ran), task.clone(), outcome, lessons(&s.report), crate::accounts::lines(&s.report), again)
        };
        self.tidy(ran.0, Some(ran.1));
        for (about, text) in learned {
            self.emit(Event::Learned { id: task.id, about, text, at: now_ms() });
        }
        for (called, account) in accounts {
            self.emit(Event::Account { id: task.id, called, account, at: now_ms() });
        }
        if !again {
            self.emit(Event::Message { kind: outcome.status, id: task.id, text: say(outcome.status, &task, &outcome.detail), answer: outcome.answer, at: now_ms() });
        }
        self.fill();
        self.settle();
    }

    /// Stops an agent whose command waits for the user, so the wait holds no
    /// slot. The task stays among the working, in its place, and goes on in
    /// the same session once the user is quiet and still.
    fn rest(&mut self, run: u64) {
        let (task, place) = {
            let mut inner = self.inner.lock().unwrap();
            let Some(run) = inner.runs.iter().find(|r| r.id == run) else { return };
            // The wait may have ended while this was on its way.
            if !self.presence.here() || !run.gate.join("resting").exists() {
                return;
            }
            let task = run.task;
            // Words its gate had not handed over yet go with the task.
            let said = std::fs::read_to_string(run.gate.join("heard")).unwrap_or_default();
            let cut = cut_short(&run.gate);
            let Some(t) = inner.tasks.iter_mut().find(|t| t.id == task) else { return };
            t.rested = true;
            t.cut = cut;
            t.heard_since.extend(said.lines().map(str::to_string));
            (task, inner.working.iter().position(|t| *t == task).unwrap_or(0))
        };
        self.detach(task, "they are using the computer");
        // Crossed out already, it has nothing to come back to.
        if self.status(task) != Some(Status::Done) {
            let mut inner = self.inner.lock().unwrap();
            inner.working.insert(place, task);
            inner.resting.push(task);
        }
        self.put_back(task, Status::Waiting);
        self.fill();
        self.settle();
    }

    /// Takes a task off the working set. When its agent is running, closes
    /// that agent's own gate and sets it aside, so the list can change at
    /// once; its current desktop step finishes (up to a minute) on another
    /// thread, which then stops it and reports `Stopped`. Every other task's
    /// agent goes on. Returns the other tasks its agent had, which wait again.
    fn detach(&mut self, task: u32, why: &str) -> Vec<u32> {
        let run = self.inner.lock().unwrap().runs.iter().find(|r| r.task == task).map(|r| r.id);
        run.into_iter().for_each(|r| self.cross_out(r));
        let mut inner = self.inner.lock().unwrap();
        if !inner.working.contains(&task) {
            return vec![];
        }
        let others = inner.unbatch(task);
        inner.working.retain(|t| *t != task);
        if inner.resting.contains(&task) {
            inner.resting.retain(|t| *t != task);
            if let Some(t) = inner.tasks.iter_mut().find(|t| t.id == task) {
                t.rested = false;
            }
        }
        let Some(at) = inner.runs.iter().position(|r| r.task == task) else {
            // Its agent has not started yet: drop its held start.
            inner.after.retain(|t| *t != task);
            return others;
        };
        let run = inner.runs.remove(at);
        run.interrupted.store(true, Ordering::SeqCst);
        let _ = std::fs::write(run.gate.join("closed"), why);
        inner.stopping.push(Stopping { run: run.id, task: run.task, pgid: run.pgid, state: run.state.clone() });
        drop(inner);
        let (tx, state, pgid, id, gate) = (self.tx.clone(), run.state, run.pgid, run.id, run.gate);
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(60);
            while Instant::now() < until && busy(&gate) && !state.lock().unwrap().exited {
                std::thread::sleep(Duration::from_millis(25));
            }
            if pgid > 0 {
                kill_group(pgid);
            }
            while !state.lock().unwrap().exited {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = std::fs::remove_dir_all(&gate);
            let _ = tx.send(Msg::Control(Control::Stopped { run: id }, None));
        });
        others
    }

    /// Cleans up after a task that has ended, on another thread. `ran` is its
    /// agent's last run, which may still be on its way out.
    fn tidy(&mut self, id: u32, ran: Option<Arc<Mutex<RunState>>>) {
        let mut inner = self.inner.lock().unwrap();
        // One whose agent still stops is cleaned up after once it has.
        if inner.stopped || inner.working.contains(&id) || inner.stopping.iter().any(|s| s.task == id) {
            return;
        }
        let Some(task) = inner.tasks.iter_mut().find(|t| t.id == id) else { return };
        let how = match task.status {
            Status::Done => "done",
            Status::Stuck => "failed",
            Status::Skipped => "dropped",
            _ => return,
        };
        let Some(own) = task.own.clone().filter(|o| o.exists()) else { return };
        // Its agent may have done other tasks of the same kind with it.
        let others = std::fs::read_to_string(own.join("others")).unwrap_or_default();
        let request = std::iter::once(task.text.as_str()).chain(others.lines()).collect::<Vec<_>>().join("; ");
        let mut ended = tidy::Ended { request, added: task.instructions.clone(), how, words: task.detail.clone(), opened: Value::Null, front: Value::Null };
        drop(inner);
        self.runs += 1;
        let gate = self.opts.gate_dir.join(format!("tidy-{}", self.runs));
        let _ = std::fs::create_dir_all(&gate);
        self.tidying.insert(id, gate.clone());
        let (folder, env, choose, events) = (self.opts.gate_folder.clone(), self.env.clone(), self.opts.tidy.clone(), self.events.clone());
        std::thread::spawn(move || {
            if let Some(ran) = ran {
                while !ran.lock().unwrap().exited {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let said = ran.lock().unwrap().report.clone();
                if !said.is_empty() {
                    ended.words = said;
                }
            }
            for title in tidy::clean(&folder, &env, &gate, &own, choose.as_ref(), ended) {
                let _ = events.send(Event::Left { id, text: format!("I left {title} open, because it may hold work that isn't saved."), at: now_ms() });
            }
            let _ = std::fs::remove_dir_all(&gate);
        });
    }

    /// A set-aside agent has ended: keep its session for a later resume, then
    /// start that task's held start, if any, and fill any free slot.
    fn stopped(&mut self, run: u64) {
        let ended;
        let held = {
            let mut inner = self.inner.lock().unwrap();
            let Some(at) = inner.stopping.iter().position(|s| s.run == run) else { return };
            let s = inner.stopping.remove(at);
            ended = s.task;
            if let Some(t) = inner.tasks.iter_mut().find(|t| t.id == s.task) {
                t.remember(&s.state.lock().unwrap());
            }
            inner.after.iter().position(|t| *t == s.task).map(|i| inner.after.remove(i))
        };
        match held {
            Some(id) => self.start(id),
            None => self.tidy(ended, None),
        }
        self.fill();
        self.settle();
    }
}

/// A task's own folder, which it keeps when Steer starts again.
fn own_folder(id: u32) -> PathBuf {
    std::env::temp_dir().join(format!("steer-own-{}-{}-{id}", std::process::id(), now_ms()))
}

/// Gives each non-empty text the next task id.
/// New tasks with their ids. Tasks made together are the steps of one
/// request, so each waits for the one before it, and the first for `after`.
fn fresh(inner: &mut Inner, texts: impl IntoIterator<Item = String>, mut after: Option<u32>, wish: Option<Size>) -> Vec<New> {
    let wish = wish.or_else(|| inner.tasks.iter().find(|t| Some(t.id) == after && t.wished).and_then(|t| t.size));
    let mut out = vec![];
    for text in texts {
        let wish = size::wish(&text).or(wish);
        let text = size::plain(&text);
        if !text.is_empty() {
            out.push(New { id: inner.next_id, text, after, wish });
            after = Some(inner.next_id);
            inner.next_id += 1;
        }
    }
    if !out.is_empty() {
        inner.newest = (out.iter().map(|t| t.id).collect(), Some(Instant::now()));
    }
    out
}

/// Finds the agents whose command has waited for the user longer than
/// `patience`, and has each rest.
fn rest_long_waits(inner: Weak<Mutex<Inner>>, presence: Arc<Presence>, tx: Sender<Msg>, patience: Duration) {
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let Some(inner) = inner.upgrade() else { return };
        let inner = inner.lock().unwrap();
        if inner.stopped {
            return;
        }
        if !presence.here() {
            continue;
        }
        for run in &inner.runs {
            let since = std::fs::metadata(run.gate.join("resting")).and_then(|m| m.modified());
            if since.is_ok_and(|t| t.elapsed().is_ok_and(|d| d >= patience)) {
                let _ = tx.send(Msg::Control(Control::Rest { run: run.id }, None));
            }
        }
    }
}

/// Ends an agent and all it runs as soon as Steer is gone, however it went.
/// The guard waits on a pipe that only Steer holds: it closes with Steer. It
/// is ended first when the agent ends by itself.
fn guard(pgid: i32) -> Option<std::process::Child> {
    Command::new("sh")
        .args(["-c", "read -r _; kill -KILL \"-$1\"", "steer-guard", &pgid.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()
}

/// The command in this gate that had begun when the user came, with what the
/// gate says of how far it got.
fn cut_short(gate_dir: &Path) -> Option<String> {
    let file = std::fs::read_dir(gate_dir).ok()?.flatten().find(|e| e.file_name().to_string_lossy().starts_with("paused-"))?;
    let how = std::fs::read_to_string(file.path()).ok()?;
    let pid = file.file_name().to_string_lossy().trim_start_matches("paused-").to_string();
    let command = std::fs::read_to_string(gate_dir.join(format!("wait-{pid}"))).unwrap_or_default();
    Some(format!("`{command}`. {how}"))
}

/// True while a command in this gate is under way on the desktop. A command
/// still waiting for the screen lock (`wait-`) has done nothing yet.
fn busy(gate_dir: &Path) -> bool {
    std::fs::read_dir(gate_dir)
        .map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with("busy-")))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines are Codex's own, from a run of GPT Sol.
    #[test]
    fn a_new_agent_and_a_resumed_one_get_the_tool_servers_that_are_on_and_no_others() {
        let lamps = crate::tools::Server { name: "Lamps".into(), at: "lamps --serve".into(), ..Default::default() };
        for thread in [None, Some("s1")] {
            let c = claude_with(thread, Size::Quick, std::slice::from_ref(&lamps));
            let at = c.iter().position(|a| a == "--mcp-config").unwrap();
            assert!(c[at + 1].contains("lamps --serve") && c[at + 2] == "--strict-mcp-config");
            assert!(c.iter().any(|a| a.contains("- Lamps:")), "it is told what each is for");
            assert_eq!(c.contains(&"--resume".to_string()), thread.is_some());
            // With none, the user's own Claude servers stay out all the same.
            let none = claude_with(thread, Size::Quick, &[]);
            assert!(!none.contains(&"--mcp-config".to_string()) && none.contains(&"--strict-mcp-config".to_string()));
        }
    }

    #[test]
    fn an_agents_own_words_say_what_it_is_doing() {
        let mut run = RunState::default();
        let mut uses = |name: &str, input: Value| {
            let command = read_agent(&json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": "t", "name": name, "input": input }] } }), &mut run);
            (command, run.says.take())
        };
        assert_eq!(uses("Read", json!({ "file_path": "/tmp/front.png" })), (None, Some("Looking at the screen".into())));
        assert_eq!(uses("Bash", json!({ "command": "python3 -m use_linux do", "description": "Moving the gear icon over" })), (Some("python3 -m use_linux do".into()), Some("Moving the gear icon over".into())));
        // Its last own words stay over any made here.
        assert_eq!(uses("Bash", json!({ "command": "ls -la /tmp" })), (Some("ls -la /tmp".into()), None));
        assert!(claude_command(None, Size::Quick).iter().any(|a| a.contains("about five plain words")));
        let mut run = RunState::default();
        read_agent(&json!({ "type": "item.started", "item": { "type": "command_execution", "command": "rm -r x" } }), &mut run);
        assert_eq!(run.says.as_deref(), Some("Working on it"));
    }

    #[test]
    fn an_edit_with_the_patch_tool_is_work_the_judge_is_shown_and_no_command() {
        let mut run = RunState::default();
        let started = r#"{"type":"item.started","item":{"id":"item_3","type":"file_change","changes":[{"path":"/tmp/work/f.py","kind":"update"},{"path":"/tmp/work/g.py","kind":"add"}],"status":"in_progress"}}"#;
        let ended = r#"{"type":"item.completed","item":{"id":"item_3","type":"file_change","changes":[{"path":"/tmp/work/f.py","kind":"update"},{"path":"/tmp/work/g.py","kind":"add"}],"status":"completed"}}"#;
        for line in [started, ended, &ended.replace("completed\"}}", "failed\"}}")] {
            assert_eq!(read_codex(&serde_json::from_str(line).unwrap(), &mut run), None);
        }
        assert_eq!(run.did, ["edited /tmp/work/f.py", "added /tmp/work/g.py"], "once, when it is done, and not when it failed");
        assert_eq!((run.commands, run.doing), (0, None));
    }

    /// The lines are Claude's own, shortened.
    #[test]
    fn a_run_of_claude_is_read_as_one_of_codex_is() {
        let mut run = RunState::default();
        let mut read = |line: &str| read_agent(&serde_json::from_str(line).unwrap(), &mut run);
        assert_eq!(read(r#"{"type":"system","subtype":"init","session_id":"s1"}"#), None);
        assert_eq!(read(r#"{"type":"assistant","message":{"content":[{"type":"text","text":"I'll look."}]},"parent_tool_use_id":null}"#), None);
        assert_eq!(read(r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"Bash","input":{"command":"cat nofile"}}]}}"#).as_deref(), Some("cat nofile"));
        read(r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"Exit code 1\ncat: nofile: No such file","is_error":true,"tool_use_id":"a"}]}}"#);
        for (id, bad) in [("b", false), ("c", true)] {
            read(&format!(r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"{id}","name":"Edit","input":{{"file_path":"/tmp/{id}"}}}}]}}}}"#));
            read(&format!(r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","content":[{{"type":"text","text":"ok"}}],"is_error":{bad},"tool_use_id":"{id}"}}]}}}}"#));
        }
        read(r#"{"type":"assistant","message":{"content":[{"type":"text","text":"RESULT: done: It is there."}]}}"#);
        assert_eq!(read(r#"{"type":"result","subtype":"success","is_error":false,"num_turns":3,"result":"RESULT: done: It is there."}"#), None);
        assert_eq!(run.did, ["cat nofile\n=> failed with status 1: Exit code 1\ncat: nofile: No such file", "edited /tmp/b"]);
        assert_eq!((run.commands, run.thread_id.as_deref(), run.report.as_str()), (1, Some("s1"), "RESULT: done: It is there."));
        assert!(run.ended && run.took_in && run.error.is_none());

        let mut gone = RunState::default();
        read_agent(&serde_json::from_str(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":0}"#).unwrap(), &mut gone);
        assert!(!gone.ended && gone.error.is_none(), "a lost session is told by its exit");
        let mut out = RunState::default();
        read_agent(&serde_json::from_str(r#"{"type":"assistant","message":{"content":[{"type":"text","text":"You've hit your limit"}]}}"#).unwrap(), &mut out);
        read_agent(&serde_json::from_str(r#"{"type":"result","is_error":true,"num_turns":1,"result":"You've hit your limit"}"#).unwrap(), &mut out);
        assert_eq!(out.error.as_deref(), Some("You've hit your limit"));
    }

    #[test]
    fn what_a_command_answered_is_kept_beside_it() {
        let mut run = RunState::default();
        for command in ["cat a", "cat b"] {
            read_codex(&serde_json::json!({ "type": "item.started", "item": { "type": "command_execution", "command": command } }), &mut run);
        }
        read_codex(&serde_json::json!({ "type": "item.completed", "item": { "type": "command_execution", "command": "cat a", "aggregated_output": "Milk\n", "exit_code": 0 } }), &mut run);
        assert_eq!(run.did, ["cat a\n=> Milk", "cat b"]);
    }

    #[test]
    fn lessons_are_read_from_the_last_message() {
        let report = "Opened it.\nLESSON: budget spreadsheet: The budget Aaron means is ~/Documents/budget-march.ods.\n**LESSON: calculator: Advanced mode is under the menu at the top right.**\nRESULT: done";
        assert_eq!(
            lessons(report),
            vec![
                ("budget spreadsheet".to_string(), "The budget Aaron means is ~/Documents/budget-march.ods.".to_string()),
                ("calculator".to_string(), "Advanced mode is under the menu at the top right.".to_string()),
            ]
        );
        assert_eq!(result_of(report).status, Status::Done);
        assert!(lessons("RESULT: done").is_empty());
    }
}
