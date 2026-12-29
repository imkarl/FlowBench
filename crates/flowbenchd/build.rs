use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../../web/dist");
    println!("cargo:rerun-if-changed=../../web/dist/index.html");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        compile_macos_tray();
    }
}

fn compile_macos_tray() {
    println!("cargo:rerun-if-changed=src/macos_tray.m");
    println!("cargo:rerun-if-changed=assets/menubar-template.png");
    println!("cargo:rerun-if-changed=assets/menubar-template@2x.png");
    println!("cargo:rerun-if-changed=assets/menubar-template@3x.png");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let obj_path = out_dir.join("macos_tray.o");
    let lib_path = out_dir.join("libflowbench_macos_tray.a");

    let status = Command::new("clang")
        .args([
            "-fobjc-arc",
            "-O2",
            "-Wall",
            "-Wextra",
            "-c",
            "src/macos_tray.m",
            "-o",
        ])
        .arg(&obj_path)
        .status()
        .expect("failed to invoke clang for macos_tray.m");
    assert!(
        status.success(),
        "clang failed while compiling src/macos_tray.m"
    );

    let ar_status = Command::new("ar")
        .args(["rcs"])
        .arg(&lib_path)
        .arg(&obj_path)
        .status()
        .expect("failed to invoke ar for libflowbench_macos_tray.a");
    assert!(
        ar_status.success(),
        "ar failed while archiving libflowbench_macos_tray.a"
    );

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=flowbench_macos_tray");
    println!("cargo:rustc-link-lib=framework=Cocoa");
    println!("cargo:rustc-link-lib=framework=CoreGraphics");
}
