//! One FilmCraft window: GenUju never starts a second one. It hears which project is open here, and asks for clips to be
//! added to it, for a new project made of clips, and for a project to be opened in its place.
//!
//! To GenUju (`kind`):
//!   `nowOpen { project: { key, name, id?, path? } | null }`   on connecting and on every change. Null: nothing the person
//!                                 made is open (the demo project of the start, the empty one after Close Project)
//!   `made { path, studio }`       a new project is in this file; `studio` as it was asked
//!   `done { re, asking, error? }` the answer to each message below. asking: unsaved changes are asked about first, and it
//!                                 goes on, or doesn't, with the person's answer
//! From it, all with a number `re` and `until`, the time (ms) after which GenUju has given up on it:
//!   `addFiles { project, files: [{ id, path }] }`   into the media list of the project with this `key`
//!   `newProject { files, folder, studio }`          a new project in `folder`, with the files on its timeline
//!   `openFile { path }`           a project on this computer
//!   `openAsked { id }`            a project on GenUju
//!
//! A new project's file is written once the question about unsaved changes is answered, and before the open project makes
//! way for it: Cancel leaves no file, and clips that can't be read leave the open project as it is.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use filmcraft_engine::Session;
use serde_json::{Value, json};

use super::{open, open_marked, rows, text, with};
use crate::FilmcraftApp;
use crate::host_extras as host;
use crate::state::Mode;

/// `file.open` of this and a number makes the new project that was asked for.
pub(super) const NEW: &str = "genuju-new:";

/// A new project to be made.
#[derive(Clone, Debug, Default)]
pub(super) struct New {
    number: u64,
    /// Each file and the asset it is; none makes an empty project, which has no file yet.
    files: Vec<(String, String)>,
    folder: Option<PathBuf>,
    studio: Value,
}

/// The project that is open, as GenUju hears of it.
fn now_open(app: &FilmcraftApp) -> Value {
    let session = &app.session;
    let key = format!("{}-{}", std::process::id(), session.document_epoch);
    let (home, fresh) = with(|s| (s.home.as_ref().map(|h| (h.id.clone(), h.name.clone())), s.fresh == Some(session.document_epoch)));
    match (&session.path, home) {
        (Some(path), Some((id, name))) => json!({"key": key, "name": name, "id": id, "path": path}),
        (Some(path), None) => {
            let name = Path::new(path).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            json!({"key": key, "name": name, "path": path})
        }
        (None, _) if session.is_dirty() || fresh => json!({"key": key, "name": session.project.name}),
        (None, _) => Value::Null,
    }
}

/// Tells GenUju when that changed.
pub(super) fn tell(app: &FilmcraftApp) {
    let now = now_open(app);
    with(|s| {
        if s.told.as_ref() != Some(&now) {
            s.out.push((json!({"kind": "nowOpen", "project": now}), Vec::new()));
            s.told = Some(now);
        }
    });
}

/// The connection to GenUju is there: it knows nothing yet.
pub fn connected() {
    with(|s| s.told = None);
}

/// The folder projects of this computer are kept in, as GenUju says.
pub fn set_folder(folder: &str) {
    with(|s| s.folder = Some(PathBuf::from(folder)));
}

/// What stays when a page of GenUju's goes: these are between FilmCraft and the GenUju app.
pub(super) fn ours(message: &Value) -> bool {
    message.get("re").is_some() || matches!(message.get("kind").and_then(Value::as_str), Some("nowOpen" | "made"))
}

