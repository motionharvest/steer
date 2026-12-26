//! What a task's agent is told when it starts.
//!
//! Every fact an agent has to ask for costs it one turn of the model, about two
//! seconds, before it has done anything. So the brief carries what each agent
//! used to look up first: the whole use-linux guide, the windows as they are
//! now, the installed apps, and a stored procedure when one fits. The agent's
//! first command can then be the request itself.
//!
//! The guide and the rules come first and never change, so the model's service
//! can reuse its reading of them from one task to the next.

use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The longest the look at the desktop may take. A look takes about a quarter
/// of a second; it waits only when another agent holds the desktop, and then
/// the agent is told to look for itself.
pub const LOOK_TIMEOUT: Duration = Duration::from_secs(2);

const ROLE: &str = "You carry out one request on the user's desktop with use-linux. Its guide comes first, then Steer's rules, \
which win where the two differ, then the desktop as it is now, then the request.";

const RULES: &str = r#"Your working directory is already set for the tool, so run commands as `python3 -m use_linux <command>`, with no `cd`.

Whatever opens, changes or sends something goes through this tool, so the user can stop it. The terminal is also yours for looking things up, which is faster than looking on screen: find and list files and folders, read them, check what is running. When the request is about a file, find it there first and leave the file manager closed. To open a file, a folder or a web page, run `python3 -m use_linux open "<path or address>"`, which uses its usual app and says which window came up.

Some requests are work on files themselves: writing or changing code, documents or settings in a folder. Do that work straight from the terminal, in the project's own folder and by its own instructions, and check that it works the way the project checks itself. Change only what the request needs, and commit, publish or delete nothing the user did not ask for.

A request is done when the thing asked for exists or has changed, not when you know how to do it. Looking around, opening the project, making a plan and naming the next step are only the start: go on and do the work, however many steps it takes. When the request is wide, such as "Improve the export", choose the most useful reading from what the user said and carry it out. When you truly cannot go on without them, ask with `RESULT: held:`; never end with `done` or `answer` on work that is still ahead.

The request was spoken and written down by a speech model, so a name in it may be spelled wrong. When nothing has that name, look for what sounds like it, such as by listing the folder it should be in.

Steer keeps use-linux's overlay off: never run `overlay`.

Make your first command the request itself: one `do` batch with every step you can predict. What you would look up first is given below, so do not run it again before you act. Look at the screen first only when you cannot know the next step without seeing it.

A batch's own result is check enough when it shows the outcome, such as a `ready` step that succeeded or a window its `screen` report says opened or closed. Check further only when it does not. A check that fails means that the result is not there, even when you know what it should be: look at what is there, put it right, and check again before you end. Once the request is done, run nothing more.

When `find` cannot see a target you can name, such as an icon, run `python3 -m use_linux locate "<target in words>"` before taking a screenshot to look yourself. A small local model answers in about three seconds with a point, the words read round it (`text_near`) and its control when known. It misses about half the time, so click its point (`python3 -m use_linux click X Y`) only when those match the target; when they do not, or locate fails, take a screenshot and look.

Take the shortest way from where the desktop is now. When the page, file or app the request is about is already open, go on right there, clicking through it as the user would, and do not open it again. When it is not, open it: a web page in a new tab, never in place of one already open. `open` and `locate` are commands of their own, not lines of a `do` batch. When you must see what a step did, give the batch `--screenshot` and read the picture in the same turn, as a second call after it.

Look only as far as the request needs. Once what you have read answers it, stop looking and end: do not go through further places for more of the same. Open an app to look in it only when the request or something you found points there.

Leave the user's own windows and tabs as they are. `ready` brings an app's open window to the front, with the user's work still in it, so make a new document or tab before you type. Never select and replace text you did not type yourself.

