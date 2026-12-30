//! The boxes about projects kept on GenUju: the list with the older versions, where to save, clips that are only on this
//! computer, and a project that was saved somewhere else. Each keeps its size while it works.

use egui::{Color32, Frame, Margin, RichText, Ui, vec2};

use super::*;
use crate::icons::{self, Icon};
use crate::panels::file_dialogs::{button, modal_frame};
use crate::theme::Tokens;

/// What was clicked in a box.
enum Act {
    None,
    Close,
    /// Leaves it working and goes back to the project.
    Hide,
    Open(String, Option<u64>),
    Older(Row),
    Back,
    Rename(String, String),
    Delete(String),
    Save,
    SaveWithout,
    Copy,
    OpenOther,
}

pub(super) fn show(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let (showing, job, waits) = with(|s| (s.showing.clone(), s.job.clone(), s.then.is_some()));
    let busy = job.as_ref().map(|j| j.text.clone());
    let opening = matches!(job.as_ref().map(|j| &j.step), Some(Step::Opening { .. }));
    let act = match showing {
        Some(Showing::List(mut l)) => {
            let act = list(app, ctx, &mut l, busy.as_deref().filter(|_| opening));
            // What was typed; an answer that came meanwhile is newer than the copy drawn from.
            with(|s| {
                if let Some(Showing::List(kept)) = &mut s.showing {
                    (kept.search, kept.row) = (l.search, l.row);
                }
            });
            act
        }
        Some(Showing::Where(mut w)) => {
            let act = place(app, ctx, &mut w, busy.as_deref());
            with(|s| {
                if let Some(Showing::Where(kept)) = &mut s.showing {
                    (kept.name, kept.genuju, kept.with_clips) = (w.name, w.genuju, w.with_clips);
                }
            });
            act
        }
        Some(Showing::Newer(mut n)) => {
            let act = newer(app, ctx, &mut n, busy.as_deref());
            with(|s| {
                if let Some(Showing::Newer(kept)) = &mut s.showing {
                    kept.name = n.name;
                }
            });
            act
        }
        Some(Showing::Clips(c)) => clips(app, ctx, &c, busy.as_deref()),
        // Nothing may change in the project that is about to be replaced or closed.
        None if opening || (waits && busy.is_some()) => working(app, ctx, busy.as_deref().unwrap_or_default(), opening),
        None => return,
    };
    act_on(app, act);
}

