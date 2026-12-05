//! Application state and the per-frame orchestration: top bar, dock,
//! status bar, overlays, input routing and command dispatch.

use crate::commands::Cmd;
use crate::docstate::DocState;
use crate::icons::{self, Icon};
use crate::keymap::{Binding, Dispatcher, Keymap};
use crate::prefs::{Paths, Prefs};
use crate::selection::{Mode, Selection};
use crate::strings as S;
use crate::theme::{self, Palette, Theme};
use crate::toasts::{ToastKind, Toasts};
use crate::tools::{Tool, ToolState};
use crate::viewdata::{DisplayParams, ViewData};
use egui::{Color32, Key, Modifiers, RichText, Ui};
use egui_dock::{DockArea, DockState, NodeIndex, TabViewer};
use newtopo_core::doc::LayerId;
use newtopo_core::ops::Op;
use newtopo_kernel::BodyId;
use newtopo_render::synth::SynthBody;
use newtopo_render::{OrbitCamera, OverlayColors, RenderScene};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tab {
    Outliner,
    Viewport,
    Tool,
    Stats,
    History,
    Rename,
    Bridge,
    Uv,
}

impl Tab {
    pub fn title(self) -> &'static str {
        match self {
            Tab::Outliner => S::TAB_OUTLINER,
            Tab::Viewport => S::TAB_VIEWPORT,
            Tab::Tool => S::TAB_TOOL,
            Tab::Stats => S::TAB_STATS,
            Tab::History => S::TAB_HISTORY,
            Tab::Rename => S::TAB_RENAME,
            Tab::Bridge => S::TAB_BRIDGE,
            Tab::Uv => S::TAB_UV,
        }
    }
}

pub fn default_layout() -> DockState<Tab> {
    let mut d = DockState::new(vec![Tab::Viewport]);
    let s = d.main_surface_mut();
    let [center, _left] = s.split_left(NodeIndex::root(), 0.17, vec![Tab::Outliner]);
    let [_center, right] = s.split_right(center, 0.75, vec![Tab::Tool]);
    s.split_below(right, 0.5, vec![Tab::Stats, Tab::History]);
    d
}

/// The synthetic sample model shown when there is no scene.
pub struct Demo {
    pub bodies: Vec<SynthBody>,
    pub layers: Vec<(String, LayerId)>,
}

impl Demo {
    pub fn new() -> Self {
        let bodies = newtopo_render::synth::demo_bodies();
        let mut layers: Vec<(String, LayerId)> = Vec::new();
        for b in &bodies {
            if !layers.iter().any(|(n, _)| *n == b.layer) {
                let id = LayerId(layers.len() as u32);
                layers.push((b.layer.clone(), id));
            }
        }
        Demo { bodies, layers }
    }
}

#[derive(Clone, Debug)]
pub struct Isolate {
    pub original: Vec<BodyId>,
    /// None = all of `original`; Some(i) = only `original[i]`.
    pub step: Option<usize>,
}

/// Viewport-related state.
pub struct ViewState {
    pub camera: OrbitCamera,
    pub preview: bool,
    pub wireframe: bool,
    pub flat: bool,
    pub hidden: BTreeSet<BodyId>,
    pub isolate: Option<Isolate>,
    pub visible_only: bool,
    pub needs_frame: bool,
    pub rect: egui::Rect,
    /// The viewport was drawn this frame (`rect` is current).
    pub shown: bool,
    /// The tool status pill drawn this frame, for toast placement.
    pub chip_rect: Option<egui::Rect>,
    /// While previewing: show Before | After side by side (same camera).
    pub compare: bool,
    /// Preview-mode setting to restore when an auto-fill compare ends.
    pub compare_restore_preview: Option<bool>,
    /// A named view switched the camera to orthographic; the next orbit
    /// switches it back to perspective.
    pub auto_ortho: bool,
}

impl Default for ViewState {
    fn default() -> Self {
        ViewState {
            camera: OrbitCamera::default(),
            preview: false,
            wireframe: true,
            flat: false,
            hidden: BTreeSet::new(),
            isolate: None,
            visible_only: false,
            needs_frame: true,
            rect: egui::Rect::NOTHING,
            shown: false,
            chip_rect: None,
            compare: false,
            compare_restore_preview: None,
            auto_ortho: false,
        }
    }
}

/// App-side layer/lock state the facade has no ops for yet.
#[derive(Default)]
pub struct LocalOverrides {
    pub layer_hidden: BTreeSet<LayerId>,
    pub layer_locked: BTreeSet<LayerId>,
    pub body_locked: BTreeSet<BodyId>,
    pub body_hidden_demo: BTreeSet<BodyId>,
}

#[derive(Clone, Debug)]
pub enum DockAction {
    Toggle(Tab),
    Focus(Tab),
    ResetLayout,
    HidePanels(bool),
}

/// A pending action that needs the scene saved or discarded first.
#[derive(Clone, Debug)]
pub enum PendingAfterPrompt {
    New,
    Open(Option<PathBuf>),
    Quit,
}

#[derive(Clone, Debug)]
pub struct Confirm {
    pub title: String,
    pub body: String,
    /// Re-applied with `confirmed: true` (as one step when several).
    pub ops: Vec<Op>,
}

#[derive(Default)]
pub struct UiState {
    /// A text field had keyboard focus at the end of the last frame.
    pub was_typing: bool,
    pub palette: crate::palette::PaletteState,
    pub key_capture: Option<crate::palette::KeyCapture>,
    pub prefs_open: bool,
    pub prefs_tab: crate::prefs_ui::PrefsTab,
    pub keymap_filter: String,
    pub confirm: Option<Confirm>,
    pub unsaved_prompt: Option<PendingAfterPrompt>,
    pub recovery: Vec<PathBuf>,
    pub about_open: bool,
    pub dock_actions: Vec<DockAction>,
    pub panels_hidden: bool,
    pub focus_outliner_search: bool,
    pub outliner: crate::panels::OutlinerState,
    pub rename: crate::studio::RenameState,
    pub uv: crate::studio::UvOptions,
    pub bridge: crate::studio::BridgeUi,
    pub export: Option<crate::jobs::ExportDialog>,
    pub import_list: Option<crate::jobs::ImportList>,
    pub import_report: Option<crate::jobs::ImportReport>,
    /// The app modal drawn in the last frame (what Esc dismisses).
    pub shown_modal: Option<crate::jobs::Modal>,
    pub warned_engine: bool,
    /// The problem-report dialog (SPEC §5.11).
    pub report: Option<crate::report::ui::ReportDialog>,
    /// Statistics counted from the view data (see
    /// `AppState::cached_topo_stats`): the whole view, and the selection.
    pub topo_stats_total: Option<(crate::panels::TopoStatsKey, newtopo_core::MeshStats)>,
    pub topo_stats_sel: Option<(crate::panels::TopoStatsKey, newtopo_core::MeshStats)>,
}

pub struct AppState {
    pub paths: Paths,
    pub prefs: Prefs,
    pub keymap: Keymap,
    pub themes: Vec<Theme>,
    pub theme: Theme,
    pub pal: Palette,
    pub theme_applied: Option<(String, u32, bool)>,
    pub doc: DocState,
    pub demo: Option<Demo>,
    pub view: ViewState,
    pub sel: Selection,
    pub mode: Mode,
    /// CAD or mesh editing (SPEC §9.5).
    pub edit: crate::meshmode::EditMode,
    pub mm: crate::meshmode::MeshState,
    pub tool: ToolState,
    pub ui: UiState,
    pub toasts: Toasts,
    pub dispatcher: Dispatcher,
    pub local: LocalOverrides,
    pub vd: ViewData,
    vd_key: Option<(u64, DisplayParams, bool)>,
    /// `vd` was built without an engine failure, so it holds every body
    /// and may be patched in place instead of built again.
    vd_complete: bool,
    pub vd_rev: u64,
    /// The view of the document before the open preview, for the compare
    /// split: (the document it shows and the display settings it was built
    /// with, data, render revision).
    pub before_vd: Option<((crate::docstate::DocOf, DisplayParams), ViewData, u64)>,
    /// The document revision `before_vd` was built at. A build the engine
    /// failed in is reused only at that revision; the next preview step
    /// tries again.
    before_vd_at: u64,
    pub overlay: Arc<RenderScene>,
    pub overlay_sig: u64,
    pub overlay_rev: u64,
    pub hover: Option<crate::viewport::Hover>,
    pub ui_pointer: Option<egui::Pos2>,
    /// Rules copied with Ctrl+C (SPEC §6.13).
    pub clipboard: Option<newtopo_core::link::Clipboard>,
    /// Autosave files written or recovered by this session.
    pub owned_autosaves: BTreeSet<PathBuf>,
    /// Bodies that can't be selected (see [`AppState::is_locked`]).
    pub locked: BTreeSet<BodyId>,
    /// Selection before the last key command (double-press support).
    pub sel_before_key: Option<Selection>,
    pub drag: Option<crate::viewport::DragState>,
    pub jobs: crate::jobs::Jobs,
    /// The long computation running off the UI thread (SPEC §5.12).
    pub compute: crate::compute::Compute,
    pub updates: crate::update::UpdateUi,
    pub time: f64,
    pub next_autosave: f64,
    pub last_title: String,
    pub dirty_settings: bool,
    pub quit: bool,
    pub screenshot_mode: bool,
    pub gpu_ok: bool,
    /// This session's steps, for problem reports.
    pub session: crate::report::Session,
    /// Failures the report dialog was already offered for (once each).
    pub reported: BTreeSet<(String, Option<String>)>,
    /// The graphics adapter, for "PC details".
    pub gpu_info: Option<crate::report::system::GpuInfo>,
    /// Window scale of the last frame, for "PC details".
    pub display: crate::report::system::Display,
    /// Report links opened (screenshot and test runs only record them).
    pub opened_urls: Vec<String>,
    /// The previous session's crash, offered after the recovery dialog.
    pub previous_crash: Option<crate::report::crash::PreviousCrash>,
}

