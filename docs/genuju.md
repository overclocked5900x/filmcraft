# GenUju's fork

This is ArtCraft's FilmCraft with a small addition: run inside GenUju's page, it has a **GenUju** panel with the
person's own files there, and Save asks that page where a project goes. Outside GenUju it behaves as upstream does.

GenUju's desktop app installs a desktop build of it, made with the `genuju` feature. It has the same panel, connected to
that app; files come to a folder on the computer and projects are saved there as upstream does. The feature also gives it
settings of its own (`GenUju/FilmCraft`), so it can sit beside ArtCraft's, and turns self-update off (GenUju's app does
that). Without the feature a desktop build is upstream's.

Kept small on purpose, so taking a new upstream version stays a short merge.

Our files:

- `crates/ui-egui/src/host_extras.rs`: the panel, its drags and its adds. Knows nothing about the web.
- `apps/filmcraft-web/src/genuju.rs`: the messages with the page, and the save dialog. The message list is at its top.
- `apps/filmcraft/src/genuju.rs`: the desktop build's connection. How messages are framed is at its top.
- `docs/genuju.md`: this page.

Where upstream's files call them (one to a few lines each):

| File | What |
|---|---|
| `crates/ui-egui/src/lib.rs` | the module |
| `crates/ui-egui/src/dock.rs` | `PanelKind::GenUju`, its title, and `add_panel` on a workspace's layout |
| `crates/ui-egui/src/panels.rs` | draws the panel |
| `crates/ui-egui/src/header.rs` | on a narrow bar the workspace name and the Discord button make way, so they don't cover the menus |
| `crates/ui-egui/src/app/frame.rs` | `before_panels`, `after_panels` |
| `crates/ui-egui/src/app/files.rs` | tells a Save a Copy from a Save As |
| `crates/ui-egui/src/menus.rs` | File › Open from GenUju…, its command, and no "Saved" before it is stored |
| `crates/ui-egui/src/native_dialogs.rs` | `run_dialog` on the web covers only the pickers the browser has |
| `crates/ui-egui/src/panels/timeline/interact.rs` | a Timeline drop of files still on their way |
| `apps/filmcraft/src/main.rs`, `Cargo.toml`, `build.rs` | the `genuju` feature |
| `apps/filmcraft-web/src/lib.rs` | listen, install the dialogs, once a frame |
| `apps/filmcraft-web/src/host.rs` | a project the page keeps goes to `genuju.rs`, not out as a download |
| `apps/filmcraft-web/src/import.rs` | shared helpers; a project picked from disk asks where on its first Save |
| `apps/filmcraft-web/src/fs.rs` | `register_at`: a file at an exact path |
| `Cargo.toml`, `crates/codecs/Cargo.toml` | `craft-video`'s `threads` feature is off in the web build only, so H.264 export works there. Drop this once storytold/filmcraft#4636 is in |

Build with ArtCraft's UI fonts (`CRAFT_FONTS_DIR`, see `packaging/env.sh`), or the text falls back to another font.
