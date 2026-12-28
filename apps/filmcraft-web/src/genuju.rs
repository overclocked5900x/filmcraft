//! GenUju: the hosting page's channel. The page frames this build sandboxed, so it can't call into it; a small
//! script of the page's own inside the frame (GenUju's relay) turns the page's postMessage into `genuju-to-app`
//! events on the window, and this module's `genuju-from-app` events back into postMessage. FilmCraft's own host
//! bridge ([`crate::host`]) is untouched and still carries ready, unsaved changes and finished exports.
//!
//! To the app (`genuju-to-app`, `detail.kind`):
//!   `library`    `{ state: "loading"|"ready"|"failed", assets: [item], elements: [{ id, name, items: [item] }] }`,
//!                an item being `{ id, title, kind: "video"|"image"|"audio", seconds? }`
//!   `thumb`      `{ id, w, h, rgba }`            a thumbnail; `w` 0 when there is none
//!   `progress`   `{ id, fraction }`              how much of a wanted file has arrived
//!   `file`       `{ id, name, blob }`            a wanted file
//!   `fileFailed` `{ id, error }`
//!   `saveAnswer` `{ key, path? }`                where to write the project (none: cancelled)
//!   `stored`     `{ path, revision, ok, message }` a written project was stored, or why not
//!   `put`        `{ path, blob }`                keep this file at exactly this path, without importing it
//!   `openProject` `{ path, bytes }`              open this project (after its `put` files)
//!   `needed`     `{ key }`                       the files asked for with `need` are in place, as far as there are any
//!   `status`     `{ message }`                   a line for the status bar
//!   `look`       `{ list, size, sort }`          how the panel showed its files last time
//!   `home`       `{ path, name, title, clips, upload }` the panel's lines about this project: where it and its clips are
//! From the app (`genuju-from-app`, `detail.kind`):
//!   `reload`, `thumbs { ids }`, `fetch { id }`, `cancel { id }`, `openProjects`, `uploadClips`,
//!   `look { list, size, sort: "newest"|"oldest"|"name" }` how the panel shows its files now: the page keeps it
//!   `askSave { key, name, copy, media }`         a save dialog: the page answers with `saveAnswer`
//!   `project { path, revision, document, bytes, media }` a project was written; `document`: it is the open one
//!   `opened { path, ok, error? }`                the answer to `openProject`
//!   `need { key, paths }`                        a project picked from disk uses these files of the page's: `put` them
//! `media` is `[{ path, size, blob }]`, every file the project uses (`blob` null for one that is missing).
//!
//! A project counts as saved only once the page says it is stored: until then the session's saved revision is one
//! that never existed, so the app shows it as unsaved and the page asks before it is left.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};

use filmcraft_engine::Session;
use filmcraft_ui_egui::FilmcraftApp;
use filmcraft_ui_egui::host_extras::{self, Feed, HostElement, HostItem, Kind, Look, Request, Sort};
use filmcraft_ui_egui::native_dialogs::FileDialog;
use wasm_bindgen::JsCast as _;
use wasm_bindgen::prelude::*;

const TO_APP: &str = "genuju-to-app";
const FROM_APP: &str = "genuju-from-app";

/// Limits on what the page may send, so a mistake there can't fill the memory.
const MAX_ITEMS: usize = 20_000;
const MAX_SIDE: usize = 512;
const MAX_TEXT: usize = 400;

/// A saved revision that never existed: the session is unsaved.
const NEVER: u64 = u64::MAX;

struct Ask {
    key: u64,
    name: String,
    copy: bool,
}

