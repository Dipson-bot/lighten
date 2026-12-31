//! What the buttons do, the history that makes everything undoable, and the instructions for a coding assistant.

use crate::browsers::{self, Browser, Change, Res, Seen};
use crate::sleeper::{self, Everywhere, Wish};
use crate::system::{self, Computer, Startup, State};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where the history and the copies are kept.
pub fn folder() -> PathBuf {
    if let Some(dir) = std::env::var_os("LIGHTEN_OUTPUT") {
        return dir.into();
    }
    let home = std::env::home_dir().unwrap_or_default();
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map_or(home, PathBuf::from).join("Lighten")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Lighten")
    } else {
        home.join(".local/share/lighten")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Browser { name: String, data: PathBuf, changes: Vec<Change> },
    Startup { id: String, name: String, on: bool },
    Effects { before: Vec<(String, String)> },
    /// The browsers, and what each had before.
    Sleeper { before: Vec<Wish>, minutes: u32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub when: String,
    pub what: What,
    pub undone: bool,
}

impl Entry {
    pub fn title(&self) -> String {
        match &self.what {
            What::Browser { name, changes, .. } => format!("{name}: {} changed", settings(changes.len())),
            What::Startup { name, on, .. } => format!("{name}: turned {} at startup", if *on { "on" } else { "off" }),
            What::Effects { .. } => "Window effects turned off".into(),
            What::Sleeper { before, minutes } => format!("{}: {}, tabs sleep after {}", names(before), if before.iter().any(|b| b.1.is_none()) { "tab sleeper added to all profiles" } else { "time changed" }, time(*minutes)),
        }
    }

    fn save(&self) -> Value {
        let mut v = match &self.what {
            What::Browser { name, data, changes } => {
                let list: Vec<Value> = changes.iter().map(|c| json!({"file": c.file, "key": c.key, "before": c.before, "had": c.before.is_some(), "after": c.after})).collect();
                json!({"kind": "browser", "name": name, "data": data, "changes": list})
            }
            What::Startup { id, name, on } => json!({"kind": "startup", "id": id, "name": name, "on": on}),
            What::Effects { before } => json!({"kind": "effects", "before": before}),
            What::Sleeper { before, minutes } => json!({"kind": "sleeper", "names": before.iter().map(|b| &b.0).collect::<Vec<_>>(), "before": before.iter().map(|b| b.1).collect::<Vec<_>>(), "minutes": minutes}),
        };
        v["when"] = json!(self.when);
        v["undone"] = json!(self.undone);
        v
    }

    fn load(v: &Value) -> Option<Entry> {
        let text = |k: &str| v[k].as_str().map(String::from);
        let what = match v["kind"].as_str()? {
            "browser" => {
                let name = text("name")?;
                let changes = v["changes"].as_array()?.iter().map(|c| {
                    let key = c["key"].as_str()?.to_string();
                    Some(Change {
                        file: c["file"].as_str()?.into(),
                        before: c["had"].as_bool()?.then(|| c["before"].clone()),
                        after: c["after"].clone(),
                        about: browsers::about(&name, &key),
                        more: false,
                        key,
                    })
                });
                What::Browser { data: text("data")?.into(), changes: changes.collect::<Option<_>>()?, name }
            }
            "startup" => What::Startup { id: text("id")?, name: text("name")?, on: v["on"].as_bool()? },
            "effects" => {
                let pairs = v["before"].as_array()?.iter().map(|p| Some((p[0].as_str()?.to_string(), p[1].as_str()?.to_string())));
                What::Effects { before: pairs.collect::<Option<_>>()? }
            }
            // Version 0.1.1 wrote only the names: it always added it, with 5 minutes.
            "sleeper" => What::Sleeper {
                before: v["names"].as_array()?.iter().enumerate().map(|(n, name)| Some((name.as_str()?.to_string(), v["before"][n].as_u64().map(|m| m as u32)))).collect::<Option<_>>()?,
                minutes: v["minutes"].as_u64().unwrap_or(5) as u32,
            },
            _ => return None,
        };
        Some(Entry { when: text("when")?, what, undone: v["undone"].as_bool()? })
    }
}

fn settings(n: usize) -> String {
    format!("{n} setting{}", if n == 1 { "" } else { "s" })
}

/// "Chrome and Brave"
fn names(list: &[Wish]) -> String {
    list.iter().map(|w| w.0.as_str()).collect::<Vec<_>>().join(" and ")
}

pub fn time(minutes: u32) -> String {
    format!("{minutes} minute{}", if minutes == 1 { "" } else { "s" })
}

pub fn history() -> Res<Vec<Entry>> {
    let file = folder().join("history.json");
    if !file.exists() {
        return Ok(vec![]);
    }
    let v = browsers::read(&file)?;
    let list = v["entries"].as_array().ok_or("The history file is damaged.")?;
    list.iter().map(Entry::load).collect::<Option<_>>().ok_or_else(|| "The history file is damaged.".into())
}

fn save_history(list: &[Entry]) -> Res<()> {
    system::private_dir(&folder())?;
    browsers::write(&folder().join("history.json"), &json!({"entries": list.iter().map(Entry::save).collect::<Vec<_>>()}))
}

/// Written down before anything is changed, so a crash halfway can still be undone.
fn remember(what: What) -> Res<()> {
    let mut list = history()?;
    list.push(Entry { when: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(), what, undone: false });
    save_history(&list)
}

// ---------------------------------------------------------------- looking

#[derive(Clone, Debug, Default)]
pub struct Look {
    pub browsers: Vec<Seen>,
    pub startup: Vec<Startup>,
    pub heavy: Vec<system::Heavy>,
    pub effects: Option<Vec<(String, String)>>,
    pub total: u64,
    pub free: u64,
    pub history: Vec<Entry>,
    pub history_error: Option<String>,
}

/// Only the numbers that move all the time. The rest needs files and is looked at less often.
pub fn measure(pc: &mut Computer, look: &mut Look) {
    let procs = pc.procs();
    (look.total, look.free) = pc.memory();
    look.heavy = system::heaviest(&procs);
    for s in &mut look.browsers {
        s.measure(&procs);
    }
}

pub fn look(pc: &mut Computer) -> Look {
    let procs = pc.procs();
    let (total, free) = pc.memory();
    let (history, history_error) = match history() {
        Ok(h) => (h, None),
        Err(e) => (vec![], Some(e)),
    };
    let mut seen: Vec<Seen> = browsers::find().into_iter().map(|b| browsers::look(b, &procs)).collect();
    for s in &mut seen {
        // Undone runs no longer say anything about how the settings should be.
        let last = history.iter().rev().find(|e| !e.undone && matches!(&e.what, What::Browser { data, .. } if *data == s.browser.data));
        if let Some(Entry { what: What::Browser { changes, .. }, .. }) = last {
            for c in browsers::drifted(changes) {
                if !s.lost.contains(&c.about) {
                    s.lost.push(c.about);
                }
            }
        }
    }
    Look { startup: system::startup(&procs), heavy: system::heaviest(&procs), effects: system::effects(), browsers: seen, total, free, history, history_error }
}

// ---------------------------------------------------------------- doing

/// Closes the browser if needed, works on its files, and opens it again whatever happened.
fn while_closed(b: &Browser, pc: &mut Computer, say: &dyn Fn(String), work: impl FnOnce() -> Res<String>) -> Res<String> {
    say(format!("Closing {}...", b.name));
    let was_open = system::close(b, pc)?;
    say(format!("Changing {}...", b.name));
    let result = work();
    if was_open {
        say(format!("Opening {} again...", b.name));
        // The browser's own mark for "Relaunch", which it clears itself. Without it, someone with several profiles gets
        // the profile chooser instead of their windows.
        let state = b.data.join("Local State");
        let marked = browsers::read(&state).and_then(|mut v| {
            browsers::set(&mut v, "was.restarted", Some(json!(true)))?;
            browsers::write(&state, &v)
        });
        // Opening without the mark is still better than not opening.
        drop(marked);
        system::reopen(b).map_err(|e| format!("{e}. Open {} yourself and press Ctrl+Shift+T to get the windows back.", b.name))?;
    }
    result
}

/// Everything "Make lighter" does: tabs sleep after `minutes` in the browsers in `asleep`, then the settings of all in `list`.
pub fn lighten(list: &[Browser], asleep: Vec<String>, minutes: u32, more: bool, pc: &mut Computer, say: &dyn Fn(String)) -> Res<String> {
    let mut results = vec![];
    // First, while the user is still looking and can answer Windows' question.
    if !asleep.is_empty() {
        say("Waiting for your permission...".into());
        results.push(sleeper_everywhere(&asleep, minutes));
    }
    let added = results.iter().all(Res::is_ok);
    for b in list {
        let sleeper = added && asleep.iter().any(|n| n == b.name);
        results.push(optimize(b, more, sleeper, pc, say));
        if sleeper {
            if let Err(e) = deliver(b, minutes, pc, say) {
                results.push(Err(e));
            }
        }
    }
    let failed = results.iter().any(Res::is_err);
    let all = results.into_iter().map(|r| r.unwrap_or_else(|e| e)).collect::<Vec<_>>().join(" ");
    if failed { Err(all) } else { Ok(all) }
}

/// `restart`: also when no setting changes. An open browser may notice the tab sleeper's options only much later.
pub fn optimize(b: &Browser, more: bool, restart: bool, pc: &mut Computer, say: &dyn Fn(String)) -> Res<String> {
    let wanted = |b: &Browser| -> Res<Vec<Change>> {
        let mut todo = browsers::plan(b, &browsers::profiles(b)?)?;
        todo.retain(|c| more || !c.more);
        Ok(todo)
    };
    if wanted(b)?.is_empty() {
        if restart {
            return while_closed(b, pc, say, || Ok(format!("{} is set up.", b.name)));
        }
        return Ok(format!("{} is already set up.", b.name));
    }
    let mut changed = vec![];
    while_closed(b, pc, say, || {
        // The browser saved its settings while closing, so look again.
        let todo = wanted(b)?;
        let files: Vec<&Path> = todo.iter().map(|c| c.file.as_path()).collect();
        let copies = folder().join("backups").join(format!("{}-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"), b.name));
        browsers::back_up(&files, &copies)?;
        remember(What::Browser { name: b.name.into(), data: b.data.clone(), changes: todo.clone() })?;
        if let Err(e) = browsers::apply(&todo) {
            browsers::revert(&todo)?;
            return Err(format!("{e}. {} is as it was before.", b.name));
        }
        changed = todo;
        Ok(String::new())
    })?;
    say(format!("Checking {}...", b.name));
    // A browser writes its settings about ten seconds after it opens.
    std::thread::sleep(Duration::from_secs(if system::state(b, &pc.procs()) == State::Closed { 0 } else { 14 }));
    let lost = browsers::drifted(&changed);
    if !lost.is_empty() {
        let names: Vec<&str> = lost.iter().map(|c| c.about).collect();
        return Err(format!("{} changed these back: {}. The Help page has instructions for a coding assistant.", b.name, names.join(", ")));
    }
    Ok(format!("{}: {} changed and checked.", b.name, settings(changed.len())))
}

