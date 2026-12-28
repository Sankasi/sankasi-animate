//! Sankasi OS top bar for Animate. The desktop's top bar shows the focused app's menu, so the app draws no menu row of
//! its own there. The menu is published as the app-menu file of the Sankasi protocol (BL2965):
//!
//! - model: `$XDG_RUNTIME_DIR/sankasi/app-menus/<app-id>.json`, rewritten (temp file and rename) when its content changes;
//! - commands: the FIFO `$XDG_RUNTIME_DIR/sankasi/app-commands/<app-id>`, one id per line; a thread holds it open and wakes egui.
//!
//! The model is the same menu the in-window bar draws: the engine's command registry (`menu` path "Top" or "Top/Sub"),
//! plus the view items of `menus.rs`. Item ids: `c:<registry id>` runs `App::invoke`, `x:<name>` is an extra below.
//! Outside a Sankasi session `frame` returns false and the in-window bar stays.

use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use serde_json::{Value, json};

use crate::app::App;
use crate::platform::{self, Os};
use anicraft_engine::{CommandSpec, commands};

/// The window's app id and the name of the desktop file: the top bar finds the menu by it.
const APP_ID: &str = "sankasi-animate";

struct Bar {
    model: PathBuf,
    rx: Receiver<String>,
    written: String,
}

thread_local! {
    /// `None`: not tried yet; `Some(None)`: not a Sankasi session.
    static BAR: RefCell<Option<Option<Bar>>> = const { RefCell::new(None) };
}

fn in_sankasi_session() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|v| v.to_ascii_lowercase().contains("sankasi"))
        && std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|v| !v.is_empty())
}

fn install(ctx: &egui::Context) -> Option<Bar> {
    if !in_sankasi_session() {
        return None;
    }
    let app_id = APP_ID.to_owned();
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let model = runtime.join("sankasi/app-menus").join(format!("{app_id}.json"));
    let inbox = runtime.join("sankasi/app-commands").join(&app_id);
    fs::create_dir_all(model.parent()?).ok()?;
    fs::create_dir_all(inbox.parent()?).ok()?;
    if !inbox.exists() {
        // std has no mkfifo and the workspace forbids unsafe code: the coreutils program makes it.
        let made = std::process::Command::new("mkfifo").arg(&inbox).status().ok()?;
        if !made.success() {
            return None;
        }
    }
    let (tx, rx) = channel();
    let fifo = fs::OpenOptions::new().read(true).write(true).open(&inbox).ok()?;
    let wake = ctx.clone();
    std::thread::Builder::new()
        .name("sankasi-menu-commands".into())
        .spawn(move || {
            for line in BufReader::new(fifo).lines() {
                let Ok(line) = line else { break };
                let line = line.trim().to_owned();
                if !line.is_empty() && tx.send(line).is_err() {
                    break;
                }
                wake.request_repaint();
            }
        })
        .ok()?;
    Some(Bar { model, rx, written: String::new() })
}

impl Drop for Bar {
    fn drop(&mut self) {
        // An app that ends takes its menu with it.
        let _ = fs::remove_file(&self.model);
    }
}

/// Once a frame, before the menu row: publishes the menu and runs what the top bar sent. True when the top bar has the
/// menu (the window then draws no menu row).
pub fn frame(app: &mut App, ctx: &egui::Context) -> bool {
    let ready = BAR.with(|b| {
        let mut b = b.borrow_mut();
        if b.is_none() {
            *b = Some(install(ctx));
        }
        b.as_ref().is_some_and(|x| x.is_some())
    });
    if !ready {
        return false;
    }
    // BL11840: Ctrl+Q and Super+Q quit like File > Exit (the keymap binds Quit only on macOS).
    // egui's COMMAND is Super on Linux, so both modifiers must be checked.
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::Q) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Q)) {
        crate::tabs::quit(app);
    }
    let ids: Vec<String> = BAR.with(|b| b.borrow().as_ref().and_then(|x| x.as_ref()).map(|bar| bar.rx.try_iter().collect()).unwrap_or_default());
    let cmds = commands();
    for id in ids {
        run(app, ctx, &id, &cmds);
    }
    let text = json!({"version": 2, "app": APP_ID, "menu": build(app, &cmds)}).to_string();
    BAR.with(|b| {
        if let Some(Some(bar)) = b.borrow_mut().as_mut() {
            if text != bar.written {
                let tmp = bar.model.with_extension("json.tmp");
                if fs::write(&tmp, &text).is_ok() && fs::rename(&tmp, &bar.model).is_ok() {
                    bar.written = text;
                }
            }
        }
    });
    true
}

