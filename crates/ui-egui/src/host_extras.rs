//! GenUju: what a hosting page adds to the app. The page that runs the web build (GenUju) sends the names of the
//! person's videos, pictures and sounds and of their Elements, thumbnails for the ones in sight, and the files
//! themselves when they are wanted. With no hosting page none of this shows and the app is unchanged.
//!
//! The page's messages arrive through the web shell (`apps/filmcraft-web/src/genuju.rs`), or in GenUju's desktop build
//! through the GenUju app (`apps/filmcraft/src/genuju.rs`), where files and projects are plain files on the computer;
//! this module holds what they said, draws the GenUju panel and puts what is picked in it into the project:
//!
//! - A drag or a double-click asks the page for the files at once. The drop only remembers where the files go (a
//!   [`Job`]); they are imported and placed there as soon as they have arrived.
//! - Every file comes at [`asset_path`], a path made of its asset id, so an asset that is already in the project is
//!   recognised and used as it is.
//!
//! The app's own files call into it in a few places only; `docs/genuju.md` lists them.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use filmcraft_project::{BinEntry, BinId, ItemId, MediaRef, Project};
use serde_json::{Value, json};

use crate::FilmcraftApp;
use crate::icons::{self, Icon};
use crate::theme::Tokens;

/// The folder the page's files are kept under in the web app's file table.
pub const FOLDER: &str = "/genuju/";

/// Thumbnails kept as textures; past it the ones drawn longest ago are freed and asked for again when needed.
const MAX_TEXTURES: usize = 400;

/// What kind of file an asset is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    Image,
    Audio,
}

impl Kind {
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "video" => Some(Kind::Video),
            "image" => Some(Kind::Image),
            "audio" => Some(Kind::Audio),
            _ => None,
        }
    }

    fn icon(self) -> Icon {
        match self {
            Kind::Video => Icon::Film,
            Kind::Image => Icon::Image,
            Kind::Audio => Icon::Audio,
        }
    }
}

/// One of the person's files on the page.
#[derive(Clone, Debug, PartialEq)]
pub struct HostItem {
    /// The asset's id on the page.
    pub id: String,
    pub title: String,
    pub kind: Kind,
    pub seconds: Option<f64>,
}

/// One of the person's Elements (a character, a place…) and its files.
#[derive(Clone, Debug, PartialEq)]
pub struct HostElement {
    pub id: String,
    pub name: String,
    pub items: Vec<HostItem>,
}

/// Where the page is with sending its lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Feed {
    #[default]
    Loading,
    Ready,
    Failed,
    /// Desktop: GenUju isn't running, or nobody is signed in there.
    Away,
}

/// The order of the panel's files and Elements. The page sends them newest first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    Name,
}

impl Sort {
    pub const ALL: [Sort; 3] = [Sort::Newest, Sort::Oldest, Sort::Name];

    pub fn key(self) -> &'static str {
        match self {
            Sort::Newest => "newest",
            Sort::Oldest => "oldest",
            Sort::Name => "name",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }

    fn label(self) -> &'static str {
        match self {
            Sort::Newest => tl!("Newest first"),
            Sort::Oldest => tl!("Oldest first"),
            Sort::Name => tl!("Name"),
        }
    }
}

/// Widths a tile can have; the list's rows follow the same slider.
const SIZES: std::ops::RangeInclusive<f32> = 72.0..=256.0;

/// How the panel shows its files: chosen in its footer, kept by the page between visits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub list: bool,
    /// The width of a tile.
    pub size: f32,
    pub sort: Sort,
}

impl Default for Look {
    fn default() -> Self {
        Look { list: false, size: 104.0, sort: Sort::Newest }
    }
}

/// What the app asks of the page.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Send the lists again (Try again after they failed to load).
    Reload,
    /// Send thumbnails of these assets.
    Thumbs(Vec<String>),
    /// Send this asset's file.
    Fetch(String),
    /// The file isn't wanted after all (the drag was dropped nowhere).
    Cancel(String),
    /// Show the person's saved projects.
    OpenProjects,
    /// Remember how the panel shows its files.
    Look(Look),
    /// The open project's clips that are only in this browser go to the person's Assets.
    UploadClips,
}

/// The panel's two lines about the open project: where it is, and where its clips are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HomeLine {
    /// The project it is about.
    pub path: String,
    pub title: String,
    pub clips: String,
    /// Some of them can be uploaded from here.
    pub upload: bool,
}

/// Where one asset's file is.
#[derive(Clone, Debug, PartialEq)]
enum File {
    /// Asked for; the fraction that has arrived.
    Loading(f32),
    /// At this path: in the web app's file table, or on the computer.
    Ready(String),
    Failed(String),
}

/// Where picked files go once they have arrived.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    /// The bin with this id.
    Bin(u64),
    /// The bin that was open: copies already in the project stay where they are.
    OpenBin,
    /// On the Timeline of this sequence: `timeline.place` with these parameters and the items.
    Timeline { sequence: ItemId, params: Value },
    /// Dropped on an empty Timeline: a new sequence made from them.
    NewSequence,
    /// Opened in the Source Monitor.
    Source,
}

/// Files on their way into the project.
#[derive(Clone, Debug, PartialEq)]
struct Job {
    ids: Vec<String>,
    /// A whole Element: its files go into a bin with this name.
    element: Option<String>,
    target: Target,
    /// The bin shown when the job was made: where new files go unless a bin was pointed at.
    bin: u64,
    /// The project it was made in; another one opened meanwhile drops the job.
    epoch: u64,
}

#[derive(Clone, Debug)]
struct Drag {
    ids: Vec<String>,
    element: Option<String>,
    label: String,
    pos: Pos2,
    /// The tab it rests on, and since when.
    tab: Option<(crate::dock::PanelKind, f64)>,
}