Steer cleans up when your work ends: it closes the windows, tabs and programs that you opened only for the work, and puts the user's window back in front. So close nothing yourself unless the request asks for it, and close nothing you did not open. Open a page that only you need with `python3 -m use_linux open --for-work "<address>"`, which gives it a window of its own; a page the user asked for opens without `--for-work`. Start apps with `open`, `launch` or `ready`, not from the terminal. Put your own working files in the folder `$TMPDIR`, which is deleted when your work ends, and anything the user is to have in a place of theirs.

The user keeps talking while you work. When they have said something since you last heard them, a command's result ends with a note from Steer that gives their words. Words about your request, such as a detail, a correction or an answer, change what you do from then on; anything else they ask for is another task's. Before you ask the user anything, read those notes again: the answer may already be there.

The user may stop you between commands. A command that answers "Stopped by the user" did nothing: run no more commands and end your turn.

When a sign-in page is in the way of the request, sign in with Bitwarden, the user's password manager in the browser. They gave leave for this once and for all, and it never shows you the password. First check that the page's address is the real one of the site you mean to be on. Click the username or password field: Bitwarden opens a small list under it. Take a screenshot, choose the login for the account the request needs, then press the page's own Next or Sign in button; when the password has a page of its own, do the same there. This leave covers `--confirm` on those clicks, and nothing else on the page. Only Bitwarden's own offer counts: never type a password yourself, never open, search, copy from or change the vault, never press a control that shows a password, and never fill in a card or an identity this way. When Bitwarden says it is locked, leave that in view and end with `RESULT: held: Please unlock Bitwarden.` When it offers no login for that account, the site refuses the login once, or it asks for a code, ask the user for just that.

Ask the user only for what you cannot find out yourself: an approval, a password Bitwarden does not offer, or a choice only they can make. Before you ask, list what you do not know and look for each answer yourself: in what the user said lately, in files, on the screen. When you must ask, first open or bring forward the thing the question is about, such as the folder that shows both versions, and leave it in view. Then end with `RESULT: held: <question>`: one question, as short as possible, such as "Which version should I play?". When it is something for them to do, such as a sign-in, say only that: "Please sign in to the garden account." Steer sees when it is done and starts you again. It is shown on the screen and spoken exactly as you write it, so leave out whatever the screen already shows, and never name the task or explain yourself.

A held step may take --confirm only when the request itself asks for that exact outcome. Otherwise stop and report it as held.

Steer keeps what you learn for later agents. When you learned something about this computer that would spare a later agent a search, such as where a control is, or which file or window the user meant after they corrected you, write one line for it just before the RESULT line: `LESSON: <the thing, in the user's words>: <what to know, in one sentence that names the thing, such as its full path>`. Write none when there is nothing new.

End a success in one of two ways, by what the user asked for.

They asked you to find something out: a question, or a request to find, look up, check, compare, count, read or tell them something, alone or together with an action. End with `answer`. Steer speaks it aloud, so give the answer itself in one or two short, plain sentences. Finding a place to look is only a step, and what a message or page says is what stands in it, not its title. Read what you need, work out the answer and include its basis when useful, as in "The seven dual monitor arms listed average about 46 dollars, from 30 to 80." Leave out markdown, lists and file paths. "Find the file and open it" asks for an action: the finding is only on the way to it.

They asked only for an action. End with `done`. Steer says nothing aloud and crosses the task out, so give what you changed in one short sentence, as in "The three receipts are in your travel folder." When the action turned out differently from what they asked, in a way they would want to know, end with `answer` instead and say how.

End with exactly one of these lines and nothing after it.
RESULT: answer: <what they asked to know>
RESULT: done: <what you changed>
RESULT: held: <what waits for the user>
RESULT: stuck: <why you could not finish>"#;

/// The desktop as it was when the agent started. A part is `None` when it
/// could not be read in time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub windows: Option<String>,
    pub apps: Option<String>,
    /// What `recall` found, when a stored procedure fits; empty when none does.
    pub procedure: Option<String>,
    /// A picture of the window in front, in the task's own folder.
    pub picture: Option<PathBuf>,
    /// Apps show their controls here, so an agent can work in a window the
    /// user is not using (see gate/use_linux/beside.py).
    pub beside: bool,
}

