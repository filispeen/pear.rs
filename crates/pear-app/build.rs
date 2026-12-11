fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    // GPUI debug builds use deep element builder frames; increase the Windows MSVC
    // main-thread stack from the 1 MB default to 8 MB (matching Zed / GPUI desktop apps).
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/STACK:8388608");
    }
}