fn act_on(app: &mut FilmcraftApp, act: Act) {
    match act {
        Act::None => {}
        Act::Close => {
            // Its download is no longer wanted.
            if let Some(job) = with(|s| s.job.take_if(|j| matches!(j.step, Step::Opening { .. }))) {
                with(|s| s.out.push((json!({"kind": "stopProject", "ask": job.ask}), Vec::new())));
                app.status(tl!("Not opened"));
            }
            cancel(app);
        }
        // It goes on by itself; the window stays open.
        Act::Hide => with(|s| (s.showing, s.then) = (None, None)),
        Act::Open(id, version) => open_from_list(app, &id, version),
        Act::Older(row) => {
            let ask = ask("versions", json!({"id": row.id}), Vec::new());
            with(|s| {
                if let Some(Showing::List(l)) = &mut s.showing {
                    (l.older, l.versions, l.row, l.error, l.ask) = (Some(row), None, None, None, ask);
                }
            });
        }
        Act::Back => with(|s| {
            if let Some(Showing::List(l)) = &mut s.showing {
                (l.older, l.versions, l.row, l.error, l.ask) = (None, None, None, None, 0);
            }
        }),
        Act::Rename(id, name) => {
            let ask = ask("renameProject", json!({"id": id, "name": name}), Vec::new());
            if with(|s| s.home.as_ref().is_some_and(|h| h.id == id)) {
                std::sync::Arc::make_mut(&mut app.session.project).name.clone_from(&name);
                change_note(app, |h| h.name = name);
            }
            asked_in_list(ask);
        }
        Act::Delete(id) => asked_in_list(ask("deleteProject", json!({"id": id}), Vec::new())),
        Act::Save => match with(|s| s.showing.clone()) {
            Some(Showing::Where(w)) if w.genuju => {
                with(|s| {
                    if let Some(Showing::Where(kept)) = &mut s.showing {
                        kept.error = None;
                    }
                });
                let target = Target::New { name: w.name.trim().to_owned(), copy: w.command == "file.saveCopy" };
                if w.with_clips && !w.clips.paths.is_empty() { upload(app, &w.clips.paths, Some(target)) } else { store(app, target) }
            }
            Some(Showing::Where(w)) => {
                let then = with(|s| {
                    s.showing = None;
                    s.then.take()
                });
                if then.is_some() {
                    app.ui.clip_dialog = then;
                    with(|s| s.go_on = true);
                    return;
                }
                with(|s| (s.direct, s.typed) = (true, Some(w.name)));
                if let Err(e) = app.file_dialog(&w.command, &json!({})) {
                    app.status(e);
                }
            }
            Some(Showing::Clips(c)) => {
                with(|s| {
                    if let Some(Showing::Clips(kept)) = &mut s.showing {
                        kept.error = None;
                    }
                });
                upload(app, &c.clips.paths, c.saving.then_some(Target::Same));
            }
            _ => {}
        },
        Act::SaveWithout => {
            if let Some(Showing::Clips(c)) = with(|s| s.showing.take()) {
                change_note(app, |h| h.kept.extend(c.clips.paths));
                store(app, Target::Same);
            }
        }
        Act::Copy => {
            let Some(Showing::Newer(n)) = with(|s| s.showing.clone()) else { return };
            store(app, Target::New { name: n.name.trim().to_owned(), copy: false });
        }
        Act::OpenOther => {
            let Some(Showing::Newer(n)) = with(|s| s.showing.take()) else { return };
            // The prompt it came from was about these changes, and they were just given up.
            with(|s| s.then = None);
            change_note(app, |h| h.unsent = false);
            open_marked(app, &format!("{MARK}{}", n.id));
        }
    }
}

fn asked_in_list(ask: u64) {
    with(|s| {
        if let Some(Showing::List(l)) = &mut s.showing {
            (l.row, l.error, l.ask) = (None, None, ask);
        }
    });
}

// ------------------------------------------------------------------------------------------------ drawing

const WIDTH: f32 = 680.0;

fn modal(app: &mut FilmcraftApp, ctx: &egui::Context, id: &str, title: &str, body: impl FnOnce(&mut FilmcraftApp, &mut Ui)) -> bool {
    let t = app.tokens;
    let r = egui::Modal::new(egui::Id::unique(("genuju-box", id))).frame(modal_frame(&t)).show(ctx, |ui| {
        ui.set_width(WIDTH);
        ui.visuals_mut().indent_has_left_vline = false;
        Frame::new().inner_margin(Margin { left: 28, right: 28, top: 24, bottom: 20 }).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(title).size(18.0).strong().color(t.text)).truncate());
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(8.0);
            body(app, ui);
        });
    });
    (r.should_close() || crate::framework::escape_pressed(ctx)) && !ctx.input(|i| i.pointer.any_down())
}

fn hint(ui: &mut Ui, t: &Tokens, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(t.text_dim));
}

/// How far something is, in the site's yellow; it slides while there is nothing to measure.
fn bar(ui: &mut Ui, t: &Tokens, width: f32, on: bool, part: Option<f32>) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), egui::Sense::hover());
    if !on {
        return;
    }
    let paint = ui.painter_at(rect);
    paint.rect_filled(rect, 3.0, t.hover);
    let (left, wide) = match part {
        Some(part) => (0.0, rect.width() * part),
        None => {
            ui.ctx().request_repaint();
            let wide = rect.width() * 0.35;
            let at = (ui.input(|i| i.time) / 1.2).fract() as f32;
            (at * (rect.width() + wide) - wide, wide)
        }
    };
    let fill = egui::Rect::from_min_size(rect.min + vec2(left, 0.0), vec2(wide, rect.height()));
    paint.rect_filled(fill, 3.0, Color32::from_rgb(0xff, 0xc5, 0x3d));
}

