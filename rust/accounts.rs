//! Which of the user's mailboxes a request means.
//!
//! The user names a mailbox in his own way ("my Gmail", "my work email"), or
//! names none and means the one he uses at that hour. The mailboxes, the names
//! he gives them and the hours each is his are kept in `accounts.json` in
//! Steer's state folder on this computer, and nowhere else:
//!
//! { "accounts": [{ "name": "School", "names": ["school", "college"], "open": "https://mail.example/?user=me" }],
//!   "hours": [{ "days": "weekdays", "from": "09:00", "to": "17:00", "account": "School" }] }
//!
//! `open` is a web address, or the id of an installed app. `days` is weekdays,
//! weekends or every day.
//!
//! A name said right before a mail word, or an hour that is covered, settles
//! the mailbox here, in code. For the rest the task's agent asks the user once,
//! and ends with an `ACCOUNT: <name or time> = <mailbox>` line, which is kept.
//! The file is read again for each request, so an edit by hand counts at once.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// A day runs from 5 in the morning to 5 the next, so an hour past midnight
/// still belongs to the evening before it.
const DAY_STARTS: u32 = 5 * 60;
const DAY: u32 = 24 * 60;

/// The words that say a request is about mail, and those that may stand with them.
const MAIL: [&str; 7] = ["mail", "email", "emails", "gmail", "outlook", "inbox", "mailbox"];
const WITH_MAIL: [&str; 2] = ["account", "accounts"];

/// The words that may stand before "Gmail" when nothing else names it. After
/// any other, as in "my school Gmail", it may be a mailbox not known yet.
const PLAIN: [&str; 26] = [
    "my", "our", "the", "a", "in", "on", "to", "from", "of", "with", "using", "check", "open", "read", "show", "see", "use", "up", "at", "new", "unread", "latest", "recent", "last", "and", "me",
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    #[serde(default)]
    pub names: Vec<String>,
    pub open: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Hours {
    pub days: String,
    pub from: String,
    pub to: String,
    pub account: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Book {
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub hours: Vec<Hours>,
}

/// A moment as the hours see it: the day of the week, 0 for Sunday, and the
/// minutes since midnight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moment {
    pub weekday: u32,
    pub minute: u32,
}

impl Moment {
    pub fn now() -> Moment {
        // SAFETY: localtime_r only writes the struct it is given.
        let tm = unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            let t = libc::time(std::ptr::null_mut());
            libc::localtime_r(&t, &mut tm);
            tm
        };
        Moment { weekday: tm.tm_wday as u32, minute: (tm.tm_hour * 60 + tm.tm_min) as u32 }
    }

    /// Whether the day is a weekend day, and the minutes since it started.
    fn in_day(self) -> (bool, u32) {
        let day = if self.minute < DAY_STARTS { (self.weekday + 6) % 7 } else { self.weekday };
        (day == 0 || day == 6, (self.minute + DAY - DAY_STARTS) % DAY)
    }
}

/// "HH:MM" as minutes since the day started.
fn clock(text: &str) -> Option<u32> {
    let (h, m) = text.split_once(':')?;
    let (h, m): (u32, u32) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    (h <= 24 && m < 60).then(|| (h * 60 + m + DAY - DAY_STARTS) % DAY)
}

