//! Embeds the Windows manifest. Without it Windows hands out its old controls, which are
//! blurry on high resolutions and which wxWidgets warns about at every start.
//!
//! Also builds the C++ bridge to the network plugin of Bambu Studio (`shim/`).

use embed_manifest::{embed_manifest, new_manifest};
use std::process::Command;

/// What the updater needs to know about this build. CI sets the variables; a local build gets
/// the dev channel, the commit of the checkout and the key in `assets/minisign.pub`.
fn build_info() {
    for var in ["BAMBU_ACCESS_CHANNEL", "BAMBU_ACCESS_VERSION", "BAMBU_ACCESS_COMMIT", "BAMBU_ACCESS_REPO", "BAMBU_ACCESS_PUBKEY", "GITHUB_SHA", "GITHUB_REPOSITORY"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    println!("cargo:rerun-if-changed=assets/minisign.pub");
    println!("cargo:rerun-if-changed=.git/HEAD");
    let env = |name: &str| std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());

    let channel = env("BAMBU_ACCESS_CHANNEL").unwrap_or_else(|| "dev".into());
    // a tag like v1.2.3 is the version of a stable build
    let version = env("BAMBU_ACCESS_VERSION").map(|v| v.trim_start_matches(['v', 'V']).to_string());
    let version = version.unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").expect("set by cargo"));
    let commit = env("BAMBU_ACCESS_COMMIT").or_else(|| env("GITHUB_SHA")).or_else(|| {
        let out = Command::new("git").args(["rev-parse", "HEAD"]).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    });
    let repo = env("BAMBU_ACCESS_REPO").or_else(|| env("GITHUB_REPOSITORY")).unwrap_or_else(|| "UI-Hater/bambu-access".into());
    // minisign.pub has a comment line and then the key
    let key = env("BAMBU_ACCESS_PUBKEY").or_else(|| {
        let text = std::fs::read_to_string("assets/minisign.pub").ok()?;
        text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("untrusted comment")).map(String::from)
    });

    println!("cargo:rustc-env=BAMBU_ACCESS_CHANNEL={channel}");
    println!("cargo:rustc-env=BAMBU_ACCESS_VERSION={version}");
    println!("cargo:rustc-env=BAMBU_ACCESS_COMMIT={}", commit.unwrap_or_default());
    println!("cargo:rustc-env=BAMBU_ACCESS_REPO={repo}");
    println!("cargo:rustc-env=BAMBU_ACCESS_PUBKEY={}", key.unwrap_or_default());
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    build_info();
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest(new_manifest("BambuAccess")).expect("cannot embed the manifest");
    }
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        // the network plugin of Bambu Studio is built with MSVC and passes its C++ objects
        assert!(
            std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc"),
            "Windows builds need the MSVC toolchain (x86_64-pc-windows-msvc)"
        );
        build_shim();
    }
}

/// The bridge to the network plugin of Bambu Studio, for printing (`src/engine/cloud_agent.rs`).
/// The plugin passes C++ objects of MSVC, so the bridge must be built by MSVC as well.
fn build_shim() {
    println!("cargo:rerun-if-changed=shim/shim.cpp");
    println!("cargo:rerun-if-changed=shim/bambu_abi.hpp");
    cc::Build::new().cpp(true).file("shim/shim.cpp").flag("/std:c++17").flag("/EHsc").define("UNICODE", None).warnings(false).compile("bambushim");
}
