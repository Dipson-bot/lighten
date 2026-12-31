#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Lighten: makes browsers and the computer itself use less memory, and can undo all of it.

mod actions;
mod browsers;
mod look;
mod sleeper;
mod system;
mod update;
mod window;

use actions::{reserved, size, Look};
use browsers::{Browser, Res, Seen};
use egui::RichText;
use look::{main_button, GOOD, WARN};
use sleeper::Everywhere;
use std::collections::{HashSet, VecDeque};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use system::{Computer, Startup, State};

type Work = Box<dyn FnOnce(&mut Computer, &dyn Fn(String)) -> Res<String> + Send>;

enum Job {
    Refresh,
    Run(Work),
}

#[derive(Default)]
struct Shared {
    look: Option<Look>,
    /// What is being done right now.
    busy: Option<String>,
    message: Option<Res<String>>,
    focused: bool,
    minimized: bool,
    /// When, and which part of the memory was in use.
    trend: VecDeque<(Instant, f32)>,
    /// A question is open.
    asking: bool,
    last_input: Option<Instant>,
    tab: Tab,
}

impl Shared {
    /// Nothing is being done, asked or read, and nobody touched the window for a while.
    fn free(&self) -> bool {
        self.busy.is_none() && self.message.is_none() && !self.asking && self.last_input.is_none_or(|at| at.elapsed() > update::quiet())
    }
}

