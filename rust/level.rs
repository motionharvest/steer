//! Steer's loudness: raises the speech to a set loudness before it is played.
//!
//! Kokoro's speech comes out quiet, near -21 LUFS for am_fenrir and lower for
//! other voices, while music and video sit near -14. So each part of speech
//! goes through three steps before the player gets it:
//!
//! 1. Measure. The speech heard so far is measured as ITU-R BS.1770 measures
//!    loudness: weighted the way hearing weights it, in 400 ms blocks, with
//!    the pauses between words gated out. The measure runs on over every part
//!    this voice has said, so it settles on the voice's own loudness.
//! 2. Raise. The gain is the distance from that measure to the target. It is
//!    never under 1, so speech already at the target is left as it came.
//! 3. Hold. A limiter that looks 5 ms ahead turns down only the peaks the
//!    gain would push past one decibel under full scale, so nothing clips.
//!
//! The samples keep their count, so the words Kokoro timed still fall where
//! it timed them.
//!
//! `STEER_LOUDNESS` sets the loudness at the speakers in LUFS (-18: at -14, where
//! streaming music and video sit, a lone voice is louder than they are), or `off` plays the speech as Kokoro made
//! it. The speech is one channel played on both speakers, which together are
//! 3 LU louder than the channel alone, so the channel is raised to 3 LU under
//! what is asked for.

use std::collections::VecDeque;
use std::f64::consts::PI;

/// The loudness at the speakers that speech is raised to, in LUFS, when
/// `STEER_LOUDNESS` names none.
pub const TARGET: f64 = -18.0;
/// How much louder two speakers playing one channel are than the channel alone.
const SPEAKERS: f64 = 3.01;
/// The most the speech is raised, in decibels, so a faint part is not blown up.
const MOST: f64 = 15.0;
/// No sample leaves above this: one decibel under full scale.
const CEILING: f64 = 0.891;
/// Blocks quieter than this are not speech and are left out of the measure.
const FLOOR: f64 = -70.0;
/// The measure's bins: tenths of a LU from `FLOOR` up to full scale.
const BINS: usize = 700;

fn lufs(energy: f64) -> f64 {
    -0.691 + 10.0 * energy.log10()
}

/// One second-order filter, kept between parts.
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn new(b: [f64; 3], a: [f64; 3]) -> Biquad {
        Biquad { b: [b[0] / a[0], b[1] / a[0], b[2] / a[0]], a: [a[1] / a[0], a[2] / a[0]], z: [0.0; 2] }
    }

    /// The first stage of K-weighting: a shelf that lifts what is above 1.7 kHz
    /// by 4 dB. The standard gives it for 48 kHz; this is the same filter at
    /// any rate, as libebur128 and ffmpeg make it.
    fn shelf(rate: f64) -> Biquad {
        let (gain, q, fc) = (3.999_843_853_973_347_f64, 0.707_175_236_955_419_6_f64, 1_681.974_450_955_533_f64);
        let k = (PI * fc / rate).tan();
        let high = 10f64.powf(gain / 20.0);
        let band = high.powf(0.499_666_774_154_541_6);
        Biquad::new(
            [high + band * k / q + k * k, 2.0 * (k * k - high), high - band * k / q + k * k],
            [1.0 + k / q + k * k, 2.0 * (k * k - 1.0), 1.0 - k / q + k * k],
        )
    }

    /// The second stage: a high-pass that drops what is under 38 Hz.
    fn pass(rate: f64) -> Biquad {
        let (q, fc) = (0.500_327_037_323_877_3_f64, 38.135_470_876_024_44_f64);
        let k = (PI * fc / rate).tan();
        let a0 = 1.0 + k / q + k * k;
        Biquad::new([a0, -2.0 * a0, a0], [a0, 2.0 * (k * k - 1.0), 1.0 - k / q + k * k])
    }

    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// How loud the speech so far is, as BS.1770 measures one channel.
