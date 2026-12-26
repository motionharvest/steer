//! What an agent is doing now, in a few plain words, for the line under its
//! task in the list (see `tree.rs`).
//!
//! The words are the agent's own and cost nothing more: Claude gives a short
//! description with every command, and [`ASKED`] tells it whom that is for.
//! Here it is made into one form, such as "Moving the gear icon over", and one
//! that holds a command or a path is not used. An agent that says nothing is
//! doing something with the screen, the web or a file, and that is said.

use serde_json::Value;

/// Told to every agent with its first message.
pub const ASKED: &str = "Give every Bash command a description. The person reads it below their request while you work: about five plain words that say what you are doing for them, beginning with a verb in -ing, such as \"Moving the gear icon over\" or \"Looking for the lease\". Never name a command, a tool, a file path or a window number in it.";

/// Said from the moment a task is worked on until its agent does something.
pub const STARTING: &str = "Getting started";

/// The most words shown; about five are asked for.
const WORDS: usize = 8;

/// What an agent's use of a tool is, in words, and whether they are its own.
pub fn of(tool: &str, input: &Value) -> (String, bool) {
    if let Some(said) = input["description"].as_str().and_then(line) {
        return (said, true);
    }
    let text = |k: &str| input[k].as_str().unwrap_or_default();
    let picture = |path: &str| [".png", ".jpg", ".jpeg", ".webp"].iter().any(|e| path.ends_with(e));
    let what = match tool {
        "WebSearch" => "Searching the web",
        "WebFetch" => "Reading a web page",
        "Edit" => "Changing a file",
        "Write" => "Writing a file",
        "Read" if picture(text("file_path")) => "Looking at the screen",
        "Read" => "Reading a file",
        t if t.starts_with("mcp__") => return (using(t.split("__").nth(1).unwrap_or_default()), false),
        _ => return (command(text("command")).into(), false),
    };
    (what.into(), false)
}

/// Using one of the user's own tool servers.
pub fn using(server: &str) -> String {
    format!("Using {}", server.replace('-', " "))
}

/// What a command is about, without a word of it.
pub fn command(command: &str) -> &'static str {
    match command {
        c if c.contains("use_linux") && c.contains("screenshot") && !c.contains(" do ") => "Looking at the screen",
        c if c.contains("use_linux") => "Working on the screen",
        _ => "Working on it",
    }
}

/// A description as the line says it, or `None` when it is not plain words.
fn line(said: &str) -> Option<String> {
    let said = said.lines().next()?.trim().trim_end_matches(['.', '…', '!']);
    // A second thing it does is left out: "and list the folder".
    let mut words: Vec<&str> = said.split_whitespace().collect();
    if words.len() > 5 {
        let cut = words.iter().enumerate().position(|(i, w)| i >= 3 && (matches!(*w, "and" | "then" | "so" | "using" | "via") || words[i - 1].ends_with([',', ';', ':'])));
        words.truncate(cut.unwrap_or(WORDS));
    }
    let odd = |w: &&str| {
        let w = w.trim_matches(['"', '\'', '“', '”', '‘', '’', ',', ';', ':', '(', ')']);
        w.contains(['/', '\\', '$', '`', '|', '<', '>', '{', '}', '=', '~', '*', '_']) || w.starts_with('-') || w.len() > 5 && w.chars().all(|c| c.is_ascii_digit())
    };
    if words.is_empty() || words.iter().any(odd) {
        return None;
    }
    let verb = ing(words[0]);
    let mut out = verb;
    for w in &words[1..] {
        out.push(' ');
        out.push_str(w);
    }
    Some(out.trim_end_matches([',', ';', ':']).to_string())
}

/// "Move" as "Moving". A word that is no known verb stays as it is.
fn ing(word: &str) -> String {
    const PLAIN: &[&str] = &[
        "add", "answer", "ask", "back", "check", "clean", "clear", "click", "collect", "confirm", "copy", "count", "download", "draw", "edit", "empty", "enter", "export", "extract", "fill", "filter", "find", "finish", "fix", "focus", "go", "gather", "import",
        "inspect", "install", "join", "keep", "launch", "list", "load", "look", "mark", "match", "monitor", "mount", "open", "pack", "pick", "play", "point", "press", "print", "pull", "push", "read", "reload", "render", "reset", "restart", "restore",
        "return", "review", "save", "scroll", "search", "select", "send", "show", "sign", "sort", "start", "switch", "test", "try", "turn", "unpack", "verify", "view", "visit", "wait", "watch", "work",
    ];
    const DROPS_E: &[&str] = &[
        "analyze", "archive", "browse", "calculate", "capture", "change", "choose", "close", "combine", "compare", "compile", "compose", "compute", "create", "delete", "determine", "examine", "explore", "generate", "handle", "hide", "locate", "make", "maximize",
        "measure", "merge", "minimize", "move", "navigate", "organize", "paste", "pause", "prepare", "raise", "reduce", "remove", "rename", "replace", "resize", "resume", "retrieve", "schedule", "take", "toggle", "trace", "type", "update", "use",
        "write",
    ];
    const DOUBLES: &[&str] = &["cut", "drag", "drop", "get", "grab", "map", "plan", "put", "quit", "run", "scan", "set", "shut", "skim", "skip", "snap", "spot", "stop", "swap", "tap", "trim", "zip"];
    let low = word.to_lowercase();
    let made = if PLAIN.contains(&low.as_str()) {
        format!("{low}ing")
    } else if low == "undo" {
        "undoing".into()
    } else if DROPS_E.contains(&low.as_str()) {
        format!("{}ing", &low[..low.len() - 1])
    } else if DOUBLES.contains(&low.as_str()) {
        format!("{low}{}ing", &low[low.len() - 1..])
    } else {
        word.to_string()
    };
    let mut c = made.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_description_becomes_a_line_of_plain_words() {
        for (said, want) in [
            ("Moving the gear icon over", "Moving the gear icon over"),
            ("Open the Garden mailbox", "Opening the Garden mailbox"),
            ("Rename the two June pictures and list the folder", "Renaming the two June pictures"),
            ("Get the lamp's price.", "Getting the lamp's price"),
            ("Look for supper-related files", "Looking for supper-related files"),
            ("Choir mailbox", "Choir mailbox"),
            ("undo the last change", "Undoing the last change"),
            ("Check browser history and saved knowledge for leads", "Checking browser history"),
        ] {
            assert_eq!(of("Bash", &json!({ "command": "x", "description": said })), (want.to_string(), true));
        }
    }

    #[test]
    fn a_command_is_never_shown() {
        for said in ["Run python3 -m use_linux state", "ls ~/lab", "Read /home/me/notes.md", "Close 155190307 now", "grep foo | head", ""] {
            let command = "python3 -m use_linux do --task \"Close Firefox\"";
            assert_eq!(of("Bash", &json!({ "command": command, "description": said })), ("Working on the screen".to_string(), false), "{said}");
        }
        assert_eq!(of("Bash", &json!({ "command": "rm -r x" })).0, "Working on it");
        assert_eq!(of("Bash", &json!({ "command": "python3 -m use_linux screenshot a.png" })).0, "Looking at the screen");
        assert_eq!(of("Read", &json!({ "file_path": "/tmp/a.png" })).0, "Looking at the screen");
        assert_eq!(of("WebSearch", &json!({ "query": "x" })).0, "Searching the web");
    }
}