impl AppState {
    /// The last session ended in this crash: offer a report for it once the
    /// recovery dialog (which has priority) is done.
    pub fn offer_previous_crash(&mut self, p: crate::report::crash::PreviousCrash) {
        log::warn!(
            "the previous session ended in a crash: {}",
            p.failure.message
        );
        self.reported.insert(p.failure.key());
        self.previous_crash = Some(p);
    }
}

pub struct App {
    pub st: AppState,
    pub dock: DockState<Tab>,
    pub dock_saved: Option<DockState<Tab>>,
}

impl App {
    pub fn new(ctx: &egui::Context, paths: Paths, gpu_ok: bool, screenshot_mode: bool) -> Self {
        theme::install_fonts(ctx);
        let prefs = if screenshot_mode {
            Prefs::default()
        } else {
            Prefs::load(&paths)
        };
        let keymap = if screenshot_mode {
            Keymap::default()
        } else {
            crate::prefs::load_keymap(&paths)
        };
        let themes = Theme::available(paths.themes_dir().as_deref());
        let theme = themes
            .iter()
            .find(|t| t.name == prefs.theme)
            .cloned()
            .unwrap_or_else(Theme::builtin_dark);
        let pal = theme.palette();
        let dock = if screenshot_mode {
            default_layout()
        } else {
            load_layout(paths.file("layout.json").as_deref())
        };
        let recovery = if screenshot_mode {
            vec![]
        } else {
            crate::jobs::find_recoverable(&paths, &prefs)
        };
        let mut st = AppState {
            paths,
            prefs,
            keymap,
            themes,
            theme,
            pal,
            theme_applied: None,
            doc: DocState::default(),
            demo: None,
            view: ViewState::default(),
            sel: Selection::default(),
            mode: Mode::Object,
            edit: crate::meshmode::EditMode::Cad,
            mm: Default::default(),
            tool: ToolState::default(),
            ui: UiState::default(),
            toasts: Toasts::default(),
            dispatcher: Dispatcher::default(),
            local: LocalOverrides::default(),
            vd: ViewData::default(),
            vd_key: None,
            vd_complete: false,
            vd_rev: newtopo_render::egui_viewport::next_revision(),
            before_vd: None,
            before_vd_at: 0,
            overlay: Arc::new(RenderScene::default()),
            overlay_sig: 0,
            overlay_rev: newtopo_render::egui_viewport::next_revision(),
            hover: None,
            ui_pointer: None,
            sel_before_key: None,
            clipboard: None,
            locked: BTreeSet::new(),
            owned_autosaves: BTreeSet::new(),
            drag: None,
            jobs: Default::default(),
            // Screenshot runs and tests finish every computation inside the
            // call that starts it.
            compute: crate::compute::Compute::new(screenshot_mode),
            updates: Default::default(),
            time: 0.0,
            next_autosave: 0.0,
            last_title: String::new(),
            dirty_settings: false,
            quit: false,
            screenshot_mode,
            gpu_ok,
            session: Default::default(),
            reported: BTreeSet::new(),
            gpu_info: None,
            display: Default::default(),
            opened_urls: Vec::new(),
            previous_crash: None,
        };
        st.ui.recovery = recovery;
        st.view.camera.up = st.prefs.up;
        App {
            st,
            dock,
            dock_saved: None,
        }
    }

    /// One frame. `ui` is the root ui of the window.
    pub fn frame(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let st = &mut self.st;
        st.time = ctx.input(|i| i.time);
        // Closing the window with unsaved work asks first.
        if ctx.input(|i| i.viewport().close_requested())
            && st.doc.is_dirty()
            && !st.quit
            && !st.screenshot_mode
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if st.ui.unsaved_prompt.is_none() {
                st.request(PendingAfterPrompt::Quit);
            }
        }
        st.ensure_theme(&ctx);
        st.display = crate::report::system::Display {
            pixels_per_point: ctx.pixels_per_point(),
            native: ctx.input(|i| i.viewport().native_pixels_per_point),
            ui_scale: st.prefs.ui_scale,
        };
        // Computations first: a finished one frees what jobs wait for (a
        // held import).
        st.poll_compute(&ctx);
        st.poll_iso(&ctx);
        st.poll_jobs(&ctx);
        if let Some(wake) = st.poll_failures() {
            ctx.request_repaint_after(wake);
        }
        st.poll_update(&ctx);
        st.view.shown = false;
        st.view.chip_rect = None;
        st.handle_dropped_files(&ctx);
        st.handle_input(&ctx);

        st.top_bar(ui);
        st.status_bar(ui);

        let dstyle = theme::dock_style(ui.style(), &st.pal);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(st.pal.bg)
                    .inner_margin(egui::Margin {
                        left: 4,
                        right: 4,
                        top: 2,
                        bottom: 0,
                    }),
            )
            .show(ui, |ui| {
                DockArea::new(&mut self.dock)
                    .style(dstyle)
                    .show_add_buttons(false)
                    .show_leaf_collapse_buttons(false)
                    .show_leaf_close_all_buttons(false)
                    .show_inside(ui, &mut Viewer { st: &mut self.st });
            });

        let st = &mut self.st;
        st.overlays(&ctx);
        st.toasts.show(
            &ctx,
            &st.pal,
            st.time,
            st.view.shown.then_some(st.view.rect),
            st.view.chip_rect,
        );

        // Dock actions queued during the frame.
        let actions = std::mem::take(&mut st.ui.dock_actions);
        for a in actions {
            match a {
                DockAction::Toggle(tab) => match self.dock.find_tab(&tab) {
                    Some(path) => {
                        self.dock.remove_tab(path);
                    }
                    None => open_tab(&mut self.dock, tab),
                },
                DockAction::Focus(tab) => match self.dock.find_tab(&tab) {
                    Some(path) => {
                        let _ = self.dock.set_active_tab(path);
                    }
                    None => open_tab(&mut self.dock, tab),
                },
                DockAction::ResetLayout => {
                    self.dock = default_layout();
                    self.dock_saved = None;
                    self.st.ui.panels_hidden = false;
                }
                DockAction::HidePanels(hide) => {
                    if hide && self.dock_saved.is_none() {
                        self.dock_saved = Some(self.dock.clone());
                        self.dock
                            .main_surface_mut()
                            .retain_tabs(|t| *t == Tab::Viewport);
                    } else if !hide && let Some(saved) = self.dock_saved.take() {
                        self.dock = saved;
                    }
                    self.st.ui.panels_hidden = hide;
                }
            }
            self.st.dirty_settings = true;
        }

        let st = &mut self.st;
        st.autosave_tick(&ctx);
        // A wheel gesture ends after 400 ms without ticks (SPEC §4.7); not
        // while its last tick still computes (the gesture lives in the
        // computation's scene until it is taken).
        if let Some(t) = st.tool.wheel_last {
            if st.compute.busy() || st.compute.held.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            } else if st.time - t > crate::tools::COALESCE_SECS {
                st.doc.end_gesture();
                st.tool.wheel_last = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            }
        }
        let title = format!(
            "{}{} — {}",
            st.doc.title(),
            if st.doc.is_dirty() || (st.doc.has_scene() && st.doc.path.is_none()) {
                " •"
            } else {
                ""
            },
            S::APP_NAME
        );
        if title != st.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            st.last_title = title;
        }
        if st.dirty_settings && !st.screenshot_mode && !ctx.input(|i| i.pointer.any_down()) {
            st.prefs.save(&st.paths);
            crate::prefs::save_keymap(&st.paths, &st.keymap);
            let layout = self.dock_saved.as_ref().unwrap_or(&self.dock);
            crate::prefs::save_json(
                st.paths.file("layout.json").as_deref(),
                &Some(layout.clone()),
            );
            st.dirty_settings = false;
        }
        if st.quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        st.ui.was_typing = ctx.egui_wants_keyboard_input();
        // A computation or view worker started anywhere in this frame
        // (input, held input replayed, a hover refresh) is looked at again
        // soon: nothing else may wake an idle window (SPEC §5.12).
        if st.compute.needs_polling() {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        }
    }

    pub fn on_exit(&mut self) {
        let st = &mut self.st;
        // Read before the scene may be let go below (no scene reads as
        // clean).
        let dirty = st.doc.is_dirty();
        // Quitting during a computation (SPEC §5.12): its result is
        // dropped. A worker may be inside a kernel call; dropping the scene
        // here would unload its bodies through that busy kernel and hold
        // the exit, so the process lets it go with everything else.
        if !st.compute.kernel_free() {
            std::mem::forget(st.doc.scene.take());
        }
        if st.screenshot_mode {
            return;
        }
        st.prefs.save(&st.paths);
        crate::prefs::save_keymap(&st.paths, &st.keymap);
        let layout = self.dock_saved.as_ref().unwrap_or(&self.dock);
        crate::prefs::save_json(
            st.paths.file("layout.json").as_deref(),
            &Some(layout.clone()),
        );
        // Keep the autosave if work is unsaved (the window can close
        // without the prompt when the OS kills it).
        if !dirty {
            crate::jobs::remove_autosaves(st);
        }
        log::info!("newtopo exiting");
        // The session `main` activated (none in capture and test runs).
        crate::report::crash::end_session();
    }
}

/// Load the saved dock layout, falling back to the default when it is
/// missing or broken. A broken file is kept as `layout.json.bak`.
fn load_layout(path: Option<&std::path::Path>) -> DockState<Tab> {
    // Rects of never-drawn nodes are NaN, which JSON writes as null; read
    // them back as zero instead of rejecting the whole layout.
    fn nan_rects(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(o) => {
                for (k, x) in o.iter_mut() {
                    if (k == "x" || k == "y") && x.is_null() {
                        *x = serde_json::json!(0.0);
                    } else {
                        nan_rects(x);
                    }
                }
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(nan_rects),
            _ => {}
        }
    }
    let saved: Option<DockState<Tab>> = path
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| {
            let mut v: serde_json::Value = serde_json::from_str(&s).ok()?;
            nan_rects(&mut v);
            serde_json::from_value::<Option<DockState<Tab>>>(v)
                .ok()
                .flatten()
        });
    let unreadable = saved.is_none() && path.is_some_and(|p| p.exists());
    match saved {
        Some(d) if d.find_tab(&Tab::Viewport).is_some() && layout_usable(&d) => d,
        Some(_) => {
            log::warn!("saved panel layout is broken; using the default");
            if let Some(p) = path {
                let _ = std::fs::rename(p, p.with_extension("json.bak"));
            }
            default_layout()
        }
        None => {
            if unreadable && let Some(p) = path {
                log::warn!("saved panel layout is unreadable; using the default");
                let _ = std::fs::rename(p, p.with_extension("json.bak"));
            }
            default_layout()
        }
    }
}

