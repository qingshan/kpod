//! "Spoken Word" equalizer: clearer speech from the decoded PCM.
//!
//! Cuts rumble and low bass, lifts the consonants, and softens hiss. A limiter
//! keeps the boosted peaks from clipping.

use std::f32::consts::{FRAC_1_SQRT_2, PI};

/// Level change before the filters. Keeps speech about as loud as without them.
const PREAMP_DB: f32 = -1.0;
/// Highest output sample: -1 dBFS.
const CEILING: f32 = 0.891 * 32768.0;
/// How fast the limiter lets go after a peak.
const RELEASE_SECS: f32 = 0.1;
/// Fade between plain and equalized sound, so switching does not click.
const FADE_SECS: f32 = 0.03;

#[derive(Clone, Copy)]
enum Shape {
    HighPass,
    LowShelf(f32),
    Peak(f32),
    HighShelf(f32),
}

/// Shape with its gain in dB, frequency in Hz, and Q.
const BANDS: [(Shape, f32, f32); 4] = [
    (Shape::HighPass, 80.0, FRAC_1_SQRT_2),
    (Shape::LowShelf(-3.0), 200.0, FRAC_1_SQRT_2),
    (Shape::Peak(4.5), 2500.0, 0.8),
    (Shape::HighShelf(-3.0), 8000.0, FRAC_1_SQRT_2),
];