enum Thumb {
    Asked,
    /// The page has no picture of it (a sound, a video without one).
    None,
    Texture(egui::TextureHandle, u64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Shelf {
    #[default]
    Assets,
    Elements,
}

#[derive(Default)]
struct State {
    hosted: bool,
    /// Runs on the computer; called once a frame.
    pump: Option<Pump>,
    /// Desktop: which asset each file brought here is, and its path, by [`place_key`]. The web's paths say it themselves.
    places: HashMap<String, (String, String)>,
    feed: Feed,
    assets: Vec<HostItem>,
    elements: Vec<HostElement>,
    thumbs: HashMap<String, Thumb>,
    /// When the refresh button was pressed (egui's clock), while its icon turns, and whether the page has answered.
    refreshing: Option<f64>,
    refreshed: bool,
    clock: u64,
    files: BTreeMap<String, File>,
    requests: Vec<Request>,
    jobs: Vec<Job>,
    drag: Option<Drag>,
    /// A drop on the Timeline that waits for the Timeline to say which track and time it hit.
    dropped: Option<Job>,
    shelf: Shelf,
    /// The web's; on the computer `host_projects` knows it.
    home: Option<HomeLine>,
    open_element: Option<String>,
    query: String,
    selection: Vec<String>,
    look: Look,
    /// The save dialog about to open is Save a Copy's.
    saving_copy: bool,
}

type Pump = Box<dyn FnMut(&egui::Context)>;

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

// ------------------------------------------------------------------------------------------------ the page's side

/// A page hosts the app.
pub fn set_hosted() {
    with(|s| s.hosted = true);
}

/// Whether a page hosts the app.
pub fn hosted() -> bool {
    with(|s| s.hosted)
}

/// GenUju's desktop build: the panel is there from the start, and `pump` hands over what has arrived and passes the
/// requests on. Files are on the computer; projects are there or on GenUju (`host_projects`).
pub fn set_desktop(pump: Pump) {
    with(|s| (s.hosted, s.pump, s.feed) = (true, Some(pump), Feed::Away));
}

/// GenUju's desktop build runs this.
pub fn desktop() -> bool {
    with(|s| s.pump.is_some())
}

/// GenUju was closed, or its person signed out: the panel empties and what was on its way stops.
pub fn clear_host() {
    with(|s| {
        (s.feed, s.refreshed, s.open_element) = (Feed::Away, true, None);
        s.assets.clear();
        s.elements.clear();
        s.thumbs.clear();
        s.selection.clear();
        for file in s.files.values_mut().filter(|f| matches!(f, File::Loading(_))) {
            *file = File::Failed("GenUju was closed".into());
        }
    });
}

/// A path as it is compared: Windows writes one file's in several ways.
pub(crate) fn place_key(path: &str) -> String {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    if cfg!(windows) { path.replace('\\', "/").to_lowercase() } else { path.to_owned() }
}

/// Desktop: the file at `path` is this asset's, in this project or in any other.
pub fn set_place(path: &str, id: &str) {
    with(|s| s.places.insert(place_key(path), (id.to_owned(), path.to_owned())));
}

/// The asset the file at `path` is, when it is one.
pub(crate) fn asset_at(path: &str) -> Option<String> {
    asset_of(path).map(str::to_owned).or_else(|| with(|s| s.places.get(&place_key(path)).map(|(id, _)| id.clone())))
}

/// Desktop: a file on this computer that is this asset's.
pub(crate) fn file_of(id: &str) -> Option<String> {
    with(|s| s.places.values().find(|(i, path)| i == id && std::path::Path::new(path).is_file()).map(|(_, path)| path.clone()))
}

/// Whether the file at `path` is this asset's.
fn is_asset(path: &str, id: &str) -> bool {
    asset_of(path) == Some(id) || with(|s| !s.places.is_empty() && s.places.get(&place_key(path)).is_some_and(|(i, _)| i == id))
}

/// The page's lists, replacing what it sent before. A failed reload keeps the lists it already sent.
pub fn set_library(feed: Feed, assets: Vec<HostItem>, elements: Vec<HostElement>) {
    with(|s| {
        s.feed = feed;
        s.refreshed = true;
        if feed == Feed::Ready {
            s.assets = assets;
            s.elements = elements;
        }
    });
}

/// How the panel showed its files last time, as the page kept it.
pub fn set_look(look: Look) {
    with(|s| s.look = Look { size: look.size.clamp(*SIZES.start(), *SIZES.end()), ..look });
}

/// Where the page keeps the open project, and its clips.
pub fn set_home(home: HomeLine) {
    with(|s| s.home = Some(home));
}

/// A thumbnail (RGBA, `size` pixels), or an empty one when the page has none.
pub fn set_thumb(ctx: &egui::Context, id: &str, size: [usize; 2], rgba: &[u8]) {
    let texture = (size[0] > 0 && size[1] > 0 && rgba.len() == size[0] * size[1] * 4).then(|| {
        let image = egui::ColorImage::from_rgba_unmultiplied(size, rgba);
        ctx.load_texture(format!("genuju-{id}"), image, egui::TextureOptions::LINEAR)
    });
    with(|s| {
        s.clock += 1;
        let now = s.clock;
        s.thumbs.insert(id.to_owned(), texture.map_or(Thumb::None, |t| Thumb::Texture(t, now)));
        let mut drawn: Vec<(u64, String)> =
            s.thumbs.iter().filter_map(|(k, t)| if let Thumb::Texture(_, at) = t { Some((*at, k.clone())) } else { None }).collect();
        if drawn.len() > MAX_TEXTURES {
            drawn.sort_unstable();
            for (_, id) in drawn.iter().take(drawn.len() - MAX_TEXTURES) {
                s.thumbs.remove(id);
            }
        }
    });
}

/// How much of an asset's file has arrived (0 to 1).
pub fn set_progress(id: &str, fraction: f32) {
    with(|s| {
        if let Some(File::Loading(f)) = s.files.get_mut(id) {
            *f = fraction.clamp(0.0, 1.0);
        }
    });
}

/// The asset's file is in the file table at `path`, its index read.
pub fn file_ready(id: &str, path: String) {
    with(|s| s.files.insert(id.to_owned(), File::Ready(path)));
}

/// The asset's file could not be sent.
pub fn file_failed(id: &str, why: String) {
    with(|s| s.files.insert(id.to_owned(), File::Failed(why)));
}

/// The requests made since the last call, for the web shell to pass on.
pub fn take_requests() -> Vec<Request> {
    with(|s| std::mem::take(&mut s.requests))
}

/// Where an asset's file is kept: its id is part of the path, so the project itself says which clip is which asset.
pub fn asset_path(id: &str, name: &str) -> String {
    let clean = |s: &str| s.chars().map(|c| if matches!(c, '/' | '\\') || c.is_control() { '_' } else { c }).collect::<String>();
    format!("{FOLDER}{}/{}", clean(id), clean(name))
}

/// The asset a path made by [`asset_path`] names.
pub fn asset_of(path: &str) -> Option<&str> {
    path.strip_prefix(FOLDER)?.split_once('/').map(|(id, _)| id).filter(|id| !id.is_empty())
}

/// Every file the project's items use, proxies included, each once.
pub fn media_paths(project: &Project) -> Vec<String> {
    let mut paths: Vec<String> = project
        .items
        .values()
        .filter_map(|i| i.as_media())
        .flat_map(|m| [Some(&m.media), m.proxy.as_ref()])
        .flatten()
        .filter_map(|m| if let MediaRef::File { path } = m { Some(path.clone()) } else { None })
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

// ------------------------------------------------------------------------------------------------ hooks in the app

const OPEN_PROJECTS: &str = "file.openFromHost";

/// File ▸ Open from GenUju…, after Open Project….
pub fn menu_items(items: &mut Vec<crate::menus::MenuItem>) {
    if desktop() {
        // GenUju's app updates it.
        items.retain(|i| i.id != "app.checkForUpdates");
        crate::host_projects::menu_items(items);
        return;
    }
    if !hosted() {
        return;
    }
    let Some(at) = items.iter().position(|i| i.id == "file.open") else { return };
    let item = crate::menus::MenuItem {
        id: OPEN_PROJECTS.into(),
        label: tl!("Open from GenUju…").into(),
        path: items[at].path.clone(),
        shortcut: None,
        enabled: true,
        checked: None,
    };
    items.insert(at + 1, item);
}

/// Runs this module's menu command: `None` for every other command.
pub fn command(app: &mut FilmcraftApp, id: &str) -> Option<Result<Value, String>> {
    if desktop() {
        return crate::host_projects::command(app, id);
    }
    (id == OPEN_PROJECTS && hosted()).then(|| {
        with(|s| s.requests.push(Request::OpenProjects));
        Ok(json!({"dialog": "open"}))
    })
}

/// A save dialog is about to open: for Save a Copy, or for Save and Save As.
pub fn saving(copy: bool) {
    with(|s| s.saving_copy = copy);
}

/// Whether the save dialog that opens now is Save a Copy's.
pub fn take_saving_copy() -> bool {
    with(|s| std::mem::take(&mut s.saving_copy))
}

/// Puts the GenUju tab after Media Browser in a built-in workspace, when a page hosts the app.
pub fn add_panel(node: &mut craft_behavior::dock::Node<crate::dock::PanelKind>) {
    use crate::dock::PanelKind;
    use craft_behavior::dock::Node;
    if !hosted() {
        return;
    }
    match node {
        Node::Tabs { panels, active, .. } => {
            if let Some(at) = panels.iter().position(|p| *p == PanelKind::MediaBrowser) {
                panels.insert(at + 1, PanelKind::GenUju);
                if *active > at {
                    *active += 1;
                }
            }
        }
        Node::Split { first, second, .. } => {
            add_panel(first);
            add_panel(second);
        }
        _ => {}
    }
}

/// The Timeline's answer to a drop without items: the track and time it hit, as `timeline.place` parameters.
pub fn timeline_point(app: &FilmcraftApp, mut params: Value) {
    if let Some(p) = params.as_object_mut() {
        p.remove("items");
    }
    let sequence = app.session.state.active_sequence;
    with(|s| {
        if let (Some(mut job), Some(sequence)) = (s.dropped.take(), sequence) {
            job.target = Target::Timeline { sequence, params };
            s.jobs.push(job);
        }
    });
}

/// Before the panels draw: follow a drag out of the GenUju panel, show where it would land and take its drop.
pub fn before_panels(app: &mut FilmcraftApp, ui: &egui::Ui) {
    // Taken out while it runs: it calls this module.
    if let Some(mut pump) = with(|s| s.pump.take()) {
        pump(ui.ctx());
        with(|s| s.pump = Some(pump));
    }
    if !hosted() {
        return;
    }
    let ctx = ui.ctx().clone();
    let Some(mut drag) = with(|s| s.drag.clone()) else { return };
    if crate::framework::escape_pressed(&ctx) {
        with(|s| s.drag = None);
        forget(&drag.ids);
        return;
    }
    if let Some(p) = ctx.pointer_latest_pos() {
        drag.pos = p;
    }
    let over = over(app, drag.pos);
    if ctx.input(|i| i.pointer.any_down()) {
        // The Project panel may be behind this one: resting on its tab brings it to the front.
        let now = ctx.input(|i| i.time);
        match &over {
            Over::Tab(r, panel) if drag.tab.is_some_and(|(p, _)| p == *panel) => {
                if drag.tab.is_some_and(|(_, since)| now - since > 0.45) {
                    app.show_panel(*panel);
                }
                ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("genuju-drag"))).rect_stroke(
                    *r,
                    3.0,
                    Stroke::new(1.5, app.tokens.accent),
                    StrokeKind::Inside,
                );
            }
            Over::Tab(_, panel) => drag.tab = Some((*panel, now)),
            _ => drag.tab = None,
        }
        let t = app.tokens;
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("genuju-drag")));
        match &over {
            // The Timeline draws its own preview of a file drag.
            Over::Timeline(_) if app.session.state.active_sequence.is_some() => {
                app.file_drag_hover = Some((drag.ids.len(), drag.pos, ctx.viewport_id()));
            }
            Over::Timeline(r) | Over::Bin(r, _) | Over::Source(r) => {
                painter.rect_stroke(*r, 3.0, Stroke::new(1.5, t.accent), StrokeKind::Inside);
            }
            Over::Tab(..) | Over::Nothing => {}
        }
        let galley = painter.layout_no_wrap(drag.label.clone(), Tokens::ui(11.5), Color32::WHITE);
        let r = Rect::from_min_size(drag.pos + vec2(12.0, 8.0), galley.size() + vec2(16.0, 6.0));
        painter.rect_filled(r, 4.0, Color32::from_black_alpha(200));
        painter.galley(r.min + vec2(8.0, 3.0), galley, Color32::WHITE);
        with(|s| s.drag = Some(drag));
        ctx.request_repaint();
        return;
    }
    with(|s| s.drag = None);
    let mut job = job(app, drag.ids, drag.element);
    match over {
        Over::Bin(_, bin) => {
            // On the panel itself: the bin it shows.
            job.target = Target::Bin(bin.unwrap_or(job.bin));
            with(|s| s.jobs.push(job));
        }
        Over::Source(_) => {
            job.target = Target::Source;
            with(|s| s.jobs.push(job));
        }
        // An empty list of items: the Timeline answers with `timeline_point` while it draws.
        Over::Timeline(_) => {
            app.pending_timeline_drop = Some((Vec::new(), drag.pos, ctx.viewport_id()));
            with(|s| s.dropped = Some(job));
        }
        // Let go on the tab itself before it opened.
        Over::Tab(_, crate::dock::PanelKind::Project) => with(|s| s.jobs.push(job)),
        Over::Tab(..) | Over::Nothing => forget(&job.ids),
    }
}

