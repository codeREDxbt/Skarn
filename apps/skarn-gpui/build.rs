//! Build script: embed Skarn's official Windows `.ico` resource into `skarn-gpui.exe`.

fn main() {
    #[cfg(windows)]
    {
        let manifest_dir =
            std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
        let icon_path = manifest_dir.join("../skarn-desktop/src-tauri/icons/icon.ico");
        let icon_path = icon_path.canonicalize().unwrap_or(icon_path);
        let raw = icon_path.to_string_lossy();
        let cleaned = raw.strip_prefix(r"\\?\").unwrap_or(&raw).replace('\\', "/");
        println!("cargo:rerun-if-changed={cleaned}");

        let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let rc_path = out_dir.join("skarn-gpui.rc");
        let rc_contents = format!("1 ICON \"{cleaned}\"\n");
        std::fs::write(&rc_path, rc_contents).expect("write skarn-gpui.rc");
        embed_resource::compile(&rc_path, embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
