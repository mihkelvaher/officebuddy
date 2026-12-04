fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/macos_quit.m");
        cc::Build::new().file("src/macos_quit.m").flag("-fobjc-arc").compile("officebuddy_quit");
    }
    tauri_build::build()
}