/// After the panels: a Timeline drop nobody placed, then the files that have arrived.
pub fn after_panels(app: &mut FilmcraftApp, ctx: &egui::Context) {
    if !hosted() {
        return;
    }
    if let Some(mut job) = with(|s| s.dropped.take()) {
        if app.session.state.active_sequence.is_none() {
            job.target = Target::NewSequence;
            with(|s| s.jobs.push(job));
        } else {
            // Beside the tracks (the ruler, the track headers).
            forget(&job.ids);
        }
    }
    let jobs = with(|s| std::mem::take(&mut s.jobs));
    let mut waiting = Vec::new();
    for job in jobs {
        if job.epoch == app.session.document_epoch && !run(app, &job) {
            waiting.push(job);
        }
    }
    if !waiting.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    with(|s| {
        waiting.append(&mut s.jobs);
        s.jobs = waiting;
    });
    if desktop() {
        crate::host_projects::frame(app, ctx);
    }
}

// ------------------------------------------------------------------------------------------------ into the project

enum Over {
    Nothing,
    Timeline(Rect),
    Source(Rect),
    /// The Project panel, and the bin under the pointer when there is one.
    Bin(Rect, Option<u64>),
    /// The tab of a panel that takes files.
    Tab(Rect, crate::dock::PanelKind),
}

fn rect(e: &crate::automation::Element) -> Rect {
    Rect::from_min_size(pos2(e.rect[0], e.rect[1]), vec2(e.rect[2], e.rect[3]))
}

/// What is under a drag at `p`, from the rectangles the panels registered when they last drew.
fn over(app: &FilmcraftApp, p: Pos2) -> Over {
    use crate::dock::PanelKind;
    // Last frame's: this one has drawn the header by now, and the panels not yet.
    let drawn = &app.auto.previous;
    let panel = |id: &str| drawn.iter().find(|e| e.id == id).map(rect).filter(|r| r.contains(p));
    for kind in [PanelKind::Project, PanelKind::Timeline, PanelKind::Source] {
        if let Some(r) = panel(&format!("panel.tab.{}", kind.id())) {
            return Over::Tab(r, kind);
        }
    }
    if let Some(r) = panel("panel.Timeline") {
        return Over::Timeline(r);
    }
    if let Some(r) = panel("panel.Source") {
        return Over::Source(r);
    }
    let Some(r) = panel("panel.Project") else { return Over::Nothing };
    let bin = drawn.iter().find_map(|e| {
        let id = e.id.strip_prefix("project")?.split_once(".bin.")?.1.parse::<u64>().ok()?;
        rect(e).contains(p).then(|| (rect(e), id))
    });
    match bin {
        Some((r, id)) => Over::Bin(r, Some(id)),
        None => Over::Bin(r, None),
    }
}

fn job(app: &FilmcraftApp, ids: Vec<String>, element: Option<String>) -> Job {
    Job { ids, element, target: Target::OpenBin, bin: app.import_bin().0, epoch: app.session.document_epoch }
}

/// The project's item made from this asset.
fn item_of(project: &Project, id: &str) -> Option<ItemId> {
    project.items.values().find(|i| i.as_media().is_some_and(|m| matches!(&m.media, MediaRef::File { path } if is_asset(path, id)))).map(|i| i.id)
}

/// Ask the page for the files that aren't here yet.
fn fetch(app: &FilmcraftApp, ids: &[String]) {
    let here: Vec<&String> = ids.iter().filter(|id| item_of(&app.session.project, id).is_some()).collect();
    with(|s| {
        for id in ids {
            // On the computer the file may have been removed since.
            let have = match s.files.get(id) {
                Some(File::Ready(path)) => s.pump.is_none() || std::path::Path::new(path).is_file(),
                Some(File::Loading(_)) => true,
                _ => false,
            };
            if have || here.contains(&id) {
                continue;
            }
            s.files.insert(id.clone(), File::Loading(0.0));
            s.requests.push(Request::Fetch(id.clone()));
        }
    });
}

/// The files of a drag that went nowhere: stop the ones still coming that nothing else waits for.
fn forget(ids: &[String]) {
    with(|s| {
        for id in ids {
            let wanted = s.jobs.iter().any(|j| j.ids.contains(id));
            if !wanted && matches!(s.files.get(id), Some(File::Loading(_))) {
                s.files.remove(id);
                s.requests.push(Request::Cancel(id.clone()));
            }
        }
    });
}

/// Add to project: into the bin that is open.
fn add(app: &FilmcraftApp, ids: Vec<String>, element: Option<String>) {
    fetch(app, &ids);
    let job = job(app, ids, element);
    with(|s| s.jobs.push(job));
}

/// Desktop: files that are on this computer, each with the asset it is, into the bin that is open.
pub(crate) fn add_files(app: &mut FilmcraftApp, files: &[(String, String)]) -> Result<(), String> {
    for (id, path) in files {
        set_place(path, id);
        file_ready(id, path.clone());
    }
    let ids: Vec<String> = files.iter().map(|(id, _)| id.clone()).collect();
    let job = job(app, ids.clone(), None);
    let done = run(app, &job);
    let all = done && ids.iter().all(|id| item_of(&app.session.project, id).is_some());
    if all { Ok(()) } else { Err(app.ui.status.clone()) }
}

