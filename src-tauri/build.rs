fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        for source in [
            "native_panel.m",
            "native_services.m",
            "native_eventkit.m",
            "native_media.m",
            "native_music.m",
        ] {
            println!("cargo:rerun-if-changed=src/{source}");
        }
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=ApplicationServices");
        println!("cargo:rustc-link-lib=framework=WebKit");
        println!("cargo:rustc-link-lib=framework=QuartzCore");
        println!("cargo:rustc-link-lib=framework=EventKit");
        println!("cargo:rustc-link-lib=framework=Security");
        println!("cargo:rustc-link-lib=framework=ImageIO");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
        println!("cargo:rustc-link-lib=framework=CoreMedia");
        cc::Build::new()
            .files([
                "src/native_panel.m",
                "src/native_services.m",
                "src/native_eventkit.m",
                "src/native_media.m",
                "src/native_music.m",
            ])
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("edge_rail_appkit");
    }
    tauri_build::build();
}
