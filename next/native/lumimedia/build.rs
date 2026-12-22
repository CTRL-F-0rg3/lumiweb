fn main() {
    // The system libmpv (2.x). Its headers are not needed: src/mpv.rs declares
    // the few functions we call.
    println!("cargo:rustc-link-lib=dylib=mpv");
}
