//! Reads STEP files with the CAD library (OpenCASCADE) that Bambu Studio brings along,
//! because its command line refuses them.
//!
//! The library is C++ without a C interface, so its functions are called by their exported
//! names. All of this happens in a second process: if a file, or a future version of the
//! library, makes it crash, this program carries on and says so.

use super::i18n::tr;
use super::job::io_problem;
use super::mesh::Mesh;
use super::studio::{Problem, RunError, Studio, wait};
use crate::trf;
use std::ffi::{CStr, CString, OsStr, OsString, c_char, c_void};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};

/// First argument of the second process.
const FLAG: &str = "--read-step";
/// Assemblies with more bodies than this are joined, or the model list becomes endless.
const MAX_BODIES: usize = 50;
/// How far the triangles may be away from the real surface, in mm, and the angle between them.
const DEFLECTION: f64 = 0.005;
const ANGLE: f64 = 0.35;

const EXIT_UNREADABLE: i32 = 2;
const EXIT_LIBRARY: i32 = 3;

/// Writes every body of a STEP file as STL to `out`.
pub fn convert(studio: &Studio, src: &Path, out: &Path, cancel: &AtomicBool) -> Result<(), RunError> {
    let fail = |text: String| {
        RunError::Failed(Problem::new(tr("Die STEP-Datei kann nicht gelesen werden", "The STEP file cannot be read"), text))
    };
    let name = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let exe = std::env::current_exe().map_err(|e| fail(e.to_string()))?;
    let lib = studio.exe.parent().unwrap_or(Path::new("."));
    let child = Command::new(exe).arg(FLAG).arg(lib).arg(src).arg(out).creation_flags(0x0800_0000).spawn();
    let status = wait(child.map_err(|e| fail(e.to_string()))?, cancel)?;
    let detour = tr(
        "Öffne die Datei in einem CAD-Programm oder in Bambu Studio und speichere sie als STL. Die STL-Datei kannst du hier laden.",
        "Open the file in a CAD program or in Bambu Studio and save it as STL. The STL file can be loaded here.",
    );
    match status.code() {
        Some(0) => Ok(()),
        Some(EXIT_UNREADABLE) => Err(fail(trf!(
            "Die Datei {} ist beschädigt oder enthält keinen Körper.\n\n{}",
            "The file {} is damaged or contains no body.\n\n{}",
            name,
            detour
        ))),
        _ => Err(fail(trf!(
            "Die CAD-Bibliothek von Bambu Studio kommt mit der Datei {} nicht zurecht.\n\n{}",
            "The CAD library of Bambu Studio cannot handle the file {}.\n\n{}",
            name,
            detour
        ))),
    }
}

/// Does the work if this is the second process. Returns the exit code then.
pub fn run_if_requested() -> Option<i32> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let [flag, lib, src, out] = &args[..] else { return None };
    if flag != FLAG {
        return None;
    }
    // SAFETY: only changes how this process reports a crash: by its exit code, not a window
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    let bodies = match Library::open(Path::new(lib)).map(|l| l.read(src)) {
        None => return Some(EXIT_LIBRARY),
        Some(None) => return Some(EXIT_UNREADABLE),
        Some(Some(b)) => b,
    };
    let out = PathBuf::from(out);
    for (i, m) in bodies.iter().enumerate() {
        if let Err(e) = m.write_stl(&out.join(format!("{:03}.stl", i + 1))) {
            eprintln!("{:?}", io_problem(&out, e));
            return Some(1);
        }
    }
    Some(0)
}

/// Room for a C++ object. All of them are far smaller, and none is destroyed: the process
/// ends right after.
#[repr(C, align(16))]
struct Object([u8; 8192]);

fn object() -> *mut Object {
    Box::leak(Box::new(Object([0; 8192])))
}

type Ptr = *const c_void;

/// `TopoDS_Shape`
#[repr(C)]
struct Shape {
    body: Ptr,
    location: Ptr,
    orientation: i32,
}

const REVERSED: i32 = 1;
const SOLID: i32 = 2;
const FACE: i32 = 4;
const ANY: i32 = 8;

/// `TopExp_Explorer`
#[repr(C)]
struct Explorer {
    stack: Ptr,
    shape: Shape,
    top: i32,
    size: i32,
    find: i32,
    avoid: i32,
    more: bool,
}