/// Bring a job's files into the project once all of them have arrived or failed. False while it has to wait.
fn run(app: &mut FilmcraftApp, job: &Job) -> bool {
    enum Part {
        Here(ItemId),
        File(String),
    }
    let mut parts = Vec::new();
    for id in &job.ids {
        if let Some(item) = item_of(&app.session.project, id) {
            parts.push(Part::Here(item));
            continue;
        }
        match with(|s| s.files.get(id).cloned()) {
            Some(File::Ready(path)) => parts.push(Part::File(path)),
            Some(File::Loading(_)) => return false,
            // The panel shows the failure on the item; the rest of the job goes on.
            Some(File::Failed(_)) | None => {}
        }
    }
    if parts.is_empty() {
        return true;
    }
    let wanted = if let Target::Bin(b) = job.target { b } else { job.bin };
    let mut into = if app.session.project.root.find_bin(BinId(wanted)).is_some() { wanted } else { app.session.project.root.id.0 };
    let (target, element) = (job.target.clone(), job.element.clone());
    let _ = filmcraft_media::pending::take();
    let mut refused: Vec<String> = Vec::new();
    let mut loading = false;
    let made = app.session.edit_group("Add from GenUju", |s| {
        if let Some(name) = &element {
            let have = s.project.root.find_bin(BinId(into)).and_then(|b| {
                b.children.iter().find_map(|c| match c {
                    BinEntry::Bin(x) if x.name == *name => Some(x.id.0),
                    _ => None,
                })
            });
            into = match have {
                Some(bin) => bin,
                None => s.execute("file.newBin", json!({"name": name, "parent": into}))?["bin"].as_u64().unwrap_or(into),
            };
        }
        let mut items = Vec::new();
        let mut here = Vec::new();
        for part in &parts {
            match part {
                Part::Here(item) => {
                    items.push(*item);
                    here.push(item.0);
                }
                Part::File(path) => {
                    let r = s.execute("file.import", json!({"paths": [path], "bin": into}));
                    let failed = r.as_ref().map_or(true, |r| r["errors"].as_array().is_some_and(|e| !e.is_empty()));
                    // Set after an import that worked too (its picture is still being read): that one is done.
                    if filmcraft_media::pending::take() && failed {
                        // Some of its bytes are still being read: roll back and try again in a moment.
                        loading = true;
                        return Err(filmcraft_engine::EngineError::Other("loading".into()));
                    }
                    match r {
                        Ok(r) => {
                            items.extend(r["items"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(ItemId));
                            refused.extend(r["errors"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string));
                        }
                        Err(e) => refused.push(e.to_string()),
                    }
                }
            }
        }
        // A copy already in the project moves only when a bin was pointed at, or into its Element's own bin.
        if !here.is_empty() && (element.is_some() || matches!(target, Target::Bin(_))) {
            s.execute("project.moveToBin", json!({"items": here, "bin": into}))?;
        }
        Ok(items)
    });
    if loading {
        return false;
    }
    let items = match made {
        Ok(items) if !items.is_empty() => items,
        Ok(_) => {
            app.ui.status = refused.join("; ");
            return true;
        }
        Err(e) => {
            app.ui.status = e.to_string();
            return true;
        }
    };
    let ids: Vec<u64> = items.iter().map(|i| i.0).collect();
    let _ = app.session.execute("project.select", json!({"items": ids}));
    let placed = match target {
        Target::Bin(_) | Target::OpenBin => Ok(Value::Null),
        Target::Timeline { sequence, mut params } => {
            if app.session.state.active_sequence == Some(sequence) {
                params["items"] = json!(ids);
                crate::panels::clip_mismatch::execute(app, "timeline.place", params)
            } else {
                Err(tl!("Another sequence is open now, so the clips are in the Project panel only").to_string())
            }
        }
        Target::NewSequence => app.session.execute("file.newSequence", json!({"fromItems": ids})).map_err(|e| e.to_string()),
        Target::Source => {
            let path = items.first().and_then(|i| app.session.project.item(*i)).and_then(|i| i.as_media()).and_then(|m| match &m.media {
                MediaRef::File { path } => Some(path.clone()),
                MediaRef::Generator(_) => None,
            });
            path.map_or(Ok(Value::Null), |p| app.session.execute("mediaBrowser.openInSource", json!({"path": p})).map_err(|e| e.to_string()))
        }
    };
    app.ui.status = match placed {
        Err(e) => e,
        Ok(_) if !refused.is_empty() => refused.join("; "),
        Ok(_) if ids.len() == 1 => tl!("Added 1 file from GenUju").into(),
        Ok(_) => tlf!("Added {n} files from GenUju", n = ids.len()),
    };
    true
}

// ------------------------------------------------------------------------------------------------ the panel

/// A text tab: the current one in full text with an accent underline, the other dimmed.
fn tab(app: &mut FilmcraftApp, ui: &egui::Ui, at: Pos2, id: &str, label: &str, on: bool) -> (Rect, bool) {
    let t = app.tokens;
    let colour = if on { t.text } else { t.text_dim };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), Tokens::semibold(12.0), colour);
    let r = Rect::from_min_size(at, vec2(galley.size().x + 16.0, 24.0));
    let resp = ui.interact(r, egui::Id::unique(("genuju-tab", id)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, label));
    app.auto.add(&format!("genuju.tab.{id}"), r, label);
    if resp.hovered() && !on {
        ui.painter().rect_filled(r, 3.0, t.hover);
    }
    ui.painter().galley(r.center() - galley.size() / 2.0, galley, colour);
    if on {
        ui.painter().rect_filled(Rect::from_min_max(pos2(r.min.x + 8.0, r.max.y - 2.0), pos2(r.max.x - 8.0, r.max.y)), 1.0, t.accent);
    }
    (r, resp.clicked())
}

/// What one tile of the grid stands for.
#[derive(Clone)]
enum Tile {
    Item(HostItem),
    Element(HostElement),
}

impl Tile {
    fn id(&self) -> &str {
        match self {
            Tile::Item(i) => &i.id,
            Tile::Element(e) => &e.id,
        }
    }
    fn title(&self) -> &str {
        match self {
            Tile::Item(i) => &i.title,
            Tile::Element(e) => &e.name,
        }
    }
}

/// A name to sort by: case aside, and "Take 2" before "Take 10".
fn name_key(name: &str) -> String {
    let mut key = String::new();
    let mut digits = String::new();
    let flush = |digits: &mut String, key: &mut String| {
        if !digits.is_empty() {
            key.push_str(&format!("{:0>12}", digits.trim_start_matches('0')));
            digits.clear();
        }
    };
    for c in name.to_lowercase().chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            flush(&mut digits, &mut key);
            key.push(c);
        }
    }
    flush(&mut digits, &mut key);
    key
}

/// Puts tiles that are newest first in the chosen order.
fn sort_tiles(tiles: &mut [Tile], sort: Sort) {
    match sort {
        Sort::Newest => {}
        Sort::Oldest => tiles.reverse(),
        Sort::Name => tiles.sort_by_cached_key(|t| name_key(t.title())),
    }
}

/// The shortest and longest the refresh icon turns, in seconds: long enough to be seen, and not for ever when the
/// page never answers.
const TURN_MIN: f64 = 0.6;
const TURN_MAX: f64 = 15.0;

/// Whether the refresh icon still turns `passed` seconds after the click.
fn turning(passed: f64, answered: bool) -> bool {
    passed < TURN_MIN || (!answered && passed < TURN_MAX)
}

/// Asks the page for the lists again, and for the pictures it had none of. The icon (a circle with an arrow head)
/// turns until they are here; what is on show stays meanwhile.
fn refresh_button(app: &mut FilmcraftApp, ui: &egui::Ui, r: Rect) {
    let t = app.tokens;
    let label = tl!("Refresh");
    let resp = ui.interact(r, egui::Id::unique("genuju-refresh"), Sense::click()).on_hover_text(label);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    app.auto.add("genuju.refresh", r, "Refresh");
    if resp.hovered() {
        ui.painter().rect_filled(r, 3.0, t.hover);
    }
    let now = ui.input(|i| i.time);
    let passed = with(|s| {
        if s.refreshing.is_some_and(|at| !turning(now - at, s.refreshed)) {
            s.refreshing = None;
        }
        s.refreshing.map(|at| now - at)
    });
    let turn = passed.map_or(0.0, |p| (p * std::f64::consts::TAU / 0.9) as f32);
    let (c, radius) = (r.center(), 4.6);
    let at = |angle: f32, distance: f32| c + vec2(angle.cos(), angle.sin()) * distance;
    let (from, to) = (turn - 0.2, turn + 4.9);
    let arc: Vec<Pos2> = (0..=24).map(|i| at(from + (to - from) * i as f32 / 24.0, radius)).collect();
    ui.painter().add(egui::Shape::line(arc, egui::Stroke::new(1.25, t.icon)));
    let head = vec![at(to - 0.05, radius - 2.6), at(to - 0.05, radius + 2.6), at(to + 0.75, radius)];
    ui.painter().add(egui::Shape::convex_polygon(head, t.icon, egui::Stroke::NONE));
    if passed.is_some() {
        ui.ctx().request_repaint();
    } else if resp.clicked() {
        with(|s| {
            s.refreshing = Some(now);
            s.refreshed = false;
            s.thumbs.retain(|_, t| !matches!(t, Thumb::None));
            s.requests.push(Request::Reload);
        });
        ui.ctx().request_repaint();
    }
}

/// Height of the lines about the open project, and the least a panel has to be to have them.
const HOME: f32 = 42.0;
const HOME_FROM: f32 = 190.0;

