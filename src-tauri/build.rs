fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=native");
        cc::Build::new()
            .file("native/bridge.m")
            .flag("-fobjc-arc")
            .flag("-fmodules")
            .flag("-Wno-unused-parameter")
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
