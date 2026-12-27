//! GenUju: projects kept on GenUju, in its desktop build. A project has one home, GenUju or this computer. One that
//! lives on GenUju is worked on in a file on this computer, in a folder of its own with [`NOTE`] beside it, which says
//! which project it is; Save writes that file and then sends it. Until GenUju has answered that it is stored, the
//! session stays unsaved, so nothing is closed believing it is there.
//!
//! What is sent isn't the working file as it is: its clips are named by the asset they are ([`outgoing`]), so the project
//! opens on the site and on any computer. On opening they become files here again ([`incoming`]). Clips that are only on
//! this computer stay named by their place on it, and are uploaded only when the person says so.
//!
//! The messages, all with an `ask` number the answers repeat. To GenUju (`kind`):
//!   `projects`, `versions { id }`, `renameProject { id, name }`, `deleteProject { id }`, `latestProject { id }`,
//!   `openProject { id, version? }`, `stopProject` (the ask to stop), `uploadClips { paths }`,
//!   `storeProject { id?, revision, name, media: [{ path, assetId }] }` with the project's bytes
//! From it:
//!   `host { projects }`           it keeps projects for this person
//!   `openAsked { id }`            opened from GenUju's own window
//!   `projects { projects: [{ id, name, when }] }`, `versions { id, versions: [{ revision, when, by? }] }`
//!   `latest { revision, name }`
//!   `doing { text }`              how far it is
//!   `project { id, revision, name, folder, files: [{ path, assetId, file? }], note? }` with the project's bytes
//!   `clip { path, id }`           this clip is in Assets now
//!   `clipsDone`, `stored { id, revision, folder, name }`
//!   `failed { error, newer?: { when, by? } }` for any of them

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use filmcraft_project::{MediaRef, Project};
use serde_json::{Value, json};

use crate::FilmcraftApp;
use crate::host_extras as host;
use crate::state::ClipDialogDraft;

mod boxes;

/// What says which project a folder's file is.
pub const NOTE: &str = "genuju.json";
/// A saved revision that never existed: the session is unsaved.
const NEVER: u64 = u64::MAX;
/// `file.open` of this and a project's id asks GenUju for it, after the prompt about unsaved changes.
const MARK: &str = "genuju:";
/// The longest name a project can have on GenUju.
const NAME_MAX: usize = 80;
/// The files Assets takes. GenUju checks again; this is for counting before anything is sent.
const ASSET_TYPES: [&str; 16] = ["mp4", "m4v", "webm", "mov", "mkv", "png", "jpg", "jpeg", "webp", "gif", "mp3", "m4a", "aac", "wav", "ogg", "flac"];

/// The GenUju project a file on this computer is.
#[derive(Clone, Debug, Default, PartialEq)]
struct Home {
    id: String,
    /// The save on GenUju this work is on top of.
    revision: u64,
    name: String,
    /// The working file's name in its folder.
    file: String,
    /// Saved here and not (yet) on GenUju.
    unsent: bool,
    /// An older version, opened and not saved: next time the newest one is wanted.
    older: bool,
    /// Clips the person chose to leave on this computer.
    kept: Vec<String>,
    /// How the project on GenUju names each file here that came with it, and the asset it is.
    files: BTreeMap<String, (String, Option<String>)>,
}

impl Home {
    fn read(project: &Path) -> Option<Self> {
        let v: Value = serde_json::from_slice(&std::fs::read(project.parent()?.join(NOTE)).ok()?).ok()?;
        let s = |v: &Value, name: &str| v.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        let is = |name: &str| v.get(name).and_then(Value::as_bool).unwrap_or(false);
        let home = Home {
            id: s(&v, "id"),
            revision: v.get("revision")?.as_u64()?,
            name: s(&v, "name"),
            file: s(&v, "file"),
            unsent: is("unsent"),
            older: is("older"),
            kept: v.get("kept").and_then(Value::as_array).map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
            files: v
                .get("files")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(|f| (s(f, "here"), (s(f, "path"), f.get("assetId").and_then(Value::as_str).map(str::to_owned)))).collect())
                .unwrap_or_default(),
        };
        // A project saved beside it under another name is this computer's own.
        (!home.id.is_empty() && project.file_name()?.to_string_lossy().eq_ignore_ascii_case(&home.file)).then_some(home)
    }

    fn write(&self, folder: &Path) -> Result<(), String> {
        let files: Vec<Value> = self.files.iter().map(|(here, (path, asset))| json!({"here": here, "path": path, "assetId": asset})).collect();
        let v = json!({
            "id": self.id, "revision": self.revision, "name": self.name, "file": self.file,
            "unsent": self.unsent, "older": self.older, "kept": self.kept, "files": files,
        });
        let bytes = serde_json::to_vec(&v).map_err(|e| e.to_string())?;
        filmcraft_format::atomic_write(&folder.join(NOTE), &bytes).map_err(|e| e.to_string())
    }
}

