//! Windows 11 Mica backdrop, and the system settings that decide whether it may be shown.
//!
//! Mica is shown only when the device supports it, the user's saved preference is on,
//! transparency effects are enabled in Windows, and battery saver is off. The window is
//! created transparent only on devices that can show Mica, and the app paints opaque
//! surfaces whenever Mica is off, so the window never looks see-through.

use std::time::{Duration, Instant};

/// How often the system settings are re-read while the app is open.
pub const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Why Mica is or isn't available right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicaStatus {
    /// This device can't show Mica (it isn't Windows 11 22H2 or later).
    Unsupported,
    /// Transparency effects are turned off in Windows.
    TransparencyOff,
    /// Battery saver is on.
    BatterySaver,
    /// Mica can be shown, subject to the user's preference.
    Available,
}

/// Whether this device can show Mica (Windows 11 22H2 or later).
pub fn device_supports_mica() -> bool {
    platform::device_supports_mica()
}

/// The native window handle, if the platform provides one.
#[cfg(windows)]
pub fn window_handle(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

#[cfg(not(windows))]
pub fn window_handle(_cc: &eframe::CreationContext<'_>) -> Option<isize> {
    None
}

pub struct Backdrop {
    hwnd: Option<isize>,
    supported: bool,
    active: bool,
    status: MicaStatus,
    system_dark: bool,
    dark: Option<bool>,
    last_poll: Option<Instant>,
}

impl Backdrop {
    pub fn new(hwnd: Option<isize>) -> Self {
        let supported = hwnd.is_some() && device_supports_mica();
        let mut backdrop = Self {
            hwnd,
            supported,
            active: false,
            status: MicaStatus::Unsupported,
            system_dark: false,
            dark: None,
            last_poll: None,
        };
        backdrop.status = backdrop.read_status();
        backdrop.system_dark = platform::apps_use_dark();
        backdrop
    }

    /// The current reason Mica is or isn't available.
    pub fn status(&self) -> MicaStatus {
        self.status
    }

    /// Whether Mica is actually being shown right now.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Whether Windows is using its dark app theme.
    pub fn system_dark(&self) -> bool {
        self.system_dark
    }

    fn read_status(&self) -> MicaStatus {
        if !self.supported {
            MicaStatus::Unsupported
        } else if !platform::transparency_enabled() {
            MicaStatus::TransparencyOff
        } else if platform::battery_saver_on() {
            MicaStatus::BatterySaver
        } else {
            MicaStatus::Available
        }
    }

    /// Keeps the title bar in step with the app's light or dark mode.
    pub fn set_dark(&mut self, dark: bool) {
        if !self.supported || self.dark == Some(dark) {
            return;
        }
        if let Some(hwnd) = self.hwnd {
            platform::set_dark_title_bar(hwnd, dark);
        }
        self.dark = Some(dark);
    }

    /// Re-reads the system settings at most once per `POLL_INTERVAL`, then switches Mica
    /// to match `preference` (the user's saved choice). Returns true when Mica changed.
    pub fn poll(&mut self, preference: bool) -> bool {
        if self.last_poll.is_some_and(|t| t.elapsed() < POLL_INTERVAL) {
            return false;
        }
        self.last_poll = Some(Instant::now());
        self.system_dark = platform::apps_use_dark();
        self.status = self.read_status();

        let Some(hwnd) = self.hwnd else {
            return false;
        };

        let want = preference && self.status == MicaStatus::Available;
        if want == self.active {
            return false;
        }

        let applied = platform::set_mica(hwnd, want);
        if want && !applied {
            // The device refused Mica, so stop trying and stay opaque.
            self.supported = false;
            let _ = platform::set_mica(hwnd, false);
            self.status = MicaStatus::Unsupported;
        }

        let now_active = want && applied;
        let changed = now_active != self.active;
        self.active = now_active;
        changed
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows_sys::Win32::System::Power::GetSystemPowerStatus;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;

    // Declared here rather than imported, because windows-sys does not export it from
    // Graphics::Dwm. It is provided by dwmapi.dll.
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmExtendFrameIntoClientArea(hwnd: *mut c_void, margins: *const Margins) -> i32;
    }

    // Values from the DWM and Win32 headers.
    const DWMWA_USE_IMMERSIVE_DARK_MODE: i32 = 20;
    const DWMWA_SYSTEMBACKDROP_TYPE: i32 = 38;
    const DWMSBT_NONE: i32 = 1;
    const DWMSBT_MAINWINDOW: i32 = 2;

    /// Same layout as the Win32 MARGINS struct.
    #[repr(C)]
    struct Margins {
        left: i32,
        right: i32,
        top: i32,
        bottom: i32,
    }

    /// Same layout as the Win32 SYSTEM_POWER_STATUS struct.
    #[repr(C)]
    #[derive(Default)]
    struct PowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    fn set_attribute(hwnd: isize, attribute: i32, value: i32) -> bool {
        // SAFETY: `hwnd` is this window's own handle, and `value` outlives the call.
        unsafe {
            DwmSetWindowAttribute(
                hwnd as *mut c_void,
                attribute as _,
                &value as *const i32 as *const c_void,
                std::mem::size_of::<i32>() as u32,
            ) >= 0
        }
    }

    /// Mica needs Windows 11 22H2 (build 22621) for the documented backdrop attribute.
    pub fn device_supports_mica() -> bool {
        build_number().is_some_and(|build| build >= 22621)
    }

    fn build_number() -> Option<u32> {
        RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
            .ok()?
            .get_value::<String, _>("CurrentBuildNumber")
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    /// The "Transparency effects" switch in Settings. Defaults to on if the value is missing.
    pub fn transparency_enabled() -> bool {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|key| key.get_value::<u32, _>("EnableTransparency"))
            .map_or(true, |value| value != 0)
    }

    /// AppsUseLightTheme is 0 when Windows uses its dark app theme. A missing value means light.
    pub fn apps_use_dark() -> bool {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|key| key.get_value::<u32, _>("AppsUseLightTheme"))
            .map_or(false, |value| value == 0)
    }

    /// Battery saver reports SystemStatusFlag == 1 on Windows 10 1709 and later.
    pub fn battery_saver_on() -> bool {
        let mut status = PowerStatus::default();
        // SAFETY: PowerStatus has the same layout as SYSTEM_POWER_STATUS.
        let ok = unsafe { GetSystemPowerStatus(&mut status as *mut PowerStatus as *mut _) } != 0;
        ok && status.system_status_flag == 1
    }

    /// Turns the system backdrop on or off. Returns false if the change was refused.
    pub fn set_mica(hwnd: isize, on: bool) -> bool {
        let backdrop = if on { DWMSBT_MAINWINDOW } else { DWMSBT_NONE };
        // -1 extends the frame across the whole window (needed for the backdrop to show).
        // 0 restores the normal opaque frame.
        let m = if on { -1 } else { 0 };
        let margins = Margins {
            left: m,
            right: m,
            top: m,
            bottom: m,
        };

        let backdrop_ok = set_attribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, backdrop);
        // SAFETY: `hwnd` is this window's own handle, and `margins` outlives the call.
        let frame_ok = unsafe { DwmExtendFrameIntoClientArea(hwnd as *mut c_void, &margins) >= 0 };
        backdrop_ok && frame_ok
    }

    pub fn set_dark_title_bar(hwnd: isize, dark: bool) {
        set_attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, dark as i32);
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn device_supports_mica() -> bool {
        false
    }

    pub fn transparency_enabled() -> bool {
        true
    }

    pub fn apps_use_dark() -> bool {
        true
    }

    pub fn battery_saver_on() -> bool {
        false
    }

    pub fn set_mica(_hwnd: isize, _on: bool) -> bool {
        false
    }

    pub fn set_dark_title_bar(_hwnd: isize, _dark: bool) {}
}
