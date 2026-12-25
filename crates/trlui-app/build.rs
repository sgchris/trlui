fn main() {
    println!("cargo:rerun-if-changed=../../assets/icons/Trlui.rc");
    println!("cargo:rerun-if-changed=../../assets/icons/Trlui.ico");
    // GPUI takes the window and taskbar icon from resource 1 of the executable.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("../../assets/icons/Trlui.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("failed to embed the app icon");
    }
}
