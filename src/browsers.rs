//! Finds the browsers and their profiles, and changes, checks and undoes their settings.

use crate::sleeper::{self, Everywhere};
use crate::system::{self, Proc, State};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub type Res<T> = Result<T, String>;

/// Puts idle tabs to sleep. The browsers' own Memory Saver waits far longer.
pub const SLEEPER: &str = "jhnleheckmknfcgijgkadoemagpecfol";

#[derive(Clone, Debug, PartialEq)]
pub struct Browser {
    pub name: &'static str,
    /// Holds "Local State" and one folder for each profile.
    pub data: PathBuf,
    pub launch: Vec<String>,
    /// A data folder given on the command line instead of the usual one.
    pub custom: bool,
}

struct Known {
    name: &'static str,
    windows: (&'static str, &'static str),
    mac: (&'static str, &'static str),
    linux: &'static [(&'static str, &'static str)],
}

/// Program and data folder of each browser. On Linux also as snap; Flatpak programs start through "flatpak run".
const KNOWN: [Known; 5] = [
    Known {
        name: "Chrome",
        windows: (r"Google\Chrome\Application\chrome.exe", r"Google\Chrome\User Data"),
        mac: ("Google Chrome", "Google/Chrome"),
        linux: &[("google-chrome-stable", ".config/google-chrome"), ("com.google.Chrome", ".var/app/com.google.Chrome/config/google-chrome")],
    },
    Known {
        name: "Brave",
        windows: (r"BraveSoftware\Brave-Browser\Application\brave.exe", r"BraveSoftware\Brave-Browser\User Data"),
        mac: ("Brave Browser", "BraveSoftware/Brave-Browser"),
        linux: &[
            ("brave-browser", ".config/BraveSoftware/Brave-Browser"),
            ("brave", "snap/brave/current/.config/BraveSoftware/Brave-Browser"),
            ("com.brave.Browser", ".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser"),
        ],
    },
    Known {
        name: "Edge",
        windows: (r"Microsoft\Edge\Application\msedge.exe", r"Microsoft\Edge\User Data"),
        mac: ("Microsoft Edge", "Microsoft Edge"),
        linux: &[("microsoft-edge-stable", ".config/microsoft-edge"), ("com.microsoft.Edge", ".var/app/com.microsoft.Edge/config/microsoft-edge")],
    },
    Known {
        name: "Chromium",
        windows: (r"Chromium\Application\chrome.exe", r"Chromium\User Data"),
        mac: ("Chromium", "Chromium"),
        linux: &[
            ("chromium", ".config/chromium"),
            ("chromium-browser", ".config/chromium"),
            ("chromium", "snap/chromium/common/chromium"),
            ("org.chromium.Chromium", ".var/app/org.chromium.Chromium/config/chromium"),
        ],
    },
    Known {
        name: "Vivaldi",
        windows: (r"Vivaldi\Application\vivaldi.exe", r"Vivaldi\User Data"),
        mac: ("Vivaldi", "Vivaldi"),
        linux: &[("vivaldi-stable", ".config/vivaldi")],
    },
];

