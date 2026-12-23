//! Packs the icons into the program with GLib's own tool.

use std::process::Command;

fn main() {
    // Cargo runs this in the folder of the crate. A full path would be wrong
    // after someone moves the project and keeps the target folder.
    let data = "../../data";
    println!("cargo::rerun-if-changed={data}");
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let ok = Command::new("glib-compile-resources")
        .arg(format!("--sourcedir={data}/icons"))
        .arg(format!("--target={out}/icons.gresource"))
        .arg(format!("{data}/icons.gresource.xml"))
        .status()
        .expect("glib-compile-resources is needed. It comes with the GLib development files");
    assert!(ok.success(), "the icons could not be packed");
}
