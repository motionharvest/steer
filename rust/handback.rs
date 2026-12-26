//! Whether a task handed back to the user has to be.
//!
//! An agent can ask for what it could have found out, or give up at the first
//! thing in its way. Being told not to is not enough: a quick model at work on
//! a short request passes over it. So before a question or a failure reaches
//! the user, Haiku reads what was asked beside what the agent ran and said.
//! When there is a way on that needs nobody, it names it, and the worker sends
//! the agent back to take it.
//!
//! And while a task does wait for the user, the windows are watched: one that
//! shows they have done their part, such as an inbox where a sign-in page was,
//! has the agent go on without being told.

use crate::haiku::{first, Haiku};
use crate::judge::{asked, Ended};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(8);

const REVIEW: &str = r#"An agent works by itself on a person's computer: it sees the screen, clicks, types, uses every app and website the person is signed in to, searches the web, reads and writes files and runs commands. It was given a spoken request and now hands it back to the person, with a question or because it is stuck. The person wants to be asked only for what nobody else can give. You get the request, what was added later, what the person said lately, the commands the agent ran, and its last words. Decide who has the next move.

The person's move, only these:
- A code or a payment form that is on the screen now.
- A password or a sign-in, once the agent has tried Bitwarden, the password manager in the browser, or says that it is locked, offers no login for that account, or that the site refused the login.
- A yes to something that reaches other people, costs money or cannot be undone, and that they did not ask for in the request.
- A fact or a wish that only they have, that the work cannot go on without, and that is not on the computer, not in what they said, and has no sensible default. The request must be too bare to start on, or the agent must have looked where it would be.
- Something to do with their hands or in the room.
- They took the mouse back, or told the agent to wait or stop.

The agent's move, everything else:
- It asks the person to click, open, switch or choose something on the screen that it can do itself, such as another account in an account menu.
- It asks which file, window, page, project, branch or recording, and has not looked, or looked in one place only. The newest, the open one, or the one that fits what was said is the answer.
- It asks how wide, how many, what style or which kind, where a sensible choice can be made and said.
- The answer is already in the request or in what the person said lately.
- One tool, button, page or command did not work, and another way to the same end was not tried: another app, the web, a file, a command, a small program.
- It asks the person to sign in or for a password, and neither its commands nor its words show that it tried Bitwarden. The person lets it choose the login Bitwarden offers under the field, so that is what it does next. It never types a password or opens the vault.
- It misread a rule as a ban on what the request plainly asks for.
- Something is still under way, such as a build, an upload or another agent's work: it waits, looks again and goes on.
- It did part of the work and names what is left.

"next" is what the agent does next: one or two short sentences, starting with a verb, naming the first place to look or the other way to try, from what you were given. Never have it guess a password, confirm what the person did not ask for, or send anything to somebody the request does not name.

Answer with one JSON object and nothing else: {"why": "<at most twelve words>", "who": "person"} or {"why": "...", "who": "agent", "next": "..."}"#;

const CLEARED: &str = r#"An assistant works on a person's computer and has stopped until the person does or answers something. You get the request, what it waits for, and the windows that opened or changed their title since. Decide whether one of them shows that the person has now done what it waits for, or most likely has.

- It waits for a sign-in, and a window now shows that account from the inside, such as its inbox: yes. Its name need only fit: "Inbox - ann@riverschool.example - River School Mail" is the River School account. Pages before it, such as "Welcome" or a code page, take nothing away from that.
- Only a sign-in, password or code page: no. The inbox of a different account, such as "Inbox - ann@home.example" when it waits for River School: no.
- It waits for a page, a file or an app to be opened, and that is now open: yes.
- It waits for an answer in words, a choice or a permission: no, a window cannot give it.
- The windows have nothing to do with it: no.

Answer with one JSON object and nothing else: {"why": "<at most ten words>", "done": true} or {"why": "...", "done": false}"#;