pub fn find() -> Vec<Browser> {
    // For the tests: "name|program|data folder|more arguments...".
    if let Ok(test) = std::env::var("LIGHTEN_BROWSER") {
        let part: Vec<&str> = test.split('|').collect();
        let name = KNOWN.iter().map(|k| k.name).find(|n| *n == part[0]).expect("unknown browser");
        let launch = [part[1].to_string(), format!("--user-data-dir={}", part[2])].into_iter().chain(part[3..].iter().map(|a| a.to_string())).collect();
        return vec![Browser { name, data: part[2].into(), launch, custom: true }];
    }
    let home = std::env::home_dir().unwrap_or_default();
    let mut out = vec![];
    for k in &KNOWN {
        let places: Vec<(Option<Vec<String>>, PathBuf)> = if cfg!(windows) {
            let env = |n: &str| std::env::var_os(n).map(PathBuf::from);
            let exe = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().filter_map(|n| env(n)).map(|d| d.join(k.windows.0)).find(|p| p.is_file());
            vec![(exe.map(|e| vec![e.display().to_string()]), env("LOCALAPPDATA").unwrap_or_default().join(k.windows.1))]
        } else if cfg!(target_os = "macos") {
            let inside = format!("{0}.app/Contents/MacOS/{0}", k.mac.0);
            let exe = [PathBuf::from("/Applications"), home.join("Applications")].iter().map(|d| d.join(&inside)).find(|p| p.is_file());
            vec![(exe.map(|e| vec![e.display().to_string()]), home.join("Library/Application Support").join(k.mac.1))]
        } else {
            k.linux
                .iter()
                .map(|(program, data)| {
                    let start = if data.starts_with(".var/app/") {
                        Some(vec!["flatpak".into(), "run".into(), program.to_string()])
                    } else {
                        system::on_path(program).map(|p| vec![p.display().to_string()])
                    };
                    (start, home.join(data))
                })
                .collect()
        };
        for (launch, data) in places {
            if let (Some(launch), true) = (launch, data.join("Local State").is_file()) {
                if !out.iter().any(|b: &Browser| b.data == data) {
                    out.push(Browser { name: k.name, data, launch, custom: false });
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------- settings

enum Want {
    Is(Value),
    /// A shorter time the user already chose is kept.
    AtMost(i64),
}

struct Setting {
    /// In every profile, or once for the whole browser.
    profile: bool,
    key: &'static str,
    want: Want,
    about: &'static str,
    /// Only with "Save even more", because something visible is lost.
    more: bool,
}

fn settings(browser: &str) -> Vec<Setting> {
    let s = |profile, key, want, about, more| Setting { profile, key, want, about, more };
    let mut list = vec![s(false, "background_mode.enabled", Want::Is(json!(false)), "Stop running after the last window is closed", false)];
    if browser == "Edge" {
        list.extend([
            s(false, "startup_boost.enabled", Want::Is(json!(false)), "Do not load Edge when the computer starts", false),
            s(true, "edge.sleeping_tabs.enabled", Want::Is(json!(true)), "Let unused tabs sleep", false),
            s(true, "edge.sleeping_tabs.threshold", Want::AtMost(300), "Let tabs sleep after 5 minutes", false),
            s(true, "edge.sleeping_tabs.auto_discard_enabled", Want::Is(json!(true)), "Unload tabs that slept for long", false),
        ]);
    } else {
        list.extend([
            s(false, "performance_tuning.high_efficiency_mode.state", Want::Is(json!(2)), "Turn on Memory Saver", false),
            s(false, "performance_tuning.high_efficiency_mode.aggressiveness", Want::Is(json!(2)), "Set Memory Saver to its strongest level", false),
        ]);
    }
    list.push(s(true, "media_router.enable_media_router", Want::Is(json!(false)), "Stop looking for TVs to cast to", true));
    if browser == "Brave" {
        // Without this one Brave turns casting back on at every start.
        list.push(s(true, "brave.enable_media_router_on_restart", Want::Is(json!(false)), "Keep casting off after a restart", true));
    }
    list
}

pub fn get<'a>(file: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(file, |v, k| v.get(k))
}

/// Sets a value, or removes it with None. Refuses to replace something that is not a group of settings.
pub fn set(file: &mut Value, key: &str, to: Option<Value>) -> Res<()> {
    let (groups, last) = key.rsplit_once('.').unwrap_or(("", key));
    let mut at = file;
    for g in groups.split('.').filter(|g| !g.is_empty()) {
        let Value::Object(map) = at else { return Err(format!("{key} has an unexpected form")) };
        if to.is_none() && !map.contains_key(g) {
            return Ok(());
        }
        at = map.entry(g).or_insert_with(|| Value::Object(Map::new()));
    }
    let Value::Object(map) = at else { return Err(format!("{key} has an unexpected form")) };
    match to {
        Some(v) => map.insert(last.into(), v),
        None => map.shift_remove(last),
    };
    Ok(())
}

pub fn read(path: &Path) -> Res<Value> {
    let text = fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let v: Value = serde_json::from_slice(&text).map_err(|e| format!("{} is damaged: {e}", path.display()))?;
    if v.is_object() { Ok(v) } else { Err(format!("{} is damaged", path.display())) }
}

/// Writes next to the file, reads that back, and only then swaps it in, so a power cut cannot leave half a file.
pub fn write(path: &Path, v: &Value) -> Res<()> {
    let e = |e: std::io::Error| format!("Could not write {}: {e}", path.display());
    let new = path.with_extension("lighten-new");
    let done = (|| {
        let mut f = fs::File::create(&new).map_err(e)?;
        if let Ok(old) = fs::metadata(path) {
            fs::set_permissions(&new, old.permissions()).map_err(e)?;
        }
        std::io::Write::write_all(&mut f, &serde_json::to_vec(v).map_err(|e| e.to_string())?).map_err(e)?;
        f.sync_all().map_err(e)?;
        drop(f);
        if read(&new)? != *v {
            return Err(format!("{} did not come back the same, so it was left alone", path.display()));
        }
        fs::rename(&new, path).map_err(e)
    })();
    if done.is_err() {
        let _ = fs::remove_file(&new);
    }
    done
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub file: PathBuf,
    pub key: String,
    pub before: Option<Value>,
    pub after: Value,
    pub about: &'static str,
    pub more: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub dir: String,
    pub name: String,
    pub extensions: usize,
    pub sleeper: bool,
    /// Its windows are open, or were when the browser closed.
    pub open: bool,
}

/// The name the browser itself shows, such as "Work (me@example.com)".
fn title(dir: &str, info: &Value) -> String {
    let text = |k: &str| info[k].as_str().filter(|t| !t.is_empty());
    text("shortcut_name").or(text("name")).unwrap_or(dir).to_string()
}

pub fn profiles(b: &Browser) -> Res<Vec<Profile>> {
    let state = read(&b.data.join("Local State"))?;
    let known = get(&state, "profile.info_cache").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut list: Vec<Profile> = known.iter().map(|(dir, v)| Profile { name: title(dir, v), dir: dir.clone(), ..Default::default() }).collect();
    // "Dipson" and "dipson" are different profiles, so names that look alike also get the account.
    let names: Vec<String> = list.iter().map(|p| p.name.to_lowercase()).collect();
    for (p, name) in list.iter_mut().zip(&names) {
        if names.iter().filter(|n| *n == name).count() > 1 {
            let account = known[&p.dir]["user_name"].as_str().filter(|a| !a.is_empty()).unwrap_or("not signed in");
            p.name = format!("{} ({account})", p.name);
        }
    }
    if list.is_empty() {
        list.push(Profile { dir: "Default".into(), name: "Default".into(), ..Default::default() });
    }
    // The names come from a file, so they must not lead out of the browser's folder.
    list.retain(|p| !p.dir.contains(['/', '\\']) && p.dir != ".." && b.data.join(&p.dir).join("Preferences").is_file());
    for p in &mut list {
        let dirs = fs::read_dir(b.data.join(&p.dir).join("Extensions")).into_iter().flatten().flatten();
        let ids: Vec<String> = dirs.map(|d| d.file_name().to_string_lossy().into_owned()).filter(|n| n.len() == 32).collect();
        p.extensions = ids.len();
        p.sleeper = ids.iter().any(|i| i == SLEEPER);
        p.open = match get(&state, "profile.last_active_profiles").and_then(Value::as_array).filter(|l| !l.is_empty()) {
            Some(list) => list.iter().any(|d| d == p.dir.as_str()),
            None => get(&state, "profile.last_used").and_then(Value::as_str).unwrap_or("Default") == p.dir,
        };
    }
    list.sort_by_key(|p| p.dir.clone());
    Ok(list)
}

/// Every setting that is not yet as it should be.
pub fn plan(b: &Browser, profiles: &[Profile]) -> Res<Vec<Change>> {
    let mut files = vec![(b.data.join("Local State"), false)];
    files.extend(profiles.iter().map(|p| (b.data.join(&p.dir).join("Preferences"), true)));
    let all = settings(b.name);
    let mut out = vec![];
    for (file, profile) in files {
        let now = read(&file)?;
        for s in all.iter().filter(|s| s.profile == profile) {
            let before = get(&now, s.key).cloned();
            let (fine, after) = match &s.want {
                Want::Is(v) => (before.as_ref() == Some(v), v.clone()),
                Want::AtMost(n) => (before.as_ref().and_then(Value::as_i64).is_some_and(|b| b <= *n), json!(n)),
            };
            if !fine {
                out.push(Change { file: file.clone(), key: s.key.into(), before, after, about: s.about, more: s.more });
            }
        }
    }
    Ok(out)
}

/// Copies every file that is about to change. Returns the folder with the copies.
pub fn back_up(files: &[&Path], to: &Path) -> Res<()> {
    system::private_dir(to)?;
    let mut done: Vec<&Path> = vec![];
    for f in files {
        if !done.contains(f) {
            let parent = f.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy();
            let copy = to.join(format!("{}-{parent}-{}", done.len(), f.file_name().unwrap_or_default().to_string_lossy()));
            fs::copy(f, &copy).map_err(|e| format!("Could not back up {}: {e}", f.display()))?;
            done.push(f);
        }
    }
    Ok(())
}

/// The browser must be closed, or it writes its own copy over the changes.
pub fn apply(changes: &[Change]) -> Res<()> {
    edit(changes, |c, _| Some(Some(c.after.clone()))).map(drop)
}

/// Puts the old values back, except where the user chose something else in the meantime. Returns how many it put back.
pub fn revert(changes: &[Change]) -> Res<usize> {
    edit(changes, |c, now| (now == Some(&c.after)).then(|| c.before.clone()))
}

/// What a setting becomes: None leaves it alone, Some(None) removes it.
type Edit = Option<Option<Value>>;

fn edit(changes: &[Change], to: impl Fn(&Change, Option<&Value>) -> Edit) -> Res<usize> {
    let mut files: Vec<&Path> = vec![];
    for c in changes {
        if !files.contains(&c.file.as_path()) {
            files.push(&c.file);
        }
    }
    let mut count = 0;
    for path in files {
        // A profile that was deleted since has nothing to put back.
        if !path.exists() {
            continue;
        }
        let mut v = read(path)?;
        let before = count;
        for c in changes.iter().filter(|c| c.file == path) {
            if let Some(value) = to(c, get(&v, &c.key)) {
                set(&mut v, &c.key, value)?;
                count += 1;
            }
        }
        if count > before {
            write(path, &v)?;
        }
    }
    Ok(count)
}

/// Settings from an earlier run that no longer have the value they were given.
pub fn drifted(changes: &[Change]) -> Vec<&Change> {
    changes.iter().filter(|c| read(&c.file).is_ok_and(|v| get(&v, &c.key) != Some(&c.after))).collect()
}

// ---------------------------------------------------------------- memory

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Memory {
    pub total: u64,
    pub reserved: u64,
    pub pages: u64,
    pub page_count: usize,
    pub extensions: u64,
}

pub fn memory(main: u32, procs: &[Proc]) -> Memory {
    let mut m = Memory::default();
    for p in system::family(main, procs) {
        m.total += p.memory;
        m.reserved += p.reserved;
        if p.cmd.iter().any(|a| a == "--extension-process") {
            m.extensions += p.memory;
        } else if p.cmd.iter().any(|a| a == "--type=renderer") {
            m.pages += p.memory;
            m.page_count += 1;
        }
    }
    m
}

#[derive(Clone, Debug)]
pub struct Seen {
    pub browser: Browser,
    pub state: State,
    pub profiles: Vec<Profile>,
    pub todo: Vec<Change>,
    pub memory: Memory,
    pub error: Option<String>,
    /// Settings this app changed that were changed back since.
    pub lost: Vec<&'static str>,
    /// Whether the tab sleeper is set up for all profiles at once.
    pub everywhere: Everywhere,
    /// After how many minutes tabs sleep then.
    pub minutes: Option<u32>,
}

impl Seen {
    /// Profiles whose tabs stay awake and that will not get the tab sleeper by themselves.
    pub fn awake(&self) -> usize {
        if self.everywhere == Everywhere::On { 0 } else { self.profiles.iter().filter(|p| !p.sleeper).count() }
    }

    pub fn measure(&mut self, procs: &[Proc]) {
        self.state = system::state(&self.browser, procs);
        self.memory = if let State::Running(pid) = self.state { memory(pid, procs) } else { Memory::default() };
    }
}

pub fn look(b: Browser, procs: &[Proc]) -> Seen {
    let found = profiles(&b).and_then(|p| plan(&b, &p).map(|t| (p, t)));
    let (profiles, todo, error) = match found {
        Ok((p, t)) => (p, t, None),
        Err(e) => (vec![], vec![], Some(e)),
    };
    let mut seen = Seen { everywhere: sleeper::state(b.name), minutes: sleeper::minutes(b.name), browser: b, state: State::Closed, profiles, todo, memory: Memory::default(), error, lost: vec![] };
    seen.measure(procs);
    seen
}

/// The description of a setting, for entries read back from the history.
pub fn about(browser: &str, key: &str) -> &'static str {
    settings(browser).iter().find(|s| s.key == key).map_or("A setting", |s| s.about)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn sample(name: &str, browser: &'static str) -> Browser {
        let data = std::env::temp_dir().join(format!("lighten-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        for p in ["Default", "Profile 2"] {
            fs::create_dir_all(data.join(p).join("Extensions")).unwrap();
            fs::write(data.join(p).join("Preferences"), r#"{"zoom":0.30000000000000004,"media_router":{"enable_media_router":true},"name":"Zoë","edge":{"sleeping_tabs":{"threshold":60}}}"#).unwrap();
        }
        fs::create_dir_all(data.join("Default/Extensions").join(SLEEPER)).unwrap();
        fs::write(data.join("Local State"), r#"{"profile":{"info_cache":{"Default":{"name":"Me"},"Profile 2":{"name":"Work"},"../evil":{"name":"x"},"Profile 9":{"name":"Deleted"}}}}"#).unwrap();
        Browser { name: browser, data, launch: vec!["none".into()], custom: true }
    }

    #[test]
    fn changes_are_applied_and_undone_exactly() {
        let b = sample("undo", "Brave");
        let p = profiles(&b).unwrap();
        assert_eq!(p.iter().map(|p| (p.dir.as_str(), p.name.as_str(), p.sleeper)).collect::<Vec<_>>(), [("Default", "Me", true), ("Profile 2", "Work", false)]);
        let files: Vec<_> = ["Local State", "Default/Preferences", "Profile 2/Preferences"].iter().map(|f| b.data.join(f)).collect();
        let old: Vec<_> = files.iter().map(|f| read(f).unwrap()).collect();
        let todo = plan(&b, &p).unwrap();
        assert_eq!(todo.len(), 3 + 2 * 2);
        apply(&todo).unwrap();
        assert!(plan(&b, &p).unwrap().is_empty() && drifted(&todo).is_empty());
        assert_eq!(read(&files[1]).unwrap()["zoom"], json!(0.30000000000000004));
        // The user turns casting back on in one profile: undo must leave that alone.
        let mut v = read(&files[1]).unwrap();
        set(&mut v, "media_router.enable_media_router", Some(json!("theirs"))).unwrap();
        write(&files[1], &v).unwrap();
        assert_eq!(drifted(&todo).len(), 1);
        assert_eq!(revert(&todo).unwrap(), todo.len() - 1);
        assert_eq!(read(&files[1]).unwrap()["media_router"]["enable_media_router"], json!("theirs"));
        let now = read(&files[2]).unwrap();
        assert_eq!((now["zoom"].clone(), now["name"].clone(), now["media_router"].clone()), (old[2]["zoom"].clone(), old[2]["name"].clone(), old[2]["media_router"].clone()));
        assert_eq!(get(&now, "brave.enable_media_router_on_restart"), None);
        fs::remove_dir_all(&b.data).unwrap();
    }

    #[test]
    fn profiles_that_look_alike_can_be_told_apart() {
        let b = sample("names", "Chrome");
        let info = r#"{"profile":{"info_cache":{"Default":{"name":"Sam","user_name":"sam@example.com"},"Profile 2":{"name":"sam","shortcut_name":"sam","user_name":""}}}}"#;
        fs::write(b.data.join("Local State"), info).unwrap();
        assert_eq!(profiles(&b).unwrap().iter().map(|p| p.name.clone()).collect::<Vec<_>>(), ["Sam (sam@example.com)", "sam (not signed in)"]);
        let info = json!({"name": "shop.example", "shortcut_name": "Shop (shop.example)"});
        assert_eq!(title("Profile 7", &info), "Shop (shop.example)");
        fs::remove_dir_all(&b.data).unwrap();
    }

    #[test]
    fn a_shorter_sleeping_time_is_kept_and_damaged_files_are_refused() {
        let b = sample("edge", "Edge");
        let p = profiles(&b).unwrap();
        assert!(!plan(&b, &p).unwrap().iter().any(|c| c.key.ends_with("threshold")));
        let file = b.data.join("Default/Preferences");
        fs::write(&file, r#"{"edge":{"sleeping_tabs":7}}"#).unwrap();
        let todo = plan(&b, &p).unwrap();
        assert!(apply(&todo).is_err(), "a value must not be replaced by a group");
        fs::write(&file, "{oops").unwrap();
        assert!(plan(&b, &p).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{oops");
        fs::remove_dir_all(&b.data).unwrap();
    }
}