fn worker(shared: Arc<Mutex<Shared>>, jobs: Receiver<Job>, working: Arc<Mutex<()>>, ctx: egui::Context) {
    let mut pc = Computer::new();
    let show = |look: &Look| {
        let mut s = shared.lock().unwrap();
        s.trend.push_back((Instant::now(), look.total.saturating_sub(look.free) as f32 / look.total.max(1) as f32));
        if s.trend.len() > 100 {
            s.trend.pop_front();
        }
        s.look = Some(look.clone());
        ctx.request_repaint();
    };
    loop {
        let mut look = actions::look(&mut pc);
        shared.lock().unwrap().busy = None;
        show(&look);
        let full = Instant::now();
        let job = loop {
            let (focused, minimized) = shared.lock().map(|s| (s.focused, s.minimized)).unwrap();
            match jobs.recv_timeout(Duration::from_secs(if focused { 2 } else { 4 })) {
                Ok(job) => break job,
                Err(RecvTimeoutError::Disconnected) => return,
                // Nobody can see it, so there is no need to measure.
                Err(RecvTimeoutError::Timeout) if minimized => {}
                Err(RecvTimeoutError::Timeout) if full.elapsed() > Duration::from_secs(30) => break Job::Refresh,
                Err(RecvTimeoutError::Timeout) => {
                    actions::measure(&mut pc, &mut look);
                    show(&look);
                }
            }
        };
        if let Job::Run(work) = job {
            // Held to the end, so an update cannot end the app halfway.
            let _working = working.lock().unwrap();
            let say = |text: String| {
                shared.lock().unwrap().busy = Some(text);
                ctx.request_repaint();
            };
            say("Working...".into());
            let result = work(&mut pc, &say);
            shared.lock().unwrap().message = Some(result);
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Browsers,
    Computer,
    Undo,
    Help,
}

impl Tab {
    const ALL: [(Tab, &'static str); 4] = [(Tab::Browsers, "Browsers"), (Tab::Computer, "This computer"), (Tab::Undo, "Undo"), (Tab::Help, "Help")];
}

struct Confirm {
    title: &'static str,
    text: String,
    button: &'static str,
    work: Work,
}

struct App {
    shared: Arc<Mutex<Shared>>,
    jobs: Sender<Job>,
    tab: Tab,
    /// Browsers the user does not want to change.
    skip: HashSet<&'static str>,
    more: bool,
    /// After how many minutes tabs should sleep, once the user chose it.
    minutes: Option<u32>,
    confirm: Option<Confirm>,
    update: Arc<Mutex<update::Status>>,
    updates: Sender<update::Ask>,
    /// Set until the first pages are drawn after a start.
    fresh: Option<Fresh>,
}

/// How this copy was started.
#[derive(Clone, Copy, Default)]
struct Fresh {
    /// The number of the older copy that waits for this one.
    replaces: Option<u32>,
    minimized: bool,
    tab: Tab,
}

const CLOSING: &str = "Open browsers close for a few seconds and come back with their windows and tabs.\n\nFinish downloads and calls and save forms first. Private windows do not come back.";

impl App {
    fn new(ctx: &egui::Context, fresh: Fresh) -> Self {
        look::apply(ctx);
        let (jobs, receiver) = channel();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (s, c) = (shared.clone(), ctx.clone());
        let working = Arc::new(Mutex::new(()));
        let w = working.clone();
        std::thread::spawn(move || worker(s, receiver, w, c));
        let status = Arc::new(Mutex::new(update::Status::default()));
        let (free, now) = (shared.clone(), shared.clone());
        // The new version opens the way this one looks.
        let args = move || {
            let s = now.lock().unwrap();
            let page = Tab::ALL.iter().position(|t| t.0 == s.tab).unwrap_or(0);
            let mut args = vec![format!("--page={page}")];
            args.extend(s.minimized.then(|| "--minimized".into()));
            args
        };
        let updates = update::start(status.clone(), working, ctx.clone(), move || free.lock().unwrap().free(), args);
        App { tab: fresh.tab, fresh: Some(fresh), ..App::with(shared, jobs, status, updates) }
    }

    fn with(shared: Arc<Mutex<Shared>>, jobs: Sender<Job>, update: Arc<Mutex<update::Status>>, updates: Sender<update::Ask>) -> Self {
        App { shared, jobs, tab: Tab::Browsers, skip: HashSet::new(), more: false, minutes: None, confirm: None, update, updates, fresh: None }
    }

    fn run(&self, work: impl FnOnce(&mut Computer, &dyn Fn(String)) -> Res<String> + Send + 'static) {
        let _ = self.jobs.send(Job::Run(Box::new(work)));
    }

    fn todo(&self, s: &Seen) -> usize {
        s.todo.iter().filter(|c| self.more || !c.more).count()
    }

    fn browsers(&mut self, ui: &mut egui::Ui, look: &Look) {
        if look.browsers.is_empty() {
            return look::card(ui, WARN, "No browser found", |ui| {
                ui.label("Lighten works with Chrome, Brave, Edge, Chromium and Vivaldi. Open the browser once, then come back.");
            });
        }
        let wanted = |s: &&Seen| !self.skip.contains(s.browser.name);
        let chosen: Vec<&Seen> = look.browsers.iter().filter(wanted).filter(|s| self.todo(s) > 0).collect();
        let minutes = self.minutes.or(look.browsers.iter().find_map(|s| s.minutes)).unwrap_or(5);
        let other_time = |s: &Seen| s.minutes.is_some() && self.minutes.is_some_and(|m| s.minutes != Some(m));
        // Also when every profile has it already: added by hand it keeps 6 tabs awake, which this sets to 0.
        let sleeper = |s: &Seen| s.everywhere == Everywhere::Off || other_time(s);
        let adds = look.browsers.iter().filter(wanted).any(|s| s.everywhere == Everywhere::Off);
        let mut asleep: Vec<String> = look.browsers.iter().filter(wanted).filter(|s| sleeper(s)).map(|s| s.browser.name.to_string()).collect();
        asleep.dedup();
        let used: u64 = look.browsers.iter().map(|s| s.memory.total).sum();
        let ready = chosen.is_empty() && asleep.is_empty();
        let title = match used {
            _ if ready && look.browsers.iter().any(|s| s.awake() > 0) => "Almost done".to_string(),
            _ if ready => "Your browsers are set up".to_string(),
            0 => "Make your browsers lighter".to_string(),
            _ => format!("Browsers use {}", size(used)),
        };
        let about = match (ready, asleep.is_empty()) {
            (true, _) if title == "Almost done" => "The big saving is missing: add the tab sleeper to the profiles below.",
            (true, _) => "Tabs you do not use go to sleep. A tab loads again when you click it.",
            (false, false) if !adds => "Changes how soon unused tabs sleep. You can undo it.",
            (false, false) => "Adds the free extension Auto Tab Discard to every profile, so unused tabs sleep. That saves the most. You can undo it.",
            (false, true) => "Changes the settings, checks them, and keeps a copy to undo it.",
        };
        if look::hero(ui, &title, about, if ready { "Check again" } else { "Make lighter" }) {
            if ready {
                let _ = self.jobs.send(Job::Refresh);
            } else {
                let mut text = String::new();
                if !asleep.is_empty() {
                    let names = asleep.join(" and ");
                    if adds {
                        text += &format!("The free extension Auto Tab Discard is added to every profile of {names}. {names} will then say \"Managed by your organization\", which only means that this setting exists.\n\n");
                    }
                    text += &format!("Tabs sleep after {0} without use. Windows asks for your permission once.\n\nThis takes about 2 minutes, and {names} may close a second time. Do not start anything there until it is done.\n\n", actions::time(minutes));
                }
                if !chosen.is_empty() {
                    let names: Vec<&str> = chosen.iter().map(|s| s.browser.name).collect();
                    text += &format!("The settings of {} change too.\n\n", names.join(", "));
                }
                text += CLOSING;
                let list: Vec<Browser> = look.browsers.iter().filter(wanted).filter(|s| self.todo(s) > 0 || sleeper(s)).map(|s| s.browser.clone()).collect();
                let more = self.more;
                self.confirm = Some(Confirm { title: "Make browsers lighter?", text, button: "Make lighter", work: Box::new(move |pc, say| actions::lighten(&list, asleep, minutes, more, pc, say)) });
            }
        }
        if look.browsers.iter().any(|s| matches!(s.everywhere, Everywhere::Off | Everywhere::On)) {
            let mut chosen = minutes;
            ui.horizontal_wrapped(|ui| {
                let label = ui.label("Unused tabs sleep after").on_hover_text("In Chrome and Brave");
                for m in [2, 5, 10, 30] {
                    ui.selectable_value(&mut chosen, m, format!("{m} min"));
                }
                ui.label("or");
                ui.add(egui::DragValue::new(&mut chosen).range(sleeper::RANGE).suffix(" min")).labelled_by(label.id).on_hover_text("Click to type your own time");
            });
            if chosen != minutes {
                self.minutes = Some(chosen);
            }
        }
        ui.checkbox(&mut self.more, "Save even more: also stop looking for TVs to cast to");
        ui.add_space(6.0);
        look::halves(ui, |ui, half| {
            for s in look.browsers.iter().skip(half).step_by(2) {
                self.browser(ui, s);
            }
        });
    }

    fn browser(&mut self, ui: &mut egui::Ui, s: &Seen) {
        let name = s.browser.name;
        let trouble = s.error.is_some() || !s.lost.is_empty() || s.state == State::Unclear;
        look::panel_card(ui, trouble, |ui| {
            let m = &s.memory;
            let count = if s.profiles.len() == 1 { "1 profile".into() } else { format!("{} profiles", s.profiles.len()) };
            let open = if s.state == State::Closed { "closed" } else { "open" };
            look::entry(ui, name, &format!("{count}, {open}"), 36.0, |ui| {
                if m.total > 0 {
                    let more = if m.reserved > 0 { format!("{} reserved", size(m.reserved)) } else { String::new() };
                    look::number(ui, &size(m.total), &more, 19.0);
                }
            });
            if m.total > 0 {
                let rest = m.total.saturating_sub(m.pages + m.extensions);
                look::split(ui, &[("Pages", size(m.pages), m.pages), ("Extensions", size(m.extensions), m.extensions), ("Browser itself", size(rest), rest)]);
            }
            if s.state == State::Unclear {
                look::bullet(ui, WARN, "Close it yourself before you make it lighter. The app cannot tell which program it is.");
            }
            if let Some(e) = &s.error {
                look::bullet(ui, WARN, e);
                return;
            }
            ui.separator();
            let left: Vec<&str> = s.todo.iter().filter(|c| self.more || !c.more).fold(vec![], |mut v, c| {
                if !v.contains(&c.about) {
                    v.push(c.about);
                }
                v
            });
            if left.is_empty() {
                look::entry(ui, "Settings", "Everything is set", 0.0, |ui| look::chip(ui, GOOD, "Done"));
            } else {
                let text = if left.len() == 1 { "1 change is ready".into() } else { format!("{} changes are ready", left.len()) };
                let on = !self.skip.contains(name);
                look::entry(ui, "Settings", &text, 0.0, |ui| {
                    if look::switch(ui, on, true, &format!("Change {name} with \"Make lighter\"")) {
                        if on { self.skip.insert(name) } else { self.skip.remove(name) };
                    }
                });
                for l in left {
                    look::bullet(ui, WARN, l);
                }
            }
            if !s.lost.is_empty() {
                look::bullet(ui, WARN, &format!("{name} changed these back: {}. The Help page has instructions for a coding assistant.", s.lost.join(", ")));
            }
            ui.separator();
            ui.label(RichText::new("Tab sleeper").strong());
            let (all, have) = (s.profiles.len(), s.profiles.iter().filter(|p| p.sleeper).count());
            match s.everywhere {
                Everywhere::On => {
                    let text = if have < all { format!("{have} of {all} have it. The others get it when you open them.") } else { format!("Tabs sleep after {} without use", actions::time(s.minutes.unwrap_or(5))) };
                    return look::entry(ui, "All profiles", &text, 0.0, |ui| look::chip(ui, GOOD, "Done"));
                }
                Everywhere::Off if have < all => {
                    look::bullet(ui, WARN, &format!("{} of {all} profiles keep every tab awake. \"Make lighter\" adds it to all of them.", all - have));
                }
                Everywhere::Off => look::bullet(ui, WARN, "Added by hand, so it may keep 6 tabs awake. \"Make lighter\" sets that to 0, except where you saved other options yourself."),
                Everywhere::Company => {
                    look::bullet(ui, WARN, "A company manages the extensions here, so ask its administrator if you cannot add it.");
                }
                _ => {}
            }
            ui.add(egui::Label::new(RichText::new("If you add it yourself, set 5 minutes and 0 inactive tabs in its options. Without that it hardly saves anything.").small().weak()).wrap());
            for p in &s.profiles {
                let state = if p.sleeper { "Auto Tab Discard is installed" } else { "Unused tabs stay in memory" };
                look::entry(ui, &p.name, state, 26.0, |ui| {
                    if p.sleeper {
                        return look::chip(ui, GOOD, "Added");
                    }
                    if ui.button("Add").on_hover_text(format!("Opens the extension's page in {}", p.name)).clicked() {
                        let (b, p) = (s.browser.clone(), p.clone());
                        self.run(move |_, _| {
                            system::open_page(&b, &p.dir, &format!("https://chromewebstore.google.com/detail/{}", browsers::SLEEPER))?;
                            Ok(format!("The page opens in {}. Press \"Add\" there, then open the extension's options.", p.name))
                        });
                    }
                });
            }
        });
    }

    fn computer(&mut self, ui: &mut egui::Ui, look: &Look, trend: &VecDeque<(Instant, f32)>) {
        let used = look.total.saturating_sub(look.free);
        let part = used as f32 / look.total.max(1) as f32;
        look::panel_card(ui, part > 0.9, |ui| {
            look::entry(ui, "Memory in use", &format!("{} of {} are free", size(look.free), size(look.total)), 0.0, |ui| look::number(ui, &format!("{:.0}%", part * 100.0), &size(used), 23.0));
            let points: Vec<(f32, f32)> = trend.iter().map(|(at, part)| (at.elapsed().as_secs_f32(), *part)).collect();
            look::trend(ui, &points, |p| size((look.total as f64 * p as f64) as u64));
        });
        look::halves(ui, |ui, half| if half == 0 { self.heavy(ui, look) } else { self.startup(ui, look) });
    }

    fn startup(&mut self, ui: &mut egui::Ui, look: &Look) {
        look::card(ui, GOOD, "Starts with your computer", |ui| {
            ui.add(egui::Label::new(RichText::new("Turning one off does not remove it. You can still open it yourself.").small().weak()).wrap());
            for s in &look.startup {
                let memory = if s.memory > 0 { format!("{} now. ", size(s.memory)) } else { String::new() };
                let advice = match s {
                    Startup { on: false, .. } => "Off",
                    Startup { keep: true, .. } => "Leave on: security or hardware",
                    Startup { shared: true, .. } => "For all users: use the system's list",
                    _ => "Turn off if you do not need it right away",
                };
                ui.push_id(&s.id, |ui| {
                    look::entry(ui, &s.name, &format!("{memory}{advice}"), 0.0, |ui| {
                        if look::switch(ui, s.on, !s.shared && (!s.keep || !s.on), &format!("{} at startup", s.name)) {
                            let s = s.clone();
                            self.run(move |_, _| actions::switch_startup(&s, !s.on));
                        }
                    });
                });
            }
            if look.startup.is_empty() {
                ui.label("Nothing found.");
            }
            if ui.button("Open the system's own list").clicked() {
                self.run(|_, _| system::startup_settings().map(|_| "The rest is in the system's own settings.".into()));
            }
        });
    }

    fn heavy(&mut self, ui: &mut egui::Ui, look: &Look) {
        look::card(ui, GOOD, "Uses the most memory now", |ui| {
            let most = look.heavy.first().map_or(1, |h| h.memory).max(1) as f32;
            let about = if cfg!(windows) { "The large number is what Task Manager shows. Reserved also counts parts that Windows compressed or moved to the disk." } else { "Everything of the same program is added up." };
            ui.add(egui::Label::new(RichText::new(about).small().weak()).wrap());
            for h in &look.heavy {
                let parts = if h.parts > 1 { format!("{} parts", h.parts) } else { "1 part".into() };
                let more = if h.reserved > 0 { format!("{} reserved", size(h.reserved)) } else { String::new() };
                look::entry(ui, &h.name, &parts, 0.0, |ui| look::number(ui, &size(h.memory), &more, 15.0));
                let color = look::series(ui)[0];
                look::meter(ui, h.memory as f32 / most, color);
            }
        });
        if let Some(effects) = &look.effects {
            let on = effects.iter().any(|(_, v)| v == "true");
            look::card(ui, GOOD, "Window effects", |ui| {
                let text = if on { "Moving windows and see-through surfaces cost speed on a slow computer." } else { "Off. The Undo page brings them back." };
                ui.add(egui::Label::new(text).wrap());
                if on && ui.button("Turn effects off").clicked() {
                    self.run(|_, _| actions::effects_off());
                }
            });
        }
    }

    fn undo(&mut self, ui: &mut egui::Ui, look: &Look) {
        if let Some(e) = &look.history_error {
            return look::card(ui, WARN, "The history cannot be read", |ui| {
                ui.add(egui::Label::new(format!("{e} The copies of the browser files are in {}.", actions::folder().join("backups").display())).wrap());
            });
        }
        let open = look.history.iter().filter(|e| !e.undone).count();
        if look.history.is_empty() {
            return look::card(ui, GOOD, "Nothing to undo", |ui| {
                ui.label("Everything this app changes appears here.");
            });
        }
        if open > 0 && look::hero(ui, "Go back to how it was", "Puts back everything this app changed. Settings you changed yourself since then stay.", "Undo everything") {
            self.confirm = Some(Confirm { title: "Undo everything?", text: CLOSING.into(), button: "Undo everything", work: Box::new(actions::undo_all) });
        }
        look::card(ui, GOOD, "What was changed", |ui| {
            for (n, e) in look.history.iter().enumerate().rev() {
                let state = format!("{}{}", e.when, if e.undone { ", undone" } else { "" });
                ui.push_id(n, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_height(36.0);
                        let button = egui::Button::new("Undo").min_size(egui::vec2(64.0, 0.0));
                        if ui.add_enabled(!e.undone, button).clicked() {
                            if matches!(e.what, actions::What::Browser { .. }) {
                                self.confirm = Some(Confirm { title: "Undo this?", text: CLOSING.into(), button: "Undo", work: Box::new(move |pc, say| actions::undo(n, pc, say)) });
                            } else {
                                self.run(move |pc, say| actions::undo(n, pc, say));
                            }
                        }
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.add(egui::Label::new(RichText::new(e.title()).strong()).truncate());
                            ui.add(egui::Label::new(RichText::new(state).small().weak()).truncate());
                        });
                    });
                });
            }
        });
        if ui.button("Open the folder with the copies").clicked() {
            self.run(|_, _| {
                let program = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
                std::process::Command::new(program).arg(actions::folder()).spawn().map(|_| "The folder is open.".into()).map_err(|e| e.to_string())
            });
        }
    }

    fn updates(&mut self, ui: &mut egui::Ui) {
        use update::{Ask, Phase};
        let status = self.update.lock().unwrap().clone();
        let version = format!("This is version {}. ", update::VERSION);
        let (color, text) = match &status.phase {
            Phase::Waiting => (GOOD, version),
            Phase::Checking => (GOOD, format!("{version}Looking for a newer one...")),
            Phase::Newest => (GOOD, format!("{version}It is the newest.")),
            Phase::Found(v) => (GOOD, format!("{version}Version {v} is out.")),
            Phase::Downloading(v) => (GOOD, format!("{version}Downloading and checking {v}...")),
            Phase::Ready(v) if status.auto => (GOOD, format!("{version}Version {v} is ready and starts when you are not using Lighten.")),
            Phase::Ready(v) => (GOOD, format!("{version}Version {v} is ready.")),
            Phase::Installing(v) => (GOOD, format!("{version}Changing to {v}...")),
            Phase::Problem(e) => (WARN, format!("{version}{e}")),
        };
        let working = matches!(status.phase, Phase::Checking | Phase::Downloading(_) | Phase::Installing(_));
        look::card(ui, color, "Updates", |ui| {
            ui.add(egui::Label::new(text).wrap());
            ui.add_enabled_ui(!working, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if let Some(v) = &status.offer {
                        let text = format!("Update to v{v} now");
                        if ui.add(main_button(&text)).clicked() {
                            let _ = self.updates.send(Ask::Install);
                        }
                    }
                    if ui.button("Check for updates").clicked() {
                        let _ = self.updates.send(Ask::Check);
                    }
                });
            });
            look::entry(ui, "Update by itself", "Asks GitHub every 2 hours", 0.0, |ui| {
                if look::switch(ui, status.auto, true, "Update by itself") {
                    // Shown at once; the download may keep the other side busy.
                    self.update.lock().unwrap().auto = !status.auto;
                    let _ = self.updates.send(Ask::Auto(!status.auto));
                }
            });
        });
    }

    fn help(&mut self, ui: &mut egui::Ui, look: &Look) {
        self.updates(ui);
        let text = actions::prompt(look);
        if look::hero(ui, "Did it not work?", "Copy these instructions and paste them into a coding assistant such as OpenCode. It can then do the same work by hand on this computer.", "Copy instructions") {
            ui.ctx().copy_text(text.clone());
            self.run(|_, _| Ok("Copied. Paste it into your coding assistant.".into()));
        }
        look::card(ui, GOOD, "The instructions", |ui| {
            ui.add(egui::Label::new(RichText::new("Written live from what the app sees on this computer, so everyone gets a different text. It is sent nowhere. Your user name, profile names, sites and passwords are not in them.").weak()).wrap());
            ui.add(egui::Label::new(RichText::new(text).size(13.0)).wrap().selectable(true));
        });
    }
}