/// A browser that installs the tab sleeper often does not hand it its options, and then nothing sleeps. It always did at
/// the next start, so start it once more when they are missing.
fn deliver(b: &Browser, minutes: u32, pc: &mut Computer, say: &dyn Fn(String)) -> Res<()> {
    if system::state(b, &pc.procs()) == State::Closed {
        return Ok(());
    }
    say(format!("Checking the tab sleeper in {}...", b.name));
    if arrived(b, minutes)? {
        return Ok(());
    }
    while_closed(b, pc, say, || Ok(String::new()))?;
    if arrived(b, minutes)? {
        return Ok(());
    }
    Err(format!("The tab sleeper is not ready in every open profile of {} yet. Close {0} completely and open it again in a few minutes.", b.name))
}

/// Waits until every open profile has the tab sleeper with its options.
fn arrived(b: &Browser, minutes: u32) -> Res<bool> {
    let mut installed = 0;
    for _ in 0..30 {
        std::thread::sleep(Duration::from_secs(2));
        let open: Vec<_> = browsers::profiles(b)?.into_iter().filter(|p| p.open).collect();
        if !open.is_empty() && open.iter().all(|p| p.sleeper && sleeper::has_options(&b.data.join(&p.dir), minutes)) {
            return Ok(true);
        }
        // Options come within seconds after the installation or not at all.
        installed += open.iter().all(|p| p.sleeper) as u32;
        if installed > 8 {
            break;
        }
    }
    Ok(false)
}