/// A shortcut as the top bar shows it: Mac style (the Ctrl keys of the app are the Cmd keys of Sankasi).
fn shortcut_text(key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    Some(key.split('+').map(|p| if p == "Ctrl" { "Cmd" } else { p }).collect::<Vec<_>>().join("+"))
}

fn sep() -> Value {
    json!({"separator": true})
}

fn row(label: &str, id: &str, shortcut: &str, enabled: bool, checked: Option<bool>) -> Value {
    let mut v = json!({"label": label, "command": id, "enabled": enabled});
    if let Some(s) = shortcut_text(shortcut) {
        v["shortcut"] = json!(s);
    }
    if let Some(on) = checked {
        v["checked"] = json!(on);
    }
    v
}

fn sub(label: &str, items: Vec<Value>) -> Option<Value> {
    (!items.is_empty()).then(|| json!({"label": label, "submenu": items}))
}

/// A registry command as a row (label, shortcut, enabled and ticked as the in-window item shows it).
fn registry_row(app: &App, spec: &CommandSpec) -> Value {
    let label = match spec.id {
        "edit.undo" if app.s.array_preview_active() => tr!("Undo Array edit").to_string(),
        "edit.redo" if app.s.array_preview_active() => tr!("Redo Array edit").to_string(),
        "edit.undo" => app.s.undo_label().map_or_else(|| crate::i18n::t_cmd(spec.id, spec.label).to_string(), |l| tr!("Undo {action}", action = crate::i18n::t_dyn(l)).to_string()),
        _ => crate::i18n::t_cmd(spec.id, spec.label).to_string(),
    };
    let on = crate::menus::checked(app, spec.id);
    let enabled = crate::menus::enabled(app, spec.id) && platform::unavailable(spec.id).is_none();
    row(&label, &format!("c:{}", spec.id), app.keymap.primary(spec.id).unwrap_or(""), enabled, on)
}

fn registry_items(app: &App, top: &str, cmds: &[CommandSpec], out: &mut Vec<Value>, with_file_extras: bool) {
    for spec in cmds.iter().filter(|c| c.menu == top) {
        out.push(registry_row(app, spec));
        if with_file_extras && spec.id == "file.open" {
            if let Some(recent) = recent_menu(app) {
                out.push(recent);
            }
            out.push(row(tr!("Start Screen"), "x:start", "", true, None));
            out.push(row(tr!("Close"), "x:close", app.keymap.primary("view.close_document").unwrap_or(""), true, None));
            out.push(row(tr!("Close All"), "x:close_all", app.keymap.primary("view.close_all_documents").unwrap_or(""), true, None));
        }
    }
    let mut subs: Vec<&str> = Vec::new();
    for c in cmds {
        if let Some(s) = c.menu.strip_prefix(top).and_then(|r| r.strip_prefix('/')) {
            if !subs.contains(&s) {
                subs.push(s);
            }
        }
    }
    for s in subs {
        let path = format!("{top}/{s}");
        let mut items: Vec<Value> = cmds.iter().filter(|c| c.menu == path).map(|spec| registry_row(app, spec)).collect();
        if path == "View/Snapping" {
            for id in ["view.grid_snap", "view.guides_snap"] {
                if let Some(spec) = anicraft_engine::find_command(id) {
                    items.push(registry_row(app, &spec));
                }
            }
        }
        if path == "File/Export" {
            for p in anicraft_engine::plugin_export::exporters(&app.s) {
                let (name, _) = crate::plugin_export_ui::format_of(&p);
                items.push(row(&format!("{name}…"), &format!("x:export:{}", p.id()), "", true, None));
            }
        }
        if let Some(v) = sub(crate::i18n::t(s), items) {
            out.push(v);
        }
    }
}

