fn main() {
    println!("cargo:rerun-if-changed=res");
    let mut r = winresource::WindowsResource::new();
    r.set_icon_with_id("res/app.ico", "1")
        .set_manifest_file("res/app.manifest")
        .set_language(0x041f)
        .set("ProductName", "Twinpane")
        .set("FileDescription", "Twinpane")
        .set("InternalName", "Twinpane")
        .set("OriginalFilename", "Twinpane.exe");
    r.compile().expect("kaynak dosyasi derlenemedi");
    // A DLL planted next to the exe must never be picked up. The flag covers this exe's own
    // imports; `main` covers everything loaded later. opengl32 pulls in GLU32 without the
    // flag, so it is loaded late, after `main` has set the search path.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:opengl32.dll");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
    println!("cargo:rustc-link-arg-bins=/CETCOMPAT");
}
