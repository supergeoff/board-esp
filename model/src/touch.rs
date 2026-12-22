pub type Contact = (u8, u16, u16);

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Press(u16, u16),
    Move(u16, u16),
    Release(u16, u16),
    Cancel,
}

#[derive(Default)]
pub struct Pointer {
    contact: Option<Contact>,
    wait_for_lift: bool,
}

impl Pointer {
    pub fn update(&mut self, points: [Option<Contact>; 2]) -> Option<Event> {
        if self.wait_for_lift {
            self.wait_for_lift = points.iter().any(Option::is_some);
            return None;
        }
        let previous = self.contact;
        let mut points = points.into_iter().flatten();
        self.contact = match previous {
            Some((id, ..)) => points.find(|&(track, ..)| track == id),
            None => points.next(),
        }
        .map(|(id, x, y)| (id, x.min(465), y.min(465)));

        match (previous, self.contact) {
            (None, Some((_, x, y))) => Some(Event::Press(x, y)),
            (Some((_, x, y)), None) => Some(Event::Release(x, y)),
            (Some(old), Some(new @ (_, x, y))) if old != new => Some(Event::Move(x, y)),
            _ => None,
        }
    }

    pub fn cancel(&mut self) -> Option<Event> {
        self.contact.take()?;
        self.wait_for_lift = true;
        Some(Event::Cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::{Event::*, Pointer};

    #[test]
    fn tap_hold_drag_release() {
        let mut p = Pointer::default();
        assert_eq!(p.update([None, None]), None);
        assert_eq!(p.update([Some((0, 466, 0)), None]), Some(Press(465, 0)));
        assert_eq!(p.update([Some((0, 465, 0)), None]), None);
        assert_eq!(p.update([Some((0, 12, 466)), None]), Some(Move(12, 465)));
        assert_eq!(p.update([None, None]), Some(Release(12, 465)));
        assert_eq!(p.update([None, None]), None);
    }

    #[test]
    fn track_survives_reordering() {
        let mut p = Pointer::default();
        let a = Some((0, 10, 20));
        let b = Some((1, 90, 80));
        assert_eq!(p.update([a, b]), Some(Press(10, 20)));
        assert_eq!(p.update([b, a]), None);
        assert_eq!(p.update([b, None]), Some(Release(10, 20)));
    }

    #[test]
    fn fault_cancels_once() {
        let mut p = Pointer::default();
        assert_eq!(p.update([Some((1, 3, 4)), None]), Some(Press(3, 4)));
        assert_eq!(p.cancel(), Some(Cancel));
        assert_eq!(p.cancel(), None);
        assert_eq!(p.update([Some((1, 5, 6)), None]), None);
        assert_eq!(p.update([None, Some((2, 7, 8))]), None);
        assert_eq!(p.cancel(), None);
        assert_eq!(p.update([None, None]), None);
        assert_eq!(p.update([Some((1, 5, 6)), None]), Some(Press(5, 6)));
    }
}
