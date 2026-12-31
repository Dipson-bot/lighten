//! Adds the tab sleeper to all profiles at once, with its settings, the way companies add extensions.
//! Only on Windows, for Chrome and Brave. Edge refuses extensions from Chrome's store this way.

use crate::browsers::Res;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Everywhere {
    #[default]
    Unavailable,
    /// Somebody else manages the extensions of this browser, so this app keeps out.
    Company,
    Off,
    On,
}

/// How long the user can let tabs wait, in minutes. The tab sleeper looks once a minute at most.
pub const RANGE: std::ops::RangeInclusive<u32> = 1..=720;

/// A browser and after how many minutes its tabs sleep, or None without the tab sleeper.
pub type Wish = (String, Option<u32>);

/// Whether the browser handed this time to the tab sleeper of this profile. It keeps the options in a small database:
/// numbered files, the newest last. The value comes one byte after the name in a .log file, and eight in an .ldb file.
pub fn has_options(profile: &std::path::Path, minutes: u32) -> bool {
    let files = std::fs::read_dir(profile.join("Managed Extension Settings").join(crate::browsers::SLEEPER));
    let mut files: Vec<_> = files.into_iter().flatten().flatten().map(|f| f.path()).collect();
    files.sort();
    let newest = files.iter().rev().find_map(|f| {
        let gap = match f.extension()?.to_str()? {
            "log" => 1,
            "ldb" => 8,
            _ => return None,
        };
        let text = std::fs::read(f).ok()?;
        let at = text.windows(6).rposition(|w| w == b"period")? + 6 + gap;
        Some(text.get(at..)?.iter().copied().take_while(u8::is_ascii_digit).collect::<Vec<u8>>())
    });
    newest.is_some_and(|v| v == (minutes * 60).to_string().as_bytes())
}

#[cfg(not(windows))]
pub fn state(_: &str) -> Everywhere {
    Everywhere::Unavailable
}

#[cfg(not(windows))]
pub fn minutes(_: &str) -> Option<u32> {
    None
}

#[cfg(not(windows))]
pub fn switch(_: &[Wish]) -> Res<()> {
    Err("This works only on Windows.".into())
}

#[cfg(not(windows))]
pub fn as_administrator(_: &[String]) -> Res<()> {
    Err("This works only on Windows.".into())
}

#[cfg(windows)]
pub use on_windows::{as_administrator, minutes, state, switch};

#[cfg(windows)]
mod on_windows {
    use super::*;
    use crate::browsers::SLEEPER;
    use winreg::enums::*;
    use winreg::RegKey;

    const STORE: &str = "https://clients2.google.com/service/update2/crx";

