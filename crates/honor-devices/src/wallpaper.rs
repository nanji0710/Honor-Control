//! Light/dark desktop wallpaper switching.
//!
//! The flip is observed, not requested: Windows writes `AppsUseLightTheme`
//! and broadcasts a preference change, which the host forwards here. Setting
//! a picture uses `SystemParametersInfoW(SPI_SETDESKWALLPAPER)` on a
//! background thread (it blocks for about 200 ms) and skips the call when the
//! shell already shows the chosen path.

use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperSwitch {
    /// The picture changed.
    Switched,
    /// The desktop already showed that picture.
    AlreadyThere,
    /// No picture has been chosen for this mode yet.
    NotChosen,
    /// The chosen file is gone.
    Missing,
    /// Windows refused the change.
    Failed,
    /// Wallpaper sync was turned off before the switch ran.
    Disabled,
}

const WALLPAPERS_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Wallpapers";
const HISTORY_PREFIX: &str = "BackgroundHistoryPath";
const HISTORY_SLOTS: usize = 5;
const BACKGROUND_PICTURE: u32 = 0;
const BACKGROUND_SLIDESHOW: u32 = 2;
const PERSONALIZE_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const APPS_USE_LIGHT_THEME: &str = "AppsUseLightTheme";
const PATH_CHARACTERS: usize = 1024;

/// True when the desktop picture should be reconciled at startup: sync is on,
/// the screen is not a slideshow, and the desktop still shows the picture of
/// the opposite theme while a picture is configured for the current one.
pub fn should_reconcile_at_startup(
    sync_enabled: bool,
    is_dark: bool,
    is_slideshow: bool,
    current_wallpaper: Option<&str>,
    light_path: Option<&str>,
    dark_path: Option<&str>,
) -> bool {
    if !sync_enabled || is_slideshow {
        return false;
    }
    let Some(current) = current_wallpaper.filter(|value| !value.trim().is_empty()) else {
        return false;
    };
    let (target, opposite) = if is_dark {
        (dark_path, light_path)
    } else {
        (light_path, dark_path)
    };
    let Some(target) = target.filter(|value| !value.trim().is_empty()) else {
        return false;
    };
    let Some(opposite) = opposite.filter(|value| !value.trim().is_empty()) else {
        return false;
    };
    current.eq_ignore_ascii_case(opposite) && !current.eq_ignore_ascii_case(target)
}

pub fn should_apply_wallpaper(require_enabled: bool, sync_enabled: bool) -> bool {
    !require_enabled || sync_enabled
}

/// Pure decision for putting a picture on screen. Split out so tests can cover
/// the ordering of disabled/not-chosen/missing/already-there checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WallpaperAction {
    Disabled,
    NotChosen,
    Missing,
    AlreadyThere,
    Apply(String),
}

pub fn plan_wallpaper_switch(
    require_enabled: bool,
    sync_enabled: bool,
    is_dark: bool,
    current_wallpaper: Option<&str>,
    light_path: Option<&str>,
    dark_path: Option<&str>,
    file_exists: impl Fn(&str) -> bool,
) -> WallpaperAction {
    if !should_apply_wallpaper(require_enabled, sync_enabled) {
        return WallpaperAction::Disabled;
    }
    let path = if is_dark { dark_path } else { light_path };
    let Some(path) = path.filter(|value| !value.is_empty()) else {
        return WallpaperAction::NotChosen;
    };
    if !file_exists(path) {
        return WallpaperAction::Missing;
    }
    if let Some(current) = current_wallpaper {
        if current.eq_ignore_ascii_case(path) {
            return WallpaperAction::AlreadyThere;
        }
    }
    WallpaperAction::Apply(path.to_string())
}

/// The picture currently shown on the desktop, or `None` when the shell
/// reports none. Read through the same API that sets it.
#[cfg(windows)]
pub fn desktop_wallpaper_current() -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut buffer = vec![0u16; PATH_CHARACTERS];
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            PATH_CHARACTERS as u32,
            Some(buffer.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if result.is_err() {
        return None;
    }
    let path = crate::win::from_wide(&buffer);
    if path.trim().is_empty() {
        None
    } else {
        Some(path)
    }
}

#[cfg(not(windows))]
pub fn desktop_wallpaper_current() -> Option<String> {
    None
}

