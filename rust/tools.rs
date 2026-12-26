//! The user's own tool servers, which Steer's agents may use: MCP servers that
//! run on this computer, added under Tools in the settings.
//!
//! A server is started by a command or answers at a local address. What is known
//! of it is in the settings file; its key, when it has one, is in the keyring
//! only. An agent never gets that key: its own program is told to ask Steer for
//! it (`steer --tool` and `steer --tool-key`), so it is on no command line, in
//! no file and not in what the agent's commands can see. Codex takes a key for
//! an address only from its environment, which it is told to keep from them.

use crate::keys;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Server {
    pub name: String,
    /// The command that starts it, or its address.
    pub at: String,
    pub off: bool,
    pub key: bool,
    /// What it says it is for, or what its tools do.
    pub about: String,
    pub tools: Vec<String>,
}

impl Server {
    /// Its name as the agents' programs take it.
    pub fn id(&self) -> String {
        let id: String = self.name.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        id.trim_matches('-').to_string()
    }

    pub fn is_address(&self) -> bool {
        self.at.starts_with("http://") || self.at.starts_with("https://")
    }
}

/// What the settings hold, read once.
static SERVERS: Mutex<Option<Vec<Server>>> = Mutex::new(None);

pub fn all() -> Vec<Server> {
    if cfg!(test) {
        return vec![];
    }
    let read = || serde_json::from_value(keys::settings()["tools"].clone()).unwrap_or_default();
    SERVERS.lock().unwrap().get_or_insert_with(read).clone()
}

/// Those that agents get.
pub fn on() -> Vec<Server> {
    all().into_iter().filter(|s| !s.off).collect()
}

fn keep(servers: Vec<Server>) -> Result<(), String> {
    keys::set("tools", json!(servers))?;
    *SERVERS.lock().unwrap() = Some(servers);
    Ok(())
}

pub fn switch(id: &str, on: bool) -> Result<(), String> {
    let mut servers = all();
    servers.iter_mut().filter(|s| s.id() == id).for_each(|s| s.off = !on);
    keep(servers)
}

pub fn remove(id: &str) -> Result<(), String> {
    let mut servers = all();
    if servers.iter().any(|s| s.id() == id && s.key) {
        keys::remove_tool(id)?;
    }
    servers.retain(|s| s.id() != id);
    keep(servers)
}

/// Tries a server and, when it answers, keeps it.
pub fn add(name: &str, at: &str, key: &str) -> Result<(), String> {
    let mut server = Server { name: name.trim().into(), at: at.trim().into(), key: !key.is_empty(), ..Default::default() };
    let id = server.id();
    if id.is_empty() {
        return Err("Give it a name first, in letters or numbers.".into());
    }
    if all().iter().any(|s| s.id() == id) {
        return Err(format!("There is already a server called {}.", server.name));
    }
    if server.at.is_empty() {
        return Err("Type the command that starts it, or its address.".into());
    }
    if let Some(address) = address(&server.at)? {
        server.at = address;
    }
    (server.about, server.tools) = ask(&server, key, WAIT)?;
    if server.key {
        keys::save_tool(&id, key)?;
    }
    let mut servers = all();
    servers.push(server);
    keep(servers)
}

/// The address in what was typed, or `None` for a command. Only one on this
/// computer is taken, so neither a key nor the work ever goes elsewhere.
fn address(typed: &str) -> Result<Option<String>, String> {
    let own = std::fs::read_to_string("/etc/hostname").unwrap_or_default().trim().to_lowercase();
    let here = |host: &str| {
        let host = host.to_lowercase();
        let named = host == "localhost" || !own.is_empty() && (host == own || host == format!("{own}.local"));
        named || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
    };
    let host = |rest: &str| {
        let whole = rest.split(['/', '?', '#']).next().unwrap_or_default();
        match whole.rsplit_once(':') {
            Some((host, port)) if port.parse::<u16>().is_ok() => host.to_string(),
            _ => whole.to_string(),
        }
    };
    let (scheme, rest) = match typed.split_once("://") {
        Some((s, rest)) if matches!(s.to_lowercase().as_str(), "http" | "https") => (s.to_lowercase(), rest),
        // Typed as in a browser, without its beginning.
        None if !typed.contains(char::is_whitespace) && typed.contains(':') && here(&host(typed)) => ("http".into(), typed),
        _ => return Ok(None),
    };
    if typed.contains(char::is_whitespace) || rest.contains(['@', '\\']) || !here(&host(rest)) {
        return Err("That address is not on this computer. Use one that begins with http://localhost.".into());
    }
    Ok(Some(format!("{scheme}://{rest}")))
}

