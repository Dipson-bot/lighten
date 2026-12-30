//! Colours, fonts and the few shapes the pages are built from.

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, RichText, Stroke, Theme, Ui};
use std::sync::Arc;

pub const GOOD: Color32 = Color32::from_rgb(46, 160, 87);
pub const WARN: Color32 = Color32::from_rgb(214, 130, 20);
pub const BRAND: Color32 = Color32::from_rgb(36, 110, 78);

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub fn apply(ctx: &egui::Context) {
    // Follows the system's light or dark setting.
    for theme in [Theme::Dark, Theme::Light] {
        let dark = theme == Theme::Dark;
        let pick = |d, l| rgb(if dark { d } else { l });
        let mut v = theme.default_visuals();
        v.panel_fill = pick(0x121518, 0xf4f6f7);
        v.window_fill = pick(0x1d2227, 0xffffff);
        v.faint_bg_color = pick(0x1d2227, 0xffffff);
        v.extreme_bg_color = pick(0x0f1215, 0xffffff);
        v.window_stroke = Stroke::new(1.0, pick(0x323a42, 0xd3dade));
        v.selection.bg_fill = BRAND;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.weak_text_color = Some(pick(0x98a3ad, 0x5a6670));
        v.widgets.noninteractive.fg_stroke.color = pick(0xd5dbe0, 0x2a3138);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pick(0x2a3138, 0xdde3e6));
        for (w, fill) in [
            (&mut v.widgets.inactive, pick(0x2b323a, 0xe6ebee)),
            (&mut v.widgets.hovered, pick(0x37404a, 0xd9e0e4)),
            (&mut v.widgets.active, pick(0x424d58, 0xcbd4d9)),
            (&mut v.widgets.open, pick(0x2b323a, 0xe6ebee)),
        ] {
            w.weak_bg_fill = fill;
            w.bg_fill = fill;
            w.fg_stroke.color = pick(0xeef1f3, 0x1b2126);
            w.bg_stroke = Stroke::NONE;
            w.corner_radius = CornerRadius::same(7);
            w.expansion = 0.0;
        }
        ctx.style_mut_of(theme, |s| {
            s.visuals = v;
            // Animations cost processor time and add nothing here.
            s.animation_time = 0.0;
            s.spacing.item_spacing = egui::vec2(8.0, 7.0);
            s.spacing.button_padding = egui::vec2(13.0, 7.0);
            for (style, font) in s.text_styles.iter_mut() {
                font.size = match style {
                    egui::TextStyle::Heading => 23.0,
                    egui::TextStyle::Small => 12.0,
                    _ => 14.5,
                };
            }
        });
    }
    fonts(ctx);
}

/// Maps the first of these files that exists, so only the parts of a font that are drawn take up memory.
fn open_font(files: &[&str]) -> Option<FontData> {
    files.iter().find_map(|f| {
        let file = std::fs::File::open(f).ok()?;
        // SAFETY: system fonts are not rewritten in place while programs run.
        let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
        // Fonts change at most once after the start, so keeping them for good leaks nothing that matters.
        Some(FontData::from_static(Box::leak(Box::new(map))))
    })
}

/// The system's own font when it is where it belongs; egui's built-in one otherwise.
fn fonts(ctx: &egui::Context) {
    let files: &[&str] = if cfg!(windows) {
        &[r"C:\Windows\Fonts\segoeui.ttf"]
    } else if cfg!(target_os = "macos") {
        &["/System/Library/Fonts/SFNS.ttf", "/System/Library/Fonts/Helvetica.ttc"]
    } else {
        &["/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf", "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/TTF/DejaVuSans.ttf", "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf"]
    };
    let mut defs = FontDefinitions::default();
    if let Some(font) = open_font(files) {
        defs.font_data.insert("system".into(), Arc::new(font));
        defs.families.entry(FontFamily::Proportional).or_default().insert(0, "system".into());
    }
    ctx.set_fonts(defs);
}

fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(11.0, 11.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 5.0, color);
}

fn panel(ui: &Ui) -> egui::Frame {
    let v = ui.visuals();
    egui::Frame::new().fill(v.faint_bg_color).stroke(v.widgets.noninteractive.bg_stroke).corner_radius(12).inner_margin(16)
}