/// Whether the desktop is showing a slideshow (which setting a picture ends).
pub fn desktop_wallpaper_is_slideshow() -> bool {
    #[cfg(windows)]
    {
        crate::win::read_dword_value(
            windows::Win32::System::Registry::HKEY_CURRENT_USER,
            WALLPAPERS_PATH,
            "BackgroundType",
        ) == Some(BACKGROUND_SLIDESHOW)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Whether the desktop shows one picture (as opposed to a colour/slideshow).
pub fn desktop_wallpaper_is_single_picture() -> bool {
    #[cfg(windows)]
    {
        match crate::win::read_dword_value(
            windows::Win32::System::Registry::HKEY_CURRENT_USER,
            WALLPAPERS_PATH,
            "BackgroundType",
        ) {
            None => true,
            Some(value) => value == BACKGROUND_PICTURE,
        }
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Recent desktop pictures (newest first), excluding files that no longer exist.
pub fn desktop_wallpaper_recent() -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for slot in 0..HISTORY_SLOTS {
        let name = format!("{HISTORY_PREFIX}{slot}");
        #[cfg(windows)]
        let path = crate::win::read_string_value(
            windows::Win32::System::Registry::HKEY_CURRENT_USER,
            WALLPAPERS_PATH,
            &name,
        )
        .unwrap_or_default();
        #[cfg(not(windows))]
        let path = {
            let _ = &name;
            String::new()
        };
        if path.is_empty() || !std::path::Path::new(&path).is_file() {
            continue;
        }
        if !result
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&path))
        {
            result.push(path);
        }
    }
    result
}

/// Sets the desktop picture. Blocks for about a fifth of a second.
#[cfg(windows)]
pub fn try_apply_desktop_wallpaper(path: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let wide = crate::win::wide(path);
    let flags = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(SPIF_UPDATEINIFILE.0 | SPIF_SENDCHANGE.0);
    unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(wide.as_ptr() as *mut core::ffi::c_void),
            flags,
        )
    }
    .is_ok()
}

#[cfg(not(windows))]
pub fn try_apply_desktop_wallpaper(_path: &str) -> bool {
    false
}

