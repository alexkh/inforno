fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // Keep the desktop's font collection out of the wasm. Select by PostScript
    // name, independent of the order of the faces in typst-assets.
    let name = b"NewCMMath-Regular";
    let font = typst_assets::fonts()
        .find(|data| data.windows(name.len()).any(|s| s == name))
        .expect("NewCMMath-Regular missing in typst-assets");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("math.otf"), font).unwrap();
}