/// Whether the last words ask for a yes to something that reaches others, costs
/// money or cannot be undone. That is always the user's, whatever Haiku says.
fn asks_leave(words: &str) -> bool {
    static ASKS: OnceLock<Regex> = OnceLock::new();
    let asks = ASKS.get_or_init(|| {
        Regex::new(
            r"(?i)\b(should|may|shall|can|could) i\b|\b(do|would) you (want|like) (me )?to\b|\b(is it|are you) (ok|okay|fine|alright|happy|ready|sure)\b|\b(confirm|approve|permission|approval|go-ahead)\b",
        )
        .unwrap()
    });
    static GRAVE: OnceLock<Regex> = OnceLock::new();
    let grave = GRAVE.get_or_init(|| {
        Regex::new(r"(?i)\b(send|sent|post|publish|reply|email|message|share|invite|buy|order|purchase|pay|payment|place|book|reserve|checkout|subscribe|donate|transfer|bid|sell|list|delet\w*|remov\w*|eras\w*|wip\w*|overwrit\w*|reset|format|uninstall|cancel|submit)\b").unwrap()
    });
    // "Which branches should I merge?" asks for a choice; "Should I merge them?" for leave.
    static CHOICE: OnceLock<Regex> = OnceLock::new();
    let choice = CHOICE.get_or_init(|| Regex::new(r"(?i)\b(which|what|where|who|how)\b[^.?!]*\?").unwrap());
    static WORK: OnceLock<Regex> = OnceLock::new();
    let work = WORK.get_or_init(|| Regex::new(r"(?i)\b(sign|push|merge|deploy|call|install)\b").unwrap());
    let last = words.rsplit("RESULT:").next().unwrap_or(words);
    asks.is_match(last) && (grave.is_match(last) || work.is_match(last) && !choice.is_match(last))
}

/// Says what the agent can still do by itself, or `None` when it is the
/// user's move. The second is what the user said lately.
pub type Review = Arc<dyn Fn(&Ended, &[String]) -> Option<String> + Send + Sync>;

/// Whether the windows seen since show that what a task waits for is done:
/// its request, what it asked, and their titles.
pub type Cleared = Arc<dyn Fn(&str, &str, &[String]) -> bool + Send + Sync>;

fn object(answer: &str) -> Option<Value> {
    serde_json::from_str(answer.get(answer.find('{')?..=answer.rfind('}')?)?).ok()
}

fn next(answer: &str) -> Option<String> {
    let v = object(answer)?;
    let next = v["next"].as_str().map(str::trim).filter(|n| !n.is_empty())?;
    (v["who"] == "agent").then(|| next.to_string())
}

/// The review that asks Haiku. Without an answer the user is asked.
pub fn review() -> Review {
    let haiku = Mutex::new(Haiku::new(REVIEW));
    Arc::new(move |e, said| {
        if asks_leave(e.words) {
            return None;
        }
        let mut q = asked(e);
        q["said_lately"] = json!(said);
        let job = haiku.lock().unwrap().ask(&q.to_string());
        next(&first(&[job], LIMIT).ok().flatten()?)
    })
}

/// Asks Haiku. Without an answer the task waits on.
pub fn cleared() -> Cleared {
    let haiku = Mutex::new(Haiku::new(CLEARED));
    Arc::new(move |request, waits_for, windows| {
        let job = haiku.lock().unwrap().ask(&json!({ "request": request, "waits_for": waits_for, "windows": windows }).to_string());
        first(&[job], LIMIT).ok().flatten().and_then(|a| object(&a)).is_some_and(|v| v["done"] == true)
    })
}

/// A window's title without what changes by itself, such as a count of unread
/// mail or a turning sign, so each is looked at once.
pub fn steady(title: &str) -> String {
    title.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_way_on_sends_the_agent_back() {
        assert_eq!(next(r#"Sure: {"who": "agent", "next": " Open the account menu. "}"#).as_deref(), Some("Open the account menu."));
        for a in [r#"{"who": "person"}"#, r#"{"who": "person", "next": "Wait."}"#, r#"{"who": "agent", "next": ""}"#, r#"{"who": "agent"}"#, "no idea"] {
            assert_eq!(next(a), None, "{a}");
        }
    }

    #[test]
    fn a_yes_to_something_grave_is_always_asked_for() {
        for w in ["The order comes to 31 dollars. Should I place it?", "RESULT: held: The reply is on the screen. Do you want me to send it?", "May I delete the old backup?", "Please confirm the payment.", "Is it okay to post this?", "Should I merge the branches now?"] {
            assert!(asks_leave(w), "{w}");
        }
        for w in ["Which video should I use?", "Which branches and engine should I merge?", "Please open the garden account so I can send her message there.", "What location should the map be centered on?", "I sent nothing.\nRESULT: held: Which project should I open?"] {
            assert!(!asks_leave(w), "{w}");
        }
    }

    #[test]
    fn a_title_that_only_counts_or_turns_is_the_same() {
        assert_eq!(steady("⠸ Notes (3)"), steady("⠴ Notes (12)"));
        assert_ne!(steady("Sign in - Mail"), steady("Inbox (3) - ann@garden.example - Mail"));
    }
}
