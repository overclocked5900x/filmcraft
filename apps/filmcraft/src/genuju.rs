//! GenUju: the desktop program's line to the GenUju app on the same computer, so the GenUju panel works here as it does
//! in the web build (`apps/filmcraft-web/src/genuju.rs`). Only builds with the `genuju` feature have it.
//!
//! GenUju writes where it listens (this computer only) and a key made anew at each start to [`bridge_file`]. While it
//! runs this stays connected, and tries again every [`RETRY`] when it doesn't: whichever starts first is fine.
//!
//! A message is two little-endian lengths, then that much JSON and that much data:
//!   `u32 json, u32 data, { kind, … }, bytes`
//! The first one sent is `hello { key, app, pid, projects, window }`: `projects`, it keeps projects on GenUju; `window`, it
//! takes the messages of `crates/ui-egui/src/host_projects/window.rs`. The other kinds are the web build's, except:
//!   `thumb`   its RGBA is the data
//!   `file`    `{ id, path }`: GenUju has put the file on this computer
//!   `places`  `{ files: [{ id, path }], folder }`: files it has put there before, and where projects are kept
//!   `noHost`  nobody is signed in
//! Projects kept on GenUju have messages of their own, listed in `crates/ui-egui/src/host_projects.rs`.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use filmcraft_engine::autosave;
use filmcraft_ui_egui::host_extras::{self, Feed, HostElement, HostItem, Kind, Look, Request, Sort};
use filmcraft_ui_egui::host_projects;
use serde_json::{Value, json};

const RETRY: Duration = Duration::from_secs(2);
/// The most a message may hold, the most files in a list and the largest side of a thumbnail: a mistake there can't
/// fill the memory.
const MAX_JSON: usize = 32 << 20;
const MAX_DATA: usize = 64 << 20;
const MAX_ITEMS: usize = 20_000;
const MAX_SIDE: usize = 512;

/// Settings, workspaces and recovery files of its own, so ArtCraft's FilmCraft can be installed too.
pub fn own_settings() {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let portable = std::env::current_exe().ok().and_then(|exe| exe.parent().and_then(autosave::portable_data_dir)).is_some();
    if set("FILMCRAFT_DATA_DIR") || portable || autosave::data_dir_override().is_some() {
        return;
    }
    if let Some(folder) = autosave::default_data_dir().and_then(|d| Some(d.parent()?.join("GenUju").join("FilmCraft")))
        && let Err(e) = autosave::set_data_dir_override(folder)
    {
        eprintln!("GenUju: {e}");
    }
}

/// Our own word to the program that the connection is there.
const CONNECTED: &str = "connected";
/// A message, or `None` when the connection ended.
type Incoming = Option<(Value, Vec<u8>)>;
type Outgoing = (Value, Vec<u8>);

/// Where GenUju says it listens: `{ "port": 1234, "key": "…" }`.
fn bridge_file() -> Option<PathBuf> {
    if let Some(file) = std::env::var_os("GENUJU_EDITORS").filter(|f| !f.is_empty()) {
        return Some(file.into());
    }
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?
    };
    Some(base.join("GenUju").join("editors.json"))
}

fn read(stream: &mut impl Read) -> io::Result<(Value, Vec<u8>)> {
    let mut lengths = [0u8; 8];
    stream.read_exact(&mut lengths)?;
    let [a, b, c, d, e, f, g, h] = lengths;
    let (json, data) = (u32::from_le_bytes([a, b, c, d]) as usize, u32::from_le_bytes([e, f, g, h]) as usize);
    if json > MAX_JSON || data > MAX_DATA {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large"));
    }
    let mut head = vec![0; json];
    stream.read_exact(&mut head)?;
    // Grown as it arrives, not on the length's word.
    let mut body = Vec::new();
    if stream.take(data as u64).read_to_end(&mut body)? != data {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok((serde_json::from_slice(&head)?, body))
}

fn write(stream: &mut impl Write, message: &Value, data: &[u8]) -> io::Result<()> {
    let head = serde_json::to_vec(message)?;
    let length = |n: usize| u32::try_from(n).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "message too large"));
    stream.write_all(&length(head.len())?.to_le_bytes())?;
    stream.write_all(&length(data.len())?.to_le_bytes())?;
    stream.write_all(&head)?;
    stream.write_all(data)?;
    stream.flush()
}

