//! Whether what was saved is all there: losing power can leave files empty or cut short.

use std::path::Path;
use std::{fs, io};

const FILE: &str = "sizes";
const END: &str = "end";

pub fn seal(dir: &Path) -> io::Result<()> {
    let mut text = String::new();
    for file in fs::read_dir(dir)? {
        let file = file?;
        text += &format!("{}\t{}\n", file.metadata()?.len(), file.file_name().to_string_lossy());
    }
    fs::write(dir.join(FILE), text + END)
}

pub fn is_whole(dir: &Path) -> bool {
    let Ok(text) = fs::read_to_string(dir.join(FILE)) else { return false };
    let same = |line: &str| {
        let (size, name) = line.split_once('\t')?;
        Some(fs::metadata(dir.join(name)).ok()?.len().to_string() == size)
    };
    text.strip_suffix(END).is_some_and(|files| files.lines().all(|line| same(line) == Some(true)))
}
