//! Puts the logo into the executable: 1 is the usual icon, 2 is shown when quota is low.
fn main() {
    println!("cargo:rerun-if-changed=assets");
    winresource::WindowsResource::new()
        .set_icon_with_id("assets/ban-tray.ico", "1")
        .set_icon_with_id("assets/ban-tray-low.ico", "2")
        .compile()
        .expect("the Windows SDK resource compiler");
}
