//! Running programs, closing and opening browsers, startup programs and visual effects.

use crate::browsers::{Browser, Res};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, UpdateKind};

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    pub exe: PathBuf,
    pub cmd: Vec<String>,
    /// Memory only this program has in use now, the number the system's own task manager shows.
    pub memory: u64,
    /// Windows only: what the program asked for, including parts that are compressed or moved to the disk.
    pub reserved: u64,
}

pub struct Computer {
    sys: sysinfo::System,
}

impl Computer {
    pub fn new() -> Self {
        Computer { sys: sysinfo::System::new().expect("this system does not let the app list running programs") }
    }

    /// Keeps names and command lines between calls, so looking again costs little.
    pub fn procs(&mut self) -> Vec<Proc> {
        let what = ProcessRefreshKind::nothing().with_memory().with_cmd(UpdateKind::OnlyIfNotSet).with_exe(UpdateKind::OnlyIfNotSet).without_tasks();
        self.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, what);
        #[cfg(windows)]
        let sizes = sizes();
        #[cfg(windows)]
        let own_memory = |pid: u32, _: &sysinfo::Process| sizes.get(&pid).copied().unwrap_or_default();
        self.sys
            .processes()
            .iter()
            // Ended, but its parent has not noticed yet. It would look like a browser that does not close.
            .filter(|(_, p)| p.status() != sysinfo::ProcessStatus::Zombie)
            .map(|(pid, p)| (pid, p, own_memory(pid.as_u32(), p)))
            .map(|(pid, p, (memory, reserved))| Proc {
                pid: pid.as_u32(),
                parent: p.parent().map_or(0, |p| p.as_u32()),
                name: p.name().to_string_lossy().into_owned(),
                exe: p.exe().map(Path::to_path_buf).unwrap_or_default(),
                cmd: words(p.cmd().iter().map(|a| a.to_string_lossy().into_owned()).collect()),
                memory,
                reserved,
            })
            .collect()
    }

    /// Total and still available memory.
    pub fn memory(&mut self) -> (u64, u64) {
        self.sys.refresh_memory();
        (self.sys.total_memory(), self.sys.available_memory())
    }
}

/// In use and reserved memory of every program. One question to Windows for all of them, because it refuses to
/// open protected programs such as antivirus, and those can be among the largest.
#[cfg(windows)]
fn sizes() -> std::collections::HashMap<u32, (u64, u64)> {
    use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
    const TOO_SMALL: i32 = 0xC0000004u32 as i32;
    let mut out = std::collections::HashMap::new();
    let mut buffer = vec![0u64; 1 << 17];
    loop {
        let (bytes, mut needed) = ((buffer.len() * 8) as u32, 0);
        // SAFETY: Windows writes at most `bytes` bytes into the live buffer.
        let status = unsafe { NtQuerySystemInformation(SystemProcessInformation, buffer.as_mut_ptr().cast(), bytes, &mut needed) };
        match status {
            0 => break,
            // Programs may start in between, so leave some room.
            TOO_SMALL if buffer.len() < 1 << 24 => buffer = vec![0; buffer.len() * 2],
            _ => return out,
        }
    }
    let bytes: Vec<u8> = buffer.iter().flat_map(|n| n.to_ne_bytes()).collect();
    let number = |at: usize| bytes.get(at..at + 8).map_or(0, |b| u64::from_ne_bytes(b.try_into().unwrap()));
    let mut at = 0;
    loop {
        // SYSTEM_PROCESS_INFORMATION on 64-bit Windows: next entry at 0, private working set at 8, number at 80,
        // private bytes at 200.
        out.insert(number(at + 80) as u32, (number(at + 8), number(at + 200)));
        match number(at) as u32 {
            0 => return out,
            next => at += next as usize,
        }
    }
}

