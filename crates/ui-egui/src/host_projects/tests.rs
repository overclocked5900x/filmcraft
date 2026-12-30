use filmcraft_engine::Session;

use super::*;

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("genuju-projects-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A silent WAV.
fn wav(path: &Path) {
    let data = vec![0u8; 9600];
    let mut b = b"RIFF".to_vec();
    b.extend(36u32.saturating_add(data.len() as u32).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend([1, 0, 1, 0]);
    b.extend(48_000u32.to_le_bytes());
    b.extend(96_000u32.to_le_bytes());
    b.extend([2, 0, 16, 0]);
    b.extend(b"data");
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

struct Test {
    app: FilmcraftApp,
    ctx: egui::Context,
    dir: PathBuf,
}

impl Test {
    /// A program with a project of two clips, `asset.wav` (asset `a1`) and `mine.wav`, connected to GenUju.
    fn new(name: &str) -> Self {
        let dir = folder(name);
        host::set_desktop(Box::new(|_| {}));
        with(|s| *s = State::default());
        let clips = [dir.join("clips/asset.wav"), dir.join("own/mine.wav")];
        clips.iter().for_each(|c| wav(c));
        host::set_place(&clips[0].to_string_lossy(), "a1");
        let mut session = Session::default();
        session.execute("file.import", json!({"paths": clips})).unwrap();
        let mut t = Test { app: FilmcraftApp::new(session), ctx: egui::Context::default(), dir };
        t.hear(json!({"kind": "host", "projects": true}), Vec::new());
        t
    }
    /// The logic of a frame, without the drawing.
    fn frame(&mut self) {
        listen(&mut self.app, &self.ctx);
    }
    fn hear(&mut self, m: Value, data: Vec<u8>) {
        receive(m, data);
        self.frame();
    }
    fn sent(&mut self) -> (Value, Vec<u8>) {
        let mut all = take_messages();
        assert_eq!(all.len(), 1, "{:?}", all.iter().map(|m| &m.0).collect::<Vec<_>>());
        all.remove(0)
    }
    fn home_folder(&self, id: &str) -> String {
        self.dir.join("filmcraft/GenUju projects").join(id).to_string_lossy().into_owned()
    }
    /// Save As to GenUju, with the clip of this computer left here.
    fn live_on_genuju(&mut self) -> Vec<u8> {
        store(&mut self.app, Target::New { name: "Beach: day 1".into(), copy: false });
        let (m, bytes) = self.sent();
        assert_eq!((m["kind"].as_str(), m.get("id"), &m["name"]), (Some("storeProject"), None, &json!("Beach: day 1")));
        let folder = self.home_folder("p1");
        self.hear(json!({"kind": "stored", "ask": m["ask"], "id": "p1", "revision": 1, "folder": folder}), Vec::new());
        bytes
    }
    fn edit(&mut self) {
        self.app.session.execute("file.newBin", json!({"name": "More"})).unwrap();
        assert!(self.app.session.is_dirty());
    }
    fn save(&mut self) {
        self.app.session.execute("file.save", json!({})).unwrap();
        self.frame();
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_project_moves_to_genuju_with_its_clips_named_by_asset() {
    let mut t = Test::new("move");
    let bytes = t.live_on_genuju();
    let sent = filmcraft_format::decode(&bytes).unwrap().project;
    let paths = host::media_paths(&sent);
    assert_eq!(paths[1], "/genuju/a1/asset.wav");
    // The one that is only here has a name of its own there, and nothing of where it is.
    assert!(paths[0].starts_with("/files/pc-") && paths[0].ends_with("/mine.wav"), "{paths:?}");
    assert!(!t.app.session.is_dirty());
    let path = t.app.session.path.clone().unwrap();
    assert_eq!(Path::new(&path), Path::new(&t.home_folder("p1")).join("Beach  day 1.fcproj"));
    let home = Home::read(Path::new(&path)).unwrap();
    assert_eq!((home.id.as_str(), home.revision, home.name.as_str(), home.kept.len()), ("p1", 1, "Beach: day 1", 1));
    assert_eq!(home.here.values().collect::<Vec<_>>(), [&paths[0]]);
    // Films go where they are offered to Assets, not into the project's own folder.
    assert_eq!(filmcraft_engine::export_tools::default_export_dir(&t.app.session), t.dir.join("filmcraft"));
}

#[test]
fn a_save_is_unsaved_until_genuju_has_it() {
    let mut t = Test::new("save");
    t.live_on_genuju();
    t.edit();
    t.save();
    assert!(t.app.session.is_dirty(), "sent, not stored");
    let (m, _) = t.sent();
    assert_eq!((&m["id"], &m["revision"]), (&json!("p1"), &json!(1)));
    // Changed while it was on its way: that is still unsaved afterwards.
    t.edit();
    t.hear(json!({"kind": "stored", "ask": m["ask"], "id": "p1", "revision": 2}), Vec::new());
    assert!(t.app.session.is_dirty());
    t.save();
    let (m, _) = t.sent();
    assert_eq!(m["revision"], json!(2));
    t.hear(json!({"kind": "stored", "ask": m["ask"], "id": "p1", "revision": 3}), Vec::new());
    assert!(!t.app.session.is_dirty());
    t.save();
    assert!(take_messages().is_empty(), "nothing changed, nothing to send");
}

#[test]
fn a_save_that_fails_stays_unsaved_and_is_remembered() {
    let mut t = Test::new("fail");
    t.live_on_genuju();
    t.edit();
    t.save();
    let ask = t.sent().0["ask"].clone();
    t.hear(json!({"kind": "failed", "ask": ask, "error": "The connection dropped while saving."}), Vec::new());
    assert!(t.app.session.is_dirty());
    assert!(t.app.ui.status.contains("connection dropped"));
    let path = t.app.session.path.clone().unwrap();
    assert!(Home::read(Path::new(&path)).unwrap().unsent);
    // Closed and opened again from Open Recent: it still isn't on GenUju.
    t.app.session.execute("file.closeProject", json!({"force": true})).unwrap();
    t.frame();
    t.app.session.execute("file.open", json!({"path": path})).unwrap();
    t.frame();
    assert!(t.app.session.is_dirty());
    // GenUju closed: a save says so and nothing is lost.
    gone();
    t.frame();
    t.save();
    assert!(t.app.session.is_dirty() && t.app.ui.status.contains("isn't open"), "{}", t.app.ui.status);
}

#[test]
fn someone_elses_save_is_never_replaced() {
    let mut t = Test::new("newer");
    t.live_on_genuju();
    t.edit();
    t.save();
    let ask = t.sent().0["ask"].clone();
    t.hear(json!({"kind": "failed", "ask": ask, "error": "x", "newer": {"when": "2 minutes ago", "by": "Ben"}}), Vec::new());
    let Some(Showing::Newer(n)) = with(|s| s.showing.clone()) else { panic!("no box") };
    assert_eq!((n.by.as_deref(), n.name.as_str()), (Some("Ben"), "Beach: day 1 (copy)"));
    let was = t.app.session.path.clone().unwrap();
    store(&mut t.app, Target::New { name: n.name, copy: false });
    let (m, _) = t.sent();
    assert!(m.get("id").is_none());
    let folder = t.home_folder("p2");
    t.hear(json!({"kind": "stored", "ask": m["ask"], "id": "p2", "revision": 1, "folder": folder}), Vec::new());
    assert!(!t.app.session.is_dirty() && !Path::new(&was).exists());
    assert_eq!(with(|s| s.home.clone()).unwrap().id, "p2");
}

#[test]
fn a_project_opens_with_its_clips_here_and_goes_back_unchanged() {
    let mut t = Test::new("open");
    let bytes = t.live_on_genuju();
    let here = t.dir.join("clips/asset.wav").to_string_lossy().into_owned();
    let folder = t.home_folder("p9");
    // GenUju brought it; it couldn't, but the file is here all the same; it isn't here either.
    for (file, found) in [(Some(here.clone()), true), (None, true), (None, false)] {
        if !found {
            std::fs::remove_file(&here).unwrap();
        }
        assert!(open_marked(&mut t.app, "genuju:p9/4"));
        let (m, _) = t.sent();
        assert_eq!((&m["id"], &m["version"]), (&json!("p9"), &json!(4)));
        let files = json!([{"path": "/genuju/a1/asset.wav", "assetId": "a1", "file": file}]);
        t.hear(json!({"kind": "project", "ask": m["ask"], "id": "p9", "revision": 7, "name": "Old", "folder": folder, "files": files}), bytes.clone());
        // An older version isn't what GenUju has: unsaved, on top of the last save.
        assert!(t.app.session.is_dirty());
        assert_eq!(with(|s| s.home.clone()).unwrap().revision, 7);
        let paths = host::media_paths(&t.app.session.project);
        assert_eq!(paths.iter().any(|p| host::place_key(p) == host::place_key(&here)), found, "{paths:?}");
        let out = outgoing(&t.app.session.project, with(|s| s.home.clone()).as_ref(), host::asset_at);
        assert_eq!(host::media_paths(&out.project)[1], "/genuju/a1/asset.wav");
        assert_eq!(out.media, [("/genuju/a1/asset.wav".to_owned(), "a1".to_owned())]);
    }
}

#[test]
fn work_that_never_arrived_is_kept_when_the_project_is_fetched_again() {
    let mut t = Test::new("kept");
    let bytes = t.live_on_genuju();
    t.edit();
    t.save();
    let ask = t.sent().0["ask"].clone();
    t.hear(json!({"kind": "failed", "ask": ask, "error": "x"}), Vec::new());
    t.app.session.execute("file.closeProject", json!({"force": true})).unwrap();
    t.frame();
    open_marked(&mut t.app, "genuju:p1");
    let (m, _) = t.sent();
    let folder = t.home_folder("p1");
    t.hear(json!({"kind": "project", "ask": m["ask"], "id": "p1", "revision": 2, "name": "Renamed", "folder": folder, "files": []}), bytes);
    assert!(!t.app.session.is_dirty());
    assert!(t.dir.join("filmcraft/Beach  day 1 (not on GenUju).fcproj").is_file());
    assert!(!Path::new(&folder).join("Beach  day 1.fcproj").exists());
}

#[test]
fn a_newer_save_is_opened_only_over_an_untouched_project() {
    let mut t = Test::new("latest");
    t.live_on_genuju();
    let path = t.app.session.path.clone().unwrap();
    for (edited, newest, opens) in [(false, 1, false), (true, 5, false), (false, 5, true)] {
        t.app.session.execute("file.open", json!({"path": path})).unwrap();
        t.frame();
        assert!(with(|s| s.check));
        let number = ask("latestProject", json!({}), Vec::new());
        with(|s| (s.check, s.checking) = (false, Some((number, t.app.session.revision))));
        t.sent();
        if edited {
            t.edit();
        }
        t.hear(json!({"kind": "latest", "ask": number, "revision": newest, "name": "Beach: day 1"}), Vec::new());
        assert_eq!(take_messages().iter().any(|m| m.0["kind"] == "openProject"), opens, "{edited} {newest}");
    }
}

#[test]
fn clips_of_this_computer_are_asked_about_once_and_uploaded_only_then() {
    let mut t = Test::new("clips");
    t.live_on_genuju();
    let more = t.dir.join("own/more.wav");
    wav(&more);
    t.app.session.execute("file.import", json!({"paths": [more]})).unwrap();
    t.save();
    assert!(take_messages().is_empty());
    let Some(Showing::Clips(c)) = with(|s| s.showing.clone()) else { panic!("no box") };
    assert_eq!(c.clips.paths.len(), 1, "the first one was left here on purpose");
    upload(&mut t.app, &c.clips.paths, Some(Target::Same));
    let (m, _) = t.sent();
    let path = m["paths"][0].clone();
    t.hear(json!({"kind": "clip", "ask": m["ask"], "path": path, "id": "a2"}), Vec::new());
    t.hear(json!({"kind": "clipsDone", "ask": m["ask"]}), Vec::new());
    let (m, bytes) = t.sent();
    assert_eq!(m["kind"], "storeProject");
    assert!(m["media"].as_array().unwrap().contains(&json!({"path": "/genuju/a2/more.wav", "assetId": "a2"})));
    assert!(host::media_paths(&filmcraft_format::decode(&bytes).unwrap().project).contains(&"/genuju/a2/more.wav".to_owned()));
}

#[test]
fn closing_waits_for_the_save() {
    let mut t = Test::new("close");
    t.live_on_genuju();
    t.edit();
    let prompt = ClipDialogDraft { command: "app.quit".into(), ..Default::default() };
    assert!(save_first(&mut t.app, &prompt));
    let ask = t.sent().0["ask"].clone();
    assert!(crate::panels::clip_dialogs::intercept_quit(&mut t.app), "not gone yet");
    t.app.ui.clip_dialog = None;
    t.hear(json!({"kind": "stored", "ask": ask, "id": "p1", "revision": 2}), Vec::new());
    assert!(!crate::panels::clip_dialogs::intercept_quit(&mut t.app));
}

#[test]
fn the_project_that_follows_a_closed_one_is_not_sent_in_its_place() {
    let mut t = Test::new("close-project");
    t.live_on_genuju();
    t.edit();
    let prompt = ClipDialogDraft { command: "file.closeProject".into(), ..Default::default() };
    assert!(save_first(&mut t.app, &prompt));
    let (m, _) = t.sent();
    t.hear(json!({"kind": "stored", "ask": m["ask"], "id": "p1", "revision": 2}), Vec::new());
    assert!(t.app.session.path.is_none(), "closed");
    t.frame();
    assert!(take_messages().is_empty(), "the empty project stays here");
    assert!(!t.app.session.is_dirty());
    let note: Value = serde_json::from_slice(&std::fs::read(Path::new(&t.home_folder("p1")).join(NOTE)).unwrap()).unwrap();
    assert_eq!((&note["revision"], &note["unsent"]), (&json!(2), &json!(false)));
}

#[test]
fn the_question_about_unsaved_changes_takes_the_lists_place() {
    let mut t = Test::new("list-prompt");
    t.live_on_genuju();
    t.edit();
    show_list();
    assert_eq!(open(&mut t.app, "p2", None), Ok(true));
    assert!(with(|s| s.showing.is_none()));
    assert_eq!(t.app.ui.clip_dialog.as_ref().map(|d| d.command.as_str()), Some("file.open"));
}

#[test]
fn a_name_becomes_a_file_name() {
    for (name, file) in [("a/b: c?", "a b  c"), ("  dots... ", "dots"), ("CON", "Film"), ("com1.x", "Film"), ("///", "Film"), ("Fähre 日本", "Fähre 日本")]
    {
        assert_eq!(safe(name), file, "{name}");
    }
}

#[test]
fn a_save_as_to_this_computer_leaves_genuju() {
    let mut t = Test::new("leave");
    t.live_on_genuju();
    let own = t.dir.join("Mine.fcproj");
    t.app.session.execute("file.saveAs", json!({"path": own})).unwrap();
    t.frame();
    assert!(with(|s| s.home.is_none()) && !t.app.session.is_dirty() && take_messages().is_empty());
}

#[test]
fn a_clip_that_is_only_here_is_found_again_and_can_be_attached_without_a_save() {
    let mut t = Test::new("attach");
    let bytes = t.live_on_genuju();
    let mine = t.dir.join("own/mine.wav").to_string_lossy().into_owned();
    let name = with(|s| s.home.clone()).unwrap().here.into_values().next().unwrap();
    // Opened again later: GenUju has no file for it, the note does.
    t.app.session.execute("file.closeProject", json!({"force": true})).unwrap();
    t.frame();
    with(|s| s.names.clear());
    open_marked(&mut t.app, "genuju:p1");
    let (m, _) = t.sent();
    let folder = t.home_folder("p1");
    let files = json!([{"path": "/genuju/a1/asset.wav", "assetId": "a1", "file": t.dir.join("clips/asset.wav")}]);
    let away = json!([{"path": name, "where": "STUDIO-PC"}]);
    t.hear(
        json!({"kind": "project", "ask": m["ask"], "id": "p1", "revision": 1, "name": "Beach", "folder": folder, "files": files, "away": away, "ago": 130, "from": "STUDIO-PC"}),
        bytes,
    );
    assert!(host::media_paths(&t.app.session.project).iter().any(|p| host::place_key(p) == host::place_key(&mine)));
    let look = |t: &mut Test| {
        let c = count(&t.app.session.project, with(|s| s.home.clone()).as_ref());
        with(|s| s.count = Some((c, 0, 0)));
        home_line(&t.app)
    };
    let line = look(&mut t);
    assert_eq!(
        (line.title.as_str(), line.clips.as_str(), line.upload),
        ("On GenUju, saved 2 minutes ago from STUDIO-PC", "1 of 2 clips is only on this PC", true)
    );

    t.edit();
    upload_clips(&mut t.app);
    let (m, _) = t.sent();
    assert_eq!((&m["attach"]["id"], &m["attach"]["names"][0]["path"]), (&json!("p1"), &json!(name)));
    t.hear(json!({"kind": "clip", "ask": m["ask"], "path": m["paths"][0], "id": "a2"}), Vec::new());
    t.hear(json!({"kind": "clipsDone", "ask": m["ask"]}), Vec::new());
    assert!(take_messages().is_empty(), "no save");
    assert!(t.app.session.is_dirty(), "what was changed is still to be saved");
    let line = look(&mut t);
    assert_eq!((line.clips.as_str(), line.upload), ("All 2 clips are on GenUju", false));
    // The next save calls it what the attached clip is called.
    let out = outgoing(&t.app.session.project, with(|s| s.home.clone()).as_ref(), host::asset_at);
    assert!(out.away.is_empty() && out.media.contains(&(name, "a2".into())), "{:?}", out.media);
}

#[test]
fn a_clip_of_another_computer_keeps_its_name_and_place() {
    let mut t = Test::new("elsewhere");
    let bytes = t.live_on_genuju();
    let name = with(|s| s.home.clone()).unwrap().here.into_values().next().unwrap();
    open_marked(&mut t.app, "genuju:p7");
    let (m, _) = t.sent();
    let folder = t.home_folder("p7");
    let files = json!([{"path": "/genuju/a1/asset.wav", "assetId": "a1", "file": t.dir.join("clips/asset.wav")}]);
    t.hear(
        json!({"kind": "project", "ask": m["ask"], "id": "p7", "revision": 3, "name": "Theirs", "folder": folder, "files": files, "away": [{"path": name, "where": "Ana's computer"}], "ago": 5}),
        bytes,
    );
    let c = count(&t.app.session.project, with(|s| s.home.clone()).as_ref());
    assert_eq!((clips_line(&c).as_str(), c.takes.len()), ("1 of 2 clips is only on Ana's computer", 0));
    let out = outgoing(&t.app.session.project, with(|s| s.home.clone()).as_ref(), host::asset_at);
    assert_eq!(out.away, [(name, false)]);
}

#[test]
fn a_copy_finds_the_clips_that_are_only_here() {
    let mut t = Test::new("copy");
    store(&mut t.app, Target::New { name: "Copy".into(), copy: true });
    let (m, _) = t.sent();
    assert_eq!(m["away"][0]["here"], json!(true));
    let folder = t.home_folder("p3");
    t.hear(json!({"kind": "stored", "ask": m["ask"], "id": "p3", "revision": 1, "folder": folder}), Vec::new());
    let note: Value = serde_json::from_slice(&std::fs::read(Path::new(&folder).join(NOTE)).unwrap()).unwrap();
    assert_eq!(note["here"][0]["path"], m["away"][0]["path"]);
    assert!(with(|s| s.home.is_none()), "the open project is still the old one");
}

#[test]
fn it_says_where_clips_are_and_how_long_ago_as_the_site_does() {
    let line = |total, away, here, place: Option<&str>| clips_line(&Count { total, away, here, place: place.map(str::to_owned), takes: Vec::new() });
    assert_eq!(line(0, 0, 0, None), "");
    assert_eq!(line(1, 0, 0, None), "Its clip is on GenUju");
    assert_eq!(line(12, 3, 3, None), "3 of 12 clips are only on this PC");
    assert_eq!(line(2, 2, 0, Some("Ana's computer")), "All 2 clips are only on Ana's computer");
    assert_eq!(line(1, 1, 0, None), "Its clip isn't on GenUju");
    assert_eq!(line(12, 4, 3, None), "4 of 12 clips aren't on GenUju");
    for (seconds, words) in [(5, "just now"), (60, "1 minute ago"), (7300, "2 hours ago"), (90_000, "1 day ago"), (40_000_000, "1 year ago")] {
        assert_eq!(ago(seconds), words);
    }
}

/// What the window told GenUju, by kind.
fn said(kind: &str) -> Vec<Value> {
    take_messages().into_iter().map(|m| m.0).filter(|m| m["kind"] == kind).collect()
}

/// Asks as GenUju does and gives the answer.
fn done(t: &mut Test, m: Value) -> Value {
    take_messages();
    t.hear(m, Vec::new());
    let mut all = with(|s| s.out.clone()).into_iter().map(|m| m.0).filter(|m| m["kind"] == "done").collect::<Vec<_>>();
    assert_eq!(all.len(), 1, "one answer");
    all.remove(0)
}

fn open_now(t: &mut Test) -> Value {
    window::connected();
    take_messages();
    window::tell(&t.app);
    said("nowOpen").remove(0)["project"].clone()
}

#[test]
fn genuju_hears_which_project_is_open() {
    let mut t = Test::new("now-open");
    assert_eq!(open_now(&mut t)["name"], "Untitled", "not saved, with clips in it");
    window::tell(&t.app);
    assert!(said("nowOpen").is_empty(), "told once");
    t.live_on_genuju();
    let now = open_now(&mut t);
    assert_eq!((&now["name"], &now["id"]), (&json!("Beach: day 1"), &json!("p1")));
    let own = t.dir.join("Mine.fcproj");
    t.app.session.execute("file.saveAs", json!({"path": own})).unwrap();
    t.frame();
    let now = open_now(&mut t);
    assert_eq!((&now["name"], now.get("id")), (&json!("Mine"), None));
    t.app.session.execute("file.closeProject", json!({})).unwrap();
    t.frame();
    assert!(open_now(&mut t).is_null());
    t.app.session.execute("file.openDemoProject", json!({})).unwrap();
    t.frame();
    assert!(open_now(&mut t).is_null(), "the one of the start isn't the person's");
}

#[test]
fn clips_are_added_to_the_project_that_was_meant() {
    let mut t = Test::new("add");
    let more = t.dir.join("clips/more.wav");
    wav(&more);
    t.app.session.execute("file.newSequence", json!({"name": "Cut"})).unwrap();
    let key = open_now(&mut t)["key"].clone();
    let (items, cut) = (t.app.session.project.items.len(), t.app.session.active_sequence().cloned());
    let ask = |key: &Value| json!({"kind": "addFiles", "re": 4, "project": key, "files": [{"id": "a2", "path": more}]});
    let answer = done(&mut t, ask(&key));
    assert_eq!((&answer["re"], &answer["asking"], &answer["error"]), (&json!(4), &json!(false), &Value::Null));
    assert_eq!(t.app.session.project.items.len(), items + 1);
    assert_eq!(t.app.session.active_sequence().cloned(), cut, "the timeline stays");
    assert_eq!(host::asset_at(&more.to_string_lossy()).as_deref(), Some("a2"));
    done(&mut t, ask(&key));
    assert_eq!(t.app.session.project.items.len(), items + 1, "once is enough");
    t.app.session.execute("file.newProject", json!({})).unwrap();
    assert!(done(&mut t, ask(&key))["error"].is_string());
    assert!(t.app.session.project.items.is_empty());
}

#[test]
fn a_new_project_waits_for_the_answer_and_leaves_nothing_after_cancel() {
    let mut t = Test::new("new");
    let folder = t.dir.join("filmcraft");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("untitled 1.mp4"), "a film of an earlier one").unwrap();
    let files = json!([{"id": "a1", "path": t.dir.join("clips/asset.wav")}, {"id": "a2", "path": t.dir.join("own/mine.wav")}]);
    let ask = json!({"kind": "newProject", "re": 1, "files": files, "folder": folder, "studio": "crew"});
    assert_eq!(done(&mut t, ask.clone())["asking"], true);
    let prompt = t.app.ui.clip_dialog.take().unwrap();
    let count = || std::fs::read_dir(&folder).unwrap().count();
    assert_eq!((count(), t.app.session.path.is_none()), (1, true), "cancelled: nothing made, nothing closed");

    crate::panels::clip_dialogs::leave(&mut t.app, &t.ctx, &prompt);
    t.frame();
    let path = folder.join("Untitled 2.fcproj");
    assert_eq!(t.app.session.path.as_deref().map(Path::new), Some(path.as_path()));
    assert_eq!(said("made"), [json!({"kind": "made", "path": path, "studio": "crew"})]);
    assert!(!t.app.session.is_dirty());
    let cut = t.app.session.active_sequence().unwrap();
    assert_eq!(cut.audio_tracks[0].items.len(), 2, "one after the other");
    assert_eq!(open_now(&mut t)["name"], "Untitled 2");

    // Nothing unsaved: no question.
    assert_eq!(done(&mut t, ask)["asking"], false);
    assert_eq!(open_now(&mut t)["name"], "Untitled 3");
}

#[test]
fn clips_that_cannot_be_read_leave_the_open_project() {
    let mut t = Test::new("unreadable");
    let own = t.dir.join("Mine.fcproj");
    t.app.session.execute("file.saveAs", json!({"path": own})).unwrap();
    let bad = t.dir.join("bad.mp4");
    std::fs::write(&bad, "no film").unwrap();
    let folder = t.dir.join("filmcraft");
    let answer = done(&mut t, json!({"kind": "newProject", "re": 1, "files": [{"id": "b", "path": bad}], "folder": folder}));
    assert!(answer["error"].is_string());
    assert_eq!(t.app.session.path.as_deref().map(Path::new), Some(own.as_path()));
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
}

#[test]
fn a_project_that_is_open_is_not_loaded_again() {
    let mut t = Test::new("again");
    let (own, other) = (t.dir.join("Mine.fcproj"), t.dir.join("Other.fcproj"));
    t.app.session.execute("file.saveCopy", json!({"path": other})).unwrap();
    t.app.session.execute("file.saveAs", json!({"path": own})).unwrap();
    t.edit();
    let epoch = t.app.session.document_epoch;
    let ask = |path: &Path| json!({"kind": "openFile", "re": 2, "path": path});
    assert_eq!(done(&mut t, ask(&own))["asking"], false);
    assert!(t.app.ui.clip_dialog.is_none() && t.app.session.is_dirty() && t.app.session.document_epoch == epoch);
    assert_eq!(done(&mut t, ask(&other))["asking"], true);
    let prompt = t.app.ui.clip_dialog.take().unwrap();
    crate::panels::clip_dialogs::leave(&mut t.app, &t.ctx, &prompt);
    assert_eq!(t.app.session.path.as_deref().map(Path::new), Some(other.as_path()));

    take_messages();
    t.live_on_genuju();
    t.edit();
    assert_eq!(done(&mut t, json!({"kind": "openAsked", "re": 3, "id": "p1"}))["asking"], false);
    assert!(t.app.ui.clip_dialog.is_none() && said("openProject").is_empty());
    assert_eq!(done(&mut t, json!({"kind": "openAsked", "re": 3, "id": "p2"}))["asking"], true);
}

#[test]
fn what_genuju_gave_up_on_is_not_done_and_a_page_that_goes_takes_nothing_of_ours() {
    let mut t = Test::new("late");
    let folder = t.dir.join("filmcraft");
    let ask = |until: u64| json!({"kind": "newProject", "re": 1, "until": until, "files": [{"id": "a1", "path": "x.wav"}], "folder": folder});
    take_messages();
    t.hear(ask(1), Vec::new());
    assert!(take_messages().is_empty() && t.app.ui.clip_dialog.is_none());
    receive(ask(u64::MAX), Vec::new());
    gone();
    t.frame();
    gone();
    assert_eq!(said("done").len(), 1);
}

#[test]
fn file_new_project_is_untitled_with_a_number_and_asks_first() {
    let mut t = Test::new("file-new");
    std::fs::write(t.dir.join("Untitled 1.fcproj"), "").unwrap();
    set_folder(&t.dir.to_string_lossy());
    let new = |t: &mut Test| crate::menus::invoke(&mut t.app, &t.ctx, "file.newProject", json!({})).unwrap();
    new(&mut t);
    assert!(!t.app.session.project.items.is_empty(), "asked first");
    let prompt = t.app.ui.clip_dialog.take().unwrap();
    crate::panels::clip_dialogs::leave(&mut t.app, &t.ctx, &prompt);
    assert!(t.app.session.project.items.is_empty());
    assert_eq!(open_now(&mut t)["name"], "Untitled 2", "open, though nothing is in it yet");
}

#[test]
fn it_knows_how_far_an_opening_is_and_draws_it() {
    let mut t = Test::new("part");
    assert!(open_marked(&mut t.app, "genuju:p9"));
    let (m, _) = t.sent();
    let part = || with(|s| s.job.as_ref().unwrap().part);
    let mut far = Vec::new();
    for said in [None, Some(0.25), Some(7.0), None] {
        if far.is_empty() {
            assert_eq!(said, None);
        } else {
            t.hear(json!({"kind": "doing", "ask": m["ask"], "text": "Getting 2 clips", "part": said}), Vec::new());
        }
        far.push(part());
        let ctx = t.ctx.clone();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| boxes::show(&mut t.app, &ui.ctx().clone()));
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty());
    }
    assert_eq!(far, [None, Some(0.25), Some(1.0), None]);
}
