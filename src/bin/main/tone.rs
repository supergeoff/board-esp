pub const INITIAL: u8 = 1;
pub const FRAMES: usize = 4500;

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
