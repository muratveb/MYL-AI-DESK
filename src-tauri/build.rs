use std::path::PathBuf;

#[cfg(target_os = "windows")]
fn find_webview2_loader_dll(out_dir: &std::path::Path, target_arch: &str) -> Option<PathBuf> {
    let arch_dir = match target_arch {
        "x86_64" | "arm64ec" => "x64",
        "x86" => "x86",
        "aarch64" => "arm64",
        _ => return None,
    };

    // Walk up from OUT_DIR to `<profile>/build`
    let mut cur = Some(out_dir);
    let mut build_dir = None;
    while let Some(dir) = cur {
        if dir.file_name().and_then(|n| n.to_str()) == Some("build") {
            build_dir = Some(dir.to_path_buf());
            break;
        }
        cur = dir.parent();
    }

    if let Some(bd) = build_dir
        && let Ok(entries) = std::fs::read_dir(&bd)
    {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name == "webview2-com-sys" {
                if let Ok(hashes) = std::fs::read_dir(entry.path()) {
                    for h in hashes.flatten() {
                        let cand = h.path().join("out").join(arch_dir).join("WebView2Loader.dll");
                        if cand.exists() {
                            return Some(cand);
                        }
                    }
                }
            } else if name.starts_with("webview2-com-sys-") {
                let cand = entry.path().join("out").join(arch_dir).join("WebView2Loader.dll");
                if cand.exists() {
                    return Some(cand);
                }
            }
        }
    }

    // Fallback: Cargo registry cache
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".cargo")));
    if let Some(ch) = cargo_home {
        let reg_src = ch.join("registry").join("src");
        if let Ok(indexes) = std::fs::read_dir(reg_src) {
            for idx in indexes.flatten() {
                if let Ok(crates) = std::fs::read_dir(idx.path()) {
                    for cr in crates.flatten() {
                        let n = cr.file_name().to_string_lossy().to_string();
                        if n.starts_with("webview2-com-sys-") {
                            let cand = cr.path().join(arch_dir).join("WebView2Loader.dll");
                            if cand.exists() {
                                return Some(cand);
                            }
                        }
                    }
                }
            }
        }
    }

    None
}

#[cfg(target_os = "windows")]
fn find_mingw_tool(name: &str) -> String {
    if let Ok(out) = std::process::Command::new(name).arg("--version").output()
        && out.status.success()
    {
        return name.to_string();
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let p = PathBuf::from(local)
            .join("myl-ai-desk-toolchain")
            .join("mingw")
            .join("bin")
            .join(format!("{name}.exe"));
        if p.exists() {
            return p.display().to_string();
        }
    }
    name.to_string()
}