/// Does what GenUju asks and answers. False: it isn't one of these messages.
pub(super) fn receive(app: &mut FilmcraftApp, ctx: &egui::Context, m: &Value) -> bool {
    let Some(re) = m.get("re").and_then(Value::as_u64) else { return false };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    // One of Windows' own dialogs was up all the while: the person was told it didn't work.
    if m.get("until").and_then(Value::as_u64).is_some_and(|until| now > u128::from(until)) {
        return true;
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    let done = act(app, m);
    let answer = json!({"kind": "done", "re": re, "asking": done == Ok(true), "error": done.err()});
    with(|s| s.out.push((answer, Vec::new())));
    true
}

fn act(app: &mut FilmcraftApp, m: &Value) -> Result<bool, String> {
    let missing = || tl!("It didn't work. Try again").to_owned();
    let files = || rows(m, "files").iter().filter_map(|f| Some((text(f, "id")?, text(f, "path")?))).collect::<Vec<_>>();
    match m.get("kind").and_then(Value::as_str) {
        Some("addFiles") => {
            let now = now_open(app);
            if now.is_null() || now.get("key") != m.get("project") {
                return Err(tl!("Another project is open in FilmCraft now. Try again").into());
            }
            app.ui.mode = Mode::Edit;
            app.show_panel(crate::dock::PanelKind::Project);
            host::add_files(app, &files()).map(|()| false)
        }
        Some("newProject") => {
            let new = New { files: files(), folder: text(m, "folder").map(PathBuf::from), studio: m["studio"].clone(), number: 0 };
            if new.files.is_empty() { Err(missing()) } else { ask_new(app, new) }
        }
        Some("openFile") => {
            let path = text(m, "path").ok_or_else(missing)?;
            if app.session.path.as_deref().is_some_and(|open| host::place_key(open) == host::place_key(&path)) {
                app.ui.mode = Mode::Edit;
                return Ok(false);
            }
            replace(app, &path)
        }
        Some("openAsked") => open(app, &text(m, "id").ok_or_else(missing)?, None),
        _ => Err(missing()),
    }
}

/// File › New › Project….
pub(super) fn new_empty(app: &mut FilmcraftApp) -> Result<Value, String> {
    ask_new(app, New::default()).map(|asking| if asking { json!({"dialog": "openProject"}) } else { json!({"name": app.session.project.name}) })
}

fn ask_new(app: &mut FilmcraftApp, new: New) -> Result<bool, String> {
    let number = with(|s| {
        let number = s.new.as_ref().map_or(1, |n| n.number + 1);
        s.new = Some(New { number, ..new });
        number
    });
    replace(app, &format!("{NEW}{number}"))
}

/// Opens what `path` says in place of the open project. True: it waits for the answer about unsaved changes.
pub(super) fn replace(app: &mut FilmcraftApp, path: &str) -> Result<bool, String> {
    if crate::panels::clip_dialogs::ask_before_open(app, path).is_some() {
        if let Some(info) = app.ui.clip_dialog.as_mut().and_then(|d| d.info.as_object_mut()) {
            info.insert("editAfterOpen".into(), json!(true));
        }
        // The question would be behind a box of ours, and takes the place of one that waited for a save.
        with(|s| (s.showing, s.then) = (None, None));
        return Ok(true);
    }
    if let Some(number) = path.strip_prefix(NEW) {
        make(app, number)?;
    } else if !open_marked(app, path) {
        app.session.execute("file.open", json!({"path": path})).map_err(|e| e.to_string())?;
        app.ui.mode = Mode::Edit;
    }
    Ok(false)
}

/// "Untitled 1", or the next number that no file in the folder has.
fn untitled(folder: Option<&Path>) -> String {
    let taken: Vec<String> = folder
        .and_then(|f| std::fs::read_dir(f).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some(Path::new(&e.file_name()).file_stem()?.to_string_lossy().to_lowercase()))
        .collect();
    let mut n = 1;
    while taken.contains(&format!("untitled {n}")) {
        n += 1;
    }
    format!("Untitled {n}")
}

/// Makes the new project that was asked for and opens it.
pub(super) fn make(app: &mut FilmcraftApp, number: &str) -> Result<(), String> {
    let Some(new) = with(|s| s.new.clone()).filter(|n| n.number.to_string() == number) else { return Ok(()) };
    let folder = new.folder.or_else(|| with(|s| s.folder.clone()));
    let name = untitled(folder.as_deref());
    if new.files.is_empty() {
        app.session.execute("file.newProject", json!({"name": name})).map_err(|e| e.to_string())?;
        with(|s| s.fresh = Some(app.session.document_epoch));
        return Ok(());
    }
    let folder = folder.ok_or("no folder")?;
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let path = folder.join(format!("{name}.fcproj")).to_string_lossy().into_owned();
    let refused = write(app, &new.files, &name, &path)?;
    for (id, file) in &new.files {
        host::set_place(file, id);
    }
    app.session.execute("file.open", json!({"path": path})).map_err(|e| e.to_string())?;
    app.ui.mode = Mode::Edit;
    app.status(if refused.is_empty() { tlf!("Made {name}", name) } else { refused });
    with(|s| s.out.push((json!({"kind": "made", "path": path, "studio": new.studio}), Vec::new())));
    Ok(())
}

/// Writes a project with these files one after the other on its timeline; gives why any of them isn't in it.
fn write(app: &FilmcraftApp, files: &[(String, String)], name: &str, path: &str) -> Result<String, String> {
    let mut session = Session::new(app.session.services.clone());
    session.prefs = app.session.prefs.clone();
    let paths: Vec<&String> = files.iter().map(|(_, path)| path).collect();
    let brought = session.execute("file.import", json!({"paths": paths})).map_err(|e| e.to_string())?;
    let refused = rows(&brought, "errors").iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; ");
    if rows(&brought, "items").is_empty() {
        return Err(if refused.is_empty() { tl!("FilmCraft can't open these clips").into() } else { refused });
    }
    // Without a timeline the project still opens, with the clips in its list.
    if let Ok(made) = session.execute("file.newSequenceFromClip", json!({"items": brought["items"]})) {
        let _ = session.execute("clip.rename", json!({"item": made["sequence"], "name": name}));
    }
    session.execute("file.saveAs", json!({"path": path})).map_err(|e| e.to_string())?;
    Ok(refused)
}
