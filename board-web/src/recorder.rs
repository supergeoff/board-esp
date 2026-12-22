//! The microphone and the speaker of the simulated board: the state of a take, the capture that
//! the page feeds, the playback that it must make, and the clip that the board keeps.
//!
//! Like the rest of the simulation, it moves only by calls and by `advance`. A playback ends when
//! its duration has passed on that clock. The page plays what `take_sound` gives, and decides
//! nothing.

use std::collections::VecDeque;

use board_model::{
    board::{ReplayNotice, StorageState},
    mic::{self, Channel, Event, State},
    persist_logic::{self, ClipCheck},
    tone,
};

use crate::{
    sound::{self, Resampler},
    store,
};

/// The filesystem of the board, in KiB, and what is in use without a clip.
const TOTAL_KIB: u32 = 4_096;
const BASE_KIB: u32 = 16;
/// The filesystem allocates by blocks of 4 KiB.
const BLOCK: usize = 4_096;

/// What the page must do with the speaker.
#[derive(Clone, Debug, PartialEq)]
pub enum Sound {
    /// Play these mono samples at 16 kHz, after what is already playing.
    Play(Vec<f32>),
    /// Cut everything that plays or waits.
    Stop,
}

/// The stage of a take that is playing, and when it ends.
struct Playing {
    end_ms: u64,
    /// A replay of the saved clip, which is not kept again.
    replay: bool,
}

pub struct Recorder {
    enabled: bool,
    state: State,
    /// The take: 16-bit PCM, two channels, 16 kHz. During a replay, the clip.
    take: Vec<u8>,
    started_ms: u64,
    /// The take comes from the coexistence test, which never replaces the saved take.
    from_test: bool,
    resampler: Option<Resampler>,
    playing: Option<Playing>,
    tone_until_ms: u64,
    /// The saved clip, as the board writes it.
    clip: Option<Vec<u8>>,
    clip_changed: bool,
    notice: ReplayNotice,
    outbox: VecDeque<Sound>,
}

impl Recorder {
    pub fn new(clip: Option<Vec<u8>>) -> Recorder {
        Recorder {
            enabled: false,
            state: State::Idle,
            take: Vec::new(),
            started_ms: 0,
            from_test: false,
            resampler: None,
            playing: None,
            tone_until_ms: 0,
            clip,
            clip_changed: false,
            notice: ReplayNotice::None,
            outbox: VecDeque::new(),
        }
    }

    /// `None` while the page has no microphone.
    pub fn state(&self) -> Option<State> {
        self.enabled.then_some(self.state)
    }

    pub fn enable(&mut self) {
        self.enabled = true;
    }

    /// The microphone is gone, or the user cut it: a take or a playback in progress stops.
    pub fn disable(&mut self) {
        self.enabled = false;
        self.stop_take();
    }

    fn stop_take(&mut self) {
        let playing = self.playing.take().is_some();
        self.state = self.state.next(Event::Fault);
        self.take.clear();
        self.resampler = None;
        if playing {
            self.cut();
        }
    }

    /// Cuts the sound, including what the page has not taken yet.
    fn cut(&mut self) {
        self.outbox.clear();
        self.outbox.push_back(Sound::Stop);
    }

    pub fn press(&mut self, now_ms: u64, from_test: bool) -> bool {
        // As the board, a take does not start over a tone.
        if !self.enabled || self.state != State::Idle || self.tone_active(now_ms) {
            return false;
        }
        self.state = self.state.next(Event::Press);
        self.take.clear();
        self.started_ms = now_ms;
        self.from_test = from_test;
        self.resampler = None;
        true
    }

    /// A block of the browser's capture, mono, at `rate`. It counts only during a take.
    pub fn push(&mut self, block: &[f32], rate: u32) {
        if self.state != State::Recording {
            return;
        }
        let resampler = match self.resampler.take() {
            Some(known) if known.rate() == f64::from(rate) => known,
            _ => Resampler::new(rate),
        };
        let resampler = self.resampler.insert(resampler);
        resampler.push(block, &mut self.take);
        let cap = mic::max_bytes(tone::SAMPLE_RATE);
        if self.take.len() >= cap {
            self.take.truncate(cap);
            self.state = self.state.next(Event::Limit);
        }
    }

    /// The end of a take: the finger lifted on the button (`released`), or left it.
    pub fn end(&mut self, released: bool, now_ms: u64, level: u8) {
        if !matches!(self.state, State::Recording | State::Waiting) {
            return;
        }
        self.resampler = None;
        self.state = self.state.end(released, self.take.len(), level);
        if self.state == State::PlayingA {
            self.start_stage(now_ms, now_ms, Channel::A, level, false);
        } else {
            self.take.clear();
        }
    }

    /// Plays the saved clip, after the tones that are queued. The caller has checked that a
    /// replay is accepted.
    pub fn replay(&mut self, now_ms: u64, level: u8) {
        let max = mic::max_bytes(tone::SAMPLE_RATE);
        let file = self.clip.as_deref().unwrap_or_default();
        if persist_logic::check_clip(file, tone::SAMPLE_RATE, max) != ClipCheck::Ok {
            self.notice = ReplayNotice::Unreadable;
        } else if level != 0 {
            self.take = file[persist_logic::HEADER_BYTES..].to_vec();
            self.state = self.state.next(Event::Replay);
            let start = now_ms.max(self.tone_until_ms);
            self.start_stage(start, now_ms, Channel::A, level, true);
        }
    }