/// Second-order filter, coefficients from the RBJ Audio EQ Cookbook.
#[derive(Clone, Copy)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    fn new(shape: Shape, freq: f32, q: f32, rate: f32) -> Self {
        let w = 2.0 * PI * freq / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        // A high shelf is the low shelf mirrored: `sign` flips the cosine and
        // the odd terms.
        let shelf = |db: f32, sign: f32| {
            let c = sign * cos;
            let g = 10f32.powf(db / 40.0);
            let s = 2.0 * g.sqrt() * alpha;
            (
                [
                    g * ((g + 1.0) - (g - 1.0) * c + s),
                    sign * 2.0 * g * ((g - 1.0) - (g + 1.0) * c),
                    g * ((g + 1.0) - (g - 1.0) * c - s),
                ],
                [
                    (g + 1.0) + (g - 1.0) * c + s,
                    sign * -2.0 * ((g - 1.0) + (g + 1.0) * c),
                    (g + 1.0) + (g - 1.0) * c - s,
                ],
            )
        };
        let (b, a) = match shape {
            Shape::HighPass => (
                [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0],
                [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
            ),
            Shape::Peak(db) => {
                let g = 10f32.powf(db / 40.0);
                (
                    [1.0 + alpha * g, -2.0 * cos, 1.0 - alpha * g],
                    [1.0 + alpha / g, -2.0 * cos, 1.0 - alpha / g],
                )
            }
            Shape::LowShelf(db) => shelf(db, 1.0),
            Shape::HighShelf(db) => shelf(db, -1.0),
        };
        Self {
            b: b.map(|v| v / a[0]),
            a: [a[1] / a[0], a[2] / a[0]],
            z: [0.0; 2],
        }
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Filter state for one stream of interleaved samples.
pub struct SpokenWord {
    /// One filter chain per channel.
    chains: Vec<Vec<Biquad>>,
    preamp: f32,
    /// Limiter gain, shared by the channels so the stereo image stays put.
    gain: f32,
    release: f32,
    /// 0 is plain sound, 1 is fully equalized.
    mix: f32,
    fade_step: f32,
}

impl SpokenWord {
    /// `on` is the starting state; it applies without a fade.
    pub fn new(rate: u32, channels: usize, on: bool) -> Self {
        let rate = rate as f32;
        let chain: Vec<Biquad> = BANDS
            .iter()
            // Low-rate files have nothing up there to shape.
            .filter(|(_, freq, _)| *freq < rate * 0.45)
            .map(|&(shape, freq, q)| Biquad::new(shape, freq, q, rate))
            .collect();
        Self {
            chains: vec![chain; channels.max(1)],
            preamp: 10f32.powf(PREAMP_DB / 20.0),
            gain: 1.0,
            release: 1.0 - (-1.0 / (RELEASE_SECS * rate)).exp(),
            mix: if on { 1.0 } else { 0.0 },
            fade_step: 1.0 / (FADE_SECS * rate),
        }
    }

    /// Equalize in place, fading when `on` changed. While off, samples are
    /// left untouched.
    pub fn process(&mut self, samples: &mut [i16], on: bool) {
        if !on && self.mix == 0.0 {
            return;
        }
        for frame in samples.chunks_mut(self.chains.len()) {
            self.mix = if on {
                (self.mix + self.fade_step).min(1.0)
            } else {
                (self.mix - self.fade_step).max(0.0)
            };
            let mut wet = [0.0f32; 2];
            let mut peak = 0.0f32;
            for ((out, sample), chain) in wet.iter_mut().zip(&*frame).zip(&mut self.chains) {
                *out = chain
                    .iter_mut()
                    .fold(f32::from(*sample) * self.preamp, |x, band| band.run(x));
                peak = peak.max(out.abs());
            }
            self.gain += (1.0 - self.gain) * self.release;
            if peak * self.gain > CEILING {
                self.gain = CEILING / peak;
            }
            for (sample, out) in frame.iter_mut().zip(wet) {
                let dry = f32::from(*sample);
                *sample = (dry + (out * self.gain - dry) * self.mix).round() as i16;
            }
        }
        if self.mix == 0.0 {
            // Start clean the next time it is turned on.
            self.gain = 1.0;
            for band in self.chains.iter_mut().flatten() {
                band.z = [0.0; 2];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, amplitude: f32, rate: u32, secs: f32) -> Vec<i16> {
        (0..(rate as f32 * secs) as usize)
            .map(|i| (amplitude * (2.0 * PI * freq * i as f32 / rate as f32).sin()) as i16)
            .collect()
    }

    fn rms(samples: &[i16]) -> f64 {
        let sum: f64 = samples.iter().map(|&s| f64::from(s).powi(2)).sum();
        (sum / samples.len() as f64).sqrt()
    }

    /// Steady-state gain in dB for a quiet tone.
    fn gain_at(freq: f32, rate: u32) -> f64 {
        let dry = tone(freq, 3000.0, rate, 1.0);
        let mut wet = dry.clone();
        SpokenWord::new(rate, 1, true).process(&mut wet, true);
        let half = dry.len() / 2;
        20.0 * (rms(&wet[half..]) / rms(&dry[half..])).log10()
    }

    #[test]
    fn curve_favours_speech() {
        let preamp = f64::from(PREAMP_DB);
        for rate in [44100, 48000] {
            assert!(gain_at(40.0, rate) < preamp - 12.0, "rumble");
            assert!((gain_at(120.0, rate) - preamp + 3.3).abs() < 1.2, "bass");
            assert!((gain_at(2500.0, rate) - preamp - 4.5).abs() < 0.4, "speech");
            assert!((gain_at(14000.0, rate) - preamp + 2.8).abs() < 0.8, "hiss");
        }
    }

    #[test]
    fn low_rate_files_stay_stable() {
        for rate in [8000, 11025, 16000, 22050] {
            let gain = gain_at(1000.0, rate);
            assert!((-3.0..5.0).contains(&gain), "{rate}: {gain}");
        }
    }

    #[test]
    fn loud_boosted_audio_is_limited() {
        let mut loud = tone(2500.0, 32767.0, 44100, 0.5);
        SpokenWord::new(44100, 1, true).process(&mut loud, true);
        let peak = loud.iter().map(|s| i32::from(*s).abs()).max().unwrap();
        assert!(peak <= CEILING as i32 + 1, "{peak}");
        assert!(peak > 28000, "{peak}");
    }

    #[test]
    fn off_leaves_samples_untouched() {
        let dry = tone(300.0, 20000.0, 44100, 0.1);
        let mut out = dry.clone();
        SpokenWord::new(44100, 2, false).process(&mut out, false);
        assert_eq!(out, dry);
    }

    #[test]
    fn channels_do_not_leak_into_each_other() {
        let mut stereo: Vec<i16> = tone(1000.0, 9000.0, 44100, 0.2)
            .into_iter()
            .flat_map(|s| [s, 0])
            .collect();
        SpokenWord::new(44100, 2, true).process(&mut stereo, true);
        assert!(stereo.iter().skip(1).step_by(2).all(|&s| s == 0));
        assert!(stereo.iter().step_by(2).any(|&s| s > 5000));
    }

    #[test]
    fn switching_does_not_click() {
        let dry = tone(200.0, 12000.0, 44100, 0.6);
        let step = |s: &[i16]| {
            s.windows(2)
                .map(|w| (i32::from(w[1]) - i32::from(w[0])).abs())
                .max()
                .unwrap()
        };
        let mut out = dry.clone();
        let mut eq = SpokenWord::new(44100, 1, false);
        for (i, block) in out.chunks_mut(1152).enumerate() {
            eq.process(block, (5..12).contains(&i));
        }
        assert!(step(&out) <= step(&dry) * 5 / 4);
        assert_eq!(out[..5 * 1152], dry[..5 * 1152]);
        assert_eq!(out[15 * 1152..], dry[15 * 1152..], "off again");
    }
}
