pub const MAX_SECONDS: u32 = 5;
pub const FRAME_BYTES: usize = 4;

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
}

impl State {
    pub fn next(self, event: Event) -> Self {
        match (self, event) {
            (Self::Idle, Event::Press) => Self::Recording,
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

#[derive(Clone, Copy)]
pub enum Channel {
    A,
    B,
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

#[cfg(test)]
mod tests {
    use super::{Channel::*, Event::*, State::*, *};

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
}
