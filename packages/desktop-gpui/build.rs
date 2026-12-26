//! Embeds the Agent WeChat application icon in Windows executables so the
//! taskbar, window class and Alt+Tab entry use the brand icon.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=assets/windows.rc");
    println!("cargo:rerun-if-changed=assets/app.ico");
    let _ = embed_resource::compile("assets/windows.rc", embed_resource::NONE).manifest_optional();
}
