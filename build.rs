//! Embeds the Windows manifest. Without it Windows hands out its old controls, which are
//! blurry on high resolutions and which wxWidgets warns about at every start.
//!
//! Also links the C++ library of MinGW into the program. Otherwise it would only start on
//! computers where MinGW is installed.

use embed_manifest::{embed_manifest, new_manifest};
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest(new_manifest("BambuAccess")).expect("cannot embed the manifest");
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        // a folder with nothing but the static version: the linker has no other choice
        let dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("set by cargo")).join("static");
        std::fs::create_dir_all(&dir).expect("cannot create a folder for the C++ library");
        for lib in ["libstdc++.a", "libwinpthread.a"] {
            let out = Command::new("gcc").arg(format!("-print-file-name={lib}")).output().expect("gcc is not in the PATH");
            let found = String::from_utf8_lossy(&out.stdout).trim().to_string();
            // without a folder: gcc did not find it
            if Path::new(&found).is_absolute() {
                std::fs::copy(&found, dir.join(lib)).expect("cannot copy the C++ library");
            }
        }
        println!("cargo:rustc-link-arg=-L{}", dir.display());
        println!("cargo:rustc-link-arg=-Wl,--start-group");
        println!("cargo:rustc-link-arg=-lstdc++");
        println!("cargo:rustc-link-arg=-lwinpthread");
        println!("cargo:rustc-link-arg=-Wl,--end-group");
    }
}