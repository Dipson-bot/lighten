//! Updates from GitHub Releases: looks for a newer version, checks the file, swaps it in, and goes back if it fails.

use crate::actions::folder;
use crate::browsers::{self, Res};
use crate::system::private_dir;
use self_update::{version::cmp_versions, Download};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPO: &str = "Dipson-bot/lighten";
/// One version is tried this often. After that only the button tries it again.
const TRIES: u64 = 3;
/// Far more than any release has. Stops a wrong answer from filling the disk.
const LARGEST: u64 = 200 << 20;

/// The file for this system. The names must be the same in every release; the build workflow uses them too.
const FILE: &str = if cfg!(windows) {
    "Lighten-Windows-x64.zip"
} else if cfg!(target_os = "macos") {
    if cfg!(target_arch = "aarch64") { "Lighten-Mac-Apple-Silicon.zip" } else { "Lighten-Mac-Intel.zip" }
} else if cfg!(target_arch = "aarch64") {
    "Lighten-Linux-arm64.tar.gz"
} else {
    "Lighten-Linux-x64.tar.gz"
};
/// What is inside that file.
const INSIDE: &str = if cfg!(windows) { "Lighten.exe" } else if cfg!(target_os = "macos") { "Lighten.app" } else { "lighten" };

/// Where to ask, where files may come from, and how long to wait. The tests use a server on this computer instead.
struct Source {
    api: String,
    files: String,
    first: Duration,
    again: Duration,
    retry: Duration,
    quiet: Duration,
}

fn source() -> &'static Source {
    static SOURCE: OnceLock<Source> = OnceLock::new();
    SOURCE.get_or_init(|| {
        let s = |n| Duration::from_secs(n);
        match std::env::var("LIGHTEN_UPDATE_SERVER") {
            Ok(own) if own.starts_with("http://127.0.0.1:") => Source { api: format!("{own}/latest"), files: format!("{own}/files/"), first: s(1), again: s(4), retry: s(4), quiet: s(3) },
            _ => Source {
                // GitHub allows 60 questions an hour for one internet connection, so this must stay rare.
                api: format!("https://api.github.com/repos/{REPO}/releases/latest"),
                files: format!("https://github.com/{REPO}/releases/download/"),
                first: s(20),
                again: s(2 * 60 * 60),
                retry: s(10 * 60),
                quiet: s(60),
            },
        }
    })
}

/// How long nobody may have touched the window before it restarts by itself.
pub fn quiet() -> Duration {
    source().quiet
}

// ---------------------------------------------------------------- finding

#[derive(Clone, Debug, PartialEq)]
struct Release {
    version: String,
    url: String,
    size: u64,
    sha256: String,
}

