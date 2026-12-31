// SPDX-License-Identifier: CC0-1.0
//! Compiles SQLite and tells the build script of PROJ where it is (DEP_SQLITE3_INCLUDE, DEP_SQLITE3_LIB_DIR).
fn main() {
    println!("cargo:rerun-if-changed=sqlite3.c");
    println!("cargo:include={}", std::env::var("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:lib_dir={}", std::env::var("OUT_DIR").unwrap());
    cc::Build::new()
        .file("sqlite3.c")
        .define("SQLITE_THREADSAFE", "1")
        .define("SQLITE_ENABLE_COLUMN_METADATA", None)
        .define("SQLITE_ENABLE_RTREE", None)
        .warnings(false)
        .compile("sqlite3");
}
