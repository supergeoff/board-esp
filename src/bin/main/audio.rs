use alloc::vec::Vec;
use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
};

use board_model::rules::{ToneRefusal, check_tone};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    channel::Channel,
    signal::Signal,
};
#[cfg(not(feature = "nlms"))]
use embassy_time::with_timeout;
use embassy_time::{Duration, Instant, Timer, with_deadline};
use es7210::{CodecConfig, Es7210, I2sBits, I2sFormat, MicBias, MicGain};
use es8311::{ClockConfig, Es8311, Resolution};
use esp_hal::{
    Async, Blocking,
    delay::Delay,
    dma::{DmaLoopBuf, DmaRxStreamBuf, DmaTxBuffer, DmaTxStreamBuf},
    dma_loop_buffer, dma_rx_stream_buffer, dma_tx_stream_buffer,
    gpio::Output,
    i2c::master::I2c,
    i2s::master::{I2s, I2sRx, I2sRxDmaTransfer, I2sTx, I2sTxDmaTransfer},
    system::Cpu,
};
use esp_rtos::{
    embassy::Executor,
    thread::{Stack, ThreadSpawner},
};
use log::{error, info};
use static_cell::{ConstStaticCell, StaticCell};

use crate::{
    axp2101,
    mic::{self, Event, State},
    persist, soak, tone,
};

#[cfg(feature = "nlms")]
#[path = "audio/experiment.rs"]
mod experiment;

pub use tone::SAMPLE_RATE;
#[cfg(not(feature = "nlms"))]
const TONE_BYTES: usize = tone::FRAMES * mic::FRAME_BYTES;
#[cfg(not(feature = "nlms"))]
use esp_hal::{dma::DmaTxBuf, dma_tx_buffer};
#[cfg(not(feature = "nlms"))]
type ToneBuffer = DmaTxBuf;
#[cfg(feature = "nlms")]
type ToneBuffer = ();
const MCLK_RATIO: u32 = 256;
const DMA_CHUNK: usize = 1024;
// At 16 kHz this covers 256 ms in stereo or 128 ms in the four-slot experiment.
const STREAM_BYTES: usize = DMA_CHUNK * 16;
#[cfg(not(feature = "nlms"))]
const MAX_CAPTURE: usize = mic::max_bytes(SAMPLE_RATE);
#[cfg(feature = "nlms")]
const MAX_CAPTURE: usize = experiment::CAPTURE_BYTES;
const STALL: Duration = Duration::from_millis(150);
type Tx = I2sTx<'static, Async>;
type Rx = I2sRx<'static, Async>;
// The experiment inspects four folded waveforms before it runs the filter.
// The replay path adds poll depth to the ordinary build, so it gets 8 KiB there.
const AUDIO_STACK_BYTES: usize = if cfg!(feature = "nlms") {
    16 * 1024
} else {
    8 * 1024
};
static AUDIO_STACK: ConstStaticCell<Stack<AUDIO_STACK_BYTES>> = ConstStaticCell::new(Stack::new());
static AUDIO_EXECUTOR: StaticCell<Executor> = StaticCell::new();
const AUDIO_PRIORITY: usize = 1;
#[cfg(not(feature = "nlms"))]
type QueuedPlayback = tone::PlaybackRequest;
#[cfg(feature = "nlms")]
type QueuedPlayback = (tone::PlaybackRequest, u32);
/// Tones queued or playing: one may play while another waits. Counted from the moment a tone is
/// queued until `playback` has dealt with it, refusal included.
static TONES: AtomicU8 = AtomicU8::new(0);
static PLAY: Channel<CriticalSectionRawMutex, QueuedPlayback, 1> = Channel::new();
static DMA_START: Signal<CriticalSectionRawMutex, Option<Instant>> = Signal::new();
static VOLUME: AtomicU8 = AtomicU8::new(tone::INITIAL);

// A brief mute cancels the entire current playback, even between two audio polls.
static MUTED: AtomicBool = AtomicBool::new(false);

#[cfg(not(feature = "nlms"))]
pub fn set_volume(level: u8) {
    if level == 0 {
        MUTED.store(true, Ordering::Relaxed);
    }
    VOLUME.store(level, Ordering::Relaxed);
}