/// The bar, and the line that says what it is doing or what went wrong. Room for both is always kept, so nothing moves.
fn line(ui: &mut Ui, t: &Tokens, busy: Option<&str>, error: Option<&str>) {
    let (text, colour) = match (busy, error) {
        (Some(b), _) => (format!("{b}…"), t.text_dim),
        (None, Some(e)) => (e.to_owned(), Color32::from_rgb(0xe0, 0x60, 0x60)),
        (None, None) => (String::new(), t.text_dim),
    };
    bar(ui, t, ui.available_width(), busy.is_some(), with(|s| s.job.as_ref().and_then(|j| j.part)));
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_min_height(34.0);
        ui.label(RichText::new(text).size(12.0).color(colour));
    });
}

fn name_field(app: &mut FilmcraftApp, ui: &mut Ui, id: &str, name: &mut String, on: bool) {
    let r = ui.add_enabled(on, egui::TextEdit::singleline(name).char_limit(NAME_MAX).desired_width(ui.available_width()).font(Tokens::ui(13.0)));
    crate::widgets::select_all_on_focus(ui, &r, name);
    app.auto.add_response(id, &r, "Name");
}

fn megabytes(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if mb >= 1024.0 { format!("{:.1} GB", mb / 1024.0) } else { format!("{:.0} MB", mb.max(1.0)) }
}

fn clip_count(clips: &Local) -> String {
    let n = clips.paths.len();
    if n == 1 { tlf!("1 clip, {size}", size = megabytes(clips.bytes)) } else { tlf!("{n} clips, {size}", n, size = megabytes(clips.bytes)) }
}

fn place(app: &mut FilmcraftApp, ctx: &egui::Context, w: &mut WhereBox, busy: Option<&str>) -> Act {
    let t = app.tokens;
    let mut act = Act::None;
    let copy = w.command == "file.saveCopy";
    let close = modal(app, ctx, "where", if copy { tl!("Save a Copy") } else { tl!("Save Project") }, |app, ui| {
        let on = busy.is_none();
        ui.label(RichText::new(tl!("Name")).size(12.5).color(t.text_dim));
        name_field(app, ui, "genuju.save.name", &mut w.name, on);
        ui.add_space(12.0);
        ui.label(RichText::new(tl!("Where")).size(12.5).color(t.text_dim));
        ui.add_enabled_ui(on, |ui| {
            for (genuju, id, label, about) in [
                (true, "genuju.save.genuju", tl!("GenUju"), tl!("Opens on the site and on any computer you sign in on.")),
                (false, "genuju.save.computer", tl!("This computer"), tl!("You choose the folder next.")),
            ] {
                let r = ui.radio(w.genuju == genuju, RichText::new(label).size(13.5).color(t.text));
                app.auto.add_response(id, &r, label);
                if r.clicked() {
                    w.genuju = genuju;
                }
                ui.indent(id, |ui| hint(ui, &t, about));
                ui.add_space(4.0);
            }
            if !w.clips.paths.is_empty() || w.clips.refused > 0 {
                ui.add_space(6.0);
                ui.add_enabled_ui(w.genuju && !w.clips.paths.is_empty(), |ui| {
                    let label = tl!("Also upload the clips that are only on this computer");
                    let r = ui.checkbox(&mut w.with_clips, RichText::new(label).size(13.5).color(t.text));
                    app.auto.add_response("genuju.save.clips", &r, label);
                });
                let mut about = if w.clips.paths.is_empty() {
                    String::new()
                } else {
                    tlf!("{clips}. Without this they show only on this computer.", clips = clip_count(&w.clips))
                };
                if w.clips.refused > 0 {
                    about = format!("{about} {}", tlf!("{n} files Assets doesn't take stay here.", n = w.clips.refused));
                }
                ui.indent("genuju-clips", |ui| hint(ui, &t, about.trim()));
            }
        });
        ui.add_space(8.0);
        line(ui, &t, busy, w.error.as_deref());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !on {
                if button(app, ui, "genuju.save.hide", tl!("Keep Editing"), false) {
                    act = Act::Hide;
                }
                return;
            }
            let ok = !w.name.trim().is_empty();
            if button(app, ui, "genuju.save.ok", if w.genuju { tl!("Save") } else { tl!("Choose Folder…") }, true) && ok {
                act = Act::Save;
            }
            if button(app, ui, "genuju.save.cancel", tl!("Cancel"), false) {
                act = Act::Close;
            }
        });
        if on && !w.name.trim().is_empty() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            act = Act::Save;
        }
    });
    if close && busy.is_none() { Act::Close } else { act }
}

