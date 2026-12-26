use std::path::{Path, PathBuf};

/// The app's name, used for the install folder, registry keys and window titles.
pub const APP: &str = "vibro";

/// What Windows knows the running processes by.
#[cfg(not(feature = "demo"))]
pub const SCOPE: &str = APP;
#[cfg(feature = "demo")]
pub use crate::demo::SCOPE;

fn local_appdata() -> PathBuf {
    #[cfg(feature = "demo")]
    return crate::demo::folder();
    #[cfg(not(feature = "demo"))]
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData").join("Local")))
        .unwrap_or_else(std::env::temp_dir)
}

/// Everything the app owns lives here, so uninstalling is a single folder delete.
pub fn install_dir() -> PathBuf {
    local_appdata().join("Programs").join(APP)
}

pub fn installed_exe() -> PathBuf {
    install_dir().join(format!("{APP}.exe"))
}

pub fn icon_file() -> PathBuf {
    install_dir().join(format!("{APP}.ico"))
}

pub fn config_file() -> PathBuf {
    install_dir().join("config.json")
}

pub fn start_menu_shortcut() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| local_appdata().join("..").join("Roaming"))
        .join(r"Microsoft\Windows\Start Menu\Programs")
        .join(format!("{APP}.lnk"))
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase();
    norm(a) == norm(b)
}

pub fn running_from_install_dir() -> bool {
    std::env::current_exe().map(|exe| same_path(&exe, &installed_exe())).unwrap_or(false)
}