impl window::App for App {
    fn ui(&mut self, ui: &mut egui::Ui) {
        let shared = self.shared.clone();
        let mut shared = shared.lock().unwrap();
        let focused = ui.input(|i| i.focused);
        if focused && !std::mem::replace(&mut shared.focused, focused) {
            let _ = self.jobs.send(Job::Refresh);
        }
        shared.focused = focused;
        shared.tab = self.tab;
        if ui.input(|i| !i.events.is_empty()) || shared.last_input.is_none() {
            shared.last_input = Some(Instant::now());
        }
        if shared.look.is_some() {
            if let Some(fresh) = self.fresh.take() {
                if fresh.minimized {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                update::arrived(fresh.replaces);
            }
        }
        let status = self.update.lock().unwrap().clone();
        let installing = matches!(status.phase, update::Phase::Installing(_));
        shared.minimized = ui.input(|i| i.viewport().minimized).unwrap_or(false);

        let trouble = shared.look.as_ref().is_some_and(|l| l.browsers.iter().any(|b| b.error.is_some() || !b.lost.is_empty())) || matches!(shared.message, Some(Err(_)));
        let new_version = status.offer.is_some();
        let pages = |ui: &mut egui::Ui, current: &mut Tab| {
            for (tab, name) in Tab::ALL {
                let mut item = egui::Button::selectable(*current == tab, name).min_size(egui::vec2(0.0, 36.0));
                if tab == Tab::Help && trouble {
                    item = item.right_text(RichText::new("!").color(WARN).strong());
                } else if tab == Tab::Help && new_version && *current != tab {
                    item = item.right_text(RichText::new("New").color(GOOD).strong());
                }
                if ui.add(item).clicked() {
                    *current = tab;
                }
            }
        };
        // A side bar would take a third of a narrow window, so the pages move to the top.
        if ui.available_width() < 720.0 {
            egui::Panel::top("pages-top").show(ui, |ui| {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    pages(ui, &mut self.tab);
                });
                ui.add_space(6.0);
            });
        } else {
            egui::Panel::left("pages").exact_size(180.0).resizable(false).show(ui, |ui| {
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    look::logo(ui);
                    ui.label(RichText::new("Lighten").size(19.0).strong());
                });
                ui.add_space(12.0);
                ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    pages(ui, &mut self.tab);
                });
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.add_space(10.0);
                    ui.label(RichText::new(format!("Version {}", update::VERSION)).small().weak());
                    look::chip(ui, GOOD, "Live");
                });
            });
        }

        let mut dismiss = false;
        if shared.busy.is_some() || shared.message.is_some() {
            egui::Panel::bottom("message").show(ui, |ui| {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| match (&shared.busy, &shared.message) {
                    (Some(b), _) => drop(ui.label(RichText::new(b).strong())),
                    (None, Some(m)) => {
                        dismiss = ui.button("OK").clicked();
                        match m {
                            Ok(t) => ui.colored_label(GOOD, t),
                            Err(t) => ui.colored_label(WARN, t),
                        };
                    }
                    _ => {}
                });
                ui.add_space(6.0);
            });
        }
        if dismiss {
            shared.message = None;
        }

        let frame = egui::Frame::central_panel(ui.style()).inner_margin(egui::Margin::symmetric(if ui.available_width() < 600.0 { 12 } else { 24 }, 8));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt(self.tab as u8).auto_shrink(false).show(ui, |ui| {
                ui.add_space(8.0);
                // Fills the window. Only on very wide screens do the edges stay free, so lines remain readable.
                let spare = (ui.available_width() - 1800.0).max(0.0) / 2.0;
                let area = ui.available_rect_before_wrap().shrink2(egui::vec2(spare, 0.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| match &shared.look {
                    None => drop(ui.label("Looking at your browsers...")),
                    Some(look) => {
                        ui.add_enabled_ui(shared.busy.is_none() && !installing, |ui| match self.tab {
                            Tab::Browsers => self.browsers(ui, look),
                            Tab::Computer => self.computer(ui, look, &shared.trend),
                            Tab::Undo => self.undo(ui, look),
                            Tab::Help => self.help(ui, look),
                        });
                    }
                });
            });
        });

        if let Some(c) = self.confirm.take() {
            let mut choice = None;
            let modal = look::dialog(ui.ctx(), egui::Id::unique("confirm"), 440.0, |ui| {
                ui.heading(c.title);
                ui.label(&c.text);
                ui.horizontal(|ui| {
                    if ui.add(main_button(c.button)).clicked() {
                        choice = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(false);
                    }
                });
            });
            match choice {
                Some(true) => drop(self.jobs.send(Job::Run(c.work))),
                Some(false) => {}
                None if modal.should_close() => {}
                None => self.confirm = Some(c),
            }
        }
        shared.asking = self.confirm.is_some();
    }
}