fn volume() -> u8 {
    if MUTED.load(Ordering::Relaxed) {
        return 0;
    }
    VOLUME.load(Ordering::Relaxed)
}

// The optional mode serializes volume changes with amplifier activation.
#[cfg(feature = "nlms")]
static MUTE_EPOCH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[cfg(feature = "nlms")]
pub fn set_volume(level: u8) {
    MIC_STATE.lock(|_| {
        if level == 0 {
            MUTE_EPOCH.fetch_add(1, Ordering::Relaxed);
        }
        VOLUME.store(level, Ordering::Relaxed);
    });
}

#[cfg(feature = "nlms")]
fn measurement_request(request: tone::PlaybackRequest) -> Option<QueuedPlayback> {
    MIC_STATE.lock(|_| {
        (VOLUME.load(Ordering::Relaxed) != 0).then(|| (request, MUTE_EPOCH.load(Ordering::Relaxed)))
    })
}

#[cfg(feature = "nlms")]
fn with_unmuted<T>(epoch: u32, action: impl FnOnce() -> T) -> Option<T> {
    MIC_STATE.lock(|_| {
        (VOLUME.load(Ordering::Relaxed) != 0 && MUTE_EPOCH.load(Ordering::Relaxed) == epoch)
            .then(action)
    })
}

// I2S0 uses DMA_CH1. HAL wait_for_available_async reports even a normal TotalEof as an error.
fn tx_failed() -> bool {
    esp_hal::peripherals::DMA::regs()
        .ch(1)
        .out_int()
        .raw()
        .read()
        .out_dscr_err()
        .bit_is_set()
}

fn rx_failed() -> bool {
    rx_faults().contains(&true)
}

fn rx_faults() -> [bool; 3] {
    let flags = esp_hal::peripherals::DMA::regs()
        .ch(1)
        .in_int()
        .raw()
        .read();
    [
        flags.in_err_eof().bit_is_set(),
        flags.in_dscr_err().bit_is_set(),
        flags.in_dscr_empty().bit_is_set(),
    ]
}

static READY: AtomicBool = AtomicBool::new(false);

// Counts audio cycles that failed or were cut short. The coexistence soak test reads it.
static INCIDENTS: AtomicU32 = AtomicU32::new(0);

fn incident() {
    INCIDENTS.fetch_add(1, Ordering::Relaxed);
}

pub fn incidents() -> u32 {
    INCIDENTS.load(Ordering::Relaxed)
}

/// Whether a tone is queued or playing.
pub fn tone_active() -> bool {
    TONES.load(Ordering::Relaxed) != 0
}

pub fn request(level: u8) {
    #[cfg(feature = "nlms")]
    if crate::nlms::CAMPAIGN_RUNNING.load(Ordering::Relaxed) {
        info!("NLMS: request ignored: diagnostic campaign running");
        return;
    }
    let checked = check_tone(level, READY.load(Ordering::Relaxed), mic_state());
    if let Err(refusal) = checked {
        match refusal {
            ToneRefusal::Muted => info!("Audio: tone rejected: muted"),
            ToneRefusal::NotReady => {
                incident();
                info!("Audio: tone rejected: not ready");
            }
            ToneRefusal::MicBusy => {
                incident();
                info!("Audio: tone rejected: mic busy");
            }
        }
    } else {
        let request = tone::PlaybackRequest::new(level, Instant::now().as_micros());
        #[cfg(feature = "nlms")]
        let Some(request) = measurement_request(request) else {
            info!("NLMS: request rejected: muted");
            return;
        };
        TONES.fetch_add(1, Ordering::Relaxed);
        match PLAY.try_send(request) {
            Ok(()) => info!("Audio: tone queued level={level}/4"),
            Err(_) => {
                TONES.fetch_sub(1, Ordering::Relaxed);
                incident();
                error!("Audio: tone rejected: queue full");
            }
        }
    }
}