fn clips(app: &mut FilmcraftApp, ctx: &egui::Context, c: &ClipsBox, busy: Option<&str>) -> Act {
    let t = app.tokens;
    let mut act = Act::None;
    let close = modal(app, ctx, "clips", tl!("Clips on This Computer"), |app, ui| {
        if c.clips.paths.is_empty() {
            ui.label(RichText::new(tl!("Every clip that can be uploaded is on GenUju already.")).size(13.5).color(t.text));
        } else {
            ui.label(RichText::new(tlf!("{clips}, in this project but only on this computer.", clips = clip_count(&c.clips))).size(13.5).color(t.text));
            ui.add_space(4.0);
            hint(
                ui,
                &t,
                tl!(
                    "Upload them to your Assets and the project opens complete on the site and on other computers. Without them it shows them as missing there."
                ),
            );
        }
        if c.clips.refused > 0 {
            hint(ui, &t, &tlf!("{n} files Assets doesn't take stay here.", n = c.clips.refused));
        }
        ui.add_space(8.0);
        line(ui, &t, busy, c.error.as_deref());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if busy.is_some() {
                if button(app, ui, "genuju.clips.hide", tl!("Keep Editing"), false) {
                    act = Act::Hide;
                }
                return;
            }
            if !c.clips.paths.is_empty() && button(app, ui, "genuju.clips.upload", if c.saving { tl!("Upload and Save") } else { tl!("Upload") }, true) {
                act = Act::Save;
            }
            if c.saving && button(app, ui, "genuju.clips.without", tl!("Save Without Them"), false) {
                act = Act::SaveWithout;
            }
            if button(app, ui, "genuju.clips.cancel", if c.clips.paths.is_empty() { tl!("Close") } else { tl!("Cancel") }, false) {
                act = Act::Close;
            }
        });
    });
    if close && busy.is_none() { Act::Close } else { act }
}

fn newer(app: &mut FilmcraftApp, ctx: &egui::Context, n: &mut NewerBox, busy: Option<&str>) -> Act {
    let t = app.tokens;
    let mut act = Act::None;
    let close = modal(app, ctx, "newer", tl!("This project was saved somewhere else"), |app, ui| {
        let who = match &n.by {
            Some(by) => tlf!("{by} saved it {when}.", by, when = n.when),
            None => tlf!("You saved it in another window or on another computer {when}.", when = n.when),
        };
        ui.label(RichText::new(who).size(13.5).color(t.text));
        ui.add_space(4.0);
        hint(ui, &t, tl!("Your changes here are not in that version. Save them as a copy, or open the other version and lose them."));
        ui.add_space(12.0);
        ui.label(RichText::new(tl!("Name of your copy")).size(12.5).color(t.text_dim));
        name_field(app, ui, "genuju.newer.name", &mut n.name, busy.is_none());
        ui.add_space(8.0);
        line(ui, &t, busy, n.error.as_deref());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if busy.is_some() {
                if button(app, ui, "genuju.newer.hide", tl!("Keep Editing"), false) {
                    act = Act::Hide;
                }
                return;
            }
            if button(app, ui, "genuju.newer.copy", tl!("Save Mine as a Copy"), true) && !n.name.trim().is_empty() {
                act = Act::Copy;
            }
            if button(app, ui, "genuju.newer.open", tl!("Open the Other Version"), false) {
                act = Act::OpenOther;
            }
            if button(app, ui, "genuju.newer.cancel", tl!("Cancel"), false) {
                act = Act::Close;
            }
        });
    });
    if close && busy.is_none() { Act::Close } else { act }
}