/// A titled box.
pub fn card(ui: &mut Ui, color: Color32, title: &str, body: impl FnOnce(&mut Ui)) {
    panel_card(ui, color == WARN, |ui| {
        ui.add(egui::Label::new(RichText::new(title).size(17.0).strong()).wrap());
        body(ui);
    });
}

/// A box; the coloured edge marks a problem.
pub fn panel_card(ui: &mut Ui, trouble: bool, body: impl FnOnce(&mut Ui)) {
    let shown = panel(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        body(ui);
    });
    let color = WARN;
    if trouble {
        let mut edge = shown.response.rect.shrink2(egui::vec2(0.0, 10.0));
        edge.set_width(4.0);
        ui.painter().rect_filled(edge, 2, color);
    }
    ui.add_space(6.0);
}

/// The box at the top of the overview: what is going on, and the button that helps.
pub fn hero(ui: &mut Ui, title: &str, about: &str, button: &str) -> bool {
    let mut clicked = false;
    panel(ui).inner_margin(20).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let press = |ui: &mut Ui| ui.add(main_button(button).min_size(egui::vec2(0.0, 40.0))).clicked();
        let words = |ui: &mut Ui| {
            ui.heading(title);
            ui.add(egui::Label::new(RichText::new(about).weak()).wrap());
        };
        if ui.available_width() < 620.0 {
            words(ui);
            ui.add_space(4.0);
            clicked = press(ui);
        } else {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width() - 210.0);
                    words(ui);
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| clicked = press(ui));
            });
        }
    });
    ui.add_space(8.0);
    clicked
}

/// Two halves next to each other when there is room, below each other when not.
pub fn halves(ui: &mut Ui, mut body: impl FnMut(&mut Ui, usize)) {
    if ui.available_width() < 900.0 {
        body(ui, 0);
        return body(ui, 1);
    }
    let gap = std::mem::replace(&mut ui.spacing_mut().item_spacing.x, 18.0);
    ui.columns(2, |half| {
        for (n, ui) in half.iter_mut().enumerate() {
            ui.spacing_mut().item_spacing.x = gap;
            // Columns stretch everything in them, buttons too.
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| body(ui, n));
        }
    });
    ui.spacing_mut().item_spacing.x = gap;
}

/// How far along something is, from 0 to 1.
pub fn meter(ui: &mut Ui, part: f32, color: Color32) {
    let (area, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 5.0), egui::Sense::hover());
    ui.painter().rect_filled(area, 4, ui.visuals().widgets.inactive.bg_fill);
    let full = egui::Rect::from_min_size(area.min, egui::vec2((area.width() * part.clamp(0.0, 1.0)).max(5.0), 5.0));
    ui.painter().rect_filled(full, 4, color);
}

pub fn bullet(ui: &mut Ui, color: Color32, text: &str) {
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.add_space(5.0);
            dot(ui, color);
        });
        ui.add(egui::Label::new(text).wrap());
    });
}

pub fn dialog(ctx: &egui::Context, id: egui::Id, width: f32, body: impl FnOnce(&mut Ui)) -> egui::ModalResponse<()> {
    let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(22).corner_radius(12);
    egui::Modal::new(id).frame(frame).show(ctx, |ui| {
        ui.set_width(width.min(ctx.content_rect().width() - 70.0));
        body(ui);
    })
}

/// The main button of a box. The label says exactly what happens.
pub fn main_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE).strong()).fill(BRAND)
}

// ---------------------------------------------------------------- parts of the pages

/// Three colours that colour-blind people can tell apart too, for light and dark. Always next to a written label.
pub fn series(ui: &Ui) -> [Color32; 3] {
    if ui.visuals().dark_mode { [rgb(0x338ced), rgb(0xe76624), rgb(0x00a888)] } else { [rgb(0x257de0), rgb(0xf47230), rgb(0x00b894)] }
}