pub struct Meter {
    shelf: Biquad,
    pass: Biquad,
    /// Samples in a tenth of a second: four of these make a block.
    step: usize,
    sum: f64,
    count: usize,
    /// The energy of the last four tenths.
    last: VecDeque<f64>,
    /// Blocks above `FLOOR` by loudness: how many, and their energy.
    bins: Vec<(u64, f64)>,
    /// Everything heard, for speech still shorter than one block.
    all: (u64, f64),
}

impl Meter {
    pub fn new(rate: u32) -> Meter {
        Meter {
            shelf: Biquad::shelf(rate as f64),
            pass: Biquad::pass(rate as f64),
            step: (rate / 10).max(1) as usize,
            sum: 0.0,
            count: 0,
            last: VecDeque::new(),
            bins: vec![(0, 0.0); BINS],
            all: (0, 0.0),
        }
    }

    pub fn hear(&mut self, samples: &[f64]) {
        for &s in samples {
            let y = self.pass.run(self.shelf.run(s));
            self.sum += y * y;
            self.count += 1;
            self.all = (self.all.0 + 1, self.all.1 + y * y);
            if self.count < self.step {
                continue;
            }
            self.last.push_back(self.sum / self.step as f64);
            self.sum = 0.0;
            self.count = 0;
            if self.last.len() > 4 {
                self.last.pop_front();
            }
            if self.last.len() == 4 {
                let energy = self.last.iter().sum::<f64>() / 4.0;
                let at = lufs(energy);
                if at >= FLOOR {
                    let bin = &mut self.bins[(((at - FLOOR) * 10.0) as usize).min(BINS - 1)];
                    *bin = (bin.0 + 1, bin.1 + energy);
                }
            }
        }
    }

    /// The loudness in LUFS, or none while nothing above the floor was heard.
    pub fn loudness(&self) -> Option<f64> {
        let (n, energy) = self.bins.iter().fold((0, 0.0), |t, b| (t.0 + b.0, t.1 + b.1));
        if n == 0 {
            // Shorter than one block so far: all of it, pauses included.
            let at = lufs(self.all.1 / self.all.0.max(1) as f64);
            return (at >= FLOOR).then_some(at);
        }
        // The pauses: blocks more than 10 LU under the rest are left out.
        let gate = lufs(energy / n as f64) - 10.0;
        let from = (((gate - FLOOR) * 10.0).max(0.0) as usize).min(BINS - 1);
        let (n, energy) = self.bins[from..].iter().fold((0, 0.0), |t, b| (t.0 + b.0, t.1 + b.1));
        (n > 0).then(|| lufs(energy / n as f64))
    }
}

/// Raises one voice's speech to the target, part by part.
pub struct Leveler {
    /// The loudness of the channel itself, in LUFS.
    target: f64,
    rate: u32,
    meter: Meter,
    /// The gain the part before this one ended on.
    gain: Option<f64>,
    /// How far the limiter is still turned down, from the part before.
    held: f64,
}

impl Leveler {
    pub fn new(target: f64, rate: u32) -> Leveler {
        Leveler { target, rate, meter: Meter::new(rate), gain: None, held: 1.0 }
    }

    /// The leveler `STEER_LOUDNESS` asks for: its number as the loudness at
    /// the speakers, the usual one when it names none, and no leveler when it
    /// says `off`.
    pub fn from_env(rate: u32) -> Option<Leveler> {
        let set = std::env::var("STEER_LOUDNESS").unwrap_or_default();
        if set.trim().eq_ignore_ascii_case("off") {
            return None;
        }
        let speakers = set.trim().parse::<f64>().ok().filter(|t| t.is_finite()).unwrap_or(TARGET);
        Some(Leveler::new(speakers - SPEAKERS, rate))
    }

