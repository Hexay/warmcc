//! Whether what was saved is all there: losing power can leave files empty, cut short, or full of zeros.

use crate::warm::hash;
use std::path::Path;
use std::{fs, io};

const FILE: &str = "sizes";
const END: &str = "end";

/// Its size, and what is in it unless it is so large that reading it would take long. Clang checks those itself.
fn stamp(file: &Path) -> io::Result<String> {
    const LARGE: u64 = 1 << 20;
    let size = fs::metadata(file)?.len();
    Ok(if size > LARGE { size.to_string() } else { hash(&[&fs::read(file)?]) })
}

pub fn seal(dir: &Path) -> io::Result<()> {
    let mut text = String::new();
    for file in fs::read_dir(dir)? {
        let file = file?;
        text += &format!("{}\t{}\n", stamp(&file.path())?, file.file_name().to_string_lossy());
    }
    fs::write(dir.join(FILE), text + END)
}

pub fn is_whole(dir: &Path) -> bool {
    let Ok(text) = fs::read_to_string(dir.join(FILE)) else { return false };
    let same = |line: &str| {
        let (saved, name) = line.split_once('\t')?;
        Some(stamp(&dir.join(name)).ok()? == saved)
    };
    text.strip_suffix(END).is_some_and(|files| files.lines().all(|line| same(line) == Some(true)))
}
