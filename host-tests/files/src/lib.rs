//! Host tests of the littlefs file layer. They run `files.rs` on `RamStorage`, with the pure
//! `persist_logic.rs` it relies on, both included from the firmware sources.

#![cfg_attr(
    not(test),
    allow(dead_code, reason = "the host crate exists only to run its tests")
)]

extern crate alloc;

#[path = "../../../src/bin/main/persist_logic.rs"]
mod persist_logic;

#[path = "../../../src/bin/main/files.rs"]
mod files;

#[cfg(test)]
mod tests {
    use alloc::rc::Rc;
    use alloc::vec::Vec;
    use core::cell::{Cell, RefCell};

    use littlefs_rust::{Error, Filesystem, OpenFlags, RamStorage, SeekFrom, Storage};

    use crate::files::{self, BLOCK_BYTES, ClipWriter, LoadError, Mounted};

    const RATE: u32 = 16_000;
    /// Five seconds of 4-byte frames at 16 kHz.
    const FIVE_SECONDS: usize = 5 * 16_000 * 4;
    const MAX_BYTES: usize = 400_000;
    const CLIP_PATH: &str = "/rec/last.pcm";

    /// Pseudo-random PCM data, different for each `seed`.
    fn clip(seed: u32, len: usize) -> Vec<u8> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect()
    }

    /// Blank storage of `block_count` blocks, formatted and mounted.
    fn fresh(block_count: u32) -> Filesystem<RamStorage> {
        let storage = RamStorage::new(BLOCK_BYTES, block_count);
        let (fs, mounted) = files::mount_or_format(storage, files::config(block_count)).unwrap();
        assert_eq!(mounted, Mounted::Formatted);
        fs
    }

    /// Unmounts, then mounts the same storage again, which must keep its files.
    fn remount(fs: Filesystem<RamStorage>, block_count: u32) -> Filesystem<RamStorage> {
        let storage = fs.unmount().unwrap();
        let (fs, mounted) = files::mount_or_format(storage, files::config(block_count)).unwrap();
        assert_eq!(mounted, Mounted::Fresh);
        fs
    }

    /// Saves a whole clip: begin, every step, then finish.
    fn save<S: Storage>(fs: &Filesystem<S>, data: &[u8]) {
        let mut writer = ClipWriter::begin(fs, RATE, data).unwrap();
        while !writer.step(fs, data).unwrap() {}
        writer.finish(fs).unwrap();
    }

    /// Starts a save of `data`, writes its first two chunks, and never finishes it.
    fn interrupted_save<S: Storage>(fs: &Filesystem<S>, data: &[u8]) {
        let mut writer = ClipWriter::begin(fs, RATE, data).unwrap();
        assert!(!writer.step(fs, data).unwrap());
        assert!(!writer.step(fs, data).unwrap());
    }

    /// RAM storage shared with the test, so that the test can mount it again after a failed mount.
    /// The first `fail_reads` reads fail.
    #[derive(Clone)]
    struct Shared {
        blocks: Rc<RefCell<RamStorage>>,
        fail_reads: Rc<Cell<u32>>,
    }

    impl Storage for Shared {
        fn read(&mut self, block: u32, offset: u32, buf: &mut [u8]) -> Result<(), Error> {
            if self.fail_reads.get() > 0 {
                self.fail_reads.set(self.fail_reads.get() - 1);
                return Err(Error::Io);
            }
            self.blocks.borrow_mut().read(block, offset, buf)
        }

        fn write(&mut self, block: u32, offset: u32, data: &[u8]) -> Result<(), Error> {
            self.blocks.borrow_mut().write(block, offset, data)
        }

        fn erase(&mut self, block: u32) -> Result<(), Error> {
            self.blocks.borrow_mut().erase(block)
        }
    }

    #[test]
    fn blank_storage_is_formatted() {
        let storage = RamStorage::new(BLOCK_BYTES, 64);
        let (fs, mounted) = files::mount_or_format(storage, files::config(64)).unwrap();
        assert_eq!(mounted, Mounted::Formatted);
        assert!(fs.exists("/rec"));
        let fs = remount(fs, 64);
        assert!(fs.exists("/rec"));
    }

    #[test]
    fn save_then_load() {
        let fs = fresh(128);
        let data = clip(1, FIVE_SECONDS);
        assert!(!files::clip_present(&fs));
        save(&fs, &data);
        assert!(files::clip_present(&fs));
        assert_eq!(
            files::load_clip(&fs, 8_000, MAX_BYTES),
            Err(LoadError::Unreadable)
        );
        assert_eq!(
            files::load_clip(&fs, RATE, 1_000),
            Err(LoadError::Unreadable)
        );
        assert_eq!(files::load_clip(&fs, RATE, MAX_BYTES), Ok(data));
    }

    #[test]
    fn save_replaces_previous() {
        let fs = fresh(256);
        save(&fs, &clip(1, FIVE_SECONDS));
        let second = clip(2, FIVE_SECONDS);
        save(&fs, &second);
        assert_eq!(files::load_clip(&fs, RATE, MAX_BYTES), Ok(second));
    }

    #[test]
    fn missing_file_is_missing() {
        let fs = fresh(64);
        assert_eq!(
            files::load_clip(&fs, RATE, MAX_BYTES),
            Err(LoadError::Missing)
        );
    }

    #[test]
    fn corrupted_file_is_unreadable() {
        // In-place writes copy the blocks after the change, so the storage needs room for two copies.
        let fs = fresh(256);
        let data = clip(1, FIVE_SECONDS);
        save(&fs, &data);
        // File offset 100 is data byte 80, since the header takes the first 20 bytes.
        let file = fs.open(CLIP_PATH, OpenFlags::WRITE).unwrap();
        file.seek(SeekFrom::Start(100)).unwrap();
        file.write(&[data[80] ^ 0xFF]).unwrap();
        file.close().unwrap();
        assert_eq!(
            files::load_clip(&fs, RATE, MAX_BYTES),
            Err(LoadError::Unreadable)
        );
    }

    #[test]
    fn interrupted_save_keeps_previous() {
        let fs = fresh(256);
        let previous = clip(1, FIVE_SECONDS);
        save(&fs, &previous);
        interrupted_save(&fs, &clip(2, FIVE_SECONDS));
        let fs = remount(fs, 256);
        assert_eq!(files::load_clip(&fs, RATE, MAX_BYTES), Ok(previous));
    }

    #[test]
    fn leftover_temp_is_replaced() {
        let fs = fresh(256);
        save(&fs, &clip(1, FIVE_SECONDS));
        interrupted_save(&fs, &clip(2, FIVE_SECONDS));
        let fs = remount(fs, 256);
        let newest = clip(3, FIVE_SECONDS);
        save(&fs, &newest);
        assert_eq!(files::load_clip(&fs, RATE, MAX_BYTES), Ok(newest));
    }

    #[test]
    fn usage_grows_after_save() {
        let fs = fresh(256);
        let (used_before, free_before) = files::usage(&fs, 256).unwrap();
        save(&fs, &clip(1, FIVE_SECONDS));
        let (used_after, free_after) = files::usage(&fs, 256).unwrap();
        assert!(used_after > used_before);
        assert!(free_after < free_before);
        assert_eq!(used_after + free_after, 256 * BLOCK_BYTES / 1024);
    }

    #[test]
    fn read_error_does_not_format() {
        let storage = Shared {
            blocks: Rc::new(RefCell::new(RamStorage::new(BLOCK_BYTES, 256))),
            fail_reads: Rc::new(Cell::new(0)),
        };
        let (fs, _) = files::mount_or_format(storage.clone(), files::config(256)).unwrap();
        let data = clip(1, 4096);
        save(&fs, &data);
        fs.unmount().unwrap();
        // Only the first read of the next mount fails, so a format would succeed.
        storage.fail_reads.set(1);
        assert_eq!(
            files::mount_or_format(storage.clone(), files::config(256)).err(),
            Some(Error::Io)
        );
        let (fs, mounted) = files::mount_or_format(storage, files::config(256)).unwrap();
        assert_eq!(mounted, Mounted::Fresh);
        assert_eq!(files::load_clip(&fs, RATE, MAX_BYTES), Ok(data));
    }
}
