//! Writes one PPM image per screen of the badge in the folder given as argument.

#[path = "../tests/common/mod.rs"]
mod common;

use std::{env, fs, io::Write, path::PathBuf};

use common::{SCREENS, SIZE, Texts, show};

fn main() -> std::io::Result<()> {
    let folder = PathBuf::from(env::args_os().nth(1).expect("a folder"));
    fs::create_dir_all(&folder)?;
    for name in SCREENS {
        let pixels = show(name, &Texts::mockup()).pixels();
        let mut file = fs::File::create(folder.join(name).with_extension("ppm"))?;
        writeln!(file, "P6 {SIZE} {SIZE} 255")?;
        file.write_all(pixels.as_flattened())?;
    }
    Ok(())
}
