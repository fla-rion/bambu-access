//! Everything that works without a window: profiles, models, slicing, results.

pub mod cloud;
#[cfg(windows)]
pub mod cloud_agent;
pub mod config;
pub mod downloads;
pub mod i18n;
pub mod job;
pub mod mesh;
pub mod options;
pub mod presets;
pub mod project;
pub mod report;
#[cfg(windows)]
pub mod step;
pub mod printables;
pub mod thingiverse;
pub mod studio;
pub mod threemf;
pub mod update;

use std::io::Write;
use std::path::{Path, PathBuf};

/// Writes a file so that it is either complete or unchanged afterwards: a crash or a full
/// drive halfway through must not leave half a settings file or project behind.
pub fn write_whole(path: &Path, data: impl AsRef<[u8]>) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let written = std::fs::File::create(&tmp).and_then(|mut f| {
        f.write_all(data.as_ref())?;
        f.sync_all()
    });
    // rename replaces the old file in one step, on Windows as well
    let result = written.and_then(|_| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn whole_files_replace_old_ones() {
        let path = std::env::temp_dir().join(format!("bambu-access-whole-{}.json", std::process::id()));
        super::write_whole(&path, "old").unwrap();
        super::write_whole(&path, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        assert!(!std::path::Path::new(&tmp).exists());
        std::fs::remove_file(path).unwrap();
    }
}
