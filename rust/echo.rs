//! Takes what the computer plays out of what the microphone hears.
//!
//! The speakers' sound reaches the microphone late, coloured by the room and
//! with its echoes. The canceller (sonora, a Rust port of WebRTC's AEC3) is
//! given both the sound as it was played and the microphone's, keeps learning
//! how the one turns into the other, and takes that away. The user's own words
//! stay, also when they talk over a voice or a video. In a recording made on
//! 2026-12-23, in the range of speech (300 to 4000 Hz), it took a voice from
//! about 52 to 66 decibels below full, which is the room's own level, and left
//! twenty numbers counted aloud over it whole, at 41. It also takes away the
//! room's rumble below about 120 Hz, which is most of what a plain level shows.
//!
//! The two come from two streams that begin apart and arrive in pieces, so
//! they are matched up here by when they arrive. What was played must never
//! come later than its echo, so the microphone's sound is held for [`HOLD`].

use crate::scribe::Sound;
use sonora::config::EchoCanceller;
use sonora::{AudioProcessing, StreamConfig};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Samples in a millisecond, and in the 10 ms the canceller takes at a time.
const MS: usize = 16;
const FRAME: usize = 10 * MS;
/// How long the microphone's sound is held for what was played to come first.
const HOLD: usize = 60 * MS;
/// How much longer it waits when the played sound is late.
const WAIT: usize = 200 * MS;
/// Played sound that always stays behind by more than this is caught up with.
const BEHIND: usize = 30 * MS;
/// Frames over which that is watched: two seconds, and a third of one at first,
/// when the two streams have just begun.
const WATCHED: usize = 200;
const FIRST: usize = 30;
/// With no played sound for this long its stream is taken to be gone, and the
/// microphone's goes on without waiting for it.
const GONE: Duration = Duration::from_millis(600);

/// 16-bit samples from bytes that may be cut anywhere.
#[derive(Default)]
struct Samples {
    all: VecDeque<i16>,
    odd: Option<u8>,
}

impl Samples {
    fn push(&mut self, bytes: &[u8]) {
        let mut bytes = bytes.iter().copied();
        while let Some(a) = self.odd.take().or_else(|| bytes.next()) {
            match bytes.next() {
                Some(b) => self.all.push_back(i16::from_le_bytes([a, b])),
                None => {
                    self.odd = Some(a);
                    break;
                }
            }
        }
    }

    fn frame(&mut self) -> [i16; FRAME] {
        let mut f = [0; FRAME];
        for (to, from) in f.iter_mut().zip(self.all.drain(..FRAME.min(self.all.len()))) {
            *to = from;
        }
        f
    }
}

struct Canceller {
    apm: AudioProcessing,
    mic: Samples,
    played: Samples,
    /// When played sound last came.
    came: Option<Instant>,
    /// The least played sound left over in the frames watched, how many those
    /// are, and how many are watched.
    least: (usize, usize, usize),
}

impl Canceller {
    fn new() -> Canceller {
        let config = sonora::Config { echo_canceller: Some(EchoCanceller::default()), ..Default::default() };
        let one = || StreamConfig::new(16000, 1);
        let apm = AudioProcessing::builder().config(config).capture_config(one()).render_config(one()).build();
        Canceller { apm, mic: Samples::default(), played: Samples::default(), came: None, least: (usize::MAX, 0, FIRST) }
    }

    fn played(&mut self, bytes: &[u8], now: Instant) {
        self.came = Some(now);
        self.played.push(bytes);
        // Nobody takes it while the microphone is away.
        let over = self.played.all.len().saturating_sub(1000 * MS);
        self.played.all.drain(..over);
    }

