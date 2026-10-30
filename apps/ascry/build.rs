fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }

    println!("cargo:rerun-if-changed=src/macos_videodecode.c");
    cc::Build::new()
        .file("src/macos_videodecode.c")
        .flag("-mmacosx-version-min=12.0")
        .compile("ascry_videodecode");
    println!("cargo:rerun-if-changed=src/macos_videotoolbox.c");
    cc::Build::new()
        .file("src/macos_videotoolbox.c")
        .flag("-mmacosx-version-min=12.0")
        .compile("ascry_videotoolbox");
    println!("cargo:rerun-if-changed=src/macos_viewer_input.m");
    cc::Build::new()
        .file("src/macos_viewer_input.m")
        .flag("-fblocks")
        .flag("-mmacosx-version-min=12.0")
        .compile("ascry_viewer_input");
    println!("cargo:rustc-link-lib=framework=Cocoa");
    for framework in [
        "VideoToolbox",
        "CoreMedia",
        "CoreFoundation",
        "CoreVideo",
        "MetalKit",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
