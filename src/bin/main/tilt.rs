pub fn disk_step(position: [f32; 2], accel_g: [f32; 2], bias_g: [f32; 2]) -> [f32; 2] {
    const GRAVITY: f32 = 9.806_65;
    const DEADZONE_G: f32 = 0.05 / GRAVITY;
    const PIXELS_PER_G: f32 = 5.0 * GRAVITY;
    let displacement = |axis: usize| {
        let offset_g = accel_g[axis] - bias_g[axis];
        if offset_g.abs() < DEADZONE_G {
            0.0
        } else {
            offset_g * PIXELS_PER_G
        }
    };
    [
        (position[0] + displacement(1)).clamp(-140.0, 140.0),
        (position[1] + displacement(0)).clamp(-34.0, 34.0),
    ]
}

#[derive(Default)]
pub struct LevelCalibration {
    sum_g: [f32; 2],
    count: u16,
}

impl LevelCalibration {
    pub fn observe(&mut self, [x, y]: [f32; 2]) {
        self.sum_g[0] += x;
        self.sum_g[1] += y;
        self.count += 1;
    }

    pub fn bias_g(self) -> Option<[f32; 2]> {
        (self.count != 0).then(|| self.sum_g.map(|sum| sum / f32::from(self.count)))
    }
}

#[cfg(test)]
mod tests {
    use super::{LevelCalibration, disk_step};

    #[test]
    fn no_samples_produce_no_bias() {
        assert_eq!(LevelCalibration::default().bias_g(), None);
    }

    #[test]
    fn averages_valid_samples_per_axis() {
        let mut calibration = LevelCalibration::default();
        calibration.observe([0.1, -0.2]);
        calibration.observe([0.3, 0.0]);
        assert_eq!(calibration.bias_g(), Some([0.2, -0.1]));
    }

    #[test]
    fn keeps_position_at_calibrated_level() {
        let position = [15.0, -8.0];
        let bias = [0.1, -0.1];
        assert_eq!(disk_step(position, bias, bias), position);
    }

    #[test]
    fn ignores_small_offsets_on_both_axes() {
        let position = [15.0, -8.0];
        assert_eq!(disk_step(position, [0.004, -0.004], [0.0; 2]), position);
    }

    #[test]
    fn moves_at_the_deadzone_boundary() {
        let threshold_g = 0.05 / 9.806_65;
        let next = disk_step([0.0; 2], [-threshold_g, threshold_g], [0.0; 2]);
        assert!((next[0] - 0.25).abs() < 0.000_01);
        assert!((next[1] + 0.25).abs() < 0.000_01);
    }

    #[test]
    fn maps_sensor_y_to_screen_x_and_sensor_x_to_screen_y() {
        let start = [0.0; 2];
        for (accel_g, axis, expected) in [([0.0, 0.1], 0, 4.903_325), ([-0.1, 0.0], 1, -4.903_325)]
        {
            let next = disk_step(start, accel_g, start);
            assert!((next[axis] - expected).abs() < 0.000_01);
            assert_eq!(next[1 - axis], 0.0);
        }
    }

    #[test]
    fn bounds_position_on_each_side() {
        let bias = [0.0; 2];
        assert_eq!(disk_step([139.0, 33.0], [1.0; 2], bias), [140.0, 34.0]);
        assert_eq!(disk_step([-139.0, -33.0], [-1.0; 2], bias), [-140.0, -34.0]);
    }
}
