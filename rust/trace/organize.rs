//! Rewrites the whole tree in its most compact form, once the words that
//! changed it are read.
//!
//! The readings that follow the talk see a few words at a time and only ever
//! make small changes, so a tree they made holds a line for every scrap. This
//! reads the tree alone, as a whole: each thing to do becomes one sentence that
//! holds all that was said of it, below its topic.
//!
//! One request can also have become two tasks, when it was read in pieces. Jev
//! says beforehand which tasks of a topic are one piece of work. Haiku puts
//! those in one line, the later task is given up, and the earlier one gets the
//! whole request.
//!
//! Haiku only proposes; [`Tree::arrange`] decides what of it is done. No task
//! is given up without Jev, work never turns into a note, what is finished,
//! stopped or from a call stays as it is, and what the answer leaves out stays
//! where it was. An answer that has lost a number or a name is not used at all.

use super::*;

/// How long the tree must have stood still.
const STILL: Duration = Duration::from_secs(2);
/// The least time between two, and how long steady talk can put one off.
const APART: Duration = Duration::from_secs(6);
const PUT_OFF: Duration = Duration::from_secs(20);
/// A tree smaller than this reads clearly as it is.
const FEW: usize = 3;
/// The most requests that are over it is told of, the newest.
const LATELY: usize = 8;
/// How long it may take. Nobody waits for it, and a long list takes a while.
const TAKES: Duration = Duration::from_secs(25);
/// The most tasks that are compared with each other.
const COMPARED: usize = 6;
/// How often the same tree is asked about when no answer can be used.
const TRIES: u32 = 3;
/// The longest a line can be. A longer one is no compact form of anything.
const LINE: usize = 600;
/// The label of what a task already does as a part of its request.
const STEP: &str = "Step";

const PROMPT: &str = r#"Rewrite the list in the most compact form that loses nothing. It was noted down bit by bit while a person talked to their computer assistant.

A line is a number, then its text; it belongs to the line it stands below. "(task 4: ...)" marks work under way, with its request. "Note: ...", "Needs: ..." and the like only say how a line was heard.

- Keep each topic heading; its "is" holds only its own number. Below it, one line for each piece of work: one plain sentence, starting with a verb, holding all that was said of it.
- A complaint or a wish is work: say what is to be done, all of them about one topic in a single sentence, even when they ask for different things. A limit ("don't", "no more than") goes into the sentence it limits. Where a task came of them, that is its line.
- Every name, number, date, place, wish and limit stays. Use the lines' own words, not others that mean the same. Add nothing. No "Note:" in "text".
- Different work, undecided ideas, open choices and other topics keep their own lines. Below the list it is said which tasks are one.
- A bare fact goes into the line it is about, or keeps its own, its label in "label".
- A line that joins no other is copied word for word, even when longer than its task's request. So are lines marked "(done)", "(stopped)" or "(said since, stays)". "text" never holds a line's number or "(task ...)" mark.
- OVER, when given, lists finished requests. First take out every line that repeats one of them, or a step or detail of one, or says who or where of one: its number goes in "over" and not in the outline. Work that none of them includes is not over.

Answer with one JSON object and nothing else. "is" holds the numbers of all lines that went into a line, each number once.

Example. The list:
1 Workshop
  2 Get the slides ready (task 3: Get the slides ready)
    3 Note: Shared folder
  4 Note: Fix title page
  5 Send slides (task 4: Send the slides around before the meeting on Monday)
  6 Order lunch
  7 Note: Lunch for twelve
  8 Note: Slides too wordy
Task 3 and task 4 are one piece of work, heard in two parts: they are one line.
{"outline":[{"is":[1],"text":"Workshop","below":[{"is":[2,3,4,5,8],"text":"Get the slides in the shared folder ready, make them less wordy, fix the title page, and send them around before Monday's meeting"},{"is":[6,7],"text":"Order lunch for twelve"}]}]}

Example. The list:
1 Newsletter
  2 Note: Newsletter proofread
  3 Mail to subscribers
    4 When: Tuesday
  5 Who: Dana has the list
  6 Pick a photo for May
OVER:
- Proofread the newsletter and mail it to the subscribers on Tuesday
{"outline":[{"is":[1],"text":"Newsletter","below":[{"is":[6],"text":"Pick a photo for May"}]}],"over":[2,3,4,5]}"#;

/// One line of the answer.
#[derive(Debug, Deserialize)]
struct Line {
    #[serde(default)]
    is: Vec<u32>,
    #[serde(default)]
    label: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    below: Vec<Line>,
}

#[derive(Deserialize)]
struct Answer {
    outline: Vec<Line>,
    #[serde(default)]
    over: Vec<u32>,
}