fn connect() -> Option<TcpStream> {
    let said: Value = serde_json::from_slice(&std::fs::read(bridge_file()?).ok()?).ok()?;
    let port = u16::try_from(said.get("port")?.as_u64()?).ok()?;
    let mut stream = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), RETRY).ok()?;
    let _ = stream.set_nodelay(true);
    write(
        &mut stream,
        &json!({"kind": "hello", "key": said.get("key")?, "app": "filmcraft", "pid": std::process::id(), "projects": true, "window": true}),
        &[],
    )
    .ok()?;
    Some(stream)
}

/// Stays connected, on its own thread. `out` holds the way to the connection of the moment.
fn keep_connected(ctx: &egui::Context, incoming: &Sender<Incoming>, out: &Mutex<Option<Sender<Outgoing>>>) {
    loop {
        if let Some(mut stream) = connect()
            && let Ok(mut writing) = stream.try_clone()
        {
            let (tx, rx) = channel::<Outgoing>();
            let writer = std::thread::spawn(move || {
                for (message, data) in rx {
                    if write(&mut writing, &message, &data).is_err() {
                        break;
                    }
                }
                let _ = writing.shutdown(std::net::Shutdown::Both);
            });
            *out.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
            if incoming.send(Some((json!({"kind": CONNECTED}), Vec::new()))).is_err() {
                return;
            }
            ctx.request_repaint();
            while let Ok(message) = read(&mut stream) {
                if incoming.send(Some(message)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
            // Its sender going ends the writer.
            *out.lock().unwrap_or_else(PoisonError::into_inner) = None;
            let _ = writer.join();
            if incoming.send(None).is_err() {
                return;
            }
            ctx.request_repaint();
        }
        std::thread::sleep(RETRY);
    }
}

/// Puts the GenUju panel in and connects the program to GenUju, now and whenever GenUju starts.
pub fn start(ctx: &egui::Context) {
    let out: Arc<Mutex<Option<Sender<Outgoing>>>> = Arc::default();
    let (tx, rx) = channel();
    let (thread_ctx, thread_out) = (ctx.clone(), out.clone());
    let started = std::thread::Builder::new().name("genuju".into()).spawn(move || keep_connected(&thread_ctx, &tx, &thread_out));
    if let Err(e) = started {
        log::warn!("GenUju: {e}");
        return;
    }
    host_extras::set_desktop(Box::new(move |ctx| {
        take(&rx, ctx);
        for request in host_extras::take_requests() {
            let message = match request {
                Request::Reload => json!({"kind": "reload"}),
                Request::Thumbs(ids) => json!({"kind": "thumbs", "ids": ids}),
                Request::Fetch(id) => json!({"kind": "fetch", "id": id}),
                Request::Cancel(id) => json!({"kind": "cancel", "id": id}),
                Request::Look(look) => json!({"kind": "look", "list": look.list, "size": look.size, "sort": look.sort.key()}),
                Request::OpenProjects | Request::UploadClips => continue,
            };
            // Closed meanwhile: `clear_host` has ended or will end what waits for it.
            if let Some(out) = out.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                let _ = out.send((message, Vec::new()));
            }
        }
        for message in host_projects::take_messages() {
            if let Some(out) = out.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                let _ = out.send(message);
            }
        }
    }));
}

