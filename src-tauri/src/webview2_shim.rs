#[cfg(all(windows, target_env = "gnu"))]
mod imp {
    use core::ffi::c_void;
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::sync::OnceLock;

    static WEBVIEW2_LOADER_DLL: &[u8] =
        include_bytes!(concat!(env!("OUT_DIR"), "/WebView2Loader.dll"));

    static HMODULE_CACHE: OnceLock<isize> = OnceLock::new();

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> isize;
        fn GetProcAddress(h_module: isize, lp_proc_name: *const i8) -> *const c_void;
    }

    fn runtime_dll_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(|p| PathBuf::from(p).join("MYL AI DESK").join("runtime"))
            .unwrap_or_else(|| std::env::temp_dir().join("myl-ai-desk"));
        base.join("WebView2Loader.dll")
    }

    fn ensure_dll_extracted() -> PathBuf {
        let path = runtime_dll_path();
        if let Ok(meta) = fs::metadata(&path)
            && meta.len() == WEBVIEW2_LOADER_DLL.len() as u64
        {
            return path;
        }
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("dll.tmp");
        if fs::write(&tmp, WEBVIEW2_LOADER_DLL).is_ok() {
            if fs::rename(&tmp, &path).is_err() {
                // Another instance may have extracted it concurrently.
                let _ = fs::remove_file(&tmp);
            }
        } else if !path.exists() {
            let _ = fs::write(&path, WEBVIEW2_LOADER_DLL);
        }
        path
    }

    fn load_module() -> isize {
        *HMODULE_CACHE.get_or_init(|| {
            let path = ensure_dll_extracted();
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            unsafe { LoadLibraryW(wide.as_ptr()) }
        })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn myl_webview2_get_proc(name: *const i8) -> *const c_void {
        if name.is_null() {
            return core::ptr::null();
        }
        let hmod = load_module();
        if hmod == 0 {
            return core::ptr::null();
        }
        unsafe { GetProcAddress(hmod, name) }
    }

    pub fn ensure_linked() {
        std::hint::black_box(myl_webview2_get_proc as *const () as usize);
    }
}

#[cfg(all(windows, target_env = "gnu"))]
pub use imp::{ensure_linked, myl_webview2_get_proc};

#[cfg(not(all(windows, target_env = "gnu")))]
pub fn ensure_linked() {}
