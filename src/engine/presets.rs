//! Printer, process and filament profiles.
//!
//! The command line of Bambu Studio reads a profile file literally: it ignores `inherits`
//! and `include` and silently fills the gaps with factory defaults (a 200 mm bed, for
//! example). So every profile is put together here before it is handed over.

use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

pub type Values = Map<String, Value>;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PresetType {
    Machine,
    Process,
    Filament,
}

impl PresetType {
    pub fn dir(self) -> &'static str {
        match self {
            Self::Machine => "machine",
            Self::Process => "process",
            Self::Filament => "filament",
        }
    }
}

/// Keys that describe the file, not the printer.
const META: [&str; 9] =
    ["inherits", "include", "instantiation", "name", "type", "from", "setting_id", "description", "url"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Origin {
    System,
    /// Made in Bambu Studio; read only for this program.
    Studio,
    /// Made in this program.
    Own,
}

#[derive(Debug)]
struct Entry {
    path: PathBuf,
    origin: Origin,
    raw: OnceLock<Option<Arc<Values>>>,
}

impl Entry {
    fn new(path: PathBuf, origin: Origin) -> Self {
        Self { path, origin, raw: Default::default() }
    }
    fn raw(&self) -> Option<Arc<Values>> {
        self.raw.get_or_init(|| read_json(&self.path).map(Arc::new)).clone()
    }
}

/// Reads many profiles at once. There are thousands of small files, and on the first start
/// the virus scanner looks at each of them.
fn read_all<'a>(entries: impl Iterator<Item = &'a Entry>) {
    let list: Vec<&Entry> = entries.filter(|e| e.raw.get().is_none()).collect();
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 16).min(list.len() / 16 + 1);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(e) = list.get(next.fetch_add(1, Ordering::Relaxed)) {
                    e.raw();
                }
            });
        }
    });
}

type Index = HashMap<String, Entry>;

#[derive(Default, Debug)]
struct Vendor {
    name: String,
    index: HashMap<PresetType, Index>,
    models: Index,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Printer {
    pub preset: String,
    pub model: String,
    pub nozzle: String,
    pub user: bool,
}

#[derive(Debug)]
pub struct Store {
    vendors: Vec<Vendor>,
    user: HashMap<PresetType, BTreeMap<String, Entry>>,
    own_dir: PathBuf,
    pub printers: Vec<Printer>,
    flat: RefCell<HashMap<(PresetType, String, String), Rc<Values>>>,
}

fn read_json(path: &Path) -> Option<Values> {
    let text = fs::read_to_string(path).ok()?;
    match serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

fn text<'a>(v: &'a Values, key: &str) -> &'a str {
    match v.get(key) {
        Some(Value::String(s)) => s,
        Some(Value::Array(a)) => a.first().and_then(Value::as_str).unwrap_or(""),
        _ => "",
    }
}

fn version(index: &Values) -> Vec<u32> {
    text(index, "version").split('.').filter_map(|p| p.parse().ok()).collect()
}

/// Shortens "0.20mm Standard @BBL A1" to the part that tells profiles apart.
pub fn short_name(name: &str) -> &str {
    name.split(" @").next().unwrap_or(name).trim()
}

impl Store {
    /// `resources`: the profile folder of the installation. `data`: %APPDATA%\BambuStudio,
    /// which holds online profile updates and the user's own profiles.
    pub fn load(resources: &Path, data: Option<&Path>, own_dir: &Path) -> Self {
        let mut found: BTreeMap<String, (Vec<u32>, PathBuf)> = BTreeMap::new();
        let dirs = [Some(resources.to_path_buf()), data.map(|d| d.join("system"))];
        for dir in dirs.into_iter().flatten() {
            for file in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = file.path();
                if path.extension().is_none_or(|e| e != "json") {
                    continue;
                }
                let Some(index) = read_json(&path).filter(|i| i.contains_key("machine_model_list")) else { continue };
                let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                let v = version(&index);
                // an update replaces the installed profiles only when it really is newer
                if found.get(&name).is_none_or(|(old, _)| v > *old) && dir.join(&name).is_dir() {
                    found.insert(name, (v, path));
                }
            }
        }
        let mut vendors: Vec<Vendor> = found
            .into_iter()
            .map(|(name, (_, path))| {
                let index = read_json(&path).unwrap_or_default();
                let base = path.with_extension("");
                let list = |key: &str| -> Index {
                    let entries = index.get(key).and_then(Value::as_array).into_iter().flatten();
                    entries
                        .filter_map(|e| {
                            let e = e.as_object()?;
                            let path = base.join(text(e, "sub_path"));
                            Some((text(e, "name").to_string(), Entry::new(path, Origin::System)))
                        })
                        .collect()
                };
                Vendor {
                    name,
                    index: HashMap::from([
                        (PresetType::Machine, list("machine_list")),
                        (PresetType::Process, list("process_list")),
                        (PresetType::Filament, list("filament_list")),
                    ]),
                    models: list("machine_model_list"),
                }
            })
            .collect();
        // Bambu Lab first, the others by name
        vendors.sort_by_key(|v| (v.name != "BBL", v.name.clone()));

