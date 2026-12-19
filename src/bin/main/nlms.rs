use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32};

// Campaign state shared with audio.rs and main.rs. Only the nlms build compiles this module.
/// True from the accepted « Jouer » request until the campaign ends.
pub static CAMPAIGN_RUNNING: AtomicBool = AtomicBool::new(false);
/// What the Slint loop does during a take. The campaign sets it for each take and resets it to
/// `DisplayMode::Normal` on every path. Holds a `DisplayMode` as its `u8` value.
pub static DISPLAY_MODE: AtomicU8 = AtomicU8::new(DisplayMode::Normal as u8);
/// Screen progress: 1 to 20 while a take runs, then DIAG_DONE or DIAG_ABORTED.
pub static DIAG_PROGRESS: AtomicU32 = AtomicU32::new(0);
pub const DIAG_DONE: u32 = 100;
pub const DIAG_ABORTED: u32 = 101;
// Activity counters. They only count and never reset. The campaign reads them before and after
// each take, so the take line shows the change, whatever the log level.
/// Frames rendered by the Slint loop.
pub static RENDERS: AtomicU32 = AtomicU32::new(0);
/// Frames sent to the display over QSPI, by the Slint loop or by `resend_frame`.
pub static TRANSFERS: AtomicU32 = AtomicU32::new(0);
/// CST92xx events the touch reader logs, counted at the same call as the `info!` line.
pub static TOUCH_EVENT_LOGS: AtomicU32 = AtomicU32::new(0);

/// The work the Slint loop does in one pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DisplayMode {
    /// Render the frame, then send it to the screen.
    Normal = 0,
    /// Render the frame, but do not send it.
    RenderOnly = 1,
    /// Neither render nor send. The loop still handles events and its heartbeat.
    Frozen = 2,
    /// Send the framebuffer as it is, without rendering.
    TransferOnly = 3,
}

impl DisplayMode {
    pub const fn from_flags(render: bool, transfer: bool) -> DisplayMode {
        match (render, transfer) {
            (true, true) => DisplayMode::Normal,
            (true, false) => DisplayMode::RenderOnly,
            (false, false) => DisplayMode::Frozen,
            (false, true) => DisplayMode::TransferOnly,
        }
    }

    /// Reads a stored value. Only the campaign writes it, so any other value means Normal.
    pub const fn from_code(code: u8) -> DisplayMode {
        match code {
            1 => DisplayMode::RenderOnly,
            2 => DisplayMode::Frozen,
            3 => DisplayMode::TransferOnly,
            _ => DisplayMode::Normal,
        }
    }

    pub const fn renders(self) -> bool {
        matches!(self, DisplayMode::Normal | DisplayMode::RenderOnly)
    }

    pub const fn transfers(self) -> bool {
        matches!(self, DisplayMode::Normal | DisplayMode::TransferOnly)
    }
}

pub const FRAME_BYTES: usize = 8;
pub const PROBE_FRAMES: usize = 256;
pub const CAPTURE_FRAMES: usize = 160 * 64;
const BLOCK_FRAMES: usize = 160;
const TAPS: usize = 64;
const MEASURE_FRAMES: usize = CAPTURE_FRAMES / 2;
// A provisional 8-LSB AC RMS floor, to be checked on the board.
const MIN_AC_RMS: i64 = 8;
// Center the strongest path: the other microphone may lead or lag it.
const PRE_ROLL: usize = TAPS / 2;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Eligible,
    BelowFloor,
    Clipped,
    WeakCorrelation,
}

// First-half diagnostics for one microphone, kept even when alignment fails.
#[derive(Clone, Copy, Debug)]
pub struct MicCheck {
    pub ac_rms: f32,
    // Signed squared Pearson coefficient, as in Slot.
    pub correlation: f32,
    pub lag: usize,
    pub clipped: usize,
    pub status: Status,
}