/// egui_dock trusts its indices and panics on bad ones (focused surface or
/// node out of range, missing children, active tab past the end). Exercise
/// the accessors and a full off-screen layout pass on a copy, catching
/// panics.
pub fn layout_usable(d: &DockState<Tab>) -> bool {
    struct Probe;
    impl TabViewer for Probe {
        type Tab = Tab;
        fn id(&mut self, tab: &mut Tab) -> egui::Id {
            egui::Id::new(("probe", *tab))
        }
        fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
            tab.title().into()
        }
        fn ui(&mut self, _ui: &mut Ui, _tab: &mut Tab) {}
    }
    let mut copy = d.clone();
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _ = copy.focused_leaf();
        let _ = copy.iter_all_tabs().count();
        let _ = copy.find_active_focused();
        let ctx = egui::Context::default();
        for t in 0..2 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                time: Some(t as f64 * 0.1),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                DockArea::new(&mut copy).show_inside(ui, &mut Probe);
            });
            out.textures_delta.clear();
        }
    }))
    .is_ok();
    std::panic::set_hook(hook);
    ok
}

fn open_tab(dock: &mut DockState<Tab>, tab: Tab) {
    // Open studio panels next to the tool panel when it exists.
    if let Some((surface, node, _)) = dock
        .find_tab(&Tab::Tool)
        .map(|p| (p.surface, p.node, p.tab))
        && let Ok(leaf) = dock.leaf_mut(egui_dock::NodePath { surface, node })
    {
        leaf.append_tab(tab);
        let n = leaf.tabs.len();
        let _ = leaf.set_active_tab(egui_dock::TabIndex(n - 1));
        return;
    }
    dock.push_to_focused_leaf(tab);
}

struct Viewer<'a> {
    st: &'a mut AppState,
}

impl TabViewer for Viewer<'_> {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::new(("tab", *tab))
    }

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        let t = match tab {
            Tab::Tool if self.st.in_mesh_mode() => "Mesh tools".to_string(),
            Tab::Tool => self.st.tool.active.title().to_string(),
            t => t.title().to_string(),
        };
        t.into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Tab) {
        match tab {
            Tab::Viewport => self.st.viewport_ui(ui),
            Tab::Outliner => self.st.outliner_ui(ui),
            Tab::Tool => self.st.tool_panel_ui(ui),
            Tab::Stats => self.st.stats_ui(ui),
            Tab::History => self.st.history_ui(ui),
            Tab::Rename => self.st.rename_ui(ui),
            Tab::Bridge => self.st.bridge_ui(ui),
            Tab::Uv => self.st.uv_ui(ui),
        }
    }

    fn tab_style_override(
        &self,
        tab: &Tab,
        global: &egui_dock::TabStyle,
    ) -> Option<egui_dock::TabStyle> {
        (*tab == Tab::Viewport).then(|| {
            let mut s = global.clone();
            s.tab_body.inner_margin = egui::Margin::ZERO;
            s
        })
    }

    fn is_closeable(&self, tab: &Tab) -> bool {
        !matches!(tab, Tab::Viewport)
    }

    fn clear_background(&self, tab: &Tab) -> bool {
        !matches!(tab, Tab::Viewport)
    }

    fn scroll_bars(&self, tab: &Tab) -> [bool; 2] {
        match tab {
            Tab::Viewport | Tab::Outliner => [false, false],
            _ => [false, true],
        }
    }
}

impl AppState {
    pub fn colors(&self) -> OverlayColors {
        let mut c = self
            .prefs
            .overlay
            .clone()
            .unwrap_or_else(|| self.theme.overlay.clone());
        if self.in_mesh_mode() {
            // The selection takes the mesh-mode amber.
            let [r, g, b, _] = self.pal.mesh_accent.to_normalized_gamma_f32();
            c.selection = [r, g, b, 1.0];
        }
        c
    }

    fn ensure_theme(&mut self, ctx: &egui::Context) {
        let mesh = self.in_mesh_mode();
        let key = (
            self.theme.name.clone(),
            (self.prefs.ui_scale * 100.0) as u32,
            mesh,
        );
        if self.theme_applied.as_ref() != Some(&key) {
            // Mesh editing swaps the accent for amber (SPEC §9.5).
            let t = if mesh {
                self.theme.for_mesh_mode()
            } else {
                self.theme.clone()
            };
            theme::apply(ctx, &t, self.prefs.ui_scale);
            self.pal = t.palette();
            self.theme_applied = Some(key);
            self.invalidate_view();
        }
    }

    pub fn set_theme(&mut self, name: &str) {
        if let Some(t) = self.themes.iter().find(|t| t.name == name).cloned() {
            self.theme = t;
            self.prefs.theme = name.to_string();
            self.dirty_settings = true;
        }
    }

    pub fn invalidate_view(&mut self) {
        self.vd_key = None;
    }

    pub fn has_content(&self) -> bool {
        self.doc.has_scene() || self.demo.is_some()
    }

    pub fn is_demo(&self) -> bool {
        !self.doc.has_scene() && self.demo.is_some()
    }

    /// Show a toast; warnings and errors also go to the log (cleaned of
    /// folders, see [`crate::report::clean`]).
    pub fn toast(&mut self, kind: ToastKind, msg: impl Into<String>) {
        let msg = msg.into();
        match kind {
            ToastKind::Error => log::error!("{msg}"),
            ToastKind::Warn => log::warn!("{msg}"),
            ToastKind::Info => {}
        }
        self.toasts.push(kind, msg, self.time);
    }

    /// Show `shown` and log `logged` instead (at the toast's level), for
    /// toasts that name a file's folder or full path: the log gets a line
    /// with the file name only.
    pub fn toast_log(&mut self, kind: ToastKind, shown: impl Into<String>, logged: &str) {
        match kind {
            ToastKind::Error => log::error!("{logged}"),
            ToastKind::Warn => log::warn!("{logged}"),
            ToastKind::Info => log::info!("{logged}"),
        }
        self.toasts.push(kind, shown, self.time);
    }

    /// Bodies hidden by the eye toggles, layers, or isolate.
    pub fn effective_hidden(&self) -> BTreeSet<BodyId> {
        let mut h = self.view.hidden.clone();
        h.extend(self.local.body_hidden_demo.iter().copied());
        let hidden_layers: BTreeSet<LayerId> = self
            .layer_rows()
            .into_iter()
            .filter(|l| !l.visible)
            .map(|l| l.id)
            .collect();
        for b in self.body_rows() {
            if hidden_layers.contains(&b.layer) || !b.visible {
                h.insert(b.id);
            }
        }
        if let Some(iso) = &self.view.isolate {
            let keep: BTreeSet<BodyId> = match iso.step {
                None => iso.original.iter().copied().collect(),
                Some(i) => iso.original.get(i).copied().into_iter().collect(),
            };
            for b in self.body_rows() {
                if !keep.contains(&b.id) {
                    h.insert(b.id);
                }
            }
        }
        h
    }

    /// Locked objects (own lock or a locked layer); cached per frame
    /// because picking asks once per triangle.
    pub fn is_locked(&self, body: BodyId) -> bool {
        self.locked.contains(&body)
    }

    pub(crate) fn compute_locked(&self) -> BTreeSet<BodyId> {
        let locked_layers: BTreeSet<LayerId> = self
            .layer_rows()
            .into_iter()
            .filter(|l| l.locked)
            .map(|l| l.id)
            .collect();
        self.body_rows()
            .into_iter()
            .filter(|b| b.locked || locked_layers.contains(&b.layer))
            .map(|b| b.id)
            .collect()
    }

    /// Rebuild view data if the document or display settings changed.
    pub fn display_params(&self) -> DisplayParams {
        DisplayParams {
            preview: self.view.preview,
            wireframe: self.view.wireframe,
            // Mesh mode shows the vertices in edge mode too, so it is clear
            // where the edges end.
            show_verts: (self.mode == Mode::Vertex && (!self.view.preview || self.in_mesh_mode()))
                || (self.mode == Mode::Edge && self.in_mesh_mode()),
            mesh: self.in_mesh_mode(),
            show_grid: self.prefs.show_grid,
            up: self.prefs.up,
            hidden: self.effective_hidden(),
            colors: self.colors(),
        }
    }

    /// The compare split's "before" view: the document as it was when the
    /// open preview started. Rebuilt only when the preview changes.
    pub fn ensure_before_view(&mut self) {
        if !self.doc.in_preview() {
            self.before_vd = None;
            return;
        }
        // Evaluating the document before the preview needs the CAD kernel
        // (see `ensure_view_data`).
        if !self.compute.kernel_free() {
            return;
        }
        let params = self.display_params();
        let Some(scene) = self.doc.scene.as_mut() else {
            return;
        };
        // Keyed on the document the preview started from, which the
        // preview's own steps don't change (an import into it makes a new
        // snapshot), not on the revision every preview step moves.
        let Some(base) = crate::docstate::guard(|| scene.preview_base_arc())
            .ok()
            .flatten()
        else {
            return;
        };
        let key = (crate::docstate::DocOf(base), params.clone());
        if self.before_vd.as_ref().is_some_and(|(k, vd, _)| {
            *k == key && (vd.error.is_none() || self.before_vd_at == self.doc.revision)
        }) {
            return;
        }
        let mesh = params.mesh;
        let vd = crate::docstate::guard(|| {
            scene.with_preview_base(|s| {
                if mesh {
                    // Mesh editing: the meshes as they were, drawn like
                    // the "after" half.
                    let before: std::collections::BTreeMap<_, _> = s
                        .body_ids()
                        .into_iter()
                        .filter_map(|b| Some((b, s.editable_mesh(b).ok()?)))
                        .collect();
                    crate::viewdata::from_meshes(s, &before, &params)
                } else {
                    crate::viewdata::from_scene(s, &params)
                }
            })
        })
        .ok()
        .flatten();
        self.before_vd = vd.map(|v| (key, v, newtopo_render::egui_viewport::next_revision()));
        self.before_vd_at = self.doc.revision;
    }