#[cfg(target_os = "linux")]
fn own_memory(pid: u32, p: &sysinfo::Process) -> (u64, u64) {
    // size resident shared ..., in pages
    let text = std::fs::read_to_string(format!("/proc/{pid}/statm")).unwrap_or_default();
    let n: Vec<u64> = text.split(' ').filter_map(|n| n.parse().ok()).collect();
    let own = match (n.first(), n.get(1), n.get(2)) {
        // The size of a page follows from the resident size, which sysinfo knows in bytes.
        (_, Some(resident), Some(shared)) if *resident > 0 => (p.memory() as f64 * resident.saturating_sub(*shared) as f64 / *resident as f64) as u64,
        _ => p.memory(),
    };
    (own, 0)
}

#[cfg(target_os = "macos")]
fn own_memory(_: u32, p: &sysinfo::Process) -> (u64, u64) {
    (p.memory(), 0)
}

/// A program and everything it started.
pub fn family(main: u32, procs: &[Proc]) -> Vec<&Proc> {
    let mut out: Vec<&Proc> = procs.iter().filter(|p| p.pid == main).collect();
    let mut i = 0;
    while i < out.len() {
        let parent = out[i].pid;
        out.extend(procs.iter().filter(|p| p.parent == parent && p.pid != parent).filter(|p| !out.iter().any(|o| o.pid == p.pid)).collect::<Vec<_>>());
        i += 1;
    }
    out
}

pub fn on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(program)).find(|p| p.is_file())
}

/// A folder only the user can read.
pub fn private_dir(dir: &Path) -> Res<()> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

// ---------------------------------------------------------------- browsers

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Closed,
    Running(u32),
    /// It runs, but the app cannot tell which program it is, so the user has to close it.
    Unclear,
}

/// On Linux the browser's helpers write their whole command line as one text.
fn words(cmd: Vec<String>) -> Vec<String> {
    match cmd.as_slice() {
        [one] if one.contains(" --type=") => one.split(' ').map(String::from).collect(),
        _ => cmd,
    }
}

fn is_main(p: &Proc) -> bool {
    // The crash reporter names no type on Mac and Linux, and can outlive the browser.
    !p.cmd.is_empty() && !p.cmd[0].contains("crashpad") && !p.cmd.iter().any(|a| a.starts_with("--type="))
}

#[cfg(windows)]
pub fn state(b: &Browser, procs: &[Proc]) -> State {
    let plain = |t: &str| t.replace('/', "\\").trim_matches(['"', '\\']).to_lowercase();
    let same = |a: &str, b: &str| plain(a) == plain(b);
    let data = b.data.to_string_lossy();
    let main = procs.iter().find(|p| {
        is_main(p) && same(&p.exe.to_string_lossy(), &b.launch[0]) && {
            match p.cmd.iter().find_map(|a| a.strip_prefix("--user-data-dir=")) {
                Some(d) => same(d, &data),
                None => !b.custom,
            }
        }
    });
    match main {
        Some(p) => State::Running(p.pid),
        // The browser holds this file while it runs, and Windows removes it afterwards, even after a crash.
        None if b.data.join("lockfile").exists() => State::Unclear,
        None => State::Closed,
    }
}

#[cfg(unix)]
pub fn state(b: &Browser, procs: &[Proc]) -> State {
    // A link named after the computer and the program number: "laptop-1234".
    let Ok(lock) = std::fs::read_link(b.data.join("SingletonLock")) else { return State::Closed };
    let pid: Option<u32> = lock.to_string_lossy().rsplit('-').next().and_then(|p| p.parse().ok());
    let word = if b.name == "Chrome" { "chrom" } else { b.name }.to_lowercase();
    let like = |p: &&Proc| {
        let text = format!("{} {}", p.exe.display(), p.name).to_lowercase();
        is_main(p) && (text.contains(&word) || text.contains("chrom"))
    };
    match procs.iter().filter(like).find(|p| Some(p.pid) == pid) {
        Some(p) => State::Running(p.pid),
        // Flatpak programs count their numbers separately. Otherwise the link is left over from a crash.
        None if procs.iter().any(|p| like(&p)) => State::Unclear,
        None => State::Closed,
    }
}