/// The app's sign: a green tile with an arrow.
pub fn logo(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
    ui.painter().rect_filled(r, 7, BRAND);
    let c = r.center();
    let at = |x: f32, y: f32| c + egui::vec2(x, y);
    ui.painter().add(egui::Shape::convex_polygon(vec![at(0.0, -8.0), at(7.0, 0.0), at(-7.0, 0.0)], Color32::WHITE, Stroke::NONE));
    for (y, w) in [(2.0, 8.0), (6.0, 5.0)] {
        ui.painter().rect_filled(egui::Rect::from_center_size(at(0.0, y + 1.0), egui::vec2(w, 2.0)), 1, Color32::WHITE);
    }
}

/// A round sign with the first letter of a name.
pub fn badge(ui: &mut Ui, name: &str, size: f32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), size / 2.0, ui.visuals().widgets.inactive.bg_fill);
    let letter: String = name.chars().next().unwrap_or('?').to_uppercase().collect();
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, letter, egui::FontId::proportional(size * 0.5), ui.visuals().strong_text_color());
}

/// A short state in a small pill.
pub fn chip(ui: &mut Ui, color: Color32, text: &str) {
    let ink = ui.visuals().widgets.inactive.fg_stroke.color;
    let words = ui.painter().layout_no_wrap(text.into(), egui::FontId::proportional(12.0), ink);
    let (r, pill) = ui.allocate_exact_size(egui::vec2(words.size().x + 32.0, 22.0), egui::Sense::hover());
    pill.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    ui.painter().rect_filled(r, 11, ui.visuals().widgets.inactive.bg_fill);
    ui.painter().circle_filled(egui::pos2(r.left() + 13.0, r.center().y), 4.0, color);
    ui.painter().galley(egui::pos2(r.left() + 22.0, r.center().y - words.size().y / 2.0), words, ink);
}

/// A name and a line about it on the left, something to press or read on the right.
pub fn entry(ui: &mut Ui, name: &str, about: &str, badge_size: f32, end: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(38.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            end(ui);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if badge_size > 0.0 {
                    badge(ui, name, badge_size);
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let title = RichText::new(name).strong().size(if badge_size > 30.0 { 17.0 } else { 14.5 });
                    ui.add(egui::Label::new(title).truncate());
                    if !about.is_empty() {
                        ui.add(egui::Label::new(RichText::new(about).small().weak()).truncate());
                    }
                });
            });
        });
    });
}

/// A number with a quieter one below it, at the right edge.
pub fn number(ui: &mut Ui, big: &str, small: &str, size: f32) {
    let height = if small.is_empty() { size + 5.0 } else { size + 22.0 };
    ui.allocate_ui_with_layout(egui::vec2(125.0, height), egui::Layout::top_down(egui::Align::Max), |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.add(egui::Label::new(RichText::new(big).size(size).strong()).extend());
        if !small.is_empty() {
            ui.add(egui::Label::new(RichText::new(small).small().weak()).extend());
        }
    });
}

/// How a whole divides into parts, with a written legend.
pub fn split(ui: &mut Ui, parts: &[(&str, String, u64)]) {
    let colors = series(ui);
    let all = parts.iter().map(|p| p.2).sum::<u64>().max(1) as f32;
    let (area, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 10.0), egui::Sense::hover());
    let shown = parts.iter().filter(|p| p.2 > 0).count().max(1);
    let room = area.width() - 2.0 * (shown - 1) as f32;
    let mut x = area.left();
    for (n, (name, value, bytes)) in parts.iter().enumerate().filter(|(_, p)| p.2 > 0) {
        let w = room * *bytes as f32 / all;
        let r = egui::Rect::from_min_size(egui::pos2(x, area.top()), egui::vec2(w, area.height()));
        ui.painter().rect_filled(r, 3, colors[n % 3]);
        // Taller than the bar, so it is easy to point at.
        ui.interact(r.expand2(egui::vec2(0.0, 6.0)), ui.scope_id().with(("part", n)), egui::Sense::hover()).on_hover_text(format!("{name}: {value}"));
        x += w + 2.0;
    }
    ui.horizontal_wrapped(|ui| {
        for (n, (name, value, _)) in parts.iter().enumerate() {
            // One piece each, so that a narrow window moves a whole label to the next line.
            let font = egui::FontId::proportional(12.0);
            let label = ui.painter().layout_no_wrap(name.to_string(), font.clone(), ui.visuals().weak_text_color());
            let number = ui.painter().layout_no_wrap(value.clone(), font, ui.visuals().text_color());
            let (r, part) = ui.allocate_exact_size(egui::vec2(16.0 + label.size().x + 6.0 + number.size().x + 8.0, 16.0), egui::Sense::hover());
            part.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{name} {value}")));
            ui.painter().rect_filled(egui::Rect::from_center_size(egui::pos2(r.left() + 5.0, r.center().y), egui::Vec2::splat(10.0)), 3, colors[n % 3]);
            let top = r.center().y - label.size().y / 2.0;
            let after = r.left() + 22.0 + label.size().x;
            ui.painter().galley(egui::pos2(r.left() + 16.0, top), label, Color32::PLACEHOLDER);
            ui.painter().galley(egui::pos2(after, top), number, Color32::PLACEHOLDER);
        }
    });
}

