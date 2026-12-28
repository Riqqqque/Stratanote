fn main() {
    println!("cargo:rerun-if-changed=../src-tauri/icons/icon.ico");
    println!("cargo:rerun-if-changed=app.manifest");
    winresource::WindowsResource::new()
        .set("ProductName", "Stratanote")
        .set("OriginalFilename", "Stratanote.exe")
        .set("FileDescription", "Stratanote")
        .set("CompanyName", "Rique")
        .set_icon("../src-tauri/icons/icon.ico")
        .set_manifest_file("app.manifest")
        .compile()
        .expect("Windows resources");
}
