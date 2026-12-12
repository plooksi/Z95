//! Windows colour settings. Other platforms report no accent colour and light theme.

use eframe::egui::Color32;

/// The Windows accent colour, or None when it can't be read.
#[cfg(windows)]
pub fn accent_color() -> Option<Color32> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    // AccentColor is stored as 0xAABBGGRR.
    let value = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\DWM")
        .and_then(|key| key.get_value::<u32, _>("AccentColor"))
        .ok()?;

    let r = (value & 0xFF) as u8;
    let g = ((value >> 8) & 0xFF) as u8;
    let b = ((value >> 16) & 0xFF) as u8;
    Some(Color32::from_rgb(r, g, b))
}

#[cfg(not(windows))]
pub fn accent_color() -> Option<Color32> {
    None
}

/// Whether Windows is using its dark app theme. Used as a fallback for following the
/// system theme when egui/winit did not report one; a missing value means light.
#[cfg(windows)]
pub fn apps_use_dark() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    // AppsUseLightTheme is 0 when Windows uses its dark app theme.
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|key| key.get_value::<u32, _>("AppsUseLightTheme"))
        .map_or(false, |value| value == 0)
}

#[cfg(not(windows))]
pub fn apps_use_dark() -> bool {
    false
}