fn clock_text(minute: u32) -> String {
    let m = (minute + DAY_STARTS) % DAY;
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// A stretch of the week no hours cover, and what to call it.
#[derive(Debug, Clone, PartialEq)]
pub struct Gap {
    pub label: String,
    hours: Hours,
}

fn words(text: &str) -> Vec<String> {
    let text = text.to_lowercase().replace("e-mail", "email").replace("g-mail", "gmail").replace('’', "'").replace("'s", "");
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

fn mail_word(w: &str) -> bool {
    MAIL.contains(&w)
}

impl Book {
    fn find(&self, name: &str) -> Option<&Account> {
        let name = words(name);
        self.accounts.iter().find(|a| words(&a.name) == name).or_else(|| self.accounts.iter().find(|a| a.names.iter().any(|n| words(n) == name)))
    }

    /// The one mailbox a request names, by a name of it said right before a
    /// mail word, or by a mail word that is itself its name. `None` when it
    /// names none, or more than one, or says which one it does not mean.
    pub fn named(&self, request: &str) -> Option<&Account> {
        let said = words(request);
        if said.iter().any(|w| ["not", "except", "instead"].contains(&w.as_str())) {
            return None;
        }
        let with_mail = |w: &str| mail_word(w) || WITH_MAIL.contains(&w);
        let mut found: Vec<&Account> = vec![];
        let mut i = 0;
        while i < said.len() {
            if !with_mail(&said[i]) {
                i += 1;
                continue;
            }
            let start = i;
            while i < said.len() && with_mail(&said[i]) {
                i += 1;
            }
            let before = &said[..start];
            // The longest name wins, so "garden club" is not taken for "garden".
            let names = |a: &Account| std::iter::once(&a.name).chain(&a.names).map(|n| words(n)).collect::<Vec<_>>();
            let ends = self
                .accounts
                .iter()
                .flat_map(|a| names(a).into_iter().map(move |n| (n, a)))
                .filter(|(n, _)| !n.is_empty() && !n.iter().all(|w| mail_word(w)))
                // A name may hold the mail word itself, as in "work email".
                .filter(|(n, _)| before.ends_with(n) || (mail_word(&n[n.len() - 1]) && said[..i].ends_with(n)))
                .max_by_key(|(n, _)| n.len());
            // "Garden and Choir email" may name two.
            if ends.as_ref().is_some_and(|(n, _)| before.strip_suffix(&n[..]).and_then(|b| b.last()).is_some_and(|w| w == "and" || w == "or")) {
                return None;
            }
            let plain = before.last().is_none_or(|w| PLAIN.contains(&w.as_str()));
            let own = || said[start..i].iter().find_map(|w| self.accounts.iter().find(|a| names(a).iter().any(|n| n.len() == 1 && n[0] == *w)));
            // "The Gmail account, on the Garden's chat" says which service it is
            // and whose: only "my Gmail" is the name of one mailbox then.
            let whose = |a: &Account| {
                let others = self.accounts.iter().filter(|o| o.name != a.name).flat_map(|o| names(o));
                before.last().is_none_or(|w| w != "my") && others.filter(|n| !n.is_empty() && !n.iter().any(|w| mail_word(w))).any(|n| said.windows(n.len()).any(|w| w == n))
            };
            let own = || own().filter(|a| !whose(a));
            if let Some(a) = ends.map(|(_, a)| a).or_else(|| if plain { own() } else { None }) {
                if !found.contains(&a) {
                    found.push(a);
                }
            }
        }
        match found[..] {
            [one] => Some(one),
            _ => None,
        }
    }

    /// The mailbox the user means at a moment when he names none, or the
    /// stretch round it that no hours cover.
    pub fn at(&self, when: Moment) -> Result<&Account, Gap> {
        let (weekend, minute) = when.in_day();
        let (mut from, mut to) = (0, DAY);
        for h in &self.hours {
            let day = match h.days.as_str() {
                "weekdays" => !weekend,
                "weekends" => weekend,
                _ => true,
            };
            let (Some(a), Some(b), Some(account)) = (clock(&h.from), clock(&h.to), self.find(&h.account)) else { continue };
            let b = if b == 0 { DAY } else { b };
            if !day || a >= b {
                continue;
            }
            if (a..b).contains(&minute) {
                return Ok(account);
            }
            if b <= minute {
                from = from.max(b);
            } else {
                to = to.min(a);
            }
        }
        let (days, day) = if weekend { ("weekends", "weekend") } else { ("weekdays", "weekday") };
        let label = match (from, to) {
            (0, DAY) => days.to_string(),
            (0, _) => format!("{day} mornings"),
            (_, DAY) => format!("{day} evenings"),
            _ => format!("{days} from {} to {}", clock_text(from), clock_text(to)),
        };
        Err(Gap { label, hours: Hours { days: days.into(), from: clock_text(from), to: clock_text(to), account: String::new() } })
    }
}

/// The `ACCOUNT: <name or time> = <mailbox>` lines of an agent's last message.
pub fn lines(report: &str) -> Vec<(String, String)> {
    static LINE: OnceLock<Regex> = OnceLock::new();
    let line = LINE.get_or_init(|| Regex::new(r"(?im)^\W*ACCOUNT:\s*([^=\n]+?)\s*=\s*(\S.*?)\s*$").unwrap());
    let clean = |s: &str| s.trim_matches(['`', '*', '"', ' ']).to_string();
    line.captures_iter(report).map(|c| (clean(&c[1]), clean(&c[2]))).collect()
}

/// The user's mailboxes, kept in one file.
pub struct Accounts {
    path: PathBuf,
    state: Mutex<Asked>,
}

/// What this session's tasks were told, so only they can teach something new.
#[derive(Default)]
struct Asked {
    told: HashSet<u32>,
    /// The uncovered time a task's agent was told to ask about.
    gaps: HashMap<u32, Gap>,
}

impl Accounts {
    pub fn new(path: &Path) -> Accounts {
        Accounts { path: path.to_path_buf(), state: Mutex::default() }
    }

    /// The book, empty when there is no file yet, or `None` when the file
    /// cannot be read, so that it is never written over.
    fn book(&self) -> Option<Book> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str(&text).ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Book::default()),
            Err(_) => None,
        }
    }

    fn save(&self, book: &Book) -> std::io::Result<()> {
        let tmp = self.path.with_extension("json.tmp");
        let _ = std::fs::remove_file(&tmp);
        // It holds the user's addresses, so only he can read it.
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        writeln!(f, "{}", serde_json::to_string_pretty(book)?)?;
        std::fs::rename(&tmp, &self.path)
    }

    /// What a task's agent is told about the mailboxes, or `None` when its
    /// request is not about mail.
    pub fn for_request(&self, task: u32, request: &str, when: Moment) -> Option<String> {
        if !words(request).iter().any(|w| mail_word(w)) {
            return None;
        }
        let book = self.book()?;
        let mut state = self.state.lock().unwrap();
        state.told.insert(task);
        // A task that asked about a time still has that to keep, though its
        // request may name the mailbox by now.
        let mut keep = state.gaps.get(&task).map(|g| kept(&g.label)).unwrap_or_default();
        if let Some(a) = book.named(request) {
            let settled = format!(
                "The mailbox this request means is settled: {}. Open it with `{}`, and open no other mailbox. {SWITCH}{}",
                a.name,
                how(a),
                self::others(&book, a)
            );
            return Some(if keep.is_empty() { settled } else { format!("{settled}\n{keep}") });
        }
        let list = match book.accounts.is_empty() {
            true => "- none is known yet".to_string(),
            false => book
                .accounts
                .iter()
                .map(|a| format!("- {} (he calls it: {}): `{}`", a.name, if a.names.is_empty() { a.name.clone() } else { a.names.join(", ") }, how(a)))
                .collect::<Vec<_>>()
                .join("\n"),
        };
        let now = match book.at(when) {
            Ok(a) => format!("It calls it nothing, as in \"my email\": at this hour that is {}, and no other.", a.name),
            Err(gap) => {
                let ask = format!(
                    "It calls it nothing, as in \"my email\": which one he means on {0} is not known. Do not guess: open nothing and end with `RESULT: held: Which email do you want on {0}?`",
                    gap.label
                );
                keep = kept(&gap.label);
                state.gaps.insert(task, gap);
                ask
            }
        };
        let mut parts = vec![
            "When this request needs one of the user's own mailboxes, these are the ones Steer knows, each with the command that opens it:".to_string(),
            list,
            "Take the first of these that fits, and open that mailbox and no other. What the user taught Steer about a mailbox comes before them.".into(),
            "1. The request calls it by one of those names, or by a word that sounds like one: that mailbox. \
             A service's name, such as Gmail, may only say what kind it is: when the request names another of these as well, as in \"the Gmail account, on the garden club's chat\", that other one is meant."
                .into(),
            "2. The request goes on with a message or a mailbox that is already open: that mailbox.".into(),
            "3. It calls it something else, as in \"my school email\": do not guess. Open nothing and end with `RESULT: held: Which email is your school one?`, in his word. \
             Once he has answered, write this line just before your last RESULT line, so he is never asked again: `ACCOUNT: school = <the mailbox's name in the list>`."
                .into(),
            format!("4. {now}"),
        ];
        parts.push(SWITCH.into());
        if !keep.is_empty() {
            parts.push(keep);
        }
        parts.push(
            "When his answer is a mailbox that is not in the list, put its web address in place of the name, such as `ACCOUNT: school = https://mail.google.com/mail/u/?authuser=<its address>` for a Gmail one. \
             Ask him for the address when you do not have it."
                .into(),
        );
        Some(parts.join("\n"))
    }

    /// Keeps what a task's agent learned: a new name for a mailbox, a new
    /// mailbox, or whose a time that was asked about is. Returns whether it
    /// was kept. What is already known is never changed by an agent.
    pub fn learn(&self, task: u32, called: &str, account: &str) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(mut book) = self.book().filter(|_| state.told.contains(&task)) else { return false };
        let gap = state.gaps.get(&task).filter(|g| words(&g.label) == words(called)).cloned();
        if words(called).is_empty() || (gap.is_none() && book.find(called).is_some()) {
            return false;
        }
        let known = book.find(account).map(|a| a.name.clone()).or_else(|| book.accounts.iter().find(|a| a.open == account).map(|a| a.name.clone()));
        let name = match known {
            Some(name) => name,
            None if account.starts_with("https://") && !account.contains(['"', '`', '$', '\\', ' ']) => {
                // A time says nothing to call it by, so its address is its name.
                let name = if gap.is_some() { account.rsplit(['=', '/']).find(|p| !p.is_empty()).unwrap_or(account) } else { called };
                book.accounts.push(Account { name: name.into(), names: vec![], open: account.into() });
                name.to_string()
            }
            None => return false,
        };
        match gap {
            Some(g) if book.hours.iter().any(|h| (&h.days, &h.from, &h.to) == (&g.hours.days, &g.hours.from, &g.hours.to)) => return false,
            Some(g) => book.hours.push(Hours { account: name, ..g.hours }),
            None => {
                if let Some(a) = book.accounts.iter_mut().find(|a| a.name == name && words(&a.name) != words(called)) {
                    a.names.push(called.to_lowercase());
                }
            }
        }
        let saved = self.save(&book).is_ok();
        if saved {
            state.gaps.remove(&task);
        }
        saved
    }
}

