//! Turns the touch events of one finger into swipes, taps and long presses.

use crate::touch;

/// From this distance, a movement is a swipe.
const SWIPE_PX: u16 = 80;
/// Up to this distance, the finger has not moved.
pub(super) const STILL_PX: u16 = 13;
/// How long a still finger takes to make a long press.
pub const HOLD_MS: u64 = 700;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gesture {
    Tap(u16, u16),
    Hold(u16, u16),
    Left,
    Right,
    Up,
    Down,
}

#[derive(Default)]
pub struct Recognizer {
    finger: Option<Finger>,
}

struct Finger {
    x: u16,
    y: u16,
    pressed_ms: u64,
    moved: bool,
    held: bool,
}

impl Finger {
    fn distance(&self, x: u16, y: u16) -> u16 {
        self.x.abs_diff(x).max(self.y.abs_diff(y))
    }
}

impl Recognizer {
    pub fn touch(&mut self, now_ms: u64, event: &touch::Event) -> Option<Gesture> {
        match *event {
            touch::Event::Press(x, y) => {
                self.finger = Some(Finger {
                    x,
                    y,
                    pressed_ms: now_ms,
                    moved: false,
                    held: false,
                });
                None
            }
            touch::Event::Move(x, y) => {
                let finger = self.finger.as_mut()?;
                finger.moved |= finger.distance(x, y) > STILL_PX;
                None
            }
            touch::Event::Release(x, y) => release(&self.finger.take()?, x, y),
            touch::Event::Cancel => {
                self.finger = None;
                None
            }
        }
    }

    /// A long press is due while the finger is still down.
    pub fn tick(&mut self, now_ms: u64) -> Option<Gesture> {
        let finger = self.finger.as_mut()?;
        if finger.moved || finger.held || now_ms.saturating_sub(finger.pressed_ms) < HOLD_MS {
            return None;
        }
        finger.held = true;
        Some(Gesture::Hold(finger.x, finger.y))
    }
}

/// The dominant axis of a swipe wins.
fn release(finger: &Finger, x: u16, y: u16) -> Option<Gesture> {
    if finger.held {
        return None;
    }
    let distance = finger.distance(x, y);
    if distance >= SWIPE_PX {
        Some(if finger.x.abs_diff(x) >= finger.y.abs_diff(y) {
            if x < finger.x {
                Gesture::Left
            } else {
                Gesture::Right
            }
        } else if y < finger.y {
            Gesture::Up
        } else {
            Gesture::Down
        })
    } else if !finger.moved && distance <= STILL_PX {
        Some(Gesture::Tap(finger.x, finger.y))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{Gesture::*, *};
    use touch::Event::{Cancel, Move, Press, Release};

    fn swipe(to: (u16, u16)) -> Option<Gesture> {
        let mut r = Recognizer::default();
        r.touch(0, &Press(200, 200));
        r.touch(10, &Move(to.0, to.1));
        r.touch(20, &Release(to.0, to.1))
    }

    #[test]
    fn swipes_follow_the_dominant_axis() {
        assert_eq!(swipe((120, 200)), Some(Left));
        assert_eq!(swipe((280, 250)), Some(Right));
        assert_eq!(swipe((250, 120)), Some(Up));
        assert_eq!(swipe((150, 300)), Some(Down));
        assert_eq!(swipe((279, 200)), None);
        assert_eq!(swipe((214, 200)), None);
        assert_eq!(swipe((213, 213)), Some(Tap(200, 200)));
    }

    #[test]
    fn an_exact_diagonal_is_horizontal() {
        assert_eq!(swipe((300, 300)), Some(Right));
        assert_eq!(swipe((100, 100)), Some(Left));
    }

    #[test]
    fn a_drag_back_to_the_start_is_not_a_tap() {
        let mut r = Recognizer::default();
        r.touch(0, &Press(200, 200));
        r.touch(10, &Move(240, 200));
        assert_eq!(r.tick(HOLD_MS), None);
        assert_eq!(r.touch(800, &Release(200, 200)), None);
    }

    #[test]
    fn a_still_finger_holds_once() {
        let mut r = Recognizer::default();
        r.touch(100, &Press(5, 6));
        r.touch(200, &Move(18, 6));
        assert_eq!(r.tick(100 + HOLD_MS - 1), None);
        assert_eq!(r.tick(100 + HOLD_MS), Some(Hold(5, 6)));
        assert_eq!(r.tick(2_000), None);
        assert_eq!(r.touch(2_100, &Release(5, 6)), None);
        assert_eq!(r.tick(5_000), None);
    }

    #[test]
    fn cancel_gives_nothing() {
        let mut r = Recognizer::default();
        r.touch(0, &Press(200, 200));
        r.touch(10, &Cancel);
        assert_eq!(r.tick(HOLD_MS), None);
        assert_eq!(r.touch(800, &Release(400, 200)), None);
    }
}