    pub fn ensure_view_data(&mut self) {
        self.locked = self.compute_locked();
        let params = self.display_params();
        let key = (self.doc.revision, params.clone(), self.demo.is_some());
        if self.vd_key.as_ref() == Some(&key) {
            return;
        }
        // Building the view asks the CAD kernel (Connect arrows), which a
        // running computation may hold for long (SPEC §5.12): a display
        // change shows once it ends. The document can't change meanwhile.
        if !self.compute.kernel_free() {
            return;
        }
        // Only the vertex dots differ (a component mode switch): the dots are
        // the view's vertices, so they are added or dropped in place. Not
        // after an engine failure, which left the view incomplete.
        if self.vd_complete
            && let Some((rev, old, demo)) = &self.vd_key
            && (*rev, *demo) == (key.0, key.2)
            && (DisplayParams {
                show_verts: params.show_verts,
                ..old.clone()
            }) == params
        {
            self.vd.set_vertex_dots(params.show_verts, &params.colors);
            self.view_data_replaced(key);
            return;
        }
        if params.mesh {
            self.ensure_meshes();
        }
        self.vd = if let Some(scene) = self.doc.scene.as_mut() {
            if params.mesh {
                crate::viewdata::from_meshes(scene, &self.mm.meshes, &params)
            } else {
                crate::viewdata::from_scene(scene, &params)
            }
        } else if let Some(demo) = &self.demo {
            crate::viewdata::from_demo(&demo.bodies, &params)
        } else {
            ViewData::default()
        };
        self.vd_complete = self.vd.error.is_none();
        if let Some(e) = self.vd.error.take()
            && !self.ui.warned_engine
        {
            self.ui.warned_engine = true;
            self.toast(ToastKind::Warn, e);
        }
        self.view_data_replaced(key);
    }

    fn view_data_replaced(&mut self, key: (u64, DisplayParams, bool)) {
        self.vd_key = Some(key);
        self.vd_rev = newtopo_render::egui_viewport::next_revision();
        // Hover and weld-drag hold indices into the old tables.
        self.hover = None;
        if matches!(self.drag, Some(crate::viewport::DragState::Weld { .. })) {
            self.drag = None;
        }
        self.overlay_sig = 0;
    }

    // ------------------------------------------------------------ ops

    /// Apply an op; refusals become toasts or a confirmation dialog. The
    /// op runs off the UI thread ([`crate::compute`]); the outcome is
    /// returned only when it finished within this call (tests and
    /// screenshot runs), otherwise use [`AppState::apply_then`].
    pub fn apply(&mut self, op: Op) -> Option<newtopo_core::ops::OpOutcome> {
        self.run_ops(vec![op], false, None)
            .and_then(|o| o.into_iter().next())
    }

    /// Apply an op and run `then` once it was accepted.
    pub fn apply_then(
        &mut self,
        op: Op,
        then: impl FnOnce(&mut AppState, &newtopo_core::ops::OpOutcome) + 'static,
    ) {
        self.run_ops(
            vec![op],
            false,
            Some(Box::new(move |st: &mut AppState, o: &[_]| then(st, &o[0]))),
        );
    }

    /// Apply several ops as one undo step. Returns how many were accepted
    /// (when it finished within this call; see [`AppState::apply`]).
    pub fn apply_group(&mut self, ops: Vec<Op>) -> (usize, u32) {
        self.apply_group_ex(ops, false)
    }

    /// [`AppState::apply_group`]; with `coalesced`, the group joins the open
    /// wheel gesture's undo step.
    pub fn apply_group_ex(&mut self, ops: Vec<Op>, coalesced: bool) -> (usize, u32) {
        self.run_ops(ops, coalesced, None)
            .map(|outs| (outs.len(), outs.iter().map(|o| o.lines_added).sum()))
            .unwrap_or((0, 0))
    }

    /// [`AppState::apply_group_ex`], running `then` with the outcomes once
    /// the group was accepted.
    pub fn apply_group_then(
        &mut self,
        ops: Vec<Op>,
        coalesced: bool,
        then: impl FnOnce(&mut AppState, &[newtopo_core::ops::OpOutcome]) + 'static,
    ) {
        self.run_ops(ops, coalesced, Some(Box::new(then)));
    }

    /// Apply `ops` (one: as itself; several: as one undo step, all or
    /// nothing) on a fork of the scene off the UI thread. Accepted, the
    /// fork becomes the scene; refused, cancelled or failed, it is dropped
    /// and the scene is exactly as before. Returns the outcomes when the
    /// work finished within this call.
    #[allow(clippy::type_complexity)]
    fn run_ops(
        &mut self,
        ops: Vec<Op>,
        coalesced: bool,
        then: Option<Box<dyn FnOnce(&mut AppState, &[newtopo_core::ops::OpOutcome])>>,
    ) -> Option<Vec<newtopo_core::ops::OpOutcome>> {
        if ops.is_empty() {
            return None;
        }
        if self.is_demo() {
            self.toast(ToastKind::Info, S::TOAST_DEMO_READONLY);
            return None;
        }
        if !self.doc.has_scene() {
            self.toast(ToastKind::Info, S::TOAST_NO_SCENE);
            return None;
        }
        if self.refuse_if_busy() {
            return None;
        }
        let group = ops.len() > 1;
        if group && !coalesced {
            // All or nothing, one undo step of its own.
            self.doc.end_gesture();
        }
        // Mesh changes are previewed and written only on Apply.
        let preview = ops.iter().any(|o| o.changes_mesh());
        let label = crate::report::op_label(&crate::report::op_name(&ops[0]));
        let _action = crate::report::crash::action(label.clone());
        let result = std::rc::Rc::new(std::cell::RefCell::new(None));
        let slot = result.clone();
        let job_ops = ops.clone();
        self.start_compute(
            label,
            move |s: &mut newtopo_core::Scene| {
                if preview {
                    s.begin_preview();
                }
                let r = if group {
                    if coalesced {
                        s.begin_coalesce();
                    }
                    s.apply_all(job_ops)
                } else {
                    let op = job_ops.into_iter().next().expect("one op");
                    if coalesced {
                        s.apply_coalesced(op)
                    } else {
                        s.apply(op)
                    }
                    .map(|o| vec![o])
                };
                if r.is_ok() {
                    // Evaluate here, so drawing the result computes nothing.
                    s.prepare_output();
                }
                r
            },
            move |st, out| {
                use crate::compute::Ended;
                use crate::report::Outcome;
                let log = |st: &mut AppState, o: Outcome| {
                    for op in &ops {
                        st.session.op(op, o);
                    }
                };
                match out {
                    Ok((scene, Ok(outs))) => {
                        st.doc.adopt(scene, true);
                        log(st, Outcome::Applied);
                        for m in outs.iter().filter_map(|o| o.message.clone()) {
                            st.toast(ToastKind::Info, m);
                        }
                        if let Some(then) = then {
                            then(st, &outs);
                        }
                        *slot.borrow_mut() = Some(outs);
                    }
                    Ok((_, Err(r))) => {
                        log(st, Outcome::Refused);
                        if r.needs_confirmation {
                            st.ui.confirm = Some(Confirm {
                                title: S::DLG_CONFIRM.into(),
                                body: r.reason.clone(),
                                ops,
                            });
                        } else {
                            st.toast(ToastKind::Warn, r.reason);
                        }
                    }
                    Err(Ended::Cancelled) => log(st, Outcome::Cancelled),
                    Err(Ended::Failed) => log(st, Outcome::Failed),
                }
            },
        );
        result.take()
    }