/// Asks the browser to close the way a shutdown does, which keeps every window for the next start.
pub fn close(b: &Browser, pc: &mut Computer) -> Res<bool> {
    match state(b, &pc.procs()) {
        State::Closed => return Ok(false),
        State::Unclear => return Err(format!("{} is open, but the app cannot close it for you. Close it yourself, then try again.", b.name)),
        State::Running(pid) => end(pid, pc),
    }
    let start = Instant::now();
    // Many profiles on a slow computer need close to a minute.
    while start.elapsed() < Duration::from_secs(90) {
        std::thread::sleep(Duration::from_millis(400));
        if state(b, &pc.procs()) == State::Closed {
            return Ok(true);
        }
    }
    Err(format!("{} did not close. Look for a question in one of its windows, then try again.", b.name))
}

#[cfg(unix)]
fn end(pid: u32, pc: &Computer) {
    if let Some(p) = pc.sys.process(sysinfo::Pid::from_u32(pid)) {
        p.kill_with(sysinfo::Signal::Term);
    }
}

#[cfg(windows)]
fn end(pid: u32, _: &Computer) {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::RestartManager::*;
    use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let none = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut start, mut a, mut b, mut c) = (none, none, none, none);
    // SAFETY: every pointer is to a live local variable of the type the function expects.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return;
        }
        let known = GetProcessTimes(handle, &mut start, &mut a, &mut b, &mut c) != 0;
        CloseHandle(handle);
        let (mut session, mut key) = (0, [0u16; CCH_RM_SESSION_KEY as usize + 1]);
        if known && RmStartSession(&mut session, 0, key.as_mut_ptr()) == 0 {
            // The start time makes sure that a reused number never closes another program.
            let one = RM_UNIQUE_PROCESS { dwProcessId: pid, ProcessStartTime: start };
            if RmRegisterResources(session, 0, std::ptr::null(), 1, &one, 0, std::ptr::null()) == 0 {
                RmShutdown(session, 0, None);
            }
            RmEndSession(session);
        }
    }
}

/// Opens the browser with the windows it had.
pub fn reopen(b: &Browser) -> Res<()> {
    start(&b.launch[0], b.launch[1..].iter().map(String::as_str).chain(["--restore-last-session"]))
}

pub fn open_page(b: &Browser, profile: &str, url: &str) -> Res<()> {
    let p = format!("--profile-directory={profile}");
    start(&b.launch[0], b.launch[1..].iter().map(String::as_str).chain([p.as_str(), url]))
}

fn start<'a>(program: &str, args: impl Iterator<Item = &'a str>) -> Res<()> {
    let mut c = Command::new(program);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.spawn().map(drop).map_err(|e| format!("Could not open {program}: {e}"))
}

// ---------------------------------------------------------------- startup programs

#[derive(Clone, Debug, PartialEq)]
pub struct Startup {
    pub id: String,
    pub name: String,
    pub on: bool,
    /// Protects the computer or runs its hardware.
    pub keep: bool,
    /// Set for everyone who uses this computer, which needs an administrator.
    pub shared: bool,
    pub memory: u64,
}

/// Security, hardware and system helpers. Listed, but the app advises against turning them off.
fn keep(text: &str) -> bool {
    const WORDS: [&str; 33] = [
        "security", "defender", "antivirus", "bitdefender", "bdagent", "kaspersky", "avast", "avg", "eset", "norton", "mcafee", "malwarebytes", "sophos", "vanguard", "vgtray", "firewall", "vpn", "realtek", "rtkaud", "audio", "nvidia", "amd", "intel", "synaptics", "touchpad", "bluetooth",
        "battery", "predator", "nitro", "keyring", "polkit", "password", "gnome-",
    ];
    let text = text.to_lowercase();
    // Whole words, so "amd" does not match "cmd" or "gamdom".
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).collect();
    WORDS.iter().any(|w| if w.len() < 6 { words.contains(w) } else { text.contains(w) })
}