/// Adds the tab sleeper to every profile of these browsers, or changes its time. Windows asks the user for permission.
fn sleeper_everywhere(list: &[String], minutes: u32) -> Res<String> {
    let before: Vec<Wish> = list.iter().map(|n| (n.clone(), sleeper::minutes(n))).collect();
    remember(What::Sleeper { before: before.clone(), minutes })?;
    let wishes: Vec<Wish> = list.iter().map(|n| (n.clone(), Some(minutes))).collect();
    if let Err(e) = sleeper::switch(&wishes) {
        // Nothing was changed, so there is nothing to undo.
        if before.iter().all(|(n, m)| sleeper::minutes(n) == *m) {
            let mut list = history()?;
            list.pop();
            save_history(&list)?;
        }
        return Err(e);
    }
    Ok(format!("{} now has the tab sleeper in every profile. Tabs you do not use go to sleep after {}. Look at the memory again in {}.", names(&before), time(minutes), time(minutes + 5)))
}

pub fn switch_startup(s: &Startup, on: bool) -> Res<String> {
    remember(What::Startup { id: s.id.clone(), name: s.name.clone(), on })?;
    system::switch_startup(&s.id, on)?;
    Ok(format!("{} {} the next time you sign in.", s.name, if on { "starts again" } else { "no longer starts" }))
}