/// What each item says and where, and which requests are over, for telling
/// whether the tree has changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Look {
    items: BTreeMap<u32, (Option<u32>, String, String, Option<String>)>,
    over: BTreeMap<u32, String>,
}

/// Two tasks by their numbers, the later first, that are one piece of work.
type Fold = (u32, u32);
/// Whether two requests under a topic are one piece of work.
pub type Same = Box<dyn Fn(&str, &str, &str) -> bool + Send>;

/// When the tree was last looked at, and put in order.
#[derive(Default)]
pub(super) struct Order {
    /// The tree as it stood when it was last put in order.
    seen: Look,
    /// The tree at the last look, and since when it has been so.
    now: Look,
    since: Option<Instant>,
    last: Option<Instant>,
    out: bool,
    /// Whether the last answer made it shorter, so the next may do so again.
    again: bool,
    /// How often in a row no answer came of it, or none that could be used.
    failed: u32,
}

/// The new arrangement while it is made.
#[derive(Default)]
struct Plan {
    /// Each item placed, in the order they are read, with what it is below.
    placed: Vec<(u32, Option<u32>)>,
    said: HashMap<u32, (String, String)>,
    /// What became part of another item, and of which.
    merged: HashMap<u32, u32>,
    /// The tasks given up for another, and the whole request of that one.
    folded: Vec<(Fold, String)>,
}

fn answer(text: &str) -> Option<Answer> {
    let (a, b) = text.find('{').zip(text.rfind('}'))?;
    serde_json::from_str(text.get(a..=b)?).ok()
}

impl Tree {
    /// Whether an item is from a call, whose words are what was agreed.
    fn of_call(&self, id: u32) -> bool {
        self.get(self.root(id)).is_some_and(|r| r.spoken.is_some())
    }

    /// Whether an item stays word for word as it is.
    fn fixed(&self, i: &Item) -> bool {
        self.complete(i) || self.done(i) || i.covered.is_some() || i.late || i.frozen || i.spoken.is_some()
    }

    /// The requests that were carried out, by their tasks.
    fn finished_requests(&self) -> impl Iterator<Item = (u32, &String)> {
        self.tasks.iter().filter(|(id, t)| t.1 && !self.given_up.contains(id)).map(|(id, t)| (*id, &t.0))
    }

    /// All that a task was asked: its request, and what it was told since.
    fn asked(&self, task: u32) -> Option<String> {
        let told = self.told.get(&task).into_iter().flatten().map(|t| format!("; {}", t.trim_end_matches('.')));
        Some(self.tasks.get(&task)?.0.trim_end_matches('.').to_string() + &told.collect::<String>())
    }

    /// The heading a task stands under.
    fn topic_of(&self, task: u32) -> &str {
        self.items.iter().find(|i| i.task == Some(task)).and_then(|i| self.get(self.root(i.id))).map_or("", |i| &i.text)
    }

    /// The tasks still to be done among the items of one line, the first asked first.
    fn live(&self, line: &Line) -> Vec<u32> {
        let mut live: Vec<u32> = line.is.iter().filter_map(|id| self.get(*id)).filter(|i| !self.fixed(i)).filter_map(|i| i.task).collect();
        live.sort_unstable();
        live.dedup();
        live
    }

    /// The tasks still to be done that share a topic, two by two, the newest few.
    fn pairs(&self) -> Vec<Fold> {
        let mut live: Vec<(u32, u32)> = self.items.iter().filter(|i| !self.fixed(i)).filter_map(|i| Some((i.task?, self.root(i.id)))).collect();
        live.sort_unstable();
        let live = &live[live.len().saturating_sub(COMPARED)..];
        live.iter().enumerate().flat_map(|(n, a)| live[n + 1..].iter().filter(|b| b.1 == a.1).map(|b| (b.0, a.0))).collect()
    }

    pub(super) fn look(&self) -> Look {
        let items = self.items.iter().filter(|i| !self.of_call(i.id)).map(|i| (i.id, (i.under, i.label.clone(), i.text.clone(), i.task.and_then(|t| self.asked(t))))).collect();
        Look { items, over: self.finished_requests().map(|(id, t)| (id, t.clone())).collect() }
    }

    fn as_outline(&self) -> String {
        fn walk(t: &Tree, under: Option<u32>, deep: usize, out: &mut String) {
            for i in t.children(under).filter(|i| i.spoken.is_none()) {
                let label = if i.label.is_empty() { String::new() } else { format!("{}: ", i.label) };
                let task = i.task.and_then(|n| Some(format!(" (task {n}: {})", t.asked(n)?))).unwrap_or_default();
                let state = if t.complete(i) || t.done(i) || i.covered.is_some() { " (done)" } else if i.late { " (said since, stays)" } else if i.frozen { " (stopped)" } else { "" };
                out.push_str(&format!("{}{} {label}{}{task}{state}\n", "  ".repeat(deep), i.id, i.text));
                walk(t, Some(i.id), deep + 1, out);
            }
        }
        let mut out = String::new();
        walk(self, None, 0, &mut out);
        let over: Vec<_> = self.finished_requests().map(|(_, t)| format!("- {t}\n")).collect();
        if !over.is_empty() {
            out.push_str("OVER:\n");
            out.extend(over.into_iter().rev().take(LATELY).rev());
        }
        out
    }

