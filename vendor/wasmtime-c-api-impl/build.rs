//! Lays out the C headers, as upstream's `cmake/install-headers.cmake` does, without needing CMake.

use std::path::Path;
use std::{env, fs};

fn copy_headers(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (path, dest) = (entry.path(), to.join(entry.file_name()));
        if path.is_dir() {
            copy_headers(&path, &dest);
        } else if path.extension().is_some_and(|e| e == "h" || e == "hh") {
            fs::copy(&path, &dest).unwrap();
        }
    }
}

/// `#cmakedefine WASMTIME_FEATURE_X` becomes a definition when the Cargo feature is on.
fn configure(line: &str) -> String {
    let Some(name) = line.strip_prefix("#cmakedefine ").map(str::trim) else {
        return line.to_string();
    };
    let feature = name.replace("WASMTIME_FEATURE_", "CARGO_FEATURE_");
    if env::var_os(feature).is_some() {
        format!("#define {name}")
    } else {
        format!("/* #undef {name} */")
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=include");
    let include = Path::new(&env::var_os("OUT_DIR").unwrap()).join("include");
    copy_headers(Path::new("include"), &include);
    let template = fs::read_to_string("include/wasmtime/conf.h.in").unwrap();
    let conf: Vec<String> = template.lines().map(configure).collect();
    fs::write(include.join("wasmtime/conf.h"), conf.join("\n") + "\n").unwrap();
    println!("cargo:include={}", include.display());
}