pub fn effects_off() -> Res<String> {
    let before = system::effects().ok_or("This system has no switch for this.")?;
    let off: Vec<(String, String)> = before.iter().map(|(n, _)| (n.clone(), "false".into())).collect();
    remember(What::Effects { before })?;
    system::set_effects(&off)?;
    Ok("Window effects are off.".into())
}

/// Undoes one entry, found by its position.
pub fn undo(at: usize, pc: &mut Computer, say: &dyn Fn(String)) -> Res<String> {
    let mut list = history()?;
    let entry = list.get(at).filter(|e| !e.undone).cloned().ok_or("This was already undone.")?;
    let done = match &entry.what {
        What::Browser { name, data, changes } => {
            let b = browsers::find().into_iter().find(|b| b.data == *data).ok_or_else(|| format!("{name} is no longer installed."))?;
            while_closed(&b, pc, say, || {
                let n = browsers::revert(changes)?;
                let kept = changes.len() - n;
                Ok(format!("{name}: {} put back{}.", settings(n), if kept > 0 { format!(", {kept} left alone because they were changed since") } else { String::new() }))
            })?
        }
        What::Startup { id, name, on } => {
            system::switch_startup(id, !on)?;
            format!("{name} is turned {} again.", if *on { "off" } else { "on" })
        }
        What::Effects { before } => {
            system::set_effects(before)?;
            "Window effects are back.".into()
        }
        What::Sleeper { before, .. } => {
            sleeper::switch(before)?;
            let part = |had: bool| before.iter().filter(|b| b.1.is_some() == had).cloned().collect::<Vec<Wish>>();
            let (gone, back) = (part(false), part(true));
            let mut said = vec![];
            if !gone.is_empty() {
                said.push(format!("{} removes the tab sleeper the next time it starts. If you had added it yourself in a profile, add it there again.", names(&gone)));
            }
            if !back.is_empty() {
                said.push(format!("{} uses the old time for sleeping tabs the next time it starts.", names(&back)));
            }
            said.join(" ")
        }
    };
    list[at].undone = true;
    save_history(&list)?;
    Ok(done)
}