    /// Takes over a new arrangement of the tree, as far as it keeps to what an
    /// arrangement may do. `one` are the tasks that are one piece of work; those
    /// given up for it come back with the whole request of the other. None when
    /// nothing was taken over.
    fn arrange(&mut self, answer: &Answer, one: &[Fold]) -> Option<Vec<(Fold, String)>> {
        let mut plan = Plan::default();
        for line in &answer.outline {
            self.lay(line, None, 1, false, one, &mut plan);
        }
        // One that shares no word with what it became part of was something else.
        let apart: Vec<u32> = plan.merged.iter().filter(|(from, to)| !self.alike(**from, **to, &plan)).map(|m| *m.0).collect();
        plan.merged.retain(|from, _| !apart.contains(from));
        // Only what no task carries out can be over by what it says, and an item
        // with something still left in it is not.
        let any_over = self.finished_requests().next().is_some();
        let mut over: Vec<u32> = answer.over.iter().copied().filter(|id| any_over && self.get(*id).is_some_and(|i| i.task.is_none() && !self.fixed(i) && !self.of_call(*id)) && !plan.merged.contains_key(id) && !plan.placed.iter().any(|p| p.0 == *id)).collect();
        while let Some(at) = over.iter().position(|id| self.children(Some(*id)).any(|c| !over.contains(&c.id) && !plan.merged.contains_key(&c.id) && !plan.placed.iter().any(|p| p.0 == c.id))) {
            over.remove(at);
        }
        let mine: Vec<u32> = self.items.iter().map(|i| i.id).filter(|id| !self.of_call(*id)).collect();
        // An answer that names hardly any of it is no arrangement of it.
        if 2 * (plan.placed.len() + plan.merged.len() + over.len()) < mine.len() {
            return None;
        }
        let mut next = self.items.clone();
        next.retain(|i| !plan.merged.contains_key(&i.id) && !over.contains(&i.id));
        for i in &mut next {
            let to = |u: u32| plan.merged.get(&u).copied().unwrap_or(u);
            // What stays as it is stays below what it was below.
            i.under = plan.placed.iter().find(|p| p.0 == i.id && !self.fixed(i)).map_or(i.under.map(to), |p| p.1);
            if let Some((label, text)) = plan.said.remove(&i.id) {
                (i.label, i.text) = (label, text);
            }
            for (from, _) in plan.merged.iter().filter(|m| *m.1 == i.id) {
                if let Some(old) = self.get(*from) {
                    i.late |= old.late;
                    i.started = i.started.or(old.started);
                }
            }
        }
        // Something put below what stands below it itself would be lost to sight.
        let above = |id: u32| next.iter().find(|i| i.id == id).and_then(|i| i.under);
        if next.iter().any(|i| std::iter::successors(i.under, |u| above(*u)).take(next.len() + 1).any(|u| u == i.id)) {
            return None;
        }
        let said = |items: &[Item]| items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>().join(" \n ");
        let now = said(&next).to_lowercase();
        let kept: Vec<Item> = self.items.iter().filter(|i| !over.contains(&i.id)).cloned().collect();
        let there = |f: &String| now.contains(f) || f.parse().ok().and_then(in_words).is_some_and(|w| now.contains(w));
        if !facts(&kept).iter().all(there) {
            return None;
        }
        // Siblings are drawn in the order they stand in; what was not named comes after.
        let place = |id: u32| plan.placed.iter().position(|p| p.0 == id).unwrap_or(usize::MAX);
        next.sort_by_key(|i| place(i.id));
        self.items = next;
        self.now = self.now.map(|n| plan.merged.get(&n).copied().unwrap_or(n)).filter(|n| self.get(*n).is_some());
        self.gone.extend(plan.folded.iter().map(|f| f.0 .0));
        Some(plan.folded)
    }

