//! Hears that somebody has begun to speak, before the first words are written.
//!
//! The listener's words come about 0.7 seconds after a sentence begins, and
//! an agent should be off the screen sooner. So the microphone's sound is read
//! here as well, 20 ms at a time. A frame counts as voice when it is well above
//! the room's own level, which is followed all the time, and has the steady
//! pitch of a voice; a fan, a click, a key or a knock has none. Six such frames
//! within a quarter of a second are the start of speech.
//!
//! It may be wrong, about music for instance, so it only holds the work for a
//! moment ([`HOLD`]): when no words follow, the work goes on.

use std::time::Duration;

/// How long work on the screen is held when a voice is heard, unless words follow.
pub const HOLD: Duration = Duration::from_millis(1200);

/// 20 ms at 16 kHz.
const FRAME: usize = 320;
/// How far above the room a voice is, and the least it ever is, in decibels.
const ABOVE: f32 = 12.0;
const LEAST: f32 = -48.0;
/// Of the last `OF` frames, `NEED` must be voice.
const NEED: u32 = 6;
const OF: u32 = 12;
/// The pitches of a voice, as steps between repeats: 80 to 400 Hz.
const PITCH: std::ops::Range<usize> = 40..200;
/// How alike a sound and itself one pitch later must be.
const ALIKE: f32 = 0.6;

pub struct Onset {
    /// Samples not yet read, after the last frames kept to find the pitch in.
    samples: Vec<f32>,
    room: f32,
    recent: u32,
    odd: Option<u8>,
}

impl Default for Onset {
    fn default() -> Onset {
        Onset { samples: vec![], room: -45.0, recent: 0, odd: None }
    }
}

impl Onset {
    /// Takes raw 16-bit little-endian mono samples. True while a voice is heard.
    pub fn feed(&mut self, bytes: &[u8]) -> bool {
        let all = self.odd.take().into_iter().chain(bytes.iter().copied()).collect::<Vec<u8>>();
        let pairs = all.chunks_exact(2);
        self.odd = pairs.remainder().first().copied();
        self.samples.extend(pairs.map(|p| i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.0));
        // Two frames are looked at, so that the lowest pitch repeats in them.
        while self.samples.len() >= 2 * FRAME {
            let voice = self.frame();
            self.recent = (self.recent << 1 | u32::from(voice)) & ((1 << OF) - 1);
            self.samples.drain(..FRAME);
        }
        self.recent.count_ones() >= NEED
    }

    fn frame(&mut self) -> bool {
        let s = &self.samples[..2 * FRAME];
        let mean = s.iter().sum::<f32>() / s.len() as f32;
        let power = s.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / s.len() as f32;
        let level = 10.0 * (power + 1e-10).log10();
        let voice = level > (self.room + ABOVE).max(LEAST) && pitched(s, mean);
        // The room's level falls at once and rises slowly, slower yet in speech.
        self.room += (level - self.room) * if level < self.room { 0.2 } else if voice { 0.0005 } else { 0.02 };
        voice
    }
}

/// Whether a sound repeats at the pitch of a voice.
fn pitched(s: &[f32], mean: f32) -> bool {
    // Every second sample is enough for these pitches.
    let s: Vec<f32> = s.iter().step_by(2).map(|v| v - mean).collect();
    (PITCH.start / 2..PITCH.end / 2).any(|lag| {
        let (a, b) = (&s[..s.len() - lag], &s[lag..]);
        let (mut ab, mut aa, mut bb) = (0.0, 1e-9, 1e-9);
        for (x, y) in a.iter().zip(b) {
            (ab, aa, bb) = (ab + x * y, aa + x * x, bb + y * y);
        }
        ab / (aa * bb as f32).sqrt() > ALIKE && turns(&s) > 3
    })
}

/// How often a sound crosses zero: a hum lower than any voice hardly does.
fn turns(s: &[f32]) -> usize {
    s.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(sound: impl Fn(usize) -> f32, seconds: f32) -> Option<f32> {
        let mut o = Onset::default();
        let mut noise = 7u32;
        let mut room = || { noise = noise.wrapping_mul(1664525).wrapping_add(1013904223); (noise >> 16) as f32 / 65536.0 - 0.5 };
        for n in 0..(seconds * 100.0) as usize {
            let bytes: Vec<u8> = (n * 160..(n + 1) * 160).flat_map(|i| (((sound(i) + room() * 0.004) * 32767.0) as i16).to_le_bytes()).collect();
            if o.feed(&bytes) {
                return Some(n as f32 / 100.0);
            }
        }
        None
    }

    /// Noise with no pitch in it, the same for each run.
    fn hiss(i: usize) -> f32 {
        let mut h = (i as u64).wrapping_add(0x9e3779b97f4a7c15).wrapping_mul(0xbf58476d1ce4e5b9);
        h = (h ^ (h >> 27)).wrapping_mul(0x94d049bb133111eb);
        ((h ^ (h >> 31)) >> 48) as f32 / 65536.0 - 0.5
    }

    #[test]
    fn a_voice_is_heard_soon_and_the_noises_of_a_room_are_not() {
        let t = |i: usize| i as f32 / 16000.0;
        let tone = |i: usize, hz: f32| (1..6).map(|h| (t(i) * hz * h as f32 * std::f32::consts::TAU).sin() / h as f32).sum::<f32>() * 0.05;
        let begun = heard(|i| if t(i) > 1.0 { tone(i, 120.0) } else { 0.0 }, 3.0).unwrap();
        assert!((1.08..1.25).contains(&begun), "{begun}");
        // A knock each third of a second, and a fan: a hiss that starts.
        assert_eq!(heard(|i| if i % 5000 < 300 { hiss(i) } else { 0.0 }, 4.0), None);
        assert_eq!(heard(|i| if t(i) > 1.0 { hiss(i) * 0.2 } else { 0.0 }, 4.0), None);
        // A short beep is no speech.
        assert_eq!(heard(|i| if (1.0..1.06).contains(&t(i)) { tone(i, 200.0) } else { 0.0 }, 3.0), None);
    }

    /// Shows when a voice is heard in a recording: raw 16 kHz mono in `ONSET`.
    #[test]
    #[ignore]
    fn recording() {
        let raw = std::fs::read(std::env::var("ONSET").unwrap()).unwrap();
        let (mut o, mut was) = (Onset::default(), false);
        for (n, c) in raw.chunks(3200).enumerate() {
            let now = o.feed(c);
            if now != was {
                println!("{:.1} s {}", (n + 1) as f32 / 10.0, if now { "voice" } else { "none" });
            }
            was = now;
        }
    }
}
