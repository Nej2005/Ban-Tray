//! How Ban-Tray is started again: from Windows Search, and by itself when Windows starts.
use std::{
    env,
    ffi::{c_void, OsStr},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::{
    core::{GUID, HRESULT},
    Win32::{
        Foundation::ERROR_FILE_NOT_FOUND,
        System::{
            Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
            Registry::*,
        },
        UI::Shell::ShellLink,
    },
};

const NAME: &str = "Ban-Tray";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager and Settings record that a startup app was switched off.
const SWITCHES: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

/// Puts Ban-Tray in the Start menu, where Windows Search looks, and follows the program if it
/// was moved. Without this, quitting would leave only the program file to start it from.
pub fn register() {
    // A development build would otherwise take over from the real one.
    if cfg!(debug_assertions) {
        return;
    }
    let (Ok(exe), Some(roaming)) = (env::current_exe(), env::var_os("APPDATA")) else {
        return;
    };
    let menu = PathBuf::from(roaming).join(r"Microsoft\Windows\Start Menu\Programs");
    let link = menu.join(NAME).with_extension("lnk");
    // Failing only costs the search entry, so it must not stop the app.
    unsafe {
        if target(&link).as_deref() != Some(&exe) {
            let _ = create(&link, &exe);
        }
    }
    if starts_with_windows() && run_command() != Some(command(&exe)) {
        let _ = set_start_with_windows(true);
    }
}

fn command(exe: &Path) -> Vec<u16> {
    let mut quoted = std::ffi::OsString::from("\"");
    quoted.push(exe);
    quoted.push("\"");
    wide(quoted)
}
fn run_command() -> Option<Vec<u16>> {
    let (mut text, mut size) = ([0u16; 1024], 2048u32);
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN).as_ptr(),
            wide(NAME).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            text.as_mut_ptr().cast(),
            &mut size,
        )
    };
    (status == 0).then(|| text[..size as usize / 2].to_vec())
}
fn switched_off() -> bool {
    let (mut data, mut size) = ([0u8; 64], 64u32);
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(SWITCHES).as_ptr(),
            wide(NAME).as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    // Windows writes 2 for on and 3 for off, followed by the time.
    status == 0 && data[0] & 1 == 1
}
pub fn starts_with_windows() -> bool {
    run_command().is_some() && !switched_off()
}
pub fn set_start_with_windows(on: bool) -> Result<(), String> {
    let delete = |key: &str| unsafe {
        match RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(NAME).as_ptr()) {
            ERROR_FILE_NOT_FOUND => 0,
            status => status,
        }
    };
    let status = if on {
        let command = command(&env::current_exe().map_err(|e| e.to_string())?);
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(RUN).as_ptr(),
                wide(NAME).as_ptr(),
                REG_SZ,
                command.as_ptr().cast(),
                command.len() as u32 * 2,
            )
        };
        // Choosing it here also undoes an earlier "off" in Task Manager.
        if status == 0 {
            delete(SWITCHES)
        } else {
            status
        }
    } else {
        delete(RUN)
    };
    if status == 0 {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(status as i32).to_string())
    }
}

/// A COM object that is released when dropped. `windows-sys` has no interfaces, so methods are
/// called by their position in the interface, which is fixed forever.
struct Com(*mut c_void);
impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(self.method(2));
            release(self.0);
        }
    }
}
impl Com {
    unsafe fn method(&self, index: usize) -> *const c_void {
        *(*(self.0 as *const *const *const c_void)).add(index)
    }
    /// Calls a method that takes one string.
    unsafe fn set(&self, index: usize, text: impl AsRef<OsStr>) -> HRESULT {
        let f: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT =
            std::mem::transmute(self.method(index));
        f(self.0, wide(text).as_ptr())
    }
}
const ISHELL_LINK: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
const IPERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);

/// A new shortcut and the interface that loads and saves it.
unsafe fn shortcut() -> Option<(Com, Com)> {
    let mut link = null_mut();
    if CoCreateInstance(
        &ShellLink,
        null_mut(),
        CLSCTX_INPROC_SERVER,
        &ISHELL_LINK,
        &mut link,
    ) < 0
    {
        return None;
    }
    let link = Com(link);
    let query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
        std::mem::transmute(link.method(0));
    let mut file = null_mut();
    (query(link.0, &IPERSIST_FILE, &mut file) >= 0).then(|| (link, Com(file)))
}
unsafe fn create(path: &Path, exe: &Path) -> Option<()> {
    let (link, file) = shortcut()?;
    let ok = |result: HRESULT| (result >= 0).then_some(());
    ok(link.set(20, exe))?; // SetPath
    ok(link.set(11, "--open"))?; // SetArguments
    ok(link.set(7, "Usage left on Codex, Antigravity and Claude"))?; // SetDescription
    ok(link.set(9, exe.parent()?))?; // SetWorkingDirectory
    std::fs::create_dir_all(path.parent()?).ok()?;
    let save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT =
        std::mem::transmute(file.method(6));
    ok(save(file.0, wide(path).as_ptr(), 1))
}
/// The program a shortcut opens.
unsafe fn target(path: &Path) -> Option<PathBuf> {
    if !path.is_file() {
        return None;
    }
    let (link, file) = shortcut()?;
    let load: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> HRESULT =
        std::mem::transmute(file.method(5));
    if load(file.0, wide(path).as_ptr(), 0) < 0 {
        return None;
    }
    let get: unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut c_void, u32) -> HRESULT =
        std::mem::transmute(link.method(3));
    let mut text = [0u16; 1024];
    if get(link.0, text.as_mut_ptr(), text.len() as i32, null_mut(), 0) != 0 {
        return None;
    }
    let end = text.iter().position(|c| *c == 0)?;
    Some(std::os::windows::ffi::OsStringExt::from_wide(&text[..end]))
        .map(|s: std::ffi::OsString| s.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Ole::OleInitialize;
    #[test]
    fn the_search_entry_opens_the_program_and_can_be_moved() {
        let folder = env::temp_dir().join(format!("ban-tray-link-{}", std::process::id()));
        let link = folder.join("Ban-Tray.lnk");
        // Real files, since Windows may look for the target.
        let programs = [
            env::current_exe().unwrap(),
            PathBuf::from(env::var_os("SystemRoot").unwrap()).join("explorer.exe"),
        ];
        unsafe {
            OleInitialize(null_mut());
            assert_eq!(target(&link), None);
            for exe in &programs {
                create(&link, exe).unwrap();
                let found = target(&link).unwrap();
                assert!(found.as_os_str().eq_ignore_ascii_case(exe));
            }
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
    #[test]
    fn a_path_with_spaces_is_quoted() {
        let text = String::from_utf16(&command(Path::new(r"D:\Personal Projects\b.exe"))).unwrap();
        assert_eq!(text, "\"D:\\Personal Projects\\b.exe\"\0");
    }
}
