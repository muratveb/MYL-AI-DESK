use std::path::PathBuf;

fn main() {
    let mut attrs = tauri_build::Attributes::new();

    #[cfg(target_os = "windows")]
    {
        // Copy icon into OUT_DIR so GNU windres works even when the project lives in a Unicode path.
        if let Ok(out_dir) = std::env::var("OUT_DIR") {
            let src = PathBuf::from("icons/icon.ico");
            let dst = PathBuf::from(&out_dir).join("myl_ai_desk_icon.ico");
            if src.exists() && std::fs::copy(&src, &dst).is_ok() {
                attrs = attrs.windows_attributes(
                    tauri_build::WindowsAttributes::new().window_icon_path(dst),
                );
            }
        }
    }

    tauri_build::try_build(attrs).expect("failed to run tauri-build");
}