fn recent_menu(app: &App) -> Option<Value> {
    let list = crate::recent::entries(app);
    let mut items: Vec<Value> = Vec::new();
    for (i, e, missing) in &list {
        let name = crate::recent::display_name(&e.path);
        items.push(row(&name, &format!("x:recent:{i}"), "", !*missing, None));
    }
    if !items.is_empty() {
        items.push(sep());
        items.push(row(tr!("Clear Recent Files"), "x:recent_clear", "", true, None));
    }
    sub(tr!("Open Recent"), items)
}

fn build(app: &App, cmds: &[CommandSpec]) -> Vec<Value> {
    let mut menus = Vec::new();
    for top in crate::menus::TOP_MENUS {
        let mut items: Vec<Value> = Vec::new();
        match top {
            "Commands" => {
                let plugs: Vec<Value> = app
                    .s
                    .plugins
                    .list()
                    .filter(|p| crate::plugins_ui::is_command(p))
                    .map(|p| row(&crate::plugins_ui::label(p), &format!("x:plugin:{}", p.id()), "", true, None))
                    .collect();
                if let Some(v) = sub(tr!("Plug-ins"), plugs) {
                    items.push(v);
                    items.push(sep());
                }
                for spec in cmds.iter().filter(|c| c.menu == "Commands") {
                    items.push(registry_row(app, spec));
                }
                if crate::macros_ui::folder(app).is_some() && !app.macros.list.is_empty() {
                    items.push(sep());
                    for c in &app.macros.list {
                        let key = app.keymap.primary(&crate::keymap::macro_id(&c.name)).unwrap_or("").to_string();
                        items.push(row(&c.name, &format!("x:macro:{}", c.name), &key, true, None));
                    }
                }
            }
            "View" => {
                items.extend([
                    row(tr!("Zoom In"), "x:zoom_in", "Ctrl+=", true, None),
                    row(tr!("Zoom Out"), "x:zoom_out", "Ctrl+-", true, None),
                    row(tr!("Fit in Window"), "x:fit", "Ctrl+0", true, None),
                    row("100%", "x:zoom_100", "Ctrl+1", true, None),
                    sep(),
                    row(tr!("Onion Skin"), "x:onion", app.keymap.primary("view.onion").unwrap_or(""), true, Some(app.onion.ghosts)),
                    row(tr!("Edit Multiple Frames"), "x:edit_multiple", "", true, Some(app.onion.edit_multiple)),
                    row(tr!("Parenting View"), "x:parenting", "", true, Some(app.prefs.timeline_parenting)),
                    row(tr!("Clip Content Outside the Stage"), "x:clip_stage", "", true, Some(app.view.clip_to_stage)),
                    row(tr!("Preview Through Camera"), "x:camera_preview", "", true, Some(app.camera_preview)),
                ]);
                let mut modes: Vec<Value> = crate::prefs::RenderMode::ALL
                    .iter()
                    .enumerate()
                    .map(|(i, (mode, name, _))| row(crate::i18n::t(name), &format!("x:render_mode:{i}"), "", true, Some(app.prefs.render_mode == *mode)))
                    .collect();
                if crate::gpu_stage::AVAILABLE {
                    modes.push(sep());
                    for (i, (choice, name, _)) in crate::prefs::StageRenderer::ALL.iter().enumerate() {
                        modes.push(row(crate::i18n::t(name), &format!("x:stage_renderer:{i}"), "", true, Some(app.prefs.stage_renderer == *choice)));
                    }
                }
                if let Some(v) = sub(tr!("Stage Rendering"), modes) {
                    items.push(v);
                }
                items.push(sep());
                registry_items(app, top, cmds, &mut items, false);
            }
            "Control" => {
                registry_items(app, top, cmds, &mut items, false);
                items.extend([
                    sep(),
                    row(if app.playing { tr!("Stop") } else { tr!("Play") }, "x:play", "Enter", true, None),
                    row(tr!("Loop Playback"), "x:loop", "", true, Some(app.looping)),
                    sep(),
                    row(tr!("Mute Sounds"), "x:mute", "", true, Some(app.prefs.sound_muted)),
                    row(tr!("Audio Scrubbing"), "x:scrub", "", true, Some(app.prefs.audio_scrubbing)),
                ]);
            }
            "Window" => {
                registry_items(app, top, cmds, &mut items, false);
                let current = app.prefs.workspaces.current.clone();
                let mut ws: Vec<Value> = Vec::new();
                for (i, key) in app.prefs.workspaces.keys().iter().enumerate() {
                    let name = crate::i18n::t_dyn(crate::dock::Workspaces::name(key)).into_owned();
                    ws.push(row(&name, &format!("x:workspace:{i}"), "", true, Some(*key == current)));
                }
                ws.push(sep());
                ws.push(row(tr!("Save Workspace…"), "x:workspace_save", "", true, None));
                ws.push(row(tr!("Manage Workspaces…"), "x:workspace_manage", "", true, None));
                let name = crate::i18n::t_dyn(crate::dock::Workspaces::name(&current)).into_owned();
                ws.push(row(&tr!("Reset “{name}”", name = name), "x:workspace_reset", "", true, None));
                if let Some(v) = sub(tr!("Workspace"), ws) {
                    items.push(v);
                }
                items.push(sep());
                for (i, p) in crate::dock::Panel::ALL.iter().enumerate() {
                    let key = app.keymap.primary(p.action()).unwrap_or("");
                    items.push(row(crate::i18n::t(p.label()), &format!("x:panel:{i}"), key, true, Some(app.panel_visible(*p))));
                }
                items.push(row(if app.hidden_panels.is_some() { tr!("Show Panels") } else { tr!("Hide Panels") }, "x:hide_panels", app.keymap.primary("view.hide_panels").unwrap_or(""), true, None));
                items.push(row(tr!("Brush Library"), "x:brush_library", "", true, Some(app.brush_lib.open)));
                items.push(sep());
                items.push(row(tr!("Next Document"), "x:doc_next", "Ctrl+Tab", true, None));
                items.push(row(tr!("Previous Document"), "x:doc_prev", "Ctrl+Shift+Tab", true, None));
                for t in crate::tabs::infos(app) {
                    items.push(row(&t.name, &format!("x:doc:{}", t.id), "", true, Some(t.active)));
                }
            }
            "Help" => {
                items.extend([
                    row(tr!("User Guide"), "x:guide", "", true, None),
                    row(tr!("Help for This"), "x:help_this", "F1", true, None),
                    row(tr!("Search the User Guide"), "x:guide_search", "", true, None),
                    sep(),
                    row(tr!("Command Palette…"), "x:palette", "Ctrl+K", true, None),
                    row(tr!("Keyboard Shortcuts"), "x:shortcuts", "Ctrl+Alt+Shift+K", true, None),
                    sep(),
                    row(tr!("Licenses & Notices"), "x:licenses", "", true, None),
                    row(tr!("About Animate"), "x:about", "", true, None),
                ]);
            }
            _ => {
                registry_items(app, top, cmds, &mut items, top == "File");
                if top == "File" && platform::OS != Os::Mac && !platform::WEB {
                    items.push(sep());
                    items.push(row(tr!("Exit"), "x:quit", "Ctrl+Q", true, None));
                }
                if top == "Edit" && platform::OS != Os::Mac {
                    items.push(sep());
                    items.push(row(tr!("Preferences…"), "x:prefs", "Ctrl+U", true, None));
                }
            }
        }
        // Two separators in a row, or one at an end, would show as empty rows.
        let mut clean: Vec<Value> = Vec::new();
        for v in items {
            let is_sep = v.get("separator").is_some();
            if is_sep && (clean.is_empty() || clean.last().is_some_and(|l| l.get("separator").is_some())) {
                continue;
            }
            clean.push(v);
        }
        while clean.last().is_some_and(|l| l.get("separator").is_some()) {
            clean.pop();
        }
        if !clean.is_empty() {
            menus.push(json!({"title": crate::i18n::t(top), "items": clean}));
        }
    }
    menus
}