#[cfg(target_os = "windows")]
fn build_webview2_static_shim(out_dir: &std::path::Path) {
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env != "gnu" {
        return;
    }
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    let dll_src = find_webview2_loader_dll(out_dir, &target_arch)
        .expect("WebView2Loader.dll not found in Cargo build dir or registry cache");
    let dll_dst = out_dir.join("WebView2Loader.dll");
    std::fs::copy(&dll_src, &dll_dst).expect("failed to copy WebView2Loader.dll to OUT_DIR");

    let shim_c = out_dir.join("webview2_loader_shim.c");
    let shim_o = out_dir.join("webview2_loader_shim.o");
    let shim_a = out_dir.join("libWebView2Loader.dll.a");

    let c_source = r#"
#include <stdint.h>

extern void *myl_webview2_get_proc(const char *name);

#define E_MOD_NOT_FOUND ((int32_t)0x8007007E)

typedef int32_t (__stdcall *fn_CompareBrowserVersions)(const uint16_t*, const uint16_t*, int32_t*);
typedef int32_t (__stdcall *fn_CreateCoreWebView2Environment)(void*);
typedef int32_t (__stdcall *fn_CreateCoreWebView2EnvironmentWithOptions)(const uint16_t*, const uint16_t*, void*, void*);
typedef int32_t (__stdcall *fn_GetAvailableCoreWebView2BrowserVersionString)(const uint16_t*, uint16_t**);
typedef int32_t (__stdcall *fn_GetAvailableCoreWebView2BrowserVersionStringWithOptions)(const uint16_t*, void*, uint16_t**);

int32_t __stdcall CompareBrowserVersions(const uint16_t *v1, const uint16_t *v2, int32_t *res) {
    fn_CompareBrowserVersions f = (fn_CompareBrowserVersions)myl_webview2_get_proc("CompareBrowserVersions");
    return f ? f(v1, v2, res) : E_MOD_NOT_FOUND;
}

int32_t __stdcall CreateCoreWebView2Environment(void *handler) {
    fn_CreateCoreWebView2Environment f = (fn_CreateCoreWebView2Environment)myl_webview2_get_proc("CreateCoreWebView2Environment");
    return f ? f(handler) : E_MOD_NOT_FOUND;
}

int32_t __stdcall CreateCoreWebView2EnvironmentWithOptions(const uint16_t *browser, const uint16_t *user_data, void *opts, void *handler) {
    fn_CreateCoreWebView2EnvironmentWithOptions f = (fn_CreateCoreWebView2EnvironmentWithOptions)myl_webview2_get_proc("CreateCoreWebView2EnvironmentWithOptions");
    return f ? f(browser, user_data, opts, handler) : E_MOD_NOT_FOUND;
}

int32_t __stdcall GetAvailableCoreWebView2BrowserVersionString(const uint16_t *browser, uint16_t **version_info) {
    fn_GetAvailableCoreWebView2BrowserVersionString f = (fn_GetAvailableCoreWebView2BrowserVersionString)myl_webview2_get_proc("GetAvailableCoreWebView2BrowserVersionString");
    return f ? f(browser, version_info) : E_MOD_NOT_FOUND;
}

int32_t __stdcall GetAvailableCoreWebView2BrowserVersionStringWithOptions(const uint16_t *browser, void *opts, uint16_t **version_info) {
    fn_GetAvailableCoreWebView2BrowserVersionStringWithOptions f = (fn_GetAvailableCoreWebView2BrowserVersionStringWithOptions)myl_webview2_get_proc("GetAvailableCoreWebView2BrowserVersionStringWithOptions");
    return f ? f(browser, opts, version_info) : E_MOD_NOT_FOUND;
}

void *__imp_CompareBrowserVersions = (void*)CompareBrowserVersions;
void *__imp_CreateCoreWebView2Environment = (void*)CreateCoreWebView2Environment;
void *__imp_CreateCoreWebView2EnvironmentWithOptions = (void*)CreateCoreWebView2EnvironmentWithOptions;
void *__imp_GetAvailableCoreWebView2BrowserVersionString = (void*)GetAvailableCoreWebView2BrowserVersionString;
void *__imp_GetAvailableCoreWebView2BrowserVersionStringWithOptions = (void*)GetAvailableCoreWebView2BrowserVersionStringWithOptions;
"#;
    std::fs::write(&shim_c, c_source).expect("failed to write webview2_loader_shim.c");

    let gcc = find_mingw_tool("gcc");
    let ar = find_mingw_tool("ar");

    let status = std::process::Command::new(&gcc)
        .args(["-c", "-Os", "-o"])
        .arg(&shim_o)
        .arg(&shim_c)
        .status()
        .expect("failed to run gcc for WebView2Loader shim");
    assert!(status.success(), "gcc failed compiling webview2_loader_shim.c");

    let _ = std::fs::remove_file(&shim_a);
    let status = std::process::Command::new(&ar)
        .args(["rcs"])
        .arg(&shim_a)
        .arg(&shim_o)
        .status()
        .expect("failed to run ar for WebView2Loader shim");
    assert!(status.success(), "ar failed archiving libWebView2Loader.dll.a");

    // Place our static shim search path into link search so GNU ld resolves -lWebView2Loader.dll
    // to our embedded shim archive instead of emitting an external DLL import.
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rerun-if-changed=build.rs");
}

fn main() {
    let mut attrs = tauri_build::Attributes::new();

    #[cfg(target_os = "windows")]
    {
        if let Ok(out_dir_str) = std::env::var("OUT_DIR") {
            let out_dir = PathBuf::from(&out_dir_str);
            // Copy icon into OUT_DIR so GNU windres works even when the project lives in a Unicode path.
            let src = PathBuf::from("icons/icon.ico");
            let dst = out_dir.join("myl_ai_desk_icon.ico");
            if src.exists() && std::fs::copy(&src, &dst).is_ok() {
                attrs = attrs.windows_attributes(
                    tauri_build::WindowsAttributes::new().window_icon_path(dst),
                );
            }

            build_webview2_static_shim(&out_dir);
        }
    }

    tauri_build::try_build(attrs).expect("failed to run tauri-build");
}