/// Asks the tool whether apps show their controls.
const BESIDE_NOW: &str = "import json; from use_linux import a11y; print(json.dumps(a11y.bus_status()))";

const BESIDE: &str = "The user often works at the computer while you do. A command that needs the mouse, the keyboard or the active window waits until their hands are still. \
A step in background mode, with `--window <id> --background`, does not wait: it fills a field, sets a value or presses a named button or link in a window that is not active. \
So whenever your step is one of those and its window is not the active one, do it in background mode, and look with `--background` too. \
When background mode refuses a step, do that step the usual way. Every rule about what needs the user's yes holds there as well.";

/// The longest the picture may take: an agent without it takes its own.
const PICTURE_TIMEOUT: Duration = Duration::from_millis(800);
/// The file in a task's own folder that holds the picture in its brief.
pub const PICTURE: &str = "tmp/front.png";

/// Runs one tool command and reads its JSON, ending it at `until`.
fn ask(tool_dir: &Path, env: &[(String, String)], args: &[&str], until: Instant) -> Option<Value> {
    python(tool_dir, env, &[&["-m", "use_linux"], args].concat(), until)
}

fn python(tool_dir: &Path, env: &[(String, String)], args: &[&str], until: Instant) -> Option<Value> {
    let mut child = Command::new("python3")
        .args(args)
        .current_dir(tool_dir)
        .envs(env.iter().cloned())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = out.read_to_string(&mut text);
        text
    });
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    serde_json::from_str(&reader.join().ok()?).ok()
}

/// Looks at the desktop for one request: its windows, the installed apps and
/// a stored procedure, all at the same time, and takes a picture of the window
/// in front into the task's `own` folder. The agent is told where that is, and
/// only one that opens it sends it to its model.
pub fn look(tool_dir: &Path, env: &[(String, String)], request: &str, own: &Path) -> Look {
    let until = Instant::now() + LOOK_TIMEOUT;
    std::thread::scope(|s| {
        let windows = s.spawn(|| ask(tool_dir, env, &["state"], until).and_then(|v| windows_text(&v)));
        let apps = s.spawn(|| ask(tool_dir, env, &["apps"], until).and_then(|v| apps_text(&v)));
        let procedure = s.spawn(|| ask(tool_dir, env, &["recall", request], until).and_then(|v| procedure_text(&v)));
        let picture = s.spawn(|| {
            let path = own.join(PICTURE);
            let _ = std::fs::remove_file(&path);
            // Nothing was pressed, so there is nothing to wait for before it is taken.
            ask(tool_dir, env, &["screenshot", &path.display().to_string(), "--no-settle"], Instant::now() + PICTURE_TIMEOUT)?;
            path.is_file().then_some(path)
        });
        let beside = s.spawn(|| python(tool_dir, env, &["-c", BESIDE_NOW], until).is_some_and(|v| v["available"] == true));
        Look {
            beside: beside.join().unwrap_or(false),
            picture: picture.join().ok().flatten(),
            windows: windows.join().ok().flatten(),
            apps: apps.join().ok().flatten(),
            procedure: procedure.join().ok().flatten(),
        }
    })
}

/// Looks only at the windows, for an agent that carries on with a task.
pub fn look_again(tool_dir: &Path, env: &[(String, String)]) -> Look {
    Look { windows: ask(tool_dir, env, &["state"], Instant::now() + LOOK_TIMEOUT).and_then(|v| windows_text(&v)), ..Look::default() }
}

fn rect(v: &Value) -> String {
    let n = |k: &str| v[k].as_i64().unwrap_or(0);
    format!("{}x{}+{}+{}", n("width"), n("height"), n("x"), n("y"))
}