/// Newest first, so values that were changed twice end up as they were at the very start.
pub fn undo_all(pc: &mut Computer, say: &dyn Fn(String)) -> Res<String> {
    let open: Vec<usize> = history()?.iter().enumerate().rev().filter(|(_, e)| !e.undone).map(|(n, _)| n).collect();
    if open.is_empty() {
        return Ok("There is nothing to undo.".into());
    }
    let failed: Vec<String> = open.into_iter().filter_map(|n| undo(n, pc, say).err()).collect();
    if failed.is_empty() { Ok("Everything is as it was before.".into()) } else { Err(failed.join(" ")) }
}

// ---------------------------------------------------------------- the prompt

/// Instructions that a coding assistant on this computer can follow when the app itself could not do the job.
pub fn prompt(look: &Look) -> String {
    let system = sysinfo::System::long_os_version().unwrap_or_else(|_| std::env::consts::OS.into());
    let failed = look.browsers.is_empty() || look.browsers.iter().any(|s| s.error.is_some() || !s.lost.is_empty() || s.state == State::Unclear);
    let story = if failed {
        "An app called Lighten tried and could not finish, so do it by hand."
    } else if look.browsers.iter().any(|s| !s.todo.is_empty()) {
        "An app called Lighten found the open points below. They are not done yet."
    } else {
        "An app called Lighten already changed the settings, so help me with what saves more: tabs, extensions and other programs."
    };
    let mut t = format!(
        "Make the browsers on this computer use less memory. {story} Work step by step, and tell me what you find before you change anything.\n\n\
         ## What is on this computer\nSystem: {system}\nMemory: {} in total, {} free.\n",
        size(look.total),
        size(look.free)
    );
    if look.browsers.is_empty() {
        t += "Lighten found no Chrome, Brave, Edge, Chromium or Vivaldi. Find where the browser keeps its \"Local State\" file first (chrome://version shows the profile path).\n";
    }
    for s in &look.browsers {
        t += &format!("\n### {}\n- Settings folder: {}\n- Started with: {}\n", s.browser.name, s.browser.data.display(), s.browser.launch.join(" "));
        if s.memory.total > 0 {
            t += &format!("- Uses {} now{}: {} for {} page processes, {} for extensions\n", size(s.memory.total), reserved(s.memory.reserved), size(s.memory.pages), s.memory.page_count, size(s.memory.extensions));
        }
        for p in &s.profiles {
            t += &format!("- Profile folder \"{}\": {} extensions, Auto Tab Discard {}\n", p.dir, p.extensions, if p.sleeper { "installed" } else { "NOT installed" });
        }
        if s.everywhere == Everywhere::On {
            let set = time(sleeper::minutes(s.browser.name).unwrap_or(5));
            t += &format!("- Lighten added Auto Tab Discard to every profile with a Windows policy (ExtensionSettings, and {set} and 0 tabs under 3rdparty). Keep it.\n");
        }
        if let Some(e) = &s.error {
            t += &format!("- Problem: {e}\n");
        }
        if !s.lost.is_empty() {
            t += &format!("- The browser changed these back after Lighten set them: {}\n", s.lost.join(", "));
        }
        if !s.todo.is_empty() {
            t += "- Settings still to change (file, setting, now, wanted):\n";
        }
        for c in &s.todo {
            let file = c.file.strip_prefix(&s.browser.data).unwrap_or(&c.file);
            let now = c.before.as_ref().map_or("not set".into(), Value::to_string);
            t += &format!("  - {} | {} | {now} | {}{}\n", file.display(), c.key, c.after, if c.more { "  (optional: turns off casting to a TV)" } else { "" });
        }
    }
    if !look.heavy.is_empty() {
        let list: Vec<String> = look.heavy.iter().map(|h| format!("{} {}", h.name, size(h.memory))).collect();
        t += &format!("\nPrograms that use the most memory now: {}\n", list.join(", "));
    }
    t += &format!(
        "\n## Rules\n\
         1. Before closing a browser, ask me to finish downloads and calls and to save forms. Private windows cannot be restored.\n\
         2. Close the browser completely before you edit a file, or it overwrites your changes. {}\n\
         3. Copy every file to a name ending in .bak-DATE-TIME before you edit it, and tell me the names.\n\
         4. The files are JSON. Dots in a setting's name mean nested groups. Change only the settings listed, write to a new file, check that it is valid JSON, then swap it in.\n\
         5. Do not touch \"Secure Preferences\", cookies, passwords, history, sessions or extensions' data. Do not delete profiles.\n\
         6. Do not turn off hardware acceleration, updates or antivirus, and do not set other company policies.\n\
         7. Afterwards open the browser with --restore-last-session, wait 15 seconds, and read the files again to see which settings stayed.\n",
        if cfg!(windows) {
            "Ask me to close it with its menu > Exit, then check that no process is left. Do not force it to end."
        } else {
            "End it with a normal SIGTERM to the main process, never with SIGKILL."
        }
    );
    t += &format!(
        "\n## What saves the most\n\
         Tabs that sleep save far more than all settings together, and Memory Saver waits very long before it acts. In every profile without a tab sleeper, guide me to add Auto Tab Discard (https://chromewebstore.google.com/detail/{}). In its options, set the time to 5 minutes and the number of inactive tabs to 0. Keep its protection for tabs that play sound or have unsaved forms.\n\
         Then help me find heavy extensions in the browser's own task manager, and programs I do not need at startup. Ask before you turn anything off.\n\n\
         ## At the end\nTell me what changed, what did not stay, the memory before and after with the same tabs open, and exactly how to undo it from the backups.\n",
        browsers::SLEEPER
    );
    without_name(&t, &std::env::home_dir().unwrap_or_default().display().to_string())
}

