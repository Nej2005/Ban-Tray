//! Light and dark colors, and the choice between them.
use serde::{Deserialize, Serialize};
use std::{fs, path::Path, ptr::null_mut};
use windows_sys::Win32::System::{
    LibraryLoader::{GetProcAddress, LoadLibraryW},
    Registry::*,
};

pub struct Theme {
    pub bg: u32,
    pub card: u32,
    pub hover: u32,
    pub unlit: u32,
    pub ink: u32,
    pub muted: u32,
    /// Marks that are present but not active.
    pub dim: u32,
    /// Secondary text on a surface filled with `ink`.
    pub on_ink: u32,
}
pub static DARK: Theme = Theme {
    bg: 0x0a0a0a,
    card: 0x161616,
    hover: 0x232323,
    unlit: 0x272727,
    ink: 0xf5f5f5,
    muted: 0x8c8c8c,
    dim: 0x4a4a4a,
    on_ink: 0x5c5c5c,
};
pub static LIGHT: Theme = Theme {
    bg: 0xffffff,
    card: 0xf3f3f3,
    hover: 0xe6e6e6,
    unlit: 0xdedede,
    ink: 0x111111,
    muted: 0x636363,
    dim: 0xb8b8b8,
    on_ink: 0xb4b4b4,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Follows the Windows app setting.
    #[default]
    Windows,
    Light,
    Dark,
}
impl Mode {
    pub const ALL: [(Self, &str); 3] = [
        (Self::Windows, "Match Windows"),
        (Self::Light, "Light"),
        (Self::Dark, "Dark"),
    ];
    pub fn light(self) -> bool {
        match self {
            Self::Windows => windows_is_light(),
            Self::Light => true,
            Self::Dark => false,
        }
    }
    pub fn theme(self) -> &'static Theme {
        if self.light() {
            &LIGHT
        } else {
            &DARK
        }
    }
    /// The explicit choice that looks different from what is shown now.
    pub fn opposite(self) -> Self {
        if self.light() {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    theme: Mode,
}
/// An unreadable file only costs the color choice, so it falls back to the default.
pub fn load(path: &Path) -> Mode {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Settings>(&bytes).ok())
        .unwrap_or_default()
        .theme
}
pub fn save(path: &Path, theme: Mode) -> Result<(), String> {
    fs::create_dir_all(path.parent().unwrap())
        .and_then(|_| {
            fs::write(
                path,
                serde_json::to_vec_pretty(&Settings { theme }).unwrap(),
            )
        })
        .map_err(|e| e.to_string())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn windows_is_light() -> bool {
    let (mut value, mut size) = (0u32, 4u32);
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
            wide("AppsUseLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    status == 0 && value != 0
}

/// Colors the native menus. Uxtheme exports SetPreferredAppMode and FlushMenuThemes by ordinal only.
pub unsafe fn color_menus(light: bool) {
    const FORCE_DARK: i32 = 2;
    const FORCE_LIGHT: i32 = 3;
    let library = LoadLibraryW(wide("uxtheme.dll").as_ptr());
    if library.is_null() {
        return;
    }
    if let Some(f) = GetProcAddress(library, 135 as *const u8) {
        let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
        set_mode(if light { FORCE_LIGHT } else { FORCE_DARK });
    }
    if let Some(f) = GetProcAddress(library, 136 as *const u8) {
        let flush: unsafe extern "system" fn() = std::mem::transmute(f);
        flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn luminance(color: u32) -> f64 {
        let part = |shift: u32| {
            let v = (color >> shift & 255) as f64 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
    }
    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    #[test]
    fn text_is_readable_in_both_themes() {
        for t in [&DARK, &LIGHT] {
            for surface in [t.bg, t.card, t.hover] {
                assert!(contrast(t.ink, surface) >= 7.);
                assert!(contrast(t.muted, surface) >= 4.5, "{surface:06x}");
            }
            assert!(contrast(t.on_ink, t.ink) >= 4.5);
        }
    }
    #[test]
    fn the_color_choice_survives_a_restart() {
        let path = std::env::temp_dir().join(format!("ban-tray-test-{}.json", std::process::id()));
        assert_eq!(load(&path), Mode::Windows);
        for (mode, _) in Mode::ALL {
            save(&path, mode).unwrap();
            assert_eq!(load(&path), mode);
            assert_ne!(mode.opposite().light(), mode.light());
        }
        fs::write(&path, "not json").unwrap();
        assert_eq!(load(&path), Mode::Windows);
        fs::remove_file(&path).unwrap();
    }
}
