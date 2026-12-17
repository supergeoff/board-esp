pub fn disk_step(position: [f32; 2], accel_g: [f32; 2], bias_g: [f32; 2]) -> [f32; 2] {
    const GRAVITY: f32 = 9.806_65;
    const DEADZONE: f32 = 0.05;
    const PIXELS_PER_MPS2: f32 = 5.0;
    let displacement = |axis: usize| {
        let acceleration = (accel_g[axis] - bias_g[axis]) * GRAVITY;
        if acceleration.abs() < DEADZONE {
            0.0
        } else {
            acceleration * PIXELS_PER_MPS2
        }
    };
    [
        (position[0] + displacement(1)).clamp(-140.0, 140.0),
        (position[1] + displacement(0)).clamp(-34.0, 34.0),
    ]
}

#[cfg(test)]
mod tests {
    use super::disk_step;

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