/// Where the open project is and where its clips are, with a button for the ones that are only here.
fn home_bar(app: &mut FilmcraftApp, ui: &mut egui::Ui, bar: Rect) {
    let t = app.tokens;
    let line =
        if desktop() { Some(crate::host_projects::home_line(app)) } else { with(|s| s.home.clone()).filter(|h| app.session.path.as_deref() == Some(&*h.path)) }
            .unwrap_or_default();
    let title = match (line.title.is_empty(), app.session.path.is_some()) {
        (false, _) => line.title.as_str(),
        (true, true) => tl!("On this computer"),
        (true, false) => tl!("Not saved yet"),
    };
    ui.painter().hline(bar.x_range(), bar.min.y, egui::Stroke::new(1.0, t.separator));
    let b = Rect::from_min_size(pos2(bar.max.x - 74.0, bar.min.y + 9.0), vec2(66.0, 24.0));
    let right = if line.upload { b.min.x - 8.0 } else { bar.max.x - 8.0 };
    for (id, text, y, size, colour) in [("genuju.home", title, 5.0, 12.0, t.text), ("genuju.home.clips", line.clips.as_str(), 22.0, 11.5, t.text_dim)] {
        if text.is_empty() {
            continue;
        }
        let r = Rect::from_min_max(pos2(bar.min.x + 10.0, bar.min.y + y), pos2(right.max(bar.min.x + 40.0), bar.min.y + y + 16.0));
        // Cut short, it shows whole when the pointer rests on it.
        let label = egui::Label::new(egui::RichText::new(text).size(size).color(colour)).truncate().halign(egui::Align::LEFT);
        ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(id)).add(label);
        app.auto.add(id, r, text);
    }
    if line.upload {
        let resp = ui.put(b, egui::Button::new(tl!("Upload"))).on_hover_text(tl!("Puts the clips in your Assets, so the project opens complete anywhere"));
        app.auto.add("genuju.home.upload", b, "Upload");
        if resp.clicked() {
            if desktop() { crate::host_projects::upload_clips(app) } else { with(|s| s.requests.push(Request::UploadClips)) }
        }
    }
    // "2 minutes ago" goes on.
    ui.ctx().request_repaint_after(std::time::Duration::from_secs(30));
}

/// Height of the footer, as the Project panel's.
const FOOTER: f32 = 32.0;

/// List or icons, the size slider, Sort and Refresh, laid out as the Project panel's footer.
fn footer(app: &mut FilmcraftApp, ui: &mut egui::Ui, bar: Rect) {
    let t = app.tokens;
    let before = with(|s| s.look);
    let mut look = before;
    let mut x = bar.min.x + 6.0;
    for (icon, list, tip) in [(Icon::ListView, true, tl!("List View")), (Icon::IconView, false, tl!("Icon View"))] {
        let r = Rect::from_min_size(pos2(x, bar.min.y + 5.0), vec2(26.0, 22.0));
        let resp = ui.interact(r, egui::Id::unique(("genuju-view", list)), Sense::click()).on_hover_text(tip);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, before.list == list, tip));
        app.auto.add(if list { "genuju.view.list" } else { "genuju.view.icons" }, r, tip);
        if before.list == list {
            ui.painter().rect_filled(r, 4.0, t.pressed);
        } else if resp.hovered() {
            ui.painter().rect_filled(r, 4.0, t.hover);
        }
        icons::paint(ui.painter(), r.shrink(5.0), icon, if before.list == list { t.icon_active } else { t.icon });
        if resp.clicked() {
            look.list = list;
        }
        x += 28.0;
    }
    let sr = Rect::from_min_size(pos2(x + 8.0, bar.min.y + 8.0), vec2((bar.width() - 148.0).clamp(40.0, 120.0), 16.0));
    let mut sui = ui.new_child(egui::UiBuilder::new().max_rect(sr).id_salt("genuju-size"));
    let slider = crate::widgets::accessible_name(sui.put(sr, egui::Slider::new(&mut look.size, SIZES).show_value(false)), tl!("Zoom"));
    app.auto.add("genuju.size", sr, "Zoom");
    let escaped = crate::framework::escape_cancels_drag(ui.ctx(), &slider, egui::Id::unique("genuju-size-before"), before.size, &mut look.size);
    let r = Rect::from_min_size(pos2(sr.max.x + 6.0, bar.min.y + 5.0), vec2(24.0, 22.0));
    let resp = ui.interact(r, egui::Id::unique("genuju-sort"), Sense::click()).on_hover_text(tl!("Sort"));
    app.auto.add("genuju.sort", r, "Sort");
    if resp.hovered() {
        ui.painter().rect_filled(r, 3.0, t.hover);
    }
    icons::paint(ui.painter(), r.shrink(5.0), Icon::SortIcons, t.icon);
    egui::Popup::menu(&resp).show(|ui| {
        for sort in Sort::ALL {
            let row = ui.selectable_label(before.sort == sort, sort.label());
            app.auto.add(&format!("genuju.sort.{}", sort.key()), row.rect, sort.label());
            if row.clicked() {
                look.sort = sort;
                ui.close();
            }
        }
    });
    refresh_button(app, ui, Rect::from_min_size(pos2(r.max.x + 2.0, r.min.y), vec2(24.0, 22.0)));
    // Told to the page once a drag of the slider is over, not on every step of it.
    let settled = !escaped && (slider.drag_stopped() || (look != before && !slider.dragged()));
    with(|s| {
        s.look = look;
        if settled {
            s.requests.push(Request::Look(look));
        }
    });
}

/// The GenUju panel: Assets and Elements, a search field, the files as icons or a list, and the footer.
pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let t = app.tokens;
    if !hosted() {
        crate::dock::placeholder(ui, rect, &t, tl!("Your GenUju files show here when FilmCraft runs inside GenUju"));
        return;
    }
    let (shelf, open, mut query, feed) = with(|s| (s.shelf, s.open_element.clone(), s.query.clone(), s.feed));
    let top = rect.min + vec2(6.0, 4.0);
    let (a, to_assets) = tab(app, ui, top, "assets", tl!("Assets"), shelf == Shelf::Assets);
    let (e, to_elements) = tab(app, ui, pos2(a.max.x + 2.0, top.y), "elements", tl!("Elements"), shelf == Shelf::Elements);
    if to_assets || to_elements {
        with(|s| {
            s.shelf = if to_assets { Shelf::Assets } else { Shelf::Elements };
            s.open_element = None;
            s.selection.clear();
        });
    }
    let field = Rect::from_min_max(pos2(e.max.x + 10.0, top.y + 1.0), pos2((rect.max.x - 8.0).max(e.max.x + 70.0), top.y + 23.0));
    {
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(field).id_salt("genuju-search"));
        let resp = crate::widgets::search_field(&mut c, &mut query, tl!("Search"), field.width(), &t);
        app.auto.add("genuju.search", field, "Search");
        if resp.changed() {
            with(|s| s.query.clone_from(&query));
        }
    }
    let mut y = top.y + 30.0;
    let needle = query.trim().to_lowercase();
    let hit = |s: &str| needle.is_empty() || s.to_lowercase().contains(&needle);

    // ---- what to list
    let look = with(|s| s.look);
    let (mut tiles, empty): (Vec<Tile>, &str) = with(|s| match (shelf, &open) {
        (Shelf::Assets, _) => {
            (s.assets.iter().filter(|i| hit(&i.title)).cloned().map(Tile::Item).collect(), tl!("No videos, pictures or sounds in your Assets yet."))
        }
        (Shelf::Elements, Some(id)) => {
            let mut items = s.elements.iter().find(|e| e.id == *id).map(|e| e.items.clone()).unwrap_or_default();
            // An Element keeps its files in an order of its own; Assets knows which is newer.
            let age: HashMap<&str, usize> = s.assets.iter().enumerate().map(|(i, a)| (a.id.as_str(), i)).collect();
            items.sort_by_key(|i| age.get(i.id.as_str()).copied().unwrap_or(usize::MAX));
            (items.into_iter().filter(|i| hit(&i.title)).map(Tile::Item).collect(), tl!("This Element has no files yet."))
        }
        (Shelf::Elements, None) => (s.elements.iter().filter(|e| hit(&e.name)).cloned().map(Tile::Element).collect(), tl!("You have no Elements yet.")),
    });
    sort_tiles(&mut tiles, look.sort);
    footer(app, ui, Rect::from_min_max(pos2(rect.min.x, rect.max.y - FOOTER), rect.max));
    let mut end = rect.max.y - FOOTER;
    if rect.height() >= HOME_FROM {
        home_bar(app, ui, Rect::from_min_max(pos2(rect.min.x, end - HOME), pos2(rect.max.x, end)));
        end -= HOME;
    }

    // ---- an open Element: the way back and its name
    if let Some(id) = &open
        && shelf == Shelf::Elements
    {
        let name = with(|s| s.elements.iter().find(|e| e.id == *id).map(|e| e.name.clone())).unwrap_or_default();
        let r = Rect::from_min_size(pos2(rect.min.x + 6.0, y), vec2(24.0, 22.0));
        let resp = ui.interact(r, egui::Id::unique("genuju-back"), Sense::click()).on_hover_text(tl!("All Elements"));
        app.auto.add("genuju.back", r, "All Elements");
        if resp.hovered() {
            ui.painter().rect_filled(r, 3.0, t.hover);
        }
        icons::paint(ui.painter(), r.shrink(5.0), Icon::ChevronLeft, t.icon);
        ui.painter().with_clip_rect(rect).text(pos2(r.max.x + 6.0, r.center().y), Align2::LEFT_CENTER, &name, Tokens::semibold(12.0), t.text);
        if resp.clicked() {
            with(|s| {
                s.open_element = None;
                s.selection.clear();
            });
        }
        y += 26.0;
    }

    let body = Rect::from_min_max(pos2(rect.min.x + 6.0, y), pos2(rect.max.x - 2.0, end));
    if tiles.is_empty() {
        let text = match feed {
            Feed::Loading => tl!("Loading…"),
            Feed::Failed => tl!("Your files could not be loaded."),
            Feed::Away => tl!("Open GenUju and sign in to see your files here."),
            Feed::Ready if !needle.is_empty() => tl!("Nothing matches."),
            Feed::Ready => empty,
        };
        let galley = ui.painter().layout(text.to_owned(), Tokens::ui(12.0), t.text_dim, (body.width() - 24.0).max(40.0));
        let at = pos2(body.center().x - galley.size().x / 2.0, body.min.y + (body.height() * 0.35).min(80.0));
        let below = at.y + galley.size().y + 10.0;
        ui.painter().with_clip_rect(body).galley(at, galley, t.text_dim);
        if feed == Feed::Failed {
            let b = Rect::from_center_size(pos2(body.center().x, below + 12.0), vec2(90.0, 24.0));
            let resp = ui.put(b, egui::Button::new(tl!("Try again")));
            app.auto.add("genuju.reload", b, "Try again");
            if resp.clicked() {
                with(|s| {
                    s.feed = Feed::Loading;
                    s.requests.push(Request::Reload);
                });
            }
        }
        return;
    }
    grid(app, ui, body, &tiles, look);
}

