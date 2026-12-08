// Embeds the shared app icon (resource id 1, which the tray loads at small-icon
// size) and the manifest. The icon is read from the C# project rather than
// copied, so the two builds cannot drift apart.
fn main() {
    println!("cargo:rerun-if-changed=../src/VolMirror/appicon.ico");
    println!("cargo:rerun-if-changed=app.manifest");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut res = winresource::WindowsResource::new();
    res.set_icon_with_id("../src/VolMirror/appicon.ico", "1");
    res.set_manifest_file("app.manifest");
    res.compile().expect("failed to compile Windows resources");
}