pub async fn init_codec(i2c: &mut I2c<'static, Blocking>) -> bool {
    // An empty read buffer is a plain write, which `set_aldo1` uses.
    let mut read = async |addr, write: &[u8], data: &mut [u8]| {
        if data.is_empty() {
            i2c.write(addr, write)
        } else {
            i2c.write_read(addr, write, data)
        }
    };
    let power = async {
        // ALDO1 is off after a deep sleep: switch it on before the check below. A failure is
        // logged, and `tone::powered` then keeps the audio off.
        match axp2101::set_aldo1(&mut read, true).await {
            Ok(true) => {
                info!("Audio: ALDO1 switched back on");
                Timer::after_millis(10).await;
            }
            Ok(false) => {}
            Err(err) => error!("Audio: could not switch ALDO1 on: {err:?}"),
        }
        axp2101::probe(&mut read).await?;
        axp2101::sample(&mut read).await
    }
    .await;
    match power {
        Ok(sample) if tone::powered(sample.aldo1_enabled, sample.aldo1_setpoint_mv) => {}
        Ok(sample) => {
            error!("Audio: unexpected ALDO1 configuration: {sample}");
            return false;
        }
        Err(err) => {
            error!("Audio: could not read ALDO1 configuration: {err:?}");
            return false;
        }
    }

    let codec = Es8311::new(0x18);
    let clocks = ClockConfig {
        mclk_inverted: false,
        sclk_inverted: false,
        mclk_from_mclk_pin: true,
        mclk_frequency: SAMPLE_RATE * MCLK_RATIO,
        sample_frequency: SAMPLE_RATE,
    };
    let result = codec
        .init(
            i2c,
            &clocks,
            Resolution::Bits16,
            Resolution::Bits16,
            &mut Delay::new(),
        )
        // The driver maps 80% to DAC register 0xCB (+6 dB).
        .and_then(|()| codec.volume_set(i2c, 80, None));
    if let Err(err) = &result {
        error!("ES8311: initialization failed: {err:?}");
    }
    result.is_ok()
}

pub fn start(spawner: Spawner, i2s: I2s<'static, Blocking>, mics: bool, amp: Output<'static>) {
    #[cfg(not(feature = "nlms"))]
    let buffer = match dma_tx_buffer!(TONE_BYTES) {
        Ok(buffer) => buffer,
        Err(err) => {
            error!("Audio: DMA buffer unavailable: {err:?}");
            return;
        }
    };
    #[cfg(feature = "nlms")]
    let buffer = ();
    match watch_dma_start() {
        Ok(task) => spawner.spawn(task),
        Err(err) => {
            error!("Audio: DMA start monitor allocation failed: {err}");
            return;
        }
    }
    // The audio thread runs above Slint (priority 0), so its DMA rings are serviced while Slint
    // renders or transfers a frame. It yields at every timer and DMA await. Trade-off: a HAL
    // busy-wait that never ends would now freeze the screen.
    drop(
        ThreadSpawner::from_static(AUDIO_STACK.take())
            .with_pinned_to(Cpu::current())
            .with_priority(AUDIO_PRIORITY)
            .spawn(move || {
                let i2s = i2s.into_async();
                let tx = i2s.i2s_tx.build();
                let input = mics.then(|| MicInput::new(i2s.i2s_rx.build())).flatten();
                let ready = !cfg!(feature = "nlms") || input.is_some();
                AUDIO_EXECUTOR.init_with(Executor::new).run(|spawner| {
                    match playback(tx, buffer, amp, input) {
                        Ok(task) => {
                            spawner.spawn(task);
                            READY.store(ready, Ordering::Relaxed);
                        }
                        Err(err) => error!("Audio: task allocation failed: {err}"),
                    }
                });
            }),
    );
}

#[embassy_executor::task]
async fn watch_dma_start() {
    let mut deadline = None;
    loop {
        deadline = match deadline {
            Some(until) => match with_deadline(until, DMA_START.wait()).await {
                Ok(next) => next,
                Err(_) => {
                    error!("Audio: DMA start timed out; amplifier remains off");
                    None
                }
            },
            None => DMA_START.wait().await,
        };
    }
}

static MIC_STATE: Mutex<CriticalSectionRawMutex, Cell<(Option<State>, bool)>> =
    Mutex::new(Cell::new((None, false)));
static MIC_START: Signal<CriticalSectionRawMutex, Instant> = Signal::new();
static MIC_END: Signal<CriticalSectionRawMutex, bool> = Signal::new();

fn publish(state: State) {
    MIC_STATE.lock(|cell| cell.set((Some(state), false)));
}

pub fn mic_status() -> i32 {
    MIC_STATE.lock(|cell| cell.get().0.map_or(0, |state| state as i32 + 1))
}