/// Height of a tile's name line.
const NAME: f32 = 18.0;

/// The tiles as icons or as a list, only the rows in sight drawn.
fn grid(app: &mut FilmcraftApp, ui: &mut egui::Ui, body: Rect, tiles: &[Tile], look: Look) {
    const GAP: f32 = 8.0;
    let width = (body.width() - 12.0).max(60.0);
    let w = if look.list { width } else { look.size.round().min(width) };
    let columns = if look.list { 1 } else { ((width + GAP) / (w + GAP)).floor().max(1.0) as usize };
    let th = (w * 9.0 / 16.0).floor();
    let line = list_row(look.size);
    let (h, row) = if look.list { (line, line) } else { (th + NAME, th + NAME + GAP) };
    let rows = tiles.len().div_ceil(columns);
    let mut asked = Vec::new();
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("genuju-grid"));
    egui::ScrollArea::vertical().id_salt(("genuju-grid", look.list)).auto_shrink([false, false]).show_viewport(&mut c, |ui, view| {
        let (all, _) = ui.allocate_exact_size(vec2(width, rows as f32 * row), Sense::hover());
        let first = (view.min.y / row).floor().max(0.0) as usize;
        let last = ((view.max.y / row).ceil().max(0.0) as usize).min(rows);
        for (i, tile) in tiles.iter().enumerate().skip(first * columns).take(last.saturating_sub(first) * columns) {
            let at = all.min + vec2((i % columns) as f32 * (w + GAP), (i / columns) as f32 * row);
            let r = Rect::from_min_size(at, vec2(w, h));
            if look.list {
                draw_row(app, ui, r, tile, &mut asked);
            } else {
                draw_tile(app, ui, r, tile, &mut asked);
            }
            interactions(app, ui, r, tile, tiles, look.list);
        }
    });
    if !asked.is_empty() {
        with(|s| {
            for id in &asked {
                s.thumbs.insert(id.clone(), Thumb::Asked);
            }
            s.requests.push(Request::Thumbs(asked));
        });
    }
}

/// Height of a list row for the size slider.
fn list_row(size: f32) -> f32 {
    (size * 0.25).round().max(22.0)
}

/// An asset's picture filling `r` (cropped), or its kind's icon.
fn picture(app: &FilmcraftApp, ui: &egui::Ui, r: Rect, item: &HostItem, asked: &mut Vec<String>) {
    let t = app.tokens;
    ui.painter().rect_filled(r, 3.0, t.field_bg);
    let texture = with(|s| {
        s.clock += 1;
        let now = s.clock;
        match s.thumbs.get_mut(&item.id) {
            Some(Thumb::Texture(tex, at)) => {
                *at = now;
                Some((tex.id(), tex.size_vec2()))
            }
            Some(_) => None,
            None => {
                asked.push(item.id.clone());
                None
            }
        }
    });
    if let Some((id, size)) = texture {
        let (have, want) = (size.x / size.y.max(1.0), r.width() / r.height().max(1.0));
        let (u, v) = if have > want { (want / have, 1.0) } else { (1.0, have / want) };
        egui::Image::from_texture(egui::load::SizedTexture::new(id, r.size()))
            .uv(Rect::from_center_size(pos2(0.5, 0.5), vec2(u, v)))
            .corner_radius(CornerRadius::same(3))
            .paint_at(ui, r);
    } else {
        let side = (r.height() * 0.4).min(28.0);
        icons::paint(ui.painter(), Rect::from_center_size(r.center(), vec2(side, side)), item.kind.icon(), t.text_faint);
    }
}

/// `1:05`, `1:02:03`.
fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// How far a tile's files are, when some are on their way, or why one isn't here.
enum Coming {
    No,
    Loading(f32),
    Failed(String),
}

fn coming(ids: &[&str]) -> Coming {
    let (mut sum, mut busy, mut failed) = (0.0, 0usize, None);
    with(|s| {
        for id in ids {
            match s.files.get(*id) {
                Some(File::Loading(f)) => {
                    sum += f;
                    busy += 1;
                }
                Some(File::Failed(why)) => failed = Some(why.clone()),
                _ => {}
            }
        }
    });
    match failed {
        _ if busy > 0 => Coming::Loading((sum + (ids.len() - busy) as f32) / ids.len().max(1) as f32),
        Some(why) => Coming::Failed(why),
        None => Coming::No,
    }
}

/// The bar over a picture whose file is on its way.
fn loading_bar(ui: &egui::Ui, pic: Rect, done: f32) {
    ui.painter().rect_filled(pic, 3.0, Color32::from_black_alpha(120));
    let inset = (pic.width() * 0.08).min(8.0);
    let bar = Rect::from_min_max(pos2(pic.min.x + inset, pic.center().y - 2.0), pos2(pic.max.x - inset, pic.center().y + 2.0));
    ui.painter().rect_filled(bar, 2.0, Color32::from_white_alpha(60));
    ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * done, bar.height())), 2.0, Color32::WHITE);
}

/// One line of the list: the picture, the whole name as far as there is room, and the length or the number of files.
fn draw_row(app: &mut FilmcraftApp, ui: &egui::Ui, r: Rect, tile: &Tile, asked: &mut Vec<String>) {
    let t = app.tokens;
    let selected = with(|s| s.selection.iter().any(|x| x == tile.id()));
    if selected {
        ui.painter().rect_filled(r, 3.0, t.accent.gamma_multiply(0.45));
    } else if ui.rect_contains_pointer(r) {
        ui.painter().rect_filled(r, 3.0, t.hover);
    }
    let h = r.height() - 4.0;
    let pic = Rect::from_min_size(r.min + vec2(4.0, 2.0), vec2((h * 16.0 / 9.0).round(), h));
    let (ids, mut end): (Vec<&str>, String) = match tile {
        Tile::Item(i) => {
            picture(app, ui, pic, i, asked);
            (vec![&i.id], i.seconds.map(clock).unwrap_or_default())
        }
        Tile::Element(e) => {
            match e.items.first() {
                Some(i) => picture(app, ui, pic, i, asked),
                None => icons::paint(ui.painter(), Rect::from_center_size(pic.center(), vec2(14.0, 14.0)), Icon::Folder, t.text_faint),
            }
            let n = e.items.len();
            (e.items.iter().map(|i| i.id.as_str()).collect(), if n == 1 { tl!("1 file").into() } else { tlf!("{n} files", n) })
        }
    };
    match coming(&ids) {
        Coming::Loading(done) => {
            loading_bar(ui, pic, done);
            app.auto.add(&format!("genuju.loading.{}", tile.id()), pic, "Loading");
        }
        Coming::Failed(why) => {
            end = why;
            app.auto.add(&format!("genuju.failed.{}", tile.id()), r, "Failed");
        }
        Coming::No => {}
    }
    let line = |text: &str, width: f32, colour: Color32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), Tokens::ui(12.0), colour);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
        ui.painter().layout_job(job)
    };
    let end = line(&end, r.width() * 0.4, t.text_dim);
    let x = r.max.x - 6.0 - end.size().x;
    ui.painter().galley(pos2(x, r.center().y - end.size().y / 2.0), end, t.text_dim);
    let name = line(tile.title(), x - 12.0 - (pic.max.x + 8.0), t.text);
    ui.painter().galley(pos2(pic.max.x + 8.0, r.center().y - name.size().y / 2.0), name, t.text);
    app.auto.add(&format!("genuju.item.{}", tile.id()), r.intersect(ui.clip_rect()), tile.title());
}

