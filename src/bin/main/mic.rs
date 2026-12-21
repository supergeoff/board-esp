pub const MAX_SECONDS: u32 = 5;
pub const FRAME_BYTES: usize = 4;

#[cfg(any(test, not(feature = "nlms")))]
pub const fn max_bytes(rate: u32) -> usize {
    rate as usize * MAX_SECONDS as usize * FRAME_BYTES
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Recording,
    Waiting,
    PlayingA,
    PlayingB,
}

pub enum Event {
    Press,
    Limit,
    Release(bool),
    Cancel,
    Finished,
    Fault,
    #[allow(dead_code, reason = "later tasks of phase 15 send the replay event")]
    Replay,
}

impl State {
    pub fn end(self, released: bool, bytes: usize, level: u8) -> Self {
        self.next(if released {
            Event::Release(bytes != 0 && level != 0)
        } else {
            Event::Cancel
        })
    }

    pub fn next(self, event: Event) -> Self {
        match (self, event) {
            (Self::Idle, Event::Press) => Self::Recording,
            (Self::Idle, Event::Replay) => Self::PlayingA,
            (Self::Recording, Event::Limit) => Self::Waiting,
            (Self::Recording | Self::Waiting, Event::Release(true)) => Self::PlayingA,
            (Self::PlayingA, Event::Finished) => Self::PlayingB,
            (_, Event::Fault)
            | (Self::Recording | Self::Waiting, Event::Release(false) | Event::Cancel)
            | (Self::PlayingB, Event::Finished) => Self::Idle,
            _ => self,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Channel {
    A,
    B,
}

pub fn peaks(input: &[u8]) -> [u16; 2] {
    let mut peaks = [0; 2];
    for frame in input.chunks_exact(FRAME_BYTES) {
        let a = i16::from_le_bytes([frame[0], frame[1]]).unsigned_abs();
        let b = i16::from_le_bytes([frame[2], frame[3]]).unsigned_abs();
        peaks[0] = peaks[0].max(a);
        peaks[1] = peaks[1].max(b);
    }
    peaks
}

pub fn render(input: &[u8], output: &mut [u8], channel: Channel, level: u8) -> usize {
    let offset = match channel {
        Channel::A => 0,
        Channel::B => 2,
    };
    let frames = (input.len().min(output.len())) / FRAME_BYTES;
    let bytes = frames * FRAME_BYTES;
    let gain = i32::from(level.min(4));
    for (frame, slots) in input[..bytes]
        .chunks_exact(FRAME_BYTES)
        .zip(output.chunks_exact_mut(FRAME_BYTES))
    {
        let sample = i16::from_le_bytes([frame[offset], frame[offset + 1]]);
        let [lo, hi] = ((i32::from(sample) * gain / 4) as i16).to_le_bytes();
        slots.copy_from_slice(&[lo, hi, lo, hi]);
    }
    bytes
}

pub fn activate_pair<E>(
    gain: u8,
    mut write: impl FnMut([u8; 2]) -> Result<(), E>,
) -> Result<(), E> {
    for pair in [
        [0x01, 0x34], // CLOCK_OFF: 0x3f with the shared and MIC1/2 clocks enabled.
        [0x06, 0x00],
        [0x40, 0x43],
        [0x43, gain],
        [0x44, gain],
        [0x45, gain],
        [0x46, gain],
        [0x4b, 0xff],
        [0x4c, 0xff],
        [0x4b, 0x00],
        [0x43, 0x10 | gain],
        [0x44, 0x10 | gain],
    ] {
        write(pair)?;
    }
    Ok(())
}

pub fn fill_clip(
    input: &[u8],
    out: &mut [u8],
    pos: usize,
    padded_len: usize,
    channel: Channel,
    level: u8,
) -> usize {
    let bytes = out.len().min(padded_len - pos);
    let target = &mut out[..bytes];
    let written = render(&input[pos.min(input.len())..], target, channel, level);
    target[written..].fill(0);
    bytes
}

#[cfg(test)]
mod tests {
    use super::{Channel::*, Event::*, State::*, *};

    #[test]
    fn peaks_measure_each_signed_channel_and_ignore_partial_frames() {
        let input = [0, 128, 4, 0, 232, 3, 48, 248, 255, 127, 255];
        assert_eq!(peaks(&input), [32768, 2000]);
        assert_eq!(peaks(&[]), [0, 0]);
    }

    #[test]
    fn hold_limit_waits_for_release() {
        assert_eq!(max_bytes(16_000), 320_000);
        assert_eq!(Idle.next(Press), Recording);
        assert_eq!(Recording.next(Limit), Waiting);
        assert_eq!(Waiting.next(Press), Waiting);
        assert_eq!(Waiting.next(Limit), Waiting);
        assert_eq!(Waiting.next(Release(true)), PlayingA);
    }

    #[test]
    fn release_plays_each_channel_once() {
        assert_eq!(Recording.next(Release(true)), PlayingA);
        assert_eq!(PlayingA.next(Press), PlayingA);
        assert_eq!(PlayingA.next(Finished), PlayingB);
        assert_eq!(PlayingB.next(Release(true)), PlayingB);
        assert_eq!(PlayingB.next(Finished), Idle);
        assert_eq!(Idle.next(Release(true)), Idle);
    }

    #[test]
    fn cancellation_and_empty_takes_stay_silent() {
        for state in [Recording, Waiting] {
            assert_eq!(state.next(Cancel), Idle);
            assert_eq!(state.next(Release(false)), Idle);
        }
        for state in [Recording, Waiting, PlayingA, PlayingB] {
            assert_eq!(state.next(Fault), Idle);
        }
    }

    #[test]
    fn playback_uses_only_the_selected_channel() {
        let sample = [232, 3, 48, 248];
        let mut out = [0; 4];
        assert_eq!(render(&sample, &mut out, A, 4), 4);
        assert_eq!(out, [232, 3, 232, 3]);
        assert_eq!(render(&sample, &mut out, B, 4), 4);
        assert_eq!(out, [48, 248, 48, 248]);
        render(&sample, &mut out, B, 2);
        assert_eq!(out, [24, 252, 24, 252]);
        render(&sample, &mut out, B, 0);
        assert_eq!(out, [0; 4]);
    }

    #[test]
    fn playback_keeps_whole_frames_and_signed_extremes() {
        let sample = [0, 128, 255, 127, 1];
        let mut out = [42; 6];
        assert_eq!(render(&sample, &mut out, A, 4), 4);
        assert_eq!(out, [0, 128, 0, 128, 42, 42]);
        assert_eq!(render(&sample, &mut out, B, 5), 4);
        assert_eq!(out, [255, 127, 255, 127, 42, 42]);
        assert_eq!(render(&sample, &mut out[..3], B, 4), 0);
    }

    #[test]
    fn stereo_activation_disables_the_unused_pair_and_stops_on_fault() {
        let mut regs = [0xff; 256];
        activate_pair(6, |[reg, value]| {
            regs[reg as usize] = value;
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!((regs[1], regs[6], regs[0x40]), (0x34, 0, 0x43));
        assert_eq!(&regs[0x43..=0x46], &[0x16, 0x16, 6, 6]);
        assert_eq!(&regs[0x4b..=0x4c], &[0, 0xff]);
        let mut writes = 0;
        assert_eq!(
            activate_pair(6, |_| {
                writes += 1;
                Err(42)
            }),
            Err(42)
        );
        assert_eq!(writes, 1);
    }

    #[test]
    fn muted_or_cancelled_release_never_plays_either_slot() {
        for state in [Recording, Waiting] {
            assert_eq!(state.end(true, 4, 0), Idle);
            assert_eq!(state.end(false, 4, 1), Idle);
            assert_eq!(state.end(true, 0, 1), Idle);
            assert_eq!(state.end(true, 4, 1), PlayingA);
        }
    }

    #[test]
    fn shorter_take_overwrites_old_audio_and_pads_the_last_descriptor() {
        let mut out = [42; 12];
        let data = [1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(fill_clip(&data, &mut out, 4, 12, B, 4), 8);
        assert_eq!(out, [7, 8, 7, 8, 0, 0, 0, 0, 42, 42, 42, 42]);
        assert_eq!(fill_clip(&data, &mut out, 12, 16, A, 4), 4);
        assert_eq!(&out[..4], &[0; 4]);
    }

    #[test]
    fn replay_starts_playback_only_when_idle() {
        assert_eq!(Idle.next(Replay), PlayingA);
        for state in [Recording, Waiting, PlayingA, PlayingB] {
            assert_eq!(state.next(Replay), state);
        }
    }
}