pub fn mic_state() -> Option<State> {
    MIC_STATE.lock(|cell| cell.get().0)
}

pub fn press() -> bool {
    if cfg!(feature = "nlms") {
        return false;
    }
    let start = MIC_STATE.lock(|cell| {
        if cell.get() != (Some(State::Idle), false) {
            return false;
        }
        cell.set((Some(State::Idle.next(Event::Press)), false));
        true
    });
    if start {
        MIC_END.reset();
        // A new take drops a replay that was requested but not played yet.
        persist::cancel_replay();
        MIC_START.signal(Instant::now());
    }
    start
}

/// Moves an idle microphone to the playback of a replay, as `press` does for a take. Gives `false`
/// when the microphone is busy. An accepted replay lifts the mute that a volume of 0 left, as the
/// tone and the release do.
#[cfg(not(feature = "nlms"))]
fn begin_replay() -> bool {
    MIC_STATE.lock(|cell| {
        if cell.get() != (Some(State::Idle), false) {
            return false;
        }
        cell.set((Some(State::Idle.next(Event::Replay)), false));
        MUTED.store(false, Ordering::Relaxed);
        true
    })
}

pub fn release() {
    MUTED.store(false, Ordering::Relaxed);
    MIC_END.signal(volume() != 0);
}

pub fn cancel() {
    MIC_END.signal(false);
}

pub fn init_mics(bus: &mut I2c<'static, Blocking>) -> bool {
    let codec = Es7210::new(0x40);
    let config = CodecConfig {
        sample_rate_hz: SAMPLE_RATE,
        mclk_ratio: MCLK_RATIO,
        i2s_format: I2sFormat::I2S,
        bit_width: I2sBits::Bits16,
        mic_bias: MicBias::V2_55,
        mic_gain: MicGain::Gain18dB,
        tdm_enable: cfg!(feature = "nlms"),
    };
    // The generic driver powers all four PGAs. Apply the BSP stereo selection before restart.
    let gain = config.mic_gain as u8;
    let result = codec.config_codec(bus, &config).and_then(|()| {
        mic::activate_pair(gain, |pair| bus.write(0x40u8, &pair)).map_err(es7210::Error::I2c)?;
        #[cfg(feature = "nlms")]
        experiment::enable_reference(bus).map_err(es7210::Error::I2c)?;
        codec.enable(bus)
    });
    match result {
        Ok(()) => true,
        Err(err) => {
            error!("ES7210: initialization failed: {err:?}");
            false
        }
    }
}

struct MicInput {
    rx: Option<(Rx, DmaRxStreamBuf)>,
    silence: Option<DmaLoopBuf>,
    clip: Option<DmaTxStreamBuf>,
    samples: Vec<u8>,
}

impl MicInput {
    fn new(rx: Rx) -> Option<Self> {
        // The global heap on this board is backed by PSRAM; DMA uses internal buffers.
        let mut samples = Vec::new();
        if samples.try_reserve_exact(MAX_CAPTURE).is_err() {
            error!("ES7210: insufficient PSRAM for recording");
            return None;
        }
        samples.resize(MAX_CAPTURE, 0);
        Some(Self {
            rx: Some((rx, dma_rx_stream_buffer!(STREAM_BYTES, DMA_CHUNK))),
            #[cfg(not(feature = "nlms"))]
            silence: Some(dma_loop_buffer!(DMA_CHUNK)),
            #[cfg(feature = "nlms")]
            silence: Some(dma_loop_buffer!(experiment::PROBE_BYTES)),
            clip: Some(dma_tx_stream_buffer!(STREAM_BYTES, DMA_CHUNK)),
            samples,
        })
    }

