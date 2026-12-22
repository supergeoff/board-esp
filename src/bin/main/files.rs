//! Littlefs layer of the saved clip: mounting (a blank partition is formatted), a clip written in
//! chunks under a temporary name and then renamed, its reading through the checks of
//! `persist_logic`, and the usage figures of the status line.
//!
//! This file uses `alloc`, `littlefs_rust` and `crate::persist_logic` only, so the host crate in
//! `host-tests/files` runs its tests on `RamStorage`.

use alloc::vec;
use alloc::vec::Vec;

use littlefs_rust::{Config, Error, File, Filesystem, OpenFlags, Storage};

use crate::persist_logic::{ClipCheck, HEADER_BYTES, check_clip, encode_header};

/// Size of an erasable block, in bytes. The storage partition is made of blocks of this size.
pub const BLOCK_BYTES: u32 = 4096;

/// Most bytes of clip data written in one step, before the caller gives the executor a turn.
pub const CHUNK_BYTES: usize = 4096;

/// Directory of the saved clip.
const REC_DIR: &str = "/rec";

/// Saved clip, once it is complete.
const CLIP_PATH: &str = "/rec/last.pcm";

/// Clip being written. It is renamed to `CLIP_PATH` when complete.
const TEMP_PATH: &str = "/rec/last.tmp";

/// Littlefs settings of `esp_littlefs` for a storage of `block_count` blocks of `BLOCK_BYTES`.
pub fn config(block_count: u32) -> Config {
    let mut config = Config::new(BLOCK_BYTES, block_count);
    config.read_size = 128;
    config.prog_size = 128;
    config.cache_size = 512;
    config.lookahead_size = 128;
    config.block_cycles = 512;
    config
}

/// How `mount_or_format` found the storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mounted {
    /// The storage already held a filesystem.
    Fresh,
    /// The storage held no filesystem, so it was formatted.
    Formatted,
}

/// Mounts the filesystem of `storage`, and creates `/rec` when it is missing. A storage that holds
/// no filesystem (`Corrupt` at mount) is formatted and mounted again. Any other error leaves the
/// storage as it is, so that a read failure never erases a saved clip.
pub fn mount_or_format<S: Storage>(
    mut storage: S,
    config: Config,
) -> Result<(Filesystem<S>, Mounted), Error> {
    let (fs, mounted) = match Filesystem::mount(storage, copy_config(&config)) {
        Ok(fs) => (fs, Mounted::Fresh),
        Err((Error::Corrupt, blank)) => {
            storage = blank;
            Filesystem::format(&mut storage, &config)?;
            let fs =
                Filesystem::mount(storage, copy_config(&config)).map_err(|(error, _)| error)?;
            (fs, Mounted::Formatted)
        }
        Err((error, _)) => return Err(error),
    };
    ensure_dir(&fs, REC_DIR)?;
    Ok((fs, mounted))
}

/// Copies `config`, which is not `Clone`. A mount consumes its configuration, and the format that
/// follows a failed mount needs it again.
fn copy_config(config: &Config) -> Config {
    Config {
        block_size: config.block_size,
        block_count: config.block_count,
        read_size: config.read_size,
        prog_size: config.prog_size,
        block_cycles: config.block_cycles,
        cache_size: config.cache_size,
        lookahead_size: config.lookahead_size,
        name_max: config.name_max,
        file_max: config.file_max,
        attr_max: config.attr_max,
    }
}