    /// Whether the line `to` says what `from` did: it has a word of it, so that
    /// nothing is lost in it. Work must also be in what the line's task was
    /// asked, or it would be crossed out with it and never have been done.
    fn alike(&self, from: u32, to: u32, plan: &Plan) -> bool {
        let (Some(old), Some(line)) = (self.get(from), self.get(to)) else { return false };
        if let (Some(a), Some(b)) = (old.task, line.task) {
            return plan.folded.iter().any(|f| f.0 == (a, b));
        }
        let own = subject(&old.text);
        let has = |text: &str| own.is_empty() || subject(text).iter().any(|w| own.contains(w));
        let asked = || line.task.is_none_or(|t| {
            let whole = plan.folded.iter().filter(|f| f.0 .1 == t).map(|f| f.1.clone());
            has(&whole.chain(self.asked(t)).collect::<Vec<_>>().join(" "))
        });
        let work = old.label.is_empty() || old.label == STEP;
        let said = plan.said.get(&to).map_or(&line.text, |s| &s.1);
        // Of a note any longer word counts, such as the day it names.
        let long = |t: &str| t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 3).map(stem).collect::<Vec<_>>();
        (has(said) || !work && long(&old.text).iter().any(|w| long(said).contains(w))) && (!work || asked())
    }

    /// Places one line of the answer, and what is below it.
    fn lay(&self, line: &Line, under: Option<u32>, depth: usize, in_task: bool, one: &[Fold], plan: &mut Plan) {
        let used = |plan: &Plan, id: u32| plan.merged.contains_key(&id) || plan.placed.iter().any(|p| p.0 == id);
        let named: Vec<&Item> = line.is.iter().filter_map(|id| self.get(*id)).filter(|i| !used(plan, i.id) && !self.of_call(i.id)).collect();
        let live = self.live(line);
        if live.iter().skip(1).any(|t| !one.contains(&(*t, live[0]))) {
            // Its sentence is about two different things, so they stay as they are.
            let mut apart = named.clone();
            apart.sort_by_key(|i| self.items.iter().position(|x| x.id == i.id));
            plan.placed.extend(apart.iter().filter(|i| under.is_some() || i.label.is_empty()).map(|i| (i.id, i.under)));
            line.below.iter().for_each(|l| self.lay(l, under, depth, in_task, one, plan));
            return;
        }
        let first = named.iter().find(|i| i.task.is_some() && i.task == live.first().copied());
        let main = first.or(named.iter().find(|i| i.task.is_some())).or(named.first()).copied();
        // A detail belongs to something, so on its own it stays where it was.
        let main = main.filter(|i| under.is_some() || i.label.is_empty());
        let Some(main) = main else {
            line.below.iter().for_each(|l| self.lay(l, under, depth, in_task, one, plan));
            return;
        };
        plan.placed.push((main.id, under));
        if !self.fixed(main) {
            // Nothing goes into a heading, where it would be lost to sight.
            let heading = under.is_none() && main.task.is_none();
            for other in named.iter().filter(|i| i.id != main.id && !self.fixed(i) && !(heading && i.under.is_some())) {
                plan.merged.insert(other.id, main.id);
            }
            // Work among what was merged is still work.
            let work = named.iter().any(|i| i.label.is_empty() || i.label == STEP);
            let (label, text) = apart(&line.label, unmarked(&line.text));
            let label = label.split_whitespace().next().unwrap_or_default().trim_end_matches(':');
            let label = match (main.task.is_some() || under.is_none(), in_task) {
                (true, _) => "",
                // What a task does as part of its request ends with that task.
                (_, true) if work || label.is_empty() => STEP,
                (_, false) if work || label == STEP => "",
                _ => label,
            };
            let text = if text.is_empty() || text.chars().count() > LINE { &main.text } else { &text };
            plan.folded.extend(live.iter().skip(1).map(|t| ((*t, live[0]), text.to_string())));
            plan.said.insert(main.id, (label.into(), text.into()));
        }
        let in_task = in_task || main.task.is_some_and(|t| !self.ended(t));
        // Too deep: beside its parent instead of below it.
        let (below, deeper) = if depth >= DEPTH { (under, depth) } else { (Some(main.id), depth + 1) };
        line.below.iter().for_each(|l| self.lay(l, below, deeper, in_task, one, plan));
    }
}

/// The words of a line without the mark of its task, when that was copied too.
fn unmarked(text: &str) -> &str {
    let text = text.trim();
    let mark = text.find(" (task ").filter(|at| text.ends_with(')') && text[at + 7..].starts_with(|c: char| c.is_ascii_digit()));
    mark.map_or(text, |at| &text[..at]).trim_end().trim_end_matches('.')
}

/// A small number as it is written out.
fn in_words(n: usize) -> Option<&'static str> {
    const TO_TWELVE: [&str; 12] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve"];
    TO_TWELVE.get(n.checked_sub(1)?).copied()
}