    async fn capture(
        &mut self,
        tx: Tx,
        deadline: Instant,
    ) -> (Tx, Result<(usize, Option<bool>), ()>) {
        if let Some(released) = MIC_END.try_take() {
            return (tx, Ok((0, Some(released))));
        }
        if Instant::now() >= deadline {
            return (tx, Ok((0, None)));
        }
        // Provide BCLK and LRCK before the HAL synchronously updates RX.
        let silence = self
            .silence
            .take()
            .expect("audio task owns silent TX buffer");
        DMA_START.signal(Some(Instant::now() + STALL));
        let clocks = match tx.write(silence) {
            Ok(transfer) => transfer,
            Err((err, tx, silence)) => {
                DMA_START.signal(None);
                self.silence = Some(silence);
                incident();
                error!("ES7210: clock start failed: {err:?}");
                return (tx, Err(()));
            }
        };
        let (rx, data) = self.rx.take().expect("audio task owns RX");
        let started = rx.read(data);
        DMA_START.signal(None);
        let result = match started {
            Ok(mut input) => {
                let result = Self::record(&mut input, &clocks, &mut self.samples, deadline).await;
                self.rx = Some(input.stop());
                result
            }
            Err((err, rx, data)) => {
                self.rx = Some((rx, data));
                incident();
                error!("ES7210: RX start failed: {err:?}");
                Err(())
            }
        };
        let (tx, silence) = clocks.stop();
        self.silence = Some(silence);
        // A release can win select() while a DMA fault is still pending.
        if rx_failed() || tx_failed() {
            incident();
            error!("ES7210: discarded capture after DMA fault");
            return (tx, Err(()));
        }
        (tx, result)
    }

    async fn record(
        input: &mut I2sRxDmaTransfer<'static, Async, DmaRxStreamBuf>,
        clocks: &I2sTxDmaTransfer<'static, Async, DmaLoopBuf>,
        samples: &mut [u8],
        deadline: Instant,
    ) -> Result<(usize, Option<bool>), ()> {
        let mut count = 0;
        let mut progress = Instant::now();
        loop {
            if let Some(released) = MIC_END.try_take() {
                break Ok((count, Some(released)));
            }
            let now = Instant::now();
            if now >= deadline || count == samples.len() {
                break Ok((count, None));
            }
            if now >= progress + STALL || tx_failed() || (count != 0 && clocks.is_done()) {
                incident();
                error!("ES7210: capture stalled");
                break Err(());
            }
            let available = input.available_bytes().min(samples.len() - count);
            let aligned = available - available % mic::FRAME_BYTES;
            if aligned != 0 {
                count += input.pop(&mut samples[count..count + aligned]);
                progress = now;
                continue;
            }
            let until = deadline.min(progress + STALL);
            if let Some(released) = Self::wait_for_input(input, until).await? {
                break Ok((count, Some(released)));
            }
        }
    }

    async fn wait_for_input(
        input: &mut I2sRxDmaTransfer<'static, Async, DmaRxStreamBuf>,
        until: Instant,
    ) -> Result<Option<bool>, ()> {
        match select(
            MIC_END.wait(),
            with_deadline(until, input.wait_for_available_async()),
        )
        .await
        {
            Either::First(released) => return Ok(Some(released)),
            Either::Second(Ok(Err(err))) => {
                incident();
                error!("ES7210: RX DMA failed: {err:?}");
                return Err(());
            }
            Either::Second(Ok(Ok(()))) => Timer::after_millis(1).await,
            Either::Second(Err(_)) => {}
        }
        Ok(None)
    }

    async fn run(&mut self, tx: Tx, amp: &mut Output<'static>, pressed: Instant) -> Tx {
        amp.set_low();
        // Decided when the take begins: a soak test may end before the take does.
        let from_test = soak::active();
        let deadline = pressed + Duration::from_secs(u64::from(mic::MAX_SECONDS));
        let (tx, result) = self.capture(tx, deadline).await;
        let Ok((len, end)) = result else {
            publish(State::Recording.next(Event::Fault));
            return tx;
        };
        let mut state = State::Recording;
        let released = match end {
            Some(released) => released,
            None => {
                state = state.next(Event::Limit);
                publish(state);
                MIC_END.wait().await
            }
        };
        state = state.end(released, len, volume());
        if state == State::PlayingA {
            let [a, b] = mic::peaks(&self.samples[..len]);
            info!("ES7210: PCM peaks before playback: A={a}/32768 B={b}/32768");
            info!(
                "ES7210: {} stereo frames, replaying A then B",
                len / mic::FRAME_BYTES
            );
        }
        let (tx, played_to_end) =
            play_both(tx, &mut self.clip, amp, &self.samples[..len], state).await;
        keep_fresh_capture(played_to_end, from_test, &self.samples[..len]);
        tx
    }