        let mut store = Self {
            vendors,
            user: HashMap::new(),
            own_dir: own_dir.to_path_buf(),
            printers: Vec::new(),
            flat: Default::default(),
        };
        store.scan_user(data);
        store.list_printers();
        store
    }

    fn scan_user(&mut self, data: Option<&Path>) {
        for ty in [PresetType::Machine, PresetType::Process, PresetType::Filament] {
            let mut map = BTreeMap::new();
            let mut scan = |dir: &Path, origin: Origin| {
                for sub in [dir.to_path_buf(), dir.join("base")] {
                    for f in fs::read_dir(sub).into_iter().flatten().flatten() {
                        let path = f.path();
                        if path.extension().is_some_and(|e| e == "json") {
                            let name = read_json(&path).map(|v| text(&v, "name").to_string()).unwrap_or_default();
                            if !name.is_empty() {
                                map.insert(name, Entry::new(path, origin));
                            }
                        }
                    }
                }
            };
            for account in data.and_then(|d| fs::read_dir(d.join("user")).ok()).into_iter().flatten().flatten() {
                scan(&account.path().join(ty.dir()), Origin::Studio);
            }
            scan(&self.own_dir.join(ty.dir()), Origin::Own);
            self.user.insert(ty, map);
        }
    }

    fn list_printers(&mut self) {
        read_all(self.vendors.iter().flat_map(|v| v.index[&PresetType::Machine].values()));
        let mut out = Vec::new();
        for v in &self.vendors {
            let mut list: Vec<Printer> = v.index[&PresetType::Machine]
                .iter()
                .filter_map(|(name, e)| {
                    let raw = e.raw()?;
                    if text(&raw, "instantiation") != "true" {
                        return None;
                    }
                    let model = text(&raw, "printer_model");
                    let nozzle = match text(&raw, "printer_variant") {
                        "" => text(&raw, "nozzle_diameter"),
                        v => v,
                    };
                    (!model.is_empty()).then(|| Printer {
                        preset: name.clone(),
                        model: model.into(),
                        nozzle: nozzle.into(),
                        user: false,
                    })
                })
                .collect();
            list.sort_by(|a, b| (&a.model, &a.nozzle).cmp(&(&b.model, &b.nozzle)));
            out.extend(list);
        }
        for name in self.user[&PresetType::Machine].keys() {
            let nozzle = self.flatten(PresetType::Machine, name, name).map(|v| text(&v, "nozzle_diameter").to_string());
            if let Some(nozzle) = nozzle {
                out.push(Printer { preset: name.clone(), model: name.clone(), nozzle, user: true });
            }
        }
        self.printers = out;
    }

    /// The vendor whose profiles belong to a printer.
    fn vendor_of(&self, printer: &str) -> Option<&Vendor> {
        let system = self.system_parent(PresetType::Machine, printer);
        self.vendors.iter().find(|v| v.index[&PresetType::Machine].contains_key(&system))
    }

    fn entry(&self, ty: PresetType, name: &str, printer: &str) -> Option<&Entry> {
        if let Some(e) = self.user.get(&ty).and_then(|m| m.get(name)) {
            return Some(e);
        }
        // generic filament names exist at several vendors, so ask the printer's vendor first
        let own = if ty == PresetType::Machine { None } else { self.vendor_of(printer) };
        own.into_iter().chain(&self.vendors).find_map(|v| v.index[&ty].get(name))
    }

    pub fn origin(&self, ty: PresetType, name: &str) -> Option<Origin> {
        self.entry(ty, name, "").map(|e| e.origin)
    }

    /// The system profile a user profile is based on (itself for system profiles).
    pub fn system_parent(&self, ty: PresetType, name: &str) -> String {
        let mut cur = name.to_string();
        for _ in 0..20 {
            let Some(raw) = self.user.get(&ty).and_then(|m| m.get(&cur)).and_then(Entry::raw) else { break };
            match text(&raw, "inherits") {
                "" => break,
                p => cur = p.to_string(),
            }
        }
        cur
    }

    /// The complete profile: base, then included files, then its own values.
    pub fn flatten(&self, ty: PresetType, name: &str, printer: &str) -> Option<Rc<Values>> {
        let key = (ty, name.to_string(), printer.to_string());
        if let Some(v) = self.flat.borrow().get(&key) {
            return Some(v.clone());
        }
        let v = Rc::new(self.resolve(ty, name, printer, 0)?);
        self.flat.borrow_mut().insert(key, v.clone());
        Some(v)
    }

    fn resolve(&self, ty: PresetType, name: &str, printer: &str, depth: u8) -> Option<Values> {
        if depth > 20 {
            return None; // profiles that inherit in a circle
        }
        let raw = self.entry(ty, name, printer)?.raw()?;
        let mut out = match text(&raw, "inherits") {
            "" => Values::new(),
            parent => self.resolve(ty, parent, printer, depth + 1)?,
        };
        if let Some(Value::Array(list)) = raw.get("include") {
            for inc in list.iter().filter_map(Value::as_str) {
                // Bambu Studio also carries on when an included file is missing
                out.extend(self.resolve(ty, inc, printer, depth + 1).unwrap_or_default());
            }
        }
        // the id of the base profile must not survive in a filament that has its own
        out.extend(raw.iter().filter(|(k, _)| !META.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())));
        Some(out)
    }

    /// One value of a profile without putting the whole profile together.
    fn lookup(&self, ty: PresetType, name: &str, printer: &str, key: &str, depth: u8) -> Option<Value> {
        let raw = self.entry(ty, name, printer)?.raw()?;
        if let Some(v) = raw.get(key) {
            return Some(v.clone());
        }
        match text(&raw, "inherits") {
            "" => None,
            _ if depth > 20 => None,
            parent => self.lookup(ty, parent, printer, key, depth + 1),
        }
    }

    fn fits(&self, ty: PresetType, name: &str, printer: &str, system_printer: &str) -> bool {
        match self.lookup(ty, name, printer, "compatible_printers", 0) {
            Some(Value::Array(a)) if !a.is_empty() => {
                a.iter().filter_map(Value::as_str).any(|p| p == system_printer || p == printer)
            }
            _ => true,
        }
    }

    /// Names of all profiles usable on a printer, own profiles first.
    pub fn compatible(&self, ty: PresetType, printer: &str) -> Vec<String> {
        read_all(self.vendor_of(printer).into_iter().flat_map(|v| v.index[&ty].values()));
        let on = self.system_parent(PresetType::Machine, printer);
        let mut own: Vec<String> =
            self.user.get(&ty).into_iter().flatten().map(|(n, _)| n.clone()).filter(|n| self.fits(ty, n, printer, &on)).collect();
        own.sort();
        let mut system: Vec<String> = match self.vendor_of(printer) {
            None => Vec::new(),
            Some(v) => v.index[&ty]
                .iter()
                .filter(|(_, e)| e.raw().is_some_and(|r| text(&r, "instantiation") == "true"))
                .map(|(n, _)| n.clone())
                .filter(|n| self.fits(ty, n, printer, &on))
                .collect(),
        };
        system.sort();
        own.extend(system);
        own
    }

    /// Build plates a printer supports (internal names) and the one it comes with.
    pub fn plate_types(&self, printer: &str) -> (Vec<String>, String) {
        let all = super::options::def("curr_bed_type").map(|d| &d.choices[..]).unwrap_or_default();
        let model = self
            .flatten(PresetType::Machine, printer, printer)
            .and_then(|m| self.vendor_of(printer)?.models.get(text(&m, "printer_model"))?.raw());
        let get = |k: &str| model.as_ref().map(|m| text(m, k).to_string()).unwrap_or_default();
        let (banned, default) = (get("not_support_bed_type"), get("default_bed_type"));
        let list: Vec<String> =
            all.iter().map(|c| c.value.clone()).filter(|v| !banned.split(';').any(|b| b.trim() == v)).collect();
        let default = if list.contains(&default) { default } else { list.first().cloned().unwrap_or_default() };
        (list, default)
    }

    /// Width, depth and height of the printable space in mm.
    pub fn printable_space(&self, printer: &str) -> Option<[f64; 3]> {
        let m = self.flatten(PresetType::Machine, printer, printer)?;
        let points = super::options::elements(m.get("printable_area")?);
        let max = |i: usize| points.iter().filter_map(|p| p.split('x').nth(i)?.parse::<f64>().ok()).fold(0.0, f64::max);
        Some([max(0), max(1), text(&m, "printable_height").parse().ok()?])
    }

    pub fn setting_id(&self, ty: PresetType, name: &str, printer: &str) -> Option<String> {
        let raw = self.entry(ty, name, printer)?.raw()?;
        Some(text(&raw, "setting_id").to_string()).filter(|s| !s.is_empty())
    }

    /// The profile a printer suggests, or the first compatible one.
    pub fn default_for(&self, ty: PresetType, printer: &str) -> Option<String> {
        let key = match ty {
            PresetType::Process => "default_print_profile",
            _ => "default_filament_profile",
        };
        let wanted = self.flatten(PresetType::Machine, printer, printer).map(|m| text(&m, key).to_string());
        let list = self.compatible(ty, printer);
        wanted.filter(|w| list.contains(w)).or_else(|| list.into_iter().next())
    }

    /// Saves changes as an own profile that inherits from the system profile.
    pub fn save_own(
        &mut self,
        ty: PresetType,
        new_name: &str,
        based_on: &str,
        printer: &str,
        changes: &Values,
    ) -> std::io::Result<()> {
        let parent = self.system_parent(ty, based_on);
        let mut out = Values::new();
        for (k, v) in [("type", ty.dir()), ("name", new_name), ("from", "User"), ("inherits", &parent)] {
            out.insert(k.into(), v.into());
        }
        // keep what the previous own profile already changed
        let base = self.resolve(ty, &parent, printer, 0).unwrap_or_default();
        for (k, v) in self.resolve(ty, based_on, printer, 0).unwrap_or_default() {
            if base.get(&k) != Some(&v) {
                out.insert(k, v);
            }
        }
        out.extend(changes.clone());
        let dir = self.own_dir.join(ty.dir());
        fs::create_dir_all(&dir)?;
        // Replacing keeps the file. A new name gets a file of its own, even if it only differs
        // from another one by characters a file name cannot hold, or by upper and lower case.
        let old = self.user.get(&ty).and_then(|m| m.get(new_name)).filter(|e| e.origin == Origin::Own).map(|e| e.path.clone());
        let path = old.unwrap_or_else(|| super::thingiverse::api::unique_path(&dir, &format!("{}.json", file_name(new_name))));
        super::write_whole(&path, serde_json::to_string_pretty(&out)?)?;
        self.user.entry(ty).or_default().insert(new_name.into(), Entry::new(path, Origin::Own));
        self.flat.borrow_mut().clear();
        self.list_printers();
        Ok(())
    }

    /// Deletes a profile made in this program.
    pub fn delete_own(&mut self, ty: PresetType, name: &str) -> std::io::Result<()> {
        let map = self.user.entry(ty).or_default();
        if let Some(e) = map.get(name).filter(|e| e.origin == Origin::Own) {
            fs::remove_file(&e.path)?;
            map.remove(name);
            self.flat.borrow_mut().clear();
            self.list_printers();
        }
        Ok(())
    }
}