    /// The Apply / Discard bar shown over the viewport while a preview is
    /// open.
    fn preview_bar(&mut self, ctx: &egui::Context) {
        if !self.doc.in_preview() || !self.view.shown {
            return;
        }
        // The working indicator takes its place while a computation runs.
        if self
            .compute
            .running()
            .is_some_and(|(_, t)| t >= crate::compute::SHOW_AFTER)
        {
            return;
        }
        let pal = self.pal;
        let rect = self.view.rect;
        // Above the tool status pill at the bottom centre.
        let mut bottom = self
            .view
            .chip_rect
            .map(|c| c.top() - 10.0)
            .unwrap_or(rect.bottom() - 16.0);
        if self.in_mesh_mode() {
            // Clear of the "Destructive editing" badge in the corner.
            bottom = bottom.min(rect.bottom() - 56.0);
        }
        let mut apply = false;
        let mut discard = false;
        egui::Area::new(egui::Id::new("preview-bar"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(egui::pos2(rect.center().x, bottom))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(pal.panel_raised)
                    .stroke(egui::Stroke::new(1.0, pal.accent.gamma_multiply(0.6)))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .shadow(egui::Shadow {
                        offset: [0, 6],
                        blur: 18,
                        spread: 0,
                        color: Color32::from_black_alpha(if pal.dark { 110 } else { 40 }),
                    })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(S::PREVIEW_TITLE)
                                    .font(theme::medium(13.5))
                                    .color(pal.accent),
                            );
                            let note = self
                                .mm
                                .preview_note
                                .clone()
                                .filter(|_| self.in_mesh_mode())
                                .unwrap_or_else(|| S::PREVIEW_NOTE.to_owned());
                            ui.label(RichText::new(note).small().color(pal.text_dim));
                            ui.add_space(10.0);
                            let on = self.view.compare;
                            if ui
                                .add(
                                    egui::Button::new(S::PREVIEW_COMPARE)
                                        .selected(on)
                                        .min_size(egui::vec2(72.0, 26.0)),
                                )
                                .on_hover_text("Show the mesh before and after side by side")
                                .clicked()
                            {
                                self.view.compare = !on;
                            }
                            if ui
                                .add(
                                    egui::Button::new(S::PREVIEW_DISCARD)
                                        .min_size(egui::vec2(72.0, 26.0)),
                                )
                                .on_hover_text("Throw these changes away  (Esc)")
                                .clicked()
                            {
                                discard = true;
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(S::PREVIEW_APPLY).color(pal.accent_text),
                                    )
                                    .fill(pal.accent)
                                    .min_size(egui::vec2(72.0, 26.0)),
                                )
                                .on_hover_text("Keep these changes  (Enter)")
                                .clicked()
                            {
                                apply = true;
                            }
                        });
                    });
            });
        if apply {
            self.apply_preview();
        } else if discard {
            self.discard_preview();
        }
    }

    /// Write the previewed changes (one undo step).
    pub fn apply_preview(&mut self) {
        if self.doc.in_preview() && self.refuse_if_busy() {
            return;
        }
        if self.doc.in_preview() {
            let _action = crate::report::crash::action(S::PREVIEW_APPLY);
            self.session.event("apply_preview");
            self.doc.commit_preview();
            // A mesh tool's live values end with its preview.
            self.mm.last = None;
            self.mm.slide = None;
            for tool in std::mem::take(&mut self.mm.preview_log) {
                self.session
                    .mesh_edit(tool, crate::report::Outcome::Applied);
            }
        }
        self.mm.preview_log.clear();
        self.mm.preview_note = None;
        self.mm.preview_sel = None;
        self.end_compare();
    }

    /// Throw the previewed changes away. The document before the preview
    /// is evaluated off the UI thread ([`crate::compute`]).
    pub fn discard_preview(&mut self) {
        if !self.doc.in_preview() {
            self.preview_discarded(false);
            return;
        }
        let _action = crate::report::crash::action(S::PREVIEW_DISCARD);
        self.start_compute(
            S::PREVIEW_DISCARD,
            |s: &mut newtopo_core::Scene| {
                s.cancel_preview();
                s.prepare_output();
            },
            |st, out| {
                if let Ok((scene, ())) = out {
                    st.session.event("discard_preview");
                    st.doc.adopt(scene, true);
                    st.doc.preview_discarded();
                    st.preview_discarded(true);
                }
            },
        );
    }

    /// The rest of a discard, once the document is back as it was
    /// (`discarded`: a preview was open).
    fn preview_discarded(&mut self, discarded: bool) {
        if discarded {
            self.toast(ToastKind::Info, S::PREVIEW_DISCARDED);
            if self.in_mesh_mode() {
                // The meshes are as before, so the selection the preview
                // started with fits again.
                self.mm.last = None;
                self.mm.slide = None;
                self.ensure_meshes();
                if let Some(sel) = self.mm.preview_sel.take() {
                    self.sel = sel;
                    self.on_selection_changed();
                }
                self.invalidate_view();
            }
        }
        self.mm.preview_log.clear();
        self.mm.preview_note = None;
        self.mm.preview_sel = None;
        self.end_compare();
    }

    pub(crate) fn end_compare(&mut self) {
        self.view.compare = false;
        if let Some(p) = self.view.compare_restore_preview.take() {
            self.view.preview = p;
        }
    }

    /// Writing the document (save, export, bridge) waits for an open
    /// preview to be applied or discarded. Returns true when it's blocked.
    pub fn blocked_by_preview(&mut self) -> bool {
        if self.doc.in_preview() {
            self.toast(ToastKind::Info, S::PREVIEW_PENDING);
            true
        } else {
            false
        }
    }

    pub fn undo(&mut self) {
        // Undo while previewing discards the preview.
        if self.doc.in_preview() {
            self.discard_preview();
            return;
        }
        if self.doc.can_undo() {
            self.history_step(true);
        }
    }

    pub fn redo(&mut self) {
        if self.doc.can_redo() {
            self.history_step(false);
        }
    }

    /// Undo or redo, with the document it goes back to evaluated off the
    /// UI thread ([`crate::compute`]).
    fn history_step(&mut self, undo: bool) {
        let label = if undo { "Undo" } else { "Redo" };
        let _action = crate::report::crash::action(label);
        self.start_compute(
            label,
            move |s: &mut newtopo_core::Scene| {
                let moved = if undo { s.undo() } else { s.redo() };
                if moved {
                    s.prepare_output();
                }
                moved
            },
            move |st, out| {
                if let Ok((scene, true)) = out {
                    st.doc.adopt(scene, true);
                    st.session.event(if undo { "undo" } else { "redo" });
                }
            },
        );
    }

    pub fn set_mode(&mut self, m: Mode) {
        if self.in_mesh_mode() && m == Mode::Object {
            return;
        }
        if self.mode != m {
            self.mode = m;
            self.hover = None;
        }
    }

    // ------------------------------------------------------------ commands

    pub fn run(&mut self, cmd: Cmd) {
        use Cmd::*;
        // The two editing modes have separate tools (SPEC §9.5).
        match (cmd.scope(), self.in_mesh_mode()) {
            (crate::commands::Scope::Cad, true) => {
                self.toast(
                    ToastKind::Info,
                    format!("{} {}", cmd.label(), S::TOAST_MESH_CAD_ONLY),
                );
                return;
            }
            (crate::commands::Scope::Mesh, false) => {
                self.toast(
                    ToastKind::Info,
                    format!("{} {}", cmd.label(), S::TOAST_MESH_MESH_ONLY),
                );
                return;
            }
            _ => {}
        }
        use crate::meshmode::MeshTool as MT;
        match cmd {
            EditModeToggle => self.toggle_edit_mode(),
            MeshVertexSlide => self.mesh_pick_tool(MT::VertexSlide),
            MeshEdgeSlide => self.mesh_pick_tool(MT::EdgeSlide),
            MeshRelax => self.mesh_pick_tool(MT::Relax),
            MeshSpace => self.mesh_pick_tool(MT::Space),
            MeshTargetMerge => self.mesh_pick_tool(MT::TargetMerge),
            MeshMergeByDistance => self.mesh_pick_tool(MT::MergeByDistance),
            MeshMergeAtCenter => self.mesh_pick_tool(MT::MergeAtCenter),
            MeshLoopCleanup => self.mesh_pick_tool(MT::LoopCleanup),
            MeshResample => self.mesh_pick_tool(MT::Resample),
            MeshDecimate => self.mesh_pick_tool(MT::Decimate),
            MeshShortestPath => self.mesh_shortest_path_cmd(),
            MeshDiscard => self.mesh_discard(),
            Loop if self.in_mesh_mode() => self.mesh_select_loops(false),
            Ring if self.in_mesh_mode() => self.mesh_select_loops(true),
            ModeVertex => self.set_mode(Mode::Vertex),
            ModeEdge => self.set_mode(Mode::Edge),
            ModeFace => self.set_mode(Mode::Face),
            ModeObject => self.set_mode(Mode::Object),
            Palette => self.ui.palette.open_fresh(),
            Preferences => self.ui.prefs_open = !self.ui.prefs_open,
            KeymapEditor => {
                self.ui.prefs_open = true;
                self.ui.prefs_tab = crate::prefs_ui::PrefsTab::Keymap;
            }
            Cmd::Preview => self.view.preview = !self.view.preview,
            Wireframe => {
                if !self.view.preview {
                    self.view.preview = true;
                    self.view.wireframe = true;
                } else {
                    self.view.wireframe = !self.view.wireframe;
                }
            }
            FlatShading => self.view.flat = !self.view.flat,
            AutoFill => self.toggle_setting(SettingToggle::AutoFill),
            Link => self.toggle_setting(SettingToggle::Link),
            Symmetry => self.toggle_setting(SettingToggle::Symmetry),
            MirrorX => self.toggle_mirror(newtopo_core::doc::Axis::X),
            MirrorY => self.toggle_mirror(newtopo_core::doc::Axis::Y),
            MirrorZ => self.toggle_mirror(newtopo_core::doc::Axis::Z),
            SymmetryPlanes => {
                self.prefs.show_symmetry_planes = !self.prefs.show_symmetry_planes;
                self.dirty_settings = true;
            }
            Connect => self.activate_tool(Tool::Connect),
            Cmd::Grid => self.activate_tool(Tool::Grid),
            Slice => self.activate_tool(Tool::Slice),
            Iso => self.activate_tool(Tool::Iso),
            Cut => self.activate_tool(Tool::Cut),
            Weld => self.activate_tool(Tool::Weld),
            Collapse => self.collapse_selected(),
            Remove => self.remove_selected(),
            Snap => {
                self.tool.snap = !self.tool.snap;
                // The Iso preview depends on it.
                self.on_hover_changed();
                let msg = if self.tool.snap {
                    "Snap on"
                } else {
                    "Snap off"
                };
                self.toast(ToastKind::Info, msg);
            }
            Loop => self.select_loop(false, false),
            LoopAlternate => self.select_loop(false, true),
            Ring => self.select_loop(true, false),
            RingAlternate => self.select_loop(true, true),
            SelectAll => self.select_all(),
            SelectNone => self.sel.clear_mode(self.mode),
            Invert => self.invert_selection(),
            VisibleOnly => {
                self.view.visible_only = !self.view.visible_only;
                let msg = if self.view.visible_only {
                    "Visible-only selection on"
                } else {
                    "Visible-only selection off"
                };
                self.toast(ToastKind::Info, msg);
            }
            Frame => self.frame_selection(),
            Ortho => self.toggle_ortho(),
            Hide => self.hide_selected(),
            UnhideAll => {
                self.view.hidden.clear();
                self.local.body_hidden_demo.clear();
                self.local.layer_hidden.clear();
            }
            Isolate => self.isolate_step(),
            ExitIsolate => self.view.isolate = None,
            ViewFront => self.named_view(newtopo_render::NamedView::Front),
            ViewBack => self.named_view(newtopo_render::NamedView::Back),
            ViewLeft => self.named_view(newtopo_render::NamedView::Left),
            ViewRight => self.named_view(newtopo_render::NamedView::Right),
            ViewTop => self.named_view(newtopo_render::NamedView::Top),
            ViewBottom => self.named_view(newtopo_render::NamedView::Bottom),
            ViewIso => self.named_view(newtopo_render::NamedView::Iso),
            HidePanels => self
                .ui
                .dock_actions
                .push(DockAction::HidePanels(!self.ui.panels_hidden)),
            ResetLayout => self.ui.dock_actions.push(DockAction::ResetLayout),
            OutlinerSearch => {
                self.ui.focus_outliner_search = true;
                self.ui.dock_actions.push(DockAction::Focus(Tab::Outliner));
            }
            CopyRules => self.copy_rules(),
            PasteRules => self.paste_rules(),
            Undo => self.undo(),
            Redo => self.redo(),
            CheckMesh => self.check_mesh(),
            PurgeDormant => {
                self.apply(Op::PurgeDormant);
            }
            RenamePanel => self.ui.dock_actions.push(DockAction::Toggle(Tab::Rename)),
            BridgePanel => self.ui.dock_actions.push(DockAction::Toggle(Tab::Bridge)),
            UvPanel => self.ui.dock_actions.push(DockAction::Toggle(Tab::Uv)),
            New => self.request(PendingAfterPrompt::New),
            Open => self.request(PendingAfterPrompt::Open(None)),
            Save => self.save(false),
            SaveAs => self.save(true),
            Import => self.import_dialog(),
            Export => self.open_export_dialog(),
            LoadSample => self.load_sample(),
            Quit => self.request(PendingAfterPrompt::Quit),
            CheckUpdates => self.start_update_check(true),
            ReportProblem => self.open_report(None, crate::report::ui::Origin::Manual),
            About => self.ui.about_open = true,
        }
    }

    pub fn load_sample(&mut self) {
        if self.doc.has_scene() {
            self.toast(
                ToastKind::Info,
                "Close the current scene to view the sample.",
            );
            return;
        }
        self.demo = Some(Demo::new());
        self.sel = Selection::default();
        self.view.needs_frame = true;
        self.invalidate_view();
    }

    fn toggle_setting(&mut self, which: SettingToggle) {
        let Some(settings) = self
            .doc
            .scene
            .as_ref()
            .and_then(|s| crate::docstate::guard(|| s.doc().settings.clone()).ok())
        else {
            if self.is_demo() {
                self.toast(ToastKind::Info, S::TOAST_DEMO_READONLY);
            } else {
                self.toast(ToastKind::Info, S::TOAST_NO_SCENE);
            }
            return;
        };
        let op = match which {
            SettingToggle::AutoFill => Op::SetAutofill {
                on: !settings.autofill,
            },
            SettingToggle::Link => Op::SetLink { on: !settings.link },
            SettingToggle::Symmetry => Op::SetSymmetry {
                on: !settings.symmetry,
                axes: if settings.symmetry_axes.is_empty() {
                    vec![newtopo_core::doc::Axis::X]
                } else {
                    settings.symmetry_axes.clone()
                },
            },
        };
        let autofill = matches!(which, SettingToggle::AutoFill);
        self.apply_then(op, move |st, _| {
            // Auto-fill is easiest to judge next to the raw mesh, on the
            // output mesh itself (preview display), until Apply or Discard;
            // set once the toggle is accepted (a refused or cancelled one
            // leaves the view alone). Inside an already open preview too;
            // the display mode to return to is saved once.
            if autofill {
                st.view.compare = true;
                if st.view.compare_restore_preview.is_none() {
                    st.view.compare_restore_preview = Some(st.view.preview);
                }
                st.view.preview = true;
            }
        });
    }

    fn toggle_mirror(&mut self, axis: newtopo_core::doc::Axis) {
        let Some(settings) = self
            .doc
            .scene
            .as_ref()
            .and_then(|s| crate::docstate::guard(|| s.doc().settings.clone()).ok())
        else {
            self.toast(ToastKind::Info, S::TOAST_NO_SCENE);
            return;
        };
        let mut axes = settings.symmetry_axes.clone();
        if let Some(i) = axes.iter().position(|a| *a == axis) {
            axes.remove(i);
        } else {
            axes.push(axis);
        }
        self.apply(Op::SetSymmetry {
            on: settings.symmetry || !axes.is_empty(),
            axes,
        });
    }

    /// Current scene toggles (auto-fill, link, symmetry, axes) for the top bar.
    pub fn scene_toggles(&self) -> Option<newtopo_core::doc::SceneSettings> {
        self.doc
            .scene
            .as_ref()
            .and_then(|s| crate::docstate::guard(|| s.doc().settings.clone()).ok())
    }

    /// Validate every body's output (SPEC §4.6 step 8) and report.
    fn check_mesh(&mut self) {
        // Validating evaluates, on this thread (SPEC §5.12).
        if self.refuse_unless_kernel_free() {
            return;
        }
        let Some(scene) = self.doc.scene.as_mut() else {
            self.toast(ToastKind::Info, S::TOAST_NO_SCENE);
            return;
        };
        match crate::docstate::guard(|| scene.validate_all()) {
            Ok(v) if v.is_empty() => self.toast(
                ToastKind::Info,
                "Output mesh checks out: no problems found.",
            ),
            Ok(v) => {
                let mut kinds: Vec<&str> = v
                    .iter()
                    .map(|(_, i)| newtopo_core::scene::issue_reason(i))
                    .collect();
                kinds.dedup();
                self.toast(
                    ToastKind::Warn,
                    format!("{} problem(s): {}", v.len(), kinds.join("; ")),
                );
            }
            Err(e) => self.toast(ToastKind::Error, e),
        }
    }

    /// SPEC §6.13: Ctrl+C on one object copies its split lines and rules.
    pub fn copy_rules(&mut self) {
        if self.is_demo() {
            self.toast(ToastKind::Info, S::TOAST_DEMO_READONLY);
            return;
        }
        let objs: Vec<BodyId> = self.sel.bodies(self.mode).into_iter().collect();
        let [body] = objs.as_slice() else {
            self.toast(
                ToastKind::Info,
                "Select exactly one object to copy its rules.",
            );
            return;
        };
        let Some(scene) = self.doc.scene.as_ref() else {
            return;
        };
        match crate::docstate::guard(|| scene.copy_rules(*body)) {
            Ok(clip) => {
                let msg = format!(
                    "Copied {} rule(s) and {} split line(s){}",
                    clip.rules.len(),
                    clip.split_lines.len(),
                    if clip.edits > 0 {
                        format!("; {} edit(s) stay behind", clip.edits)
                    } else {
                        String::new()
                    }
                );
                self.clipboard = Some(clip);
                self.toast(ToastKind::Info, msg);
            }
            Err(e) => self.toast(ToastKind::Error, e),
        }
    }

    /// Ctrl+V on one or more other objects maps the rules through face
    /// congruence; unmatched faces are reported by the engine.
    pub fn paste_rules(&mut self) {
        let Some(clip) = self.clipboard.clone() else {
            self.toast(ToastKind::Info, "Copy an object's rules first (Ctrl+C).");
            return;
        };
        let targets: Vec<BodyId> = self
            .sel
            .bodies(self.mode)
            .into_iter()
            .filter(|b| *b != clip.source)
            .collect();
        if targets.is_empty() {
            self.toast(ToastKind::Info, "Select the objects to paste onto.");
            return;
        }
        self.apply(Op::PasteRules {
            clipboard: clip,
            targets,
        });
    }

    pub fn request(&mut self, what: PendingAfterPrompt) {
        // Quitting may leave a computation behind; replacing the document
        // may not.
        if !matches!(what, PendingAfterPrompt::Quit) && self.refuse_unless_kernel_free() {
            return;
        }
        if self.doc.is_dirty() {
            self.ui.unsaved_prompt = Some(what);
        } else {
            self.do_pending(what);
        }
    }

    pub fn do_pending(&mut self, what: PendingAfterPrompt) {
        match what {
            PendingAfterPrompt::New if self.refuse_unless_kernel_free() => {}
            PendingAfterPrompt::New => {
                self.session.new_scene();
                self.end_compare();
                self.drop_held_import();
                self.forget_mesh_edit_state();
                self.doc.close();
                self.demo = None;
                self.sel = Selection::default();
                self.tool = ToolState::default();
                self.view.isolate = None;
                self.view.hidden.clear();
            }
            PendingAfterPrompt::Open(path) => self.open_scene(path),
            PendingAfterPrompt::Quit => self.quit = true,
        }
    }

    // ------------------------------------------------------------ input

    fn handle_input(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|i| i.events.clone());
        // egui drops text focus on Esc before this runs, so "was typing at
        // the end of the last frame" is what tells us Esc belonged to a
        // text field.
        let typing = ctx.egui_wants_keyboard_input();
        // The palette and dialogs close on Esc even from their own fields.
        let was_typing = std::mem::take(&mut self.ui.was_typing);
        let esc_in_text = (typing || was_typing)
            && !self.ui.palette.open
            && self.active_modal().is_none()
            && self.updates.shown.is_none();
        for ev in events {
            // Key capture for the keymap editor swallows everything.
            if self.ui.key_capture.is_some() {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = ev
                {
                    self.capture_key(key, modifiers);
                }
                continue;
            }
            let (key, pressed, repeat, mods) = match ev {
                egui::Event::Key {
                    key,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } => (key, pressed, repeat, modifiers),
                egui::Event::Copy if !typing => (Key::C, true, false, Modifiers::COMMAND),
                egui::Event::Paste(_) if !typing => (Key::V, true, false, Modifiers::COMMAND),
                _ => continue,
            };
            if !pressed || repeat {
                continue;
            }
            if key == Key::Escape {
                // In a text field Esc belongs to the field (it leaves it or
                // cancels a rename), not to dialogs or tools behind it.
                if !esc_in_text {
                    self.escape();
                }
                continue;
            }
            if typing || self.ui.palette.open {
                continue;
            }
            if self.tool_key(key, mods) {
                continue;
            }
            // Enter applies an open preview (after the tool had its turn,
            // so Cut's Enter still finishes the path).
            if key == Key::Enter
                && mods.is_none()
                && self.active_modal().is_none()
                && self.updates.shown.is_none()
                && self.doc.in_preview()
            {
                self.apply_preview();
                continue;
            }
            let b = Binding::new(key, mods);
            if let Some((cmd, double)) = self.dispatcher.press_ex(&self.keymap, b, self.time) {
                if double {
                    // A double command of the other editing mode ("every
                    // other in ring" in mesh mode): the single command's
                    // result stands.
                    use crate::commands::Scope;
                    if matches!(
                        (cmd.scope(), self.in_mesh_mode()),
                        (Scope::Cad, true) | (Scope::Mesh, false)
                    ) {
                        continue;
                    }
                    // The first press already ran the single command: undo
                    // its selection change so the double command starts fresh.
                    if let Some(prev) = self.sel_before_key.take() {
                        self.sel = prev;
                    }
                } else {
                    self.sel_before_key = Some(self.sel.clone());
                }
                self.run(cmd);
            }
        }
    }

    /// Esc precedence (SPEC §5.8): overlays, then the tool's pending
    /// action, then the tool, then isolate.
    pub fn escape(&mut self) {
        if self.ui.palette.open {
            self.ui.palette.open = false;
        } else if let Some(m) = self.ui.shown_modal.filter(|m| self.modal_open(*m)) {
            // Only the dialog the user has seen; one that arrived this
            // frame and hasn't been drawn yet is left alone.
            self.dismiss_modal(m);
            self.ui.shown_modal = None;
        } else if self.active_modal().is_some() {
            // A dialog is about to appear; don't let this Esc fall through
            // to the tool or isolate underneath it.
        } else if self.updates.shown == Some(crate::update::UpdateDialog::Available)
            && self.updates.dialog_open
        {
            self.updates.dialog_open = false;
            self.updates.shown = None;
        } else if self.updates.shown == Some(crate::update::UpdateDialog::Ask)
            && self.updates.ask_open
        {
            self.answer_update_question(false);
            self.updates.shown = None;
        } else if self.ui.prefs_open {
            self.ui.prefs_open = false;
        } else if self.cancel_compute() {
            // Esc stops a running computation first.
        } else if self.drag.is_some() {
            self.drag = None;
        } else if self.in_mesh_mode() && self.mesh_cancel() {
            // Nothing pending in mesh mode falls through to isolate.
        } else if self.tool.cancel_pending() {
        } else if self.doc.in_preview() {
            self.discard_preview();
        } else if self.tool.active != Tool::Select {
            self.tool.active = Tool::Select;
            self.tool.iso_preview = None;
            self.compute.drop_iso();
        } else if self.view.isolate.is_some() {
            self.view.isolate = None;
        }
    }

    // ------------------------------------------------------------ chrome

    fn top_bar(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        egui::Panel::top("topbar")
            .frame(egui::Frame::new().fill(pal.bg).inner_margin(egui::Margin {
                left: 8,
                right: 8,
                top: 5,
                bottom: 5,
            }))
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Wordmark.
                    let (r, _) =
                        ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                    paint_logo(ui.painter(), r, pal.accent);
                    ui.add_space(2.0);
                    ui.scope(|ui| {
                        let w = &mut ui.style_mut().visuals.widgets;
                        w.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        w.inactive.bg_fill = Color32::TRANSPARENT;
                        self.menus(ui);
                    });
                    ui.add_space(6.0);
                    self.edit_mode_switch(ui);
                    ui.add_space(4.0);
                    sep(ui, &pal);
                    // Undo / redo.
                    for (icon, cmd, can) in [
                        (Icon::Undo, Cmd::Undo, self.doc.can_undo()),
                        (Icon::Redo, Cmd::Redo, self.doc.can_redo()),
                    ] {
                        let r = ui
                            .add_enabled_ui(can, |ui| icons::icon_button(ui, icon, false, 26.0))
                            .inner
                            .on_hover_text(format!("{}  ({})", cmd.label(), self.keymap.label(cmd)))
                            .on_disabled_hover_text(format!(
                                "Nothing to {}",
                                cmd.label().to_lowercase()
                            ));
                        if r.clicked() {
                            self.run(cmd);
                        }
                    }
                    sep(ui, &pal);
                    // Component modes.
                    let mesh = self.in_mesh_mode();
                    for (m, icon, label, cmd) in [
                        (Mode::Vertex, Icon::Vertex, S::MODE_VERTEX, Cmd::ModeVertex),
                        (Mode::Edge, Icon::Edge, S::MODE_EDGE, Cmd::ModeEdge),
                        (Mode::Face, Icon::Face, S::MODE_FACE, Cmd::ModeFace),
                        (Mode::Object, Icon::Object, S::MODE_OBJECT, Cmd::ModeObject),
                    ]
                    .into_iter()
                    .filter(|(m, ..)| !(mesh && *m == Mode::Object))
                    {
                        let r = icons::icon_button(ui, icon, self.mode == m, 26.0);
                        if r.on_hover_text(format!("{label} mode  ({})", self.keymap.label(cmd)))
                            .clicked()
                        {
                            self.set_mode(m);
                        }
                    }
                    sep(ui, &pal);
                    let s = self.scene_toggles();
                    // The CAD toggles belong to CAD editing.
                    if !mesh {
                        let r = icons::icon_text_button(
                            ui,
                            Icon::Preview,
                            S::TOGGLE_PREVIEW,
                            self.view.preview,
                        );
                        if r.on_hover_text(format!(
                            "{}  ({})",
                            S::TOGGLE_PREVIEW,
                            self.keymap.label(Cmd::Preview)
                        ))
                        .clicked()
                        {
                            self.run(Cmd::Preview);
                        }
                        for (icon, label, on, cmd) in [
                            (
                                Icon::AutoFill,
                                S::TOGGLE_AUTOFILL,
                                s.as_ref().is_some_and(|s| s.autofill),
                                Cmd::AutoFill,
                            ),
                            (
                                Icon::Link,
                                S::TOGGLE_LINK,
                                s.as_ref().is_some_and(|s| s.link),
                                Cmd::Link,
                            ),
                            (
                                Icon::Symmetry,
                                S::TOGGLE_SYMMETRY,
                                s.as_ref().is_some_and(|s| s.symmetry),
                                Cmd::Symmetry,
                            ),
                        ] {
                            let r = ui
                                .add_enabled_ui(s.is_some(), |ui| {
                                    icons::icon_text_button(ui, icon, label, on)
                                })
                                .inner;
                            let tip = if cmd == Cmd::AutoFill {
                                format!("{}  ({})", S::AUTOFILL_TIP, self.keymap.label(cmd))
                            } else {
                                format!("{label}  ({})", self.keymap.label(cmd))
                            };
                            if r.on_hover_text(tip).clicked() {
                                self.run(cmd);
                            }
                        }
                        if let Some(s) = &s
                            && s.symmetry
                        {
                            for (axis, cmd, l) in [
                                (newtopo_core::doc::Axis::X, Cmd::MirrorX, "X"),
                                (newtopo_core::doc::Axis::Y, Cmd::MirrorY, "Y"),
                                (newtopo_core::doc::Axis::Z, Cmd::MirrorZ, "Z"),
                            ] {
                                if ui
                                    .selectable_label(s.symmetry_axes.contains(&axis), l)
                                    .clicked()
                                {
                                    self.run(cmd);
                                }
                            }
                        }
                    }

                    // Right side: title, palette button.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::icon_button(ui, Icon::Gear, self.ui.prefs_open, 26.0)
                            .on_hover_text(format!(
                                "{}  ({})",
                                S::PREFS_TITLE,
                                self.keymap.label(Cmd::Preferences)
                            ))
                            .clicked()
                        {
                            self.ui.prefs_open = !self.ui.prefs_open;
                        }
                        let pr = icons::icon_text_button(
                            ui,
                            Icon::Search,
                            &format!("Commands  {}", self.keymap.label(Cmd::Palette)),
                            self.ui.palette.open,
                        );
                        if pr.clicked() {
                            self.ui.palette.open_fresh();
                        }
                        ui.add_space(12.0);
                        self.update_chip(ui);
                        self.title_label(ui);
                    });
                });
            });
    }

    fn title_label(&self, ui: &mut Ui) {
        let pal = self.pal;
        if self.doc.has_scene() {
            let dirty = self.doc.is_dirty();
            let unsaved = self.doc.path.is_none();
            if unsaved || dirty {
                let tag = if unsaved { S::UNSAVED } else { "modified" };
                egui::Frame::new()
                    .fill(pal.warn.gamma_multiply(0.16))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(7, 1))
                    .show(ui, |ui| {
                        ui.label(RichText::new(tag).small().color(pal.warn))
                    });
            }
            ui.label(
                RichText::new(self.doc.title())
                    .font(theme::medium(14.0))
                    .color(pal.text_strong),
            );
        } else if self.demo.is_some() {
            ui.label(RichText::new(S::DEMO_BADGE).color(pal.text_dim));
        } else {
            ui.label(RichText::new(S::NO_SCENE).color(pal.text_dim));
        }
    }

    fn menus(&mut self, ui: &mut Ui) {
        let mut run: Option<Cmd> = None;
        let item = |ui: &mut Ui, km: &Keymap, cmd: Cmd, run: &mut Option<Cmd>| {
            let sc = km.label(cmd);
            let b = egui::Button::new(cmd.label()).shortcut_text(sc);
            if ui.add(b).clicked() {
                *run = Some(cmd);
                ui.close();
            }
        };
        let km = self.keymap.clone();
        let mut open_recent: Option<PathBuf> = None;
        let mut clear_recent = false;
        {
            ui.menu_button(S::MENU_FILE, |ui| {
                for c in [Cmd::New, Cmd::Open] {
                    item(ui, &km, c, &mut run);
                }
                ui.menu_button(S::MENU_RECENT, |ui| {
                    if self.prefs.recent.is_empty() {
                        ui.label(RichText::new(S::MENU_NO_RECENT).weak());
                    }
                    for p in &self.prefs.recent {
                        let name = p
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        if ui
                            .button(name)
                            .on_hover_text(p.display().to_string())
                            .clicked()
                        {
                            open_recent = Some(p.clone());
                            ui.close();
                        }
                    }
                    if !self.prefs.recent.is_empty() {
                        ui.separator();
                        if ui.button(S::MENU_CLEAR_RECENT).clicked() {
                            clear_recent = true;
                            ui.close();
                        }
                    }
                });
                ui.separator();
                for c in [Cmd::Save, Cmd::SaveAs] {
                    item(ui, &km, c, &mut run);
                }
                ui.separator();
                for c in [Cmd::Import, Cmd::Export, Cmd::LoadSample] {
                    item(ui, &km, c, &mut run);
                }
                ui.separator();
                item(ui, &km, Cmd::Quit, &mut run);
            });
            ui.menu_button(S::MENU_EDIT, |ui| {
                for c in [Cmd::Undo, Cmd::Redo] {
                    item(ui, &km, c, &mut run);
                }
                ui.separator();
                for c in [
                    Cmd::CopyRules,
                    Cmd::PasteRules,
                    Cmd::PurgeDormant,
                    Cmd::CheckMesh,
                ] {
                    item(ui, &km, c, &mut run);
                }
                ui.separator();
                for c in [
                    Cmd::SelectAll,
                    Cmd::SelectNone,
                    Cmd::Invert,
                    Cmd::Loop,
                    Cmd::LoopAlternate,
                    Cmd::Ring,
                    Cmd::RingAlternate,
                    Cmd::VisibleOnly,
                ] {
                    item(ui, &km, c, &mut run);
                }
                ui.separator();
                item(ui, &km, Cmd::Preferences, &mut run);
            });
            ui.menu_button(S::MENU_VIEW, |ui| {
                for c in [
                    Cmd::Preview,
                    Cmd::Wireframe,
                    Cmd::FlatShading,
                    Cmd::SymmetryPlanes,
                ] {
                    item(ui, &km, c, &mut run);
                }
                ui.separator();
                for c in [
                    Cmd::Frame,
                    Cmd::Ortho,
                    Cmd::Hide,
                    Cmd::UnhideAll,
                    Cmd::Isolate,
                    Cmd::ExitIsolate,
                ] {
                    item(ui, &km, c, &mut run);
                }
                ui.menu_button(S::MENU_CAMERA, |ui| {
                    for c in [
                        Cmd::ViewFront,
                        Cmd::ViewBack,
                        Cmd::ViewLeft,
                        Cmd::ViewRight,
                        Cmd::ViewTop,
                        Cmd::ViewBottom,
                        Cmd::ViewIso,
                    ] {
                        item(ui, &km, c, &mut run);
                    }
                });
                ui.separator();
                ui.menu_button(S::MENU_PANELS, |ui| {
                    for c in [Cmd::RenamePanel, Cmd::BridgePanel, Cmd::UvPanel] {
                        item(ui, &km, c, &mut run);
                    }
                    ui.separator();
                    for (tab, label) in [
                        (Tab::Outliner, S::TAB_OUTLINER),
                        (Tab::Tool, S::TAB_TOOL),
                        (Tab::Stats, S::TAB_STATS),
                        (Tab::History, S::TAB_HISTORY),
                    ] {
                        if ui.button(label).clicked() {
                            self.ui.dock_actions.push(DockAction::Focus(tab));
                            ui.close();
                        }
                    }
                });
                for c in [Cmd::HidePanels, Cmd::ResetLayout] {
                    item(ui, &km, c, &mut run);
                }
            });
            ui.menu_button(S::MENU_TOOLS, |ui| {
                for c in [
                    Cmd::Connect,
                    Cmd::Grid,
                    Cmd::Slice,
                    Cmd::Iso,
                    Cmd::Cut,
                    Cmd::Weld,
                ] {
                    item(ui, &km, c, &mut run);
                }
                ui.separator();
                for c in [Cmd::Collapse, Cmd::Remove, Cmd::Snap] {
                    item(ui, &km, c, &mut run);
                }
                ui.separator();
                for c in [
                    Cmd::AutoFill,
                    Cmd::Link,
                    Cmd::Symmetry,
                    Cmd::MirrorX,
                    Cmd::MirrorY,
                    Cmd::MirrorZ,
                ] {
                    item(ui, &km, c, &mut run);
                }
            });
            ui.menu_button(S::MENU_HELP, |ui| {
                for c in [
                    Cmd::Palette,
                    Cmd::KeymapEditor,
                    Cmd::ReportProblem,
                    Cmd::CheckUpdates,
                    Cmd::About,
                ] {
                    item(ui, &km, c, &mut run);
                }
            });
        }
        if clear_recent {
            self.prefs.recent.clear();
            self.dirty_settings = true;
        }
        if let Some(p) = open_recent {
            self.request(PendingAfterPrompt::Open(Some(p)));
        }
        if let Some(c) = run {
            self.run(c);
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let pal = self.pal;
        egui::Panel::bottom("statusbar")
            .frame(egui::Frame::new().fill(pal.bg).inner_margin(egui::Margin {
                left: 10,
                right: 10,
                top: 3,
                bottom: 4,
            }))
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let hint = if self.in_mesh_mode() {
                        self.mm.tool.hint()
                    } else if self.is_demo() && self.tool.active == Tool::Select {
                        S::HINT_DEMO
                    } else {
                        self.tool.active.hint()
                    };
                    ui.label(RichText::new(hint).small().color(pal.text_dim));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mode = match self.mode {
                            Mode::Vertex => S::MODE_VERTEX,
                            Mode::Edge => S::MODE_EDGE,
                            Mode::Face => S::MODE_FACE,
                            Mode::Object => S::MODE_OBJECT,
                        };
                        let n = self.sel.count(self.mode);
                        let edit = if self.in_mesh_mode() { "Mesh · " } else { "" };
                        ui.label(
                            RichText::new(format!("{edit}{mode} · {n} selected"))
                                .small()
                                .color(pal.text_dim),
                        );
                        if self.view.visible_only {
                            ui.label(RichText::new(S::VP_VISIBLE_ONLY).small().color(pal.accent));
                        }
                        if self.tool.snap && matches!(self.tool.active, Tool::Iso | Tool::Cut) {
                            ui.label(RichText::new("Snap").small().color(pal.accent));
                        }
                        self.jobs_status(ui);
                    });
                });
            });
    }

    fn overlays(&mut self, ctx: &egui::Context) {
        self.palette_ui(ctx);
        self.key_capture_ui(ctx);
        self.prefs_window(ctx);
        self.preview_bar(ctx);
        self.compute_bar(ctx);
        self.dialogs_ui(ctx);
        self.update_dialogs(ctx);
    }
}