/// How long a new server may take: a first start may have to fetch it.
const WAIT: Duration = Duration::from_secs(45);
/// How long an agent waits for one as it starts.
pub const PATIENCE_MS: &str = "8000";
const VERSION: &str = "2025-06-18";

/// Asks a server what it is for and which tools it has.
fn ask(server: &Server, key: &str, wait: Duration) -> Result<(String, Vec<String>), String> {
    let mut line: Box<dyn Talk> = if server.is_address() { Box::new(Web::new(&server.at, key)) } else { Box::new(Started::new(&server.at, key, wait)?) };
    let hello = json!({ "protocolVersion": VERSION, "capabilities": {}, "clientInfo": { "name": "steer", "version": env!("CARGO_PKG_VERSION") } });
    let welcome = line.ask("initialize", hello)?;
    line.tell("notifications/initialized")?;
    let (mut tools, mut next): (Vec<Value>, Value) = (vec![], Value::Null);
    if welcome["capabilities"]["tools"].is_object() {
        for _ in 0..20 {
            let page = line.ask("tools/list", if next.is_null() { json!({}) } else { json!({ "cursor": next }) })?;
            tools.extend(page["tools"].as_array().cloned().unwrap_or_default());
            next = page["nextCursor"].clone();
            if next.is_null() {
                break;
            }
        }
    }
    if tools.is_empty() {
        return Err("It answered, but it has no tools to offer.".into());
    }
    let text = |v: &Value| v.as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    let mut about = text(&welcome["instructions"]);
    if about.is_empty() {
        let each = tools.iter().map(|t| if t["description"].is_string() { text(&t["description"]).chars().take(90).collect() } else { text(&t["name"]).replace('_', " ") });
        about = each.collect::<Vec<String>>().join("; ");
    }
    Ok((about.chars().take(400).collect(), tools.iter().map(|t| text(&t["name"])).collect()))
}

/// A line to a server.
trait Talk {
    fn ask(&mut self, method: &str, params: Value) -> Result<Value, String>;
    fn tell(&mut self, method: &str) -> Result<(), String>;
}

/// The answer to question `id`, if this message is that.
fn answer(m: &Value, id: u64) -> Option<Result<Value, String>> {
    if m["id"] != id || !m["method"].is_null() {
        return None;
    }
    Some(match m["error"]["message"].as_str() {
        Some(e) => Err(format!("It answered with an error: {}", brief(e))),
        None => Ok(m["result"].clone()),
    })
}

fn brief(said: &str) -> String {
    said.trim().chars().take(160).collect()
}

/// How a server's command is started: from the user's home folder, with its key as `$KEY`.
fn start(command: &str, key: &str) -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", &from_home(command)]);
    if key.is_empty() { c.env_remove("KEY") } else { c.env("KEY", key) };
    c
}

fn from_home(command: &str) -> String {
    format!("cd\n{command}")
}

/// A server that a command starts, and which is talked to over its input and output.
struct Started {
    child: std::process::Child,
    said: std::sync::mpsc::Receiver<String>,
    complaint: std::sync::Arc<Mutex<String>>,
    key: String,
    until: Instant,
    asked: u64,
}

impl Started {
    fn new(command: &str, key: &str, wait: Duration) -> Result<Started, String> {
        let mut child = start(command, key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|_| "The command could not be started.".to_string())?;
        let (tx, said) = channel();
        let out = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || out.lines().map_while(Result::ok).try_for_each(|l| tx.send(l)));
        let complaint = std::sync::Arc::new(Mutex::new(String::new()));
        let (err, last) = (BufReader::new(child.stderr.take().unwrap()), complaint.clone());
        std::thread::spawn(move || err.lines().map_while(Result::ok).filter(|l| !l.trim().is_empty()).for_each(|l| *last.lock().unwrap() = l));
        Ok(Started { child, said, complaint, key: key.into(), until: Instant::now() + wait, asked: 0 })
    }

    fn send(&mut self, m: Value) -> Result<(), String> {
        let sent = self.child.stdin.as_mut().unwrap().write_all(format!("{m}\n").as_bytes());
        sent.map_err(|_| self.gone())
    }

    /// Why it ended.
    fn gone(&mut self) -> String {
        std::thread::sleep(Duration::from_millis(100));
        let code = self.child.try_wait().ok().flatten().and_then(|s| s.code());
        let mut last = self.complaint.lock().unwrap().clone();
        if !self.key.is_empty() {
            last = last.replace(&self.key, "…");
        }
        match code {
            Some(127) => "That command was not found on this computer. Check how it is written.".into(),
            _ if last.is_empty() => "The command ended before it answered.".into(),
            _ => format!("The command ended before it answered. It said: {}", brief(&last)),
        }
    }
}