/// People paste this text elsewhere, so the home folder, which holds the user's name, is written the general way.
fn without_name(text: &str, home: &str) -> String {
    let general = if cfg!(windows) { "%USERPROFILE%" } else { "~" };
    if home.len() < 4 { text.into() } else { text.replace(home, general) }
}

/// Shown next to the memory in use, where the system tells both.
pub fn reserved(bytes: u64) -> String {
    if bytes > 0 { format!(", {} reserved", size(bytes)) } else { String::new() }
}

pub fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if mb >= 10_000.0 { format!("{:.0} GB", mb / 1024.0) } else if mb >= 1000.0 { format!("{:.1} GB", mb / 1024.0) } else { format!("{mb:.0} MB") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_survives_saving() {
        let change = |before| Change { file: "/x/Local State".into(), key: "background_mode.enabled".into(), before, after: json!(false), about: browsers::about("Chrome", "background_mode.enabled"), more: false };
        let list = [
            // "not set" and "set to null" must stay different.
            What::Browser { name: "Chrome".into(), data: "/x".into(), changes: vec![change(None), change(Some(Value::Null)), change(Some(json!(true)))] },
            What::Startup { id: "Run|A".into(), name: "A".into(), on: false },
            What::Effects { before: vec![("animations".into(), "true".into())] },
            What::Sleeper { before: vec![("Chrome".into(), None), ("Brave".into(), Some(5))], minutes: 2 },
        ];
        for what in list {
            let e = Entry { when: "2026-01-02 03:04:05".into(), what, undone: false };
            assert_eq!(Entry::load(&e.save()).unwrap(), e);
        }
        let old = json!({"kind": "sleeper", "names": ["Chrome"], "when": "x", "undone": false});
        assert_eq!(Entry::load(&old).unwrap().what, What::Sleeper { before: vec![("Chrome".into(), None)], minutes: 5 });
    }

    #[test]
    fn the_prompt_names_what_is_left() {
        let b = browsers::tests::sample("prompt", "Chrome");
        let data = b.data.clone();
        let look = Look { browsers: vec![browsers::look(b, &[])], ..Default::default() };
        let text = prompt(&look);
        for part in ["performance_tuning.high_efficiency_mode.state | not set | 2", "Profile folder \"Profile 2\": 0 extensions, Auto Tab Discard NOT installed", ".bak-", browsers::SLEEPER] {
            assert!(text.contains(part), "{part} missing in:\n{text}");
        }
        assert!(!text.contains("Work\""), "profile names stay private");
        let home = std::env::home_dir().unwrap().display().to_string();
        assert!(!text.contains(&home), "the user's name stays private");
        assert!(!without_name(&format!("x {home}/y"), &home).contains(&home));
        std::fs::remove_dir_all(data).unwrap();
    }
}