/// The same work without a window, for very small computers and for the tests.
fn terminal(command: &str, args: &[String]) -> Res<()> {
    let mut pc = Computer::new();
    let say = |t: String| println!("{t}");
    match command {
        "--check" => {
            let look = actions::look(&mut pc);
            println!("Memory: {} of {} free", size(look.free), size(look.total));
            for s in &look.browsers {
                println!("{}: {:?}, {} in {} page processes, {} profiles, {} settings to change", s.browser.name, s.state, size(s.memory.total), s.memory.page_count, s.profiles.len(), s.todo.len());
                if let Some(e) = &s.error {
                    println!("  {e}");
                }
            }
            for h in &look.heavy {
                println!("  {}: {}{}", h.name, size(h.memory), reserved(h.reserved));
            }
            println!("Startup programs: {}, changes that can be undone: {}", look.startup.len(), look.history.iter().filter(|e| !e.undone).count());
        }
        // An older version runs this before it trusts this one: look at everything once and change nothing.
        "--self-test" => {
            actions::look(&mut pc);
            println!("{}", update::self_test_answer(update::VERSION));
        }
        "--prompt" => println!("{}", actions::prompt(&actions::look(&mut pc))),
        "--optimize" => {
            let mut failed = vec![];
            for b in browsers::find() {
                match actions::optimize(&b, args.iter().any(|a| a == "--more"), false, &mut pc, &say) {
                    Ok(t) => println!("{t}"),
                    Err(e) => failed.push(e),
                }
            }
            if !failed.is_empty() {
                return Err(failed.join(" "));
            }
        }
        "--sleeper" => {
            let minutes = args.get(1).map_or(Some(5), |m| m.parse().ok()).filter(|m| sleeper::RANGE.contains(m)).ok_or("Give the time in minutes, from 1 to 720.")?;
            let list: Vec<Browser> = browsers::find().into_iter().filter(|b| match sleeper::state(b.name) {
                Everywhere::Off => true,
                Everywhere::On => args.len() > 1 && sleeper::minutes(b.name) != Some(minutes),
                _ => false,
            }).collect();
            let mut names: Vec<String> = list.iter().map(|b| b.name.to_string()).collect();
            names.dedup();
            println!("{}", if names.is_empty() { "There is no browser left to add it to.".into() } else { actions::lighten(&list, names, minutes, false, &mut pc, &say)? });
        }
        // Started by the app itself, with an administrator's rights.
        "--sleeper-set" => sleeper::as_administrator(&args[1..])?,
        "--undo" => println!("{}", actions::undo_all(&mut pc, &say)?),
        _ => return Err("Use --check, --optimize [--more], --sleeper [minutes], --undo or --prompt.".into()),
    }
    Ok(())
}