/// `gp_Trsf`
#[repr(C)]
struct Transformation {
    scale: f64,
    form: i32,
    matrix: [[f64; 3]; 3],
    offset: [f64; 3],
}

/// `NCollection_Array1` behind a reference counted base
#[repr(C)]
struct Array<T> {
    vtable: Ptr,
    count: i64,
    lower: i32,
    upper: i32,
    owned: bool,
    /// Moved so that `data[lower]` is the first element.
    data: *const T,
}

impl<T> Array<T> {
    /// # Safety
    /// `p` must point to an array of the library with elements of type `T`, or be null.
    unsafe fn slice<'a>(p: *const Self) -> &'a [T] {
        // SAFETY: promised by the caller
        unsafe {
            match p.as_ref() {
                Some(a) if !a.data.is_null() && a.upper >= a.lower => {
                    std::slice::from_raw_parts(a.data.offset(a.lower as isize), (a.upper - a.lower + 1) as usize)
                }
                _ => &[],
            }
        }
    }
}

struct Library {
    reader_new: unsafe extern "win64" fn(*mut Object) -> Ptr,
    read_file: unsafe extern "win64" fn(*mut Object, *const c_char) -> i32,
    transfer: unsafe extern "win64" fn(*mut Object, *const Object) -> i32,
    one_shape: unsafe extern "win64" fn(*const Object, *mut Object) -> *const Shape,
    mesh: unsafe extern "win64" fn(*mut Object, *const Shape, f64, bool, f64, bool) -> Ptr,
    explore: unsafe extern "win64" fn(*mut Object, *const Shape, i32, i32) -> Ptr,
    next: unsafe extern "win64" fn(*mut Object),
    current: unsafe extern "win64" fn(*const Object) -> *const Shape,
    triangulation: unsafe extern "win64" fn(*const Shape, *mut Object, u32) -> *const Ptr,
    location_new: unsafe extern "win64" fn(*mut Object) -> Ptr,
    location_get: unsafe extern "win64" fn(*const Object) -> *const Transformation,
    nodes: unsafe extern "win64" fn(Ptr, *mut *const Array<[f64; 3]>) -> Ptr,
    triangles: unsafe extern "win64" fn(Ptr, *mut *const Array<[i32; 3]>) -> Ptr,
}

