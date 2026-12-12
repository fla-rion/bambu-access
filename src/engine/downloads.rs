//! Notices models that arrive in a folder, such as the download folder of the browser.

use super::project::MODEL_TYPES;
use super::thingiverse::api::{safe_file_name, unique_path};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Most that is unpacked from one archive, so that a broken one cannot fill the disk.
const LIMIT: u64 = 4 << 30;

type Stamp = (u64, Option<SystemTime>);

#[derive(Debug, Clone, PartialEq)]
pub struct Download {
    pub path: PathBuf,
    /// Number of models in a ZIP archive, 0 for a model file.
    pub zipped: usize,
}

pub struct Watch {
    dir: PathBuf,
    /// Files that were there at the start.
    old: HashMap<PathBuf, Stamp>,
    /// State at the last look. A file is complete once it stays the same.
    last: HashMap<PathBuf, Stamp>,
    /// Already reported, with the size. Browsers touch the time again afterwards.
    reported: HashMap<PathBuf, u64>,
}

impl Watch {
    /// Everything in the folder now counts as old.
    pub fn new(dir: &Path) -> io::Result<Self> {
        Ok(Self { dir: dir.into(), old: list(dir)?, last: HashMap::new(), reported: HashMap::new() })
    }

    /// Downloads completed since the last call. Call it about once a second.
    pub fn scan(&mut self) -> Vec<Download> {
        let Ok(now) = list(&self.dir) else { return Vec::new() };
        let mut out = Vec::new();
        for (path, stamp) in &now {
            // Firefox creates an empty file with the final name first
            let new = stamp.0 > 0 && self.old.get(path) != Some(stamp) && self.reported.get(path) != Some(&stamp.0);
            if !new || self.last.get(path) != Some(stamp) || File::open(path).is_err() {
                continue;
            }
            let zipped = if extension(path) == "zip" {
                // not readable yet: look again next time
                let Some(n) = models_in_zip(path) else { continue };
                n
            } else {
                0
            };
            self.reported.insert(path.clone(), stamp.0);
            if zipped > 0 || extension(path) != "zip" {
                out.push(Download { path: path.clone(), zipped });
            }
        }
        self.last = now;
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }
}

fn extension(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn list(dir: &Path) -> io::Result<HashMap<PathBuf, Stamp>> {
    let wanted = |p: &Path| {
        let ext = extension(p);
        ext == "zip" || MODEL_TYPES.contains(&ext.as_str())
    };
    let files = fs::read_dir(dir)?.flatten().filter(|e| wanted(&e.path()));
    // asks for the state by path: the folder listing of Windows may be out of date
    Ok(files.filter_map(|e| fs::metadata(e.path()).ok().filter(|m| m.is_file()).map(|m| (e.path(), (m.len(), m.modified().ok())))).collect())
}

/// Name of a model in an archive without its folders, `None` for anything else.
fn model_name(entry: &str) -> Option<String> {
    let name = entry.rsplit(['/', '\\']).next()?;
    // "._name" holds file attributes of macOS
    (!name.starts_with("._") && MODEL_TYPES.contains(&extension(Path::new(name)).as_str())).then(|| safe_file_name(name))
}

fn models_in_zip(path: &Path) -> Option<usize> {
    let zip = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
    Some(zip.file_names().filter(|n| model_name(n).is_some()).count())
}

/// Unpacks the models of an archive into a new folder in `dir`.
pub fn unpack(path: &Path, dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut zip = zip::ZipArchive::new(File::open(path)?).map_err(io::Error::other)?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let target = unique_path(dir, &safe_file_name(&stem));
    fs::create_dir_all(&target)?;
    let mut left = LIMIT;
    let mut all = || {
        let mut out = Vec::new();
        for i in 0..zip.len() {
            let entry = zip.by_index(i).map_err(io::Error::other)?;
            let Some(name) = model_name(entry.name()) else { continue };
            let file = unique_path(&target, &name);
            left -= io::copy(&mut entry.take(left), &mut File::create(&file)?)?;
            if left == 0 {
                return Err(io::Error::other("ZIP > 4 GB"));
            }
            out.push(file);
        }
        Ok(out)
    };
    let result = all();
    if result.is_err() {
        // holds nothing but the incomplete files from above
        let _ = fs::remove_dir_all(&target);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bambu-access-downloads-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn zip_file(path: &Path, entries: &[&str]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for e in entries {
            zip.start_file(*e, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(e.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn only_complete_new_models_are_reported() {
        let dir = folder("watch");
        fs::write(dir.join("old.stl"), "old").unwrap();
        let mut w = Watch::new(&dir).unwrap();
        fs::write(dir.join("new.STL"), "").unwrap();
        fs::write(dir.join("text.txt"), "x").unwrap();
        fs::write(dir.join("other.stl.crdownload"), "x").unwrap();
        assert!(w.scan().is_empty());
        assert!(w.scan().is_empty(), "empty placeholder");
        fs::write(dir.join("new.STL"), "half").unwrap();
        assert!(w.scan().is_empty(), "just changed");
        fs::write(dir.join("new.STL"), "complete").unwrap();
        assert!(w.scan().is_empty(), "still growing");
        assert_eq!(w.scan(), [Download { path: dir.join("new.STL"), zipped: 0 }]);
        assert!(w.scan().is_empty(), "only once");
        fs::write(dir.join("old.stl"), "replaced").unwrap();
        w.scan();
        assert_eq!(w.scan().len(), 1, "an overwritten file is new");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn archives_give_their_models_only() {
        let dir = folder("zip");
        let mut w = Watch::new(&dir).unwrap();
        zip_file(&dir.join("photos.zip"), &["a.jpg"]);
        fs::write(dir.join("broken.zip"), "PK").unwrap();
        let path = dir.join("benchy.zip");
        zip_file(&path, &["files/a.stl", "more/a.stl", "../../evil.stl", "__MACOSX/._a.stl", "readme.txt"]);
        w.scan();
        assert_eq!(w.scan(), [Download { path: path.clone(), zipped: 3 }]);

        let out = dir.join("out");
        let files = unpack(&path, &out).unwrap();
        let names: Vec<_> = files.iter().map(|f| f.strip_prefix(&out).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(names, ["benchy/a.stl", "benchy/a (2).stl", "benchy/evil.stl"]);
        assert_eq!(fs::read_to_string(&files[0]).unwrap(), "files/a.stl");
        assert!(unpack(&path, &out).unwrap()[0].starts_with(out.join("benchy (2)")));
        assert!(unpack(&dir.join("broken.zip"), &out).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