/// One project in the list, and one earlier save.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    id: String,
    name: String,
    when: String,
}
#[derive(Clone, Debug, PartialEq)]
struct Older {
    revision: u64,
    when: String,
    by: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Doing {
    Rename(String),
    Delete,
}

#[derive(Clone, Debug, Default)]
struct ListBox {
    rows: Option<Vec<Row>>,
    /// The project whose older versions show in place of the list.
    older: Option<Row>,
    versions: Option<Vec<Older>>,
    search: String,
    /// The one row being renamed or deleted.
    row: Option<(String, Doing)>,
    error: Option<String>,
    /// The question that has not been answered yet.
    ask: u64,
}

/// Where to save: Save of a project that has no home yet, Save As and Save a Copy.
#[derive(Clone, Debug)]
struct WhereBox {
    command: String,
    name: String,
    genuju: bool,
    with_clips: bool,
    clips: Local,
    error: Option<String>,
}

/// Someone saved in between.
#[derive(Clone, Debug)]
struct NewerBox {
    id: String,
    when: String,
    by: Option<String>,
    name: String,
    error: Option<String>,
}

/// Clips of this computer that a save would leave here.
#[derive(Clone, Debug)]
struct ClipsBox {
    clips: Local,
    /// Asked by Save, which goes on with either answer; else by its own command.
    saving: bool,
    error: Option<String>,
}

#[derive(Clone, Debug)]
enum Showing {
    List(ListBox),
    Where(WhereBox),
    Newer(NewerBox),
    Clips(ClipsBox),
}

/// The project's clips that are only on this computer.
#[derive(Clone, Debug, Default, PartialEq)]
struct Local {
    /// The ones Assets takes, and their size together.
    paths: Vec<String>,
    bytes: u64,
    /// The ones it doesn't.
    refused: usize,
}

/// What a save stores.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    /// The open project, on top of the save it came from.
    Same,
    /// A new project, which the open one becomes; `copy`: which it doesn't.
    New { name: String, copy: bool },
}

#[derive(Clone, Debug)]
enum Step {
    Opening {
        older: bool,
    },
    /// Then the project itself.
    Uploading(Target),
    Storing {
        target: Target,
        revision: u64,
    },
}

/// What GenUju is doing for us; one thing at a time.
#[derive(Clone, Debug)]
struct Job {
    ask: u64,
    step: Step,
    /// The project it is about; another one opened meanwhile takes no part in it.
    epoch: u64,
    text: String,
}

