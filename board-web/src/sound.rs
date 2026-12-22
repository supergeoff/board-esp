//! The sound of the page as samples: the test tone, a take played on one channel, and the
//! resampling of the browser's capture to the board's 16 kHz.

use board_model::{mic, tone};

const FULL_SCALE: f32 = 32_768.0;

/// The test tone of `level`, as the board plays it: `tone::FRAMES` samples at 16 kHz.
pub fn tone(level: u8) -> Vec<f32> {
    (0..tone::FRAMES)
        .map(|frame| f32::from(tone::sample(frame, level)) / FULL_SCALE)
        .collect()
}

/// A take (16-bit PCM, two channels) as `channel` at `level`, mono, 16 kHz.
pub fn clip(input: &[u8], channel: mic::Channel, level: u8) -> Vec<f32> {
    let mut rendered = vec![0; input.len()];
    let bytes = mic::render(input, &mut rendered, channel, level);
    rendered[..bytes]
        .chunks_exact(mic::FRAME_BYTES)
        .map(|frame| f32::from(i16::from_le_bytes([frame[0], frame[1]])) / FULL_SCALE)
        .collect()
}

/// Turns mono blocks of any rate into the two-channel 16-bit PCM of the board, at 16 kHz, by
/// linear interpolation. It keeps its place between blocks, so the seams are smooth.
pub struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Place of the next output sample, in input samples from the start of the next block. It is
    /// negative when it lies between the last sample of the previous block and the next block.
    next: f64,
    last: f32,
}

impl Resampler {
    pub fn new(rate: u32) -> Resampler {
        Resampler {
            step: f64::from(rate.max(1)) / f64::from(tone::SAMPLE_RATE),
            next: 0.0,
            last: 0.0,
        }
    }

    pub fn rate(&self) -> f64 {
        self.step * f64::from(tone::SAMPLE_RATE)
    }

    /// Appends the frames of `block` to `out`, each as the same sample on both channels.
    pub fn push(&mut self, block: &[f32], out: &mut Vec<u8>) {
        let count = block.len() as f64;
        while self.next < count - 1.0 {
            let base = self.next.floor();
            let at = |index: f64| {
                if index < 0.0 {
                    self.last
                } else {
                    block[index as usize]
                }
            };
            let fraction = (self.next - base) as f32;
            let sample = at(base) + (at(base + 1.0) - at(base)) * fraction;
            let [lo, hi] = ((sample.clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes();
            out.extend_from_slice(&[lo, hi, lo, hi]);
            self.next += self.step;
        }
        if let Some(last) = block.last() {
            self.next -= count;
            self.last = *last;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_matches_the_board_samples() {
        for level in 1..=4 {
            let samples = tone(level);
            assert_eq!(samples.len(), tone::FRAMES);
            for frame in [0, 1, 100, 1_000, tone::FRAMES - 1] {
                let expected = f32::from(tone::sample(frame, level)) / FULL_SCALE;
                assert_eq!(samples[frame], expected, "level {level}, frame {frame}");
            }
            assert!(samples.iter().any(|s| s.abs() > 0.01));
        }
    }

    #[test]
    fn muted_tone_is_silent() {
        assert!(tone(0).iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn clip_takes_one_channel_at_the_level() {
        // Two frames: A = 4000, B = -8000.
        let mut input = Vec::new();
        for (a, b) in [(4_000i16, -8_000i16), (-4_000, 8_000)] {
            input.extend_from_slice(&a.to_le_bytes());
            input.extend_from_slice(&b.to_le_bytes());
        }
        let a = clip(&input, mic::Channel::A, 4);
        assert_eq!(a, [4_000.0 / FULL_SCALE, -4_000.0 / FULL_SCALE]);
        let b = clip(&input, mic::Channel::B, 2);
        assert_eq!(b, [-4_000.0 / FULL_SCALE, 4_000.0 / FULL_SCALE]);
        assert!(clip(&input, mic::Channel::A, 0).iter().all(|s| *s == 0.0));
    }

    fn mono(pcm: &[u8]) -> Vec<i16> {
        pcm.chunks_exact(4)
            .map(|frame| i16::from_le_bytes([frame[0], frame[1]]))
            .collect()
    }

    #[test]
    fn same_rate_passes_through_on_both_channels() {
        let mut resampler = Resampler::new(16_000);
        let mut out = Vec::new();
        resampler.push(&[0.0, 0.5, -0.5, 0.25], &mut out);
        resampler.push(&[1.0], &mut out);
        // The last sample of a block waits for the next one.
        assert_eq!(mono(&out), [0, 16_383, -16_383, 8_191]);
        assert!(out.chunks_exact(4).all(|f| f[..2] == f[2..]));
    }

    #[test]
    fn three_times_the_rate_gives_a_third_of_the_frames() {
        let mut resampler = Resampler::new(48_000);
        let mut out = Vec::new();
        let block: Vec<f32> = (0..4_800).map(|n| (n as f32 / 4_800.0) - 0.5).collect();
        resampler.push(&block, &mut out);
        let frames = out.len() / 4;
        assert!((1_599..=1_600).contains(&frames), "{frames}");
        let samples = mono(&out);
        assert!(samples.windows(2).all(|pair| pair[1] > pair[0]));
    }

    #[test]
    fn blocks_give_the_same_samples_as_one_piece() {
        let signal: Vec<f32> = (0..1_000).map(|n| (n as f32 * 0.05).sin()).collect();
        let mut whole = Vec::new();
        Resampler::new(44_100).push(&signal, &mut whole);
        let mut split = Vec::new();
        let mut resampler = Resampler::new(44_100);
        for part in signal.chunks(128) {
            resampler.push(part, &mut split);
        }
        let (whole, split) = (mono(&whole), mono(&split));
        let shared = whole.len().min(split.len());
        assert!(shared > 300);
        for (a, b) in whole[..shared].iter().zip(&split[..shared]) {
            assert!((a - b).abs() <= 1, "{a} {b}");
        }
    }

    #[test]
    fn a_slower_rate_makes_more_frames() {
        let mut resampler = Resampler::new(8_000);
        let mut out = Vec::new();
        resampler.push(&vec![0.1; 800], &mut out);
        assert!((1_597..=1_600).contains(&(out.len() / 4)));
        assert_eq!(resampler.rate(), 8_000.0);
    }
}
