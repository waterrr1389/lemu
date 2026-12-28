//! What Studio remembers between sessions: small files of text, each for one
//! thing, in the folder where the desktop wants such files.

use std::path::{Path, PathBuf};

/// The folder for the files, if the desktop says where it is.
pub fn folder() -> Option<PathBuf> {
    let var = |name: &str| {
        let path = PathBuf::from(std::env::var_os(name)?);
        path.is_absolute().then_some(path)
    };
    let folder = if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support")
    } else if cfg!(windows) {
        var("APPDATA")?
    } else {
        var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))?
    };
    Some(folder.join("lemu-studio"))
}

pub fn read(folder: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(folder.join(name)).ok()
}

/// Nothing depends on this having worked, so a failure is only told.
pub fn write(folder: &Path, name: &str, text: &str) {
    let written =
        std::fs::create_dir_all(folder).and_then(|()| std::fs::write(folder.join(name), text));
    if let Err(error) = written {
        eprintln!("Cannot keep {name} in {}: {error}", folder.display());
    }
}