/// Runs what the top bar chose.
fn run(app: &mut App, ctx: &egui::Context, id: &str, cmds: &[CommandSpec]) {
    // The journey (and the top bar's Quit) writes the bare id `app.quit` to the FIFO, not `x:quit`.
    if id == "app.quit" {
        crate::tabs::quit(app);
        return;
    }
    if let Some(reg) = id.strip_prefix("c:") {
        if let Some(spec) = cmds.iter().find(|c| c.id == reg) {
            app.invoke(spec.id);
        }
        return;
    }
    let Some(x) = id.strip_prefix("x:") else { return };
    let (name, arg) = x.split_once(':').map_or((x, ""), |(a, b)| (a, b));
    let canvas = app.stage_cache.canvas;
    let center = canvas.center();
    let ppp = ctx.pixels_per_point();
    match name {
        "start" => crate::start::open(app),
        "close" => crate::tabs::close_active(app),
        "close_all" => crate::tabs::close_all(app),
        "quit" => crate::tabs::quit(app),
        "prefs" => app.open_prefs(),
        "recent" => {
            if let Ok(i) = arg.parse::<usize>() {
                crate::recent::open_or_run(app, "file.open_recent", json!({"index": i}));
            }
        }
        "recent_clear" => crate::recent::open_or_run(app, "prefs.recent_clear", json!({})),
        "export" => crate::plugin_export_ui::open(app, arg),
        "plugin" => crate::plugins_ui::run_or_ask(app, arg),
        "macro" => crate::macros_ui::run_saved(app, arg),
        "zoom_in" => app.zoom_by(canvas, center, 1.5, ppp),
        "zoom_out" => app.zoom_by(canvas, center, 1.0 / 1.5, ppp),
        "fit" => app.view.fit = true,
        "zoom_100" => app.zoom_about(canvas, center, 1.0 / ppp, ppp),
        "onion" => crate::onion::toggle_ghosts(app),
        "edit_multiple" => crate::onion::toggle_edit_multiple(app),
        "parenting" => crate::parenting::toggle_view(app),
        "clip_stage" => app.view.clip_to_stage = !app.view.clip_to_stage,
        "camera_preview" => app.toggle_camera_preview(),
        "render_mode" => {
            if let Some((mode, _, _)) = arg.parse::<usize>().ok().and_then(|i| crate::prefs::RenderMode::ALL.get(i).copied()) {
                let mut p = app.prefs.clone();
                p.render_mode = mode;
                app.set_prefs(ctx, p);
            }
        }
        "stage_renderer" => {
            if let Some((choice, _, _)) = arg.parse::<usize>().ok().and_then(|i| crate::prefs::StageRenderer::ALL.get(i).copied()) {
                let mut p = app.prefs.clone();
                p.stage_renderer = choice;
                app.set_prefs(ctx, p);
            }
        }
        "play" => app.toggle_play(),
        "loop" => app.looping = !app.looping,
        "mute" => {
            app.prefs.sound_muted = !app.prefs.sound_muted;
            app.save_prefs();
        }
        "scrub" => {
            app.prefs.audio_scrubbing = !app.prefs.audio_scrubbing;
            app.save_prefs();
        }
        "workspace" => {
            let current = app.prefs.workspaces.current.clone();
            if let Some(key) = arg.parse::<usize>().ok().and_then(|i| app.prefs.workspaces.keys().get(i).cloned())
                && key != current
            {
                app.switch_workspace(&key);
            }
        }
        "workspace_save" => app.prompt = Some(crate::app::Prompt { title: tr_noop!("Save Workspace"), cmd: "view.save_workspace", key: "name", text: String::new(), focus: true }),
        "workspace_manage" => crate::workspaces_window::open(app),
        "workspace_reset" => app.reset_workspace(),
        "panel" => {
            if let Some(p) = arg.parse::<usize>().ok().and_then(|i| crate::dock::Panel::ALL.get(i).copied()) {
                app.window_menu_panel(p);
            }
        }
        "hide_panels" => app.toggle_hide_panels(),
        "brush_library" => crate::brush_panel::toggle(app),
        "doc_next" => crate::tabs::step(app, true),
        "doc_prev" => crate::tabs::step(app, false),
        "doc" => {
            if let Ok(n) = arg.parse::<u64>() {
                crate::tabs::activate_id(app, n);
            }
        }
        "guide" => app.open_user_guide(),
        "help_this" => crate::context_help::help_for_this(app, ctx, false),
        "guide_search" => app.open_guide_search(),
        "palette" => app.palette = Some(crate::dialogs::Palette::default()),
        "shortcuts" => app.show_shortcuts = true,
        "licenses" => app.show_licenses = true,
        "about" => app.show_about = true,
        _ => {}
    }
    ctx.request_repaint();
}