    /// The gain that brings the speech heard so far to the target.
    fn wanted(&self) -> f64 {
        match self.meter.loudness() {
            Some(at) => 10f64.powf((self.target - at).clamp(0.0, MOST) / 20.0),
            None => self.gain.unwrap_or(1.0),
        }
    }

    /// One part of speech, as 16-bit little-endian samples, leveled. It comes
    /// back with as many samples as it had.
    pub fn level(&mut self, pcm: &[u8]) -> Vec<u8> {
        let n = pcm.len() / 2;
        let samples: Vec<f64> = (0..n).map(|i| i16::from_le_bytes([pcm[2 * i], pcm[2 * i + 1]]) as f64 / 32768.0).collect();
        self.meter.hear(&samples);
        let to = self.wanted();
        let from = self.gain.replace(to).unwrap_or(to);
        if from == 1.0 && to == 1.0 && self.held == 1.0 {
            return pcm.to_vec();
        }
        // The gain moves to its new value over the part's first 20 ms.
        let ramp = (self.rate / 50).max(1) as usize;
        let raised: Vec<f64> = samples
            .iter()
            .enumerate()
            .map(|(i, s)| s * if i < ramp { from + (to - from) * i as f64 / ramp as f64 } else { to })
            .collect();
        let mut out = Vec::with_capacity(pcm.len());
        for s in self.hold(&raised) {
            out.extend_from_slice(&((s * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes());
        }
        out.extend_from_slice(&pcm[2 * n..]);
        out
    }

    /// Turns down what would pass the ceiling. Each sample needs some gain at
    /// most; the limiter takes the least of those over the 5 ms ahead, lets
    /// it recover over 80 ms, and smooths it over the same 5 ms, which keeps
    /// it at or under what every sample needs.
    fn hold(&mut self, x: &[f64]) -> Vec<f64> {
        let n = x.len();
        let need: Vec<f64> = x.iter().map(|s| if s.abs() > CEILING { CEILING / s.abs() } else { 1.0 }).collect();
        if n == 0 || (self.held == 1.0 && need.iter().all(|&g| g == 1.0)) {
            return x.to_vec();
        }
        let ahead = (self.rate / 200).max(1) as usize;
        let recover = 1.0 - (-1.0 / (self.rate as f64 * 0.08)).exp();
        // least[i] is the least gain needed from sample i to `ahead` after it.
        let mut least = vec![1.0; n];
        let mut window: VecDeque<usize> = VecDeque::new();
        let mut next = 0;
        for (i, slot) in least.iter_mut().enumerate() {
            while next < n && next <= i + ahead {
                while window.back().is_some_and(|&b| need[b] >= need[next]) {
                    window.pop_back();
                }
                window.push_back(next);
                next += 1;
            }
            while window.front().is_some_and(|&f| f < i) {
                window.pop_front();
            }
            *slot = need[window[0]];
        }
        // The part before left the limiter at `held`; a peak in this part's
        // first 5 ms was out of its sight, so it starts no higher than that needs.
        let before = self.held.min(least[0]);
        let mut gains = Vec::with_capacity(n);
        let mut gain = before;
        for &l in &least {
            gain = l.min(gain + (1.0 - gain) * recover);
            gains.push(gain);
        }
        let mut sum = before * ahead as f64;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            sum += gains[i];
            out.push(x[i] * (sum / (ahead + 1) as f64).min(need[i]));
            sum -= if i >= ahead { gains[i - ahead] } else { before };
        }
        self.held = if gain > 0.9999 { 1.0 } else { gain };
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 24000;
    /// The channel's loudness these tests level to.
    const TARGET: f64 = -17.0;

    fn pcm(samples: &[f64]) -> Vec<u8> {
        samples.iter().flat_map(|s| ((s * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes()).collect()
    }

    fn samples(pcm: &[u8]) -> Vec<f64> {
        pcm.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0).collect()
    }

    /// Something like speech: a low tone with overtones, in syllables with
    /// pauses between them, whose loudest point is `peak`.
    fn speech(seconds: f64, peak: f64) -> Vec<f64> {
        (0..(seconds * RATE as f64) as usize)
            .map(|i| {
                let t = i as f64 / RATE as f64;
                let syllable = (PI * (t * 4.0).fract()).sin().powi(2) * if (t * 0.8).fract() < 0.7 { 1.0 } else { 0.0 };
                let tone = (2.0 * PI * 140.0 * t).sin() * 0.6 + (2.0 * PI * 420.0 * t).sin() * 0.25 + (2.0 * PI * 1900.0 * t).sin() * 0.15;
                peak * syllable * tone
            })
            .collect()
    }

    fn loudness(samples: &[f64]) -> f64 {
        let mut m = Meter::new(RATE);
        m.hear(samples);
        m.loudness().unwrap()
    }

    #[test]
    fn a_full_scale_tone_reads_as_the_standard_says() {
        // BS.1770: a 997 Hz sine at full scale in one channel reads -3.01 LKFS.
        let tone: Vec<f64> = (0..RATE as usize * 2).map(|i| (2.0 * PI * 997.0 * i as f64 / RATE as f64).sin()).collect();
        assert!((loudness(&tone) + 3.01).abs() < 0.15, "{}", loudness(&tone));
    }

    #[test]
    fn quiet_speech_is_raised_to_the_target() {
        let quiet = speech(6.0, 0.15);
        let before = loudness(&quiet);
        assert!(before < TARGET - 8.0, "{before}");
        let mut level = Leveler::new(TARGET, RATE);
        // In parts, as Kokoro sends it.
        let out: Vec<u8> = quiet.chunks(RATE as usize * 2).flat_map(|part| level.level(&pcm(part))).collect();
        let after = loudness(&samples(&out));
        assert!((after - TARGET).abs() < 1.0, "raised from {before} to {after}");
    }

    #[test]
    fn nothing_passes_the_ceiling() {
        // Quiet speech with sharp peaks near full scale: the gain would clip them.
        let mut spiky = speech(4.0, 0.1);
        for i in (500..spiky.len()).step_by(7001) {
            for (k, s) in spiky[i..i + 40].iter_mut().enumerate() {
                *s = if k % 2 == 0 { 0.95 } else { -0.95 };
            }
        }
        // A peak in a part's first samples too, out of the last part's sight.
        spiky[RATE as usize * 2 + 3] = 0.99;
        let mut level = Leveler::new(TARGET, RATE);
        let out: Vec<u8> = spiky.chunks(RATE as usize * 2).flat_map(|part| level.level(&pcm(part))).collect();
        let top = samples(&out).iter().fold(0.0f64, |m, s| m.max(s.abs()));
        assert!(top <= CEILING + 1.0 / 32768.0, "{top}");
        assert!(top > CEILING - 0.02, "the peaks should reach the ceiling, not fall far under it: {top}");
    }

    #[test]
    fn speech_already_loud_is_left_as_it_came() {
        let loud = pcm(&speech(4.0, 0.9));
        assert!(loudness(&samples(&loud)) > TARGET);
        assert_eq!(Leveler::new(TARGET, RATE).level(&loud), loud);
    }

    #[test]
    fn silence_stays_silent_and_every_part_keeps_its_length() {
        let mut level = Leveler::new(TARGET, RATE);
        assert_eq!(level.level(&[0; 4800]), vec![0; 4800]);
        // Speech, then silence, then a part with a stray last byte.
        let said = pcm(&speech(1.5, 0.1));
        assert_eq!(level.level(&said).len(), said.len());
        assert_eq!(level.level(&[0; 4800]), vec![0; 4800]);
        let mut odd = pcm(&speech(0.3, 0.1));
        odd.push(7);
        let out = level.level(&odd);
        assert_eq!((out.len(), out.last()), (odd.len(), Some(&7)));
        assert_eq!(level.level(&[]), Vec::<u8>::new());
    }
}