/// Creates the directory `path`, unless it exists already.
fn ensure_dir<S: Storage>(fs: &Filesystem<S>, path: &str) -> Result<(), Error> {
    match fs.mkdir(path) {
        Ok(()) | Err(Error::Exists) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Writes a clip in chunks: the header, then the data, to `TEMP_PATH`. `finish` renames it to
/// `CLIP_PATH`, so an interrupted save leaves the previous clip in place. Each step reopens the
/// temporary file in append mode, so no file handle waits between two steps.
pub struct ClipWriter {
    /// Bytes of clip data written so far.
    written: usize,
    /// Bytes of clip data in the whole clip.
    total: usize,
}

impl ClipWriter {
    /// Starts a clip of `data` at `rate`: creates the temporary file and writes its header.
    pub fn begin<S: Storage>(fs: &Filesystem<S>, rate: u32, data: &[u8]) -> Result<Self, Error> {
        if data.is_empty() {
            return Err(Error::Invalid);
        }
        let file = fs.open(
            TEMP_PATH,
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNC,
        )?;
        write_all(&file, &encode_header(rate, data))?;
        file.close()?;
        Ok(Self {
            written: 0,
            total: data.len(),
        })
    }

    /// Writes the next chunk of `data`, at most `CHUNK_BYTES`. Gives `true` once all of `data` is
    /// written. `data` must be the clip given to `begin`.
    pub fn step<S: Storage>(&mut self, fs: &Filesystem<S>, data: &[u8]) -> Result<bool, Error> {
        if self.written < self.total {
            let end = (self.written + CHUNK_BYTES).min(self.total);
            let chunk = data.get(self.written..end).ok_or(Error::Invalid)?;
            let file = fs.open(TEMP_PATH, OpenFlags::WRITE | OpenFlags::APPEND)?;
            write_all(&file, chunk)?;
            file.close()?;
            self.written = end;
        }
        Ok(self.written == self.total)
    }

    /// Renames the temporary file to the clip. Fails when `step` has not written all of the data.
    pub fn finish<S: Storage>(self, fs: &Filesystem<S>) -> Result<(), Error> {
        if self.written != self.total {
            return Err(Error::Invalid);
        }
        fs.rename(TEMP_PATH, CLIP_PATH)
    }
}

/// Writes all of `data` at the position of `file`.
fn write_all<S: Storage>(file: &File<'_, S>, mut data: &[u8]) -> Result<(), Error> {
    while !data.is_empty() {
        let written = file.write(data)? as usize;
        if written == 0 {
            return Err(Error::Io);
        }
        data = &data[written..];
    }
    Ok(())
}

/// Why the saved clip cannot be played, as the screen tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// No clip has been saved.
    Missing,
    /// The clip fails a check: header, sample rate, length, size or checksum.
    Unreadable,
    /// The filesystem could not be read.
    Flash,
}

/// Reads the saved clip and checks it for `rate` and at most `max_bytes` of data. Gives the PCM
/// data alone, without the header.
pub fn load_clip<S: Storage>(
    fs: &Filesystem<S>,
    rate: u32,
    max_bytes: usize,
) -> Result<Vec<u8>, LoadError> {
    let file = match fs.open(CLIP_PATH, OpenFlags::READ) {
        Ok(file) => file,
        Err(Error::NoEntry) => return Err(LoadError::Missing),
        Err(_) => return Err(LoadError::Flash),
    };
    let size = file.size() as usize;
    if size > HEADER_BYTES + max_bytes {
        return Err(LoadError::Unreadable);
    }
    let mut bytes = vec![0u8; size];
    read_all(&file, &mut bytes)?;
    if check_clip(&bytes, rate, max_bytes) == ClipCheck::Unreadable {
        return Err(LoadError::Unreadable);
    }
    bytes.drain(..HEADER_BYTES);
    Ok(bytes)
}

/// Reads `buf` in full from the start of `file`.
fn read_all<S: Storage>(file: &File<'_, S>, buf: &mut [u8]) -> Result<(), LoadError> {
    let mut filled = 0;
    while filled < buf.len() {
        let read = file
            .read(&mut buf[filled..])
            .map_err(|_| LoadError::Flash)? as usize;
        if read == 0 {
            return Err(LoadError::Unreadable);
        }
        filled += read;
    }
    Ok(())
}

/// Tells whether a clip file exists. It does not check the clip.
pub fn clip_present<S: Storage>(fs: &Filesystem<S>) -> bool {
    fs.exists(CLIP_PATH)
}

/// Kibibytes in use and kibibytes free, out of `block_count` blocks, from the blocks littlefs uses.
pub fn usage<S: Storage>(fs: &Filesystem<S>, block_count: u32) -> Result<(u32, u32), Error> {
    let used = fs.fs_size()?;
    let free = block_count.saturating_sub(used);
    let kib_per_block = BLOCK_BYTES / 1024;
    Ok((used * kib_per_block, free * kib_per_block))
}