impl Talk for Started {
    fn ask(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.asked += 1;
        let id = self.asked;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        loop {
            match self.said.recv_timeout(self.until.saturating_duration_since(Instant::now())) {
                Ok(l) => {
                    if let Some(a) = serde_json::from_str::<Value>(&l).ok().and_then(|m| answer(&m, id)) {
                        return a;
                    }
                }
                Err(RecvTimeoutError::Timeout) => return Err("The command runs, but it does not answer as an MCP server.".into()),
                Err(RecvTimeoutError::Disconnected) => return Err(self.gone()),
            }
        }
    }

    fn tell(&mut self, method: &str) -> Result<(), String> {
        self.send(json!({ "jsonrpc": "2.0", "method": method }))
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        // Its input closes first, which is how such a server is told to end.
        drop(self.child.stdin.take());
        for _ in 0..20 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        unsafe { libc::killpg(self.child.id() as i32, libc::SIGKILL) };
        let _ = self.child.wait();
    }
}

/// A server at an address.
struct Web {
    http: ureq::Agent,
    at: String,
    key: String,
    session: Option<String>,
    asked: u64,
}

impl Web {
    fn new(at: &str, key: &str) -> Web {
        // Nothing is followed elsewhere, so the key stays on this computer.
        let http = ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).redirects(0).build();
        Web { http, at: at.into(), key: key.into(), session: None, asked: 0 }
    }

    fn post(&mut self, m: Value) -> Result<ureq::Response, String> {
        let mut r = self.http.post(&self.at).set("accept", "application/json, text/event-stream").set("mcp-protocol-version", VERSION);
        if !self.key.is_empty() {
            r = r.set("authorization", &format!("Bearer {}", self.key));
        }
        if let Some(s) = &self.session {
            r = r.set("mcp-session-id", s);
        }
        match r.send_json(m) {
            Ok(r) if r.status() < 300 => {
                self.session = r.header("mcp-session-id").map(str::to_string).or(self.session.take());
                Ok(r)
            }
            Err(ureq::Error::Status(401 | 403, _)) if self.key.is_empty() => Err("The server asks for a key.".into()),
            Err(ureq::Error::Status(401 | 403, _)) => Err("The server did not accept that key.".into()),
            Ok(r) | Err(ureq::Error::Status(_, r)) => Err(format!("Something answers there, but not an MCP server (error {}). Check the end of the address, such as /mcp.", r.status())),
            Err(e) if e.kind() == ureq::ErrorKind::ConnectionFailed => Err("Nothing answers at that address. Is the server running?".into()),
            Err(_) => Err("The server did not answer in time.".into()),
        }
    }
}

impl Talk for Web {
    fn ask(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.asked += 1;
        let id = self.asked;
        let r = self.post(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        let stream = r.content_type() == "text/event-stream";
        let mut body = BufReader::new(r.into_reader().take(4 << 20));
        let not = || "Something answers there, but not an MCP server. Check the end of the address, such as /mcp.".to_string();
        if !stream {
            let m: Value = serde_json::from_reader(body).map_err(|_| not())?;
            return answer(&m, id).unwrap_or_else(|| Err(not()));
        }
        let (mut data, mut line) = (String::new(), String::new());
        loop {
            line.clear();
            let over = body.read_line(&mut line).map_err(|_| "The server did not answer in time.")? == 0;
            match line.trim_end().strip_prefix("data:") {
                Some(d) => data.push_str(d.trim_start()),
                None if over || line.trim().is_empty() => {
                    if let Some(a) = serde_json::from_str::<Value>(&data).ok().and_then(|m| answer(&m, id)) {
                        return a;
                    }
                    data.clear();
                }
                None => {}
            }
            if over {
                return Err(not());
            }
        }
    }

    fn tell(&mut self, method: &str) -> Result<(), String> {
        self.post(json!({ "jsonrpc": "2.0", "method": method })).map(drop)
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        if let Some(s) = &self.session {
            let r = self.http.delete(&self.at).set("mcp-session-id", s).set("mcp-protocol-version", VERSION);
            let _ = if self.key.is_empty() { r } else { r.set("authorization", &format!("Bearer {}", self.key)) }.call();
        }
    }
}

/// This program, which hands an agent's program a key. Its file has another
/// name while an older Steer runs beside a newer one that took its place.
fn steer() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_string()).unwrap_or_else(|_| "steer".into())
}

