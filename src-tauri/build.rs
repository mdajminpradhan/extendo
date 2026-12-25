fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=native");
        cc::Build::new()
            .file("native/bridge.m")
            .flag("-fobjc-arc")
            .flag("-fmodules")
            .flag("-Wno-unused-parameter")
            // Anything newer than the oldest supported macOS has to be checked at run time.
            .flag("-Werror=unguarded-availability")
            .flag("-Werror=unguarded-availability-new")
            .compile("extendo_native");
        for fw in [
            "ScreenCaptureKit",
            "VideoToolbox",
            "CoreMedia",
            "CoreVideo",
            "CoreGraphics",
            "AppKit",
            "ServiceManagement",
            "SystemConfiguration",
        ] {
            println!("cargo:rustc-link-lib=framework={fw}");
        }
    }
    tauri_build::build()
}