#[derive(Default)]
struct State {
    next_key: u64,
    asks: Vec<Ask>,
    answers: HashMap<u64, Sender<Vec<String>>>,
    /// Project paths the page gave out or opened: what is written there goes to the page as a project.
    given: HashSet<String>,
    written: Vec<String>,
    /// Who waits for a `needed`.
    needs: HashMap<u64, js_sys::Function>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

// ------------------------------------------------------------------------------------------------ reading messages

fn field(object: &JsValue, name: &str) -> JsValue {
    js_sys::Reflect::get(object, &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED)
}

fn text(object: &JsValue, name: &str) -> Option<String> {
    field(object, name).as_string().map(|s| if s.chars().count() > MAX_TEXT { s.chars().take(MAX_TEXT).collect() } else { s })
}

fn number(object: &JsValue, name: &str) -> Option<f64> {
    field(object, name).as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}

fn list(object: &JsValue, name: &str) -> Vec<JsValue> {
    field(object, name).dyn_into::<js_sys::Array>().map(|a| a.iter().take(MAX_ITEMS).collect()).unwrap_or_default()
}

fn blob(object: &JsValue) -> Option<web_sys::Blob> {
    field(object, "blob").dyn_into().ok()
}

fn items(object: &JsValue, name: &str) -> Vec<HostItem> {
    list(object, name)
        .iter()
        .filter_map(|v| {
            Some(HostItem {
                id: text(v, "id").filter(|id| !id.is_empty())?,
                title: text(v, "title").unwrap_or_default(),
                kind: Kind::from_key(&text(v, "kind")?)?,
                seconds: number(v, "seconds"),
            })
        })
        .collect()
}

/// A path the page may name: the folders its files and projects live in, nothing that climbs out of them.
fn own_path(path: &str, folders: &[&str]) -> bool {
    folders.iter().any(|f| path.starts_with(f)) && !path.split('/').any(|p| matches!(p, "." | ".."))
}

/// Listen for the page's messages.
pub fn listen(ctx: egui::Context) {
    host_extras::set_hosted();
    let Some(window) = web_sys::window() else { return };
    let cb = Closure::<dyn FnMut(web_sys::CustomEvent)>::new(move |e: web_sys::CustomEvent| {
        receive(&e.detail(), &ctx);
        ctx.request_repaint();
    });
    if window.add_event_listener_with_callback(TO_APP, cb.as_ref().unchecked_ref()).is_ok() {
        cb.forget();
    }
}

fn receive(detail: &JsValue, ctx: &egui::Context) {
    match text(detail, "kind").as_deref() {
        Some("library") => {
            let feed = match text(detail, "state").as_deref() {
                Some("ready") => Feed::Ready,
                Some("failed") => Feed::Failed,
                _ => Feed::Loading,
            };
            let elements = list(detail, "elements")
                .iter()
                .filter_map(|v| Some(HostElement { id: text(v, "id")?, name: text(v, "name")?, items: items(v, "items") }))
                .collect();
            host_extras::set_library(feed, items(detail, "assets"), elements);
        }
        Some("look") => {
            let plain = Look::default();
            host_extras::set_look(Look {
                list: field(detail, "list").as_bool().unwrap_or(plain.list),
                size: number(detail, "size").map_or(plain.size, |n| n as f32),
                sort: text(detail, "sort").and_then(|s| Sort::from_key(&s)).unwrap_or(plain.sort),
            });
        }
        Some("home") => {
            let Some(path) = text(detail, "path") else { return };
            let get = |name| text(detail, name).unwrap_or_default();
            let upload = field(detail, "upload").as_bool().unwrap_or(false);
            host_extras::set_home(host_extras::HomeLine { path: path.clone(), title: get("title"), clips: get("clips"), upload });
            // Saved as a copy or renamed on the page, it has another name than it was opened with.
            if let Some(name) = text(detail, "name").filter(|n| !n.is_empty()) {
                crate::post(move |w, _| {
                    let session = &mut w.app.session;
                    if session.path.as_deref() == Some(path.as_str()) && session.project.name != name {
                        std::sync::Arc::make_mut(&mut session.project).name = name;
                    }
                });
            }
        }
        Some("thumb") => {
            let Some(id) = text(detail, "id") else { return };
            let side = |name| number(detail, name).map_or(0, |n| n as usize);
            let (w, h) = (side("w"), side("h"));
            let rgba =
                field(detail, "rgba").dyn_into::<js_sys::Uint8Array>().ok().filter(|a| w <= MAX_SIDE && h <= MAX_SIDE && a.length() as usize == w * h * 4);
            host_extras::set_thumb(ctx, &id, [w, h], &rgba.map(|a| a.to_vec()).unwrap_or_default());
        }
        Some("progress") => {
            if let (Some(id), Some(f)) = (text(detail, "id"), number(detail, "fraction")) {
                host_extras::set_progress(&id, f as f32);
            }
        }
        Some("file") => {
            if let (Some(id), Some(name), Some(blob)) = (text(detail, "id"), text(detail, "name"), blob(detail)) {
                wasm_bindgen_futures::spawn_local(async move {
                    let path = host_extras::asset_path(&id, &name);
                    crate::fs::register_at(&path, blob);
                    crate::import::prewarm_path(&path).await;
                    host_extras::file_ready(&id, path);
                    crate::repaint();
                });
            }
        }
        Some("fileFailed") => {
            if let Some(id) = text(detail, "id") {
                host_extras::file_failed(&id, text(detail, "error").unwrap_or_default());
            }
        }
        Some("saveAnswer") => {
            let Some(key) = number(detail, "key") else { return };
            let path = text(detail, "path").filter(|p| own_path(p, &["/projects/"]));
            with(|s| {
                let Some(answer) = s.answers.remove(&(key as u64)) else { return };
                s.given.extend(path.clone());
                // Nobody waits any more when the app has closed the dialog: nothing to do then.
                let _ = answer.send(path.into_iter().collect());
            });
        }
        Some("stored") => {
            let (Some(path), Some(revision)) = (text(detail, "path"), number(detail, "revision")) else { return };
            let ok = field(detail, "ok").as_bool().unwrap_or(false);
            let message = text(detail, "message").unwrap_or_default();
            crate::post(move |w, _| stored(&mut w.app, &path, revision as u64, ok, message));
        }
        Some("put") => {
            if let (Some(path), Some(blob)) = (text(detail, "path"), blob(detail))
                && own_path(&path, &[host_extras::FOLDER, "/files/"])
            {
                crate::fs::register_at(&path, blob);
            }
        }
        Some("openProject") => {
            let Some(path) = text(detail, "path").filter(|p| own_path(p, &["/projects/"])) else { return };
            let Ok(bytes) = field(detail, "bytes").dyn_into::<js_sys::Uint8Array>() else { return };
            with(|s| s.given.insert(path.clone()));
            let bytes = bytes.to_vec();
            wasm_bindgen_futures::spawn_local(async move {
                for file in crate::fs::list().iter().filter(|f| f.2 == "blob") {
                    crate::import::prewarm_path(&file.0).await;
                }
                let opened = crate::import::open_project_bytes(path.clone(), bytes).await;
                crate::post(|w, _| w.app.ui.mode = filmcraft_ui_egui::state::Mode::Edit);
                let mut answer = vec![("path", JsValue::from_str(&path)), ("ok", JsValue::from_bool(opened.is_ok()))];
                if let Err(e) = opened {
                    answer.push(("error", JsValue::from_str(&e)));
                }
                post("opened", &answer);
            });
        }
        Some("needed") => {
            if let Some(key) = number(detail, "key")
                && let Some(done) = with(|s| s.needs.remove(&(key as u64)))
            {
                let _ = done.call0(&JsValue::NULL);
            }
        }
        Some("status") => {
            let message = text(detail, "message").unwrap_or_default();
            crate::post(move |w, _| w.app.status(message));
        }
        _ => {}
    }
}

/// Before a project picked from disk opens: ask the page for the files of its that the project uses, so they are
/// there when it does. Their paths name them, whichever visit the project was saved in.
pub async fn before_open(bytes: &[u8]) {
    fn strings(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::String(s) if host_extras::asset_of(s).is_some() => out.push(s.clone()),
            serde_json::Value::Array(a) => a.iter().for_each(|v| strings(v, out)),
            serde_json::Value::Object(o) => o.values().for_each(|v| strings(v, out)),
            _ => {}
        }
    }
    let Ok(value) = serde_json::from_slice(bytes) else { return };
    let mut paths = Vec::new();
    strings(&value, &mut paths);
    paths.sort();
    paths.dedup();
    paths.retain(|p| own_path(p, &[host_extras::FOLDER]));
    let missing: Vec<&String> = paths.iter().filter(|p| crate::fs::blob(p).is_none()).collect();
    if !missing.is_empty() {
        let mut key = 0;
        let done = js_sys::Promise::new(&mut |resolve, _| {
            key = with(|s| {
                s.next_key += 1;
                s.needs.insert(s.next_key, resolve);
                s.next_key
            });
        });
        post("need", &[("key", (key as f64).into()), ("paths", missing.iter().map(|p| JsValue::from_str(p)).collect::<js_sys::Array>().into())]);
        let _ = wasm_bindgen_futures::JsFuture::from(done).await;
    }
    for path in paths {
        crate::import::prewarm_path(&path).await;
    }
}

