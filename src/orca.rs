//! Launching Orca, the separately installed agent workbench.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::{HSTRING, w};

/// Where Orca's installer records its directory; the id comes from its app id.
const INSTALL_KEY: &str = r"Software\2b325ec9-0ed1-575f-ad70-e08307aee879";

static EXE: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    let local = std::env::var_os("LOCALAPPDATA")
        .map(|dir| PathBuf::from(dir).join(r"Programs\Orca\Orca.exe"));
    registered_dir()
        .map(|dir| dir.join("Orca.exe"))
        .into_iter()
        .chain(local)
        .find(|exe| exe.is_file())
});

fn registered_dir() -> Option<PathBuf> {
    let mut buffer = [0u16; 520];
    let mut bytes = size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(INSTALL_KEY),
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status.is_err() {
        return None;
    }
    let text = String::from_utf16_lossy(&buffer[..bytes as usize / 2]);
    Some(PathBuf::from(text.trim_end_matches('\0')))
}

pub fn installed() -> bool {
    EXE.is_some()
}

/// Starts Orca, or brings its window forward: it keeps a single instance.
pub fn open() {
    if let Some(exe) = EXE.as_ref() {
        // Through Explorer, so Orca never inherits an elevated token from us.
        let _ = std::process::Command::new("explorer.exe").arg(exe).spawn();
    }
}

/// Shows the project of `folder` through Orca's own command line, which only knows the
/// projects added in Orca; nothing is added. Waits for Orca to answer.
pub fn show_project(folder: &Path) -> bool {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Some(cli) = EXE
        .as_ref()
        .and_then(|exe| Some(exe.parent()?.join(r"resources\bin\orca.exe")))
    else {
        return false;
    };
    std::process::Command::new(cli)
        .args([
            "worktree",
            "activate",
            "--environment",
            "local",
            "--worktree",
        ])
        .arg(selector(folder))
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|out| out.status.success())
}

fn selector(folder: &Path) -> std::ffi::OsString {
    let mut selector = std::ffi::OsString::from("path:");
    selector.push(folder);
    selector
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_selected_by_its_path() {
        let folder = Path::new(r"D:\a b\项目 & (1)");
        assert_eq!(selector(folder), r"path:D:\a b\项目 & (1)");
    }
}