/// The program in a command line: "C:\a b\x.exe" --tray, or C:\a b\x.exe --tray.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn program(command: &str) -> &str {
    let c = command.trim();
    if let Some(rest) = c.strip_prefix('"') {
        return rest.split('"').next().unwrap_or(rest);
    }
    match c.to_ascii_lowercase().find(".exe") {
        Some(at) => &c[..at + 4],
        None => c.split(' ').next().unwrap_or(c),
    }
}

/// Memory of a program and everything it started.
fn memory_of(program: &str, procs: &[Proc]) -> u64 {
    let wanted = program.to_lowercase();
    let is = |p: &Proc| {
        let exe = p.exe.to_string_lossy().to_lowercase();
        !wanted.is_empty() && (exe == wanted || (!wanted.contains(['/', '\\']) && p.exe.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == wanted)))
    };
    let mut seen: Vec<u32> = vec![];
    let mut sum = 0;
    for p in procs.iter().filter(|p| is(p)) {
        for f in family(p.pid, procs) {
            if !seen.contains(&f.pid) {
                seen.push(f.pid);
                sum += f.memory;
            }
        }
    }
    sum
}

#[cfg(windows)]
mod start_up {
    use super::*;
    use winreg::enums::*;
    use winreg::{RegKey, RegValue};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

    /// Windows' own switch, the same as in Task Manager: an odd first byte means off.
    fn on(root: &RegKey, kind: &str, name: &str) -> bool {
        root.open_subkey(format!(r"{APPROVED}\{kind}")).and_then(|k| k.get_raw_value(name)).map_or(true, |v| v.bytes.first().is_none_or(|b| b % 2 == 0))
    }

    pub fn list(procs: &[Proc]) -> Vec<Startup> {
        let (user, all) = (RegKey::predef(HKEY_CURRENT_USER), RegKey::predef(HKEY_LOCAL_MACHINE));
        let mut out = vec![];
        for (root, path, kind, shared) in [(&user, RUN, "Run", false), (&all, RUN, "Run", true), (&all, r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", "Run32", true)] {
            let Ok(key) = root.open_subkey(path) else { continue };
            for (name, _) in key.enum_values().flatten() {
                let command: String = key.get_value(&name).unwrap_or_default();
                if name.is_empty() || command.is_empty() {
                    continue;
                }
                let memory = memory_of(program(&command), procs);
                out.push(Startup { id: format!("{kind}|{name}"), on: on(root, kind, &name), keep: keep(&format!("{name} {command}")), name, shared, memory });
            }
        }
        for (root, var, shared) in [(&user, "APPDATA", false), (&all, "ProgramData", true)] {
            let dir = std::env::var_os(var).map(|d| PathBuf::from(d).join(r"Microsoft\Windows\Start Menu\Programs\Startup"));
            for f in dir.and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten() {
                let file = f.file_name().to_string_lossy().into_owned();
                if !file.eq_ignore_ascii_case("desktop.ini") {
                    let name = Path::new(&file).file_stem().unwrap_or_default().to_string_lossy().into_owned();
                    let memory = memory_of(&format!("{name}.exe"), procs);
                    out.push(Startup { id: format!("StartupFolder|{file}"), on: on(root, "StartupFolder", &file), keep: keep(&name), name, shared, memory });
                }
            }
        }
        out
    }

    pub fn switch(id: &str, on: bool) -> Res<()> {
        let (kind, name) = id.split_once('|').ok_or("unknown startup program")?;
        let mut bytes = vec![if on { 2 } else { 3 }, 0, 0, 0];
        // Windows notes when it was turned off, counted from the year 1601.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos() as u64 / 100 + 116_444_736_000_000_000;
        bytes.extend(if on { 0 } else { now }.to_le_bytes());
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(format!(r"{APPROVED}\{kind}")).map_err(|e| e.to_string())?;
        key.set_raw_value(name, &RegValue { bytes: bytes.into(), vtype: REG_BINARY }).map_err(|e| e.to_string())
    }

    pub const SETTINGS: (&str, &[&str]) = ("explorer", &["ms-settings:startupapps"]);
}

#[cfg(target_os = "linux")]
mod start_up {
    use super::*;