/// What an agent does when the mailbox does not come up by itself.
const SWITCH: &str = "When the page shows another account, switch to this one yourself: click the account picture at the top right and choose it. \
Its chat and calendar are reached the same way. When it then asks for a password, sign in with Bitwarden as Steer's rules say. Only when that does not work, or it asks for a code, leave that page in view and end with `RESULT: held: Please sign in to <the mailbox's name>.`";

/// The request is a short form of what was said, and may have lost whose
/// mailbox it is. Only a mail service's own name leaves that open.
fn others(book: &Book, settled: &Account) -> String {
    if !settled.names.iter().chain([&settled.name]).any(|n| words(n).iter().all(|w| mail_word(w))) {
        return String::new();
    }
    let list = book.accounts.iter().filter(|a| a.name != settled.name).map(|a| format!("- {} (he calls it: {}): `{}`", a.name, a.names.join(", "), how(a))).collect::<Vec<_>>().join("\n");
    format!("\nBut a service's name may only say what kind of mailbox it is. When the user's own words for this request, given below, also name one of these, as in \"the Gmail account, on the garden club's chat\", that one is meant instead:\n{list}")
}

/// The command that opens a mailbox.
fn how(a: &Account) -> String {
    let verb = if a.open.starts_with("https://") || a.open.starts_with("http://") { "open" } else { "ready" };
    format!("python3 -m use_linux {verb} \"{}\"", a.open)
}

