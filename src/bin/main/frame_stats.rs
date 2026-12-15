const WINDOW_US: u64 = 5_000_000;

#[derive(Default)]
pub struct FrameStats {
    frames: u64,
    render_us: u128,
    transfer_us: u128,
}

pub struct FrameReport {
    pub fps: f64,
    pub mean_render_us: u64,
    pub mean_transfer_us: u64,
}

impl FrameReport {
    pub fn meets_fps_target(&self) -> bool {
        self.fps >= 20.0
    }
}

impl FrameStats {
    pub fn record(&mut self, render_us: u64, transfer_us: u64) {
        self.frames += 1;
        self.render_us += u128::from(render_us);
        self.transfer_us += u128::from(transfer_us);
    }

    pub fn take_if_ready(&mut self, elapsed_us: u64) -> Option<FrameReport> {
        if elapsed_us < WINDOW_US || self.frames == 0 {
            return None;
        }

        let report = FrameReport {
            fps: self.frames as f64 * 1_000_000.0 / elapsed_us as f64,
            mean_render_us: (self.render_us / u128::from(self.frames)) as u64,
            mean_transfer_us: (self.transfer_us / u128::from(self.frames)) as u64,
        };
        *self = Self::default();
        Some(report)
    }
}

#[cfg(test)]
mod tests {
    use super::FrameStats;

    #[test]
    fn short_window_keeps_recorded_frames() {
        let mut stats = FrameStats::default();
        stats.record(10_000, 25_000);
        assert!(stats.take_if_ready(4_999_999).is_none());
        let report = stats.take_if_ready(5_000_000).unwrap();
        assert_eq!(report.fps, 0.2);
        assert_eq!(report.mean_render_us, 10_000);
        assert_eq!(report.mean_transfer_us, 25_000);
    }

    #[test]
    fn hundred_frames_in_five_seconds_are_twenty_fps() {
        let mut stats = FrameStats::default();
        for _ in 0..100 {
            stats.record(10_000, 25_000);
        }
        let report = stats.take_if_ready(5_000_000).unwrap();
        assert_eq!(report.fps, 20.0);
        assert!(report.meets_fps_target());
        assert_eq!(report.mean_render_us, 10_000);
        assert_eq!(report.mean_transfer_us, 25_000);
    }

    #[test]
    fn rounded_twenty_fps_can_still_miss_target() {
        let mut stats = FrameStats::default();
        for _ in 0..100 {
            stats.record(10_000, 25_000);
        }
        let report = stats.take_if_ready(5_001_000).unwrap();
        assert_eq!(format!("{:.2}", report.fps), "20.00");
        assert!(!report.meets_fps_target());
    }

    #[test]
    fn fps_uses_actual_elapsed_time_with_fractional_precision() {
        let mut stats = FrameStats::default();
        for _ in 0..100 {
            stats.record(10_000, 25_000);
        }
        let report = stats.take_if_ready(5_100_000).unwrap();
        assert!((report.fps - 100_000_000.0 / 5_100_000.0).abs() < 1e-10);
        assert!(report.fps < 20.0);

        for _ in 0..100 {
            stats.record(10_000, 25_000);
        }
        assert!(stats.take_if_ready(5_000_001).unwrap().fps < 20.0);
    }

    #[test]
    fn empty_window_is_none_and_does_not_affect_next_window() {
        let mut stats = FrameStats::default();
        assert!(stats.take_if_ready(5_000_000).is_none());
        stats.record(7_000, 30_000);
        let report = stats.take_if_ready(5_000_000).unwrap();
        assert_eq!(report.fps, 0.2);
        assert_eq!(report.mean_render_us, 7_000);
        assert_eq!(report.mean_transfer_us, 30_000);
    }

    #[test]
    fn reported_window_is_excluded_from_next_window() {
        let mut stats = FrameStats::default();
        for _ in 0..100 {
            stats.record(10_000, 25_000);
        }
        stats.take_if_ready(5_000_000).unwrap();
        stats.record(2_000, 3_000);
        stats.record(4_000, 7_000);
        let report = stats.take_if_ready(5_000_000).unwrap();
        assert_eq!(report.fps, 0.4);
        assert_eq!(report.mean_render_us, 3_000);
        assert_eq!(report.mean_transfer_us, 5_000);
    }
}