/// Everything that has arrived since the last frame.
fn take(rx: &Receiver<Incoming>, ctx: &egui::Context) {
    let mut any = false;
    for message in rx.try_iter() {
        any = true;
        let Some((message, data)) = message else {
            host_extras::clear_host();
            host_projects::gone();
            continue;
        };
        let id = text(&message, "id");
        match message.get("kind").and_then(Value::as_str) {
            Some(CONNECTED) => host_projects::connected(),
            Some("noHost") => {
                host_extras::clear_host();
                host_projects::gone();
            }
            Some("library") => {
                let feed = match message.get("state").and_then(Value::as_str) {
                    Some("ready") => Feed::Ready,
                    Some("failed") => Feed::Failed,
                    _ => Feed::Loading,
                };
                let elements = list(&message, "elements")
                    .iter()
                    .filter_map(|v| Some(HostElement { id: text(v, "id")?, name: text(v, "name")?, items: items(v, "items") }))
                    .collect();
                host_extras::set_library(feed, items(&message, "assets"), elements);
            }
            Some("look") => {
                let plain = Look::default();
                host_extras::set_look(Look {
                    list: message.get("list").and_then(Value::as_bool).unwrap_or(plain.list),
                    size: message.get("size").and_then(Value::as_f64).map_or(plain.size, |n| n as f32),
                    sort: message.get("sort").and_then(Value::as_str).and_then(Sort::from_key).unwrap_or(plain.sort),
                });
            }
            Some("thumb") => {
                let side = |name| message.get(name).and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
                let size = [side("w"), side("h")];
                if let Some(id) = id
                    && size.iter().all(|n| *n <= MAX_SIDE)
                {
                    host_extras::set_thumb(ctx, &id, size, &data);
                }
            }
            Some("progress") => {
                if let (Some(id), Some(f)) = (id, message.get("fraction").and_then(Value::as_f64)) {
                    host_extras::set_progress(&id, f as f32);
                }
            }
            Some("file") => {
                if let (Some(id), Some(path)) = (id, text(&message, "path")) {
                    host_extras::set_place(&path, &id);
                    host_extras::file_ready(&id, path);
                }
            }
            Some("places") => {
                if let Some(folder) = text(&message, "folder") {
                    host_projects::set_folder(&folder);
                }
                for file in list(&message, "files") {
                    if let (Some(id), Some(path)) = (text(file, "id"), text(file, "path")) {
                        host_extras::set_place(&path, &id);
                    }
                }
            }
            Some("fileFailed") => {
                if let Some(id) = id {
                    host_extras::file_failed(&id, text(&message, "error").unwrap_or_default());
                }
            }
            _ => host_projects::receive(message, data),
        }
    }
    if any {
        ctx.request_repaint();
    }
}

fn text(object: &Value, name: &str) -> Option<String> {
    object.get(name)?.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn list<'a>(object: &'a Value, name: &str) -> &'a [Value] {
    let all = object.get(name).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    &all[..all.len().min(MAX_ITEMS)]
}

fn items(object: &Value, name: &str) -> Vec<HostItem> {
    list(object, name)
        .iter()
        .filter_map(|v| {
            Some(HostItem {
                id: text(v, "id")?,
                title: text(v, "title").unwrap_or_default(),
                kind: Kind::from_key(v.get("kind")?.as_str()?)?,
                seconds: v.get("seconds").and_then(Value::as_f64).filter(|n| *n >= 0.0),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_comes_back_as_it_was_sent() {
        let mut wire = Vec::new();
        write(&mut wire, &json!({"kind": "thumb", "id": "Fähre"}), &[1, 2, 3]).unwrap();
        write(&mut wire, &json!({"kind": "noHost"}), &[]).unwrap();
        let mut from = wire.as_slice();
        assert_eq!(read(&mut from).unwrap(), (json!({"kind": "thumb", "id": "Fähre"}), vec![1, 2, 3]));
        assert_eq!(read(&mut from).unwrap().0["kind"], "noHost");
        assert!(read(&mut from).is_err());
        assert!(read(&mut [0xff; 8].as_slice()).is_err());
    }

    #[test]
    fn only_files_with_an_id_and_a_known_kind_are_listed() {
        let found = items(
            &json!({"assets": [
                {"id": "v", "title": "Beach", "kind": "video", "seconds": 3.5},
                {"id": "", "title": "None", "kind": "video"},
                {"id": "x", "title": "Game", "kind": "game"},
                {"id": "a", "kind": "audio"},
            ]}),
            "assets",
        );
        assert_eq!(found.iter().map(|i| (i.id.as_str(), i.kind, i.seconds)).collect::<Vec<_>>(), [("v", Kind::Video, Some(3.5)), ("a", Kind::Audio, None)]);
    }

    #[test]
    fn a_message_of_any_shape_is_taken_without_harm() {
        let (tx, rx) = channel();
        for message in [
            json!({}),
            json!([]),
            json!({"kind": 3}),
            json!({"kind": "file"}),
            json!({"kind": "thumb", "id": "a", "w": 1e9, "h": 4}),
            json!({"kind": "library", "assets": 1}),
        ] {
            tx.send(Some((message, vec![1]))).unwrap();
        }
        tx.send(None).unwrap();
        take(&rx, &egui::Context::default());
        assert!(rx.try_recv().is_err());
    }
}
