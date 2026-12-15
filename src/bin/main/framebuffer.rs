pub(crate) const FRAME_WIDTH: u16 = 466;
pub(crate) const FRAME_HEIGHT: u16 = 466;
pub(crate) const FRAMEBUFFER_PIXELS: usize = FRAME_WIDTH as usize * FRAME_HEIGHT as usize;
const FRAMEBUFFER_BYTES: usize = FRAMEBUFFER_PIXELS * size_of::<u16>();
const HEAP_ALIGNMENT: usize = align_of::<usize>();
// The default esp-alloc LLFF heap needs a size and a next pointer in its first free block.
const MIN_HEAP_BYTES: usize = 2 * size_of::<usize>();

pub(crate) struct PsramLayout {
    pub(crate) heap_offset: usize,
    pub(crate) heap_bytes: usize,
}

pub(crate) fn psram_layout(base: *mut u8, bytes: usize) -> Option<PsramLayout> {
    if !framebuffer_fits(base.cast(), bytes, FRAMEBUFFER_BYTES) || bytes > isize::MAX as usize {
        return None;
    }
    let start = base.addr();
    let end = start.checked_add(bytes)?;
    let heap_start = (start + FRAMEBUFFER_BYTES).checked_next_multiple_of(HEAP_ALIGNMENT)?;
    let heap_bytes = end.checked_sub(heap_start)?;
    (heap_bytes >= MIN_HEAP_BYTES).then_some(PsramLayout {
        heap_offset: heap_start - start,
        heap_bytes,
    })
}

fn framebuffer_fits(pixels: *mut u16, bytes: usize, required_bytes: usize) -> bool {
    !pixels.is_null() && pixels.is_aligned() && bytes >= required_bytes
}

#[cfg(test)]
mod tests {
    use super::{
        FRAMEBUFFER_BYTES, HEAP_ALIGNMENT, MIN_HEAP_BYTES, framebuffer_fits, psram_layout,
    };

    const PSRAM_BASE: usize = 0x3c00_0000;
    const PSRAM_BYTES: usize = 8 * 1024 * 1024;

    #[test]
    fn psram_layout_rejects_exact_pixel_capacity_without_heap() {
        assert!(psram_layout(PSRAM_BASE as *mut u8, 434_312).is_none());
    }

    #[test]
    fn psram_layout_rejects_insufficient_pixel_capacity() {
        assert!(psram_layout(PSRAM_BASE as *mut u8, 434_311).is_none());
    }

    #[test]
    fn psram_layout_splits_valid_eight_mib_region() {
        // A u16-aligned base which forces padding before the heap.
        let base = PSRAM_BASE + 2;
        let layout = psram_layout(base as *mut u8, PSRAM_BYTES).unwrap();
        assert_eq!(FRAMEBUFFER_BYTES, 434_312);
        assert_eq!((base + layout.heap_offset) % HEAP_ALIGNMENT, 0);
        assert!(
            (FRAMEBUFFER_BYTES..FRAMEBUFFER_BYTES + HEAP_ALIGNMENT).contains(&layout.heap_offset)
        );
        assert_eq!(layout.heap_offset + layout.heap_bytes, PSRAM_BYTES);
    }

    #[test]
    fn psram_layout_rejects_invalid_addresses() {
        assert!(psram_layout(core::ptr::null_mut(), PSRAM_BYTES).is_none());
        assert!(psram_layout((PSRAM_BASE + 1) as *mut u8, PSRAM_BYTES).is_none());
        assert!(psram_layout((usize::MAX - 1) as *mut u8, PSRAM_BYTES).is_none());
        assert!(psram_layout(PSRAM_BASE as *mut u8, isize::MAX as usize + 1).is_none());
    }

    #[test]
    fn psram_layout_requires_room_for_the_free_block_header() {
        let base = PSRAM_BASE as *mut u8;
        let minimum = FRAMEBUFFER_BYTES + MIN_HEAP_BYTES;
        assert!(psram_layout(base, minimum - 1).is_none());
        assert_eq!(
            psram_layout(base, minimum).unwrap().heap_bytes,
            MIN_HEAP_BYTES
        );
    }

    #[test]
    fn psram_layout_accepts_the_maximum_pointer_offset() {
        assert!(psram_layout(PSRAM_BASE as *mut u8, isize::MAX as usize).is_some());
    }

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