    fn dirs() -> [PathBuf; 2] {
        let home = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".config"));
        [home.join("autostart"), "/etc/xdg/autostart".into()]
    }

    fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
        text.lines().find_map(|l| l.strip_prefix(key)?.trim_start().strip_prefix('=')).map(str::trim)
    }

    pub fn list(procs: &[Proc]) -> Vec<Startup> {
        let mut out: Vec<Startup> = vec![];
        // A file in the user's folder replaces the system's file of the same name.
        for dir in dirs() {
            for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let id = f.file_name().to_string_lossy().into_owned();
                let Ok(text) = std::fs::read_to_string(f.path()) else { continue };
                if !id.ends_with(".desktop") || out.iter().any(|s| s.id == id) {
                    continue;
                }
                let name = value(&text, "Name").unwrap_or(&id).to_string();
                let on = value(&text, "Hidden") != Some("true") && value(&text, "X-GNOME-Autostart-enabled") != Some("false");
                let command = value(&text, "Exec").unwrap_or_default();
                out.push(Startup { keep: keep(&format!("{id} {command}")), memory: memory_of(program(command), procs), id, name, on, shared: false });
            }
        }
        out
    }

    pub fn switch(id: &str, on: bool) -> Res<()> {
        if id.contains('/') {
            return Err("unknown startup program".into());
        }
        let [own, system] = dirs();
        let file = own.join(id);
        let text = std::fs::read_to_string(&file).or_else(|_| std::fs::read_to_string(system.join(id))).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&own).map_err(|e| e.to_string())?;
        std::fs::write(&file, switched(&text, on)).map_err(|e| e.to_string())
    }

    /// Sets the switch in the first group of the file; the groups after it describe menu entries.
    pub fn switched(text: &str, on: bool) -> String {
        let rest: Vec<&str> = text.lines().filter(|l| !l.starts_with("Hidden=") && !l.starts_with("X-GNOME-Autostart-enabled=")).collect();
        let at = rest.iter().position(|l| l.trim() == "[Desktop Entry]").map_or(0, |n| n + 1);
        let mut out: Vec<String> = rest.iter().map(|l| l.to_string()).collect();
        out.insert(at, format!("Hidden={}", !on));
        out.join("\n") + "\n"
    }

    pub const SETTINGS: (&str, &[&str]) = ("gnome-session-properties", &[]);
}

#[cfg(target_os = "macos")]
mod start_up {
    use super::*;

    fn run(program: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(program).args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn domain() -> String {
        format!("gui/{}", run("/usr/bin/id", &["-u"]).unwrap_or_default())
    }

    pub fn list(procs: &[Proc]) -> Vec<Startup> {
        let off = run("/bin/launchctl", &["print-disabled", &domain()]).unwrap_or_default();
        let dir = std::env::home_dir().unwrap_or_default().join("Library/LaunchAgents");
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "plist"));
        files
            .filter_map(|f| {
                let path = f.to_string_lossy();
                let id = run("/usr/bin/plutil", &["-extract", "Label", "raw", &path])?;
                let command = run("/usr/bin/plutil", &["-extract", "ProgramArguments.0", "raw", &path]).or_else(|| run("/usr/bin/plutil", &["-extract", "Program", "raw", &path])).unwrap_or_default();
                let on = !off.lines().any(|l| l.contains(&format!("\"{id}\"")) && (l.ends_with("disabled") || l.ends_with("true")));
                Some(Startup { keep: keep(&format!("{id} {command}")), memory: memory_of(&command, procs), name: id.clone(), id, on, shared: false })
            })
            .collect()
    }

    pub fn switch(id: &str, on: bool) -> Res<()> {
        let done = run("/bin/launchctl", &[if on { "enable" } else { "disable" }, &format!("{}/{id}", domain())]);
        done.map(drop).ok_or_else(|| "macOS did not accept the change".into())
    }

    pub const SETTINGS: (&str, &[&str]) = ("/usr/bin/open", &["x-apple.systempreferences:com.apple.LoginItems-Settings.extension"]);
}

