fn main() {
    println!("cargo:rustc-link-lib=tesseract");
    println!("cargo:rustc-link-lib=gomp");
    println!("cargo:rustc-link-lib=fontconfig");
    println!("cargo:rerun-if-changed=build.rs");
}