fn working(app: &mut FilmcraftApp, ctx: &egui::Context, text: &str, opening: bool) -> Act {
    let t = app.tokens;
    let mut act = Act::None;
    let _ = modal(app, ctx, "working", if opening { tl!("Opening from GenUju") } else { tl!("Saving to GenUju") }, |app, ui| {
        line(ui, &t, Some(text), None);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if button(app, ui, "genuju.working.stop", if opening { tl!("Cancel") } else { tl!("Keep Editing") }, false) {
                act = if opening { Act::Close } else { Act::Hide };
            }
        });
    });
    act
}

const ROW: f32 = 44.0;
const LIST: f32 = 300.0;

fn list(app: &mut FilmcraftApp, ctx: &egui::Context, l: &mut ListBox, busy: Option<&str>) -> Act {
    let t = app.tokens;
    let mut act = Act::None;
    let ready = with(|s| s.ready);
    let free = busy.is_none() && l.ask == 0 && with(|s| s.job.is_none());
    let title = l.older.as_ref().map_or_else(|| tl!("Open from GenUju").to_owned(), |o| tlf!("Older versions of {name}", name = o.name));
    let close = modal(app, ctx, "list", &title, |app, ui| {
        if l.older.is_some() {
            ui.allocate_ui(vec2(ui.available_width(), 22.0), |ui| {
                hint(ui, &t, tl!("Opening one changes nothing until you save. Saving makes it the newest version."))
            });
        } else {
            let width = ui.available_width();
            crate::widgets::search_field(ui, &mut l.search, tl!("Search your projects"), width, &t);
        }
        ui.add_space(8.0);
        let want = l.search.trim().to_lowercase();
        let shown: Vec<Row> = l.rows.iter().flatten().filter(|r| r.name.to_lowercase().contains(&want)).cloned().collect();
        let blank = if !ready && l.rows.is_none() {
            Some(tl!("Open GenUju on this computer and sign in, and your projects show here."))
        } else if l.older.is_some() {
            match &l.versions {
                Some(v) if v.is_empty() => Some(tl!("No older versions yet. Each save to GenUju keeps the one before it.")),
                None if l.error.is_none() => Some(tl!("Loading the older versions…")),
                _ => None,
            }
        } else {
            match &l.rows {
                None if l.error.is_none() => Some(tl!("Loading your projects…")),
                Some(r) if r.is_empty() => Some(tl!("No saved projects yet. Save one to GenUju and it shows here.")),
                Some(_) if shown.is_empty() => Some(tl!("No project with that name.")),
                _ => None,
            }
        };
        let loading = ready && l.error.is_none() && if l.older.is_some() { l.versions.is_none() } else { l.rows.is_none() };
        ui.allocate_ui_with_layout(vec2(ui.available_width(), LIST), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_min_height(LIST);
            if let Some(blank) = blank {
                hint(ui, &t, blank);
                if loading {
                    ui.add_space(4.0);
                    bar(ui, &t, 160.0, true, None);
                }
                return;
            }
            egui::ScrollArea::vertical().id_salt(("genuju-list", l.older.is_some())).auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if let Some(of) = l.older.clone() {
                    for v in l.versions.iter().flatten() {
                        let name = tlf!("Saved {when}", when = v.when);
                        let under = v.by.as_ref().map(|by| tlf!("by {by}", by)).unwrap_or_default();
                        row(app, ui, &name, &under, |app, ui| {
                            ui.add_enabled_ui(free, |ui| {
                                if button(app, ui, &format!("genuju.version.{}", v.revision), tl!("Open"), true) {
                                    act = Act::Open(of.id.clone(), Some(v.revision));
                                }
                            });
                        });
                    }
                    return;
                }
                for r in &shown {
                    let doing = l.row.as_ref().filter(|(id, _)| *id == r.id).map(|(_, d)| d.clone());
                    match doing {
                        Some(Doing::Rename(mut name)) => {
                            ui.allocate_ui_with_layout(vec2(ui.available_width(), ROW), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.add_space(12.0); // as in the other rows
                                if button(app, ui, "genuju.rename.ok", tl!("Rename"), true) && !name.trim().is_empty() {
                                    act = Act::Rename(r.id.clone(), name.trim().to_owned());
                                }
                                let back = button(app, ui, "genuju.rename.cancel", tl!("Cancel"), false);
                                name_field(app, ui, "genuju.rename.name", &mut name, true);
                                l.row = (!back).then(|| (r.id.clone(), Doing::Rename(name)));
                            });
                        }
                        Some(Doing::Delete) => row(app, ui, &r.name, tl!("Delete this project? Its clips stay in Assets."), |app, ui| {
                            if button(app, ui, "genuju.delete.ok", tl!("Delete"), true) {
                                act = Act::Delete(r.id.clone());
                            }
                            if button(app, ui, "genuju.delete.cancel", tl!("Cancel"), false) {
                                l.row = None;
                            }
                        }),
                        None => row(app, ui, &r.name, &under(r), |app, ui| {
                            ui.add_enabled_ui(free, |ui| {
                                if button(app, ui, &format!("genuju.open.{}", r.id), tl!("Open"), true) {
                                    act = Act::Open(r.id.clone(), None);
                                }
                                if tool(app, ui, &format!("genuju.delete.{}", r.id), Icon::Trash, tl!("Delete")) {
                                    l.row = Some((r.id.clone(), Doing::Delete));
                                }
                                if tool(app, ui, &format!("genuju.rename.{}", r.id), Icon::Pen, tl!("Rename")) {
                                    l.row = Some((r.id.clone(), Doing::Rename(r.name.clone())));
                                }
                                if tool(app, ui, &format!("genuju.older.{}", r.id), Icon::Clock, tl!("Older versions")) {
                                    act = Act::Older(r.clone());
                                }
                            });
                        }),
                    }
                }
            });
        });
        ui.add_space(8.0);
        line(ui, &t, busy, l.error.as_deref());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if button(app, ui, "genuju.list.close", if busy.is_some() { tl!("Cancel") } else { tl!("Close") }, false) {
                act = Act::Close;
            }
            if busy.is_none() && l.older.is_some() && button(app, ui, "genuju.list.back", tl!("Back"), false) {
                act = Act::Back;
            }
        });
    });
    if close && busy.is_none() { Act::Close } else { act }
}