pub fn startup(procs: &[Proc]) -> Vec<Startup> {
    let mut list = start_up::list(procs);
    list.sort_by_key(|s| (!s.on, std::cmp::Reverse(s.memory), s.name.to_lowercase()));
    list
}

/// Only decides what starts next time. Nothing that runs now is closed.
pub fn switch_startup(id: &str, on: bool) -> Res<()> {
    start_up::switch(id, on)?;
    match startup(&[]).iter().find(|s| s.id == id) {
        Some(s) if s.on == on => Ok(()),
        _ => Err("The system did not keep the change.".into()),
    }
}

pub fn startup_settings() -> Res<()> {
    start(start_up::SETTINGS.0, start_up::SETTINGS.1.iter().copied())
}

#[derive(Clone, Debug)]
pub struct Heavy {
    pub name: String,
    pub memory: u64,
    pub reserved: u64,
    pub parts: usize,
}

/// The programs that use the most memory, with everything of the same name added up.
pub fn heaviest(procs: &[Proc]) -> Vec<Heavy> {
    let mut list: Vec<Heavy> = vec![];
    for p in procs {
        let name = p.name.strip_suffix(".exe").unwrap_or(&p.name);
        // macOS names the parts of an app "X Helper (Renderer)".
        let name = name.split(" Helper").next().unwrap_or(name);
        match list.iter_mut().find(|l| l.name == name) {
            Some(l) => (l.memory, l.reserved, l.parts) = (l.memory + p.memory, l.reserved + p.reserved, l.parts + 1),
            None => list.push(Heavy { name: name.into(), memory: p.memory, reserved: p.reserved, parts: 1 }),
        }
    }
    list.sort_by_key(|l| std::cmp::Reverse(l.memory));
    list.truncate(8);
    list
}

// ---------------------------------------------------------------- visual effects

/// The values behind the window effects. None where the system offers no safe switch.
pub fn effects() -> Option<Vec<(String, String)>> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION};
        let themes = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).open_subkey(THEMES);
        let glass = themes.and_then(|k| k.get_value::<u32, _>("EnableTransparency")).unwrap_or(1);
        let mut moving = 1i32;
        // SAFETY: the call writes one BOOL into a live variable.
        unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&mut moving as *mut i32).cast(), 0) };
        Some(vec![("transparency".into(), (glass != 0).to_string()), ("animations".into(), (moving != 0).to_string())])
    }
    #[cfg(target_os = "linux")]
    {
        let out = Command::new("gsettings").args(["get", "org.gnome.desktop.interface", "enable-animations"]).output().ok().filter(|o| o.status.success())?;
        Some(vec![("animations".into(), String::from_utf8_lossy(&out.stdout).trim().to_string())])
    }
    #[cfg(target_os = "macos")]
    None
}

#[cfg(windows)]
const THEMES: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