/// Memory over the last minutes: seconds ago and the part in use, from 0 to 1, oldest first.
pub fn trend(ui: &mut Ui, points: &[(f32, f32)], say: impl Fn(f32) -> String) {
    const SPAN: f32 = 180.0;
    let (area, hover) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 84.0), egui::Sense::hover());
    let plot = area.with_max_y(area.bottom() - 16.0);
    let line = ui.visuals().widgets.noninteractive.bg_stroke;
    for y in [0.0, 0.5, 1.0] {
        ui.painter().hline(plot.x_range(), plot.bottom() - plot.height() * y, line);
    }
    let font = egui::FontId::proportional(12.0);
    let weak = ui.visuals().weak_text_color();
    ui.painter().text(area.left_bottom(), egui::Align2::LEFT_BOTTOM, "3 minutes ago", font.clone(), weak);
    ui.painter().text(area.right_bottom(), egui::Align2::RIGHT_BOTTOM, "now", font, weak);
    let at = |p: &(f32, f32)| egui::pos2(plot.right() - plot.width() * (p.0 / SPAN).min(1.0), plot.bottom() - plot.height() * p.1.clamp(0.0, 1.0));
    let color = series(ui)[0];
    let line: Vec<egui::Pos2> = points.iter().filter(|p| p.0 <= SPAN).map(at).collect();
    if let Some(last) = line.last().copied() {
        ui.painter().add(egui::Shape::line(line, Stroke::new(2.0, color)));
        ui.painter().circle_filled(last, 4.0, color);
    }
    if let Some(mouse) = hover.hover_pos() {
        let near = points.iter().filter(|p| p.0 <= SPAN).min_by(|a, b| (at(a).x - mouse.x).abs().total_cmp(&(at(b).x - mouse.x).abs()));
        if let Some(p) = near {
            ui.painter().vline(at(p).x, plot.y_range(), Stroke::new(1.0, ui.visuals().weak_text_color()));
            ui.painter().circle_filled(at(p), 4.0, color);
            hover.on_hover_text(format!("{}, {:.0} seconds ago", say(p.1), p.0));
        }
    }
}

/// An on/off switch. True when it was pressed.
pub fn switch(ui: &mut Ui, on: bool, enabled: bool, about: &str) -> bool {
    let (r, press) = ui.allocate_exact_size(egui::vec2(40.0, 22.0), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    press.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, on, about));
    let v = ui.visuals();
    let fill = if on { GOOD } else { v.widgets.active.bg_fill };
    let fade = |c: Color32| if enabled { c } else { c.gamma_multiply(0.45) };
    ui.painter().rect_filled(r, 11, fade(fill));
    ui.painter().circle_filled(egui::pos2(if on { r.right() - 11.0 } else { r.left() + 11.0 }, r.center().y), 8.0, fade(Color32::WHITE));
    if press.has_focus() || (enabled && press.hovered()) {
        ui.painter().rect_stroke(r.expand(2.0), 13, Stroke::new(1.5, v.weak_text_color()), egui::StrokeKind::Outside);
    }
    let clicked = press.clicked();
    press.on_hover_text(about);
    clicked
}
