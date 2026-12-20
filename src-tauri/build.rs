fn main() {
    tauri_build::build();
    // Tauri's mock runtime also imports TaskDialogIndirect from Common Controls v6.
    if std::env::var("TARGET").is_ok_and(|target| target.ends_with("windows-msvc")) {
        let out = std::env::var("OUT_DIR").unwrap();
        println!("cargo:rustc-link-search=native={out}");
    }
}