impl Library {
    fn open(dir: &Path) -> Option<Self> {
        let load = |name: &str| -> Option<HMODULE> {
            let path: Vec<u16> = OsStr::new(&dir.join(name)).encode_wide().chain([0]).collect();
            // SAFETY: the path is zero-terminated; other libraries are searched next to it
            let h = unsafe { LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
            (!h.is_null()).then_some(h)
        };
        let (math, brep, mesh) = (load("TKMath.dll")?, load("TKBRep.dll")?, load("TKMesh.dll")?);
        let (base, step) = (load("TKXSBase.dll")?, load("TKSTEP.dll")?);
        macro_rules! get {
            ($lib:expr, $name:literal) => {{
                const NAME: &CStr = $name;
                // SAFETY: the decorated name fixes the parameters, and they match the field
                unsafe { std::mem::transmute(GetProcAddress($lib, NAME.as_ptr().cast())?) }
            }};
        }
        Some(Self {
            reader_new: get!(step, c"??0STEPControl_Reader@@QEAA@XZ"),
            read_file: get!(base, c"?ReadFile@XSControl_Reader@@QEAA?AW4IFSelect_ReturnStatus@@QEBD@Z"),
            transfer: get!(base, c"?TransferRoots@XSControl_Reader@@QEAAHAEBVMessage_ProgressRange@@@Z"),
            one_shape: get!(base, c"?OneShape@XSControl_Reader@@QEBA?AVTopoDS_Shape@@XZ"),
            mesh: get!(mesh, c"??0BRepMesh_IncrementalMesh@@QEAA@AEBVTopoDS_Shape@@N_NN1@Z"),
            explore: get!(brep, c"??0TopExp_Explorer@@QEAA@AEBVTopoDS_Shape@@W4TopAbs_ShapeEnum@@1@Z"),
            next: get!(brep, c"?Next@TopExp_Explorer@@QEAAXXZ"),
            current: get!(brep, c"?Current@TopExp_Explorer@@QEBAAEBVTopoDS_Shape@@XZ"),
            triangulation: get!(
                brep,
                c"?Triangulation@BRep_Tool@@SAAEBV?$handle@VPoly_Triangulation@@@opencascade@@AEBVTopoDS_Face@@AEAVTopLoc_Location@@I@Z"
            ),
            location_new: get!(math, c"??0TopLoc_Location@@QEAA@XZ"),
            location_get: get!(math, c"?Transformation@TopLoc_Location@@QEBAAEBVgp_Trsf@@XZ"),
            nodes: get!(
                math,
                c"?MapNodeArray@Poly_Triangulation@@QEBA?AV?$handle@VTColgp_HArray1OfPnt@@@opencascade@@XZ"
            ),
            triangles: get!(
                math,
                c"?MapTriangleArray@Poly_Triangulation@@QEBA?AV?$handle@VPoly_HArray1OfTriangle@@@opencascade@@XZ"
            ),
        })
    }

    /// One mesh per body. `None` if the file is no STEP file or has no surface.
    fn read(&self, src: &OsStr) -> Option<Vec<Mesh>> {
        let path = CString::new(src.to_string_lossy().as_bytes()).ok()?;
        // SAFETY: the calls follow the documented order of the library, every object has
        // enough room, and results are checked before they are used
        unsafe {
            let reader = object();
            (self.reader_new)(reader);
            const DONE: i32 = 1;
            if (self.read_file)(reader, path.as_ptr()) != DONE || (self.transfer)(reader, object()) < 1 {
                return None;
            }
            let all = (self.one_shape)(reader, object());
            if all.is_null() || (*all).body.is_null() {
                return None;
            }
            (self.mesh)(object(), all, DEFLECTION, false, ANGLE, true);
            let mut bodies = Vec::new();
            self.each(all, SOLID, |s| bodies.push(self.surface(s)));
            bodies.retain(|m: &Mesh| !m.tris.is_empty());
            if bodies.is_empty() || bodies.len() > MAX_BODIES {
                bodies = vec![self.surface(all)];
            }
            (!bodies[0].tris.is_empty()).then_some(bodies)
        }
    }

    /// # Safety
    /// `shape` must come from the library.
    unsafe fn each(&self, shape: *const Shape, kind: i32, mut f: impl FnMut(*const Shape)) {
        // SAFETY: the explorer is constructed before it is read
        unsafe {
            let e = object();
            (self.explore)(e, shape, kind, ANY);
            while (*e.cast::<Explorer>()).more {
                f((self.current)(e));
                (self.next)(e);
            }
        }
    }

    /// # Safety
    /// `shape` must come from the library and have been meshed.
    unsafe fn surface(&self, shape: *const Shape) -> Mesh {
        let mut tris = Vec::new();
        // SAFETY: null pointers and wrong indices are skipped
        unsafe {
            self.each(shape, FACE, |face| {
                let location = object();
                (self.location_new)(location);
                let t = (self.triangulation)(face, location, 0);
                if t.is_null() || (*t).is_null() {
                    return;
                }
                let place = &*(self.location_get)(location);
                let (mut nodes, mut triangles) = (std::ptr::null(), std::ptr::null());
                (self.nodes)(*t, &mut nodes);
                (self.triangles)(*t, &mut triangles);
                let nodes = Array::slice(nodes);
                let point = |i: i32| {
                    let p = nodes.get(usize::try_from(i).ok()?.checked_sub(1)?)?;
                    let m = &place.matrix;
                    Some([0, 1, 2].map(|r| {
                        ((m[r][0] * p[0] + m[r][1] * p[1] + m[r][2] * p[2]) * place.scale + place.offset[r]) as f32
                    }))
                };
                let m = &place.matrix;
                let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
                    - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
                    + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
                // the triangles must be seen counter-clockwise from outside
                let flip = ((*face).orientation == REVERSED) != (det * place.scale < 0.0);
                for &[a, b, c] in Array::slice(triangles) {
                    if let (Some(a), Some(b), Some(c)) = (point(a), point(b), point(c)) {
                        tris.push(if flip { [a, c, b] } else { [a, b, c] });
                    }
                }
            });
        }
        Mesh { tris }
    }
}