/// When a project was saved and where its clips are.
fn under(r: &Row) -> String {
    let saved = tlf!("Saved {when}", when = r.when);
    if r.clips.is_empty() { saved } else { format!("{saved} · {}", r.clips) }
}

/// A name, a line under it, and buttons at the right.
fn row(app: &mut FilmcraftApp, ui: &mut Ui, name: &str, under: &str, buttons: impl FnOnce(&mut FilmcraftApp, &mut Ui)) {
    let t = app.tokens;
    ui.allocate_ui_with_layout(vec2(ui.available_width(), ROW), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.add_space(12.0); // clear of the scroll bar
        buttons(app, ui);
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add_space(if under.is_empty() { 13.0 } else { 5.0 });
                ui.add(egui::Label::new(RichText::new(name).size(13.5).color(t.text)).truncate());
                if !under.is_empty() {
                    ui.add(egui::Label::new(RichText::new(under).size(11.5).color(t.text_dim)).truncate()); // hovering shows it whole
                }
            });
        });
    });
}

fn tool(app: &mut FilmcraftApp, ui: &mut Ui, id: &str, icon: Icon, label: &str) -> bool {
    let t = app.tokens;
    let (rect, r) = ui.allocate_exact_size(vec2(28.0, 28.0), egui::Sense::click());
    let r = crate::widgets::accessible_name(r.on_hover_text(label), label);
    if r.hovered() {
        ui.painter().rect_filled(rect, 4.0, t.hover);
    }
    icons::paint(ui.painter(), rect.shrink(7.0), icon, if ui.is_enabled() { t.icon } else { t.text_faint });
    app.auto.add(id, rect, label);
    r.clicked()
}