/// Windows light/dark preference (`AppsUseLightTheme == 0`).
pub fn system_theme_is_dark() -> bool {
    #[cfg(windows)]
    {
        crate::win::read_dword_value(
            windows::Win32::System::Registry::HKEY_CURRENT_USER,
            PERSONALIZE_PATH,
            APPS_USE_LIGHT_THEME,
        ) == Some(0)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

static APPLYING: Mutex<()> = Mutex::new(());

/// Puts the picture chosen for the mode in effect now on screen. Blocks for
/// about a fifth of a second, so callers run it on a background thread.
pub fn switch_to_current_mode(
    require_enabled: bool,
    sync_enabled: bool,
    light_path: Option<&str>,
    dark_path: Option<&str>,
) -> WallpaperSwitch {
    let applying = APPLYING.lock();
    let result = (|| {
        let is_dark = system_theme_is_dark();
        let current = desktop_wallpaper_current();
        let action = plan_wallpaper_switch(
            require_enabled,
            sync_enabled,
            is_dark,
            current.as_deref(),
            light_path,
            dark_path,
            |path| std::path::Path::new(path).is_file(),
        );
        match action {
            WallpaperAction::Disabled => WallpaperSwitch::Disabled,
            WallpaperAction::NotChosen => WallpaperSwitch::NotChosen,
            WallpaperAction::Missing => WallpaperSwitch::Missing,
            WallpaperAction::AlreadyThere => WallpaperSwitch::AlreadyThere,
            WallpaperAction::Apply(path) => {
                if try_apply_desktop_wallpaper(&path) {
                    WallpaperSwitch::Switched
                } else {
                    WallpaperSwitch::Failed
                }
            }
        }
    })();
    drop(applying);
    result
}

/// Startup reconciliation: remembers the mode and switches only when the
/// desktop still shows the opposite configured wallpaper.
pub fn reconcile_at_startup(
    sync_enabled: bool,
    light_path: Option<&str>,
    dark_path: Option<&str>,
) -> Option<WallpaperSwitch> {
    if !should_reconcile_at_startup(
        sync_enabled,
        system_theme_is_dark(),
        desktop_wallpaper_is_slideshow(),
        desktop_wallpaper_current().as_deref(),
        light_path,
        dark_path,
    ) {
        return None;
    }
    Some(switch_to_current_mode(
        true,
        sync_enabled,
        light_path,
        dark_path,
    ))
}

/// Tracks the last observed light/dark value so bursts of preference-change
/// events only trigger one switch.
pub struct WallpaperSync {
    last_dark: Mutex<Option<bool>>,
}

impl Default for WallpaperSync {
    fn default() -> Self {
        Self::new()
    }
}

impl WallpaperSync {
    pub fn new() -> Self {
        Self {
            last_dark: Mutex::new(None),
        }
    }

    /// Remembers the current mode at launch.
    pub fn remember_launch_mode(&self) -> bool {
        let dark = system_theme_is_dark();
        if let Ok(mut last) = self.last_dark.lock() {
            *last = Some(dark);
        }
        dark
    }

    /// Called from the system preference event. Returns `Some(dark)` only when
    /// the value differs from the last observed one.
    pub fn observe(&self) -> Option<bool> {
        let dark = system_theme_is_dark();
        let Ok(mut last) = self.last_dark.lock() else {
            return None;
        };
        if *last == Some(dark) {
            return None;
        }
        *last = Some(dark);
        Some(dark)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_reconciliation_rules() {
        let light = Some(r"C:\pics\light.jpg");
        let dark = Some(r"C:\pics\dark.jpg");
        // Dark mode, desktop still on the light picture: reconcile.
        assert!(should_reconcile_at_startup(
            true,
            true,
            false,
            Some(r"C:\pics\light.jpg"),
            light,
            dark
        ));
        // Light mode, desktop on the dark picture: reconcile.
        assert!(should_reconcile_at_startup(
            true,
            false,
            false,
            Some(r"C:\pics\dark.jpg"),
            light,
            dark
        ));
        // Already correct.
        assert!(!should_reconcile_at_startup(
            true,
            true,
            false,
            Some(r"C:\pics\dark.jpg"),
            light,
            dark
        ));
        // Sync disabled, slideshow, missing pictures, manual wallpaper.
        assert!(!should_reconcile_at_startup(
            false,
            true,
            false,
            Some(r"C:\pics\light.jpg"),
            light,
            dark
        ));
        assert!(!should_reconcile_at_startup(
            true,
            true,
            true,
            Some(r"C:\pics\light.jpg"),
            light,
            dark
        ));
        assert!(!should_reconcile_at_startup(
            true,
            true,
            false,
            Some(r"C:\manual.jpg"),
            light,
            dark
        ));
        assert!(!should_reconcile_at_startup(
            true,
            true,
            false,
            None,
            light,
            dark
        ));
        assert!(!should_reconcile_at_startup(
            true,
            true,
            false,
            Some(r"C:\pics\light.jpg"),
            light,
            None
        ));
        // Case-insensitive comparison.
        assert!(should_reconcile_at_startup(
            true,
            true,
            false,
            Some(r"c:\PICS\LIGHT.JPG"),
            light,
            dark
        ));
    }

    #[test]
    fn apply_gate() {
        assert!(should_apply_wallpaper(false, false));
        assert!(should_apply_wallpaper(true, true));
        assert!(!should_apply_wallpaper(true, false));
        assert!(should_apply_wallpaper(false, true));
    }

    #[test]
    fn switch_plan_ordering() {
        let exists = |path: &str| path.starts_with(r"C:\pics\");
        // Disabled wins over everything.
        assert_eq!(
            plan_wallpaper_switch(
                true,
                false,
                true,
                Some(r"C:\pics\dark.jpg"),
                Some(r"C:\pics\light.jpg"),
                Some(r"C:\pics\dark.jpg"),
                exists
            ),
            WallpaperAction::Disabled
        );
        // Not chosen for the active mode.
        assert_eq!(
            plan_wallpaper_switch(
                true,
                true,
                true,
                None,
                Some(r"C:\pics\light.jpg"),
                None,
                exists
            ),
            WallpaperAction::NotChosen
        );
        // Missing file is detected before AlreadyThere.
        assert_eq!(
            plan_wallpaper_switch(
                true,
                true,
                true,
                Some(r"C:\gone.jpg"),
                Some(r"C:\pics\light.jpg"),
                Some(r"C:\gone.jpg"),
                exists
            ),
            WallpaperAction::Missing
        );
        // Already showing the target (case-insensitive).
        assert_eq!(
            plan_wallpaper_switch(
                true,
                true,
                false,
                Some(r"c:\PICS\LIGHT.JPG"),
                Some(r"C:\pics\light.jpg"),
                Some(r"C:\pics\dark.jpg"),
                exists
            ),
            WallpaperAction::AlreadyThere
        );
        // Otherwise apply the mode's path.
        assert_eq!(
            plan_wallpaper_switch(
                true,
                true,
                true,
                Some(r"C:\pics\light.jpg"),
                Some(r"C:\pics\light.jpg"),
                Some(r"C:\pics\dark.jpg"),
                exists
            ),
            WallpaperAction::Apply(r"C:\pics\dark.jpg".to_string())
        );
        // require_enabled = false ignores the enabled flag.
        assert_eq!(
            plan_wallpaper_switch(
                false,
                false,
                true,
                None,
                Some(r"C:\pics\light.jpg"),
                Some(r"C:\pics\dark.jpg"),
                exists
            ),
            WallpaperAction::Apply(r"C:\pics\dark.jpg".to_string())
        );
    }

    #[test]
    fn observe_deduplicates_identical_values() {
        let sync = WallpaperSync::new();
        let _ = sync.remember_launch_mode();
        // Reading again with unchanged registry yields None.
        assert_eq!(sync.observe(), None);
    }
}