pub fn set_effects(values: &[(String, String)]) -> Res<()> {
    #[cfg(not(target_os = "macos"))]
    for (name, on) in values {
        let on = on == "true";
        #[cfg(windows)]
        if name == "transparency" {
            let (key, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(THEMES).map_err(|e| e.to_string())?;
            key.set_value("EnableTransparency", &u32::from(on)).map_err(|e| e.to_string())?;
        } else {
            use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETCLIENTAREAANIMATION};
            // SAFETY: this setting takes the value itself in place of a pointer.
            unsafe { SystemParametersInfoW(SPI_SETCLIENTAREAANIMATION, 0, usize::from(on) as *mut _, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) };
        }
        #[cfg(target_os = "linux")]
        if name == "animations" {
            Command::new("gsettings").args(["set", "org.gnome.desktop.interface", "enable-animations", if on { "true" } else { "false" }]).status().map_err(|e| e.to_string())?;
        }
    }
    if effects().is_some_and(|now| now == values) { Ok(()) } else { Err("The system did not keep the change.".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_browser_itself_counts_as_running() {
        let p = |cmd: &[&str]| Proc { pid: 1, parent: 0, name: "chrome".into(), exe: "/opt/chrome".into(), cmd: cmd.iter().map(|c| c.to_string()).collect(), memory: 0, reserved: 0 };
        assert!(is_main(&p(&["/opt/chrome", "--restore-last-session"])));
        assert!(!is_main(&p(&["/opt/chrome", "--type=renderer"])));
        assert!(!is_main(&p(&["/opt/chrome_crashpad_handler", "--monitor-self-annotation=ptype=crashpad-handler"])));
    }

    #[test]
    fn reads_command_lines_written_as_one_text() {
        let all = |t: &[&str]| t.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(words(all(&["/opt/chrome --type=renderer --extension-process"])), all(&["/opt/chrome", "--type=renderer", "--extension-process"]));
        assert_eq!(words(all(&["/a b/chrome"])), all(&["/a b/chrome"]));
    }

    #[test]
    fn finds_the_program_in_a_command() {
        assert_eq!(program(r#""C:\a b\x.exe" --tray"#), r"C:\a b\x.exe");
        assert_eq!(program(r"C:\a b\X.EXE --tray"), r"C:\a b\X.EXE");
        assert_eq!(program("slack -u %U"), "slack");
    }

    #[test]
    fn protects_security_and_hardware_only() {
        for n in ["SecurityHealth", "Bitdefender Agent", "NVIDIA Broadcast", "AMD Software", "gnome-keyring-ssh.desktop"] {
            assert!(keep(n), "{n}");
        }
        for n in ["Spotify cmd.exe", "Slack", "Steam", "Discord Update.exe"] {
            assert!(!keep(n), "{n}");
        }
    }

    #[test]
    fn a_family_is_counted_once() {
        let p = |pid, parent, memory| Proc { pid, parent, memory, exe: "/x/app".into(), ..Default::default() };
        let all = [p(1, 0, 5), p(2, 1, 7), p(3, 2, 11), p(4, 0, 100)];
        assert_eq!(family(1, &all).iter().map(|p| p.memory).sum::<u64>(), 23);
        assert_eq!(memory_of("/x/app", &all), 123);
    }

    #[test]
    fn measures_a_known_amount() {
        let mine = || Computer::new().procs().into_iter().find(|p| p.pid == std::process::id()).unwrap().memory;
        let before = mine();
        let block = std::hint::black_box(vec![1u8; 200 << 20]);
        let grown = mine().saturating_sub(before) >> 20;
        drop(block);
        assert!((150..260).contains(&grown), "200 MB were measured as {grown} MB");
    }

    #[cfg(windows)]
    #[test]
    fn switches_a_windows_startup_program() {
        use winreg::{enums::*, RegKey};
        const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
        let name = format!("LightenTest{}", std::process::id());
        let user = RegKey::predef(HKEY_CURRENT_USER);
        user.create_subkey(RUN).unwrap().0.set_value(&name, &r"C:\none\none.exe").unwrap();
        let id = format!("Run|{name}");
        let state = || startup(&[]).into_iter().find(|s| s.id == id).map(|s| s.on);
        let seen = (state(), switch_startup(&id, false), state(), switch_startup(&id, true), state());
        user.open_subkey_with_flags(RUN, KEY_SET_VALUE).unwrap().delete_value(&name).unwrap();
        user.open_subkey_with_flags(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run", KEY_SET_VALUE).unwrap().delete_value(&name).unwrap();
        assert_eq!(seen, (Some(true), Ok(()), Some(false), Ok(()), Some(true)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn switches_a_linux_startup_file() {
        let file = "[Desktop Entry]\nName=X\nHidden=false\nExec=x\n[Desktop Action a]\nName=Y\n";
        let off = start_up::switched(file, false);
        assert_eq!(off, "[Desktop Entry]\nHidden=true\nName=X\nExec=x\n[Desktop Action a]\nName=Y\n");
        assert!(start_up::switched(&off, true).contains("Hidden=false"));
    }
}
