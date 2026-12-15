pub(crate) fn framebuffer_fits(pixels: *mut u16, bytes: usize, required_bytes: usize) -> bool {
    !pixels.is_null() && pixels.is_aligned() && bytes >= required_bytes
}

#[cfg(test)]
mod tests {
    use super::framebuffer_fits;

    #[test]
    fn framebuffer_fits_accepts_an_exact_region() {
        let mut region = [0u16; 4];
        assert!(framebuffer_fits(region.as_mut_ptr(), 8, 8));
    }

    #[test]
    fn framebuffer_fits_rejects_a_short_region() {
        let mut region = [0u16; 4];
        assert!(!framebuffer_fits(region.as_mut_ptr(), 7, 8));
    }

    #[test]
    fn framebuffer_fits_rejects_an_unaligned_region() {
        let mut region = [0u16; 5];
        let unaligned = region.as_mut_ptr().cast::<u8>().wrapping_add(1);
        assert!(!framebuffer_fits(unaligned.cast(), 9, 8));
    }

    #[test]
    fn framebuffer_fits_rejects_a_null_region() {
        assert!(!framebuffer_fits(core::ptr::null_mut(), 8, 8));
    }
}
