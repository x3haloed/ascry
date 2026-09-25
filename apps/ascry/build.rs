fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }

    println!("cargo:rerun-if-changed=src/macos_videotoolbox.c");
    cc::Build::new()
        .file("src/macos_videotoolbox.c")
        .flag("-mmacosx-version-min=12.0")
        .compile("ascry_videotoolbox");
    for framework in ["VideoToolbox", "CoreMedia", "CoreFoundation"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
