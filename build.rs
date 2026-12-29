//! Puts the OCR models next to the executable. `Ocr/onnxruntime.dll` is a manual deployment step
//! (see README): security software on some machines refuses to let a build script write DLLs.

use std::path::PathBuf;

fn main() {
    // Icon resource 1 is what the window title bar, the taskbar and Explorer show.
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/app.ico");
    embed_resource::compile("assets/app.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("embed icon");
    println!("cargo:rerun-if-changed=assets/ocr");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    // The executable lands in the folder that holds `build`.
    let build = out
        .ancestors()
        .find(|p| p.ends_with("build"))
        .expect("build folder");
    let folder = build.parent().expect("profile folder").join("Ocr");
    std::fs::create_dir_all(&folder).expect("create Ocr folder");
    for file in std::fs::read_dir("assets/ocr")
        .expect("assets/ocr")
        .flatten()
    {
        if file.path().extension().is_some_and(|e| e == "dll") {
            continue;
        }
        std::fs::copy(file.path(), folder.join(file.file_name())).expect("copy OCR file");
    }
}