/// The command and arguments that start a server for an agent.
fn started_by(s: &Server) -> (String, Vec<String>) {
    if s.key { (steer(), vec!["--tool".into(), s.id()]) } else { ("sh".into(), vec!["-c".into(), from_home(&s.at)]) }
}

/// The servers as `claude --mcp-config` takes them.
pub fn for_claude(servers: &[Server]) -> String {
    let each = servers.iter().map(|s| {
        let how = if s.is_address() {
            let mut how = json!({ "type": "http", "url": s.at });
            if s.key {
                how["headersHelper"] = json!(format!("'{}' --tool-key {}", steer().replace('\'', r"'\''"), s.id()));
            }
            how
        } else {
            let (command, args) = started_by(s);
            json!({ "type": "stdio", "command": command, "args": args })
        };
        (s.id(), how)
    });
    json!({ "mcpServers": each.collect::<serde_json::Map<_, _>>() }).to_string()
}

/// The variable Codex takes the key for an address from.
fn variable(s: &Server) -> String {
    format!("{VARIABLES}{}", s.id().replace('-', "_").to_uppercase())
}

const VARIABLES: &str = "STEER_TOOL_KEY_";
/// All of them, which an agent's commands do not get.
pub const HIDDEN: &str = "STEER_TOOL_KEY_*";

/// The servers as settings for `codex -c`. A JSON string is a TOML one too.
pub fn for_codex(servers: &[Server]) -> Vec<String> {
    let each = servers.iter().map(|s| {
        let how = if s.is_address() {
            let key = if s.key { format!(",bearer_token_env_var={}", json!(variable(s))) } else { String::new() };
            format!("url={}{key}", json!(s.at))
        } else {
            let (command, args) = started_by(s);
            format!("command={},args={}", json!(command), json!(args))
        };
        format!("mcp_servers.{}={{{how}}}", s.id())
    });
    let told = (!servers.is_empty()).then(|| format!("developer_instructions={}", json!(told(servers))));
    each.chain(told).collect()
}

/// Gives a `codex` command the keys it needs.
pub fn sign_codex(cmd: &mut Command) {
    for s in on().iter().filter(|s| s.key && s.is_address()) {
        if let Some(k) = keys::tool(&s.id()) {
            cmd.env(variable(s), k);
        }
    }
}

fn listed(servers: &[Server]) -> String {
    servers.iter().map(|s| format!("\n- {}: {}", s.name, s.about)).collect()
}

/// What an agent is told of them.
pub fn told(servers: &[Server]) -> String {
    if servers.is_empty() {
        return String::new();
    }
    format!(
        "The person connected these tool servers on this computer, and their tools are yours to use:{}\nWhen the request is about what one of them does, use its tools rather than the screen or the shell. When the request needs one whose tools you do not have, or that does not answer, go on without it as far as you can, and say in your last words that it was not available, by its name.",
        listed(servers)
    )
}

/// `steer --tool ID`: becomes the server, with its key.
pub fn become_server(id: &str) -> String {
    match all().iter().find(|s| s.id() == id) {
        Some(s) => start(&s.at, &keys::tool(id).unwrap_or_default()).exec().to_string(),
        None => format!("There is no server called {id}."),
    }
}