// The stored correlation is r squared, so the minimum |r| of 0.6 is 0.36 here.
const MIN_SQUARED_CORRELATION: f32 = 0.36;

// The one eligibility rule: alignment and the serial log both read its result.
fn classify(signal: bool, clipped: usize, correlation: f32) -> Status {
    if !signal {
        Status::BelowFloor
    } else if clipped != 0 {
        Status::Clipped
    } else if correlation.abs() >= MIN_SQUARED_CORRELATION {
        Status::Eligible
    } else {
        Status::WeakCorrelation
    }
}

impl MicCheck {
    fn new(half: Inspection) -> Self {
        Self {
            ac_rms: half.ac_rms,
            correlation: half.slot.correlation,
            lag: half.slot.lag,
            clipped: half.slot.clipped,
            status: classify(half.signal, half.slot.clipped, half.slot.correlation),
        }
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

#[derive(Clone, Copy, Debug)]
pub struct Alignment {
    pub mic: usize,
    pub lag: usize,
}

impl Alignment {
    pub fn offset(self) -> usize {
        (self.lag + PROBE_FRAMES - PRE_ROLL) % PROBE_FRAMES
    }
}

#[derive(Debug)]
pub struct Report {
    pub alignment: Option<Alignment>,
    pub first_half: [MicCheck; 2],
    pub slots: [Slot; 4],
    pub result: Result<([Option<Energy>; 2], Timing), Fault>,
}

fn samples(frame: &[u8]) -> [i16; 4] {
    core::array::from_fn(|i| i16::from_le_bytes([frame[i * 2], frame[i * 2 + 1]]))
}

// One slot's analysis of one half of the capture.
#[derive(Clone, Copy, Debug)]
struct Inspection {
    slot: Slot,
    ac_rms: f32,
    signal: bool,
}

// Process one half at a time so only one folding buffer is live on the audio stack.
#[inline(never)]
fn inspect(data: &[u8], level: u8) -> [Inspection; 4] {
    let mut slots = [Slot::default(); 4];
    let mut folded = [[0.0f32; PROBE_FRAMES]; 4];
    let mut sums = [0i64; 4];
    let mut squared = [0i64; 4];
    for (index, frame) in data.chunks_exact(FRAME_BYTES).enumerate() {
        for (slot, pcm) in samples(frame).into_iter().enumerate() {
            slots[slot].observe(pcm);
            let value = i64::from(pcm);
            folded[slot][index % PROBE_FRAMES] += f32::from(pcm);
            sums[slot] += value;
            squared[slot] += value * value;
        }
    }
    const COUNT: i64 = MEASURE_FRAMES as i64;
    const MIN_AC: i64 = (COUNT * MIN_AC_RMS) * (COUNT * MIN_AC_RMS);
    let mut pattern: [f32; PROBE_FRAMES] = core::array::from_fn(|i| f32::from(probe(i, level)));
    let mean = pattern.iter().sum::<f32>() / PROBE_FRAMES as f32;
    pattern.iter_mut().for_each(|x| *x -= mean);
    let pattern_energy =
        pattern.iter().map(|x| x * x).sum::<f32>() * (MEASURE_FRAMES / PROBE_FRAMES) as f32;
    core::array::from_fn(|i| {
        let ac = squared[i] * COUNT - sums[i] * sums[i];
        correlate(
            &mut slots[i],
            &folded[i],
            &pattern,
            ac as f32 * (pattern_energy / COUNT as f32),
        );
        Inspection {
            slot: slots[i],
            // AC energy is COUNT squared times the variance, and it is never negative.
            // Its integer root divided by COUNT is the RMS, which avoids libm on the host.
            ac_rms: (ac as u64).isqrt() as f32 / COUNT as f32,
            signal: ac >= MIN_AC,
        }
    })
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

// The first eligible microphone with the strongest correlation wins; A wins ties.
fn align(checks: &[MicCheck; 2]) -> Option<Alignment> {
    let mut best = None;
    let mut strongest = 0.0;
    for (mic, check) in checks.iter().enumerate() {
        let score = check.correlation.abs();
        if check.status == Status::Eligible && score > strongest {
            best = Some(Alignment {
                mic,
                lag: check.lag,
            });
            strongest = score;
        }
    }
    best
}

struct Filter {
    history: [f32; 2 * TAPS],
    coefficients: [[f32; TAPS]; 2],
    head: usize,
}

impl Filter {
    fn step(&mut self, input: [i16; 2], reference: i16) -> [f32; 2] {
        self.head = (self.head + TAPS - 1) % TAPS;
        let reference = f32::from(reference) / 32768.0;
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
    level: u8,
    offset: usize,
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
        for (i, frame) in block.chunks_exact(FRAME_BYTES).enumerate() {
            let input = samples(frame);
            let phase = index * BLOCK_FRAMES + i + PROBE_FRAMES - offset;
            let residual = filter.step([input[0], input[1]], probe(phase, level));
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

pub fn analyze(data: &[u8], level: u8, now: impl FnMut() -> u64) -> Result<Report, Fault> {
    if data.len() != CAPTURE_FRAMES * FRAME_BYTES {
        return Err(Fault::Truncated);
    }
    if level == 0 {
        return Err(Fault::SilentReference);
    }
    let (training, measurement) = data.split_at(MEASURE_FRAMES * FRAME_BYTES);
    let first = inspect(training, level);
    let first_half: [MicCheck; 2] = core::array::from_fn(|mic| MicCheck::new(first[mic]));
    let alignment = align(&first_half);
    let second = inspect(measurement, level);
    let mut slots = second.map(|half| half.slot);
    for (slot, earlier) in slots.iter_mut().zip(first) {
        slot.peak = slot.peak.max(earlier.slot.peak);
        slot.clipped += earlier.slot.clipped;
    }
    let mic_ok = core::array::from_fn(|i| second[i].signal && slots[i].clipped == 0);
    let result = alignment
        .ok_or(Fault::WeakReference)
        .map(|a| filter(data, mic_ok, level, a.offset(), now));
    Ok(Report {
        slots,
        alignment,
        first_half,
        result,
    })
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
    fn digital_reference_ignores_slot_three() {
        for third in [0i16, i16::MIN] {
            let mut data = capture(1, 0);
            for (i, f) in data.chunks_exact_mut(8).enumerate() {
                f[..2].copy_from_slice(&probe(i + 3, 1).to_le_bytes());
                f[2..4].copy_from_slice(&(-probe(i + 1, 1)).to_le_bytes());
                f[4..6].copy_from_slice(&third.to_le_bytes());
            }
            let report = analyze(&data, 1, || 0).unwrap();
            assert_eq!(report.alignment.unwrap().lag, 253);
            let (mics, timing) = report.result.expect("slot 3 is diagnostic only");
            assert_eq!(timing.blocks, 64);
            for energy in mics.map(Option::unwrap) {
                assert!(energy.raw > 100.0 * energy.residual);
            }
        }
    }

    #[test]
    fn alignment_does_not_peek_at_measurement_window() {
        let mut data = capture(1, 0);
        let (first, last) = data.split_at_mut(40960);
        for (i, f) in first.chunks_exact_mut(8).enumerate() {
            f[..2].fill(0);
            f[2..4].copy_from_slice(&(-probe(i + 233, 4)).to_le_bytes());
        }
        for (i, f) in last.chunks_exact_mut(8).enumerate() {
            f[2..4].copy_from_slice(&probe(i + 156, 4).to_le_bytes());
        }
        let report = analyze(&data, 4, || 0).unwrap();
        let alignment = report.alignment.unwrap();
        assert_eq!((alignment.mic, alignment.lag), (1, 23));
        assert_eq!(report.slots[1].lag, 100);
        assert_eq!(alignment.offset(), 247);
    }

    #[test]
    fn either_mic_can_lead_by_24_samples_across_the_wrap() {
        for second in [21usize, 229] {
            let mut data = capture(1, 0);
            for (i, f) in data.chunks_exact_mut(8).enumerate() {
                f[..2].copy_from_slice(&probe(i + 3, 4).to_le_bytes());
                let b = probe(i + 256 - second, 4) / 2 + if i % 2 == 0 { 30 } else { -30 };
                f[2..4].copy_from_slice(&b.to_le_bytes());
            }
            let report = analyze(&data, 4, || 0).unwrap();
            assert_eq!(report.alignment.unwrap().mic, 0);
            let b = report.result.unwrap().0[1].unwrap();
            assert!(b.attenuation_ratio().unwrap() > 100.0);
        }
    }

    #[test]
    fn digital_zero_does_not_run_filter() {
        assert_eq!(
            analyze(&capture(1, 0), 0, || panic!()).unwrap_err(),
            Fault::SilentReference
        );
    }

    #[test]
    fn dc_and_quiet_floor_are_not_mic_signals() {
        let mut data = capture(1, 0);
        for (i, f) in data[40960..].chunks_exact_mut(8).enumerate() {
            f[..2].copy_from_slice(&1024i16.to_le_bytes());
            f[2..4].copy_from_slice(&((i % 2) as i16).to_le_bytes());
        }
        let (mics, _) = analyze(&data, 4, || 0).unwrap().result.unwrap();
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
        let report = analyze(&data, 4, || 0).unwrap();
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
        assert_eq!(filter.step([8192, -16384], 16384), [0.25, -0.5]);
        assert!((filter.coefficients[0][0] - 0.25).abs() < 1e-6);
        assert!((filter.coefficients[1][0] + 0.5).abs() < 1e-6);
        filter.coefficients[0][1] = 0.75;
        assert_eq!(filter.step([0, 0], 0), [-0.375, 0.0]);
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
        let report = analyze(&data, 4, || 0).expect("complete take");
        assert!(report.slots[2].correlation < -0.9);
        assert_eq!(report.slots[2].lag, 19);
        let (mics, _) = report.result.as_ref().expect("reference is present");
        for mic in mics {
            let mic = mic.expect("microphone is usable");
            assert!(mic.raw > 100.0 * mic.residual, "{report:?}");
        }
    }

    #[test]
    fn timing_uses_joint_blocks() {
        let data = capture(1, 8);
        let mut next = 0u64;
        let report = analyze(&data, 4, || {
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
        assert_eq!(analyze(&[0u8; 7], 4, || 0).unwrap_err(), Fault::Truncated);
        assert_eq!(analyze(&[0u8; 8], 4, || 0).unwrap_err(), Fault::Truncated);
        let silent = capture(0, 0);
        assert_eq!(
            analyze(&silent, 4, || panic!("no filtering"))
                .unwrap()
                .result
                .unwrap_err(),
            Fault::WeakReference
        );
    }

    #[test]
    fn muted_or_clipped_mic_does_not_report_attenuation() {
        let mut data = capture(1, 8);
        for frame in data.chunks_exact_mut(8) {
            frame[..2].fill(0);
        }
        data[2..4].copy_from_slice(&i16::MAX.to_le_bytes());
        let report = analyze(&data, 4, || panic!()).unwrap();
        assert_eq!(report.result.unwrap_err(), Fault::WeakReference);
    }

    #[test]
    fn uncorrelated_mics_cannot_align_even_with_a_good_third_slot() {
        let mut data = capture(1, 8);
        for frame in 0..CAPTURE_FRAMES {
            let value: i16 = if frame % 2 == 0 { 1000 } else { -1000 };
            data[frame * 8..frame * 8 + 2].copy_from_slice(&value.to_le_bytes());
            data[frame * 8 + 2..frame * 8 + 4].fill(0);
        }
        assert_eq!(
            analyze(&data, 4, || panic!("no filtering"))
                .unwrap()
                .result
                .unwrap_err(),
            Fault::WeakReference
        );
    }

    // Exact population RMS of the mic's AC component over the training half.
    fn first_half_rms(data: &[u8], mic: usize) -> f64 {
        let samples: Vec<f64> = data[..MEASURE_FRAMES * FRAME_BYTES]
            .chunks_exact(FRAME_BYTES)
            .map(|frame| f64::from(i16::from_le_bytes([frame[mic * 2], frame[mic * 2 + 1]])))
            .collect();
        let count = samples.len() as f64;
        let mean = samples.iter().sum::<f64>() / count;
        (samples.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / count).sqrt()
    }

    // Writes `value` to mic A of every `stride`-th training frame, then analyses the take.
    fn analyze_stamped_mic_a(stride: usize, value: i16) -> Report {
        let mut data = capture(1, 8);
        for frame in data[..MEASURE_FRAMES * FRAME_BYTES]
            .chunks_exact_mut(FRAME_BYTES)
            .step_by(stride)
        {
            frame[..2].copy_from_slice(&value.to_le_bytes());
        }
        let report = analyze(&data, 4, || 0).unwrap();
        assert_status_matches_alignment(&report);
        report
    }

    fn assert_status_matches_alignment(report: &Report) {
        let eligible = report
            .first_half
            .iter()
            .any(|check| check.status == Status::Eligible);
        assert_eq!(report.alignment.is_some(), eligible, "{report:?}");
        if let Some(alignment) = report.alignment {
            assert_eq!(report.first_half[alignment.mic].status, Status::Eligible);
        }
    }

    #[test]
    fn eligibility_order_and_threshold() {
        assert_eq!(classify(false, 1, 1.0), Status::BelowFloor);
        assert_eq!(classify(true, 1, 1.0), Status::Clipped);
        assert_eq!(classify(true, 0, 0.3599), Status::WeakCorrelation);
        assert_eq!(classify(true, 0, 0.36), Status::Eligible);
        assert_eq!(classify(true, 0, -0.36), Status::Eligible);
        assert_eq!(classify(true, 0, -0.35), Status::WeakCorrelation);
    }

    #[test]
    fn silent_first_half_reports_below_floor_for_both_mics() {
        let mut data = capture(1, 8);
        for frame in data[..MEASURE_FRAMES * FRAME_BYTES].chunks_exact_mut(FRAME_BYTES) {
            frame[..4].fill(0);
        }
        let report = analyze(&data, 4, || panic!("no filtering")).unwrap();
        assert_eq!(
            report.first_half.map(|check| check.status),
            [Status::BelowFloor; 2]
        );
        assert_eq!(report.first_half.map(|check| check.ac_rms), [0.0; 2]);
        assert!(report.alignment.is_none());
        assert_status_matches_alignment(&report);
        assert_eq!(report.result.unwrap_err(), Fault::WeakReference);
    }

    #[test]
    fn clipped_first_half_mic_reports_clipped_and_is_not_aligned() {
        let report = analyze_stamped_mic_a(100, i16::MAX);
        assert_eq!(report.first_half[0].status, Status::Clipped);
        assert_eq!(report.first_half[0].clipped, 52);
        assert_eq!(report.first_half[1].status, Status::Eligible);
        assert_eq!(report.alignment.map(|a| a.mic), Some(1));
    }

    #[test]
    fn full_scale_dc_is_below_floor_before_it_is_clipped() {
        let report = analyze_stamped_mic_a(1, i16::MAX);
        assert_eq!(report.first_half[0].clipped, MEASURE_FRAMES);
        assert_eq!(report.first_half[0].status, Status::BelowFloor);
        assert_eq!(report.first_half[0].ac_rms, 0.0);
        assert_eq!(report.alignment.map(|a| a.mic), Some(1));
    }

    #[test]
    fn uncorrelated_first_half_reports_weak_correlation_above_the_floor() {
        let mut data = capture(1, 8);
        for (frame, bytes) in data[..MEASURE_FRAMES * FRAME_BYTES]
            .chunks_exact_mut(FRAME_BYTES)
            .enumerate()
        {
            let a: i16 = if frame % 2 == 0 { 1000 } else { -1000 };
            let b: i16 = if frame % 3 == 0 { 500 } else { -500 };
            bytes[..2].copy_from_slice(&a.to_le_bytes());
            bytes[2..4].copy_from_slice(&b.to_le_bytes());
        }
        let report = analyze(&data, 4, || panic!("no filtering")).unwrap();
        for check in report.first_half {
            assert_eq!(check.status, Status::WeakCorrelation, "{check:?}");
            assert!(check.ac_rms > 8.0, "{check:?}");
        }
        assert_eq!(report.first_half[0].ac_rms, 1000.0);
        assert_status_matches_alignment(&report);
        assert_eq!(report.result.unwrap_err(), Fault::WeakReference);
    }

    #[test]
    fn aligned_first_half_is_eligible_with_the_echo_level() {
        let data = capture(1, 8);
        let report = analyze(&data, 4, || 0).unwrap();
        let alignment = report.alignment.expect("echo is aligned");
        assert_eq!(report.first_half[alignment.mic].lag, alignment.lag);
        for mic in 0..2 {
            let check = report.first_half[mic];
            let expected = first_half_rms(&data, mic);
            assert_eq!(check.status, Status::Eligible, "{check:?}");
            assert!(
                (f64::from(check.ac_rms) - expected).abs() < 1e-4 * expected,
                "{check:?} expected {expected}"
            );
        }
        assert_status_matches_alignment(&report);
    }

    #[test]
    fn first_half_floor_is_inclusive_at_eight_pcm_rms() {
        // Alternating +-8 has an AC RMS of exactly 8, and +-7 falls just below the floor.
        for (amplitude, status) in [(8i16, Status::WeakCorrelation), (7, Status::BelowFloor)] {
            let mut data = capture(1, 8);
            for (frame, bytes) in data[..MEASURE_FRAMES * FRAME_BYTES]
                .chunks_exact_mut(FRAME_BYTES)
                .enumerate()
            {
                let a = if frame % 2 == 0 {
                    amplitude
                } else {
                    -amplitude
                };
                bytes[..2].copy_from_slice(&a.to_le_bytes());
            }
            let report = analyze(&data, 4, || 0).unwrap();
            assert_eq!(report.first_half[0].ac_rms, f32::from(amplitude));
            assert_eq!(report.first_half[0].status, status, "amplitude {amplitude}");
        }
    }

    #[test]
    fn display_mode_from_flags_covers_the_four_combinations() {
        assert_eq!(DisplayMode::from_flags(true, true), DisplayMode::Normal);
        assert_eq!(
            DisplayMode::from_flags(true, false),
            DisplayMode::RenderOnly
        );
        assert_eq!(DisplayMode::from_flags(false, false), DisplayMode::Frozen);
        assert_eq!(
            DisplayMode::from_flags(false, true),
            DisplayMode::TransferOnly
        );
    }

    #[test]
    fn display_mode_renders_and_transfers_follow_the_flags() {
        for (render, transfer) in [(true, true), (true, false), (false, false), (false, true)] {
            let mode = DisplayMode::from_flags(render, transfer);
            assert_eq!((mode.renders(), mode.transfers()), (render, transfer));
        }
    }

    #[test]
    fn display_mode_codes_round_trip_and_zero_is_normal() {
        for mode in [
            DisplayMode::Normal,
            DisplayMode::RenderOnly,
            DisplayMode::Frozen,
            DisplayMode::TransferOnly,
        ] {
            assert_eq!(DisplayMode::from_code(mode as u8), mode);
        }
        assert_eq!(DisplayMode::Normal as u8, 0);
        assert_eq!(DisplayMode::from_code(9), DisplayMode::Normal);
    }
}
