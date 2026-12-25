//! Build script: embed Skarn's official Windows `.ico` and `VERSIONINFO` resources
//! into `skarn-gpui.exe`.

fn main() {
    #[cfg(windows)]
    {
        let manifest_dir =
            std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
        let icon_path = manifest_dir.join("assets/icons/icon.ico");
        let icon_path = icon_path.canonicalize().unwrap_or(icon_path);
        let raw = icon_path.to_string_lossy();
        let cleaned = raw.strip_prefix(r"\\?\").unwrap_or(&raw).replace('\\', "/");
        println!("cargo:rerun-if-changed={cleaned}");
        println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

        let pkg_version = std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
        let (major, minor, patch) = parse_version_triple(&pkg_version);
        let ver_str = escape_rc_string(&pkg_version);

        let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let rc_path = out_dir.join("skarn-gpui.rc");
        let rc_contents = format!(
            r#"1 ICON "{cleaned}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "codeREDxbt\0"
            VALUE "FileDescription", "Skarn Studio\0"
            VALUE "FileVersion", "{ver_str}\0"
            VALUE "InternalName", "skarn-gpui\0"
            VALUE "OriginalFilename", "Skarn.exe\0"
            VALUE "ProductName", "Skarn Studio\0"
            VALUE "ProductVersion", "{ver_str}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
        );
        std::fs::write(&rc_path, rc_contents).expect("write skarn-gpui.rc");
        embed_resource::compile(&rc_path, embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}

#[cfg(windows)]
fn parse_version_triple(version: &str) -> (u16, u16, u16) {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = core.split('.');
    let parse = |part: Option<&str>, label: &str| -> u16 {
        part.unwrap_or_else(|| panic!("missing {label} component in CARGO_PKG_VERSION={version}"))
            .parse::<u16>()
            .unwrap_or_else(|e| {
                panic!("invalid {label} component in CARGO_PKG_VERSION={version}: {e}")
            })
    };
    (
        parse(parts.next(), "major"),
        parse(parts.next(), "minor"),
        parse(parts.next(), "patch"),
    )
}

#[cfg(windows)]
fn escape_rc_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\"\"")
}