    /// Plays a clip that the control task loaded for "Relire", as A then B. The clip is already in
    /// flash, so it is not kept again.
    #[cfg(not(feature = "nlms"))]
    async fn replay(&mut self, tx: Tx, amp: &mut Output<'static>, clip: Vec<u8>) -> Tx {
        if clip.len() > self.samples.len() {
            error!("Audio: replayed clip does not fit the recording buffer");
            return tx;
        }
        // The real level, not `volume()`: a mute left by a volume of 0 does not count here.
        if VOLUME.load(Ordering::Relaxed) == 0 {
            info!("Audio: replay refused: volume is 0");
            return tx;
        }
        if !begin_replay() {
            info!("Audio: replay refused: mic busy");
            return tx;
        }
        let len = clip.len();
        self.samples[..len].copy_from_slice(&clip);
        drop(clip);
        let (tx, _) = play_both(
            tx,
            &mut self.clip,
            amp,
            &self.samples[..len],
            State::PlayingA,
        )
        .await;
        tx
    }
}

/// Plays `input` on channel A, then on channel B, as `state` asks. Gives the transmitter back, and
/// whether channel B played to its end.
async fn play_both(
    mut tx: Tx,
    clip: &mut Option<DmaTxStreamBuf>,
    amp: &mut Output<'static>,
    input: &[u8],
    mut state: State,
) -> (Tx, bool) {
    let mut b_finished = false;
    while matches!(state, State::PlayingA | State::PlayingB) {
        publish(state);
        let channel = if state == State::PlayingA {
            mic::Channel::A
        } else {
            mic::Channel::B
        };
        let buffer = clip.take().expect("audio task owns clip TX buffer");
        let (output, data, finished) = play_clip(tx, buffer, amp, input, channel, volume()).await;
        tx = output;
        *clip = Some(data);
        b_finished = state == State::PlayingB && finished;
        state = state.next(if finished {
            Event::Finished
        } else {
            Event::Fault
        });
    }
    publish(state);
    (tx, b_finished)
}

/// Gives a copy of a fresh take to the control task, which saves it, when the decision of
/// `persist_logic::keeps_take` says so. The copy is made here, while the take is still in
/// `samples`, and nothing is copied when the take is not kept.
#[cfg(not(feature = "nlms"))]
fn keep_fresh_capture(played_to_end: bool, from_test: bool, clip: &[u8]) {
    let storage_available = persist::state() != persist::StorageState::Unavailable;
    if !crate::persist_logic::keeps_take(played_to_end, from_test, storage_available) {
        return;
    }
    let mut copy = Vec::new();
    if copy.try_reserve_exact(clip.len()).is_err() {
        error!("Audio: PSRAM too short to keep the recording, it is not saved");
        return;
    }
    copy.extend_from_slice(clip);
    persist::offer_clip(copy);
}

/// The nlms experiment keeps no ordinary take.
#[cfg(feature = "nlms")]
fn keep_fresh_capture(_played_to_end: bool, _from_test: bool, _clip: &[u8]) {}

/// Plays the clip that the control task loaded for "Relire", when there is a microphone to play it.
#[cfg(not(feature = "nlms"))]
async fn replay_loaded(input: Option<&mut MicInput>, tx: Tx, amp: &mut Output<'static>) -> Tx {
    match (input, persist::take_replay_clip()) {
        (Some(mic), Some(clip)) => mic.replay(tx, amp, clip).await,
        _ => tx,
    }
}

/// The nlms build loads no clip, so there is nothing to play.
#[cfg(feature = "nlms")]
async fn replay_loaded(_input: Option<&mut MicInput>, tx: Tx, _amp: &mut Output<'static>) -> Tx {
    tx
}

