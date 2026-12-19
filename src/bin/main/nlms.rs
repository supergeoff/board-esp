pub const FRAME_BYTES: usize = 8;
pub const PROBE_FRAMES: usize = 256;
pub const CAPTURE_FRAMES: usize = 160 * 64;
const BLOCK_FRAMES: usize = 160;
const TAPS: usize = 64;
const MEASURE_FRAMES: usize = CAPTURE_FRAMES / 2;
// A provisional 8-LSB AC RMS floor, to be checked on the board.
const MIN_AC_RMS: i64 = 8;
const REFERENCE: usize = 2;

pub fn probe(index: usize, level: u8) -> i16 {
    let mut x = (index % PROBE_FRAMES) as u32;
    x ^= x >> 4;
    x = x.wrapping_mul(0x45d9f3b);
    x ^= x >> 16;
    let sample = ((x >> 1) & 0x1fff) as i16 - 4096;
    sample * i16::from(level.min(4)) / 4
}

pub fn probe_frame(index: usize, level: u8) -> [u8; FRAME_BYTES] {
    let [lo, hi] = probe(index, level).to_le_bytes();
    [lo, hi, lo, hi, lo, hi, lo, hi]
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    Truncated,
    SilentReference,
    ClippedReference,
    WeakReference,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Slot {
    pub peak: u16,
    pub clipped: usize,
    // Signed squared Pearson coefficient. Positive lag means RX follows TX.
    pub correlation: f32,
    pub lag: usize,
}

impl Slot {
    fn observe(&mut self, sample: i16) {
        self.peak = self.peak.max(sample.unsigned_abs());
        self.clipped += usize::from(matches!(sample, i16::MIN | i16::MAX));
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Energy {
    pub raw: f32,
    pub residual: f32,
}

impl Energy {
    pub fn attenuation_ratio(self) -> Option<f32> {
        // Below one PCM step RMS, report a limit rather than a dB value.
        const RESIDUAL_FLOOR: f32 = MEASURE_FRAMES as f32 / (32768.0 * 32768.0);
        if self.residual < RESIDUAL_FLOOR {
            return None;
        }
        let ratio = self.raw / self.residual;
        (ratio.is_finite() && ratio > 0.0).then_some(ratio)
    }
}

#[derive(Debug, Default)]
pub struct Timing {
    pub blocks: usize,
    pub total_us: u64,
    pub max_us: u64,
    pub overruns: usize,
}

#[derive(Debug)]
pub struct Report {
    pub slots: [Slot; 4],
    pub result: Result<([Option<Energy>; 2], Timing), Fault>,
}

fn samples(frame: &[u8]) -> [i16; 4] {
    core::array::from_fn(|i| i16::from_le_bytes([frame[i * 2], frame[i * 2 + 1]]))
}

fn inspect(data: &[u8]) -> ([Slot; 4], [bool; 4]) {
    let mut slots = [Slot::default(); 4];
    let mut folded = [[0.0f32; PROBE_FRAMES]; 4];
    let mut sums = [0i64; 4];
    let mut squared = [0i64; 4];
    for (index, frame) in data.chunks_exact(FRAME_BYTES).enumerate() {
        for (slot, pcm) in samples(frame).into_iter().enumerate() {
            slots[slot].observe(pcm);
            if index >= MEASURE_FRAMES {
                let value = i64::from(pcm);
                folded[slot][index % PROBE_FRAMES] += f32::from(pcm);
                sums[slot] += value;
                squared[slot] += value * value;
            }
        }
    }
    // Keep whole-capture peak and clipping, but assess signal and coherence on the dB window.
    const COUNT: i64 = MEASURE_FRAMES as i64;
    const MIN_AC: i64 = (COUNT * MIN_AC_RMS) * (COUNT * MIN_AC_RMS);
    let mut pattern: [f32; PROBE_FRAMES] = core::array::from_fn(|i| f32::from(probe(i, 4)));
    let mean = pattern.iter().sum::<f32>() / PROBE_FRAMES as f32;
    pattern.iter_mut().for_each(|x| *x -= mean);
    let pattern_energy =
        pattern.iter().map(|x| x * x).sum::<f32>() * (MEASURE_FRAMES / PROBE_FRAMES) as f32;
    let has_signal = core::array::from_fn(|i| {
        let ac = squared[i] * COUNT - sums[i] * sums[i];
        correlate(
            &mut slots[i],
            &folded[i],
            &pattern,
            ac as f32 * (pattern_energy / COUNT as f32),
        );
        ac >= MIN_AC
    });
    (slots, has_signal)
}

fn correlate(
    slot: &mut Slot,
    folded: &[f32; PROBE_FRAMES],
    pattern: &[f32; PROBE_FRAMES],
    denom: f32,
) {
    if denom <= 0.0 {
        return;
    }
    for lag in 0..PROBE_FRAMES {
        let dot: f32 = pattern
            .iter()
            .enumerate()
            .map(|(i, x)| x * folded[(i + lag) % PROBE_FRAMES])
            .sum();
        let score = dot * dot.abs() / denom;
        if score.abs() > slot.correlation.abs() {
            slot.correlation = score.clamp(-1.0, 1.0);
            slot.lag = lag;
        }
    }
}

fn check_reference(reference: Slot, has_signal: bool) -> Result<(), Fault> {
    if reference.clipped != 0 {
        Err(Fault::ClippedReference)
    } else if !has_signal {
        Err(Fault::SilentReference)
    } else if reference.correlation.abs() < 0.36 {
        Err(Fault::WeakReference)
    } else {
        Ok(())
    }
}

struct Filter {
    history: [f32; 2 * TAPS],
    coefficients: [[f32; TAPS]; 2],
    head: usize,
}

impl Filter {
    fn step(&mut self, input: [i16; 4]) -> [f32; 2] {
        self.head = (self.head + TAPS - 1) % TAPS;
        let reference = f32::from(input[REFERENCE]) / 32768.0;
        self.history[self.head] = reference;
        self.history[self.head + TAPS] = reference;
        let history = &self.history[self.head..][..TAPS];
        let [a, b] = &mut self.coefficients;
        let mut prediction = [0.0f32; 2];
        let mut norm = 1e-8;
        for ((&x, &wa), &wb) in history.iter().zip(a.iter()).zip(b.iter()) {
            prediction[0] += x * wa;
            prediction[1] += x * wb;
            norm += x * x;
        }
        let residual = [
            f32::from(input[0]) / 32768.0 - prediction[0],
            f32::from(input[1]) / 32768.0 - prediction[1],
        ];
        let gain = 0.5 / norm;
        let [da, db] = residual.map(|e| e * gain);
        for ((&x, wa), wb) in history.iter().zip(a).zip(b) {
            *wa += da * x;
            *wb += db * x;
        }
        residual
    }
}

fn filter(
    data: &[u8],
    mic_ok: [bool; 2],
    mut now: impl FnMut() -> u64,
) -> ([Option<Energy>; 2], Timing) {
    let mut filter = Filter {
        history: [0.0; 2 * TAPS],
        coefficients: [[0.0; TAPS]; 2],
        head: 0,
    };
    let mut timing = Timing::default();
    let mut energy = [Energy::default(); 2];
    for (index, block) in data.chunks_exact(FRAME_BYTES * BLOCK_FRAMES).enumerate() {
        let start = now();
        for frame in block.chunks_exact(FRAME_BYTES) {
            let input = samples(frame);
            let residual = filter.step(input);
            if index >= MEASURE_FRAMES / BLOCK_FRAMES {
                for mic in 0..2 {
                    let raw = f32::from(input[mic]) / 32768.0;
                    energy[mic].raw += raw * raw;
                    energy[mic].residual += residual[mic] * residual[mic];
                }
            }
        }
        let duration = now().saturating_sub(start);
        timing.blocks += 1;
        timing.total_us += duration;
        timing.max_us = timing.max_us.max(duration);
        timing.overruns += usize::from(duration >= 10_000);
    }
    let mics = core::array::from_fn(|i| mic_ok[i].then_some(energy[i]));
    (mics, timing)
}

pub fn analyze(data: &[u8], now: impl FnMut() -> u64) -> Result<Report, Fault> {
    if data.len() != CAPTURE_FRAMES * FRAME_BYTES {
        return Err(Fault::Truncated);
    }
    let (slots, has_signal) = inspect(data);
    let mic_ok = core::array::from_fn(|i| has_signal[i] && slots[i].clipped == 0);
    let result = check_reference(slots[REFERENCE], has_signal[REFERENCE])
        .map(|()| filter(data, mic_ok, now));
    Ok(Report { slots, result })
}

#[cfg(test)]
mod test {
    use super::*;

    fn capture(reference_scale: i16, lag: usize) -> Vec<u8> {
        let mut data = vec![0u8; CAPTURE_FRAMES * 8];
        for frame in 0..CAPTURE_FRAMES {
            let reference = |delay| {
                let index = (frame + 256 - lag - delay) % 256;
                probe(index, 4) * reference_scale
            };
            let samples = [-reference(37) / 3, reference(13) / 2, reference(0), 0];
            for (slot, value) in samples.iter().enumerate() {
                let sample = *value;
                let offset = frame * 8 + slot * 2;
                data[offset..offset + 2].copy_from_slice(&sample.to_le_bytes());
            }
        }
        data
    }

    #[test]
    fn pcm_duplicates_sample_in_all_four_slots() {
        assert_eq!(probe_frame(18, 0), [0; 8]);
        let frame = probe_frame(18, 4);
        let expected = probe(18, 4).to_le_bytes();
        assert_ne!(expected, [0, 0]);
        assert_eq!(
            frame,
            [
                expected[0],
                expected[1],
                expected[0],
                expected[1],
                expected[0],
                expected[1],
                expected[0],
                expected[1]
            ]
        );
    }

    #[test]
    fn probe_limits() {
        assert_eq!(probe(1, 0), 0);
        assert_eq!(probe(17, 0), 0);
        for i in 0..256 {
            assert!(probe(i, 4).unsigned_abs() <= 4096);
            assert_eq!(probe(i, 4), probe(i + 256, 4));
        }
        assert!(probe(3, 4) != probe(4, 4));
    }

    #[test]
    fn disappearing_reference_invalidates_evaluation() {
        let mut data = capture(1, 0);
        for f in data[40960..].chunks_exact_mut(8) {
            f[4..6].fill(0);
        }
        let report = analyze(&data, || 0).unwrap();
        assert_eq!(report.result.unwrap_err(), Fault::SilentReference);
    }

    #[test]
    fn dc_and_quiet_floor_are_not_mic_signals() {
        let mut data = capture(1, 0);
        for (i, f) in data[40960..].chunks_exact_mut(8).enumerate() {
            f[..2].copy_from_slice(&1024i16.to_le_bytes());
            f[2..4].copy_from_slice(&((i % 2) as i16).to_le_bytes());
        }
        let (mics, _) = analyze(&data, || 0).unwrap().result.unwrap();
        assert_eq!(mics, [None, None]);
    }

    #[test]
    fn measured_energy_only_includes_the_last_32_blocks() {
        let mut data = capture(1, 0);
        for (i, f) in data[40960..].chunks_exact_mut(8).enumerate() {
            let a: i16 = if i % 2 == 0 { 8192 } else { -8192 };
            f[..2].copy_from_slice(&a.to_le_bytes());
            f[2..4].copy_from_slice(&(a / 2).to_le_bytes());
        }
        let report = analyze(&data, || 0).unwrap();
        assert_eq!(report.slots[2].lag, 0);
        assert!(report.slots[2].correlation > 0.999);
        let ([a, b], timing) = report.result.unwrap();
        assert_eq!(a.unwrap().raw, 320.0);
        assert_eq!(b.unwrap().raw, 80.0);
        assert_eq!(timing.overruns, 0);
    }

    #[test]
    fn independent_update_and_history() {
        let mut filter = Filter {
            history: [0.; 128],
            coefficients: [[0.; 64]; 2],
            head: 0,
        };
        assert_eq!(filter.step([8192, -16384, 16384, 0]), [0.25, -0.5]);
        assert!((filter.coefficients[0][0] - 0.25).abs() < 1e-6);
        assert!((filter.coefficients[1][0] + 0.5).abs() < 1e-6);
        filter.coefficients[0][1] = 0.75;
        assert_eq!(filter.step([0, 0, 0, 0]), [-0.375, 0.0]);
    }

    #[test]
    fn attenuation_ratio_requires_a_measurable_residual() {
        let energy = |residual| Energy {
            raw: 320.0,
            residual,
        };
        assert_eq!(energy(0.0).attenuation_ratio(), None);
        assert_eq!(energy(1.0e-8).attenuation_ratio(), None);
        assert_eq!(energy(80.0).attenuation_ratio(), Some(4.0));
    }

    #[test]
    fn inverted_echo() {
        let data = capture(-1, 19);
        let report = analyze(&data, || 0).expect("complete take");
        assert!(report.slots[2].correlation < -0.9);
        assert_eq!(report.slots[2].lag, 19);
        let (mics, _) = report.result.expect("reference is present");
        for mic in mics {
            let mic = mic.expect("microphone is usable");
            assert!(mic.raw > 100.0 * mic.residual);
        }
    }

    #[test]
    fn timing_uses_joint_blocks() {
        let data = capture(1, 8);
        let mut next = 0u64;
        let report = analyze(&data, || {
            next += 10_000;
            next
        })
        .expect("reference is present");
        let (_, timing) = report.result.unwrap();
        assert_eq!(timing.blocks, 64);
        assert_eq!(timing.overruns, 64);
        assert_eq!(timing.max_us, 10_000);
        assert_eq!(timing.total_us, 640_000);
    }

    #[test]
    fn invalid_inputs() {
        assert_eq!(analyze(&[0u8; 7], || 0).unwrap_err(), Fault::Truncated);
        assert_eq!(analyze(&[0u8; 8], || 0).unwrap_err(), Fault::Truncated);
        let silent = capture(0, 0);
        assert_eq!(
            analyze(&silent, || panic!("no filtering"))
                .unwrap()
                .result
                .unwrap_err(),
            Fault::SilentReference
        );
        let mut clipped = capture(1, 8);
        clipped[4..6].copy_from_slice(&i16::MIN.to_le_bytes());
        let report = analyze(&clipped, || panic!("no filtering")).unwrap();
        assert_eq!(report.slots[2].peak, 32768);
        assert_eq!(report.result.unwrap_err(), Fault::ClippedReference);
    }

    #[test]
    fn muted_or_clipped_mic_does_not_report_attenuation() {
        let mut data = capture(1, 8);
        for frame in data.chunks_exact_mut(8) {
            frame[..2].fill(0);
        }
        data[2..4].copy_from_slice(&i16::MAX.to_le_bytes());
        let (mics, _) = analyze(&data, || 0).unwrap().result.unwrap();
        assert_eq!(mics, [None, None]);
    }

    #[test]
    fn uncorrelated_reference_is_rejected() {
        let mut data = capture(1, 8);
        for frame in 0..CAPTURE_FRAMES {
            let value: i16 = if frame % 2 == 0 { 1000 } else { -1000 };
            data[frame * 8 + 4..frame * 8 + 6].copy_from_slice(&value.to_le_bytes());
        }
        // Frames stay patterned, but the slot carries no probe waveform.
        assert_eq!(
            analyze(&data, || panic!("no filtering"))
                .unwrap()
                .result
                .unwrap_err(),
            Fault::WeakReference
        );
    }
}