    fn clean(&mut self, bytes: &[u8], now: Instant) -> Vec<u8> {
        self.mic.push(bytes);
        let here = self.came.is_some_and(|t| now.duration_since(t) < GONE);
        let mut out = Vec::with_capacity(bytes.len());
        loop {
            let (mic, played) = (self.mic.all.len(), self.played.all.len());
            let held = match (here, played >= FRAME) {
                (true, true) => HOLD,
                (true, false) => HOLD + WAIT,
                (false, _) => 0,
            };
            if mic < held + FRAME {
                return out;
            }
            let (heard, played) = (self.mic.frame(), self.played.frame());
            let (mut cleaned, mut unused) = ([0; FRAME], [0; FRAME]);
            let _ = self.apm.process_render_i16(&played, &mut unused);
            let _ = self.apm.set_stream_delay_ms(0);
            // Better the sound as it was than none.
            let done = self.apm.process_capture_i16(&heard, &mut cleaned).is_ok();
            out.extend((if done { cleaned } else { heard }).iter().flat_map(|s| s.to_le_bytes()));
            self.catch_up();
        }
    }

    /// Drops played sound that is only ever left over: behind by more than the
    /// microphone is held, it would come after its own echo.
    fn catch_up(&mut self) {
        self.least.0 = self.least.0.min(self.played.all.len());
        self.least.1 += 1;
        if self.least.1 >= self.least.2 {
            if self.least.0 > BEHIND {
                self.played.all.drain(..self.least.0);
            }
            self.least = (usize::MAX, 0, WATCHED);
        }
    }
}

/// The microphone's sound without the computer's.
pub struct Echo {
    canceller: Arc<Mutex<Canceller>>,
    sound: Arc<Sound>,
}

impl Echo {
    /// Hears what the computer plays, or the output of `cmd` in its place.
    pub fn start(cmd: Option<String>, trouble: impl Fn(String) + Send + Sync + 'static) -> Echo {
        let canceller = Arc::new(Mutex::new(Canceller::new()));
        let to = canceller.clone();
        let sound = Sound::start(crate::scribe::DEFAULT, cmd, Arc::new(trouble), move |s| {
            crate::scope::PLAYED.push(s);
            to.lock().unwrap().played(s, Instant::now())
        }, || ());
        Echo { canceller, sound }
    }

    /// Takes the microphone's sound, raw 16 kHz 16-bit mono, and gives back
    /// as much of it as is done, which may be none yet.
    pub fn clean(&self, mic: &[u8]) -> Vec<u8> {
        self.canceller.lock().unwrap().clean(mic, Instant::now())
    }

    /// Hears the output with this monitor from here on.
    pub fn follow(&self, monitor: &str) {
        self.sound.follow(monitor);
    }