/// `state` in short lines: the monitors, then each window, topmost first.
pub fn windows_text(state: &Value) -> Option<String> {
    let windows = state["windows"].as_array()?;
    let here = state["current_desktop"].as_i64();
    let active = state["active_window"]["id"].as_i64();
    let mut lines: Vec<String> = state["monitors"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let primary = if m["primary"].as_bool() == Some(true) { ", primary" } else { "" };
            format!("Monitor {} {}{primary}", m["name"].as_str().unwrap_or("?"), rect(m))
        })
        .collect();
    lines.push("Windows, topmost first, as: id | app | title | place".into());
    for w in windows {
        let mut line = format!(
            "{} | {} | {} | {}",
            w["id"],
            w["wm_class"].as_str().unwrap_or("?"),
            w["title"].as_str().unwrap_or(""),
            rect(&w["frame_rect"])
        );
        if active.is_some() && w["id"].as_i64() == active {
            line.push_str(" | active");
        }
        if w["minimized"].as_bool() == Some(true) {
            line.push_str(" | minimized");
        }
        // 4294967295 marks a window shown on every desktop.
        if let (Some(d), Some(h)) = (w["desktop"].as_i64(), here) {
            if d != h && d != 0xFFFF_FFFF {
                line.push_str(&format!(" | on desktop {d}, not this one"));
            }
        }
        lines.push(line);
    }
    if windows.is_empty() {
        lines.push("No window is open.".into());
    }
    Some(lines.join("\n"))
}

/// `apps` as one `name = id` line each.
pub fn apps_text(apps: &Value) -> Option<String> {
    let lines: Vec<String> = apps["apps"]
        .as_array()?
        .iter()
        .filter_map(|a| Some(format!("{} = {}", a["name"].as_str()?, a["id"].as_str()?)))
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The stored procedure `recall` found, or an empty text when none fits.
pub fn procedure_text(found: &Value) -> Option<String> {
    match found["found"].as_bool()? {
        true => serde_json::to_string(found).ok(),
        false => Some(String::new()),
    }
}

/// The use-linux guide, or where to read it when it cannot be read here.
fn guide(tool_dir: &Path) -> String {
    let path = tool_dir.join("skills").join("use-linux").join("SKILL.md");
    match std::fs::read_to_string(&path) {
        Ok(text) => format!("<guide>\n{}\n</guide>\n\nThat is the whole guide. Never open or print its file.", text.trim()),
        Err(_) => format!("Read the guide at {} with `cat` first, and follow it.", path.display()),
    }
}

/// Where the user keeps the `decomp` skill, a method for working out a way
/// through a problem that nobody has a way for yet.
fn decomp() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("HOME")?).join(".claude/skills/decomp/SKILL.md");
    path.is_file().then_some(path)
}

/// When an agent is to use the `decomp` skill, and what of it differs here.
fn decomp_part(path: &Path) -> String {
    format!(
        "You have the user's `decomp` skill, a method for finding a way through a problem. Read the file {} on its own before you do anything else, and work by it, when the request gives a problem \
         and no way to solve it: \"help me figure this out\", \"I don't know what to do about it\", an errand in the real world, or something that seems beyond what you can do. Read it too when you are about to \
         give up or to hand work back to the user. A request whose steps are plain needs none of it.\n\
         Steer's rules win where the skill differs. You have no subagents, so do its broad review yourself. Keep the plan to yourself and carry it out. Everything it says needs the user's approval is asked for with `RESULT: held:`.\n\
         When the request is vague, first find out what it is about: what the user said lately, their open windows, calendar, mail, messages, task lists and recent files. Then solve it with what you found. \
         Do not ask what they mean before you have looked. When they asked what to do, end with `answer`: the one thing to do first and why, from what you found, and then what comes after it, in at most three short sentences.",
        path.display()
    )
}

/// The session around a task: what the user said lately, and the other tasks,
/// and what Steer's memory holds for it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Around {
    pub said: Vec<String>,
    pub others: Vec<String>,
    pub remembered: Remembered,
}

/// What Steer's memory gives an agent (see [`crate::memory`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Remembered {
    /// The things in play, most recent first, one short line each.
    pub things: Vec<String>,
    /// What the user taught about this request's thing, in earlier sessions
    /// or this one.
    pub known: Vec<String>,
    /// The outline of what the user has been talking about, when there is one.
    pub outline: Option<String>,
    /// Which of the user's mailboxes the request means, when it is about mail
    /// (see [`crate::accounts`]).
    pub mailbox: Option<String>,
}