/// The numbers and names that items hold, which no arrangement may lose.
fn facts(items: &[Item]) -> HashSet<String> {
    let of = |i: &Item| {
        let words = i.text.split(|c: char| c.is_whitespace() || matches!(c, ',' | '/' | '(' | ')' | '"')).filter(|w| !w.is_empty()).enumerate();
        let held = words.filter(|(n, w)| w.chars().any(|c| c.is_numeric()) || (*n > 0 && w.chars().next().is_some_and(char::is_uppercase)));
        held.map(|(_, w)| w.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '$' | '€' | '£' | '%')).trim_end_matches("'s").to_lowercase()).collect::<Vec<_>>()
    };
    items.iter().flat_map(of).filter(|w| !w.is_empty()).collect()
}

impl Trace {
    /// Has the whole tree put in order each time it has changed and stands still.
    pub fn organize(&self) {
        self.organize_with(haiku_within(TAKES), by_jev());
    }

    pub fn organize_with(&self, make: MakeAsk, same: Same) {
        let shared = Arc::downgrade(&self.0);
        self.0.state.lock().unwrap().order.last = Some(Instant::now());
        thread::spawn(move || keep_order(shared, make, same));
    }

    /// Whether the tree is in order as it stands.
    pub fn ordered(&self) -> bool {
        let s = self.0.state.lock().unwrap();
        !s.order.out && !s.order.again && !s.order.wanted(&s.tree.look())
    }
}

impl Order {
    /// Whether something was added or worded anew since the tree was last put in
    /// order. What only went leaves the rest as clear as it was.
    fn wanted(&self, look: &Look) -> bool {
        let ended = look.over.iter().any(|(id, t)| self.seen.over.get(id) != Some(t));
        (look.items.len() >= FEW || ended && !look.items.is_empty()) && (ended || look.items.iter().any(|(id, l)| self.seen.items.get(id) != Some(l)))
    }
}

/// Asks Jev. Without an answer two requests stay two.
fn by_jev() -> Same {
    Box::new(|topic, a, b| crate::link::Linker::from_settings().and_then(|l| l.same(topic, a, b)).is_ok_and(|p| p >= crate::link::SAME))
}