/// `steer --tool-key ID`: what an agent's program sends to the server with its key.
pub fn headers(id: &str) -> String {
    match keys::tool(id) {
        Some(k) => json!({ "Authorization": format!("Bearer {k}") }).to_string(),
        None => "{}".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/test/tools");

    fn server(name: &str, at: &str, key: bool) -> Server {
        Server { name: name.into(), at: at.into(), key, about: "Turns lamps on.".into(), ..Default::default() }
    }

    #[test]
    fn only_an_address_on_this_computer_is_taken() {
        for (typed, is) in [("http://localhost:8080/mcp", "http://localhost:8080/mcp"), ("localhost:8080/mcp", "http://localhost:8080/mcp"), ("HTTP://127.0.0.1:9", "http://127.0.0.1:9"), ("http://[::1]:80/mcp", "http://[::1]:80/mcp")] {
            assert_eq!(address(typed).unwrap().as_deref(), Some(is), "{typed}");
        }
        for typed in ["https://example.com/mcp", "http://localhost.example.com/mcp", "http://localhost@example.com/", "http://10.0.0.4:80/mcp", "http://example.com\\@localhost/", "http://localhost:80@example.com/"] {
            assert!(address(typed).is_err(), "{typed}");
        }
        for typed in ["npx -y some-server", "python3 serve.py --url http://example.com", "~/bin/serve"] {
            assert_eq!(address(typed), Ok(None), "{typed}");
        }
    }

    #[test]
    fn a_command_is_tried_and_says_why_it_failed() {
        let wait = Duration::from_secs(10);
        let run = |before: &str| format!("{before} python3 {DIR}/standin.py");
        let (about, tools) = ask(&server("Lamps", &run("WANT=pu-edam"), true), "made-up", wait).unwrap();
        assert_eq!((about.as_str(), tools), ("Turns the lamps in the house on and off.", vec!["lamp_on".to_string(), "lamp_off".into()]));
        // Its own complaint is passed on, but never the key.
        let e = ask(&server("Lamps", &run("WANT=other"), true), "made-up", wait).unwrap_err();
        assert!(e.contains("wrong key …") && !e.contains("made-up"), "{e}");
        assert!(ask(&server("x", "no-such-command-here", false), "", wait).unwrap_err().contains("not found"));
        let e = ask(&server("x", "sleep 30", false), "", Duration::from_millis(300)).unwrap_err();
        assert!(e.contains("does not answer as an MCP server"), "{e}");
    }

    #[test]
    fn an_address_is_tried_and_says_why_it_failed() {
        let mut web = Command::new("python3").args([&format!("{DIR}/web.py"), "0", "made-up", "/dev/null"]).stdout(Stdio::piped()).spawn().unwrap();
        let mut port = String::new();
        BufReader::new(web.stdout.take().unwrap()).read_line(&mut port).unwrap();
        let at = format!("http://127.0.0.1:{}/mcp", port.trim());
        let wait = Duration::from_secs(10);
        let good = ask(&server("Build", &at, true), "made-up", wait);
        let wrong = ask(&server("Build", &at, true), "other", wait);
        let none = ask(&server("Build", &at, false), "", wait);
        web.kill().unwrap();
        web.wait().unwrap();
        assert_eq!(good, Ok(("Tells how the last software build went".into(), vec!["build_state".into()])));
        assert_eq!(wrong, Err("The server did not accept that key.".into()));
        assert_eq!(none, Err("The server asks for a key.".into()));
        assert_eq!(ask(&server("Build", &at, false), "", wait), Err("Nothing answers at that address. Is the server running?".into()));
    }

    #[test]
    fn agents_are_told_how_to_reach_each_server_and_never_a_key() {
        let all = [server("Lamps", "lamps --serve", false), server("Dev control", "http://localhost:8080/mcp", true), server("Notes", "notes $KEY", true)];
        let c: Value = serde_json::from_str(&for_claude(&all)).unwrap();
        let c = &c["mcpServers"];
        assert_eq!(c["lamps"]["args"], json!(["-c", "cd\nlamps --serve"]));
        assert_eq!(c["dev-control"]["url"], "http://localhost:8080/mcp");
        assert!(c["dev-control"]["headersHelper"].as_str().unwrap().ends_with("' --tool-key dev-control"));
        assert_eq!(c["notes"]["args"], json!(["--tool", "notes"]));
        let x = for_codex(&all);
        assert_eq!(x.len(), 4);
        assert_eq!(x[1], r#"mcp_servers.dev-control={url="http://localhost:8080/mcp",bearer_token_env_var="STEER_TOOL_KEY_DEV_CONTROL"}"#);
        assert!(told(&all).contains("- Dev control: Turns lamps on."));
        assert!(for_codex(&[]).is_empty() && told(&[]).is_empty());
    }
}