#[derive(Default)]
struct State {
    ready: bool,
    out: Vec<(Value, Vec<u8>)>,
    inbox: Vec<(Value, Vec<u8>)>,
    asks: u64,
    /// The document last looked at.
    seen: Option<(u64, Option<String>)>,
    home: Option<Home>,
    /// The session's saved revision as we know it, and the working file as it was then: a change of both is a save.
    known: u64,
    stamp: Option<(SystemTime, u64)>,
    /// The question whether GenUju has a newer save, and the revision the document had when it was asked.
    checking: Option<(u64, u64)>,
    /// To ask that once GenUju is there.
    check: bool,
    job: Option<Job>,
    /// Save was pressed while the last one was still being sent.
    again: bool,
    /// A line for the status bar, and how many frames it still waits.
    late: Option<(u8, String)>,
    showing: Option<Showing>,
    /// The "save changes?" prompt to go on with after a save.
    then: Option<ClipDialogDraft>,
    /// It chose this computer: the program's own save dialog comes next.
    go_on: bool,
    direct: bool,
    /// The name typed for it.
    typed: Option<String>,
    /// For the menu: whether any clip is only here, and the project and revision that was looked at for.
    local: (bool, u64, u64),
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

fn text(v: &Value, name: &str) -> Option<String> {
    v.get(name)?.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn rows<'a>(v: &'a Value, name: &str) -> &'a [Value] {
    v.get(name).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

// ------------------------------------------------------------------------------------------------ the line to GenUju

/// Sends a question and gives its number.
fn ask(kind: &str, mut message: Value, data: Vec<u8>) -> u64 {
    with(|s| {
        s.asks += 1;
        if let Some(o) = message.as_object_mut() {
            o.insert("kind".into(), json!(kind));
            o.insert("ask".into(), json!(s.asks));
        }
        s.out.push((message, data));
        s.asks
    })
}

/// Messages to pass on, for the program's connection.
pub fn take_messages() -> Vec<(Value, Vec<u8>)> {
    with(|s| std::mem::take(&mut s.out))
}

/// A message from GenUju that isn't the panel's; it is dealt with in [`frame`].
pub fn receive(message: Value, data: Vec<u8>) {
    with(|s| s.inbox.push((message, data)));
}

/// GenUju was closed, or its person signed out: what was asked gets no answer any more.
pub fn gone() {
    with(|s| {
        (s.ready, s.checking) = (false, None);
        s.inbox.clear();
        s.out.clear();
        let list = match &s.showing {
            Some(Showing::List(l)) => l.ask,
            _ => 0,
        };
        for ask in [s.job.as_ref().map_or(0, |j| j.ask), list].into_iter().filter(|a| *a > 0) {
            s.inbox.push((json!({"kind": "failed", "ask": ask, "error": "GenUju was closed"}), Vec::new()));
        }
    });
}

// ------------------------------------------------------------------------------------------------ paths

fn base(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Whether a stored path is one of GenUju's own, not a place on a computer.
fn genuju_path(path: &str) -> bool {
    path.starts_with(host::FOLDER) || path.starts_with("/files/")
}

fn each_path(project: &mut Project, mut f: impl FnMut(&mut String)) {
    for item in project.items.values_mut() {
        let Some(m) = item.as_media_mut() else { continue };
        for media in [Some(&mut m.media), m.proxy.as_mut()].into_iter().flatten() {
            if let MediaRef::File { path } = media {
                f(path);
            }
        }
    }
}

/// The project as it goes to GenUju, and which asset each of its clips is.
fn outgoing(project: &Project, home: Option<&Home>, asset: impl Fn(&str) -> Option<String>) -> (Project, Vec<(String, String)>) {
    let files: HashMap<String, &(String, Option<String>)> =
        home.map(|h| h.files.iter().map(|(here, to)| (host::place_key(here), to)).collect()).unwrap_or_default();
    let mut out = project.clone();
    let mut media = BTreeMap::new();
    each_path(&mut out, |path| {
        if let Some((stored, id)) = files.get(&host::place_key(path)) {
            path.clone_from(stored);
            if let Some(id) = id {
                media.insert(stored.clone(), id.clone());
            }
        } else if let Some(id) = asset(path) {
            *path = host::asset_path(&id, base(path));
            media.insert(path.clone(), id);
        }
    });
    out.saved_media_paths.clear();
    (out, media.into_iter().collect())
}

/// A project from GenUju with its clips where they are on this computer. One that couldn't be had gets a place in
/// `missing` where there is no file, so it shows as missing and is still the same clip when the project goes back.
fn incoming(project: &mut Project, got: &HashMap<String, (Option<String>, Option<String>)>, missing: &Path) -> BTreeMap<String, (String, Option<String>)> {
    let mut files = BTreeMap::new();
    let mut taken: HashMap<String, String> = HashMap::new();
    each_path(project, |path| {
        let (asset, here) = got.get(path).cloned().unwrap_or_default();
        if here.is_none() && !genuju_path(path) {
            return; // a clip of some computer, perhaps this one
        }
        let at = here.unwrap_or_else(|| {
            let n = taken.len();
            taken.entry(path.clone()).or_insert_with(|| missing.join(n.to_string()).join(safe(base(path))).to_string_lossy().into_owned()).clone()
        });
        files.insert(at.clone(), (path.clone(), asset));
        *path = at;
    });
    project.saved_media_paths.clear();
    files
}

/// A name as a file can have it.
fn safe(name: &str) -> String {
    let clean: String = name.chars().map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let clean = clean.trim().trim_end_matches(['.', ' ']);
    let stem = clean.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    if clean.is_empty() || reserved { "Film".into() } else { clean.to_owned() }
}

fn stamp(path: &str) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// The clips (not proxies) that are only on this computer, without the ones the person chose to leave here.
fn local_paths(project: &Project, home: Option<&Home>, all: bool) -> Vec<String> {
    let skip: Vec<String> = home.map(|h| h.files.keys().chain(h.kept.iter().filter(|_| !all)).map(|p| host::place_key(p)).collect()).unwrap_or_default();
    let mut paths: Vec<String> = project
        .items
        .values()
        .filter_map(|i| i.as_media())
        .filter_map(|m| if let MediaRef::File { path } = &m.media { Some(path) } else { None })
        .filter(|p| !genuju_path(p) && host::asset_at(p).is_none() && !skip.contains(&host::place_key(p)))
        .cloned()
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

fn local_clips(project: &Project, home: Option<&Home>, all: bool) -> Local {
    let mut out = Local::default();
    for path in local_paths(project, home, all) {
        // One that isn't there can't be sent, and is no news.
        let Some(size) = std::fs::metadata(&path).ok().filter(std::fs::Metadata::is_file).map(|m| m.len()) else { continue };
        let ext = Path::new(&path).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if ASSET_TYPES.contains(&ext.as_str()) {
            out.bytes += size;
            out.paths.push(path);
        } else {
            out.refused += 1;
        }
    }
    out
}

// ------------------------------------------------------------------------------------------------ hooks in the app

const OPEN: &str = "file.openFromHost";
const UPLOAD: &str = "file.uploadClipsToHost";

/// File ▸ Open from GenUju…, after Open Project…, and Upload Clips to GenUju… after Save a Copy….
pub fn menu_items(items: &mut Vec<crate::menus::MenuItem>) {
    let mut add = |after: &str, id: &str, label: &str, enabled: bool| {
        let Some(at) = items.iter().position(|i| i.id == after) else { return };
        let item = crate::menus::MenuItem { id: id.into(), label: label.into(), path: items[at].path.clone(), shortcut: None, enabled, checked: None };
        items.insert(at + 1, item);
    };
    add("file.open", OPEN, tl!("Open from GenUju…"), true);
    add("file.saveCopy", UPLOAD, tl!("Upload Clips to GenUju…"), with(|s| s.ready && s.home.is_some() && s.local.0));
}

/// Runs one of this module's menu commands: `None` for every other command.
pub fn command(app: &FilmcraftApp, id: &str) -> Option<Result<Value, String>> {
    match id {
        OPEN => {
            show_list();
            Some(Ok(json!({"dialog": "open"})))
        }
        UPLOAD => {
            let clips = local_clips(&app.session.project, with(|s| s.home.clone()).as_ref(), true);
            with(|s| s.showing = Some(Showing::Clips(ClipsBox { clips, saving: false, error: None })));
            Some(Ok(json!({"dialog": "open"})))
        }
        _ => None,
    }
}

/// Before the program's own save dialog: asks where, GenUju or this computer. `None`: the dialog comes at once.
pub fn ask_where(app: &FilmcraftApp, id: &str) -> Option<Result<Value, String>> {
    if !host::desktop() || with(|s| std::mem::take(&mut s.direct)) || !with(|s| s.ready) {
        return None;
    }
    let home = with(|s| s.home.clone());
    let mut name = home.as_ref().map_or_else(|| app.session.project.name.clone(), |h| h.name.clone());
    if id == "file.saveCopy" {
        name.push_str(" copy");
    }
    let clips = local_clips(&app.session.project, home.as_ref(), true);
    let at = WhereBox { command: id.to_owned(), name: name.chars().take(NAME_MAX).collect(), genuju: home.is_some(), with_clips: false, clips, error: None };
    with(|s| s.showing = Some(Showing::Where(at)));
    Some(Ok(json!({"dialog": "open"})))
}

/// The name the program's own save dialog suggests: the one typed in ours, if any.
pub fn typed(suggested: String) -> String {
    with(|s| s.typed.take()).map_or(suggested, |name| format!("{}.fcproj", safe(&name)))
}

/// The "save changes?" prompt was answered with Save: true when the save goes through here, and the prompt goes on once
/// the project is stored.
pub fn save_first(app: &mut FilmcraftApp, prompt: &ClipDialogDraft) -> bool {
    if !host::desktop() {
        return false;
    }
    let mine = with(|s| s.home.is_some());
    if mine {
        app.ui.clip_dialog = None;
        with(|s| s.then = Some(prompt.clone()));
        save_same(app);
        return true;
    }
    if app.session.path.is_none() && !with(|s| std::mem::take(&mut s.go_on)) && ask_where(app, "file.save").is_some() {
        app.ui.clip_dialog = None;
        with(|s| s.then = Some(prompt.clone()));
        return true;
    }
    false
}

/// The prompt is up again only to go on with the program's own dialog.
pub fn going_on() -> bool {
    with(|s| s.go_on)
}

/// What `file.open` was asked to open: true when it is a project on GenUju, now on its way.
pub fn open_marked(app: &mut FilmcraftApp, path: &str) -> bool {
    let Some(rest) = path.strip_prefix(MARK).filter(|_| host::desktop()) else { return false };
    let (id, version) = rest.split_once('/').map_or((rest, None), |(id, v)| (id, v.parse::<u64>().ok()));
    let ask = ask("openProject", json!({"id": id, "version": version}), Vec::new());
    start(app, ask, Step::Opening { older: version.is_some() }, tl!("Opening the project").into());
    true
}

/// Whether the open project lives on GenUju: then the status bar's line about a save is ours.
pub fn at_home(app: &mut FilmcraftApp, command: &str) -> bool {
    let name = with(|s| s.home.as_ref().map(|h| h.name.clone()));
    match name {
        Some(name) if matches!(command, "file.save" | "file.saveAll") => {
            // With changes in it, the line comes once they are stored.
            if with(|s| s.known) == app.session.saved_revision {
                app.ui.status = tlf!("Saved to GenUju as {name}", name);
            }
            true
        }
        _ => false,
    }
}

// ------------------------------------------------------------------------------------------------ once a frame

/// Takes what has arrived, notices saves and draws the boxes.
pub fn frame(app: &mut FilmcraftApp, ctx: &egui::Context) {
    listen(app, ctx);
    match with(|s| s.late.take()) {
        Some((0, line)) => app.status(line),
        Some((frames, line)) => {
            with(|s| s.late = Some((frames - 1, line)));
            ctx.request_repaint();
        }
        None => {}
    }
    if with(|s| s.ready && s.check) {
        with(|s| s.check = false);
        if let Some(home) = with(|s| s.home.clone()) {
            let number = ask("latestProject", json!({"id": home.id}), Vec::new());
            with(|s| s.checking = Some((number, app.session.revision)));
        }
    }
    let now = (app.session.document_epoch, app.session.revision);
    if with(|s| s.home.is_some() && (s.local.1, s.local.2) != now) {
        let any = !local_paths(&app.session.project, with(|s| s.home.clone()).as_ref(), true).is_empty();
        with(|s| s.local = (any, now.0, now.1));
    }
    boxes::show(app, ctx);
}

/// What came in, and what was saved since the last frame.
fn listen(app: &mut FilmcraftApp, ctx: &egui::Context) {
    look_at_document(app);
    for (message, data) in with(|s| std::mem::take(&mut s.inbox)) {
        hear(app, ctx, &message, &data);
        // An answer can close the project or open another: nothing after it may take that one for GenUju's.
        look_at_document(app);
    }
    notice_save(app);
}

/// Another project is open, or the same one under another name: whether it is one of GenUju's.
fn look_at_document(app: &mut FilmcraftApp) {
    let now = (app.session.document_epoch, app.session.path.clone());
    if with(|s| s.seen.as_ref() == Some(&now)) {
        return;
    }
    let home = now.1.as_deref().and_then(|p| Home::read(Path::new(p)));
    if let Some(home) = &home {
        for (here, (_, asset)) in &home.files {
            if let Some(asset) = asset {
                host::set_place(here, asset);
            }
        }
        if (home.unsent || home.older) && !app.session.is_dirty() {
            app.session.saved_revision = NEVER;
        }
        if home.unsent {
            app.status(tl!("This project has changes that aren't on GenUju yet. Save sends them."));
        }
    }
    with(|s| {
        s.known = app.session.saved_revision;
        s.stamp = now.1.as_deref().and_then(stamp);
        s.check = home.is_some();
        s.checking = None;
        s.home = home;
        s.seen = Some(now);
        s.local = (false, 0, 0);
        // A question about the project that was open.
        if matches!(s.showing, Some(Showing::Newer(_) | Showing::Clips(_) | Showing::Where(_))) {
            s.showing = None;
        }
    });
}

/// The working file was written (Save from anywhere, or Auto Save with "save the current project"): send it.
fn notice_save(app: &mut FilmcraftApp) {
    let saved = app.session.saved_revision;
    if with(|s| s.home.is_none() || s.known == saved) || saved == NEVER {
        return;
    }
    let now = app.session.path.as_deref().and_then(stamp);
    let written = with(|s| std::mem::replace(&mut s.stamp, now) != now);
    if written {
        send_same(app);
    } else if with(|s| s.known) == NEVER {
        // Clean again without a save (Revert): it still isn't what GenUju has.
        app.session.saved_revision = NEVER;
    } else {
        with(|s| s.known = saved);
    }
}

fn save_same(app: &mut FilmcraftApp) {
    if let Err(e) = app.session.execute("file.save", json!({})) {
        failed(app, e.to_string());
        return;
    }
    with(|s| s.stamp = app.session.path.as_deref().and_then(stamp));
    send_same(app);
}

/// Sends the open project, just written, on top of the save it came from.
fn send_same(app: &mut FilmcraftApp) {
    (app.session.saved_revision, _) = (NEVER, with(|s| s.known = NEVER));
    change_note(app, |h| h.unsent = true);
    if with(|s| s.job.is_some()) {
        with(|s| s.again = true);
        return;
    }
    if !with(|s| s.ready) {
        failed(app, tl!("GenUju isn't open, so this is saved on this computer only. Open GenUju and save again").into());
        return;
    }
    let clips = local_clips(&app.session.project, with(|s| s.home.clone()).as_ref(), false);
    if !clips.paths.is_empty() {
        with(|s| s.showing = Some(Showing::Clips(ClipsBox { clips, saving: true, error: None })));
        return;
    }
    store(app, Target::Same);
}

/// Changes what is written beside the working file.
fn change_note(app: &FilmcraftApp, f: impl FnOnce(&mut Home)) {
    let folder = app.session.path.as_deref().and_then(|p| Path::new(p).parent()).map(Path::to_path_buf);
    let home = with(|s| {
        if let Some(h) = &mut s.home {
            f(h);
        }
        s.home.clone()
    });
    if let (Some(home), Some(folder)) = (home, folder)
        && let Err(e) = home.write(&folder)
    {
        log::warn!("GenUju: {e}");
    }
}

fn start(app: &mut FilmcraftApp, ask: u64, step: Step, text: String) {
    app.status(format!("{text}…"));
    with(|s| s.job = Some(Job { ask, step, epoch: app.session.document_epoch, text }));
}

fn upload(app: &mut FilmcraftApp, paths: &[String], target: Target) {
    let ask = ask("uploadClips", json!({"paths": paths}), Vec::new());
    start(app, ask, Step::Uploading(target), tl!("Saving the clips to Assets").into());
}

/// Sends the project as it is now.
fn store(app: &mut FilmcraftApp, target: Target) {
    look_at_document(app);
    let home = with(|s| s.home.clone());
    let (mut project, media) = outgoing(&app.session.project, home.as_ref(), host::asset_at);
    if let Some(name) = match &target {
        Target::New { name, .. } => Some(name),
        Target::Same => home.as_ref().map(|h| &h.name),
    } {
        project.name.clone_from(name);
    }
    let view = app.session.project_view();
    let bytes = filmcraft_format::encode_with_view(&project, Some(&view), false);
    let media: Vec<Value> = media.into_iter().map(|(path, asset)| json!({"path": path, "assetId": asset})).collect();
    let message = match (&target, &home) {
        (Target::New { name, .. }, _) => json!({"revision": 0, "name": name, "media": media}),
        (Target::Same, Some(h)) => json!({"id": h.id, "revision": h.revision, "name": h.name, "media": media}),
        (Target::Same, None) => return,
    };
    let ask = ask("storeProject", message, bytes);
    start(app, ask, Step::Storing { target, revision: app.session.revision }, tl!("Saving to GenUju").into());
}

/// A save or an opening didn't work: where the person is looking says why, and a waiting prompt is back.
fn failed(app: &mut FilmcraftApp, why: String) {
    let then = with(|s| {
        s.again = false;
        let line = match &mut s.showing {
            Some(Showing::List(b)) => Some(&mut b.error),
            Some(Showing::Where(b)) => Some(&mut b.error),
            Some(Showing::Newer(b)) => Some(&mut b.error),
            Some(Showing::Clips(b)) => Some(&mut b.error),
            None => None,
        };
        match line {
            Some(line) => {
                *line = Some(why.clone());
                None
            }
            None => s.then.take(),
        }
    });
    if then.is_some() {
        app.ui.clip_dialog = then;
    }
    app.status(why);
}

/// The clips in the box that is up, as they are now.
fn recount(app: &FilmcraftApp) {
    let home = with(|s| s.home.clone());
    let count = |all| local_clips(&app.session.project, home.as_ref(), all);
    match with(|s| s.showing.clone()) {
        Some(Showing::Where(_)) => {
            let now = count(true);
            with(|s| {
                if let Some(Showing::Where(w)) = &mut s.showing {
                    w.clips = now
                }
            });
        }
        Some(Showing::Clips(c)) => {
            let now = count(!c.saving);
            with(|s| {
                if let Some(Showing::Clips(c)) = &mut s.showing {
                    c.clips = now
                }
            });
        }
        _ => {}
    }
}

/// The person closed a box, or a save is done some other way: the prompt that waited for it is back.
fn cancel(app: &mut FilmcraftApp) {
    let then = with(|s| {
        s.showing = None;
        s.then.take()
    });
    if then.is_some() {
        app.ui.clip_dialog = then;
    }
}

/// Stored: the prompt that waited goes on. Work done meanwhile is asked about again.
fn go_on(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let Some(prompt) = with(|s| s.then.take()) else { return };
    if app.session.is_dirty() {
        app.ui.clip_dialog = Some(prompt);
    } else {
        crate::panels::clip_dialogs::leave(app, ctx, &prompt);
    }
}

fn hear(app: &mut FilmcraftApp, ctx: &egui::Context, m: &Value, data: &[u8]) {
    let ask = m.get("ask").and_then(Value::as_u64).unwrap_or(0);
    let kind = m.get("kind").and_then(Value::as_str).unwrap_or_default();
    match kind {
        "host" => {
            with(|s| s.ready = m.get("projects").and_then(Value::as_bool).unwrap_or(false));
            // A list that was opened while GenUju was away.
            if with(|s| matches!(&s.showing, Some(Showing::List(l)) if l.ask == 0 && l.rows.is_none())) {
                show_list();
            }
            return;
        }
        "openAsked" => {
            if let Some(id) = text(m, "id") {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                open(app, &id, None);
            }
            return;
        }
        _ => {}
    }
    if with(|s| s.checking.is_some_and(|c| c.0 == ask)) {
        let asked_at = with(|s| s.checking.take()).map_or(0, |c| c.1);
        if kind == "latest" {
            latest(app, m, asked_at);
        }
        return;
    }
    if with(|s| matches!(&s.showing, Some(Showing::List(l)) if l.ask == ask)) {
        list_answer(m, kind);
        return;
    }
    let Some(job) = with(|s| s.job.take_if(|j| j.ask == ask)) else { return };
    match (kind, job.step.clone()) {
        ("doing", _) => {
            let text = text(m, "text").unwrap_or_default();
            app.status(format!("{text}…"));
            with(|s| s.job = Some(Job { text, ..job }));
        }
        ("clip", Step::Uploading(_)) => {
            if let (Some(path), Some(id)) = (text(m, "path"), text(m, "id")) {
                host::set_place(&path, &id);
            }
            with(|s| s.job = Some(job));
        }
        ("clipsDone", Step::Uploading(target)) => {
            if job.epoch != app.session.document_epoch {
                return;
            }
            // Written once more: it may have changed while the clips went.
            if target == Target::Same
                && let Err(e) = app.session.execute("file.save", json!({}))
            {
                failed(app, e.to_string());
                return;
            }
            if target == Target::Same {
                app.session.saved_revision = NEVER;
                with(|s| (s.known, s.stamp) = (NEVER, app.session.path.as_deref().and_then(stamp)));
            }
            store(app, target);
        }
        ("project", Step::Opening { older }) => match install(app, m, data, older) {
            Ok(missing) => {
                with(|s| s.showing = None);
                app.ui.mode = crate::state::Mode::Edit;
                if missing > 0 {
                    let none = || tlf!("{n} clips of this project aren't on GenUju or this computer", n = missing);
                    // After the program's own line about missing files, which can't say why.
                    with(|s| s.late = Some((2, text(m, "note").unwrap_or_else(none))));
                }
            }
            Err(e) => failed(app, e),
        },
        ("stored", Step::Storing { target, revision }) => stored(app, ctx, m, &target, revision, job.epoch),
        ("failed", step) => {
            let why = text(m, "error").unwrap_or_else(|| tl!("It didn't work. Try again").into());
            let same = job.epoch == app.session.document_epoch;
            match (m.get("newer").filter(|n| n.is_object()), step) {
                (Some(newer), Step::Storing { target: Target::Same, .. }) if same => {
                    let Some(home) = with(|s| s.home.clone()) else { return };
                    let name: String = home.name.chars().take(NAME_MAX - 7).chain(" (copy)".chars()).collect();
                    let at = NewerBox { id: home.id, when: text(newer, "when").unwrap_or_default(), by: text(newer, "by"), name, error: None };
                    with(|s| (s.showing, s.again) = (Some(Showing::Newer(at)), false));
                    app.status(tl!("Not saved: this project was saved somewhere else"));
                }
                (_, step) => {
                    if same && matches!(step, Step::Uploading(_)) {
                        // Some may be there: another try sends only the rest.
                        recount(app);
                    }
                    failed(app, why);
                }
            }
        }
        _ => with(|s| s.job = Some(job)),
    }
}

/// GenUju's newest save of the open project. A newer one is opened at once, unless something was done here.
fn latest(app: &mut FilmcraftApp, m: &Value, asked_at: u64) {
    let Some((home, busy)) = with(|s| s.home.clone().map(|h| (h, s.job.is_some() || s.showing.is_some()))) else { return };
    if let Some(name) = text(m, "name").filter(|n| *n != home.name) {
        change_note(app, |h| h.name = name);
    }
    let newest = m.get("revision").and_then(Value::as_u64).unwrap_or(0);
    let untouched = app.session.revision == asked_at && (!app.session.is_dirty() || home.older) && !home.unsent;
    if (newest > home.revision || home.older) && untouched && !busy && app.ui.clip_dialog.is_none() {
        open_marked(app, &format!("{MARK}{}", home.id));
    }
}

/// Opens a project of GenUju's, after the prompt about unsaved changes.
fn open(app: &mut FilmcraftApp, id: &str, version: Option<u64>) {
    if with(|s| s.job.is_some()) {
        app.status(tl!("GenUju is still busy with the last thing"));
        return;
    }
    let path = version.map_or_else(|| format!("{MARK}{id}"), |v| format!("{MARK}{id}/{v}"));
    if crate::panels::clip_dialogs::ask_before_open(app, &path).is_none() {
        open_marked(app, &path);
    } else {
        // The question about unsaved changes would be behind it.
        with(|s| s.showing = None);
    }
}

/// Puts a project that has arrived in its folder and opens it; gives how many of its clips are missing.
fn install(app: &mut FilmcraftApp, m: &Value, data: &[u8], older: bool) -> Result<usize, String> {
    let get = |name: &str| text(m, name).ok_or_else(|| tl!("This project could not be opened. Try again").to_string());
    let (id, name, folder) = (get("id")?, get("name")?, PathBuf::from(get("folder")?));
    let mut loaded = filmcraft_format::decode(data).map_err(|e| e.to_string())?;
    let got: HashMap<String, (Option<String>, Option<String>)> =
        rows(m, "files").iter().filter_map(|f| Some((text(f, "path")?, (text(f, "assetId"), text(f, "file"))))).collect();
    // It may have been renamed since that save.
    loaded.project.name.clone_from(&name);
    let files = incoming(&mut loaded.project, &got, &folder.join("missing"));
    let missing = files.values().filter(|(path, _)| got.get(path).is_none_or(|g| g.1.is_none())).count();
    let bytes = filmcraft_format::encode_with_view(&loaded.project, loaded.view.as_ref(), false);
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let kept = keep_unsent(app, &folder);
    let file = format!("{}.fcproj", safe(&name));
    let home = Home {
        id,
        revision: m.get("revision").and_then(Value::as_u64).unwrap_or(0),
        name: name.clone(),
        file: file.clone(),
        unsent: false,
        older,
        kept: kept.1,
        files,
    };
    let path = folder.join(&file);
    filmcraft_format::atomic_write(&path, &bytes).map_err(|e| e.to_string())?;
    home.write(&folder)?;
    app.session.execute("file.open", json!({"path": path.to_string_lossy()})).map_err(|e| e.to_string())?;
    app.status(match kept.0 {
        Some(copy) => tlf!("Changes that never reached GenUju are kept in {copy}", copy),
        None if older => tlf!("Opened an older version of {name}. Saving makes it the newest", name),
        None => tlf!("Opened {name} from GenUju", name),
    });
    look_at_document(app);
    // It has just come from there.
    with(|s| (s.check, s.again) = (false, false));
    Ok(missing)
}

/// Before a newer save takes the place of the working file: work in it that never reached GenUju becomes a project of
/// this computer, beside the folder of GenUju's. Gives where, and the clips the person chose to leave here.
fn keep_unsent(app: &FilmcraftApp, folder: &Path) -> (Option<String>, Vec<String>) {
    let note = std::fs::read(folder.join(NOTE)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let Some(file) = note.as_ref().and_then(|n| text(n, "file")).filter(|f| base(f) == f) else { return (None, Vec::new()) };
    let old = folder.join(&file);
    let Some(home) = Home::read(&old) else { return (None, Vec::new()) };
    let mut copy = None;
    // The open one's changes were just answered about.
    let open = app.session.path.as_deref().is_some_and(|p| host::place_key(p) == host::place_key(&old.to_string_lossy()));
    if home.unsent
        && !open
        && let Some(place) = folder.parent().and_then(Path::parent)
    {
        let stem = Path::new(&file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        copy = (1..1000)
            .map(|n| place.join(if n == 1 { format!("{stem} (not on GenUju).fcproj") } else { format!("{stem} (not on GenUju {n}).fcproj") }))
            .find(|p| !p.exists())
            .filter(|p| std::fs::copy(&old, p).is_ok());
        if copy.is_none() {
            return (None, home.kept);
        }
    }
    let _ = std::fs::remove_file(&old);
    (copy.map(|p| p.to_string_lossy().into_owned()), home.kept)
}

/// GenUju has it.
fn stored(app: &mut FilmcraftApp, ctx: &egui::Context, m: &Value, target: &Target, sent: u64, epoch: u64) {
    let (Some(id), Some(revision)) = (text(m, "id"), m.get("revision").and_then(Value::as_u64)) else { return };
    let name = match target {
        Target::New { name, .. } => name.clone(),
        Target::Same => with(|s| s.home.as_ref().map(|h| h.name.clone())).unwrap_or_default(),
    };
    with(|s| s.showing = s.showing.take_if(|b| matches!(b, Showing::List(_))));
    let done = tlf!("Saved to GenUju as {name}", name);
    // Another project is open by now, or this one was saved to this computer meanwhile.
    let other = epoch != app.session.document_epoch || (*target == Target::Same && with(|s| s.home.is_none()));
    if other || matches!(target, Target::New { copy: true, .. }) {
        app.status(if *target == Target::Same { tl!("Saved to GenUju").into() } else { done });
        go_on(app, ctx);
        return;
    }
    if matches!(target, Target::New { .. })
        && let Err(e) = move_in(app, &id, &name, revision, text(m, "folder"))
    {
        failed(app, tlf!("Saved to GenUju, but not opened from there: {error}", error = e));
        return;
    }
    app.session.saved_revision = sent;
    let again = with(|s| {
        (s.known, s.stamp) = (sent, app.session.path.as_deref().and_then(stamp));
        std::mem::take(&mut s.again)
    });
    change_note(app, |h| (h.id, h.revision, h.unsent, h.older) = (id, revision, false, false));
    app.status(done);
    if again {
        save_same(app);
        return;
    }
    go_on(app, ctx);
}

/// The open project lives on GenUju from now on: its working file goes to the folder for it.
fn move_in(app: &mut FilmcraftApp, id: &str, name: &str, revision: u64, folder: Option<String>) -> Result<(), String> {
    let folder = PathBuf::from(folder.ok_or("no folder")?);
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let old = with(|s| s.home.clone()).zip(app.session.path.clone());
    let project = &app.session.project;
    let kept = local_paths(project, old.as_ref().map(|(h, _)| h), true);
    let file = format!("{}.fcproj", safe(name));
    let files = old.as_ref().map(|(h, _)| h.files.clone()).unwrap_or_default();
    let home = Home { id: id.to_owned(), revision, name: name.to_owned(), file: file.clone(), unsent: false, older: false, kept, files };
    let path = folder.join(file);
    app.session.execute("file.saveAs", json!({"path": path.to_string_lossy()})).map_err(|e| e.to_string())?;
    home.write(&folder)?;
    // A copy of another project of GenUju's: that one's file here holds this work now, which it doesn't have there.
    if let Some((_, was)) = old
        && host::place_key(&was) != host::place_key(&path.to_string_lossy())
    {
        let _ = std::fs::remove_file(&was);
    }
    look_at_document(app);
    with(|s| s.check = false);
    Ok(())
}

// ------------------------------------------------------------------------------------------------ the list

fn show_list() {
    let ready = with(|s| s.ready);
    let ask = if ready { ask("projects", json!({}), Vec::new()) } else { 0 };
    with(|s| s.showing = Some(Showing::List(ListBox { ask, ..ListBox::default() })));
}

fn list_answer(m: &Value, kind: &str) {
    with(|s| {
        let Some(Showing::List(l)) = &mut s.showing else { return };
        l.ask = 0;
        match kind {
            "projects" => {
                l.error = None;
                l.rows =
                    Some(rows(m, "projects").iter().filter_map(|r| Some(Row { id: text(r, "id")?, name: text(r, "name")?, when: text(r, "when")? })).collect());
            }
            "versions" => {
                l.versions = Some(
                    rows(m, "versions")
                        .iter()
                        .filter_map(|r| Some(Older { revision: r.get("revision")?.as_u64()?, when: text(r, "when")?, by: text(r, "by") }))
                        .collect(),
                );
            }
            _ => l.error = Some(text(m, "error").unwrap_or_else(|| tl!("It didn't work. Try again").into())),
        }
    });
}

#[cfg(test)]
mod tests;
