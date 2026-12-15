#[derive(Debug, PartialEq, Eq)]
pub enum Transition {
    Press,
    Release,
}

pub struct Button {
    idle_high: bool,
    confirmed_high: bool,
}

impl Button {
    pub fn new(idle_high: bool) -> Self {
        Self {
            idle_high,
            confirmed_high: idle_high,
        }
    }

    pub fn target_high(&self) -> bool {
        !self.confirmed_high
    }

    pub fn confirm(&mut self, high: bool) -> Option<Transition> {
        if high == self.confirmed_high {
            return None;
        }
        self.confirmed_high = high;
        Some(if high == self.idle_high {
            Transition::Release
        } else {
            Transition::Press
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Button, Transition::*};

    #[test]
    fn bounce_returns_to_idle() {
        let mut boot = Button::new(true);
        assert!(!boot.target_high());
        assert_eq!(boot.confirm(true), None);
        assert_eq!(boot.confirm(false), Some(Press));
    }

    #[test]
    fn hold_and_release_bounce() {
        let mut boot = Button::new(true);
        assert_eq!(boot.confirm(false), Some(Press));
        assert!(boot.target_high());
        assert_eq!(boot.confirm(false), None);
        assert_eq!(boot.confirm(true), Some(Release));
        assert_eq!(boot.confirm(true), None);
        assert_eq!(boot.confirm(false), Some(Press));
    }

    #[test]
    fn either_pwr_polarity() {
        for idle in [false, true] {
            let mut pwr = Button::new(idle);
            assert_eq!(pwr.confirm(idle), None);
            assert_eq!(pwr.target_high(), !idle);
            assert_eq!(pwr.confirm(!idle), Some(Press));
            assert_eq!(pwr.confirm(idle), Some(Release));
        }
    }

    #[test]
    fn independent_inputs() {
        let (mut boot, mut pwr) = (Button::new(true), Button::new(false));
        assert_eq!(boot.confirm(false), Some(Press));
        assert_eq!(pwr.confirm(true), Some(Press));
        assert_eq!(pwr.confirm(false), Some(Release));
        assert_eq!(boot.confirm(false), None);
        assert_eq!(boot.confirm(true), Some(Release));
    }
}