/// The page stored a project (or could not). It is clean only if nothing changed since it was written.
fn stored(app: &mut FilmcraftApp, path: &str, revision: u64, ok: bool, message: String) {
    if ok && app.session.path.as_deref() == Some(path) && (app.session.saved_revision == NEVER || revision > app.session.saved_revision) {
        app.session.saved_revision = revision;
    }
    if !message.is_empty() {
        app.status(message);
    }
}

// ------------------------------------------------------------------------------------------------ telling the page

/// Tells the page something, as a `genuju-from-app` event its relay forwards.
fn post(kind: &str, extra: &[(&str, JsValue)]) {
    let Some(window) = web_sys::window() else { return };
    let detail = object(extra);
    let _ = js_sys::Reflect::set(&detail, &"kind".into(), &kind.into());
    let init = web_sys::CustomEventInit::new();
    init.set_detail(&detail);
    if let Ok(event) = web_sys::CustomEvent::new_with_event_init_dict(FROM_APP, &init) {
        let _ = window.dispatch_event(&event);
    }
}

fn object(fields: &[(&str, JsValue)]) -> js_sys::Object {
    let o = js_sys::Object::new();
    for (k, v) in fields {
        let _ = js_sys::Reflect::set(&o, &JsValue::from_str(k), v);
    }
    o
}

