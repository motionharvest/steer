//! The last moment of sound, heard and played, kept for the pill's two lines.
//!
//! The session hands every chunk of microphone audio it streams to the
//! listener here as well ([`HEARD`]), and the echo canceller what the computer
//! plays ([`PLAYED`]). The pill reads the newest samples of each every frame
//! ([`Ring::bands`]). Each is one small ring of samples shared by the whole
//! process, so the audio threads never wait on the window.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 16 kHz mono: 2,048 samples is the last 128 milliseconds.
const KEEP: usize = 2048;
/// Sound older than this is over: a stream with nothing to play sends nothing.
const OVER: Duration = Duration::from_millis(250);

/// The last moment of one stream of sound.
pub struct Ring(Mutex<Kept>);

struct Kept {
    samples: Vec<f32>,
    next: usize,
    came: Option<Instant>,
}

/// What the microphone hears, without what the computer plays.
pub static HEARD: Ring = Ring::new();
/// What the computer plays through its speakers.
pub static PLAYED: Ring = Ring::new();

/// The microphone's switch. While it is off, silence takes the place of what
/// the microphone hears, before anything else gets it.
///
/// A call turns it off by itself, and the person can turn it on again there.
/// After the call it is as it was before, unless they turned it on.
pub struct Switch {
    off: AtomicBool,
    /// It was on when the call that is under way began.
    was_on: AtomicBool,
}

/// The switch on the pill.
pub static MIC: Switch = Switch::new();

/// The speaker's switch on the pill. While it is off, Steer says nothing aloud
/// and the pill does not write out what it would have said.
pub static SPEAKER: Switch = Switch::new();

impl Switch {
    pub const fn new() -> Switch {
        Switch { off: AtomicBool::new(false), was_on: AtomicBool::new(false) }
    }

    pub fn off(&self) -> bool {
        self.off.load(Ordering::SeqCst)
    }

    /// The person turns it on or off.
    pub fn turn(&self, off: bool) {
        self.off.store(off, Ordering::SeqCst);
    }

    /// A call began, or is over.
    pub fn call(&self, on: bool) {
        if on {
            self.was_on.store(!self.off.swap(true, Ordering::SeqCst), Ordering::SeqCst);
        } else if self.was_on.swap(false, Ordering::SeqCst) {
            self.turn(false);
        }
    }
}

impl Ring {
    const fn new() -> Ring {
        Ring(Mutex::new(Kept { samples: Vec::new(), next: 0, came: None }))
    }

    /// Adds raw 16-bit little-endian mono samples.
    pub fn push(&self, bytes: &[u8]) {
        let mut ring = self.0.lock().unwrap();
        if ring.samples.len() < KEEP {
            ring.samples = vec![0.0; KEEP];
        }
        ring.came = Some(Instant::now());
        for pair in bytes.chunks_exact(2) {
            let at = ring.next;
            ring.samples[at] = i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0;
            ring.next = (at + 1) % KEEP;
        }
    }

    /// The newest `n` samples, oldest first; zeros before any audio and once it is over.
    pub fn latest(&self, n: usize) -> Vec<f32> {
        let ring = self.0.lock().unwrap();
        let n = n.min(KEEP);
        if ring.came.is_none_or(|t| t.elapsed() > OVER) {
            return vec![0.0; n];
        }
        (0..n).map(|i| ring.samples[(ring.next + KEEP - n + i) % KEEP]).collect()
    }

    /// The loudness of `count` bands of the newest 512 samples, spaced evenly in
    /// pitch from 90 Hz to 4 kHz, where speech is, each 0 to 1.
    pub fn bands(&self, count: usize) -> Vec<f32> {
        bands_of(&self.latest(512), count)
    }

    /// The newest 40 milliseconds' loudness, 0 to 1, on the same decibel scale.
    pub fn level(&self) -> f32 {
        let s = self.latest(640);
        let rms = (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
        ((20.0 * (rms + 1e-9).log10() + 60.0) / 50.0).clamp(0.0, 1.0)
    }
}

/// The band loudness of `samples` (see `bands`). Each band's power is the
/// mean of three windowed Goertzel filters across its width, so a band hears
/// all of its pitches and no FFT is needed for so few bands.
pub fn bands_of(samples: &[f32], count: usize) -> Vec<f32> {
    use std::f32::consts::PI;
    let n = samples.len() as f32;
    let windowed: Vec<f32> = samples.iter().enumerate().map(|(i, x)| x * (0.5 - 0.5 * (2.0 * PI * i as f32 / n).cos())).collect();
    let (low, high) = (90.0f32, 4000.0f32);
    let pitch = |b: f32| low * (high / low).powf(b / count.max(1) as f32);
    let power_at = |f: f32| {
        let coeff = 2.0 * (2.0 * PI * f / 16000.0).cos();
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for x in &windowed {
            let s0 = x + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0)
    };
    (0..count)
        .map(|b| {
            let power = [0.17, 0.5, 0.83].iter().map(|k| power_at(pitch(b as f32 + k))).sum::<f32>() / 3.0;
            // To a 0..1 loudness on a decibel scale, full scale at 0 dB:
            // -60 dB and below is nothing.
            let db = 10.0 * (power / (n * n / 16.0) + 1e-12).log10();
            ((db + 60.0) / 50.0).clamp(0.0, 1.0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_lights_its_own_band_most() {
        let tone: Vec<f32> = (0..512).map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 16000.0).sin()).collect();
        let b = bands_of(&tone, 16);
        let loudest = b.iter().enumerate().max_by(|x, y| x.1.total_cmp(y.1)).unwrap().0;
        // 1 kHz lies in band 10 (counted from 0) of 16 from 90 Hz to 4 kHz, spaced by pitch.
        assert_eq!(loudest, 10, "{b:?}");
        assert!(b[10] > 0.6 && b[2] < 0.3, "{b:?}");
        assert!(bands_of(&vec![0.0; 512], 16).iter().all(|v| *v == 0.0));
    }

    #[test]
    fn sound_that_stopped_coming_is_over() {
        let ring = Ring::new();
        assert_eq!(ring.level(), 0.0);
        ring.push(&[0, 64].repeat(1000));
        assert!(ring.level() > 0.9);
        std::thread::sleep(OVER + Duration::from_millis(50));
        assert_eq!(ring.level(), 0.0);
    }

    #[test]
    fn a_call_turns_the_microphone_off_and_leaves_it_as_it_was() {
        let mic = Switch::new();
        mic.call(true);
        assert!(mic.off());
        mic.call(false);
        assert!(!mic.off(), "it was on before");
        mic.call(true);
        mic.turn(false);
        assert!(!mic.off(), "turned on during the call");
        mic.turn(true);
        mic.call(false);
        assert!(!mic.off(), "off again for the rest of the call alone");
        mic.turn(true);
        mic.call(true);
        mic.call(false);
        assert!(mic.off(), "it was off before");
        mic.call(true);
        mic.turn(false);
        mic.call(false);
        assert!(!mic.off(), "they turned it on, and it stays on");
    }
}