fn kept(label: &str) -> String {
    format!("When you asked him which email he wants on {label} and he has answered, write this line just before your last RESULT line, so he is never asked again: `ACCOUNT: {label} = <the mailbox's name>`.")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TUESDAY: u32 = 2;
    const SATURDAY: u32 = 6;

    fn moment(weekday: u32, hour: u32) -> Moment {
        Moment { weekday, minute: hour * 60 }
    }

    /// Made-up mailboxes, shaped as a person's are: one app, three web ones,
    /// and a mail service's name that means one of them.
    fn book() -> Book {
        let account = |name: &str, names: &[&str], open: &str| Account { name: name.into(), names: names.iter().map(|n| n.to_string()).collect(), open: open.into() };
        Book {
            accounts: vec![
                account("Work", &["work", "outlook", "office"], "WebApp-Example.desktop"),
                account("Home", &["gmail", "personal"], "https://mail.example/?user=home"),
                account("Garden", &["garden", "garden club"], "https://mail.example/?user=garden"),
                account("Choir", &["choir"], "https://mail.example/?user=choir"),
            ],
            hours: vec![Hours { days: "weekdays".into(), from: "09:00".into(), to: "17:00".into(), account: "Work".into() }],
        }
    }

    fn kept_in(name: &str, book: &Book) -> (Accounts, PathBuf) {
        let path = std::env::temp_dir().join(format!("steer-accounts-{name}-{}.json", std::process::id()));
        let accounts = Accounts::new(&path);
        accounts.save(book).unwrap();
        (accounts, path)
    }

    #[test]
    fn a_name_before_a_mail_word_settles_the_mailbox() {
        let b = book();
        for (request, want) in [
            ("Check my Gmail", Some("Home")),
            ("Open my Garden mail", Some("Garden")),
            ("Check my garden club's e-mail", Some("Garden")),
            ("Check my Choir email for a new song", Some("Choir")),
            ("Check my Choir Gmail inbox", Some("Choir")),
            ("Open Outlook", Some("Work")),
            ("Check my work email", Some("Work")),
            ("Check my Gmail for a message from the Garden", Some("Home")),
            ("Email the choir from my Gmail", Some("Home")),
            ("Message Ann inside the Gmail account", Some("Home")),
            // The service, and whose it is: the agent is given the list.
            ("Message Ann on the Garden Club group chat, directly inside the Gmail account", None),
            // No name, a name not known, or two: not settled here.
            ("Check my email", None),
            ("Check my school Gmail", None),
            ("Check my school email", None),
            ("Check my Garden and Choir email", None),
            ("Check my Garden email and my Choir email", None),
            ("Check my email, not my Gmail", None),
            ("Open the garden photos", None),
        ] {
            let got = b.named(request).map(|a| a.name.as_str());
            assert_eq!(got, want, "{request}");
        }
    }

    #[test]
    fn the_hour_settles_mail_with_no_name_and_the_rest_of_the_week_is_a_gap() {
        let b = book();
        assert_eq!(b.at(moment(TUESDAY, 9)).unwrap().name, "Work");
        assert_eq!(b.at(moment(TUESDAY, 16)).unwrap().name, "Work");
        let gap = |w, h| b.at(moment(w, h)).unwrap_err().label;
        assert_eq!(gap(TUESDAY, 17), "weekday evenings");
        assert_eq!(gap(SATURDAY, 1), "weekday evenings", "an hour past midnight is still Friday evening");
        assert_eq!(gap(TUESDAY, 7), "weekday mornings");
        assert_eq!(gap(SATURDAY, 10), "weekends");
        assert_eq!(gap(1, 1), "weekends", "an hour past midnight on Sunday is still the weekend");
    }

    #[test]
    fn an_agent_is_told_one_mailbox_and_no_other() {
        let (accounts, path) = kept_in("told", &book());
        let named = accounts.for_request(1, "Check my Choir email", moment(TUESDAY, 10)).unwrap();
        assert!(named.contains("settled: Choir") && named.contains("open \"https://mail.example/?user=choir\""));
        assert!(!named.contains("user=home") && !named.contains("WebApp-Example"), "no other mailbox is even mentioned");
        let hour = accounts.for_request(2, "Check my email", moment(TUESDAY, 10)).unwrap();
        assert!(hour.contains("at this hour that is Work, and no other") && hour.contains("ready \"WebApp-Example.desktop\""));
        assert_eq!(accounts.for_request(3, "Open the calculator", moment(TUESDAY, 10)), None);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_time_not_covered_is_asked_once_and_kept() {
        let (accounts, path) = kept_in("time", &book());
        let evening = moment(TUESDAY, 20);
        assert!(accounts.for_request(1, "Check my email", evening).unwrap().contains("RESULT: held: Which email do you want on weekday evenings?"));
        // The answer changed the request, and the time is still to be kept.
        let again = accounts.for_request(1, "Check my email. My Gmail", evening).unwrap();
        assert!(again.contains("settled: Home") && again.contains("`ACCOUNT: weekday evenings = "));
        assert!(accounts.learn(1, "weekday evenings", "Home"));

        // Read afresh, as after a restart: any weekday evening is now known.
        let later = Accounts::new(&path);
        let told = later.for_request(1, "Check my email", moment(4, 23)).unwrap();
        assert!(told.contains("at this hour that is Home, and no other") && !told.contains("Which email do you want"));
        assert!(later.for_request(2, "Check my email", moment(TUESDAY, 10)).unwrap().contains("that is Work"), "work hours stay as they were");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_new_name_is_kept_for_a_known_mailbox_or_a_new_one() {
        let (accounts, path) = kept_in("name", &book());
        let morning = moment(TUESDAY, 10);
        accounts.for_request(1, "Check my school email", morning);
        assert!(accounts.learn(1, "school", "Choir"));
        assert_eq!(accounts.book().unwrap().named("Check my school email").unwrap().name, "Choir");
        accounts.for_request(2, "Check my chess email", morning);
        assert!(accounts.learn(2, "chess", "https://mail.example/?user=chess"));
        assert!(accounts.for_request(3, "Check my chess email", morning).unwrap().contains("open \"https://mail.example/?user=chess\""));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn an_agent_cannot_change_what_is_known_and_a_broken_file_is_left_alone() {
        let (accounts, path) = kept_in("guard", &book());
        assert!(!accounts.learn(1, "school", "Choir"), "a task that was told nothing about mail");
        accounts.for_request(1, "Check my email", moment(TUESDAY, 10));
        assert!(!accounts.learn(1, "gmail", "Choir"), "a known name");
        assert!(!accounts.learn(1, "school", "nowhere"), "a mailbox that is not there");
        assert!(!accounts.learn(1, "school", "file:///etc/passwd"));
        assert!(!accounts.learn(1, "school", "https://mail.example/$(touch x)"));
        assert_eq!(accounts.book().unwrap(), book());
        std::fs::write(&path, "{ not json").unwrap();
        assert!(!accounts.learn(1, "school", "Choir"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn an_agents_account_lines_are_read() {
        let report = "Opened it.\nACCOUNT: weekday evenings = Home\n`ACCOUNT: chess = https://mail.example/?user=chess`\nRESULT: done: Your mail is open.";
        let got = lines(report);
        assert_eq!(got, [("weekday evenings".to_string(), "Home".to_string()), ("chess".into(), "https://mail.example/?user=chess".into())]);
    }
}
