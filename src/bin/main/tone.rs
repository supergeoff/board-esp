pub const INITIAL: u8 = 1;
pub const FRAMES: usize = 4500;

pub struct PlaybackRequest {
    pub level: u8,
    deadline_micros: u64,
}

impl PlaybackRequest {
    pub fn new(level: u8, clicked_at_micros: u64) -> Self {
        Self {
            level,
            deadline_micros: clicked_at_micros + 250_000,
        }
    }

    pub fn deadline_micros(&self) -> u64 {
        self.deadline_micros
    }

    pub fn is_fresh(&self, now_micros: u64) -> bool {
        now_micros < self.deadline_micros()
    }

    pub fn allows_amp(&self, now_micros: u64, dma_started: bool) -> bool {
        dma_started && self.is_fresh(now_micros)
    }
}

pub fn powered(enabled: bool, mv: Option<u16>) -> bool {
    enabled && mv == Some(3300)
}

pub fn adjust(level: u8, up: bool) -> u8 {
    if up {
        level.saturating_add(1).min(4)
    } else {
        level.saturating_sub(1).min(4)
    }
}
pub fn sample(frame: usize, level: u8) -> i16 {
    let peak = [0, 512, 1024, 2048, 4096][level.min(4) as usize];
    let phase = (frame % 50) as i32;
    let triangle = 2 * (phase - 25).abs() - 25;
    let envelope = frame.min((FRAMES - 1).saturating_sub(frame)).min(50) as i32;
    (peak * triangle * envelope / 1250) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_click_remains_eligible_after_a_nominal_tone() {
        let click = PlaybackRequest::new(2, 1_000_000);
        assert!(click.is_fresh(1_204_000));
        assert_eq!(click.level, 2);
    }

    #[test]
    fn click_expires_at_exactly_250_ms() {
        let click = PlaybackRequest::new(2, 1_000_000);
        assert!(click.is_fresh(1_249_999));
        assert!(!click.is_fresh(1_250_000));
    }

    #[test]
    fn queued_click_cannot_restart_after_dma_stalls_for_seconds() {
        let queued = PlaybackRequest::new(2, 1_000_000);
        assert!(!queued.is_fresh(5_000_000));
    }

    #[test]
    fn fresh_click_after_stall_can_enable_amplifier() {
        let fresh = PlaybackRequest::new(4, 5_000_000);
        assert!(fresh.is_fresh(5_010_000));
        assert!(fresh.allows_amp(5_020_000, true));
    }

    #[test]
    fn successful_dma_start_cannot_enable_amplifier_at_or_after_click_deadline() {
        let click = PlaybackRequest::new(2, 1_000_000);
        assert!(click.is_fresh(1_204_000));
        assert!(click.allows_amp(1_249_999, true));
        assert!(!click.allows_amp(1_250_000, true));
        assert!(!click.allows_amp(5_000_000, true));
    }

    #[test]
    fn failed_dma_start_keeps_amplifier_off_even_before_deadline() {
        let click = PlaybackRequest::new(2, 1_000_000);
        assert!(!click.allows_amp(1_020_000, false));
    }

    #[test]
    fn requires_enabled_aldo1_with_exact_setpoint() {
        assert!(powered(true, Some(3300)));
        assert!(!powered(false, Some(3300)));
        assert!(!powered(true, None));
        assert!(!powered(true, Some(3200)));
        assert!(!powered(true, Some(3400)));
    }

    #[test]
    fn bounds() {
        assert_eq!(INITIAL, 1);
        assert_eq!(adjust(0, false), 0);
        assert_eq!(adjust(4, true), 4);
        assert_eq!(adjust(1, true), 2);
        assert_eq!(adjust(2, false), 1);
        for level in 0..=4 {
            assert_eq!(adjust(level, true), (level + 1).min(4));
            assert_eq!(adjust(level, false), level.saturating_sub(1));
        }
    }

    #[test]
    fn wave() {
        assert!((0..FRAMES).all(|i| sample(i, 0) == 0));
        for (level, peak) in [(1, 512), (2, 1024), (3, 2048), (4, 4096)] {
            assert_eq!(sample(0, level), 0);
            assert_eq!(sample(FRAMES - 1, level), 0);
            let center = 50..FRAMES - 100;
            assert_eq!((100..150).filter(|&i| sample(i, level) == peak).count(), 1);
            assert!(center.clone().any(|i| sample(i, level) > 0));
            assert!(center.clone().any(|i| sample(i, level) < 0));
            assert!(
                center
                    .clone()
                    .all(|i| sample(i, level) == sample(i + 50, level))
            );
            assert_eq!(
                (0..FRAMES).map(|i| sample(i, level).abs()).max(),
                Some(peak)
            );
            assert!(sample(25, level).abs() < sample(75, level).abs());
            assert!(sample(FRAMES - 25, level).abs() < sample(FRAMES - 75, level).abs());
        }
    }
}
