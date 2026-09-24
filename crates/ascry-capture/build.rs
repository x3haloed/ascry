fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }

    println!("cargo:rerun-if-changed=src/macos_sck.m");
    cc::Build::new()
        .file("src/macos_sck.m")
        .flag("-fobjc-arc")
        .flag("-fblocks")
        .flag("-mmacosx-version-min=12.0")
        .compile("ascry_sck");
    for framework in [
        "Foundation",
        "ScreenCaptureKit",
        "CoreGraphics",
        "CoreVideo",
        "CoreMedia",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