/// Every file the project uses, with a handle the page can upload it from (a `Blob` is never copied here).
fn media(session: &Session) -> JsValue {
    let out = js_sys::Array::new();
    for path in host_extras::media_paths(&session.project) {
        let blob = crate::fs::blob(&path);
        let size = blob.as_ref().map_or(0.0, web_sys::Blob::size);
        out.push(&object(&[("path", path.as_str().into()), ("size", size.into()), ("blob", blob.map_or(JsValue::NULL, Into::into))]));
    }
    out.into()
}

/// A file the app wrote: true when it is a project the page keeps, handed over by [`frame`].
pub fn wrote(path: &str) -> bool {
    with(|s| {
        let ours = s.given.contains(path);
        if ours {
            s.written.push(path.to_owned());
        }
        ours
    })
}

/// Once per frame, after the app's commands: pass on its requests, its save dialogs and the projects it wrote.
pub fn frame(app: &mut FilmcraftApp) {
    if !host_extras::hosted() {
        return;
    }
    for request in host_extras::take_requests() {
        match request {
            Request::Reload => post("reload", &[]),
            Request::Thumbs(ids) => post("thumbs", &[("ids", ids.iter().map(|i| JsValue::from_str(i)).collect::<js_sys::Array>().into())]),
            Request::Fetch(id) => post("fetch", &[("id", id.into())]),
            Request::Cancel(id) => post("cancel", &[("id", id.into())]),
            Request::OpenProjects => post("openProjects", &[]),
            Request::UploadClips => post("uploadClips", &[]),
            Request::Look(look) => post("look", &[("list", look.list.into()), ("size", look.size.into()), ("sort", look.sort.key().into())]),
        }
    }
    for ask in with(|s| std::mem::take(&mut s.asks)) {
        let name = ask.name.strip_suffix(".fcproj").unwrap_or(&ask.name);
        post("askSave", &[("key", (ask.key as f64).into()), ("name", name.into()), ("copy", ask.copy.into()), ("media", media(&app.session))]);
    }
    for path in with(|s| std::mem::take(&mut s.written)) {
        let Some(bytes) = crate::fs::mem_bytes(&path) else { continue };
        let document = app.session.path.as_deref() == Some(path.as_str());
        let revision = app.session.revision;
        if document {
            app.session.saved_revision = NEVER;
        }
        app.status("Saving…");
        post(
            "project",
            &[
                ("path", path.as_str().into()),
                ("revision", (revision as f64).into()),
                ("document", document.into()),
                ("bytes", js_sys::Uint8Array::from(&*bytes).into()),
                ("media", media(&app.session)),
            ],
        );
    }
}

/// The app's file dialogs when the page hosts it. Saving a project asks the page where; the others are the browser's
/// own pickers, as without a host.
pub fn install_dialogs(app: &mut FilmcraftApp) {
    if !host_extras::hosted() {
        return;
    }
    app.hooks.run_dialog = Some(Box::new(|dialog| {
        let (tx, rx): (_, Receiver<Vec<String>>) = channel();
        match dialog {
            FileDialog::SaveProject { name } => {
                let copy = host_extras::take_saving_copy();
                with(|s| {
                    s.next_key += 1;
                    let key = s.next_key;
                    s.answers.insert(key, tx);
                    s.asks.push(Ask { key, name, copy });
                });
                crate::repaint();
            }
            FileDialog::SaveAs { name, .. } => {
                let _ = tx.send(vec![crate::import::export_path(&name)]);
            }
            // The picked files are opened or imported when the person has chosen them; nothing waits here.
            FileDialog::OpenFiles { exts } => {
                crate::import::pick(&exts.iter().map(String::as_str).collect::<Vec<_>>(), true);
                let _ = tx.send(Vec::new());
            }
            FileDialog::OpenProject => {
                crate::import::pick(&["fcproj"], false);
                let _ = tx.send(Vec::new());
            }
            FileDialog::Relink { exts, hint } => {
                crate::import::pick_then(&exts.iter().map(String::as_str).collect::<Vec<_>>(), false, Some(hint));
                let _ = tx.send(Vec::new());
            }
            FileDialog::OpenFile { .. } | FileDialog::Folder { .. } => {
                let _ = tx.send(Vec::new());
            }
        }
        rx
    }));
}