    /// A stage that starts at `at_ms`, seen at `now_ms`: the part that is over is not queued,
    /// so what the page plays never outlives the state.
    fn start_stage(&mut self, at_ms: u64, now_ms: u64, channel: Channel, level: u8, replay: bool) {
        let samples = sound::clip(&self.take, channel, level);
        let duration = samples.len() as u64 * 1_000 / u64::from(tone::SAMPLE_RATE);
        let end_ms = at_ms + duration;
        self.playing = Some(Playing { end_ms, replay });
        let per_ms = (tone::SAMPLE_RATE / 1_000) as usize;
        let skip = now_ms.saturating_sub(at_ms) as usize * per_ms;
        if end_ms > now_ms && skip < samples.len() {
            self.outbox.push_back(Sound::Play(samples[skip..].to_vec()));
        }
    }

    /// Ends the take at the limit of time, and chains the stages that came due.
    pub fn advance(&mut self, now_ms: u64, level: u8) {
        let limit = u64::from(mic::MAX_SECONDS) * 1_000;
        if self.state == State::Recording && now_ms.saturating_sub(self.started_ms) >= limit {
            self.state = self.state.next(Event::Limit);
        }
        while let Some(end_ms) = self.playing.as_ref().map(|playing| playing.end_ms) {
            if end_ms > now_ms {
                break;
            }
            self.finish_stage(end_ms, now_ms, level);
        }
    }

    fn finish_stage(&mut self, at_ms: u64, now_ms: u64, level: u8) {
        self.state = self.state.next(Event::Finished);
        if self.state == State::PlayingB {
            let replay = self.playing.as_ref().is_some_and(|playing| playing.replay);
            self.start_stage(at_ms, now_ms, Channel::B, level, replay);
            return;
        }
        let playing = self.playing.take();
        if playing.is_some_and(|playing| !playing.replay) {
            self.keep_take();
        }
        self.take.clear();
    }

    fn keep_take(&mut self) {
        if persist_logic::keeps_take(true, self.from_test, true) {
            self.clip = Some(store::clip_file(&self.take));
            self.clip_changed = true;
        }
    }

    /// A tone of `level`, after the one that plays. One tone may wait: a further request finds
    /// the queue full and is refused, as on the board. The caller has checked the other rules.
    pub fn tone(&mut self, level: u8, now_ms: u64) -> bool {
        let duration = tone::FRAMES as u64 * 1_000 / u64::from(tone::SAMPLE_RATE);
        if self.tone_until_ms.saturating_sub(now_ms) > duration {
            return false;
        }
        self.tone_until_ms = self.tone_until_ms.max(now_ms) + duration;
        self.outbox.push_back(Sound::Play(sound::tone(level)));
        true
    }

    pub fn tone_active(&self, now_ms: u64) -> bool {
        now_ms < self.tone_until_ms
    }

    /// A volume of 0 cuts the tone and the playback, which ends as a fault.
    pub fn mute(&mut self, now_ms: u64) {
        let tone = self.tone_active(now_ms);
        self.tone_until_ms = 0;
        if self.playing.is_some() {
            self.stop_take();
        } else if tone {
            self.cut();
        }
    }

    pub fn storage(&self) -> StorageState {
        let blocks = self
            .clip
            .as_ref()
            .map_or(0, |file| file.len().div_ceil(BLOCK));
        let used_kib = BASE_KIB.saturating_add((blocks as u32).saturating_mul(4));
        StorageState::Ready {
            used_kib,
            free_kib: TOTAL_KIB.saturating_sub(used_kib),
            clip: self.clip.is_some(),
        }
    }

    pub fn clip(&self) -> Option<Vec<u8>> {
        self.clip.clone()
    }

    pub fn take_clip_change(&mut self) -> Option<Vec<u8>> {
        std::mem::take(&mut self.clip_changed)
            .then(|| self.clip.clone())
            .flatten()
    }

    pub fn take_notice(&mut self) -> ReplayNotice {
        std::mem::replace(&mut self.notice, ReplayNotice::None)
    }

    pub fn take_sound(&mut self) -> Option<Sound> {
        self.outbox.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_of_one_take_are_resampled_as_one_signal() {
        let signal: Vec<f32> = (0..3_000).map(|n| (n as f32 * 0.01).sin() * 0.5).collect();
        let take = |blocks: usize| {
            let mut recorder = Recorder::new(None);
            recorder.enable();
            assert!(recorder.press(0, false));
            for block in signal.chunks(blocks) {
                recorder.push(block, 48_000);
            }
            recorder.take
        };
        assert_eq!(take(1_000), take(3_000));
    }

    #[test]
    fn one_tone_waits_and_the_next_is_refused() {
        let mut recorder = Recorder::new(None);
        assert!(recorder.tone(1, 0));
        assert!(recorder.tone(1, 0));
        assert!(!recorder.tone(1, 0));
        assert_eq!(recorder.outbox.len(), 2);
    }
}