/// The release in GitHub's answer when it is newer than `current` and meant for everyone.
fn pick(answer: &Value, current: &str, files: &str) -> Res<Option<Release>> {
    let tag = answer["tag_name"].as_str().ok_or("GitHub's answer has an unexpected form.")?;
    let version = tag.strip_prefix('v').unwrap_or(tag);
    if answer["draft"] != json!(false) || answer["prerelease"] != json!(false) || version.contains('-') {
        return Ok(None);
    }
    if cmp_versions(version, current).map_err(|_| format!("\"{tag}\" is not a version number."))?.is_le() {
        return Ok(None);
    }
    let file = answer["assets"].as_array().into_iter().flatten().find(|a| a["name"] == FILE).ok_or_else(|| format!("Version {version} has no file for this system."))?;
    let url = file["browser_download_url"].as_str().filter(|u| u.starts_with(files)).ok_or("The file is not from this app's releases.")?;
    let size = file["size"].as_u64().filter(|s| (1..=LARGEST).contains(s)).ok_or("The size of the file is missing or wrong.")?;
    let sha256 = file["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).filter(|d| d.len() == 64).ok_or("GitHub lists no SHA-256 for the file, so it was not used.")?;
    Ok(Some(Release { version: version.into(), url: url.into(), size, sha256: sha256.to_lowercase() }))
}

fn ask(api: &str) -> Res<Option<Value>> {
    let mut answer = vec![];
    let done = Download::from_url(api)
        .request_header("Accept", "application/vnd.github+json")
        .request_header("User-Agent", "Lighten")
        .timeout(Duration::from_secs(20))
        .max_download_size(5 << 20)
        .download_to(&mut answer);
    match done {
        Ok(()) => serde_json::from_slice(&answer).map(Some).map_err(|_| "GitHub's answer could not be read.".into()),
        // Nothing has been released yet.
        Err(e) if e.http_status() == Some(404) => Ok(None),
        Err(e) if matches!(e.http_status(), Some(403 | 429)) => Err("GitHub gets too many questions from this internet connection.".into()),
        Err(_) => Err("GitHub can't be reached.".into()),
    }
}

// ---------------------------------------------------------------- downloading

enum Problem {
    /// No connection. Says nothing about the version, so it does not count as a try.
    Offline(String),
    Failed(String),
}

impl From<String> for Problem {
    fn from(text: String) -> Self {
        Problem::Failed(text)
    }
}

fn work_folder() -> PathBuf {
    folder().join("update")
}

/// Compares the size and SHA-256 with what GitHub lists, and deletes a file that differs.
fn check(file: &Path, release: &Release) -> Res<()> {
    let bytes = fs::read(file).map_err(|e| e.to_string())?;
    let hash: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    let problem = if bytes.len() as u64 != release.size {
        "The downloaded file has the wrong size."
    } else if hash != release.sha256 {
        "The downloaded file is damaged: its SHA-256 is different."
    } else {
        return Ok(());
    };
    let _ = fs::remove_file(file);
    Err(format!("{problem} It was deleted."))
}

/// Downloads, checks, unpacks and tries out. Returns the new program, which on a Mac is the whole app.
fn fetch(release: &Release) -> Result<PathBuf, Problem> {
    let dir = work_folder();
    let _ = fs::remove_dir_all(&dir);
    private_dir(&dir)?;
    let archive = dir.join(FILE);
    let out = fs::File::create(&archive).map_err(|e| e.to_string())?;
    let done = Download::from_url(&release.url).request_header("User-Agent", "Lighten").timeout(Duration::from_secs(900)).max_download_size(release.size).download_to(out);
    match done {
        Ok(()) => {}
        Err(self_update::errors::Error::DownloadTooLarge { .. }) => {
            let _ = fs::remove_file(&archive);
            return Err("The downloaded file has the wrong size. It was deleted.".to_string().into());
        }
        Err(e) => {
            let _ = fs::remove_file(&archive);
            return Err(Problem::Offline(format!("The download did not finish: {e}")));
        }
    }
    check(&archive, release)?;
    let new = unpack(&archive, &dir.join("new"))?;
    try_out(&new, &release.version)?;
    let _ = fs::remove_file(&archive);
    Ok(new)
}

fn unpack(archive: &Path, into: &Path) -> Res<PathBuf> {
    // The system's own tool keeps everything a Mac app's signature covers.
    #[cfg(target_os = "macos")]
    run("/usr/bin/ditto", &["-x".as_ref(), "-k".as_ref(), archive.as_os_str(), into.as_os_str()])?;
    #[cfg(not(target_os = "macos"))]
    self_update::Extract::from_source(archive).extract_into(into).map_err(|e| format!("The file could not be unpacked: {e}"))?;
    let new = into.join(INSIDE);
    if new.exists() { Ok(new) } else { Err("The file does not contain the app.".into()) }
}

#[cfg(target_os = "macos")]
fn run(program: &str, args: &[&std::ffi::OsStr]) -> Res<()> {
    let out = Command::new(program).args(args).output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

/// The program file inside a Mac app, or the program itself.
fn program(target: &Path) -> PathBuf {
    if cfg!(target_os = "macos") && target.join("Contents").is_dir() { target.join("Contents/MacOS/lighten") } else { target.into() }
}

/// Starts the new file once, to prove that it runs on this computer and is the version it claims to be.
fn try_out(new: &Path, version: &str) -> Res<()> {
    #[cfg(target_os = "macos")]
    run("/usr/bin/codesign", &["--verify".as_ref(), "--deep".as_ref(), "--strict".as_ref(), new.as_os_str()]).map_err(|e| format!("The new version's signature is not valid: {e}"))?;
    let bad = |e: String| format!("The new version does not run on this computer: {e}");
    let mut child = Command::new(program(new)).arg("--self-test").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| bad(e.to_string()))?;
    let start = Instant::now();
    while child.try_wait().map_err(|e| bad(e.to_string()))?.is_none() {
        if start.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(bad("it did not finish its test".into()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let out = child.wait_with_output().map_err(|e| bad(e.to_string()))?;
    let said = String::from_utf8_lossy(&out.stdout);
    if out.status.success() && said.trim() == self_test_answer(version) { Ok(()) } else { Err(bad("its test failed".into())) }
}

pub fn self_test_answer(version: &str) -> String {
    format!("lighten {version} works")
}

// ---------------------------------------------------------------- installing

/// This app's own place: the program, or on a Mac the whole app. Read at the start, because the file moves later.
fn own_place() -> Option<&'static PathBuf> {
    static PLACE: OnceLock<Option<PathBuf>> = OnceLock::new();
    PLACE
        .get_or_init(|| {
            let exe = fs::canonicalize(std::env::current_exe().ok()?).ok()?;
            // Windows adds a prefix that other programs do not understand.
            let exe = PathBuf::from(exe.to_string_lossy().trim_start_matches(r"\\?\").to_string());
            let app = exe.ancestors().find(|a| cfg!(target_os = "macos") && a.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf);
            Some(app.unwrap_or(exe))
        })
        .as_ref()
}

/// "Lighten.exe" becomes "Lighten.exe.old", in the same folder.
fn beside(target: &Path, ending: &str) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(ending);
    target.with_file_name(name)
}

fn remove(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(_) => Ok(()),
    }
}

/// A program that just ended can stay locked for a moment on Windows.
fn patiently<T>(mut work: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 0..20 {
        if let Ok(done) = work() {
            return Ok(done);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    work()
}

/// Says early, before anything is downloaded, when this copy cannot be replaced.
fn replaceable(target: &Path) -> Res<()> {
    let text = target.to_string_lossy();
    if cfg!(target_os = "macos") && (text.contains("/AppTranslocation/") || text.starts_with("/Volumes/")) {
        return Err("Move Lighten to the Applications folder and open it from there. Then it can update.".into());
    }
    let probe = beside(target, "test");
    fs::write(&probe, "").map_err(|_| format!("Lighten may not change files in {}. Move it to a folder of your own, or download the new version yourself.", target.parent().unwrap_or(target).display()))?;
    let _ = fs::remove_file(probe);
    Ok(())
}

/// Puts the new program in place of the current one, which becomes ".old". On failure everything is as before.
fn swap(target: &Path, new: &Path) -> Res<()> {
    let e = |e: std::io::Error| format!("The new version could not be put in place: {e}");
    let (staged, old) = (beside(target, "new"), beside(target, "old"));
    remove(&staged).map_err(e)?;
    remove(&old).map_err(e)?;
    // Copied next to the old one first, so that the swap itself is only two quick renames on one disk.
    let copied = {
        #[cfg(target_os = "macos")]
        let c = run("/usr/bin/ditto", &[new.as_os_str(), staged.as_os_str()]);
        #[cfg(not(target_os = "macos"))]
        let c = fs::copy(new, &staged).map(drop).map_err(e);
        c
    };
    let done = copied.and_then(|_| fs::rename(target, &old).map_err(e)).and_then(|_| {
        fs::rename(&staged, target).map_err(|problem| {
            let _ = patiently(|| fs::rename(&old, target));
            e(problem)
        })
    });
    if done.is_err() {
        let _ = remove(&staged);
    }
    done
}

/// Brings the old version back after the new one did not start.
fn put_back(target: &Path) -> Res<()> {
    let (old, bad) = (beside(target, "old"), beside(target, "bad"));
    let e = |e: std::io::Error| format!("The old version is still there as {}, but could not get its name back: {e}", old.display());
    let _ = remove(&bad);
    patiently(|| fs::rename(target, &bad)).map_err(e)?;
    patiently(|| fs::rename(&old, target)).map_err(e)?;
    let _ = patiently(|| remove(&bad));
    Ok(())
}

/// Only one copy of the app may install at a time. Freed by the system when the program ends.
fn lock() -> Option<fs::File> {
    private_dir(&folder()).ok()?;
    let file = fs::File::create(folder().join("update.lock")).ok()?;
    file.try_lock().is_ok().then_some(file)
}

fn sign_of_life(pid: u32) -> PathBuf {
    folder().join(format!("started-{pid}"))
}

/// Swaps the program, starts the new one, and ends this one as soon as the new window is open.
fn install(new: &Path, args: Vec<String>) -> Res<()> {
    let target = own_place().ok_or("Lighten cannot find its own file.")?;
    replaceable(target)?;
    let _lock = lock().ok_or("Another copy of Lighten is updating right now.")?;
    swap(target, new)?;
    let child = Command::new(program(target)).arg(format!("--updated={}", std::process::id())).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let problem = match child {
        Err(e) => e.to_string(),
        Ok(mut child) => {
            let (sign, start) = (sign_of_life(child.id()), Instant::now());
            loop {
                if sign.exists() {
                    std::process::exit(0);
                }
                if !matches!(child.try_wait(), Ok(None)) {
                    break "it closed right away".into();
                }
                if start.elapsed() > Duration::from_secs(45) {
                    let _ = child.kill();
                    let _ = child.wait();
                    break "its window did not open".into();
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    };
    put_back(target)?;
    Err(format!("The new version did not start ({problem}). The old one is back."))
}

/// Called by a new copy when its window is open: lets the old copy close, then removes what is left of it.
pub fn arrived(old: Option<u32>) {
    let sign = sign_of_life(std::process::id());
    if old.is_some() {
        let _ = fs::write(&sign, VERSION);
    }
    std::thread::spawn(move || {
        if let Some(pid) = old {
            let mut pc = crate::system::Computer::new();
            let start = Instant::now();
            while pc.procs().iter().any(|p| p.pid == pid) && start.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(300));
            }
            let _ = fs::remove_file(sign);
        }
        // Whoever holds the lock is installing and still needs these files.
        if let (Some(_lock), Some(target)) = (lock(), own_place()) {
            for ending in ["old", "new", "bad"] {
                let path = beside(target, ending);
                if path.exists() {
                    let _ = patiently(|| remove(&path));
                }
            }
            if old.is_some() {
                let _ = fs::remove_dir_all(work_folder());
            }
        }
    });
}

// ---------------------------------------------------------------- the background part

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Phase {
    #[default]
    Waiting,
    Checking,
    Newest,
    /// Found, but not downloaded yet.
    Found(String),
    Downloading(String),
    Ready(String),
    Installing(String),
    Problem(String),
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub phase: Phase,
    pub auto: bool,
    /// The newer version the button offers.
    pub offer: Option<String>,
}

pub enum Ask {
    Check,
    Install,
    Auto(bool),
}

fn memory() -> Value {
    browsers::read(&folder().join("update.json")).unwrap_or_else(|_| json!({}))
}

fn remember(key: &str, value: Value) {
    let mut m = memory();
    m[key] = value;
    if private_dir(&folder()).is_ok() {
        let _ = browsers::write(&folder().join("update.json"), &m);
    }
}

fn failures(m: &Value, version: &str) -> u64 {
    if m["failed"]["version"] == version { m["failed"]["count"].as_u64().unwrap_or(0) } else { 0 }
}

/// Runs until the app ends. `free` tells whether the window can restart now; `args` keeps its page.
/// `work` is held while browsers are changed, so an update can never interrupt that.
pub fn start(status: Arc<Mutex<Status>>, work: Arc<Mutex<()>>, ctx: egui::Context, free: impl Fn() -> bool + Send + 'static, args: impl Fn() -> Vec<String> + Send + 'static) -> Sender<Ask> {
    let _ = own_place();
    let (send, asked) = channel();
    status.lock().unwrap().auto = memory()["auto"] != json!(false);
    std::thread::spawn(move || {
        let source = source();
        let show = |phase: Phase| {
            status.lock().unwrap().phase = phase;
            ctx.request_repaint();
        };
        let mut next = Instant::now() + source.first;
        let mut found: Option<Release> = None;
        let mut new: Option<PathBuf> = None;
        loop {
            let auto = status.lock().unwrap().auto;
            let due = next.saturating_duration_since(Instant::now());
            let wait = if auto && new.is_some() { due.min(Duration::from_secs(2)) } else { due };
            let ask = match asked.recv_timeout(wait) {
                Ok(ask) => Some(ask),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if let Some(Ask::Auto(on)) = ask {
                status.lock().unwrap().auto = on;
                remember("auto", json!(on));
                // Turned on: do not wait two hours for a version that is already known.
                if on && found.is_some() && new.is_none() {
                    next = Instant::now();
                }
                continue;
            }
            let by_hand = matches!(ask, Some(Ask::Install));

            if !by_hand && (matches!(ask, Some(Ask::Check)) || Instant::now() >= next) {
                show(Phase::Checking);
                let answer = ask_for_newer(&source.api, &source.files);
                next = Instant::now() + if answer.is_ok() { source.again } else { source.retry };
                match answer {
                    Err(e) => {
                        show(Phase::Problem(e));
                        continue;
                    }
                    Ok(newer) => {
                        if newer != found {
                            new = None;
                        }
                        found = newer;
                        status.lock().unwrap().offer = found.as_ref().map(|r| r.version.clone());
                    }
                }
                match &found {
                    None => show(Phase::Newest),
                    Some(r) => show(if new.is_some() { Phase::Ready(r.version.clone()) } else { Phase::Found(r.version.clone()) }),
                }
            }

            let Some(release) = found.clone() else { continue };
            if !by_hand && (!auto || failures(&memory(), &release.version) >= TRIES) {
                continue;
            }
            let version = release.version.clone();
            let mut result = Ok(());
            if new.is_none() {
                show(Phase::Downloading(version.clone()));
                result = own_place().ok_or("Lighten cannot find its own file.".to_string()).and_then(|t| replaceable(t)).map_err(Problem::Failed).and_then(|_| fetch(&release)).map(|file| new = Some(file));
                if result.is_ok() {
                    show(Phase::Ready(version.clone()));
                }
            }
            if let (Some(file), true) = (&new, by_hand || free()) {
                // Taken, so no browser is being changed now, and none can be until this is over.
                if let Ok(_work) = work.try_lock() {
                    show(Phase::Installing(version.clone()));
                    // Comes back only when it failed; otherwise this program has ended.
                    result = install(file, args()).map_err(Problem::Failed);
                } else if by_hand {
                    show(Phase::Problem("Wait until the browsers are done, then try again.".into()));
                }
            }
            match result {
                Ok(()) => {}
                Err(Problem::Offline(text)) => {
                    next = Instant::now() + source.retry;
                    show(Phase::Problem(text));
                }
                Err(Problem::Failed(text)) => {
                    new = None;
                    next = Instant::now() + source.again;
                    remember("failed", json!({"version": version, "count": failures(&memory(), &version) + 1}));
                    show(Phase::Problem(text));
                }
            }
        }
    });
    send
}

fn ask_for_newer(api: &str, files: &str) -> Res<Option<Release>> {
    ask(api)?.map_or(Ok(None), |answer| pick(&answer, VERSION, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILES: &str = "https://github.com/Dipson-bot/lighten/releases/download/";

    fn answer(tag: &str) -> Value {
        json!({"tag_name": tag, "draft": false, "prerelease": false, "assets": [
            {"name": "SHA256SUMS.txt", "size": 5},
            {"name": FILE, "size": 3, "digest": format!("sha256:{}", "a".repeat(64)), "browser_download_url": format!("{FILES}{tag}/{FILE}")}]})
    }

    fn newer(a: &Value, current: &str) -> Res<Option<String>> {
        pick(a, current, FILES).map(|r| r.map(|r| r.version))
    }

    #[test]
    fn only_newer_public_versions_count() {
        assert_eq!(newer(&answer("v1.10.0"), "1.9.0"), Ok(Some("1.10.0".into())));
        assert_eq!(newer(&answer("v1.9.0"), "1.9.0"), Ok(None));
        assert_eq!(newer(&answer("v1.8.9"), "1.9.0"), Ok(None));
        assert_eq!(newer(&answer("v2.0.0-beta.1"), "1.9.0"), Ok(None));
        for mark in ["draft", "prerelease"] {
            let mut a = answer("v2.0.0");
            a[mark] = json!(true);
            assert_eq!(newer(&a, "1.9.0"), Ok(None), "{mark}");
        }
        assert!(newer(&answer("newest"), "1.9.0").is_err());
    }

    #[test]
    fn files_that_cannot_be_trusted_are_refused() {
        for (key, value) in [
            ("digest", Value::Null),
            ("digest", json!("md5:aa")),
            ("size", Value::Null),
            ("size", json!(LARGEST + 1)),
            ("name", json!("Lighten-Other.zip")),
            ("browser_download_url", json!("https://github.com/someone/lighten/releases/download/v2.0.0/x.zip")),
            ("browser_download_url", json!("http://github.com/Dipson-bot/lighten/releases/download/v2.0.0/x.zip")),
        ] {
            let mut a = answer("v2.0.0");
            a["assets"][1][key] = value.clone();
            assert!(newer(&a, "1.9.0").is_err(), "{key} {value}");
        }
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lighten-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_wrong_size_or_hash_deletes_the_file() {
        let d = dir("check");
        let file = d.join("x");
        // The SHA-256 of "abc", from the standard.
        let good = Release { version: "2.0.0".into(), url: String::new(), size: 3, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into() };
        for (release, fine) in [(good.clone(), true), (Release { size: 4, ..good.clone() }, false), (Release { sha256: "0".repeat(64), ..good }, false)] {
            fs::write(&file, "abc").unwrap();
            assert_eq!(check(&file, &release).is_ok(), fine);
            assert_eq!(file.exists(), fine);
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn no_internet_is_a_plain_message() {
        // Nothing listens on this port any more.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert_eq!(ask(&format!("http://127.0.0.1:{port}/latest")), Err("GitHub can't be reached.".into()));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_failed_install_goes_back_to_the_old_version() {
        let d = dir("swap");
        let (app, new) = (d.join("App.exe"), d.join("download"));
        let text = |p: &Path| fs::read_to_string(p).unwrap_or_default();
        fs::write(&app, "one").unwrap();
        assert!(swap(&app, &new).is_err(), "there is no new file");
        assert_eq!(text(&app), "one");
        fs::write(&new, "two").unwrap();
        swap(&app, &new).unwrap();
        assert_eq!((text(&app), text(&beside(&app, "old"))), ("two".into(), "one".into()));
        put_back(&app).unwrap();
        assert_eq!(text(&app), "one");
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2, "nothing is left over");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn failures_are_counted_for_each_version() {
        let m = json!({"failed": {"version": "2.0.0", "count": 3}});
        assert_eq!((failures(&m, "2.0.0"), failures(&m, "2.0.1"), failures(&json!({}), "2.0.0")), (3, 0, 0));
    }
}