/// A name that is safe as a Windows file name.
pub fn file_name(name: &str) -> String {
    let s: String =
        name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).take(100).collect();
    // Windows drops dots and spaces at the end, so the file would get another name
    let s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() {
        "_".into()
    } else if is_device_name(&s) {
        format!("_{s}")
    } else {
        s
    }
}

/// Windows opens a device instead of a file for these names, whatever the extension.
pub fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_safe_on_windows() {
        assert_eq!(file_name("PLA: rot/blau"), "PLA_ rot_blau");
        assert_eq!(file_name("con"), "_con");
        assert_eq!(file_name("NUL.gcode"), "_NUL.gcode");
        assert_eq!(file_name("com1"), "_com1");
        assert_eq!(file_name("Console"), "Console");
        assert_eq!(file_name("Druck. . "), "Druck");
        assert_eq!(file_name(" .. "), "_");
    }

    #[test]
    fn own_profiles_with_similar_names_get_files_of_their_own() {
        let dir = std::env::temp_dir().join(format!("bambu-access-presets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut store = Store::load(&dir.join("none"), None, &dir);
        let changes = Values::from_iter([("layer_height".to_string(), Value::from("0.1"))]);
        for name in ["Mein PLA", "mein pla", "Mein/PLA", "Mein_PLA"] {
            store.save_own(PresetType::Filament, name, "x", "", &changes).unwrap();
        }
        // saving under the same name again replaces the file
        store.save_own(PresetType::Filament, "Mein PLA", "x", "", &changes).unwrap();
        assert_eq!(fs::read_dir(dir.join("filament")).unwrap().count(), 4);
        let reloaded = Store::load(&dir.join("none"), None, &dir);
        assert_eq!(reloaded.user[&PresetType::Filament].len(), 4);
        fs::remove_dir_all(dir).unwrap();
    }
}
