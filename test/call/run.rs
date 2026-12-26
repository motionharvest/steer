//! Writes one call down as Steer does, from sound given to it, so the
//! transcript can be read against what is known to have been said.
//!
//!   cargo run --example call_samples -- <state folder> <seconds> [--mic-cmd <cmd>] [--desktop-cmd <cmd>]
//!
//! Without the commands it hears the default microphone and the desktop's
//! sound. Each command writes raw s16le 16 kHz mono sound at the pace it is
//! played, such as a file of test/call/sounds.py's through `ffmpeg -re`.
//!
//!   cargo run --example call_samples -- follow <file> <seconds>
//!
//! Waits for a program to be on a call, and writes the sound of the others
//! into <file> as the speech service would be sent it, without asking it
//! anything. `test/call/outputs.sh` uses it to try more than one output.
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;
use steer::listener::{self, Listener};
use steer::scribe::{Calls, Desktop};
use steer::transcript;

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    if args.next_if_eq("follow").is_some() {
        let (file, secs) = (args.next().expect("a file"), args.next().and_then(|s| s.parse().ok()).expect("seconds"));
        return follow(&file, secs);
    }
    let dir = args.next().expect("a state folder");
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).expect("seconds");
    let (mut mic_cmd, mut desktop_cmd) = (None, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--mic-cmd" => mic_cmd = args.next(),
            "--desktop-cmd" => desktop_cmd = args.next(),
            other => panic!("unknown argument {other}"),
        }
    }
    let (key, _) = listener::modulate_key().expect("a Modulate key");
    let calls = Arc::new(Calls::new(
        transcript::folder(dir.as_ref()),
        Desktop { url: listener::speaker_url(listener::STREAM_URL, &key, "en"), cmd: desktop_cmd },
        Arc::default(),
        Arc::new(|e| eprintln!("trouble: {e}")),
    ));
    let c = calls.clone();
    let mic = Arc::new(Listener::spawn(listener::stream_url(listener::STREAM_URL, &key, "en"), move |e| {
        let e = e.to_json(listener::now_ms());
        if e["type"] == "utterance" {
            eprintln!("microphone heard: {}", e["text"]);
        }
        c.heard(&e);
    }));
    let mut sound = listener::audio_input(None, mic_cmd.as_deref()).expect("the microphone");
    let (mut out, feed) = (sound.stdout.take().unwrap(), mic.clone());
    std::thread::spawn(move || {
        let mut buf = [0u8; 3200];
        while let Ok(n @ 1..) = out.read(&mut buf) {
            feed.send(buf[..n].to_vec());
        }
        feed.stop();
    });
    calls.begin();
    std::thread::sleep(Duration::from_secs(secs));
    let t = calls.end().expect("a transcript");
    let _ = sound.kill();
    let _ = sound.wait();
    print!("{}", std::fs::read_to_string(t.page()).unwrap());
}

fn follow(file: &str, secs: u64) {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("ws://{}/", server.local_addr().unwrap());
    let mut out = std::fs::File::create(file).unwrap();
    std::thread::spawn(move || {
        for s in server.incoming() {
            let mut ws = tungstenite::accept(s.unwrap()).unwrap();
            while let Ok(m) = ws.read() {
                match m {
                    tungstenite::Message::Binary(b) => out.write_all(&b).unwrap(),
                    tungstenite::Message::Text(t) if t.is_empty() => ws.send(tungstenite::Message::Text(r#"{"type":"done"}"#.into())).unwrap(),
                    _ => {}
                }
            }
        }
    });
    let dir = std::env::temp_dir().join(format!("steer-follow-{}", std::process::id()));
    let calls = Calls::new(transcript::folder(&dir), Desktop { url, cmd: None }, Arc::default(), Arc::new(|e| println!("trouble: {e}")));
    let start = std::time::Instant::now();
    let watch = steer::call::Watch::start(move |told| {
        println!("{:5.1} {told:?}", start.elapsed().as_secs_f32());
        match told {
            steer::call::Told::Plays(m) => calls.follow(&m),
            steer::call::Told::On(true) => drop(calls.begin()),
            steer::call::Told::On(false) => drop(calls.end()),
        }
    }, |_| ());
    std::thread::sleep(Duration::from_secs(secs));
    watch.stop();
    let _ = std::fs::remove_dir_all(dir);
}