fn keep_order(shared: Weak<Shared>, make: MakeAsk, same: Same) {
    let mut ask: Option<Ask> = None;
    loop {
        let Some(sh) = shared.upgrade() else { return };
        let mut s = sh.state.lock().unwrap();
        if s.stopped {
            return;
        }
        let look = s.tree.look();
        if look != s.order.now {
            (s.order.now, s.order.since) = (look.clone(), Some(Instant::now()));
        }
        s.order.again &= look == s.order.seen;
        let again = s.order.again;
        let ago = |t: Option<Instant>| t.map_or(Duration::MAX, |t| t.elapsed());
        let quiet = s.unread.is_empty() && !s.reading && !s.place && s.starts.is_empty();
        let still = s.partial.is_empty() && ago(s.order.since) >= STILL || ago(s.order.last) >= PUT_OFF;
        if s.paused || !quiet || !again && (!still || ago(s.order.last) < APART || !s.order.wanted(&look)) {
            drop(s);
            drop(sh);
            thread::sleep(Duration::from_millis(250));
            continue;
        }
        let question = s.tree.as_outline();
        s.order.out = true;
        let tree = s.tree.clone();
        drop(s);
        let (one, two): (Vec<Fold>, Vec<Fold>) = tree.pairs().into_iter().partition(|(later, first)| {
            tree.asked(*first).zip(tree.asked(*later)).is_some_and(|(a, b)| same(tree.topic_of(*first), &a, &b))
        });
        let told = |pairs: &[Fold], what: &str| pairs.iter().map(|(b, a)| format!("Task {a} and task {b} are {what}.\n")).collect::<String>();
        let known = told(&one, "one piece of work, heard in two parts: they are one line") + &told(&two, "different work: they are two lines");
        let ask = ask.get_or_insert_with(|| make(PROMPT));
        let answer = ask(&format!("{question}{known}")).and_then(|a| answer(&a));
        let mut s = sh.state.lock().unwrap();
        (s.order.out, s.order.last) = (false, Some(Instant::now()));
        // Changed meanwhile, or read just now against the numbers that are
        // there: this order is of a tree that is no more, and the next look takes the new one.
        if s.tree.look() != look || s.reading || !s.unread.is_empty() {
            continue;
        }
        let before = s.tree.event(s.open);
        // Its own answer is given back to it for as long as that takes lines
        // away. Only fewer lines count: wording the same lines anew each time
        // would wear the details off them.
        let lines = s.tree.items.len();
        let mut next = s.tree.clone();
        let made = answer.and_then(|a| next.arrange(&a, &one)).filter(|_| !again || next.items.len() < lines);
        if made.is_some() {
            s.tree = next;
        }
        s.order.again = made.is_some() && s.tree.items.len() < lines;
        // Asked again when nothing came of it, and then left until it changes.
        s.order.failed = if made.is_some() || again { 0 } else { s.order.failed + 1 };
        if (1..TRIES).contains(&s.order.failed) {
            continue;
        }
        s.order.failed = 0;
        let folded = made.unwrap_or_default();
        let look = s.tree.look();
        (s.order.seen, s.order.now) = (look.clone(), look);
        if s.tree.event(s.open) != before {
            sh.show(&mut s);
        }
        drop(s);
        for ((later, first), request) in folded {
            (sh.work.fold)(later, first, request);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Tree {
        let mut t = Tree::default();
        t.list(&[(1, "Get the slides ready, fix the title and send them to Martina".into(), Status::Working)]);
        let top = t.add(None, "", "Workshop", None); // 1
        let slides = t.add(Some(top), "", "Get slides ready", Some(1)); // 2
        t.add(Some(slides), "Note", "In the shared folder", None); // 3
        t.add(Some(top), "Note", "Slides ready", None); // 4
        t.add(Some(top), "Note", "Send to Martina", None); // 5
        t.add(Some(top), "", "Order lunch", None); // 6
        t.add(Some(top), "Note", "Lunch for 12", None); // 7
        t
    }

    fn notes() -> Tree {
        let mut t = Tree::default();
        let top = t.add(None, "", "Feedback", None); // 1
        t.add(Some(top), "Note", "Too little feedback", None); // 2
        t.add(Some(top), "Note", "Feedback is unclear", None); // 3
        t.add(Some(top), "Note", "Keep feedback short", None); // 4
        t
    }

    fn arrange(t: &mut Tree, a: &str) -> bool {
        answer(a).is_some_and(|a| t.arrange(&a, &[]).is_some())
    }

    fn outline(t: &Tree) -> Vec<String> {
        t.outline().lines().map(str::to_string).collect()
    }

    #[test]
    fn what_is_said_twice_becomes_one_and_a_step_goes_below_its_task() {
        let mut t = tree();
        assert!(arrange(&mut t, r#"{"outline":[{"is":[1],"text":"Workshop","below":[{"is":[4,2],"text":"Get the slides ready","below":[{"is":[3],"label":"Where","text":"In the shared folder"},{"is":[5],"label":"Step","text":"Send them to Martina"}]},{"is":[6,7],"text":"Order lunch for 12"}]}]}"#));
        assert_eq!(outline(&t), ["1 Workshop", "  2 Get the slides ready (task 1)", "    3 Where: In the shared folder", "    5 Step: Send them to Martina", "  6 Order lunch for 12"]);
        // A step is over with its task, which so is crossed out as a whole.
        t.list(&[(1, "Get the slides ready".into(), Status::Done)]);
        assert!(t.done(t.get(2).unwrap()) && t.get(5).unwrap().covered == Some(1) && !t.done(t.get(6).unwrap()));
    }

    #[test]
    fn work_is_never_made_a_note_nor_a_step_of_nothing() {
        let mut t = tree();
        assert!(arrange(&mut t, r#"{"outline":[{"is":[1],"text":"Workshop","below":[{"is":[2],"text":"Get slides ready"},{"is":[4],"label":"Note","text":"Slides ready"},{"is":[5],"label":"Step","text":"Send to Martina"},{"is":[6],"label":"Note","text":"Order lunch"},{"is":[7],"label":"Note","text":"Lunch for 12"}]}]}"#));
        let o = outline(&t);
        assert!(o.contains(&"  6 Order lunch".into()) && o.contains(&"  5 Send to Martina".into()), "{o:?}");
        assert!(o.contains(&"    3 Note: In the shared folder".into()), "left out, it stays where it was: {o:?}");
    }

    #[test]
    fn two_tasks_and_what_is_finished_or_stopped_are_never_merged() {
        let mut t = tree();
        t.list(&[(1, "Get the slides ready".into(), Status::Working), (2, "Order lunch".into(), Status::Working)]);
        t.link(6, Some(2));
        t.freeze(4, true);
        assert!(arrange(&mut t, r#"{"outline":[{"is":[1],"text":"Workshop","below":[{"is":[2,6,4],"text":"Slides and lunch"},{"is":[5],"text":"Send to Martina"},{"is":[7],"label":"Note","text":"Lunch for 12"},{"is":[3],"label":"Note","text":"In the shared folder"}]}]}"#));
        let o = t.outline();
        assert!(o.contains("(task 1)") && o.contains("(task 2)") && o.contains("4 Note: Slides ready"), "{o}");
    }

    #[test]
    fn a_thing_is_never_merged_into_one_it_has_no_word_in_common_with() {
        let mut t = tree();
        assert!(arrange(&mut t, r#"{"outline":[{"is":[1],"text":"Workshop","below":[{"is":[2,4],"text":"Get the slides ready"},{"is":[5,6],"text":"Send to Martina"},{"is":[7],"label":"Note","text":"Lunch for 12"}]}]}"#));
        assert!(t.outline().contains("  6 Order lunch"), "{}", t.outline());
    }

    #[test]
    fn an_answer_that_loses_a_name_or_a_number_changes_nothing() {
        for bad in [
            r#"{"outline":[{"is":[1],"text":"Workshop","below":[{"is":[2,3,4],"text":"Get slides ready"},{"is":[5],"text":"Send them out"},{"is":[6,7],"text":"Order lunch for 12"}]}]}"#,
            r#"{"outline":[{"is":[1],"text":"Workshop","below":[{"is":[2,3,4],"text":"Get slides ready"},{"is":[5],"text":"Send to Martina"},{"is":[6,7],"text":"Order lunch"}]}]}"#,
            r#"{"outline":[{"is":[1],"text":"Workshop"}]}"#,
            "Here it is.",
        ] {
            let mut t = tree();
            let before = t.outline();
            assert!(!arrange(&mut t, bad));
            assert_eq!(t.outline(), before);
        }
    }

    #[test]
    fn what_repeats_a_finished_request_goes_and_what_is_still_to_do_stays() {
        let mut t = tree();
        let all = r#"{"outline":[],"over":[1,3,4,5,6,7]}"#;
        assert!(!arrange(&mut t, all), "nothing is over yet");
        t.list(&[(1, "Get the slides ready, fix the title and send them to Martina".into(), Status::Done)]);
        t.tidy();
        let mut left = t.clone();
        assert!(arrange(&mut t, r#"{"outline":[{"is":[1],"text":"Workshop","below":[{"is":[6,7],"text":"Order lunch for 12"}]}],"over":[4,5]}"#));
        assert_eq!(outline(&t), ["1 Workshop", "  6 Order lunch for 12"]);
        // A topic goes only with all that is in it.
        assert!(arrange(&mut left, r#"{"outline":[{"is":[6],"text":"Order lunch"}],"over":[1,4,5]}"#));
        assert!(left.outline().contains("1 Workshop\n  7 Note"), "{}", left.outline());
    }

    #[test]
    fn a_changed_tree_is_put_in_order_once_and_not_for_what_only_went() {
        let mut o = Order::default();
        let mut t = tree();
        assert!(o.wanted(&t.look()));
        o.seen = t.look();
        assert!(!o.wanted(&t.look()));
        t.remove(7);
        assert!(!o.wanted(&t.look()));
        t.set(6, "Order lunch for everyone");
        assert!(o.wanted(&t.look()));
    }

    #[test]
    fn one_request_heard_in_two_parts_becomes_one_task_when_jev_agrees() {
        let two = || {
            let mut t = Tree::default();
            t.list(&[(3, "Generate a picture of a reef".into(), Status::Working), (4, "Generate a picture of a pirate ship".into(), Status::Working)]);
            t.told.insert(4, vec!["set it as the desktop".into()]);
            let top = t.add(None, "", "Underwater scene", None); // 1
            t.add(Some(top), "", "Generate a picture", Some(3)); // 2
            t.add(Some(top), "Needs", "Reef", None); // 3
            t.add(Some(top), "", "Set as desktop background", None); // 4
            t.add(Some(top), "", "Generate a pirate ship", Some(4)); // 5
            t
        };
        let whole = "Generate a picture of a reef with a pirate ship, then set it as the desktop background";
        let a = answer(&format!(r#"{{"outline":[{{"is":[1],"text":"Underwater scene","below":[{{"is":[5,2,3,4],"text":"{whole}"}}]}}]}}"#)).unwrap();
        let mut t = two();
        assert_eq!(t.pairs(), [(4, 3)]);
        assert_eq!(t.arrange(&a, &[(4, 3)]), Some(vec![((4, 3), whole.to_string())]));
        assert_eq!(outline(&t), ["1 Underwater scene".to_string(), format!("  2 {whole} (task 3)")]);
        assert!(t.unplaced().is_empty(), "the later task gets no line again");
        let mut t = two();
        let before = t.outline();
        assert_eq!(t.arrange(&a, &[]), Some(vec![]));
        assert_eq!(t.outline(), before, "without Jev they stay two");
    }

    #[test]
    fn an_answer_that_cannot_be_used_is_asked_for_again() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let work = Work { stop: Box::new(|_| {}), add: Box::new(|_| vec![]), freeze: Box::new(|_, _| {}), whole: Box::new(|_, _| {}), fold: Box::new(|_, _, _| {}) };
        let trace = Trace::reading_with(Arc::new(|_| {}), work, Box::new(|_| Box::new(|_| None)));
        trace.0.state.lock().unwrap().tree = tree();
        let asked = Arc::new(AtomicU32::new(0));
        let count = asked.clone();
        trace.organize_with(Box::new(move |_| {
            let count = count.clone();
            Box::new(move |_| (count.fetch_add(1, Ordering::SeqCst) > 0).then(|| r#"{"outline":[{"is":[1],"text":"Workshop","below":[{"is":[2,3,4,5],"text":"Get the slides in the shared folder ready and send them to Martina"},{"is":[6,7],"text":"Order lunch for twelve"}]}]}"#.into()))
        }), Box::new(|_, _, _| false));
        let begun = Instant::now();
        while !trace.outline().contains("Order lunch for twelve") {
            assert!(begun.elapsed() < Duration::from_secs(20), "{}", trace.outline());
            thread::sleep(Duration::from_millis(50));
        }
        while !trace.ordered() {
            assert!(begun.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(asked.load(Ordering::SeqCst), 3, "and once more, to see that it gets no shorter");
    }

    #[test]
    fn it_is_put_in_order_until_it_gets_no_shorter() {
        let work = Work { stop: Box::new(|_| {}), add: Box::new(|_| vec![]), freeze: Box::new(|_, _| {}), whole: Box::new(|_, _| {}), fold: Box::new(|_, _, _| {}) };
        let trace = Trace::reading_with(Arc::new(|_| {}), work, Box::new(|_| Box::new(|_| None)));
        trace.0.state.lock().unwrap().tree = notes();
        let mut answers = [
            r#"{"outline":[{"is":[1],"text":"Feedback","below":[{"is":[2,3],"text":"Give clearer feedback"},{"is":[4],"text":"Note: Keep the feedback short"}]}]}"#,
            r#"{"outline":[{"is":[1],"text":"Feedback","below":[{"is":[2,4],"text":"Give clearer, short feedback"}]}]}"#,
            r#"{"outline":[{"is":[1],"text":"Feedback","below":[{"is":[2],"text":"Give feedback"}]}]}"#,
        ].into_iter();
        let mut only = Some(move |_: &str| answers.next().map(str::to_string));
        let only = Mutex::new(only.take());
        trace.organize_with(Box::new(move |_| Box::new(only.lock().unwrap().take().unwrap())), Box::new(|_, _, _| false));
        let begun = Instant::now();
        while !trace.ordered() {
            assert!(begun.elapsed() < Duration::from_secs(20), "{}", trace.outline());
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(trace.outline(), "1 Feedback\n  2 Give clearer, short feedback\n", "the same lines in other words are not taken over");
    }

    #[test]
    fn nothing_goes_into_a_heading_and_no_task_mark_into_the_words() {
        let mut t = notes();
        assert!(arrange(&mut t, r#"{"outline":[{"is":[1,2],"text":"Feedback","below":[{"is":[3,4],"text":"Give clear, short feedback (task 4: Give feedback)"}]}]}"#));
        assert_eq!(outline(&t), ["1 Feedback", "  3 Give clear, short feedback", "  2 Note: Too little feedback"]);
    }

    #[test]
    fn a_label_never_ends_up_in_the_words() {
        let mut t = notes();
        assert!(arrange(&mut t, r#"{"outline":[{"is":[1],"text":"Feedback","below":[{"is":[2],"text":"Note: Too little feedback"},{"is":[3],"label":"Note","text":"Note: Feedback is unclear"},{"is":[4],"text":"Keep feedback short"}]}]}"#));
        assert_eq!(outline(&t), ["1 Feedback", "  2 Note: Too little feedback", "  3 Note: Feedback is unclear", "  4 Keep feedback short"]);
        assert!(t.items[1].label == "Note" && t.items[1].text == "Too little feedback" && t.items[2].text == "Feedback is unclear");
        let id = t.add(Some(1), "Needs", "Needs: Two seats", None);
        t.set(2, "Note: No feedback");
        assert!(t.get(id).unwrap().text == "Two seats" && t.get(2).unwrap().text == "No feedback");
    }

    #[test]
    fn work_a_task_was_never_asked_is_not_hidden_in_its_line() {
        let mut t = tree();
        let a = r#"{"outline":[{"is":[1],"text":"Workshop","below":[{"is":[2,3,4,5,6,7],"text":"Get the slides in the shared folder ready, send them to Martina and order lunch for 12"}]}]}"#;
        assert!(arrange(&mut t, a));
        assert!(t.outline().contains("  6 Order lunch"), "{}", t.outline());
        let mut t = tree();
        t.told.insert(1, vec!["and order the lunch too".into()]);
        assert!(arrange(&mut t, a));
        assert_eq!(outline(&t).len(), 2, "it was told so since: {}", t.outline());
    }
}
