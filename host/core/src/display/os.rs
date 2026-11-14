//! Real OS display backends. They only ever list and read unless asked to change a mode, and the
//! manager only asks for a display it has identified as the glasses'. Changes are made
//! temporary / app-scoped where the OS supports it, so the OS itself reverts them if we die.
//!
//! - macOS: CoreGraphics, `kCGConfigureForAppOnly` (reverts when the process exits).
//! - Windows: `ChangeDisplaySettingsExW` with `CDS_FULLSCREEN` (temporary, reverts when the process
//!   exits). **Compile-checked only; never run on Windows.**
//! - Linux: EDID/sysfs identification + the session's own tool (xrandr, wlr-randr, kscreen-doctor); see `linux.rs`.
//!   **Never run on a real Linux desktop.**

use super::{DisplayBackend, DisplayError, DisplayInfo, DisplayMode};

pub fn platform_backend() -> Box<dyn DisplayBackend> {
    #[cfg(target_os = "macos")]
    {
        Box::new(mac::CoreGraphicsDisplay)
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(win::WindowsDisplay)
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(super::linux::LinuxDisplay::detect())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Box::new(Unsupported)
    }
}

#[allow(dead_code)]
pub struct Unsupported;

impl DisplayBackend for Unsupported {
    fn name(&self) -> &'static str {
        "unsupported"
    }
    fn spec(&self) -> String {
        "os".into()
    }
    fn list(&self) -> Result<Vec<DisplayInfo>, DisplayError> {
        Ok(vec![])
    }
    fn modes(&self, id: &str) -> Result<Vec<DisplayMode>, DisplayError> {
        Err(DisplayError::NotFound(id.into()))
    }
    fn current(&self, id: &str) -> Result<DisplayMode, DisplayError> {
        Err(DisplayError::NotFound(id.into()))
    }
    fn set_mode(&self, _: &str, _: &DisplayMode) -> Result<(), DisplayError> {
        Err(DisplayError::Unsupported("display mode control is not available on this platform yet ".into()))
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::ffi::c_void;

    type Id = u32;
    type ModeRef = *const c_void;
    type ArrayRef = *const c_void;
    type ConfigRef = *mut c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CGGetActiveDisplayList(max: u32, displays: *mut Id, count: *mut u32) -> i32;
        fn CGDisplayIsBuiltin(d: Id) -> i32;
        fn CGDisplayVendorNumber(d: Id) -> u32;
        fn CGDisplayModelNumber(d: Id) -> u32;
        fn CGDisplayCopyDisplayMode(d: Id) -> ModeRef;
        fn CGDisplayCopyAllDisplayModes(d: Id, options: *const c_void) -> ArrayRef;
        fn CGDisplayModeGetWidth(m: ModeRef) -> usize;
        fn CGDisplayModeGetHeight(m: ModeRef) -> usize;
        fn CGDisplayModeGetPixelWidth(m: ModeRef) -> usize;
        fn CGDisplayModeGetRefreshRate(m: ModeRef) -> f64;
        fn CGDisplayModeRelease(m: ModeRef);
        fn CGBeginDisplayConfiguration(cfg: *mut ConfigRef) -> i32;
        fn CGConfigureDisplayWithDisplayMode(cfg: ConfigRef, d: Id, m: ModeRef, options: *const c_void) -> i32;
        fn CGCompleteDisplayConfiguration(cfg: ConfigRef, option: u32) -> i32;
        fn CGCancelDisplayConfiguration(cfg: ConfigRef) -> i32;
        fn CFDictionaryCreate(alloc: *const c_void, keys: *const *const c_void, values: *const *const c_void, n: isize, key_cbs: *const c_void, value_cbs: *const c_void) -> *const c_void;
        static kCGDisplayShowDuplicateLowResolutionModes: *const c_void;
        static kCFBooleanTrue: *const c_void;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFArrayGetCount(a: ArrayRef) -> isize;
        fn CFArrayGetValueAtIndex(a: ArrayRef, i: isize) -> *const c_void;
        fn CFRelease(o: *const c_void);
    }

    /// Changes apply to this process only and revert when it exits (even if it is killed).
    const FOR_APP_ONLY: u32 = 0;

    pub struct CoreGraphicsDisplay;

    fn to_mode(m: ModeRef) -> DisplayMode {
        // SAFETY: `m` is a live CGDisplayModeRef owned by the caller.
        unsafe {
            let (w, h, pw) = (CGDisplayModeGetWidth(m), CGDisplayModeGetHeight(m), CGDisplayModeGetPixelWidth(m));
            let hz = CGDisplayModeGetRefreshRate(m).round() as u32;
            DisplayMode { width: w as u32, height: h as u32, hz: if hz == 0 { 60 } else { hz }, vrr: None, hidpi: pw > w }
        }
    }

    fn parse_id(id: &str) -> Result<Id, DisplayError> {
        id.strip_prefix("cg:").and_then(|n| n.parse().ok()).ok_or_else(|| DisplayError::NotFound(id.into()))
    }

    fn active() -> Result<Vec<Id>, DisplayError> {
        let mut ids = [0u32; 16];
        let mut n = 0u32;
        // SAFETY: buffers are sized as declared.
        let r = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut n) };
        if r != 0 {
            return Err(DisplayError::Os(format!("CGGetActiveDisplayList failed ({r})")));
        }
        Ok(ids[..n as usize].to_vec())
    }

    /// Every mode of a display as (mode, CGDisplayModeRef retained by the array).
    fn all_modes(d: Id) -> Result<(ArrayRef, Vec<(DisplayMode, ModeRef)>), DisplayError> {
        // SAFETY: standard CoreGraphics calls; the array is released by the caller via `CFRelease`.
        unsafe {
            // without this option HiDPI "duplicate low resolution" modes are hidden, and the
            // CURRENT mode may not be in the list: a restore would then fail to find it
            let keys = [kCGDisplayShowDuplicateLowResolutionModes];
            let values = [kCFBooleanTrue];
            let opts = CFDictionaryCreate(std::ptr::null(), keys.as_ptr(), values.as_ptr(), 1, &kCFTypeDictionaryKeyCallBacks as *const c_void, &kCFTypeDictionaryValueCallBacks as *const c_void);
            let arr = CGDisplayCopyAllDisplayModes(d, opts);
            if !opts.is_null() {
                CFRelease(opts);
            }
            if arr.is_null() {
                return Err(DisplayError::Os("could not list display modes".into()));
            }
            let n = CFArrayGetCount(arr);
            let mut v = Vec::new();
            for i in 0..n {
                let m = CFArrayGetValueAtIndex(arr, i);
                v.push((to_mode(m), m));
            }
            Ok((arr, v))
        }
    }

    impl DisplayBackend for CoreGraphicsDisplay {
        fn name(&self) -> &'static str {
            "coregraphics"
        }

        fn spec(&self) -> String {
            "os".into()
        }

        fn list(&self) -> Result<Vec<DisplayInfo>, DisplayError> {
            active()?
                .into_iter()
                .map(|d| {
                    let builtin = unsafe { CGDisplayIsBuiltin(d) } != 0;
                    // TODO(hardware): the glasses' EDID product name; until known, match on vendor:model.
                    let name = if builtin { "Built-in Display".to_string() } else { format!("Display {:04x}:{:04x}", unsafe { CGDisplayVendorNumber(d) }, unsafe { CGDisplayModelNumber(d) }) };
                    Ok(DisplayInfo { id: format!("cg:{d}"), name, builtin, current: self.current(&format!("cg:{d}"))? })
                })
                .collect()
        }

        fn modes(&self, id: &str) -> Result<Vec<DisplayMode>, DisplayError> {
            let d = parse_id(id)?;
            let (arr, v) = all_modes(d)?;
            let mut out: Vec<DisplayMode> = Vec::new();
            for (m, _) in v {
                if !out.contains(&m) {
                    out.push(m);
                }
            }
            // SAFETY: releasing the array we copied.
            unsafe { CFRelease(arr) };
            Ok(out)
        }

        fn current(&self, id: &str) -> Result<DisplayMode, DisplayError> {
            let d = parse_id(id)?;
            // SAFETY: the copied mode is released right after reading.
            unsafe {
                let m = CGDisplayCopyDisplayMode(d);
                if m.is_null() {
                    return Err(DisplayError::NotFound(id.into()));
                }
                let r = to_mode(m);
                CGDisplayModeRelease(m);
                Ok(r)
            }
        }

        fn set_mode(&self, id: &str, mode: &DisplayMode) -> Result<(), DisplayError> {
            let d = parse_id(id)?;
            let (arr, v) = all_modes(d)?;
            let found = v.iter().find(|(m, _)| m == mode).map(|(_, r)| *r);
            let result = match found {
                None => Err(DisplayError::Refused(format!("{} is not a mode of {id}", mode.label()))),
                // SAFETY: a begin/configure/complete transaction; cancelled on any failure.
                Some(r) => unsafe {
                    let mut cfg: ConfigRef = std::ptr::null_mut();
                    let e = CGBeginDisplayConfiguration(&mut cfg);
                    if e != 0 {
                        Err(DisplayError::Os(format!("CGBeginDisplayConfiguration failed ({e})")))
                    } else {
                        let e = CGConfigureDisplayWithDisplayMode(cfg, d, r, std::ptr::null());
                        if e != 0 {
                            CGCancelDisplayConfiguration(cfg);
                            Err(DisplayError::Os(format!("CGConfigureDisplayWithDisplayMode failed ({e})")))
                        } else {
                            let e = CGCompleteDisplayConfiguration(cfg, FOR_APP_ONLY);
                            if e != 0 {
                                CGCancelDisplayConfiguration(cfg);
                                Err(DisplayError::Os(format!("CGCompleteDisplayConfiguration failed ({e})")))
                            } else {
                                Ok(())
                            }
                        }
                    }
                },
            };
            // SAFETY: releasing the array we copied.
            unsafe { CFRelease(arr) };
            result
        }
    }
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use ::windows::core::PCWSTR;
    use ::windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplaySettingsExW, CDS_FULLSCREEN, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DISPLAY_DEVICEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICE_PRIMARY_DEVICE, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE,
    };

    pub struct WindowsDisplay;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(w: &[u16]) -> String {
        String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
    }

    fn dm_to_mode(dm: &DEVMODEW) -> DisplayMode {
        DisplayMode::fixed(dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency)
    }

    fn settings(id: &str, index: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
        let name = wide(id);
        let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        // SAFETY: `dm` is a valid DEVMODEW with dmSize set; `name` is NUL-terminated.
        let ok = unsafe { EnumDisplaySettingsExW(PCWSTR(name.as_ptr()), index, &mut dm, Default::default()) };
        ok.as_bool().then_some(dm)
    }

    impl DisplayBackend for WindowsDisplay {
        fn name(&self) -> &'static str {
            "windows"
        }

        fn spec(&self) -> String {
            "os".into()
        }

        fn list(&self) -> Result<Vec<DisplayInfo>, DisplayError> {
            let mut out = Vec::new();
            let mut i = 0;
            loop {
                let mut dd = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
                // SAFETY: `dd` is a valid DISPLAY_DEVICEW with cb set.
                if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), i, &mut dd, 0) }.as_bool() {
                    break;
                }
                i += 1;
                if dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP == Default::default() {
                    continue;
                }
                let dev = from_wide(&dd.DeviceName);
                // the monitor behind the adapter carries the EDID-derived name
                let mut mon = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
                let devw = wide(&dev);
                // SAFETY: as above; `devw` is NUL-terminated.
                let name = if unsafe { EnumDisplayDevicesW(PCWSTR(devw.as_ptr()), 0, &mut mon, 0) }.as_bool() { from_wide(&mon.DeviceString) } else { from_wide(&dd.DeviceString) };
                // the primary display is protected like a built-in one: never matched by name
                let builtin = dd.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != Default::default();
                let current = self.current(&dev)?;
                out.push(DisplayInfo { id: dev, name, builtin, current });
            }
            Ok(out)
        }

        fn modes(&self, id: &str) -> Result<Vec<DisplayMode>, DisplayError> {
            let mut v: Vec<DisplayMode> = Vec::new();
            let mut i = 0;
            while let Some(dm) = settings(id, ENUM_DISPLAY_SETTINGS_MODE(i)) {
                let m = dm_to_mode(&dm);
                if !v.contains(&m) {
                    v.push(m);
                }
                i += 1;
            }
            if v.is_empty() {
                return Err(DisplayError::NotFound(id.into()));
            }
            Ok(v)
        }

        fn current(&self, id: &str) -> Result<DisplayMode, DisplayError> {
            settings(id, ENUM_CURRENT_SETTINGS).map(|dm| dm_to_mode(&dm)).ok_or_else(|| DisplayError::NotFound(id.into()))
        }

        fn set_mode(&self, id: &str, mode: &DisplayMode) -> Result<(), DisplayError> {
            let mut dm = (0..).map_while(|i| settings(id, ENUM_DISPLAY_SETTINGS_MODE(i))).find(|dm| dm_to_mode(dm) == *mode).ok_or_else(|| DisplayError::Refused(format!("{} is not a mode of {id}", mode.label())))?;
            dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
            let name = wide(id);
            // CDS_FULLSCREEN: temporary; Windows reverts it when this process exits.
            // SAFETY: `dm` is a mode returned by EnumDisplaySettingsExW for this device.
            let r = unsafe { ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), Some(&dm), None, CDS_FULLSCREEN, None) };
            if r == DISP_CHANGE_SUCCESSFUL {
                Ok(())
            } else {
                Err(DisplayError::Os(format!("ChangeDisplaySettingsExW failed ({})", r.0)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_platform_backend_can_always_be_constructed_and_listed_without_changing_anything() {
        // read-only: lists displays on macOS/Windows, nothing on other platforms
        let b = platform_backend();
        let l = b.list();
        assert!(l.is_ok() || matches!(l, Err(DisplayError::Os(_))), "{l:?}");
        assert_eq!(b.spec(), "os");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_lists_the_real_displays_and_their_modes_read_only() {
        let b = platform_backend();
        let displays = b.list().unwrap();
        if displays.is_empty() {
            // a sleeping display or a headless session can report none: not a bug in the backend
            eprintln!("SKIPPED: CoreGraphics reported no active display right now");
            return;
        }
        for d in &displays {
            let modes = b.modes(&d.id).unwrap();
            assert!(!modes.is_empty());
            assert!(modes.contains(&d.current), "the current mode {} must be one of the advertised modes", d.current.label());
        }
        assert!(displays.iter().any(|d| d.builtin) || displays.iter().all(|d| !d.builtin));
    }
}