    /// Where Windows keeps the rules for a browser.
    fn rules(name: &str) -> Option<&'static str> {
        match name {
            "Chrome" => Some(r"Software\Policies\Google\Chrome"),
            "Brave" => Some(r"Software\Policies\BraveSoftware\Brave"),
            _ => None,
        }
    }

    fn install(path: &str) -> String {
        format!(r"{path}\ExtensionSettings\{SLEEPER}")
    }

    fn options(path: &str) -> String {
        format!(r"{path}\3rdparty\extensions\{SLEEPER}\policy")
    }

    pub fn state(name: &str) -> Everywhere {
        let Some(path) = rules(name) else { return Everywhere::Unavailable };
        let (all, user) = (RegKey::predef(HKEY_LOCAL_MACHINE), RegKey::predef(HKEY_CURRENT_USER));
        match read(&all, path) {
            Everywhere::Off if read(&user, path) != Everywhere::Off => Everywhere::Company,
            s => s,
        }
    }

    /// After how many minutes tabs sleep, when this app set it up.
    pub fn minutes(name: &str) -> Option<u32> {
        let path = rules(name).filter(|_| state(name) == Everywhere::On)?;
        let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(options(path)).ok()?;
        key.get_value::<u32, _>("period").ok().map(|s| s / 60)
    }

    fn read(root: &RegKey, path: &str) -> Everywhere {
        let Ok(key) = root.open_subkey(path) else { return Everywhere::Off };
        let foreign = |n: &str| n.starts_with("ExtensionInstall") || n == "CloudManagementEnrollmentToken";
        let values = key.enum_values().flatten().any(|(n, _)| foreign(&n) || n == "ExtensionSettings");
        let others = key.open_subkey("ExtensionSettings").is_ok_and(|k| k.enum_keys().flatten().any(|n| n != SLEEPER) || k.enum_values().next().is_some());
        if values || others || key.enum_keys().flatten().any(|n| foreign(&n)) {
            return Everywhere::Company;
        }
        match root.open_subkey(install(path)) {
            Err(_) => Everywhere::Off,
            Ok(k) if k.get_value::<String, _>("installation_mode").is_ok_and(|m| m == "normal_installed") => Everywhere::On,
            Ok(_) => Everywhere::Company,
        }
    }

    fn write(root: &RegKey, path: &str, minutes: Option<u32>) -> std::io::Result<()> {
        if let Some(minutes) = minutes {
            // The options first, so the extension never starts without them.
            let (key, _) = root.create_subkey(options(path))?;
            key.set_value("period", &(minutes * 60))?;
            key.set_value("number", &0u32)?;
            let (key, _) = root.create_subkey(install(path))?;
            key.set_value("update_url", &STORE)?;
            // Added by itself, but everyone can still turn it off in their profile.
            return key.set_value("installation_mode", &"normal_installed");
        }
        for gone in [install(path), format!(r"{path}\3rdparty\extensions\{SLEEPER}")] {
            match root.delete_subkey_all(gone) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        // A browser says that it is managed for as long as any of these is left.
        for empty in [r"\ExtensionSettings", r"\3rdparty\extensions", r"\3rdparty", ""] {
            let empty = format!("{path}{empty}");
            if root.open_subkey(&empty).and_then(|k| k.query_info()).is_ok_and(|i| i.sub_keys == 0 && i.values == 0) {
                root.delete_subkey(empty)?;
            }
        }
        Ok(())
    }

    /// The part that needs an administrator. Knows only the browsers above, whatever it is asked.
    /// Each wish looks like "Chrome=5" or "Brave=off".
    pub fn as_administrator(wishes: &[String]) -> Res<()> {
        let all = RegKey::predef(HKEY_LOCAL_MACHINE);
        for wish in wishes {
            let (name, time) = wish.split_once('=').ok_or("Unknown wish.")?;
            let path = rules(name).ok_or("Unknown browser.")?;
            let minutes = if time == "off" { None } else { Some(time.parse().ok().filter(|m| RANGE.contains(m)).ok_or("Unknown time.")?) };
            let skip = if minutes.is_some() { Everywhere::Company } else { Everywhere::Off };
            if state(name) != skip {
                write(&all, path, minutes).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    /// Starts this app once more with the rights to do it, which makes Windows ask the user.
    pub fn switch(wishes: &[Wish]) -> Res<()> {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED};
        use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
        use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
        let wide = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let (verb, exe) = (wide("runas"), wide(&exe.to_string_lossy()));
        let list: Vec<String> = wishes.iter().map(|(name, time)| format!("{name}={}", time.map_or("off".into(), |m| m.to_string()))).collect();
        let args = wide(&format!("--sleeper-set {}", list.join(" ")));
        // SAFETY: every text ends with a zero and lives until the call is over; the handle is closed once.
        unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
            (info.lpVerb, info.lpFile, info.lpParameters) = (verb.as_ptr(), exe.as_ptr(), args.as_ptr());
            if ShellExecuteExW(&mut info) == 0 {
                return Err(if GetLastError() == ERROR_CANCELLED { "Windows got no permission, so the tab sleeper was not changed.".into() } else { "Windows could not ask for permission.".into() });
            }
            if !info.hProcess.is_null() {
                WaitForSingleObject(info.hProcess, INFINITE);
                CloseHandle(info.hProcess);
            }
        }
        if wishes.iter().all(|(n, time)| minutes(n) == *time && (time.is_some() || state(n) == Everywhere::Off)) { Ok(()) } else { Err("Windows did not keep the setting for the tab sleeper.".into()) }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn rules_are_added_removed_and_left_alone_when_a_company_has_some() {
            let root = RegKey::predef(HKEY_CURRENT_USER);
            let path = format!(r"Software\LightenTest{}", std::process::id());
            write(&root, &path, Some(5)).unwrap();
            assert_eq!(read(&root, &path), Everywhere::On);
            write(&root, &path, Some(2)).unwrap();
            assert_eq!(root.open_subkey(options(&path)).unwrap().get_value::<u32, _>("period").unwrap(), 120);
            assert_eq!(root.open_subkey(options(&path)).unwrap().get_value::<u32, _>("number").unwrap(), 0);
            write(&root, &path, None).unwrap();
            assert!(root.open_subkey(&path).is_err(), "nothing is left");

            // Someone else's rules stay.
            let (key, _) = root.create_subkey(&path).unwrap();
            key.set_value("HomepageLocation", &"x").unwrap();
            assert_eq!(read(&root, &path), Everywhere::Off);
            write(&root, &path, Some(5)).unwrap();
            write(&root, &path, None).unwrap();
            assert_eq!(key.get_value::<String, _>("HomepageLocation").unwrap(), "x");
            key.create_subkey("ExtensionInstallForcelist").unwrap();
            assert_eq!(read(&root, &path), Everywhere::Company);
            root.delete_subkey_all(&path).unwrap();
        }
    }
}

#[cfg(test)]
mod options {
    #[test]
    fn are_found_only_when_they_are_there() {
        let profile = std::env::temp_dir().join(format!("lighten-options-{}", std::process::id()));
        let place = profile.join("Managed Extension Settings").join(crate::browsers::SLEEPER);
        assert!(!super::has_options(&profile, 5));
        std::fs::create_dir_all(&place).unwrap();
        std::fs::write(place.join("000003.log"), "").unwrap();
        assert!(!super::has_options(&profile, 5));
        std::fs::write(place.join("000003.log"), "\x01number\x010\x06period\x03300").unwrap();
        assert!(super::has_options(&profile, 5));
        // Changed to 2 minutes later.
        std::fs::write(place.join("000003.log"), "\x06period\x03300\x01number\x010\x06period\x03120").unwrap();
        assert!(super::has_options(&profile, 2) && !super::has_options(&profile, 5));
        // Later the browser moves them to another file, and names them in a list without their values.
        std::fs::write(place.join("000006.log"), "").unwrap();
        std::fs::remove_file(place.join("000003.log")).unwrap();
        std::fs::write(place.join("000005.ldb"), b"\x00\x0e\x01number\x01\x01\0\0\0\0\0\x000\x00\x0e\x03period\x01\x02\0\0\0\0\0\x00300\0\0\0\0").unwrap();
        std::fs::write(place.join("MANIFEST-000004"), b"\x0eperiod\x01\x02\0\0\0\0\0\0").unwrap();
        assert!(super::has_options(&profile, 5) && !super::has_options(&profile, 2));
        std::fs::remove_dir_all(profile).unwrap();
    }
}