fn draw_tile(app: &mut FilmcraftApp, ui: &egui::Ui, r: Rect, tile: &Tile, asked: &mut Vec<String>) {
    let t = app.tokens;
    let pic = Rect::from_min_max(r.min, pos2(r.max.x, r.max.y - NAME));
    let badge = |text: &str| {
        let g = ui.painter().layout_no_wrap(text.to_owned(), Tokens::ui(10.0), Color32::WHITE);
        let b = Rect::from_min_max(pic.max - g.size() - vec2(11.0, 7.0), pic.max - vec2(3.0, 3.0));
        ui.painter().rect_filled(b, 3.0, Color32::from_black_alpha(190));
        ui.painter().galley(b.min + vec2(4.0, 2.0), g, Color32::WHITE);
    };
    let ids: Vec<&str> = match tile {
        Tile::Item(i) => {
            picture(app, ui, pic, i, asked);
            if let Some(s) = i.seconds {
                badge(&clock(s));
            }
            vec![&i.id]
        }
        Tile::Element(e) => {
            // Up to four of its files, as a small board.
            let n = e.items.len().min(4);
            if n == 0 {
                ui.painter().rect_filled(pic, 3.0, t.field_bg);
                icons::paint(ui.painter(), Rect::from_center_size(pic.center(), vec2(24.0, 24.0)), Icon::Folder, t.text_faint);
            }
            let columns = if n > 1 { 2 } else { 1 };
            let lines = if n > 2 { 2 } else { 1 };
            let cell = vec2((pic.width() - 2.0 * (columns - 1) as f32) / columns as f32, (pic.height() - 2.0 * (lines - 1) as f32) / lines as f32);
            for (k, i) in e.items.iter().take(n).enumerate() {
                let at = pic.min + vec2((k % columns) as f32 * (cell.x + 2.0), (k / columns) as f32 * (cell.y + 2.0));
                picture(app, ui, Rect::from_min_size(at, cell), i, asked);
            }
            badge(&e.items.len().to_string());
            e.items.iter().map(|i| i.id.as_str()).collect()
        }
    };
    // ---- the file on its way, or why it isn't
    let state = coming(&ids);
    if let Coming::Loading(done) = state {
        loading_bar(ui, pic, done);
        app.auto.add(&format!("genuju.loading.{}", tile.id()), pic, "Loading");
    } else if let Coming::Failed(why) = state {
        ui.painter().rect_filled(pic, 3.0, Color32::from_black_alpha(190));
        let g = ui.painter().layout(why, Tokens::ui(10.5), Color32::WHITE, pic.width() - 10.0);
        ui.painter().with_clip_rect(pic.intersect(ui.clip_rect())).galley(pic.center() - g.size() / 2.0, g, Color32::WHITE);
        app.auto.add(&format!("genuju.failed.{}", tile.id()), pic, "Failed");
    }
    // ---- its name, one line
    let mut name = egui::text::LayoutJob::simple_singleline(tile.title().to_owned(), Tokens::ui(11.0), t.text);
    name.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - 4.0);
    let galley = ui.painter().layout_job(name);
    ui.painter().galley(pos2(r.min.x + 2.0, pic.max.y + 3.0), galley, t.text);
    if with(|s| s.selection.iter().any(|x| x == tile.id())) {
        ui.painter().rect_stroke(pic, 3.0, Stroke::new(2.0, t.accent), StrokeKind::Inside);
    }
    app.auto.add(&format!("genuju.item.{}", tile.id()), r.intersect(ui.clip_rect()), tile.title());
}

/// What a tile's drag or menu takes: the selection when the tile is in it. Each entry is an Element with its files,
/// or the loose files together.
fn picked(tile: &Tile, selection: &[String], tiles: &[Tile]) -> Vec<(Vec<String>, Option<String>)> {
    let chosen: Vec<&Tile> =
        if selection.iter().any(|s| s == tile.id()) { tiles.iter().filter(|x| selection.iter().any(|s| s == x.id())).collect() } else { vec![tile] };
    let mut files = Vec::new();
    let mut out: Vec<(Vec<String>, Option<String>)> = Vec::new();
    for c in chosen {
        match c {
            Tile::Item(i) => files.push(i.id.clone()),
            Tile::Element(e) => out.push((e.items.iter().map(|i| i.id.clone()).collect(), Some(e.name.clone()))),
        }
    }
    if !files.is_empty() {
        out.push((files, None));
    }
    out.retain(|(ids, _)| !ids.is_empty());
    out
}

fn interactions(app: &mut FilmcraftApp, ui: &egui::Ui, r: Rect, tile: &Tile, tiles: &[Tile], list: bool) {
    let resp = ui.interact(r, egui::Id::unique(("genuju-tile", tile.id())), Sense::click_and_drag());
    let selected = with(|s| s.selection.iter().any(|x| x == tile.id()));
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, tile.title()));
    if resp.hovered() && !selected && !list {
        let pic = Rect::from_min_max(r.min, pos2(r.max.x, r.max.y - NAME));
        ui.painter().rect_stroke(pic, 3.0, Stroke::new(1.0, app.tokens.text_dim), StrokeKind::Inside);
    }
    if resp.clicked() || (resp.secondary_clicked() && !selected) {
        let mods = crate::panels::project_views::click_modifiers(ui);
        with(|s| s.selection = select(&s.selection, tile.id(), tiles, mods.command, mods.shift));
    }
    if resp.double_clicked() {
        match tile {
            Tile::Item(i) => add(app, vec![i.id.clone()], None),
            Tile::Element(e) => with(|s| {
                s.open_element = Some(e.id.clone());
                s.selection.clear();
            }),
        }
    }
    if resp.drag_started_by(egui::PointerButton::Primary) {
        let picks = picked(tile, &with(|s| s.selection.clone()), tiles);
        // One drag carries files, or one whole Element; several Elements together come as their files.
        let element = if let [(_, Some(name))] = picks.as_slice() { Some(name.clone()) } else { None };
        let mut ids: Vec<String> = Vec::new();
        for id in picks.into_iter().flat_map(|(ids, _)| ids) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if !ids.is_empty() {
            let label = match (&element, ids.len()) {
                (Some(name), n) => format!("{name} · {n}"),
                (None, 1) => tile.title().to_owned(),
                (None, n) => tlf!("{n} files", n),
            };
            fetch(app, &ids);
            let pos = ui.ctx().pointer_latest_pos().unwrap_or_default();
            with(|s| s.drag = Some(Drag { ids, element, label, pos, tab: None }));
        }
    }
    let resp = resp.on_hover_text(tile.title());
    resp.context_menu(|ui| {
        if let Tile::Element(e) = tile
            && ui.button(tl!("Open")).clicked()
        {
            with(|s| {
                s.open_element = Some(e.id.clone());
                s.selection.clear();
            });
            ui.close();
        }
        let b = ui.button(tl!("Add to project"));
        app.auto.add("genuju.menu.add", b.rect, "Add to project");
        if b.clicked() {
            for (ids, element) in picked(tile, &with(|s| s.selection.clone()), tiles) {
                add(app, ids, element);
            }
            ui.close();
        }
    });
}

