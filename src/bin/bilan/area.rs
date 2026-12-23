//! Area alignment for the panel, which only accepts even origins and even sizes.

/// Clips a changed area to the panel, then widens it to even edges: `(x, y, width, height)`.
/// `None` when nothing remains. `side` is the even side of the square panel.
pub fn even_area(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    side: u16,
) -> Option<(u16, u16, u16, u16)> {
    let (x0, x1) = even_span(x, width, side)?;
    let (y0, y1) = even_span(y, height, side)?;
    Some((x0, y0, x1 - x0, y1 - y0))
}

/// Clips `start..start + length` to `0..side`, then rounds the start down and the end up to even.
fn even_span(start: i32, length: u32, side: u16) -> Option<(u16, u16)> {
    let first = i64::from(start).max(0);
    let end = (i64::from(start) + i64::from(length)).min(i64::from(side));
    if first >= end {
        return None;
    }
    let first = first & !1;
    let end = (end + 1) & !1;
    Some((
        u16::try_from(first).ok()?,
        u16::try_from(end.min(i64::from(side))).ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::even_area;

    #[test]
    fn widens_an_odd_area_to_even_edges() {
        assert_eq!(even_area(3, 5, 4, 4, 466), Some((2, 4, 6, 6)));
    }

    #[test]
    fn keeps_an_even_area() {
        assert_eq!(even_area(2, 4, 6, 6, 466), Some((2, 4, 6, 6)));
    }

    #[test]
    fn clips_an_area_that_starts_off_screen() {
        assert_eq!(even_area(-3, 0, 10, 10, 466), Some((0, 0, 8, 10)));
    }

    #[test]
    fn clips_an_area_that_ends_off_screen() {
        assert_eq!(even_area(461, 461, 20, 20, 466), Some((460, 460, 6, 6)));
    }

    #[test]
    fn rejects_an_empty_area() {
        assert_eq!(even_area(10, 10, 0, 5, 466), None);
    }

    #[test]
    fn rejects_an_area_outside_the_panel() {
        assert_eq!(even_area(500, 10, 5, 5, 466), None);
    }
}