async fn play_clip(
    tx: Tx,
    mut buffer: DmaTxStreamBuf,
    amp: &mut Output<'static>,
    input: &[u8],
    channel: mic::Channel,
    level: u8,
) -> (Tx, DmaTxStreamBuf, bool) {
    let padded_len = input.len().next_multiple_of(DMA_CHUNK).max(2 * DMA_CHUNK);
    let pos = buffer.push_with(|out| mic::fill_clip(input, out, 0, padded_len, channel, level));
    let started = Instant::now();
    let mut transfer = match tx.write(buffer) {
        Ok(transfer) => transfer,
        Err((err, tx, buffer)) => {
            incident();
            error!("Audio: clip DMA failed to start: {err:?}");
            // Failed starts bypass HAL stop(), so explicitly clear the prefill cursor.
            return (tx, DmaTxStreamBuf::from_view(buffer.into_view()), false);
        }
    };
    if Instant::now() >= started + STALL || volume() == 0 || tx_failed() {
        incident();
        if volume() != 0 {
            error!("Audio: clip DMA late or failed before playback");
        }
        let (tx, buffer) = transfer.stop();
        return (tx, buffer, false);
    }
    amp.set_high();
    let result = stream_clip(&mut transfer, input, channel, level, pos, padded_len).await;
    amp.set_low();
    let elapsed = (Instant::now() - started).as_millis();
    let (max_poll, max_refill) = match result {
        Ok(gaps) => gaps,
        Err((reason, queued)) => {
            let (tx, buffer) = transfer.stop();
            incident();
            if volume() != 0 {
                error!(
                    "Audio: clip {channel:?} stopped: {reason}; queued={queued}/{padded_len} bytes, elapsed={elapsed} ms"
                );
            }
            return (tx, buffer, false);
        }
    };
    let (result, tx, buffer) = transfer.wait();
    match result {
        Ok(()) => info!(
            "Audio: clip {channel:?} complete; elapsed={elapsed} ms, max_poll={} ms, max_refill={} ms",
            max_poll.as_millis(),
            max_refill.as_millis()
        ),
        Err(err) => {
            incident();
            error!("Audio: clip {channel:?} DMA failed: {err:?}");
        }
    }
    (tx, buffer, result.is_ok())
}

async fn stream_clip(
    transfer: &mut I2sTxDmaTransfer<'static, Async, DmaTxStreamBuf>,
    input: &[u8],
    channel: mic::Channel,
    level: u8,
    mut pos: usize,
    padded_len: usize,
) -> Result<(Duration, Duration), (&'static str, usize)> {
    let mut progress = Instant::now();
    let mut previous_poll = progress;
    let mut max_poll = Duration::default();
    let mut max_refill = Duration::default();
    // After the last refill, allow the queued audio to drain within the clip deadline.
    let deadline = progress
        + Duration::from_micros(
            padded_len as u64 * 1_000_000 / u64::from(SAMPLE_RATE) / mic::FRAME_BYTES as u64,
        )
        + STALL;
    loop {
        Timer::after_millis(1).await;
        if volume() == 0 {
            return Err(("muted", pos));
        }
        if tx_failed() {
            return Err(("descriptor error", pos));
        }
        if transfer.is_done() {
            return if pos == padded_len {
                Ok((max_poll, max_refill))
            } else {
                Err(("early completion", pos))
            };
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(("clip deadline", pos));
        }
        if pos == padded_len {
            continue;
        }
        max_poll = max_poll.max(now - previous_poll);
        previous_poll = now;
        // If DMA returned every descriptor, appending cannot restart the stopped chain.
        if transfer.available_bytes() == STREAM_BYTES {
            return Err(("DMA drained", pos));
        }
        // A late wakeup can still refill a live chain. Only time out on no progress.
        let written =
            transfer.push_with(|out| mic::fill_clip(input, out, pos, padded_len, channel, level));
        if written != 0 {
            max_refill = max_refill.max(now - progress);
            pos += written;
            progress = now;
        } else if now >= progress + STALL {
            return Err(("refill timeout", pos));
        }
    }
}