/// The selection after a click: plain takes one, Ctrl/Cmd adds or removes one, Shift takes the run from the first.
fn select(now: &[String], id: &str, tiles: &[Tile], command: bool, shift: bool) -> Vec<String> {
    if command {
        let mut v = now.to_vec();
        match v.iter().position(|x| x == id) {
            Some(i) => {
                v.remove(i);
            }
            None => v.push(id.to_owned()),
        }
        return v;
    }
    let at = |id: &str| tiles.iter().position(|x| x.id() == id);
    if shift && let (Some(a), Some(b)) = (now.first().and_then(|f| at(f)), at(id)) {
        let mut v: Vec<String> = tiles[a.min(b)..=a.max(b)].iter().map(|x| x.id().to_owned()).collect();
        // The run keeps its first click in front, so the next Shift-click starts from it again.
        if b < a {
            v.reverse();
        }
        return v;
    }
    vec![id.to_owned()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> HostItem {
        HostItem { id: id.into(), title: id.to_uppercase(), kind: Kind::Image, seconds: None }
    }

    #[test]
    fn a_path_names_its_asset_whatever_the_title_holds() {
        let path = asset_path("abc123", "a/b\\c.mp4");
        assert_eq!(asset_of(&path), Some("abc123"));
        assert_eq!(path.matches('/').count(), 3, "the title can't add folders: {path}");
        assert_eq!(asset_of("/files/abc123/x.mp4"), None);
        assert_eq!(asset_of("/genuju//x.mp4"), None);
    }

    #[test]
    fn a_file_on_the_computer_is_known_however_its_path_is_written() {
        set_place(r"D:\GenUju\clips\Beach day.mp4", "v1");
        assert!(is_asset(r"D:\GenUju\clips\Beach day.mp4", "v1"));
        assert!(!is_asset(r"D:\GenUju\clips\Beach day.mp4", "v2"));
        assert!(!is_asset(r"D:\GenUju\clips\Beach.mp4", "v1"));
        if cfg!(windows) {
            assert!(is_asset(r"\\?\d:\GenUju/clips\Beach day.mp4", "v1"));
        }
    }

    #[test]
    fn when_genuju_closes_the_panel_empties_and_jobs_stop_waiting() {
        let mut app = FilmcraftApp::new(filmcraft_engine::Session::default());
        set_library(Feed::Ready, vec![item("a")], Vec::new());
        add(&app, vec!["a".into()], None);
        assert_eq!(take_requests(), [Request::Fetch("a".into())]);
        let job = with(|s| s.jobs.pop()).unwrap();
        assert!(!run(&mut app, &job));
        clear_host();
        assert!(run(&mut app, &job));
        assert!(with(|s| s.assets.is_empty() && s.feed == Feed::Away));
    }

    #[test]
    fn tiles_sort_by_age_or_by_name_as_people_read_it() {
        let named = |names: &[&str]| -> Vec<Tile> { names.iter().map(|n| Tile::Item(HostItem { title: (*n).into(), ..item(n) })).collect() };
        let titles = |tiles: &[Tile]| tiles.iter().map(|t| t.title().to_owned()).collect::<Vec<_>>();
        let sent = ["take 10", "Beach", "Take 2", "apple"];
        let sorted = |sort| {
            let mut tiles = named(&sent);
            sort_tiles(&mut tiles, sort);
            titles(&tiles)
        };
        assert_eq!(sorted(Sort::Newest), sent);
        assert_eq!(sorted(Sort::Oldest), ["apple", "Take 2", "Beach", "take 10"]);
        assert_eq!(sorted(Sort::Name), ["apple", "Beach", "Take 2", "take 10"]);
        assert!(Sort::ALL.iter().all(|s| Sort::from_key(s.key()) == Some(*s)));
    }

    #[test]
    fn the_refresh_icon_turns_until_the_page_answers_but_is_always_seen() {
        assert!(turning(0.1, true));
        assert!(!turning(1.0, true));
        assert!(turning(1.0, false));
        assert!(!turning(16.0, false));
    }

    #[test]
    fn a_kept_size_out_of_range_is_brought_back_in() {
        set_look(Look { size: 9000.0, list: true, sort: Sort::Name });
        assert_eq!(with(|s| s.look), Look { size: 256.0, list: true, sort: Sort::Name });
    }

    #[test]
    fn clicks_select_one_several_or_a_run() {
        let tiles: Vec<Tile> = ["a", "b", "c", "d"].map(|i| Tile::Item(item(i))).to_vec();
        let one = select(&[], "b", &tiles, false, false);
        assert_eq!(one, ["b"]);
        let run = select(&one, "d", &tiles, false, true);
        assert_eq!(run, ["b", "c", "d"]);
        assert_eq!(select(&run, "a", &tiles, false, true), ["b", "a"], "a run starts from the first click");
        assert_eq!(select(&one, "d", &tiles, true, false), ["b", "d"]);
        assert!(select(&one, "b", &tiles, true, false).is_empty());
    }

    #[test]
    fn a_tile_in_the_selection_takes_all_of_it() {
        let cast = HostElement { id: "e".into(), name: "Mira".into(), items: vec![item("x"), item("y")] };
        let tiles = vec![Tile::Item(item("a")), Tile::Item(item("b")), Tile::Element(cast)];
        let sel = ["a".to_string(), "b".to_string()];
        assert_eq!(picked(&tiles[0], &sel, &tiles), [(vec!["a".to_string(), "b".to_string()], None)]);
        assert_eq!(picked(&tiles[2], &sel, &tiles), [(vec!["x".to_string(), "y".to_string()], Some("Mira".to_string()))]);
    }

    #[test]
    fn a_job_waits_for_its_files_and_goes_on_without_one_that_failed() {
        let mut app = FilmcraftApp::new(filmcraft_engine::Session::default());
        with(|s| s.files.insert("slow".into(), File::Loading(0.5)));
        let j = job(&app, vec!["slow".into()], None);
        assert!(!run(&mut app, &j), "still coming");
        file_failed("slow", "no".into());
        assert!(run(&mut app, &j), "nothing left to wait for");
    }

    #[test]
    fn an_element_makes_one_bin_in_one_undo_step() {
        let dir = std::env::temp_dir().join(format!("genuju-host-extras-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = FilmcraftApp::new(filmcraft_engine::Session::default());
        let before = app.session.project.items.len();
        for id in ["p1", "p2"] {
            // A WAV is the easiest media to write by hand: 44 bytes of header.
            let path = dir.join(format!("{id}.wav"));
            std::fs::write(&path, wav()).unwrap();
            file_ready(id, path.to_string_lossy().into_owned());
        }
        let whole = job(&app, vec!["p1".into(), "p2".into()], Some("Mira".into()));
        assert!(run(&mut app, &whole));
        assert_eq!(app.session.project.items.len(), before + 2, "{}", app.ui.status);
        let bins = |app: &FilmcraftApp| app.session.project.root.children.iter().filter(|c| matches!(c, BinEntry::Bin(b) if b.name == "Mira")).count();
        assert_eq!(bins(&app), 1);
        app.session.execute("edit.undo", json!({})).unwrap();
        assert_eq!((app.session.project.items.len(), bins(&app)), (before, 0));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A tenth of a second of silence: 8 kHz, 16-bit, mono.
    fn wav() -> Vec<u8> {
        let data = vec![0u8; 1600];
        let mut v = Vec::new();
        v.extend(b"RIFF");
        v.extend((36 + data.len() as u32).to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16u32.to_le_bytes());
        v.extend(1u16.to_le_bytes());
        v.extend(1u16.to_le_bytes());
        v.extend(8000u32.to_le_bytes());
        v.extend(16000u32.to_le_bytes());
        v.extend(2u16.to_le_bytes());
        v.extend(16u16.to_le_bytes());
        v.extend(b"data");
        v.extend((data.len() as u32).to_le_bytes());
        v.extend(data);
        v
    }

    #[test]
    fn a_drag_finds_the_panels_while_only_the_header_of_this_frame_is_drawn() {
        let mut app = FilmcraftApp::new(filmcraft_engine::Session::default());
        let at = |x: f32| Rect::from_min_size(pos2(x, 0.0), vec2(100.0, 100.0));
        app.auto.add("panel.Timeline", at(0.0), "Timeline");
        app.auto.add("panel.Project", at(200.0), "Project");
        app.auto.add("project.grid.bin.7", at(250.0), "Takes");
        app.auto.add("panel.tab.Source", at(400.0), "Source");
        app.auto.begin_frame();
        app.auto.add("header.home", at(900.0), "Home");
        assert!(matches!(over(&app, pos2(50.0, 50.0)), Over::Timeline(_)));
        assert!(matches!(over(&app, pos2(210.0, 50.0)), Over::Bin(_, None)));
        assert!(matches!(over(&app, pos2(260.0, 50.0)), Over::Bin(_, Some(7))));
        assert!(matches!(over(&app, pos2(450.0, 50.0)), Over::Tab(_, crate::dock::PanelKind::Source)));
        assert!(matches!(over(&app, pos2(150.0, 50.0)), Over::Nothing));
    }
}