    pub fn stop(&self) {
        self.sound.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up voice: a tone with overtones that comes and goes, and changes pitch.
    fn voice(i: usize, hz: f32) -> f32 {
        let t = i as f32 / 16000.0;
        let hz = hz * (1.0 + 0.2 * (t * 2.3).sin());
        let loud = (t * 11.0).sin().max(0.0);
        (1..8).map(|h| (t * hz * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum::<f32>() * 0.1 * loud
    }

    fn bytes(s: &[f32]) -> Vec<u8> {
        s.iter().flat_map(|v| ((v * 32767.0) as i16).to_le_bytes()).collect()
    }

    fn level(b: &[u8]) -> f32 {
        let s: Vec<f32> = b.chunks_exact(2).map(|p| i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.0).collect();
        10.0 * (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32 + 1e-10).log10()
    }

    /// `seconds` of a played voice, heard `late` samples later in a room, and
    /// of the user's from second 6 on. The two streams come in unlike pieces,
    /// the played one after `behind` samples nobody had asked for.
    fn run(seconds: usize, late: usize, behind: usize) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let n = seconds * 16000;
        let played: Vec<f32> = (0..n).map(|i| voice(i, 190.0)).collect();
        let echo = |i: usize| [(0, 0.5), (130, 0.2), (610, -0.1), (1500, 0.05)].iter().map(|(d, g)| if i >= late + d { played[i - late - d] * g } else { 0.0 }).sum::<f32>();
        let mine: Vec<f32> = (0..n).map(|i| if i >= 96000 { voice(i, 110.0) } else { 0.0 }).collect();
        let mic: Vec<f32> = (0..n).map(|i| echo(i) + mine[i]).collect();
        let (played, mic) = (bytes(&played), bytes(&mic));
        let (mut c, now) = (Canceller::new(), Instant::now());
        c.played(&vec![0; behind * 2], now);
        let mut out = vec![];
        for ms in (0..seconds * 1000).step_by(1) {
            let at = now + Duration::from_millis(ms as u64);
            let upto = |piece: usize| (ms % piece == 0 && ms >= piece).then(|| (ms - piece) * 32..ms * 32);
            if let Some(r) = upto(50) {
                // Cut in the middle of a sample.
                out.extend(c.clean(&mic[r.start..r.start + 7], at));
                out.extend(c.clean(&mic[r.start + 7..r.end], at));
            }
            if let Some(r) = upto(43) {
                c.played(&played[r], at);
            }
        }
        (out, mic, bytes(&mine))
    }

    #[test]
    fn what_is_played_goes_and_what_the_user_says_stays() {
        for (late, behind) in [(1300, 0), (500, 0), (1300, 9000)] {
            let (out, mic, mine) = run(12, late, behind);
            let part = |b: &[u8], from: usize, to: usize| level(&b[from * 32000..(to * 32000).min(b.len())]);
            let (before, after) = (part(&mic, 4, 6), part(&out, 4, 6));
            assert!(after < before - 20.0, "played alone: {before} to {after}, {late} late");
            let (said, kept) = (part(&mine, 7, 11), part(&out, 7, 11));
            assert!((said - kept).abs() < 6.0, "the user's: {said} to {kept}, {late} late");
        }
    }

    #[test]
    fn without_played_sound_the_microphone_goes_on_whole_and_at_once() {
        // Above the rumble the canceller takes away, below about 120 Hz.
        let mic = bytes(&(0..32000).map(|i| voice(i, 260.0)).collect::<Vec<_>>());
        let (mut c, now) = (Canceller::new(), Instant::now());
        let out: Vec<u8> = mic.chunks(3200).flat_map(|s| c.clean(s, now)).collect();
        assert_eq!(out.len(), mic.len());
        assert!((level(&out) - level(&mic)).abs() < 1.5);
        // It stops coming: what is held is let go.
        c.played(&[0; 320], now);
        let held = c.clean(&mic[..3200], now + Duration::from_millis(100)).len();
        assert!(held < 3200, "{held}");
        assert_eq!(held + c.clean(&mic[..3200], now + Duration::from_secs(1)).len(), 6400);
    }

    /// Plays the sound file in `PLAY` through the speakers, and shows how loud
    /// the real microphone is before and after, each second. Keeps nothing.
    #[test]
    #[ignore]
    fn live() {
        use std::io::Read;
        let echo = Echo::start(None, |e| println!("{e}"));
        let mut child = crate::listener::audio_input(None, None).unwrap();
        let mut mic = child.stdout.take().unwrap();
        let (mut buf, mut heard, mut clean, start, mut player) = (vec![0u8; 3200], vec![], vec![], Instant::now(), None);
        for second in 1..=18 {
            while start.elapsed() < Duration::from_secs(second) {
                let n = mic.read(&mut buf).unwrap();
                heard.extend_from_slice(&buf[..n]);
                clean.extend(echo.clean(&buf[..n]));
            }
            let left = echo.canceller.lock().unwrap().played.all.len() / MS;
            println!("{second:2} s: {:.0} to {:.0} dB, {left} ms of played sound left over", level(&heard), level(&clean));
            (heard.clear(), clean.clear());
            if second == 4 {
                player = Some(std::process::Command::new("paplay").arg(std::env::var("PLAY").unwrap()).spawn().unwrap());
            }
        }
        let _ = (child.kill(), child.wait(), player.map(|mut p| p.wait()));
        echo.stop();
    }

    /// Cleans a recording: raw 16 kHz mono in `MIC` and `PLAYED`, into `OUT`.
    #[test]
    #[ignore]
    fn recording() {
        let read = |k: &str| std::fs::read(std::env::var(k).unwrap()).unwrap();
        let (mic, played) = (read("MIC"), read("PLAYED"));
        let (mut c, now) = (Canceller::new(), Instant::now());
        let out: Vec<u8> = mic
            .chunks(1600)
            .zip(played.chunks(1600))
            .flat_map(|(m, p)| {
                c.played(p, now);
                c.clean(m, now)
            })
            .collect();
        std::fs::write(std::env::var("OUT").unwrap(), out).unwrap();
    }
}