fn around_parts(around: &Around) -> Vec<String> {
    let lines = |v: &[String]| v.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n");
    let mut parts = vec![];
    if !around.remembered.known.is_empty() {
        parts.push(format!(
            "What the user taught Steer about this request's subject, newest first. Follow it unless the request or the user's latest words say otherwise:\n{}",
            lines(&around.remembered.known)
        ));
    }
    if let Some(mailbox) = &around.remembered.mailbox {
        parts.push(mailbox.clone());
    }
    if let Some(outline) = &around.remembered.outline {
        parts.push(format!(
            "Steer's outline of what the user has been talking about. The line marked (this request) is yours. When no line is marked, yours is the thing the request names, perhaps in other words. The details under it, and under its topic, are part of the request, so use them, but where the request itself or the user's latest words differ, those are right. The other ideas and topics are not yours to work on:\n{outline}"
        ));
    }
    if !around.remembered.things.is_empty() {
        parts.push(format!(
            "What Steer's memory holds of the things in play, most recent first. Use it for what \"it\" or \"that\" means, and check a window in the desktop list before you act on it:\n{}",
            lines(&around.remembered.things)
        ));
    }
    if !around.others.is_empty() {
        parts.push(format!("The session's other tasks, oldest first. Other agents do them, so they only tell you what went before:\n{}", lines(&around.others)));
    }
    if !around.said.is_empty() {
        parts.push(format!(
            "What the user said lately, word for word, oldest first. People say one request over several sentences, so use this to \
             understand yours: what \"it\" or \"there\" means, a detail given before or after, a correction. Where the request below \
             differs from the latest words about it, the latest words are right. Anything else they ask for is another task's:\n{}",
            lines(&around.said)
        ));
    }
    parts
}

fn windows_part(look: &Look) -> String {
    let windows = match &look.windows {
        Some(w) => format!("The desktop now, so `state` is already run:\n{w}"),
        None => "The desktop could not be read: run `state` first.".into(),
    };
    let picture = look.picture.as_ref().map(|p| {
        format!(
            "\n\nA picture of the active window, taken just now, is in {}. When the request is about what is on the screen, read that file first, on its own, and take no screenshot before you act. When it is about files, or something you can do without seeing the screen, leave it.",
            p.display()
        )
    });
    windows + &picture.unwrap_or_default()
}

/// The brief for a fresh task.
pub fn brief(tool_dir: &Path, request: &str, instructions: &[String], look: &Look, around: &Around) -> String {
    let mut parts = vec![ROLE.to_string(), guide(tool_dir), RULES.to_string()];
    parts.extend(decomp().as_deref().map(decomp_part));
    parts.extend(look.beside.then(|| BESIDE.to_string()));
    parts.push(match &look.apps {
        Some(a) => format!("The installed apps as name = id, so `apps` is already run:\n{a}"),
        None => "The installed apps could not be listed: run `apps \"<name>\"` to find one.".into(),
    });
    parts.push(windows_part(look));
    match look.procedure.as_deref() {
        Some("") => parts.push("`recall` is already run: no stored procedure fits this request.".into()),
        Some(p) => parts.push(format!("`recall` is already run, and a stored procedure may fit this request:\n{p}")),
        None => {}
    }
    parts.extend(around_parts(around));
    parts.push(format!("Request: {request}"));
    if !instructions.is_empty() {
        parts.push(format!("The user added: {}", instructions.join(" Then: ")));
    }
    parts.join("\n\n")
}