#[embassy_executor::task]
async fn playback(
    mut tx: Tx,
    buffer: ToneBuffer,
    mut amp: Output<'static>,
    mut input: Option<MicInput>,
) {
    #[cfg(not(feature = "nlms"))]
    let mut tone_buffer = buffer;
    #[cfg(feature = "nlms")]
    let () = buffer;
    if input.is_some() {
        publish(State::Idle);
    }
    loop {
        match select3(MIC_START.wait(), PLAY.receive(), persist::replay_ready()).await {
            Either3::First(pressed) => {
                if let Some(mic) = input.as_mut() {
                    tx = mic.run(tx, &mut amp, pressed).await;
                }
            }
            Either3::Third(()) => {
                tx = replay_loaded(input.as_mut(), tx, &mut amp).await;
            }
            Either3::Second(request) => {
                let can_play = MIC_STATE.lock(|cell| {
                    let (state, _) = cell.get();
                    if !matches!(state, None | Some(State::Idle)) {
                        return false;
                    }
                    cell.set((state, true));
                    true
                });
                if can_play {
                    #[cfg(not(feature = "nlms"))]
                    {
                        (tx, tone_buffer) = play_tone(tx, tone_buffer, &mut amp, request).await;
                    }
                    #[cfg(feature = "nlms")]
                    if let Some(mic) = input.as_mut() {
                        tx = experiment::run(mic, tx, &mut amp, request).await;
                    }
                    MIC_STATE.lock(|cell| cell.set((cell.get().0, false)));
                } else {
                    incident();
                    info!("Audio: tone rejected: mic busy at dequeue");
                }
                TONES.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(not(feature = "nlms"))]
async fn play_tone(
    tx: Tx,
    mut buffer: DmaTxBuf,
    amp: &mut Output<'static>,
    request: tone::PlaybackRequest,
) -> (Tx, DmaTxBuf) {
    MUTED.store(false, Ordering::Relaxed);
    if !request.is_fresh(Instant::now().as_micros()) {
        incident();
        info!("Audio: tone expired before fill");
        return (tx, buffer);
    }
    for (frame, slots) in buffer.as_mut_slice().chunks_exact_mut(4).enumerate() {
        let [low, high] = tone::sample(frame, request.level).to_le_bytes();
        slots.copy_from_slice(&[low, high, low, high]);
    }
    if !request.is_fresh(Instant::now().as_micros()) {
        incident();
        info!("Audio: tone expired before TX");
        return (tx, buffer);
    }
    DMA_START.signal(Some(Instant::from_micros(request.deadline_micros())));
    let started = tx.write(buffer);
    DMA_START.signal(None);
    let enable_amp = request.allows_amp(Instant::now().as_micros(), started.is_ok());
    let transfer = match started {
        Ok(transfer) => transfer,
        Err((err, output, data)) => {
            amp.set_low();
            incident();
            error!("Audio: tone TX start failed: {err:?}");
            return (output, data);
        }
    };
    let reason = if !enable_amp {
        "late start"
    } else if volume() == 0 {
        "muted"
    } else if tx_failed() {
        "descriptor error"
    } else {
        return drain_tone(transfer, amp).await;
    };
    let stopped = transfer.stop();
    incident();
    error!(
        "Audio: tone TX rejected: {reason}; GPIO46 latch={}",
        amp.is_set_high()
    );
    stopped
}

#[cfg(not(feature = "nlms"))]
async fn drain_tone(
    transfer: I2sTxDmaTransfer<'static, Async, DmaTxBuf>,
    amp: &mut Output<'static>,
) -> (Tx, DmaTxBuf) {
    let started = Instant::now();
    amp.set_high();
    // Read the output latch, not the pin voltage. Defer serial output until the amp is off.
    let during = amp.is_set_high();
    // HAL wait_async spins for I2S idle after DMA EOF, so poll idle with a timer instead.
    let drained = with_timeout(Duration::from_millis(250), async {
        loop {
            Timer::after_millis(1).await;
            if volume() == 0 {
                break Err("muted");
            }
            if tx_failed() {
                break Err("descriptor error");
            }
            if transfer.is_done() {
                break Ok(());
            }
        }
    })
    .await;
    amp.set_low();
    let after = amp.is_set_high();
    let elapsed = (Instant::now() - started).as_millis();
    let trace = || {
        info!(
            "Audio: tone TX started; GPIO46 latch during={during} after={after}; elapsed={elapsed} ms"
        );
    };
    if let Err(reason) = drained.unwrap_or(Err("timeout")) {
        let stopped = transfer.stop();
        trace();
        incident();
        error!("Audio: tone TX stopped: {reason}");
        return stopped;
    }
    // is_done guarantees that wait does not block; it still reports descriptor errors.
    let (result, tx, buffer) = transfer.wait();
    trace();
    match result {
        Ok(()) => info!("Audio: tone TX complete"),
        Err(err) => {
            incident();
            error!("Audio: tone TX wait failed: {err:?}");
        }
    }
    (tx, buffer)
}