#[derive(Clone, Copy)]
enum SettingToggle {
    AutoFill,
    Link,
    Symmetry,
}

fn sep(ui: &mut Ui, pal: &Palette) {
    ui.add_space(4.0);
    let (r, _) = ui.allocate_exact_size(egui::vec2(1.0, 18.0), egui::Sense::hover());
    ui.painter().rect_filled(r, 0.0, pal.border);
    ui.add_space(4.0);
}

/// The newtopo mark: a quad split by a curved line, drawn in the accent.
pub fn paint_logo(p: &egui::Painter, r: egui::Rect, accent: Color32) {
    let r = r.shrink(1.0);
    p.rect_filled(r, 5.0, accent);
    let dark = Color32::from_rgb(10, 22, 18);
    let s = egui::Stroke::new(1.6, dark);
    let a = r.left_top() + egui::vec2(r.width() * 0.32, 3.0);
    let b = r.left_bottom() + egui::vec2(r.width() * 0.32, -3.0);
    let c = r.right_top() + egui::vec2(-r.width() * 0.3, 3.0);
    let d = r.right_bottom() + egui::vec2(-r.width() * 0.3, -3.0);
    p.line_segment([a, b], s);
    p.add(egui::Shape::QuadraticBezier(
        egui::epaint::QuadraticBezierShape::from_points_stroke(
            [c, egui::pos2(r.center().x + 1.0, r.center().y), d],
            false,
            Color32::TRANSPARENT,
            s,
        ),
    ));
    p.line_segment(
        [
            egui::pos2(r.left() + 3.0, r.center().y),
            egui::pos2(r.right() - 3.0, r.center().y),
        ],
        s,
    );
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    /// Layout JSON as saved after a session (rects are NaN → null until
    /// the dock has been drawn; use zeros).
    fn saved_json() -> serde_json::Value {
        fn fix(v: &mut serde_json::Value) {
            match v {
                serde_json::Value::Null => *v = serde_json::json!(0.0),
                serde_json::Value::Array(a) => a.iter_mut().for_each(fix),
                serde_json::Value::Object(o) => o
                    .iter_mut()
                    .filter(|(k, _)| *k != "focused_surface" && *k != "focused_node")
                    .for_each(|(_, x)| fix(x)),
                _ => {}
            }
        }
        let mut v = serde_json::to_value(default_layout()).unwrap();
        fix(&mut v);
        v
    }

    fn tamper(f: impl FnOnce(&mut serde_json::Value)) -> Option<DockState<Tab>> {
        let mut v = saved_json();
        f(&mut v);
        match serde_json::from_value(v.clone()) {
            Ok(d) => Some(d),
            Err(e) => panic!("{e}: {v}"),
        }
    }

    #[test]
    fn default_layout_is_usable() {
        assert!(layout_usable(&default_layout()));
    }

    #[test]
    fn broken_indices_are_rejected() {
        let d =
            tamper(|v| v["focused_surface"] = serde_json::json!(99)).expect("still deserialises");
        assert!(!layout_usable(&d), "focused surface out of range");
        // A split node whose children are gone.
        if let Some(d) = tamper(|v| {
            if let Some(nodes) = v["surfaces"][0]["Main"]["nodes"].as_array_mut() {
                nodes.truncate(1);
            }
        }) {
            assert!(!layout_usable(&d), "split without children");
        }
    }

    #[test]
    fn layout_with_unset_rects_loads() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("layout.json");
        crate::prefs::save_json(Some(&p), &Some(default_layout()));
        let d = load_layout(Some(&p));
        assert!(d.find_tab(&Tab::Viewport).is_some());
        assert!(
            !dir.path().join("layout.json.bak").exists(),
            "a fresh layout is not broken"
        );
    }

    #[test]
    fn broken_file_falls_back_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("layout.json");
        let mut v = saved_json();
        assert!(
            serde_json::from_value::<DockState<Tab>>(v.clone()).is_ok(),
            "fixture parses"
        );
        v["focused_surface"] = serde_json::json!(7);
        std::fs::write(&p, serde_json::to_string(&v).unwrap()).unwrap();
        let d = load_layout(Some(&p));
        assert!(layout_usable(&d));
        assert!(dir.path().join("layout.json.bak").exists());
    }
}