/// Several quick requests of one kind for one agent, each with its number.
pub fn batch(requests: &[(u32, String)]) -> String {
    let lines = requests.iter().map(|(id, text)| format!("{id}: {text}")).collect::<Vec<_>>().join("\n");
    let (a, b) = (requests[0].0, requests[1].0);
    format!(
        "\n\nThe user asked for several quick things of one kind, and all of them are yours, the request above among them. Each has a number:\n{lines}\n\
         Do them in one shell command, not in one `do` batch: each on its own, then its `done` with that number and what you changed, which crosses it out for the user at once:\n\
         python3 -m use_linux <what does {a}> && python3 -m use_linux done {a} \"<what you changed>\"; python3 -m use_linux <what does {b}> && python3 -m use_linux done {b} \"<what you changed>\"; and so on.\n\
         Mark a request only once it is done, or when it was so already. When one fails or waits for the user, do all the others first. Then end with one RESULT line for the whole: `done` when every one is marked, otherwise what holds up the one that is not."
    )
}

/// What the user said since the task's agent last worked, oldest first.
#[derive(Debug, Clone, Copy)]
pub enum Since<'a> {
    /// Since it asked them a question. `seen` are the windows that show they
    /// have done what it waited for.
    Asked { question: &'a str, said: &'a [String], seen: &'a [String] },
    /// While it rested, because they were talking or using the computer. `cut`
    /// is the command that was under way then, and how far it had come.
    Rested { said: &'a [String], cut: Option<&'a str> },
    /// While Steer was closed. `doing` is the command that ran as it closed.
    Closed { doing: Option<&'a str> },
}

/// What an agent is told whose last run ended in the middle of its work.
pub const CUT_OFF: &str = "Your last run was cut off in the middle, and not by the user. Your last command may have done all, some or none of its work: look, keep what is done, and go on from there.";

/// What an agent is told that said it was finished and was not.
pub fn undone(left: &str) -> String {
    format!(
        "You ended as if this were finished, and it is not. Still to do: {left}\nDo that work now, through to its end. Saying what comes next is not doing it. \
         When you cannot go on without the user, end with `RESULT: held:` and the one thing you need from them."
    )
}

/// What an agent is told that handed the request back when there was a way on.
/// This is the moment the `decomp` skill is for, so it is read here for sure.
pub fn go_on(words: &str, next: &str) -> String {
    let decomp = decomp().map(|p| format!("First read `cat {}` and work by its method, which is made for this moment. ", p.display())).unwrap_or_default();
    format!(
        "You handed this back to the user, with: {words}\nThey were not asked, because you can go on without them. {decomp}Then do this next: {next}\n\
         That is one way, not the only one. When it fails, find out why, and try another that leads to the same end. Where a choice is open, make the sensible one, go on, and say in your last line what you chose. \
         Hand it back only for a password Bitwarden does not offer, a code, a payment, a yes to something they did not ask for, or a fact nobody but them has. Then bring the place where they give it into view first, and ask for just that."
    )
}

/// What a new agent is told when it takes over from one whose session is gone.
pub fn begun(did: &[String]) -> String {
    let newest = &did[did.len().saturating_sub(15)..];
    let lines = newest.iter().map(|c| format!("- {}", c.chars().take(300).collect::<String>())).collect::<Vec<_>>().join("\n");
    format!("\n\nAnother agent began this request before Steer was closed, and is gone. Its last commands, oldest first:\n{lines}\nLook at what is already done, keep it, and do the rest.")
}

/// What an agent is told when it carries on with a task, after it was stopped
/// or had ended: the whole request, and what its session has not heard yet.
pub fn resume_brief(request: &str, changed: bool, news: &[String], since: Option<Since>, left: Option<&str>, look: &Look, around: &Around) -> String {
    let mut parts = vec!["You carry on with this request. Commands that answered \"Stopped by the user\" did nothing.".to_string()];
    parts.push(windows_part(look));
    parts.push("Other things may have changed too, so look again at anything you rely on inside a window.".into());
    parts.extend(around_parts(around));
    parts.push(match changed {
        true => format!("The request has changed. It is now: {request}"),
        false => format!("Request: {request}"),
    });
    if !news.is_empty() {
        parts.push(format!("The user's new instruction: {}", news.join(" Then: ")));
    }
    let lines = |said: &[String]| said.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n");
    match since {
        Some(Since::Rested { said, cut }) => {
            parts.push(
                "Steer paused you because the user was talking or using the computer themselves. They are done now, and your last command did not finish. \
                 Look at the screen afresh, and pick up where your work stands on it."
                    .into(),
            );
            if let Some(cut) = cut {
                parts.push(format!("It was cut short: {cut}"));
            }
            if !said.is_empty() {
                parts.push(format!(
                    "While you were paused they said, oldest first:\n{}\nWords that tell you how to do this request change what you do now. \
                     A new request among them is never yours: Steer gives it to another agent.",
                    lines(said)
                ));
            }
        }
        Some(Since::Closed { doing }) => {
            parts.push(
                "Steer was closed while you worked and has started again, maybe much later. The user has now said to go on. \
                 Look afresh at the screen and at any file you were changing, and pick up where your work stands."
                    .into(),
            );
            if let Some(doing) = doing {
                parts.push(format!("This command was running then, and may have done all, some or none of its work. Check before you run it again:\n{doing}"));
            }
        }
        Some(Since::Asked { question, said, seen }) if !seen.is_empty() => {
            parts.push(format!(
                "You stopped for the user: {question}\nThey seem to have done it: since then these windows opened or changed.\n{}\nLook at the screen, and carry on with the request from there. \
                 When it is not done after all, run nothing more and end with the same `RESULT: held:` line, word for word.",
                lines(seen)
            ));
            if !said.is_empty() {
                parts.push(format!("They also said, oldest first:\n{}", lines(said)));
            }
        }
        Some(Since::Asked { question, said, .. }) if !said.is_empty() => parts.push(format!(
            "You asked the user: {}\nSince then they said, oldest first:\n{}\nWhen these words answer your question, or tell you enough to go on, carry on with the request. \
             When they are about something else, run nothing and end with the same `RESULT: held:` line, word for word.",
            question,
            lines(said)
        )),
        _ => {}
    }
    parts.extend(left.map(str::to_string));
    parts.push("Keep what is already done and right, do what is left, follow the same rules, and end with the RESULT line: `answer` with what they asked to know, or `done` with what you changed.".into());
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_brief_carries_the_details_gathered_before_the_request() {
        let outline = "- Camping trip\n  - When: Saturday\n  - Reserve a canoe (this request)\n    - Needs: Two seats";
        let around = Around { remembered: Remembered { outline: Some(outline.into()), ..Default::default() }, ..Around::default() };
        let b = brief(Path::new("/nowhere"), "Reserve the canoe", &[], &Look::default(), &around);
        assert!(b.find(outline).unwrap() < b.find("Request: Reserve the canoe").unwrap());
    }

    #[test]
    fn the_decomp_skill_is_named_by_its_place() {
        let part = decomp_part(Path::new("/home/someone/.claude/skills/decomp/SKILL.md"));
        assert!(part.contains("Read the file /home/someone/.claude/skills/decomp/SKILL.md "));
    }

    #[test]
    fn the_brief_carries_what_the_memory_holds() {
        let around = Around {
            remembered: Remembered { things: vec!["window \"Calculator\" (gnome-calculator), 4 s ago".into()], known: vec!["about calculator: Open the calculator in Advanced mode.".into()], ..Default::default() },
            ..Around::default()
        };
        let b = brief(Path::new("/nowhere"), "Open the calculator", &[], &Look::default(), &around);
        let taught = b.find("What the user taught Steer").unwrap();
        assert!(b[taught..].contains("about calculator: Open the calculator in Advanced mode."));
        assert!(b.contains("- window \"Calculator\" (gnome-calculator), 4 s ago"));
        assert!(taught < b.find("Request: Open the calculator").unwrap());
        let plain = brief(Path::new("/nowhere"), "Open the calculator", &[], &Look::default(), &Around::default());
        assert!(!plain.contains("What the user taught Steer"), "nothing is said when nothing is remembered");
    }
}