fn main() -> Res<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().find_map(|a| a.strip_prefix(name));
    let replaces = value("--updated=").and_then(|p| p.parse().ok());
    if let Some(command) = args.first().filter(|a| a.starts_with("--") && replaces.is_none()) {
        return terminal(command, &args);
    }
    let tab = value("--page=").and_then(|n| n.parse::<usize>().ok()).and_then(|n| Tab::ALL.get(n)).map_or(Tab::Browsers, |t| t.0);
    let fresh = Fresh { replaces, minimized: args.iter().any(|a| a == "--minimized"), tab };
    let icon = egui::IconData { rgba: include_bytes!("../assets/icon-64.rgba").to_vec(), width: 64, height: 64 };
    let view = egui::ViewportBuilder::default().with_title("Lighten").with_inner_size([900.0, 700.0]).with_min_inner_size([420.0, 360.0]).with_icon(icon);
    window::run(view, move |ctx| App::new(ctx, fresh))
}

#[cfg(test)]
mod tests {
    use super::*;
    use actions::{Entry, What};
    use browsers::{Memory, Profile};
    use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};

    const SIZES: [(f32, f32); 8] = [(420.0, 360.0), (560.0, 700.0), (719.0, 500.0), (900.0, 700.0), (1100.0, 700.0), (1366.0, 720.0), (1902.0, 1142.0), (3840.0, 2100.0)];

    /// Text that sticks out of the area it is drawn in.
    fn cut_off(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Vec(all) => all.iter().for_each(|s| cut_off(s, clip, out)),
            egui::Shape::Text(t) => {
                let r = t.visual_bounding_rect();
                if r.is_positive() && (r.right() > clip.right() + 1.0 || r.left() < clip.left() - 1.0) {
                    out.push(t.galley.text().to_string());
                }
            }
            _ => {}
        }
    }

    fn sample(trouble: bool) -> App {
        let mut look = Look { total: 8 << 30, free: 1 << 30, effects: Some(vec![("animations".into(), trouble.to_string())]), ..Default::default() };
        for name in ["Chrome", "Edge"] {
            let b = browsers::tests::sample(&format!("ui-{name}-{trouble}"), name);
            let data = b.data.clone();
            let mut s = browsers::look(b, &[]);
            std::fs::remove_dir_all(data).unwrap();
            s.everywhere = if name == "Edge" { Everywhere::Unavailable } else if trouble { Everywhere::Off } else { Everywhere::On };
            s.minutes = (s.everywhere == Everywhere::On).then_some(5);
            let folder = std::mem::replace(&mut s.browser.data, format!("/home/me/{name}").into());
            s.todo.iter_mut().for_each(|c| c.file = s.browser.data.join(c.file.strip_prefix(&folder).unwrap()));
            s.memory = Memory { total: 2_900 << 20, reserved: 4_100 << 20, pages: 1_900 << 20, page_count: 13, extensions: 480 << 20 };
            s.state = State::Running(1);
            if trouble {
                s.profiles.extend(["A client profile with a very long name that goes on and on", "Shop"].map(|n| Profile { dir: n.into(), name: n.into(), extensions: 3, sleeper: false, open: true }));
                s.lost = vec!["Turn on Memory Saver"];
            } else {
                s.todo.clear();
                s.profiles.iter_mut().for_each(|p| p.sleeper = true);
            }
            look.browsers.push(s);
        }
        for (n, name) in ["Music", "Security Agent", "A helper with an extremely long name from a company nobody knows, version 12", "Chat"].iter().enumerate() {
            look.startup.push(Startup { id: n.to_string(), name: name.to_string(), on: n != 3, keep: n == 1, shared: n == 2, memory: (n as u64 * 120) << 20 });
            look.heavy.push(system::Heavy { name: name.to_string(), memory: (900 - n as u64 * 200) << 20, reserved: 2_000 << 20, parts: n + 1 });
            let what = What::Startup { id: "x".into(), name: name.to_string(), on: false };
            look.history.push(Entry { when: "2026-01-02 03:04:05".into(), what, undone: n == 0 || !trouble });
        }
        let message = trouble.then(|| Err("Chrome did not close. Look for a question in one of its windows, then try again.".into()));
        let status = update::Status { phase: if trouble { update::Phase::Problem("The new version did not start (it closed right away). The old one is back.".into()) } else { update::Phase::Ready("9.10.0".into()) }, auto: true, offer: Some("9.10.0".into()) };
        App::with(Arc::new(Mutex::new(Shared { look: Some(look), message, trend: (0..60).map(|n| (Instant::now().checked_sub(Duration::from_secs(180 - n * 3)).unwrap_or_else(Instant::now), 0.6 + (n as f32 / 9.0).sin() / 5.0)).collect(), ..Default::default() })), channel().0, Arc::new(Mutex::new(status)), channel().0)
    }

    /// Draws the window without opening one. LIGHTEN_PICTURES names a folder to keep the pictures in.
    fn draw(app: &mut App, name: &str, size: (f32, f32), theme: egui::Theme) -> Vec<String> {
        let ctx = egui::Context::default();
        look::apply(&ctx);
        ctx.set_theme(theme);
        let mut render = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false);
        let (w, h) = (size.0 as usize, size.1 as usize);
        let mut pixels = vec![[0u8; 4]; w * h];
        let mut cut = vec![];
        for pass in 0..3 {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())), focused: true, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| window::App::ui(app, ui));
            cut.clear();
            out.shapes.iter().for_each(|s| cut_off(&s.shape, s.clip_rect, &mut cut));
            pixels.fill([0; 4]);
            // Only the last pass is looked at; the others settle the layout.
            let shapes = if pass == 2 { ctx.tessellate(out.shapes, 1.0) } else { vec![] };
            render.render(&mut BufferMutRef::new(&mut pixels, w, h), &shapes, &out.textures_delta, 1.0);
            out.textures_delta.clear();
        }
        if let Ok(dir) = std::env::var("LIGHTEN_PICTURES") {
            let mut file = format!("P6 {w} {h} 255\n").into_bytes();
            file.extend(pixels.iter().flat_map(|p| [p[2], p[1], p[0]]));
            std::fs::write(std::path::Path::new(&dir).join(format!("{name}-{w}.ppm")), file).unwrap();
        }
        cut.into_iter().map(|t| format!("{name} at {w}x{h}: {t}")).collect()
    }

    fn draw_all(trouble: bool, theme: egui::Theme) {
        let mut app = sample(trouble);
        let mut cut = vec![];
        for size in SIZES {
            for (tab, name) in Tab::ALL {
                app.tab = tab;
                cut.extend(draw(&mut app, &format!("{name}-{trouble}"), size, theme));
            }
        }
        assert!(cut.is_empty(), "{cut:#?}");
    }

    #[test]
    fn every_page_fits_every_window_with_problems() {
        draw_all(true, egui::Theme::Light);
    }

    #[test]
    fn every_page_fits_every_window_without_problems() {
        draw_all(false, egui::Theme::Dark);
    }
}
