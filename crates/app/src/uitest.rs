//! UI interaction tests: drive the real app UI with synthetic input (no GPU,
//! no window) against the sample model and check the resulting state.

use crate::app::App;
use crate::commands::Cmd;
use crate::prefs::Paths;
use crate::selection::Mode;
use crate::tools::Tool;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use newtopo_kernel::{BodyId, FaceId};
use newtopo_render::pick::FaceRef;

struct Harness {
    ctx: egui::Context,
    app: App,
    t: f64,
    mods: Modifiers,
    /// The repaint the last frame asked for (`Duration::MAX`: none).
    repaint: std::time::Duration,
    /// The modifiers egui was last told about.
    sent_mods: Option<Modifiers>,
}

impl Harness {
    fn new(sample: bool) -> Self {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Paths::default(), false, true);
        if sample {
            app.st.load_sample();
        }
        let mut h = Harness {
            ctx,
            app,
            t: 1.0,
            mods: Modifiers::NONE,
            repaint: std::time::Duration::MAX,
            sent_mods: None,
        };
        h.frames(3);
        h
    }

    fn frame(&mut self, mut events: Vec<Event>) {
        self.t += 0.05;
        // Only when they change: an event of any kind makes egui ask for
        // another frame, which would hide whether the app asks for one.
        if self.sent_mods != Some(self.mods) {
            events.insert(0, Event::ModifiersChanged(self.mods));
            self.sent_mods = Some(self.mods);
        }
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0))),
            time: Some(self.t),
            events,
            focused: true,
            ..Default::default()
        };
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| app.frame(ui));
        self.repaint = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(std::time::Duration::MAX);
        out.textures_delta.clear();
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(vec![]);
        }
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.mods = modifiers;
        self.frame(vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }]);
        self.frame(vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: false,
            repeat: false,
            modifiers,
        }]);
        self.mods = Modifiers::NONE;
    }

    fn click(&mut self, at: Pos2, modifiers: Modifiers) {
        self.mods = modifiers;
        self.frame(vec![Event::PointerMoved(at)]);
        self.frame(vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed: true,
            modifiers,
        }]);
        self.frame(vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed: false,
            modifiers,
        }]);
        self.mods = Modifiers::NONE;
        self.frames(1);
    }

    fn drag(&mut self, from: Pos2, to: Pos2, button: PointerButton) {
        let m = Modifiers::NONE;
        self.frame(vec![Event::PointerMoved(from)]);
        self.frame(vec![Event::PointerButton {
            pos: from,
            button,
            pressed: true,
            modifiers: m,
        }]);
        for k in 1..=6 {
            let p = from + (to - from) * (k as f32 / 6.0);
            self.frame(vec![Event::PointerMoved(p)]);
        }
        self.frame(vec![Event::PointerButton {
            pos: to,
            button,
            pressed: false,
            modifiers: m,
        }]);
        self.frames(1);
    }

    /// Screen position of a world point in the viewport.
    fn screen_of(&self, p: glam::Vec3) -> Pos2 {
        let cam = self.app.st.camera_matrices();
        let (s, _) = cam.project(p.as_dvec3()).expect("in front of camera");
        let r = self.app.st.view.rect;
        pos2(r.left() + s.x as f32, r.top() + s.y as f32)
    }
}

#[test]
fn starts_empty_and_survives_frames() {
    let mut h = Harness::new(false);
    h.frames(5);
    assert!(!h.app.st.has_content());
    assert!(h.app.st.view.rect.width() > 100.0, "viewport laid out");
}

#[test]
fn mode_keys_and_palette() {
    let mut h = Harness::new(true);
    h.key(Key::Num3, Modifiers::NONE);
    assert_eq!(h.app.st.mode, Mode::Face);
    h.key(Key::Num2, Modifiers::NONE);
    assert_eq!(h.app.st.mode, Mode::Edge);
    h.key(Key::K, Modifiers::COMMAND);
    assert!(h.app.st.ui.palette.open);
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.ui.palette.open);
}

#[test]
fn click_selects_face_and_shift_adds() {
    let mut h = Harness::new(true);
    h.key(Key::Num3, Modifiers::NONE);
    let boss = h.app.st.vd.face_centers[&FaceRef { body: 0, face: 4 }];
    // The cylinder's area centre lies on its axis; aim at its front instead.
    let front = boss + (h.app.st.view.camera.eye().as_vec3() - boss).normalize() * 2.0;
    let at = h.screen_of(boss.lerp(front, 0.0));
    h.click(at, Modifiers::NONE);
    assert!(
        h.app.st.sel.faces.contains(&(BodyId(0), FaceId(4))),
        "selected {:?}",
        h.app.st.sel.faces
    );
    let ring = h.app.st.vd.face_centers[&FaceRef { body: 1, face: 0 }];
    let ring_at = h.screen_of(ring + glam::Vec3::new(0.0, -14.0, 5.0));
    h.click(ring_at, Modifiers::SHIFT);
    assert_eq!(
        h.app.st.sel.faces.len(),
        2,
        "shift adds: {:?}",
        h.app.st.sel.faces
    );
    // Ctrl removes.
    h.click(at, Modifiers::COMMAND);
    assert!(!h.app.st.sel.faces.contains(&(BodyId(0), FaceId(4))));
    // Clicking empty space clears.
    let empty = h.app.st.view.rect.left_top() + vec2(30.0, 200.0);
    h.click(empty, Modifiers::NONE);
    assert!(h.app.st.sel.faces.is_empty());
}

#[test]
fn box_select_objects() {
    let mut h = Harness::new(true);
    let r = h.app.st.view.rect;
    h.drag(
        r.left_top() + vec2(5.0, 160.0),
        r.right_bottom() - vec2(5.0, 5.0),
        PointerButton::Primary,
    );
    assert_eq!(h.app.st.sel.objects.len(), 2, "box covers both bodies");
    // Hide, then unhide all.
    h.key(Key::H, Modifiers::NONE);
    assert_eq!(h.app.st.view.hidden.len(), 2);
    h.key(Key::H, Modifiers::ALT);
    assert!(h.app.st.view.hidden.is_empty());
}

#[test]
fn lasso_select_with_right_drag() {
    let mut h = Harness::new(true);
    let r = h.app.st.view.rect;
    let m = Modifiers::NONE;
    let pts = [
        r.left_top() + vec2(5.0, 160.0),
        r.right_top() + vec2(-5.0, 160.0),
        r.right_bottom() - vec2(5.0, 5.0),
        r.left_bottom() + vec2(5.0, -5.0),
    ];
    h.frame(vec![Event::PointerMoved(pts[0])]);
    h.frame(vec![Event::PointerButton {
        pos: pts[0],
        button: PointerButton::Secondary,
        pressed: true,
        modifiers: m,
    }]);
    for w in 0..4 {
        for k in 1..=4 {
            let p = pts[w] + (pts[(w + 1) % 4] - pts[w]) * (k as f32 / 4.0);
            h.frame(vec![Event::PointerMoved(p)]);
        }
    }
    h.frame(vec![Event::PointerButton {
        pos: pts[0],
        button: PointerButton::Secondary,
        pressed: false,
        modifiers: m,
    }]);
    h.frames(1);
    assert_eq!(h.app.st.sel.objects.len(), 2);
}

#[test]
fn escape_precedence_tool_then_isolate() {
    let mut h = Harness::new(true);
    h.app.st.sel.objects.insert(BodyId(1));
    h.key(Key::Slash, Modifiers::NONE);
    assert!(h.app.st.view.isolate.is_some());
    h.key(Key::C, Modifiers::NONE);
    assert_eq!(h.app.st.tool.active, Tool::Connect);
    h.key(Key::Escape, Modifiers::NONE);
    assert_eq!(
        h.app.st.tool.active,
        Tool::Select,
        "first Esc leaves the tool"
    );
    assert!(h.app.st.view.isolate.is_some());
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.st.view.isolate.is_none(), "second Esc exits isolate");
}

#[test]
fn edge_loop_double_press() {
    let mut h = Harness::new(true);
    h.key(Key::Num2, Modifiers::NONE);
    // A horizontal edge half way up the boss.
    let i = h
        .app
        .st
        .vd
        .edges
        .iter()
        .position(|e| {
            e.body == BodyId(0)
                && (e.path[0].z - e.path[1].z).abs() < 1e-3
                && e.path[0].z > 20.0
                && e.path[0].z < 40.0
        })
        .expect("edge");
    let sel = h.app.st.vd.edges[i].sel.clone().unwrap();
    h.app.st.sel.edges.insert(sel);
    h.key(Key::L, Modifiers::NONE);
    assert_eq!(h.app.st.sel.edges.len(), 16, "loop around the boss");
    h.frames(10); // let the double-press window pass
    h.app.st.sel.edges.clear();
    h.app
        .st
        .sel
        .edges
        .insert(h.app.st.vd.edges[i].sel.clone().unwrap());
    h.key(Key::L, Modifiers::NONE);
    h.key(Key::L, Modifiers::NONE);
    assert_eq!(h.app.st.sel.edges.len(), 8, "double L = every other");
}

#[test]
fn commands_all_run_without_scene() {
    // Every command must degrade gracefully with no scene and no sample.
    let mut h = Harness::new(false);
    for c in crate::commands::ALL {
        if matches!(
            c,
            Cmd::Quit | Cmd::Open | Cmd::Import | Cmd::SaveAs | Cmd::New
        ) {
            continue; // file dialogs / quitting
        }
        h.app.st.run(*c);
        h.frames(1);
    }
    // And with the sample loaded.
    let mut h = Harness::new(true);
    h.app.st.sel.objects.insert(BodyId(0));
    for c in crate::commands::ALL {
        if matches!(
            c,
            Cmd::Quit | Cmd::Open | Cmd::Import | Cmd::SaveAs | Cmd::New
        ) {
            continue;
        }
        h.app.st.run(*c);
        h.frames(1);
    }
}

#[test]
fn viewport_orbit_with_middle_drag() {
    let mut h = Harness::new(true);
    let yaw = h.app.st.view.camera.yaw;
    let c = h.app.st.view.rect.center();
    h.drag(c, c + vec2(120.0, 0.0), PointerButton::Middle);
    assert!(
        (h.app.st.view.camera.yaw - yaw).abs() > 0.1,
        "middle drag orbits (Blender preset)"
    );
}

#[test]
fn named_view_is_orthographic_until_the_next_orbit() {
    let mut h = Harness::new(true);
    let c = h.app.st.view.rect.center();
    assert!(!h.app.st.view.camera.ortho);
    h.app.st.run(Cmd::ViewTop);
    assert!(h.app.st.view.camera.ortho, "a named view is orthographic");
    h.drag(c, c + vec2(0.0, 80.0), PointerButton::Middle);
    assert!(
        !h.app.st.view.camera.ortho,
        "orbiting returns to perspective"
    );

    // An orthographic camera the user chose stays orthographic.
    h.app.st.run(Cmd::Ortho);
    h.app.st.run(Cmd::ViewFront);
    h.drag(c, c + vec2(120.0, 0.0), PointerButton::Middle);
    assert!(h.app.st.view.camera.ortho, "the user's choice is kept");

    // Switching by hand during a named view keeps that choice too.
    h.app.st.run(Cmd::Ortho);
    h.app.st.run(Cmd::ViewRight);
    h.app.st.run(Cmd::Ortho);
    h.app.st.run(Cmd::Ortho);
    h.drag(c, c + vec2(120.0, 0.0), PointerButton::Middle);
    assert!(h.app.st.view.camera.ortho);
}

#[test]
fn locked_objects_are_left_out_of_select_all_and_edits() {
    let mut h = Harness::new(true);
    h.app.st.local.body_locked.insert(BodyId(0));
    h.key(Key::Num2, Modifiers::NONE);
    h.app.st.run(Cmd::SelectAll);
    assert!(!h.app.st.sel.edges.is_empty());
    assert!(
        h.app.st.sel.edges.iter().all(|e| e.body() != BodyId(0)),
        "edges of the locked body"
    );
    h.key(Key::Num1, Modifiers::NONE);
    h.app.st.run(Cmd::SelectAll);
    assert!(
        h.app.st.sel.verts.iter().all(|v| v.body() != BodyId(0)),
        "vertices of the locked body"
    );
    // Defence in depth: a selection that already holds locked edges.
    h.key(Key::Num2, Modifiers::NONE);
    let locked_edge = h
        .app
        .st
        .vd
        .edges
        .iter()
        .find(|e| e.body == BodyId(0))
        .and_then(|e| e.sel.clone())
        .unwrap();
    h.app.st.sel.edges.insert(locked_edge.clone());
    h.app.st.remove_selected();
    assert!(
        !h.app.st.sel.edges.contains(&locked_edge),
        "remove skips locked bodies"
    );
    h.app.st.sel.edges.insert(locked_edge.clone());
    h.app.st.collapse_selected();
    assert!(
        !h.app.st.sel.edges.contains(&locked_edge),
        "collapse skips locked bodies"
    );
    let i = h
        .app
        .st
        .vd
        .verts
        .iter()
        .position(|v| v.body == BodyId(0))
        .unwrap();
    let j = h
        .app
        .st
        .vd
        .verts
        .iter()
        .rposition(|v| v.body == BodyId(0))
        .unwrap();
    h.app.st.weld(i, j);
    assert!(
        h.app
            .st
            .toasts
            .items
            .last()
            .is_some_and(|t| t.text == crate::strings::TOAST_LOCKED_SKIPPED)
    );
}

#[test]
fn spread_tools_build_one_op_per_body() {
    let mut h = Harness::new(true);
    h.app.st.mode = Mode::Face;
    for f in [3u32, 4] {
        h.app.st.sel.faces.insert((BodyId(0), FaceId(f)));
    }
    h.app.st.sel.faces.insert((BodyId(1), FaceId(0)));
    h.app.st.tool.active = Tool::Connect;
    let ops = h.app.st.segment_ops();
    assert_eq!(ops.len(), 2, "one Connect per body");
    for op in &ops {
        let newtopo_core::ops::Op::Connect { patches, .. } = op else {
            panic!("{op:?}")
        };
        let b = patches.body.expect("body set");
        assert!(
            patches.patches.iter().all(|p| p.body == b),
            "patches of one body only"
        );
    }
    h.app.st.tool.seg.a = 0;
    h.app.st.tool.seg.b = 0;
    assert_eq!(
        h.app.st.segment_ops().len(),
        2,
        "count 0 clears per body too"
    );
    h.app.st.tool.active = Tool::Grid;
    assert_eq!(h.app.st.segment_ops().len(), 2);
}

#[test]
fn escape_closes_dialog_before_leaving_the_tool() {
    let mut h = Harness::new(true);
    h.key(Key::C, Modifiers::NONE);
    assert_eq!(h.app.st.tool.active, Tool::Connect);
    h.app.st.ui.about_open = true;
    h.frames(1);
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.ui.about_open, "Esc closes the dialog");
    assert_eq!(
        h.app.st.tool.active,
        Tool::Connect,
        "the same Esc doesn't also leave the tool"
    );
}

#[test]
fn one_modal_at_a_time_and_esc_closes_the_visible_one() {
    use crate::jobs::{ExportDialog, Modal};
    let mut h = Harness::new(true);
    h.app.st.ui.about_open = true;
    h.app.st.ui.export = Some(ExportDialog {
        format: h.app.st.prefs.export_format,
        opts: h.app.st.prefs.export.clone(),
        units: h.app.st.prefs.units.clone(),
    });
    h.frames(1);
    assert_eq!(h.app.st.active_modal(), Some(Modal::Export));
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.st.ui.export.is_none(), "Esc closes the shown dialog");
    assert!(h.app.st.ui.about_open, "the waiting dialog is untouched");
    assert_eq!(h.app.st.active_modal(), Some(Modal::About));
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.ui.about_open);
    assert_eq!(h.app.st.active_modal(), None);
}

#[test]
fn update_results_follow_manual_and_skip_rules() {
    use crate::update::{Available, Check, Outcome, Version};
    let newer = || Ok(Outcome::Newer(Available::for_version(Version(9, 0, 0))));
    let mut h = Harness::new(true);

    // Automatic check, skipped version: nothing shows.
    h.app.st.prefs.update_skipped = Some("9.0.0".into());
    h.app.st.updates.check = Some(Check::finished(newer(), false));
    h.frames(1);
    assert!(h.app.st.updates.check.is_none());
    assert!(h.app.st.updates.available.is_none());
    assert!(!h.app.st.updates.dialog_open);

    // Manual check shows it even when skipped, and opens the dialog.
    h.app.st.updates.check = Some(Check::finished(newer(), true));
    h.frames(1);
    assert_eq!(
        h.app.st.updates.available.as_ref().map(|a| a.version),
        Some(Version(9, 0, 0))
    );
    assert!(h.app.st.updates.dialog_open);
    h.key(Key::Escape, Modifiers::NONE);
    assert!(
        !h.app.st.updates.dialog_open,
        "Esc closes the update dialog"
    );

    // Automatic check, new version not skipped: chip, no dialog.
    h.app.st.prefs.update_skipped = None;
    h.app.st.updates.available = None;
    h.app.st.updates.check = Some(Check::finished(newer(), false));
    h.frames(1);
    assert!(h.app.st.updates.available.is_some());
    assert!(!h.app.st.updates.dialog_open);

    // Up to date clears a stale notice; errors from automatic checks stay quiet.
    h.app.st.updates.check = Some(Check::finished(
        Ok(Outcome::UpToDate(Version(9, 0, 0))),
        false,
    ));
    h.frames(1);
    assert!(h.app.st.updates.available.is_none());
    let toasts = h.app.st.toasts.items.len();
    h.app.st.updates.check = Some(Check::finished(Err("offline".into()), false));
    h.frames(1);
    assert_eq!(
        h.app.st.toasts.items.len(),
        toasts,
        "automatic errors don't toast"
    );
}

#[test]
fn update_question_is_remembered_and_never_shown_headless() {
    let mut h = Harness::new(false);
    // Screenshot/test mode never asks or checks: not at startup, and not
    // when the command runs (no request leaves a test run).
    h.app.st.startup_update_check();
    assert!(!h.app.st.updates.ask_open);
    assert!(h.app.st.updates.check.is_none());
    h.app.st.run(Cmd::CheckUpdates);
    assert!(h.app.st.updates.check.is_none(), "no network in tests");
    h.app.st.updates.ask_open = true;
    h.frames(1);
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.updates.ask_open);
    assert_eq!(
        h.app.st.prefs.update_check,
        Some(false),
        "Esc on the question means don't check"
    );
}

#[test]
fn esc_spares_a_dialog_that_arrived_unseen() {
    use crate::jobs::{ExportDialog, ImportReport, Modal};
    let mut h = Harness::new(true);
    h.app.st.ui.export = Some(ExportDialog {
        format: h.app.st.prefs.export_format,
        opts: h.app.st.prefs.export.clone(),
        units: h.app.st.prefs.units.clone(),
    });
    h.frames(1);
    assert_eq!(h.app.st.ui.shown_modal, Some(Modal::Export));
    // A job finishes (poll_jobs runs before input) in the same frame as Esc.
    h.app.st.ui.import_report = Some(ImportReport {
        file: "part.step".into(),
        bodies: 1,
        faces: 6,
        fixes: vec![],
        failed_faces: 0,
        warnings: vec![],
        errors: vec![],
    });
    h.key(Key::Escape, Modifiers::NONE);
    assert!(
        h.app.st.ui.export.is_none(),
        "Esc closes the visible Export"
    );
    assert!(
        h.app.st.ui.import_report.is_some(),
        "the unseen report survives and shows next"
    );
    h.frames(1);
    assert_eq!(h.app.st.ui.shown_modal, Some(Modal::ImportReport));
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.st.ui.import_report.is_none());
}

#[test]
fn update_dialog_waits_for_other_dialogs() {
    use crate::update::{Available, Version};
    let mut h = Harness::new(true);
    h.app.st.ui.about_open = true;
    h.app.st.updates.available = Some(Available::for_version(Version(9, 0, 0)));
    h.app.st.updates.dialog_open = true;
    h.frames(1);
    // About is the visible dialog, so Esc closes About and the update
    // dialog is still pending.
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.ui.about_open);
    assert!(h.app.st.updates.dialog_open);
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.updates.dialog_open);
}

#[test]
fn update_dialog_waits_for_shortcut_capture() {
    use crate::update::{Available, Version};
    let mut h = Harness::new(true);
    h.app.st.ui.key_capture = Some(crate::palette::KeyCapture {
        cmd: crate::commands::Cmd::Connect,
        captured: None,
        double: false,
    });
    h.app.st.updates.available = Some(Available::for_version(Version(9, 0, 0)));
    h.app.st.updates.dialog_open = true;
    h.frames(2);
    assert!(h.app.st.ui.key_capture.is_some(), "capture keeps the focus");
    assert!(
        h.app.st.updates.dialog_open,
        "update dialog is still pending"
    );
}

#[test]
fn esc_spares_an_update_dialog_that_arrived_unseen() {
    use crate::update::{Available, Check, Outcome, Version};
    let mut h = Harness::new(true);
    h.app.st.ui.prefs_open = true;
    h.frames(1);
    // A manual check finishes in the same frame as an Esc meant for
    // Preferences: Preferences closes, the new notice survives.
    h.app.st.updates.check = Some(Check::finished(
        Ok(Outcome::Newer(Available::for_version(Version(9, 0, 0)))),
        true,
    ));
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.ui.prefs_open);
    assert!(h.app.st.updates.dialog_open);
    h.frames(1);
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.updates.dialog_open, "seen, so Esc closes it");
}

#[test]
fn only_one_update_dialog_at_a_time() {
    use crate::update::{Available, UpdateDialog, Version};
    let mut h = Harness::new(true);
    h.app.st.updates.ask_open = true;
    h.app.st.updates.available = Some(Available::for_version(Version(9, 0, 0)));
    h.app.st.updates.dialog_open = true;
    h.frames(1);
    assert_eq!(h.app.st.updates.shown, Some(UpdateDialog::Available));
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.updates.dialog_open);
    assert!(h.app.st.updates.ask_open, "the question waits its turn");
    h.frames(1);
    assert_eq!(h.app.st.updates.shown, Some(UpdateDialog::Ask));
}

#[test]
fn rename_field_can_be_left_and_cancelled() {
    use crate::panels::RenameTarget;
    let mut h = Harness::new(false);
    h.app.st.doc.set_scene(
        newtopo_core::scene::Scene::new(newtopo_kernel::default_kernel()),
        None,
    );
    h.frames(1);
    let id = h.app.st.layer_rows()[0].id;
    let name = |h: &Harness| {
        h.app
            .st
            .layer_rows()
            .iter()
            .find(|l| l.id == id)
            .map(|l| l.name.clone())
    };
    h.app.st.ui.outliner.renaming = Some((RenameTarget::Layer(id), "Renamed".into()));
    h.app.st.ui.outliner.focus_rename = true;
    h.frames(3);
    assert!(h.app.st.ui.outliner.renaming.is_some(), "still editing");
    assert!(
        !h.app.st.ui.outliner.focus_rename,
        "focus is asked for once"
    );
    // Clicking elsewhere leaves the field and keeps the typed name.
    h.click(pos2(800.0, 500.0), Modifiers::NONE);
    assert!(h.app.st.ui.outliner.renaming.is_none(), "the field let go");
    assert_eq!(name(&h).as_deref(), Some("Renamed"));
    // Esc cancels without renaming (and doesn't reach tools or dialogs).
    h.app.st.ui.outliner.renaming = Some((RenameTarget::Layer(id), "Other".into()));
    h.app.st.ui.outliner.focus_rename = true;
    h.frames(2);
    // With a mesh preview open, that Esc cancels the rename only.
    h.app.st.apply(newtopo_core::Op::SetAutofill { on: true });
    h.frames(2);
    assert!(h.app.st.doc.in_preview());
    assert!(h.app.st.ui.outliner.renaming.is_some());
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.st.ui.outliner.renaming.is_none());
    assert_eq!(name(&h).as_deref(), Some("Renamed"));
    assert!(h.app.st.doc.in_preview(), "the preview survives");
    h.frames(1);
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.doc.in_preview(), "the next Esc discards it");
}

#[test]
fn mesh_changes_preview_until_applied() {
    use newtopo_core::Op;
    let mut h = Harness::new(false);
    h.app.st.doc.set_scene(
        newtopo_core::scene::Scene::new(newtopo_kernel::default_kernel()),
        None,
    );
    h.frames(1);
    let autofill = |h: &Harness| h.app.st.scene_toggles().is_some_and(|s| s.autofill);
    assert!(!autofill(&h), "new scenes start with auto-fill off");

    // A mesh change opens a preview and isn't written yet.
    h.app.st.apply(Op::SetAutofill { on: true });
    h.frames(1);
    assert!(h.app.st.doc.in_preview());
    assert!(autofill(&h), "the preview shows the change");
    let tmp = tempfile::tempdir().unwrap();
    assert!(
        h.app.st.doc.save(&tmp.path().join("x.ntopo")).is_err(),
        "nothing is saved while previewing"
    );
    // Enter applies.
    h.key(Key::Enter, Modifiers::NONE);
    assert!(!h.app.st.doc.in_preview());
    assert!(autofill(&h));
    assert!(h.app.st.doc.save(&tmp.path().join("x.ntopo")).is_ok());

    // Esc discards.
    h.app.st.apply(Op::SetAutofill { on: false });
    h.frames(1);
    assert!(h.app.st.doc.in_preview());
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.doc.in_preview());
    assert!(autofill(&h), "discarded: still on");
    assert!(
        !h.app.st.doc.is_dirty(),
        "a discarded preview leaves a saved document saved"
    );

    // Undo discards too, and the applied change undoes in one step.
    h.app.st.apply(Op::SetAutofill { on: false });
    h.app.st.run(Cmd::Undo);
    assert!(!h.app.st.doc.in_preview());
    assert!(autofill(&h));
    assert!(!h.app.st.doc.is_dirty(), "undo of a preview too");
    h.app.st.run(Cmd::Undo);
    assert!(!autofill(&h), "the applied preview was one undo step");
}

#[test]
fn autofill_compare_shows_the_mesh_even_when_compare_was_on() {
    use newtopo_core::Op;
    let mut h = Harness::new(false);
    h.app.st.doc.set_scene(
        newtopo_core::scene::Scene::new(newtopo_kernel::default_kernel()),
        None,
    );
    h.frames(1);
    // A preview in CAD display, with Compare already switched on.
    h.app.st.apply(Op::SetLink { on: true });
    h.app.st.apply(Op::SetAutofill { on: true });
    h.frames(1);
    assert!(h.app.st.doc.in_preview());
    h.app.st.view.preview = false;
    h.app.st.view.compare = true;
    h.app.st.run(Cmd::AutoFill);
    assert!(h.app.st.view.compare);
    assert!(h.app.st.view.preview, "both sides show the output mesh");
    // Discard returns to the display mode from before.
    h.app.st.discard_preview();
    assert!(!h.app.st.view.compare);
    assert!(!h.app.st.view.preview);
}

#[test]
fn refused_op_leaves_no_preview_open() {
    use newtopo_core::Op;
    use newtopo_core::ops::PatchSel;
    let mut h = Harness::new(false);
    h.app.st.doc.set_scene(
        newtopo_core::scene::Scene::new(newtopo_kernel::default_kernel()),
        None,
    );
    h.frames(1);
    // No such body/face: the op is refused, so nothing is pending.
    let r = h.app.st.apply(Op::Connect {
        patches: PatchSel {
            faces: vec![9999],
            ..Default::default()
        },
        a: 4,
        b: 0,
        start_on_seam: false,
    });
    assert!(r.is_none(), "refused");
    assert!(!h.app.st.doc.in_preview(), "no empty preview blocks saving");
}

// ------------------------------------------------------------- mesh mode

/// A real scene (mock kernel): a box with a 4 × 4 grid on every face.
fn mesh_harness(warning: bool) -> (Harness, BodyId) {
    mesh_harness_on(
        warning,
        std::sync::Arc::new(newtopo_kernel::mock::MockKernel::new()),
    )
}

fn mesh_harness_on(
    warning: bool,
    k: std::sync::Arc<dyn newtopo_kernel::CadKernel>,
) -> (Harness, BodyId) {
    use newtopo_core::Op;
    use newtopo_core::ops::PatchSel;
    let mut h = Harness::new(false);
    h.app.st.prefs.mesh_warning = warning;
    let mut s = newtopo_core::scene::Scene::new(k);
    let body = newtopo_kernel::mock::MockBody::make_box(glam::DVec3::new(40.0, 30.0, 20.0));
    let b = s
        .add_body(
            &body.to_brep_bytes(),
            newtopo_kernel::BodyAttributes {
                name: "Box".into(),
                transform: glam::DMat4::IDENTITY,
                ..Default::default()
            },
            Default::default(),
        )
        .unwrap();
    s.apply(Op::SetAutofill { on: true }).unwrap();
    for f in 0..6 {
        s.apply(Op::Grid {
            patches: PatchSel {
                faces: vec![f],
                ..Default::default()
            },
            u: 4,
            v: 4,
            start_on_seam: false,
            spacing: newtopo_core::doc::Spacing::ArcLength,
        })
        .unwrap();
    }
    h.app.st.doc.set_scene(s, None);
    h.frames(3);
    (h, b)
}

fn enter_mesh(h: &mut Harness) {
    h.app.st.prefs.mesh_warning = false;
    h.key(Key::M, Modifiers::NONE);
    h.frames(2);
    assert!(h.app.st.in_mesh_mode());
}

/// Enter: keep the open preview (the tools with values show their result
/// as one).
fn apply(h: &mut Harness) {
    assert!(h.app.st.doc.in_preview(), "a preview is open");
    h.key(Key::Enter, Modifiers::NONE);
    assert!(!h.app.st.doc.in_preview(), "applied");
}

fn has_edits(h: &Harness, b: BodyId) -> bool {
    h.app.st.doc.scene.as_ref().unwrap().has_mesh_edits(b)
}

/// A visible interior (non-CAD) edge of the editable mesh: the one nearest
/// the camera.
fn near_edge(h: &Harness) -> usize {
    let eye = h.app.st.view.camera.eye().as_vec3();
    let vd = &h.app.st.vd;
    (0..vd.edges.len())
        .filter(|&i| vd.edges[i].kind != crate::viewdata::EdgeKind::Cad)
        .min_by(|&a, &b| {
            let m = |i: usize| {
                vd.edges[i].path[0]
                    .lerp(vd.edges[i].path[1], 0.5)
                    .distance(eye)
            };
            m(a).total_cmp(&m(b))
        })
        .unwrap()
}

fn edge_mid(h: &Harness, i: usize) -> Pos2 {
    let e = &h.app.st.vd.edges[i];
    h.screen_of(e.path[0].lerp(e.path[1], 0.5))
}

fn edge_pair(h: &Harness, i: usize) -> [u32; 2] {
    let crate::selection::EdgeSel::Index(b, k) = h.app.st.vd.edges[i].sel.clone().unwrap() else {
        panic!("mesh edges are indexed");
    };
    let (x, y) = h.app.st.mm.edges[&b][k as usize];
    [x, y]
}

#[test]
fn mesh_mode_warns_once_and_the_tick_box_turns_it_off() {
    let (mut h, _) = mesh_harness(true);
    let cad_accent = h.app.st.pal.accent;
    h.key(Key::M, Modifiers::NONE);
    assert!(h.app.st.mm.dialog, "the first switch asks");
    assert!(
        !h.app.st.in_mesh_mode(),
        "nothing switches before the answer"
    );
    // Cancel (Esc) stays in CAD mode.
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.mm.dialog);
    assert!(!h.app.st.in_mesh_mode());
    // Asked again; confirm without the tick: no more questions this session.
    h.key(Key::M, Modifiers::NONE);
    assert!(h.app.st.mm.dialog);
    h.app.st.confirm_mesh_warning();
    h.frames(2);
    assert!(h.app.st.in_mesh_mode());
    assert!(
        h.app.st.prefs.mesh_warning,
        "no tick: still on for next time"
    );
    assert_eq!(
        h.app.st.pal.accent, h.app.st.pal.mesh_accent,
        "amber accent"
    );
    assert_ne!(h.app.st.pal.accent, cad_accent);
    h.key(Key::M, Modifiers::NONE);
    assert!(!h.app.st.in_mesh_mode());
    assert_eq!(h.app.st.pal.accent, cad_accent, "the CAD accent is back");
    h.key(Key::M, Modifiers::NONE);
    assert!(!h.app.st.mm.dialog, "once per session");
    assert!(h.app.st.in_mesh_mode());

    // A new session asks again; the tick box turns the warning off.
    let (mut h, _) = mesh_harness(true);
    h.key(Key::M, Modifiers::NONE);
    assert!(h.app.st.mm.dialog);
    h.app.st.mm.dont_show = true;
    h.app.st.confirm_mesh_warning();
    assert!(h.app.st.in_mesh_mode());
    assert!(!h.app.st.prefs.mesh_warning, "stored in preferences");
    assert!(h.app.st.dirty_settings);
    // The Preferences row turns it back on.
    h.app.st.prefs.mesh_warning = true;
    let (mut h2, _) = mesh_harness(true);
    h2.key(Key::M, Modifiers::NONE);
    assert!(h2.app.st.mm.dialog);
}

#[test]
fn mesh_and_cad_tools_stay_in_their_mode() {
    let (mut h, _) = mesh_harness(false);
    // A mesh tool in CAD mode: refused with a toast.
    let n = h.app.st.toasts.items.len();
    h.key(Key::R, Modifiers::SHIFT);
    assert_eq!(h.app.st.mm.tool, crate::meshmode::MeshTool::Select);
    assert!(h.app.st.toasts.items.len() > n);
    enter_mesh(&mut h);
    assert_eq!(h.app.st.mode, Mode::Edge, "mesh mode starts in edge mode");
    // CAD tools are not available in mesh mode.
    h.key(Key::C, Modifiers::NONE);
    assert_eq!(h.app.st.tool.active, Tool::Select);
    assert!(
        h.app
            .st
            .toasts
            .items
            .last()
            .unwrap()
            .text
            .contains("CAD tool"),
        "{:?}",
        h.app.st.toasts.items.last()
    );
    // Object mode belongs to CAD editing.
    h.key(Key::Num4, Modifiers::NONE);
    assert_ne!(h.app.st.mode, Mode::Object);
    // The CAD selection comes back on return, the mesh one stays apart.
    h.key(Key::Num1, Modifiers::NONE);
    let first = h.app.st.vd.verts[0].sel.clone();
    h.app.st.sel.verts.insert(first);
    h.key(Key::M, Modifiers::NONE);
    assert!(!h.app.st.in_mesh_mode());
    assert_eq!(h.app.st.mode, Mode::Object);
    assert!(h.app.st.sel.verts.is_empty());
    h.key(Key::M, Modifiers::NONE);
    assert_eq!(h.app.st.mode, Mode::Vertex);
    assert_eq!(h.app.st.sel.verts.len(), 1);
}

#[test]
fn alt_click_selects_an_edge_loop_and_shift_alt_adds() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    let i = near_edge(&h);
    let at = edge_mid(&h, i);
    let e = edge_pair(&h, i);
    let m = h.app.st.mm.meshes[&b].clone();
    let expect = newtopo_core::meshedit::edge_loop(&m, e[0], e[1]).unwrap();
    assert!(expect.len() > 1);
    h.click(at, Modifiers::ALT);
    assert_eq!(
        h.app.st.sel.edges.len(),
        expect.len(),
        "{:?}",
        h.app.st.sel.edges
    );
    for x in &expect {
        let k = h.app.st.mm.edges[&b].binary_search(&(x[0], x[1])).unwrap();
        assert!(
            h.app
                .st
                .sel
                .edges
                .contains(&crate::selection::EdgeSel::Index(b, k as u32))
        );
    }
    // A plain click replaces it with one edge (wait out the double-click
    // time: a double-click selects the loop too).
    h.frames(10);
    h.click(at, Modifiers::NONE);
    assert_eq!(h.app.st.sel.edges.len(), 1);
    // Shift+Alt on a crossing edge adds its loop.
    let cross = (0..h.app.st.vd.edges.len())
        .filter(|&j| {
            let p = edge_pair(&h, j);
            j != i
                && (p.contains(&e[0]) || p.contains(&e[1]))
                && !expect.contains(&p)
                && h.app.st.vd.edges[j].kind != crate::viewdata::EdgeKind::Cad
        })
        .min_by(|&a, &c| {
            let eye = h.app.st.view.camera.eye().as_vec3();
            let d = |j: usize| {
                h.app.st.vd.edges[j].path[0]
                    .lerp(h.app.st.vd.edges[j].path[1], 0.5)
                    .distance(eye)
            };
            d(a).total_cmp(&d(c))
        })
        .unwrap();
    h.frames(10);
    h.click(at, Modifiers::ALT);
    let one = h.app.st.sel.edges.len();
    h.frames(10);
    let mid = edge_mid(&h, cross);
    h.click(mid, Modifiers::ALT | Modifiers::SHIFT);
    assert!(
        h.app.st.sel.edges.len() > one,
        "Shift+Alt adds the second loop"
    );
}

/// Ctrl+Alt+click selects the edge ring: the edges across the quads from
/// the clicked one, none of them sharing a vertex with it.
#[test]
fn ctrl_alt_click_selects_the_edge_ring() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    let i = near_edge(&h);
    let at = edge_mid(&h, i);
    h.click(at, Modifiers::ALT | Modifiers::COMMAND);
    let ring = h.app.st.mesh_sel_edges()[&b].clone();
    assert!(ring.len() > 2, "{ring:?}");
    let m = h.app.st.mm.meshes[&b].clone();
    // The clicked edge: the one edge of the ring that is also on a loop
    // through a ring edge with the other ring edges across from it.
    let shared: Vec<[u32; 2]> = ring
        .iter()
        .copied()
        .filter(|e| {
            let mut r = newtopo_core::meshedit::edge_ring(&m, e[0], e[1]).unwrap();
            r.iter_mut().for_each(|x| x.sort_unstable());
            let mut want = ring.clone();
            want.iter_mut().for_each(|x| x.sort_unstable());
            r.sort_unstable();
            want.sort_unstable();
            r == want
        })
        .collect();
    assert!(!shared.is_empty(), "the selection is one edge ring");
    for (i, e) in ring.iter().enumerate() {
        for f in &ring[i + 1..] {
            assert!(
                !e.iter().any(|v| f.contains(v)),
                "ring edges share no vertex"
            );
        }
    }
    assert_eq!(
        {
            let mut r = newtopo_core::meshedit::edge_ring(&m, shared[0][0], shared[0][1]).unwrap();
            r.sort_unstable();
            r
        },
        {
            let mut r = ring.clone();
            r.iter_mut().for_each(|e| e.sort_unstable());
            r.sort_unstable();
            r
        }
    );
}

/// `R` selects the ring of the selected edge: the route to ring selection
/// that does not need Alt+click (the Maya navigation preset orbits on it).
#[test]
fn r_selects_the_ring_of_the_selected_edge_in_mesh_mode() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    let at = edge_mid(&h, near_edge(&h));
    h.click(at, Modifiers::NONE);
    let one = h.app.st.mesh_sel_edges()[&b].clone();
    assert_eq!(one.len(), 1);
    let m = h.app.st.mm.meshes[&b].clone();
    let mut want = newtopo_core::meshedit::edge_ring(&m, one[0][0], one[0][1]).unwrap();
    want.iter_mut().for_each(|e| e.sort_unstable());
    want.sort_unstable();
    assert!(want.len() > 2);
    h.key(Key::R, Modifiers::NONE);
    let mut got = h.app.st.mesh_sel_edges()[&b].clone();
    got.iter_mut().for_each(|e| e.sort_unstable());
    got.sort_unstable();
    assert_eq!(got, want);
}

/// `R` twice in quick succession: "every other in ring" belongs to CAD
/// editing, so in mesh mode the ring of the first press stays selected.
#[test]
fn r_twice_keeps_the_ring_in_mesh_mode() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    let at = edge_mid(&h, near_edge(&h));
    h.click(at, Modifiers::NONE);
    h.key(Key::R, Modifiers::NONE);
    let ring = h.app.st.mesh_sel_edges()[&b].clone();
    assert!(ring.len() > 2);
    h.key(Key::R, Modifiers::NONE);
    assert_eq!(h.app.st.mesh_sel_edges()[&b], ring);
}

/// Merge at Center on four selected vertices leaves one.
#[test]
fn merge_at_center_runs_on_the_selected_vertices() {
    use crate::selection::VertSel;
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    h.key(Key::Num1, Modifiers::NONE);
    let m = h.app.st.mm.meshes[&b].clone();
    // The corners of a quad with only free vertices.
    let free = |v: u32| {
        newtopo_core::meshedit::slide_candidates(&m, &[v], Default::default()).unwrap()[0]
            .1
            .len()
            == 4
    };
    let quad = m
        .polygons
        .iter()
        .find(|p| p.verts.len() == 4 && p.verts.iter().all(|&v| free(v)))
        .expect("an inner quad")
        .verts
        .clone();
    for &v in &quad {
        h.app.st.sel.verts.insert(VertSel::Index(b, v));
    }
    let before = m.positions.len();
    h.app.st.run(Cmd::MeshMergeAtCenter);
    let after = mesh_of(&h, b).expect("an edit");
    assert_eq!(after.positions.len() + 3, before);
    assert_eq!(h.app.st.sel.verts.len(), 1, "the merged vertex is selected");
    h.app.st.run(Cmd::Undo);
    assert!(!has_edits(&h, b), "one undo step");
}

#[test]
fn ctrl_click_selects_the_shortest_path() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    h.key(Key::Num1, Modifiers::NONE);
    assert_eq!(h.app.st.mode, Mode::Vertex);
    let eye = h.app.st.view.camera.eye().as_vec3();
    let cam = h.app.st.camera_matrices();
    let m = h.app.st.mm.meshes[&b].clone();
    // Two visible vertices a few edges apart.
    let mut order: Vec<usize> = (0..h.app.st.vd.verts.len()).collect();
    order.sort_by(|&a, &c| {
        let d = |i: usize| h.app.st.vd.verts[i].pos.distance(eye);
        d(a).total_cmp(&d(c))
    });
    let vid = |i: usize| match h.app.st.vd.verts[i].sel {
        crate::selection::VertSel::Index(_, v) => v,
        _ => unreachable!(),
    };
    let a = order[0];
    let far = order
        .iter()
        .take(40)
        .copied()
        .filter(|&i| {
            h.app
                .st
                .vd
                .pick
                .is_visible(&cam, h.app.st.vd.verts[i].pos.as_dvec3(), 0.1)
        })
        .max_by_key(|&i| {
            newtopo_core::meshedit::shortest_path(&m, vid(a), vid(i))
                .unwrap()
                .len()
        })
        .unwrap();
    let path = newtopo_core::meshedit::shortest_path(&m, vid(a), vid(far)).unwrap();
    assert!(path.len() >= 3, "{path:?}");
    h.click(h.screen_of(h.app.st.vd.verts[a].pos), Modifiers::NONE);
    assert_eq!(h.app.st.sel.verts.len(), 1);
    h.click(h.screen_of(h.app.st.vd.verts[far].pos), Modifiers::COMMAND);
    let got: std::collections::BTreeSet<u32> = h
        .app
        .st
        .sel
        .verts
        .iter()
        .map(|v| match v {
            crate::selection::VertSel::Index(_, i) => *i,
            _ => unreachable!(),
        })
        .collect();
    let want: std::collections::BTreeSet<u32> = path.iter().copied().collect();
    assert_eq!(got, want);
}

/// Select the edge loop through the nearest interior edge.
fn select_loop(h: &mut Harness) {
    let i = near_edge(h);
    let at = edge_mid(h, i);
    h.click(at, Modifiers::ALT);
    assert!(h.app.st.sel.edges.len() > 1);
}

#[test]
fn mesh_edits_lock_cad_editing_until_discarded() {
    use newtopo_core::Op;
    use newtopo_core::ops::PatchSel;
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    assert!(!has_edits(&h, b), "entering bakes but writes nothing");
    h.app.st.run(Cmd::MeshSpace);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    h.frames(1);
    assert!(has_edits(&h, b), "{:?}", h.app.st.toasts.items.last());
    // Shown as a preview; leaving mesh mode waits for Apply or Discard.
    h.key(Key::M, Modifiers::NONE);
    assert!(h.app.st.in_mesh_mode(), "the preview is still open");
    apply(&mut h);
    h.key(Key::M, Modifiers::NONE);
    let grid = Op::Grid {
        patches: PatchSel {
            faces: vec![0],
            ..Default::default()
        },
        u: 7,
        v: 7,
        start_on_seam: false,
        spacing: newtopo_core::doc::Spacing::ArcLength,
    };
    assert!(h.app.st.apply(grid.clone()).is_none(), "refused");
    assert!(
        h.app
            .st
            .toasts
            .items
            .last()
            .unwrap()
            .text
            .contains("locked"),
        "{:?}",
        h.app.st.toasts.items.last()
    );
    assert!(!h.app.st.doc.in_preview());
    // Discard (no prompt, undoable) unlocks it.
    h.app.st.sel.objects.insert(b);
    h.app.st.run(Cmd::MeshDiscard);
    assert!(!has_edits(&h, b));
    assert!(h.app.st.apply(grid).is_some(), "CAD-editable again");
    h.app.st.discard_preview();
    h.app.st.run(Cmd::Undo);
    assert!(has_edits(&h, b), "discard is one undo step");
}

/// The tools with values show their result as a preview with the Apply
/// bar: values update it, Esc (or Undo) puts everything back, Enter keeps
/// it as one undo step.
#[test]
fn a_mesh_tool_with_values_previews_until_applied() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    let sel = h.app.st.sel.edges.clone();
    assert!(!sel.is_empty());
    let baked = h.app.st.mm.meshes[&b].clone();
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    h.frames(2);
    assert!(h.app.st.doc.in_preview(), "shown as a preview");
    let note = h.app.st.mm.preview_note.clone().unwrap();
    assert!(note.starts_with("Relax"), "{note}");
    let first = mesh_of(&h, b).unwrap();
    assert_ne!(*first, *baked);
    // A value updates the preview.
    h.app.st.mm.params.relax_iterations = 25;
    h.app.st.mesh_params_changed();
    assert!(h.app.st.doc.in_preview());
    assert_ne!(*mesh_of(&h, b).unwrap(), *first);
    // Saving waits for the preview.
    assert!(h.app.st.blocked_by_preview());
    // Esc: nothing is left, no undo step, and the selection is back.
    h.key(Key::Escape, Modifiers::NONE);
    h.frames(2);
    assert!(!h.app.st.doc.in_preview());
    assert!(!has_edits(&h, b));
    assert!(!h.app.st.doc.can_redo(), "a discarded preview is gone");
    assert_eq!(h.app.st.sel.edges, sel, "the selection from before");
    assert_eq!(*h.app.st.mm.meshes[&b], *baked);
    assert!(
        h.app.st.in_mesh_mode(),
        "Esc took the preview, not the mode"
    );
    // Undo discards an open preview too.
    h.app.st.run(Cmd::MeshRelax);
    assert!(h.app.st.doc.in_preview());
    h.app.st.run(Cmd::Undo);
    assert!(!h.app.st.doc.in_preview() && !has_edits(&h, b));
    // Enter keeps it: one undo step, and the values are no longer live.
    h.app.st.run(Cmd::MeshRelax);
    let kept = mesh_of(&h, b).unwrap();
    apply(&mut h);
    assert_eq!(*mesh_of(&h, b).unwrap(), *kept);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.mesh_params_changed();
    assert_eq!(*mesh_of(&h, b).unwrap(), *kept, "applied is applied");
    h.app.st.run(Cmd::Undo);
    assert!(!has_edits(&h, b), "one undo step");
    h.app.st.run(Cmd::Redo);
    assert_eq!(*mesh_of(&h, b).unwrap(), *kept);
}

/// A tool whose first run changes nothing opens no preview; a value that
/// then makes it change something opens one (the edit is never applied
/// without the bar).
#[test]
fn a_value_that_makes_an_unchanged_tool_change_something_opens_the_preview() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.params.merge_selected = false;
    h.app.st.mm.params.merge_pct = 1e-7;
    let sel = h.app.st.sel.edges.clone();
    h.app.st.run(Cmd::MeshMergeByDistance);
    assert!(
        !h.app.st.doc.in_preview(),
        "nothing merged, nothing to preview"
    );
    assert!(!has_edits(&h, b));
    // The tool still says what it found, and the selection is untouched.
    assert!(
        h.app
            .st
            .toasts
            .items
            .last()
            .is_some_and(|t| t.text.contains("No vertices closer")),
        "{:?}",
        h.app.st.toasts.items.last()
    );
    assert!(h.app.st.mm.preview_note.is_none());
    assert_eq!(h.app.st.sel.edges, sel);
    h.app.st.mm.params.merge_pct = 30.0;
    h.app.st.mesh_params_changed();
    assert!(has_edits(&h, b), "{:?}", h.app.st.toasts.items.last());
    assert!(h.app.st.doc.in_preview(), "the edit is a preview");
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.doc.in_preview() && !has_edits(&h, b));
    assert_eq!(h.app.st.sel.edges, sel, "Discard puts the selection back");
}

/// A scene replaced while a mesh preview is open takes nothing of it
/// along: the abandoned edit is not logged as applied in the next scene.
#[test]
fn a_new_scene_forgets_an_open_mesh_preview() {
    let (mut h, _) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.run(Cmd::MeshRelax);
    assert!(h.app.st.doc.in_preview());
    assert!(!h.app.st.mm.preview_log.is_empty());
    h.app.st.do_pending(crate::app::PendingAfterPrompt::New);
    let mm = &h.app.st.mm;
    assert!(mm.preview_log.is_empty() && mm.preview_note.is_none());
    assert!(mm.preview_sel.is_none() && mm.last.is_none());
}

/// Merge at Center is direct, and its hint says so (not "Esc discards").
#[test]
fn merge_at_center_does_not_claim_to_be_a_preview() {
    use crate::meshmode::MeshTool;
    assert!(!MeshTool::MergeAtCenter.hint().contains("preview"));
    assert!(MeshTool::MergeAtCenter.hint().contains("Undo"));
    assert!(MeshTool::LoopCleanup.hint().contains("preview"));
}

/// Slides, Target Merge and Merge at Center are the edit themselves: no
/// preview, no bar.
#[test]
fn direct_mesh_tools_open_no_preview() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.tool = crate::meshmode::MeshTool::EdgeSlide;
    h.app.st.mm.params.eslide_factor = 0.3;
    h.app.st.mesh_params_changed();
    assert!(has_edits(&h, b));
    assert!(!h.app.st.doc.in_preview());
    for t in [
        crate::meshmode::MeshTool::VertexSlide,
        crate::meshmode::MeshTool::EdgeSlide,
        crate::meshmode::MeshTool::TargetMerge,
        crate::meshmode::MeshTool::MergeAtCenter,
        crate::meshmode::MeshTool::Select,
    ] {
        assert!(!t.previews(), "{t:?}");
    }
}

#[test]
fn undo_and_redo_work_across_modes() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    assert!(has_edits(&h, b));
    let edited = h.app.st.doc.scene.as_ref().unwrap().mesh_edit(b).unwrap();
    // Live values: redo the edit with more iterations, still one step.
    h.app.st.mm.params.relax_iterations = 25;
    h.app.st.mesh_params_changed();
    let more = h.app.st.doc.scene.as_ref().unwrap().mesh_edit(b).unwrap();
    assert_ne!(*more, *edited, "the new value took effect");
    apply(&mut h);
    // Back to CAD, undo there: the mesh edit (one step) is gone.
    h.key(Key::M, Modifiers::NONE);
    h.key(Key::Z, Modifiers::COMMAND);
    assert!(!has_edits(&h, b));
    h.key(Key::Y, Modifiers::COMMAND);
    assert!(has_edits(&h, b));
    // In mesh mode the view shows the redone mesh; undo there too.
    h.key(Key::M, Modifiers::NONE);
    h.frames(1);
    assert!(std::sync::Arc::ptr_eq(
        &h.app.st.mm.meshes[&b],
        &h.app.st.doc.scene.as_ref().unwrap().mesh_edit(b).unwrap()
    ));
    h.key(Key::Z, Modifiers::COMMAND);
    h.frames(1);
    assert!(!has_edits(&h, b));
    assert!(h.app.st.sel.edges.is_empty(), "stale selection is dropped");
}

#[test]
fn a_mesh_edit_survives_save_and_open() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.run(Cmd::MeshRelax);
    assert!(has_edits(&h, b));
    apply(&mut h);
    let before = h.app.st.doc.scene.as_ref().unwrap().mesh_edit(b).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("edited.ntopo");
    h.app.st.doc.save(&p).unwrap();
    let mut h2 = Harness::new(false);
    let k = std::sync::Arc::new(newtopo_kernel::mock::MockKernel::new());
    h2.app.st.doc.set_scene(
        newtopo_core::scene::Scene::load(k, &p).unwrap(),
        Some(p.clone()),
    );
    h2.frames(2);
    let s2 = h2.app.st.doc.scene.as_ref().unwrap();
    let b2 = s2.body_ids()[0];
    assert!(s2.has_mesh_edits(b2));
    let after = s2.mesh_edit(b2).unwrap();
    assert_eq!(after.positions, before.positions);
    assert_eq!(after.polygons, before.polygons);
}

/// Export and the Blender bridge read `ViewData::outputs`; in mesh mode it
/// must hold the edited mesh, for hidden objects too.
#[test]
fn export_in_mesh_mode_sends_the_edited_mesh() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.run(Cmd::MeshRelax);
    assert!(has_edits(&h, b));
    let want = h
        .app
        .st
        .doc
        .scene
        .as_mut()
        .unwrap()
        .effective_output_of(b)
        .unwrap();
    h.app.st.view.hidden.insert(b);
    h.app.st.invalidate_view();
    h.frames(1);
    assert!(h.app.st.in_mesh_mode());
    let items = h.app.st.export_items().unwrap();
    assert_eq!(items.len(), 1, "the hidden, edited object is exported");
    let got = &items[0].4;
    assert_eq!(got.body, b);
    let pos = |o: &newtopo_core::mesh::OutputMesh| -> Vec<glam::DVec3> {
        o.vertices.iter().map(|v| v.position).collect()
    };
    assert_eq!(pos(got), pos(&want));
    assert_eq!(got.polygons.len(), want.polygons.len());
}

/// Merge by Distance redone with "Selected only" switched: the scope
/// follows the box, from the vertices selected when it ran.
#[test]
fn merge_by_distance_redo_follows_selected_only() {
    use crate::selection::VertSel;
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    let m = (*h.app.st.mm.meshes[&b]).clone();
    // Two far-apart edges between free vertices; squeeze each to a near
    // duplicate pair.
    let flagged: std::collections::BTreeSet<u32> =
        m.flagged.iter().flat_map(|e| [e.a, e.b]).collect();
    let free = |v: u32| !m.pinned[v as usize] && !flagged.contains(&v);
    let ring = |v: u32| -> std::collections::BTreeSet<u32> {
        m.polygons
            .iter()
            .filter(|p| p.verts.contains(&v))
            .flat_map(|p| p.verts.iter().copied())
            .collect()
    };
    let edges: Vec<(u32, u32)> = m
        .edges()
        .into_iter()
        .filter(|&(a, c)| free(a) && free(c))
        .collect();
    let e1 = edges[0];
    let near1: std::collections::BTreeSet<u32> = ring(e1.0).union(&ring(e1.1)).copied().collect();
    let e2 = *edges
        .iter()
        .find(|&&(a, c)| !near1.contains(&a) && !near1.contains(&c))
        .unwrap();
    let mut squeezed = m.clone();
    for (a, c) in [e1, e2] {
        let (pa, pc) = (m.positions[a as usize], m.positions[c as usize]);
        squeezed.positions[a as usize] = pc + (pa - pc) * 0.001;
    }
    h.app
        .st
        .doc
        .set_meshes(vec![(b, Some(squeezed))], false)
        .unwrap();
    h.app.st.invalidate_view();
    h.frames(1);
    let used = |h: &Harness| {
        let e = h.app.st.doc.scene.as_ref().unwrap().mesh_edit(b).unwrap();
        let mut u = std::collections::BTreeSet::new();
        e.polygons
            .iter()
            .for_each(|p| u.extend(p.verts.iter().copied()));
        u.len()
    };
    let n0 = used(&h);
    // Only the first pair is selected.
    h.app.st.mode = Mode::Vertex;
    h.app.st.sel = Default::default();
    h.app.st.sel.verts.insert(VertSel::Index(b, e1.0));
    h.app.st.sel.verts.insert(VertSel::Index(b, e1.1));
    h.app.st.mm.params.merge_selected = false;
    h.app.st.mm.params.merge_pct = 0.05;
    h.app.st.run(Cmd::MeshMergeByDistance);
    assert_eq!(used(&h), n0 - 2, "whole mesh: both pairs merge");
    // Tick "Selected only": the redo merges the selected pair only.
    h.app.st.mm.params.merge_selected = true;
    h.app.st.mesh_params_changed();
    assert_eq!(used(&h), n0 - 1, "selected only: one pair");
    // And back.
    h.app.st.mm.params.merge_selected = false;
    h.app.st.mesh_params_changed();
    assert_eq!(used(&h), n0 - 2);
}

fn mesh_of(h: &Harness, b: BodyId) -> Option<std::sync::Arc<newtopo_core::meshedit::EditMesh>> {
    h.app.st.doc.scene.as_ref().unwrap().mesh_edit(b)
}

/// A refused new run ends the previous edit's live values: changing the
/// tool's value afterwards neither redoes the earlier edit nor touches its
/// undo step, and the selection stays where it is.
#[test]
fn a_refused_run_leaves_the_previous_edit_alone() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    // The preview stays open: its live values are what the refused run
    // must end.
    assert!(h.app.st.doc.in_preview());
    let edited = mesh_of(&h, b).unwrap();
    let rev = h.app.st.doc.revision;
    // One edge: both its vertices are run ends, so Relax refuses.
    h.frames(10);
    let i = near_edge(&h);
    h.click(edge_mid(&h, i), Modifiers::NONE);
    assert_eq!(h.app.st.sel.edges.len(), 1);
    let one = h.app.st.sel.edges.clone();
    h.app.st.run(Cmd::MeshRelax);
    assert!(
        h.app
            .st
            .toasts
            .items
            .last()
            .is_some_and(|t| t.text.contains("Nothing to relax")),
        "{:?}",
        h.app.st.toasts.items.last()
    );
    h.app.st.mm.params.relax_iterations = 25;
    h.app.st.mesh_params_changed();
    assert_eq!(
        *mesh_of(&h, b).unwrap(),
        *edited,
        "the first edit is unchanged"
    );
    assert_eq!(
        h.app.st.doc.revision, rev,
        "no undo step added or rewritten"
    );
    assert_eq!(h.app.st.sel.edges, one, "the selection stays");
    apply(&mut h);
    assert_eq!(*mesh_of(&h, b).unwrap(), *edited);
    h.app.st.run(Cmd::Undo);
    assert!(!has_edits(&h, b), "the first edit is still one undo step");
}

/// Save and autosave store the camera; that is not an edit, so a value
/// change afterwards still redoes the last edit as the same single step.
/// (Edge Slide: a direct tool, whose factor stays live after the edit.)
#[test]
fn saving_keeps_the_last_mesh_edit_adjustable() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.tool = crate::meshmode::MeshTool::EdgeSlide;
    h.app.st.mm.params.eslide_factor = 0.2;
    h.app.st.mesh_params_changed();
    assert!(!h.app.st.doc.in_preview(), "a slide is applied at once");
    let edited = mesh_of(&h, b).unwrap();
    let dir = tempfile::tempdir().unwrap();
    h.app.st.doc.path = Some(dir.path().join("cam.ntopo"));
    h.app.st.doc.set_camera(newtopo_core::doc::Camera {
        yaw: 2.5,
        distance: 7.0,
        ..Default::default()
    });
    h.app.st.save(false);
    assert!(!h.app.st.doc.is_dirty(), "saved");
    h.app.st.mm.params.eslide_factor = 0.4;
    h.app.st.mesh_params_changed();
    let more = mesh_of(&h, b).unwrap();
    assert_ne!(*more, *edited, "the new value took effect");
    h.app.st.run(Cmd::Undo);
    assert!(!has_edits(&h, b), "still one undo step");
}

/// Double-clicking a face in mesh mode selects its face strip (the CAD
/// handling runs; mesh mode only takes edge double-clicks).
#[test]
fn double_click_selects_a_face_strip_in_mesh_mode() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    h.key(Key::Num3, Modifiers::NONE);
    assert_eq!(h.app.st.mode, Mode::Face);
    h.frames(2);
    // The polygon nearest the camera, clicked at its centre.
    let m = h.app.st.mm.meshes[&b].clone();
    let eye = h.app.st.view.camera.eye();
    let centre = |p: &newtopo_core::meshedit::EditPolygon| {
        p.verts
            .iter()
            .map(|&v| m.positions[v as usize])
            .sum::<glam::DVec3>()
            / p.verts.len() as f64
    };
    let (pi, c) = m
        .polygons
        .iter()
        .enumerate()
        .map(|(i, p)| (i, centre(p)))
        .min_by(|x, y| x.1.distance(eye).total_cmp(&y.1.distance(eye)))
        .unwrap();
    let at = h.screen_of(c.as_vec3());
    h.frame(vec![Event::PointerMoved(at)]);
    h.frames(1);
    for _ in 0..2 {
        for pressed in [true, false] {
            h.frame(vec![Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
    }
    h.frames(1);
    let faces = &h.app.st.sel.faces;
    assert!(
        faces.contains(&(b, FaceId(pi as u32))),
        "the clicked polygon {pi}: {faces:?}"
    );
    assert!(faces.len() > 1, "a strip, not one face: {faces:?}");
}

/// A redo with new values that panics puts the body back to the mesh the
/// edit started from, as a refused redo does, not the old values' result.
#[test]
fn a_failed_value_change_restores_the_starting_mesh() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    let start = mesh_of(&h, b).unwrap();
    // A second Relax starts from the first one's result.
    h.app.st.run(Cmd::MeshRelax);
    assert_ne!(*mesh_of(&h, b).unwrap(), *start);
    crate::meshmode::COMPUTE_PANICS.set(true);
    h.app.st.mm.params.relax_iterations = 25;
    h.app.st.mesh_params_changed();
    crate::meshmode::COMPUTE_PANICS.set(false);
    assert_eq!(
        *mesh_of(&h, b).unwrap(),
        *start,
        "the failed redo restores the starting mesh"
    );
}

/// Edge Slide at factor 0 changes nothing; raising the factor then makes
/// the slide's own step instead of rewriting the edit before it.
#[test]
fn a_value_change_after_an_unchanged_edit_makes_its_own_step() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    apply(&mut h);
    let relaxed = mesh_of(&h, b).unwrap();
    h.app.st.mm.params.eslide_factor = 0.0;
    h.app.st.mm.tool = crate::meshmode::MeshTool::EdgeSlide;
    h.app.st.mesh_params_changed();
    assert_eq!(
        *mesh_of(&h, b).unwrap(),
        *relaxed,
        "factor 0 changes nothing"
    );
    h.app.st.mm.params.eslide_factor = 0.3;
    h.app.st.mesh_params_changed();
    let slid = mesh_of(&h, b).unwrap();
    assert_ne!(*slid, *relaxed, "the slide took effect");
    h.app.st.run(Cmd::Undo);
    assert_eq!(
        *mesh_of(&h, b).unwrap(),
        *relaxed,
        "one undo: the relax is back"
    );
    h.app.st.run(Cmd::Undo);
    assert!(!has_edits(&h, b));
}

/// Merge by Distance with nothing in range, then a larger distance: its
/// own step, after the edit before it.
#[test]
fn merge_by_distance_with_nothing_to_merge_keeps_the_edit_before_it() {
    use crate::selection::VertSel;
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    let m = (*h.app.st.mm.meshes[&b]).clone();
    let flagged: std::collections::BTreeSet<u32> =
        m.flagged.iter().flat_map(|e| [e.a, e.b]).collect();
    let free = |v: u32| !m.pinned[v as usize] && !flagged.contains(&v);
    let (a, c) = m
        .edges()
        .into_iter()
        .find(|&(a, c)| free(a) && free(c))
        .unwrap();
    let mut squeezed = m.clone();
    let (pa, pc) = (m.positions[a as usize], m.positions[c as usize]);
    squeezed.positions[a as usize] = pc + (pa - pc) * 0.001;
    h.app
        .st
        .doc
        .set_meshes(vec![(b, Some(squeezed))], false)
        .unwrap();
    h.app.st.invalidate_view();
    h.frames(1);
    let first = mesh_of(&h, b).unwrap();
    h.app.st.mode = Mode::Vertex;
    h.app.st.sel = Default::default();
    h.app.st.sel.verts.insert(VertSel::Index(b, a));
    h.app.st.mm.params.merge_selected = false;
    h.app.st.mm.params.merge_pct = 0.0001;
    h.app.st.run(Cmd::MeshMergeByDistance);
    assert_eq!(*mesh_of(&h, b).unwrap(), *first, "nothing merged");
    h.app.st.mm.params.merge_pct = 0.05;
    h.app.st.mesh_params_changed();
    let merged = mesh_of(&h, b).unwrap();
    assert!(merged.positions.len() < first.positions.len(), "merged now");
    apply(&mut h);
    h.app.st.run(Cmd::Undo);
    assert_eq!(*mesh_of(&h, b).unwrap(), *first, "one undo: the first edit");
    h.app.st.run(Cmd::Undo);
    assert!(!has_edits(&h, b));
}

/// A tool that changes nothing on a body without mesh edits stores
/// nothing: no lock, no undo step.
#[test]
fn an_unchanged_first_edit_stores_nothing() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    let before = h.app.st.doc.scene.as_ref().unwrap().doc().clone();
    let rev = h.app.st.doc.revision;
    h.app.st.mm.params.merge_pct = 0.0001;
    h.app.st.mm.params.merge_selected = false;
    select_loop(&mut h);
    h.app.st.run(Cmd::MeshMergeByDistance);
    assert!(!has_edits(&h, b), "nothing merged, nothing stored");
    assert_eq!(*h.app.st.doc.scene.as_ref().unwrap().doc(), before);
    assert_eq!(h.app.st.doc.revision, rev, "no change, no undo step");
    assert!(!h.app.st.doc.is_dirty());
}

/// Iso with Snap on: near an existing vertex the line runs exactly through
/// it, in either direction; with Snap off it runs through the pointer.
#[test]
fn iso_snaps_to_an_existing_vertex() {
    use crate::tools::{IsoDirSel, Tool};
    let (mut h, _) = mesh_harness(false);
    h.app.st.activate_tool(Tool::Iso);
    h.app.st.tool.snap = true;
    let cam = h.app.st.camera_matrices();
    let visible: Vec<glam::Vec3> = {
        let vd = &h.app.st.vd;
        vd.verts
            .iter()
            .filter(|x| vd.pick.is_visible(&cam, x.pos.as_dvec3(), 0.1))
            .map(|x| x.pos)
            .collect()
    };
    let gap = |h: &Harness, v: glam::Vec3| {
        let p = h.app.st.tool.iso_preview.as_ref().expect("a preview");
        p.pts
            .iter()
            .flat_map(|l| l.windows(2))
            .map(|w| {
                let (a, d) = (w[0], w[1] - w[0]);
                let t = ((v - a).dot(d) / d.length_squared().max(1e-12)).clamp(0.0, 1.0);
                (a + d * t).distance(v)
            })
            .fold(f32::INFINITY, f32::min)
    };
    // A vertex inside a face: lines in both directions run through it.
    let mut found = None;
    for v in visible {
        let at = h.screen_of(v) + vec2(4.0, 3.0);
        h.frame(vec![Event::PointerMoved(at)]);
        h.frames(2);
        let both = [IsoDirSel::U, IsoDirSel::V].into_iter().all(|dir| {
            h.app.st.tool.iso_dir = dir;
            h.app.st.on_hover_changed();
            h.app
                .st
                .tool
                .iso_preview
                .as_ref()
                .is_some_and(|p| p.snap.is_some() && !p.pts.is_empty())
        });
        if both {
            found = Some(v);
            break;
        }
    }
    let v = found.expect("a vertex inside a face");
    for dir in [IsoDirSel::U, IsoDirSel::V] {
        h.app.st.tool.iso_dir = dir;
        h.app.st.on_hover_changed();
        let p = h.app.st.tool.iso_preview.as_ref().expect("a preview");
        assert!(p.snap.is_some_and(|s| s.distance(v) < 1e-4), "{:?}", p.snap);
        assert!(gap(&h, v) < 1e-3, "through the vertex: {}", gap(&h, v));
    }
    // Toggling Snap refreshes the preview at once, pointer still.
    h.app.st.run(Cmd::Snap);
    assert!(!h.app.st.tool.snap);
    assert!(h.app.st.tool.iso_preview.as_ref().unwrap().snap.is_none());
    h.app.st.run(Cmd::Snap);
    assert!(h.app.st.tool.iso_preview.as_ref().unwrap().snap.is_some());
    h.app.st.tool.snap = false;
    let mut far = 0.0f32;
    for dir in [IsoDirSel::U, IsoDirSel::V] {
        h.app.st.tool.iso_dir = dir;
        h.app.st.on_hover_changed();
        assert!(h.app.st.tool.iso_preview.as_ref().unwrap().snap.is_none());
        far = far.max(gap(&h, v));
    }
    assert!(
        far > 1e-2,
        "without snap the line follows the pointer: {far}"
    );
}

/// Snap also takes the midpoint of an edge of a curved face, and the snap
/// point lies on the face. (On this circle the midpoint of the drawn
/// polyline is one of its samples, so the sag of a midpoint between two
/// samples is not exercised here.)
#[test]
fn iso_snaps_to_the_midpoint_of_a_curved_edge() {
    use crate::tools::Tool;
    let (r, height) = (20.0, 30.0);
    let mut found = None;
    for turn in 0..8 {
        let mut h = Harness::new(false);
        let k = std::sync::Arc::new(newtopo_kernel::mock::MockKernel::new());
        let mut s = newtopo_core::scene::Scene::new(k);
        let body = newtopo_kernel::mock::MockBody::cylinder_with_seam(
            r,
            height,
            turn as f64 * std::f64::consts::FRAC_PI_4,
        );
        s.add_body(
            &body.to_brep_bytes(),
            Default::default(),
            Default::default(),
        )
        .unwrap();
        h.app.st.doc.set_scene(s, None);
        h.frames(3);
        h.app.st.activate_tool(Tool::Iso);
        h.app.st.tool.snap = true;
        let cam = h.app.st.camera_matrices();
        // Midpoints of the two rim circles (half way round from the seam).
        let mids: Vec<glam::Vec3> = h
            .app
            .st
            .vd
            .edges
            .iter()
            .filter(|e| e.path.len() > 8)
            .map(|e| e.path[e.path.len() / 2])
            .filter(|p| h.app.st.vd.pick.is_visible(&cam, p.as_dvec3(), 0.1))
            .collect();
        for mid in mids {
            // A little way onto the side face.
            let dz = if mid.z > height as f32 * 0.5 {
                -1.0
            } else {
                1.0
            };
            let at = h.screen_of(mid + glam::Vec3::Z * dz);
            h.frame(vec![Event::PointerMoved(at)]);
            h.frames(2);
            h.app.st.on_hover_changed();
            if let Some(p) = h.app.st.tool.iso_preview.as_ref()
                && let Some(snap) = p.snap
                && snap.distance(mid) < 1.0
            {
                found = Some(snap);
            }
        }
        if found.is_some() {
            break;
        }
    }
    let snap = found.expect("a snap to a rim midpoint");
    let off = (snap.truncate().length() - r as f32).abs();
    assert!(off < 1e-4, "on the cylinder: {off}");
}

/// A Vertex Slide drag that starts on a vertex slides that vertex alone,
/// whatever is selected, along the edge the drag points along; dragging
/// another way slides it along another edge from where it started. One
/// undo step.
#[test]
fn vertex_slide_grabs_one_vertex_and_follows_the_drag() {
    use crate::selection::VertSel;
    use newtopo_core::meshedit as me;
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    // An edge loop is selected (edge mode): the drag must not slide it.
    select_loop(&mut h);
    h.app
        .st
        .mesh_pick_tool(crate::meshmode::MeshTool::VertexSlide);
    let m = mesh_of(&h, b).unwrap_or_else(|| h.app.st.mm.meshes[&b].clone());
    let cam = h.app.st.camera_matrices();
    let st = &h.app.st;
    // A visible vertex with two allowed edges that differ clearly on screen.
    let mut found = None;
    for (i, vv) in st.vd.verts.iter().enumerate() {
        let VertSel::Index(_, v) = vv.sel else {
            continue;
        };
        if !st.vd.pick.is_visible(&cam, vv.pos.as_dvec3(), 0.1) {
            continue;
        }
        let c = me::slide_candidates(&m, &[v], me::Preserve::default()).unwrap();
        let ns = &c[0].1;
        let at = h.screen_of(vv.pos);
        let scr = |n: u32| h.screen_of(m.positions[n as usize].as_vec3()) - at;
        for &n1 in ns {
            for &n2 in ns {
                let (s1, s2) = (scr(n1), scr(n2));
                if s1.length() > 14.0
                    && s2.length() > 14.0
                    && s1.normalized().dot(s2.normalized()).abs() < 0.75
                {
                    found = Some((i, v, n1, n2, at, s1, s2));
                }
            }
        }
        if found.is_some() {
            break;
        }
    }
    let (_, v, n1, n2, at, s1, s2) = found.expect("a vertex to slide");
    let on_edge = |h: &Harness, n: u32| {
        let now = mesh_of(h, b).unwrap();
        let moved: Vec<usize> = (0..m.positions.len())
            .filter(|&i| now.positions[i] != m.positions[i])
            .collect();
        assert_eq!(moved, vec![v as usize], "only the grabbed vertex moves");
        let (a, c, p) = (
            m.positions[v as usize],
            m.positions[n as usize],
            now.positions[v as usize],
        );
        let t = (p - a).dot(c - a) / (c - a).length_squared();
        assert!(t > 0.2 && t < 0.9, "partway along the edge: {t}");
        assert!((a + (c - a) * t).distance(p) < 1e-9, "on the edge");
    };
    h.frame(vec![Event::PointerMoved(at)]);
    h.frame(vec![Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    for k in 1..=6 {
        h.frame(vec![Event::PointerMoved(at + s1 * (0.1 * k as f32))]);
    }
    on_edge(&h, n1);
    // The other way: along the other edge, from the start.
    for k in 1..=6 {
        h.frame(vec![Event::PointerMoved(at + s2 * (0.1 * k as f32))]);
    }
    on_edge(&h, n2);
    h.frame(vec![Event::PointerButton {
        pos: at + s2 * 0.6,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    on_edge(&h, n2);
    h.app.st.run(Cmd::Undo);
    assert!(!has_edits(&h, b), "the whole drag was one undo step");
}

/// Undo during a slide drag: the drag ends; moving on doesn't edit from
/// the stale starting meshes (which would bring back what was undone and
/// drop the redo history).
#[test]
fn undo_during_a_slide_drag_cancels_it() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    apply(&mut h);
    let relaxed = mesh_of(&h, b).unwrap();
    h.app
        .st
        .mesh_pick_tool(crate::meshmode::MeshTool::EdgeSlide);
    let from = h.app.st.view.rect.center();
    h.frame(vec![Event::PointerMoved(from)]);
    h.frame(vec![Event::PointerButton {
        pos: from,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    for k in 1..=6 {
        h.frame(vec![Event::PointerMoved(from + vec2(0.0, 8.0 * k as f32))]);
    }
    assert!(h.app.st.mm.slide.is_some(), "dragging");
    let slid = mesh_of(&h, b).unwrap();
    assert_ne!(*slid, *relaxed, "the drag slid the loop");
    // Undo twice while the button is held: the slide, then the relax.
    h.app.st.run(Cmd::Undo);
    h.app.st.run(Cmd::Undo);
    assert!(!has_edits(&h, b));
    for k in 1..=4 {
        h.frame(vec![Event::PointerMoved(
            from + vec2(0.0, 48.0 + 10.0 * k as f32),
        )]);
    }
    assert!(h.app.st.mm.slide.is_none(), "the drag ended");
    assert!(!has_edits(&h, b), "nothing was brought back");
    assert!(h.app.st.doc.can_redo(), "the redo history is kept");
    h.app.st.run(Cmd::Redo);
    h.app.st.run(Cmd::Redo);
    assert_eq!(*mesh_of(&h, b).unwrap(), *slid);
}

#[test]
fn esc_in_mesh_mode_falls_through_to_isolate() {
    let (mut h, b) = mesh_harness(false);
    h.app.st.sel.objects.insert(b);
    h.key(Key::Slash, Modifiers::NONE);
    assert!(h.app.st.view.isolate.is_some());
    enter_mesh(&mut h);
    h.app
        .st
        .mesh_pick_tool(crate::meshmode::MeshTool::TargetMerge);
    h.key(Key::Escape, Modifiers::NONE);
    assert_eq!(
        h.app.st.mm.tool,
        crate::meshmode::MeshTool::Select,
        "first Esc leaves the tool"
    );
    assert!(h.app.st.view.isolate.is_some());
    h.key(Key::Escape, Modifiers::NONE);
    assert!(
        h.app.st.view.isolate.is_none(),
        "with nothing pending, Esc exits isolate"
    );
    assert!(h.app.st.in_mesh_mode());
}

#[test]
fn locked_objects_are_not_edited_in_mesh_mode() {
    use newtopo_core::Op;
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    assert!(has_edits(&h, b));
    apply(&mut h);
    let before = mesh_of(&h, b).unwrap();
    // Lock the object while its loop is still selected.
    select_loop(&mut h);
    h.app.st.apply(Op::SetBodyLocked {
        body: b,
        locked: true,
    });
    h.frames(1);
    assert!(
        !h.app.st.sel.edges.is_empty(),
        "the selection predates the lock"
    );
    for cmd in [Cmd::MeshRelax, Cmd::MeshSpace, Cmd::MeshDecimate] {
        h.app.st.run(cmd);
        assert_eq!(*mesh_of(&h, b).unwrap(), *before, "{cmd:?} left it alone");
        assert_eq!(
            h.app.st.toasts.items.last().unwrap().text,
            crate::strings::TOAST_LOCKED_SKIPPED
        );
    }
    // Live values of the edit made before the lock don't redo it either.
    h.app.st.mm.params.decimate_pct = 20.0;
    h.app.st.mesh_params_changed();
    assert_eq!(*mesh_of(&h, b).unwrap(), *before);
    // Discard skips it too (the only edited object, nothing selected).
    h.app.st.sel = Default::default();
    h.app.st.run(Cmd::MeshDiscard);
    assert!(has_edits(&h, b), "a locked object keeps its mesh edits");
}

#[test]
fn outliner_rows_do_not_select_in_mesh_mode() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    let edges = h.app.st.sel.edges.clone();
    h.app
        .st
        .outliner_select(b, crate::selection::Combine::Replace);
    assert!(h.app.st.sel.objects.is_empty(), "no row looks selected");
    assert_eq!(h.app.st.sel.edges, edges, "the mesh selection stays");
    assert_ne!(h.app.st.mode, Mode::Object);
    // CAD mode selects as before.
    h.key(Key::M, Modifiers::NONE);
    h.app
        .st
        .outliner_select(b, crate::selection::Combine::Replace);
    assert!(h.app.st.sel.objects.contains(&b));
}

#[test]
fn alt_click_off_an_edge_keeps_the_selection() {
    let (mut h, _) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    let edges = h.app.st.sel.edges.clone();
    h.frames(10);
    let empty = h.app.st.view.rect.min + vec2(6.0, 6.0);
    assert!(
        h.app.st.pick_at(empty, Mode::Edge).is_none(),
        "nothing there"
    );
    h.click(empty, Modifiers::ALT);
    assert_eq!(h.app.st.sel.edges, edges);
}

#[test]
fn mesh_edits_are_in_the_report_steps() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    assert!(has_edits(&h, b));
    // A live value change amends the same edit: still one step, logged
    // when the preview is applied.
    h.app.st.mm.params.relax_iterations = 10;
    h.app.st.mesh_params_changed();
    let v: serde_json::Value = serde_json::from_str(&h.app.st.session.steps_json()).unwrap();
    assert_eq!(v["mesh_edits"], 0, "not applied yet");
    apply(&mut h);
    let v: serde_json::Value = serde_json::from_str(&h.app.st.session.steps_json()).unwrap();
    let mesh: Vec<&serde_json::Value> = v["session"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["step"] == "mesh_edit")
        .collect();
    assert_eq!(mesh.len(), 1, "{:#}", v["session"]);
    assert_eq!(mesh[0]["tool"], "Relax");
    assert_eq!(mesh[0]["outcome"], "applied");
    assert_eq!(v["mesh_edits"], 1);
    assert!(
        v["note"].as_str().unwrap().contains("does not replay them"),
        "steps.json says its ops don't reproduce the scene"
    );
    h.app.st.sel = Default::default();
    h.app.st.run(Cmd::MeshDiscard);
    let v: serde_json::Value = serde_json::from_str(&h.app.st.session.steps_json()).unwrap();
    assert_eq!(v["mesh_edits"], 2);
    assert_eq!(
        v["session"].as_array().unwrap().last().unwrap()["step"],
        "discard_mesh_edits"
    );
}

// ------------------------------------------------------------ problem reports (SPEC §5.11)

fn report_origin(h: &Harness) -> Option<crate::report::ui::Origin> {
    h.app.st.ui.report.as_ref().map(|d| d.origin)
}

#[test]
fn report_opens_once_after_a_caught_panic() {
    use crate::jobs::Modal;
    use crate::report::ui::Origin;
    fn boom() {
        panic!("engine blew up")
    }
    let mut h = Harness::new(false);
    let r: Result<(), String> = crate::docstate::guard(boom);
    assert!(r.is_err());
    h.frames(2);
    assert_eq!(report_origin(&h), Some(Origin::Caught));
    assert_eq!(h.app.st.active_modal(), Some(Modal::Report));
    let d = h.app.st.ui.report.as_ref().unwrap();
    assert_eq!(d.failure().unwrap().message, "engine blew up");
    // A second failure while it is open doesn't replace or stack it.
    let _ = crate::docstate::guard(|| panic!("another one"));
    h.frames(2);
    let d = h.app.st.ui.report.as_ref().unwrap();
    assert_eq!(d.failure().unwrap().message, "engine blew up");
    // Esc closes it; the same failure again doesn't reopen it.
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.st.ui.report.is_none());
    let _ = crate::docstate::guard(boom);
    h.frames(2);
    assert!(h.app.st.ui.report.is_none(), "once per failure");
    // A new failure does.
    let _ = crate::docstate::guard(|| panic!("a different failure"));
    h.frames(2);
    assert_eq!(report_origin(&h), Some(Origin::Caught));
}

#[test]
fn refusals_do_not_open_the_report() {
    use newtopo_core::Op;
    let mut h = Harness::new(false);
    h.app.st.doc.set_scene(
        newtopo_core::scene::Scene::new(newtopo_kernel::default_kernel()),
        None,
    );
    h.frames(1);
    let r = h.app.st.apply(Op::DeleteRule {
        rule: newtopo_core::keys::RuleId(4242),
    });
    assert!(r.is_none(), "refused");
    h.frames(3);
    assert!(h.app.st.ui.report.is_none());
    assert!(!h.app.st.toasts.items.is_empty(), "the refusal is a toast");
    // It is in the session's steps, as refused.
    let steps = h.app.st.session.steps_json();
    assert!(steps.contains("\"refused\""), "{steps}");
    assert_eq!(h.app.st.session.op_count(), 0);
}

#[test]
fn report_from_help_has_no_error_and_never_stacks() {
    use crate::report::ui::Origin;
    let mut h = Harness::new(true);
    h.app.st.run(Cmd::ReportProblem);
    h.frames(2);
    assert_eq!(report_origin(&h), Some(Origin::Manual));
    assert!(h.app.st.ui.report.as_ref().unwrap().failure().is_none());
    h.app.st.ui.report.as_mut().unwrap().choices.comment = "typed".into();
    // Opening again (palette, menu) keeps the open one.
    h.app.st.run(Cmd::ReportProblem);
    assert_eq!(
        h.app.st.ui.report.as_ref().unwrap().choices.comment,
        "typed"
    );
    // The palette lists it.
    assert!(crate::commands::ALL.contains(&Cmd::ReportProblem));
}

#[test]
fn saving_writes_the_listed_files_and_issue_links_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::new(false);
    let _ = crate::docstate::guard(|| panic!("save test failure"));
    h.frames(2);
    let path = dir.path().join("report.zip");
    {
        let d = h.app.st.ui.report.as_mut().expect("open");
        d.save_to = Some(path.clone());
        d.choices.pc = false;
    }
    // Open GitHub issue saves first, then opens the page once.
    h.app.st.open_issue();
    assert!(path.exists(), "saved before opening the issue");
    assert_eq!(h.app.st.opened_urls.len(), 1);
    let url = &h.app.st.opened_urls[0];
    assert!(url.starts_with(crate::report::ISSUE_URL));
    assert!(url.len() <= crate::report::MAX_ISSUE_URL);
    assert!(url.contains("report.zip"));
    let d = h.app.st.ui.report.as_ref().unwrap();
    let listed: Vec<String> = d
        .rows()
        .into_iter()
        .filter(|r| r.included)
        .map(|r| r.name)
        .collect();
    let mut z = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let inside: Vec<String> = (0..z.len())
        .map(|i| z.by_index(i).unwrap().name().unwrap().to_string())
        .collect();
    assert_eq!(inside, listed);
    assert!(!inside.iter().any(|n| n == "system.txt"), "PC details off");
}

#[test]
fn previous_crash_is_offered_after_recovery_with_the_recovered_scene() {
    use crate::report::crash;
    use crate::report::ui::Origin;
    let dir = tempfile::tempdir().unwrap();
    // A session that crashed: marker left, crash file written. `main`
    // finds it before the app starts.
    let (session, none) = crash::begin_session(dir.path());
    assert!(none.is_none());
    session.write_crash(&crash::Failure::from_message("hard crash"));
    let prev = crash::begin_session(dir.path()).1.expect("crash found");
    let mut h = Harness::new(false);
    h.app.st.ui.recovery = vec![dir.path().join("scene.ntopo.autosave")];
    h.app.st.offer_previous_crash(prev);
    // `main` sets the adapter after `App::new`.
    h.app.st.gpu_info = Some(crate::report::system::GpuInfo {
        name: "TestGPU 9000".into(),
        backend: "Vulkan".into(),
        device_type: "DiscreteGpu".into(),
        driver: "1.0".into(),
    });
    h.frames(2);
    assert!(
        h.app.st.ui.report.is_none(),
        "the recovery dialog comes first"
    );
    // The user recovers the scene.
    h.app.st.ui.recovery.clear();
    h.app.st.doc.set_scene(
        newtopo_core::scene::Scene::new(newtopo_kernel::default_kernel()),
        None,
    );
    h.frames(2);
    let d = h.app.st.ui.report.as_ref().expect("offered");
    assert_eq!(d.origin, Origin::PreviousCrash);
    assert_eq!(d.failure().unwrap().message, "hard crash");
    assert!(d.has_model(), "the recovered scene can be attached");
    assert!(
        d.contents.system.contains("TestGPU 9000"),
        "{}",
        d.contents.system
    );
    // Offered once.
    h.key(Key::Escape, Modifiers::NONE);
    h.frames(2);
    assert!(h.app.st.ui.report.is_none());
}

#[test]
fn previous_crash_waits_behind_the_quit_prompt() {
    use crate::report::crash;
    use crate::report::ui::Origin;
    let dir = tempfile::tempdir().unwrap();
    // A crash of a session that has ended (another process).
    let gone = crash::Owner {
        pid: u32::MAX - 5,
        start: 1,
    };
    let (old, _) = crash::begin_session_as(dir.path(), gone, &|_: &crash::Owner| false);
    old.write_crash(&crash::Failure::from_message("crash before quit"));
    let prev = crash::begin_session(dir.path()).1.expect("crash found");
    let mut h = Harness::new(false);
    h.app.st.offer_previous_crash(prev);
    // The user asked to quit with unsaved changes: that prompt goes first.
    h.app.st.ui.unsaved_prompt = Some(crate::app::PendingAfterPrompt::Quit);
    h.frames(3);
    assert!(h.app.st.ui.report.is_none(), "not taken behind the prompt");
    assert!(old.crash_file().exists(), "kept on disk while it waits");
    // Cancel: now it is offered, and only then consumed.
    h.app.st.ui.unsaved_prompt = None;
    h.frames(2);
    let d = h.app.st.ui.report.as_ref().expect("offered");
    assert_eq!(d.origin, Origin::PreviousCrash);
    assert!(!old.crash_file().exists(), "consumed once offered");
}

#[test]
fn a_cancelled_or_failed_save_does_not_open_the_issue() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::new(false);
    let _ = crate::docstate::guard(|| panic!("failed save test"));
    h.frames(2);
    let d = h.app.st.ui.report.as_mut().expect("open");
    d.save_to = Some(dir.path().join("no/such/folder/report.zip"));
    h.app.st.open_issue();
    assert!(
        h.app.st.opened_urls.is_empty(),
        "no page asking for a missing file"
    );
    assert!(h.app.st.ui.report.as_ref().unwrap().saved.is_none());
}

#[test]
fn folder_names_never_reach_the_report() {
    use crate::jobs::ExportDialog;
    use crate::report::ui::Origin;
    use crate::report::{Data, agent_prompt, issue_url, parts};
    use newtopo_core::Op;
    use newtopo_kernel::mock::{MockBody, MockKernel};
    // The app logger feeds the in-memory log the report reads here.
    crate::report::log::init(None);
    let tmp = tempfile::tempdir().unwrap();
    let secret = tmp.path().join("Secret Client (NDA)");
    std::fs::create_dir_all(&secret).unwrap();
    let mut h = Harness::new(false);
    let mut scene = newtopo_core::scene::Scene::new(std::sync::Arc::new(MockKernel::new()));
    let body = scene
        .add_body(
            &MockBody::make_box(glam::DVec3::new(4.0, 3.0, 2.0)).to_brep_bytes(),
            newtopo_kernel::BodyAttributes {
                name: "box".into(),
                transform: glam::DMat4::IDENTITY,
                ..Default::default()
            },
            Default::default(),
        )
        .unwrap();
    h.app.st.doc.set_scene(scene, None);
    h.frames(1);
    // A body renamed to a path-like name.
    let path_name = format!("{}/part.step", secret.display());
    h.app.st.apply(Op::RenameBody {
        body,
        name: path_name,
    });
    // Save and export into the client's folder, and fail to open from it.
    h.app.st.doc.path = Some(secret.join("part.ntopo"));
    h.app.st.save(false);
    assert!(secret.join("part.ntopo").exists(), "saved");
    let d = ExportDialog {
        format: newtopo_core::export::Format::Obj,
        opts: h.app.st.prefs.export.clone(),
        units: h.app.st.prefs.units.clone(),
    };
    h.app.st.export_to(secret.join("part.obj"), d);
    for _ in 0..400 {
        if !h.app.st.busy() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.frames(1);
    }
    assert!(secret.join("part.obj").exists(), "exported");
    h.app.st.open_scene(Some(secret.join("missing.ntopo")));
    // An error whose message names the folder.
    let f = crate::report::crash::Failure::from_message(&format!(
        "Couldn't read {}/part.ntopo",
        secret.display()
    ));
    h.app.st.open_report(Some(f), Origin::Caught);
    let d = h.app.st.ui.report.as_ref().expect("open");
    let log = &d.contents.log;
    for line in [
        "saved: part.ntopo",
        "export finished: part.obj",
        "open failed: missing.ntopo",
    ] {
        assert!(log.contains(line), "{line:?} not logged:\n{log}");
    }
    let mut ch = d.choices.clone();
    ch.comment = "it broke".into();
    let mut texts: Vec<(String, String)> = parts(&d.contents, &ch)
        .into_iter()
        .filter_map(|p| match p.data {
            Data::Bytes(b) => Some((p.name, String::from_utf8_lossy(&b).into_owned())),
            Data::File(_) => None,
        })
        .collect();
    for n in ["error.txt", "log.txt", "steps.json"] {
        assert!(texts.iter().any(|(name, _)| name == n), "{n} in the report");
    }
    texts.push(("issue".into(), issue_url(&d.contents, &ch, "r.zip")));
    texts.push(("prompt".into(), agent_prompt(&d.contents, &ch, "r.zip")));
    let tmp_name = tmp
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    for (name, text) in &texts {
        for bad in ["Secret", "NDA", tmp_name.as_str()] {
            assert!(!text.contains(bad), "{bad:?} in {name}:\n{text}");
        }
    }
    let steps = &texts.iter().find(|(n, _)| n == "steps.json").unwrap().1;
    assert!(steps.contains("…/part.step"), "{steps}");
}

// ------------------------------------------------------------ long computations (SPEC §5.12)

/// A Grid on one face of the mesh harness's box.
fn grid_op(face: u32, n: u32) -> newtopo_core::Op {
    newtopo_core::Op::Grid {
        patches: newtopo_core::ops::PatchSel {
            faces: vec![face],
            ..Default::default()
        },
        u: n,
        v: n,
        start_on_seam: false,
        spacing: newtopo_core::doc::Spacing::ArcLength,
    }
}

/// Computations run in the background from here on, and the next one
/// does not end until the returned flag is cleared.
fn hold_next_compute(h: &mut Harness) -> HoldGuard {
    let hold = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    h.app.st.compute.sync = false;
    h.app.st.compute.test_hold = Some(hold.clone());
    HoldGuard(hold)
}

/// Lets a held test worker end when dropped, so a failed assertion does
/// not leave it waiting.
struct HoldGuard(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for HoldGuard {
    fn drop(&mut self) {
        release(self);
    }
}

fn release(hold: &HoldGuard) {
    hold.0.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// Frames until the running computation was taken and a cancelled one
/// has stopped (at most 10 s).
fn frames_until_done(h: &mut Harness) {
    let t0 = std::time::Instant::now();
    while h.app.st.compute.kernel_busy() {
        assert!(t0.elapsed().as_secs() < 10, "the computation ends");
        h.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn toast_has(h: &Harness, text: &str) -> bool {
    h.app.st.toasts.items.iter().any(|t| t.text.contains(text))
}

/// The UI keeps producing frames while an op computes (here: one that
/// does not end until the test lets it), shows that it is working, and
/// refuses input that would change the document.
#[test]
fn the_ui_keeps_drawing_while_an_op_computes() {
    let (mut h, _) = mesh_harness(false);
    let hold = hold_next_compute(&mut h);
    let rev = h.app.st.doc.revision;
    assert!(h.app.st.apply(grid_op(0, 7)).is_none(), "still computing");
    assert!(h.app.st.compute.busy());
    // Past the indicator's delay, without waiting for it.
    h.app.st.compute.backdate(crate::compute::SHOW_AFTER);
    // Every frame returns while the worker is held (a frame that waited
    // for it would never return; the deadline is only a guard).
    for _ in 0..10 {
        let t0 = std::time::Instant::now();
        h.frames(1);
        assert!(t0.elapsed().as_secs() < 30, "a frame waited for the worker");
    }
    assert!(h.app.st.compute.busy(), "still running");
    let (label, _) = h.app.st.compute.running().unwrap();
    assert_eq!(label, "Surface Grid");
    // The working indicator is up, with Cancel.
    assert!(
        h.ctx
            .memory(|m| m.area_rect(egui::Id::new("compute-bar")).is_some()),
        "the working indicator is drawn"
    );
    // Input that would change the document is refused with a reason.
    h.app.st.undo();
    assert!(toast_has(&h, crate::strings::COMPUTE_BUSY));
    assert!(h.app.st.apply(grid_op(1, 3)).is_none());
    assert_eq!(h.app.st.doc.revision, rev, "nothing changed meanwhile");
    // Let it end: the result is taken.
    release(&hold);
    frames_until_done(&mut h);
    assert!(h.app.st.doc.revision > rev, "the op was applied");
    assert!(h.app.st.doc.in_preview(), "as a preview, as always");
}

/// Cancel (Esc) leaves the document exactly as it was: same snapshot, no
/// undo step, no preview, and the scene keeps working.
#[test]
fn a_cancelled_op_leaves_the_document_unchanged() {
    let (mut h, b) = mesh_harness(false);
    let before = h.app.st.doc.scene.as_ref().unwrap().doc_arc();
    let polys = h
        .app
        .st
        .doc
        .scene
        .as_mut()
        .unwrap()
        .output_of(b)
        .unwrap()
        .polygons
        .len();
    let rev = h.app.st.doc.revision;
    let dirty = h.app.st.doc.is_dirty();
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 9));
    h.frames(3);
    assert!(h.app.st.compute.busy());
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.st.compute.busy(), "Esc cancelled it");
    assert!(toast_has(&h, crate::strings::COMPUTE_CANCELLED));
    let s = h.app.st.doc.scene.as_mut().unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&s.doc_arc(), &before),
        "same document"
    );
    assert!(!s.in_preview(), "no preview");
    assert!(s.is_evaluated(), "caches as they were");
    assert_eq!(s.output_of(b).unwrap().polygons.len(), polys);
    assert_eq!(h.app.st.doc.revision, rev);
    assert_eq!(h.app.st.doc.is_dirty(), dirty, "saved marker as it was");
    // The worker stops at its next check; nothing of it arrives.
    release(&hold);
    frames_until_done(&mut h);
    assert!(std::sync::Arc::ptr_eq(
        &h.app.st.doc.scene.as_ref().unwrap().doc_arc(),
        &before
    ));
    // The scene works on: the same op, not held this time, applies.
    h.app.st.compute.test_hold = None;
    h.app.st.apply(grid_op(0, 3));
    frames_until_done(&mut h);
    assert!(h.app.st.doc.in_preview());
    // The report's steps name the cancelled op.
    let steps = h.app.st.session.steps_json();
    assert!(steps.contains("\"cancelled\""), "{steps}");
}

/// Undo runs in the background too, and a cancelled undo undoes nothing.
#[test]
fn a_cancelled_undo_keeps_the_document() {
    let (mut h, _) = mesh_harness(false);
    let before = h.app.st.doc.scene.as_ref().unwrap().doc_arc();
    let hold = hold_next_compute(&mut h);
    h.app.st.undo();
    assert!(h.app.st.compute.busy());
    assert!(h.app.st.cancel_compute());
    release(&hold);
    frames_until_done(&mut h);
    assert!(std::sync::Arc::ptr_eq(
        &h.app.st.doc.scene.as_ref().unwrap().doc_arc(),
        &before
    ));
    h.app.st.compute.test_hold = None;
    h.app.st.undo();
    frames_until_done(&mut h);
    assert!(!std::sync::Arc::ptr_eq(
        &h.app.st.doc.scene.as_ref().unwrap().doc_arc(),
        &before
    ));
}

/// The wheel changes a spread tool's count while the last count still
/// computes: the newest count is held and applied when it ends.
#[test]
fn counts_changed_while_computing_are_held_and_applied() {
    let (mut h, b) = mesh_harness(false);
    h.app.st.activate_tool(Tool::Grid);
    h.app.st.sel.faces.insert((b, FaceId(0)));
    h.app.st.tool.seg.u = 2;
    h.app.st.tool.seg.v = 2;
    let hold = hold_next_compute(&mut h);
    h.app.st.apply_segment(true);
    assert!(h.app.st.compute.busy());
    h.app.st.tool.seg.u = 5;
    h.app.st.apply_segment(true);
    assert!(matches!(
        h.app.st.compute.held,
        Some(crate::compute::Held::Segment(_, true))
    ));
    // Selecting another face meanwhile does not move the held count there.
    h.app.st.sel.faces.clear();
    h.app.st.sel.faces.insert((b, FaceId(1)));
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
    assert!(h.app.st.compute.held.is_none(), "the held count ran");
    let s = h.app.st.doc.scene.as_ref().unwrap();
    let u = s.doc().rules.iter().find_map(|r| match &r.rule {
        newtopo_core::doc::Rule::Grid { count_u, patch, .. } if patch.face == FaceId(0) => {
            Some(*count_u)
        }
        _ => None,
    });
    assert_eq!(u, Some(5), "the newest count is in the document");
    let other: Vec<u32> = s
        .doc()
        .rules
        .iter()
        .filter_map(|r| match &r.rule {
            newtopo_core::doc::Rule::Grid { count_u, patch, .. } if patch.face == FaceId(1) => {
                Some(*count_u)
            }
            _ => None,
        })
        .collect();
    assert_eq!(other, vec![4], "the face selected meanwhile keeps its grid");
}

/// The Cut path can't be edited while a Cut computes (finishing it clears
/// the path, which would drop points added meanwhile).
#[test]
fn the_cut_path_is_kept_while_a_cut_computes() {
    let (mut h, _) = mesh_harness(false);
    h.app.st.activate_tool(Tool::Cut);
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 4));
    let before = h.app.st.tool.cut.clone();
    let at = h.app.st.view.rect.center();
    h.app.st.cut_click(at);
    assert_eq!(h.app.st.tool.cut, before, "no point added");
    assert!(toast_has(&h, crate::strings::COMPUTE_BUSY));
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
}

/// Help > Report a problem works while a computation runs, and the report
/// says what is running; after a cancel it says what was cancelled.
#[test]
fn the_report_names_the_running_computation() {
    let (mut h, _) = mesh_harness(false);
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 6));
    h.frames(2);
    h.app.st.run(Cmd::ReportProblem);
    h.frames(2);
    let d = h
        .app
        .st
        .ui
        .report
        .as_ref()
        .expect("the report dialog opens");
    let e = crate::report::error_file(&d.contents);
    assert!(
        e.contains("Running when the report was made: Surface Grid"),
        "{e}"
    );
    h.app.st.ui.report = None;
    // It ran long enough to be seen.
    h.app.st.compute.backdate(std::time::Duration::from_secs(2));
    h.app.st.cancel_compute();
    release(&hold);
    frames_until_done(&mut h);
    // A short computation cancelled afterwards does not replace it.
    let hold = hold_next_compute(&mut h);
    h.app
        .st
        .start_compute("Undo", |_s: &mut newtopo_core::Scene| (), |_, _| {});
    h.app.st.cancel_compute();
    release(&hold);
    frames_until_done(&mut h);
    h.app.st.run(Cmd::ReportProblem);
    let d = h.app.st.ui.report.as_ref().unwrap();
    let e = crate::report::error_file(&d.contents);
    assert!(e.contains("Surface Grid, cancelled after"), "{e}");
}

/// A mesh tool with values (Relax) computes in the background; a cancel
/// leaves the mesh and the selection as they were, with no preview.
#[test]
fn a_cancelled_mesh_tool_changes_nothing() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    let sel = h.app.st.sel.clone();
    let before = mesh_of(&h, b);
    let hold = hold_next_compute(&mut h);
    h.app.st.mm.params.relax_iterations = 4;
    h.app.st.run(Cmd::MeshRelax);
    assert!(h.app.st.compute.busy());
    h.frames(2);
    // A value change meanwhile waits for it.
    h.app.st.mm.params.relax_iterations = 6;
    h.app.st.mesh_params_changed();
    assert_eq!(
        h.app.st.compute.held,
        Some(crate::compute::Held::MeshParams(
            crate::meshmode::MeshTool::Relax
        ))
    );
    h.key(Key::Escape, Modifiers::NONE);
    release(&hold);
    assert!(!h.app.st.compute.busy());
    assert!(h.app.st.compute.held.is_none(), "held values go with it");
    frames_until_done(&mut h);
    assert_eq!(mesh_of(&h, b), before);
    assert!(!h.app.st.doc.in_preview());
    assert_eq!(h.app.st.sel, sel);
    // Run again, to the end: the preview opens as usual.
    h.app.st.compute.test_hold = None;
    h.app.st.run(Cmd::MeshRelax);
    frames_until_done(&mut h);
    assert!(h.app.st.doc.in_preview());
    assert_ne!(mesh_of(&h, b), before);
}

/// An engine failure in a background computation: the document stays as
/// it was, the error is toasted and the report dialog offers itself.
#[test]
fn a_failed_background_computation_keeps_the_document() {
    let (mut h, _) = mesh_harness(false);
    let before = h.app.st.doc.scene.as_ref().unwrap().doc_arc();
    h.app.st.compute.sync = false;
    let ended = std::rc::Rc::new(std::cell::Cell::new(false));
    let e2 = ended.clone();
    h.app.st.start_compute(
        "Surface Grid",
        |s: &mut newtopo_core::Scene| {
            let _ = s.apply(grid_op(0, 5));
            panic!("test: the engine failed");
        },
        move |_, out: crate::compute::Outcome<()>| {
            e2.set(matches!(out, Err(crate::compute::Ended::Failed)));
        },
    );
    frames_until_done(&mut h);
    h.frames(2);
    assert!(ended.get(), "the done handler heard of the failure");
    assert!(std::sync::Arc::ptr_eq(
        &h.app.st.doc.scene.as_ref().unwrap().doc_arc(),
        &before
    ));
    assert!(toast_has(&h, "test: the engine failed"));
    let d = h.app.st.ui.report.as_ref().expect("the report is offered");
    let f = d.contents.failure.as_ref().unwrap();
    assert_eq!(f.context.as_deref(), Some("Surface Grid"));
    assert_eq!(f.thread, "compute");
}

/// No view rebuild (it asks the CAD kernel) while a computation runs, not
/// even after the view was invalidated (theme, scale): the view as it was
/// stays until the computation ends.
#[test]
fn the_view_is_not_rebuilt_while_computing() {
    let (mut h, _) = mesh_harness(false);
    let rev = h.app.st.vd_rev;
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 4));
    h.app.st.invalidate_view();
    h.frames(3);
    assert_eq!(h.app.st.vd_rev, rev, "not rebuilt while computing");
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
    h.frames(1);
    assert_ne!(h.app.st.vd_rev, rev, "rebuilt once it ended");
}

/// A mock kernel that counts calls made while it is "held" by a running
/// computation from any thread but the computation's own: with the real
/// kernel (one call at a time) such a call would wait for it.
struct HeldKernel {
    inner: newtopo_kernel::mock::MockKernel,
    held: std::sync::atomic::AtomicBool,
    outside: std::sync::atomic::AtomicUsize,
    /// The next call panics (an engine failure the UI catches).
    fail_once: std::sync::atomic::AtomicBool,
}

impl HeldKernel {
    fn note(&self) {
        use std::sync::atomic::Ordering;
        if self.fail_once.swap(false, Ordering::Relaxed) {
            panic!("injected kernel failure");
        }
        if self.held.load(Ordering::Relaxed) && std::thread::current().name() != Some("compute") {
            self.outside.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl newtopo_kernel::CadKernel for HeldKernel {
    fn name(&self) -> String {
        self.inner.name()
    }
    fn load_brep(&self, bytes: &[u8]) -> newtopo_kernel::KResult<BodyId> {
        self.note();
        self.inner.load_brep(bytes)
    }
    fn save_brep(&self, body: BodyId) -> newtopo_kernel::KResult<Vec<u8>> {
        self.note();
        self.inner.save_brep(body)
    }
    fn unload(&self, body: BodyId) {
        self.note();
        self.inner.unload(body)
    }
    fn topology(&self, body: BodyId) -> newtopo_kernel::KResult<newtopo_kernel::BodyTopology> {
        self.note();
        self.inner.topology(body)
    }
    fn face_eval(
        &self,
        body: BodyId,
        face: FaceId,
        uv: &[glam::DVec2],
    ) -> newtopo_kernel::KResult<Vec<newtopo_kernel::SurfEval>> {
        self.note();
        self.inner.face_eval(body, face, uv)
    }
    fn face_classify_uv(
        &self,
        body: BodyId,
        face: FaceId,
        uv: &[glam::DVec2],
    ) -> newtopo_kernel::KResult<Vec<newtopo_kernel::UvClass>> {
        self.note();
        self.inner.face_classify_uv(body, face, uv)
    }
    fn edge_eval(
        &self,
        body: BodyId,
        edge: newtopo_kernel::EdgeId,
        t: &[f64],
    ) -> newtopo_kernel::KResult<Vec<glam::DVec3>> {
        self.note();
        self.inner.edge_eval(body, edge, t)
    }
    fn edge_pcurve_eval(
        &self,
        body: BodyId,
        edge: newtopo_kernel::EdgeId,
        face: FaceId,
        reversed: bool,
        t: &[f64],
    ) -> newtopo_kernel::KResult<Vec<glam::DVec2>> {
        self.note();
        self.inner.edge_pcurve_eval(body, edge, face, reversed, t)
    }
    fn project_to_face(
        &self,
        body: BodyId,
        face: FaceId,
        p: &[glam::DVec3],
    ) -> newtopo_kernel::KResult<Vec<Option<(glam::DVec2, glam::DVec3)>>> {
        self.note();
        self.inner.project_to_face(body, face, p)
    }
    fn project_to_edge(
        &self,
        body: BodyId,
        edge: newtopo_kernel::EdgeId,
        p: &[glam::DVec3],
    ) -> newtopo_kernel::KResult<Vec<Option<f64>>> {
        self.note();
        self.inner.project_to_edge(body, edge, p)
    }
    fn tessellate(
        &self,
        body: BodyId,
        face: FaceId,
        tol: f64,
    ) -> newtopo_kernel::KResult<newtopo_kernel::FaceMesh> {
        self.note();
        self.inner.tessellate(body, face, tol)
    }
}

/// While a computation holds the CAD kernel, the frame loop calls neither
/// the kernel nor evaluation, even with the Statistics and History panels
/// showing and the scene not evaluated for its document: they show what
/// they last read.
#[test]
fn panels_do_not_evaluate_while_a_computation_holds_the_kernel() {
    use std::sync::atomic::Ordering;
    let k = std::sync::Arc::new(HeldKernel {
        inner: newtopo_kernel::mock::MockKernel::new(),
        held: Default::default(),
        outside: Default::default(),
        fail_once: Default::default(),
    });
    let (mut h, b) = mesh_harness_on(false, k.clone());
    h.frames(2);
    let stats = h.app.st.compute.reads.stats;
    assert!(stats.is_some(), "the Statistics panel read the output");
    // The open scene needs evaluating: a document swapped in without
    // evaluation (as a Compare build used to leave it).
    assert!(h.app.st.doc.scene.as_mut().unwrap().undo());
    assert!(!h.app.st.doc.scene.as_ref().unwrap().is_evaluated());
    let hold = hold_next_compute(&mut h);
    h.app
        .st
        .start_compute("Test", |_s: &mut newtopo_core::Scene| (), |_, _| {});
    assert!(h.app.st.compute.busy());
    k.held.store(true, Ordering::Relaxed);
    h.frames(3);
    h.app
        .st
        .ui
        .dock_actions
        .push(crate::app::DockAction::Focus(crate::app::Tab::History));
    h.frames(3);
    h.app
        .st
        .ui
        .dock_actions
        .push(crate::app::DockAction::Focus(crate::app::Tab::Stats));
    h.frames(3);
    assert_eq!(
        k.outside.load(Ordering::Relaxed),
        0,
        "no kernel call from the UI thread while held"
    );
    assert_eq!(h.app.st.compute.reads.stats, stats, "the last numbers");
    // Proof that the guard matters: reading the statistics now would
    // evaluate and call the kernel.
    let _ = h.app.st.doc.scene.as_mut().unwrap().stats();
    assert!(k.outside.load(Ordering::Relaxed) > 0);
    k.held.store(false, Ordering::Relaxed);
    h.app.st.cancel_compute();
    release(&hold);
    frames_until_done(&mut h);
    let _ = b;
}

/// A cancelled Collapse keeps the selected edges (they leave the
/// selection only once the Collapse is accepted).
#[test]
fn a_cancelled_collapse_keeps_the_selection() {
    let (mut h, _) = mesh_harness(false);
    h.key(Key::Num2, Modifiers::NONE);
    let e = h
        .app
        .st
        .vd
        .edges
        .iter()
        .find_map(|e| match &e.sel {
            Some(s @ crate::selection::EdgeSel::Key(..)) => Some(s.clone()),
            _ => None,
        })
        .expect("a generated edge");
    h.app.st.sel.edges.insert(e.clone());
    let hold = hold_next_compute(&mut h);
    h.app.st.collapse_selected();
    assert!(h.app.st.compute.busy());
    assert!(h.app.st.sel.edges.contains(&e), "kept while it computes");
    h.key(Key::Escape, Modifiers::NONE);
    release(&hold);
    frames_until_done(&mut h);
    assert!(h.app.st.sel.edges.contains(&e), "kept after the cancel");
}

/// A panic in the Iso preview's worker reaches the problem report, named;
/// a cancelled preview says nothing.
#[test]
fn a_failed_iso_preview_is_reported() {
    let mut h = Harness::new(false);
    h.app.st.compute.sync = false;
    let job = crate::compute::ViewJob::<u32>::start(false, "Iso preview", || {
        panic!("test: the iso walk failed")
    })
    .err()
    .unwrap();
    let t0 = std::time::Instant::now();
    let r = loop {
        if let Some(r) = job.poll() {
            break r;
        }
        assert!(t0.elapsed().as_secs() < 10);
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    assert!(r.is_none());
    h.frames(2);
    let d = h.app.st.ui.report.as_ref().expect("the report is offered");
    let f = d.contents.failure.as_ref().unwrap();
    assert_eq!(f.context.as_deref(), Some("Iso preview"));
    assert_eq!(f.thread, "view-compute");
    assert!(f.message.contains("the iso walk failed"));
    // A cancelled one is silent.
    h.app.st.ui.report = None;
    let job = crate::compute::ViewJob::<u32>::start(false, "Iso preview", || {
        loop {
            newtopo_core::cancel::check();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    })
    .err()
    .unwrap();
    drop(job);
    h.frames(2);
    assert!(h.app.st.ui.report.is_none());
}

/// A result that arrives after the scene was replaced is dropped.
#[test]
fn a_result_for_a_replaced_scene_is_dropped() {
    let (mut h, _) = mesh_harness(false);
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 5));
    // Replace the scene behind the computation's back (the app refuses
    // New and Open meanwhile; this is the defence behind that).
    let (h2, _) = mesh_harness(false);
    let other = h2.app.st.doc.scene.as_ref().unwrap().fork();
    drop(h2);
    h.app.st.doc.set_scene(other, None);
    let doc = h.app.st.doc.scene.as_ref().unwrap().doc_arc();
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
    let s = h.app.st.doc.scene.as_ref().unwrap();
    assert!(std::sync::Arc::ptr_eq(&s.doc_arc(), &doc), "not installed");
    assert!(!s.in_preview());
}

/// A cancelled redo with new values puts the panel back to the values of
/// the preview that is shown (so Apply keeps what the panel says), and a
/// cancelled new run leaves no live values behind for the earlier edit.
#[test]
fn a_cancelled_value_change_restores_the_shown_values() {
    let (mut h, b) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    assert!(h.app.st.doc.in_preview());
    let shown = mesh_of(&h, b);
    let hold = hold_next_compute(&mut h);
    h.app.st.mm.params.relax_iterations = 9;
    h.app.st.mesh_params_changed();
    assert!(h.app.st.compute.busy());
    h.key(Key::Escape, Modifiers::NONE);
    release(&hold);
    frames_until_done(&mut h);
    assert_eq!(h.app.st.mm.params.relax_iterations, 3, "the shown values");
    assert_eq!(mesh_of(&h, b), shown, "the shown preview");
    assert!(h.app.st.mm.last.is_some(), "its live values still apply");
    // A new run, cancelled: nothing of the earlier edit's live values
    // stays to be replayed by a later value change.
    let hold = hold_next_compute(&mut h);
    h.app.st.run(Cmd::MeshRelax);
    assert!(h.app.st.compute.busy());
    h.app.st.cancel_compute();
    release(&hold);
    frames_until_done(&mut h);
    assert!(h.app.st.mm.last.is_none());
}

/// The Iso line under a pointer that stays put comes back once a
/// computation ends (it is not built while the kernel may be held), and a
/// hover never calls the kernel while the previous position's worker runs.
#[test]
fn the_iso_preview_returns_when_the_kernel_is_free() {
    let (mut h, b) = mesh_harness(false);
    h.app.st.activate_tool(Tool::Iso);
    // A hover on a face of the box, as the viewport would report it.
    let p = h
        .app
        .st
        .vd
        .face_tris
        .keys()
        .find(|f| f.body == b.0)
        .copied()
        .unwrap();
    let at = glam::DVec3::new(0.0, 0.0, 10.0);
    h.app.st.hover = Some(crate::viewport::Hover::Face(p, at));
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 3));
    h.app.st.on_hover_changed();
    assert!(h.app.st.tool.iso_preview.is_none(), "not while held");
    assert!(h.app.st.compute.hover_refresh);
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
    h.frames(1);
    assert!(!h.app.st.compute.hover_refresh, "refreshed once free");
    // (With the mock box the hit may not project onto the face; what
    // matters is that the preview was asked for again.)
    // A previous position's worker that still runs holds the next hover.
    let gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let g2 = gate.clone();
    let j =
        crate::compute::ViewJob::<Vec<Vec<glam::Vec3>>>::start(false, "Iso preview", move || {
            while g2.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            vec![]
        })
        .err()
        .unwrap();
    h.app.st.compute.iso = Some(j);
    h.app.st.on_hover_changed();
    assert!(
        h.app.st.compute.view_busy(),
        "the dropped worker still runs"
    );
    assert!(
        h.app.st.compute.hover_refresh,
        "the new preview waits for it"
    );
    gate.store(false, std::sync::atomic::Ordering::Relaxed);
    let t0 = std::time::Instant::now();
    while h.app.st.compute.hover_refresh {
        assert!(t0.elapsed().as_secs() < 10);
        h.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(!h.app.st.compute.view_busy());
}

/// Wheel ticks of a spread tool always run inside a preview, which Apply
/// keeps as one undo step: ticks far apart, held while an earlier one
/// computed, still make exactly one step (how the core coalesces inside
/// the preview is not visible in the history).
#[test]
fn held_wheel_ticks_make_one_undo_step_after_apply() {
    let (mut h, b) = mesh_harness(false);
    h.app.st.activate_tool(Tool::Grid);
    h.app.st.sel.faces.insert((b, FaceId(0)));
    let before = h.app.st.doc.scene.as_ref().unwrap().doc_arc();
    h.app.st.tool.seg.u = 2;
    h.app.st.tool.seg.v = 2;
    let hold = hold_next_compute(&mut h);
    h.app.st.apply_segment(true);
    h.frames(12); // 0.6 s: longer than the 400 ms gesture gap
    h.app.st.tool.seg.u = 6;
    h.app.st.apply_segment(true);
    assert!(h.app.st.compute.held.is_some());
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
    h.frames(12);
    assert!(h.app.st.doc.in_preview());
    h.app.st.apply_preview();
    h.app.st.compute.sync = true;
    h.app.st.undo();
    let s = h.app.st.doc.scene.as_ref().unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&s.doc_arc(), &before),
        "one Undo goes back to before the gesture"
    );
}

/// A report whose scene copy waited for a computation takes its steps
/// with the copy, so both describe the same document.
#[test]
fn a_waiting_scene_copy_takes_the_steps_with_it() {
    let (mut h, _) = mesh_harness(false);
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 5));
    h.app.st.run(Cmd::ReportProblem);
    h.app.st.ui.report.as_mut().unwrap().choices.model = true;
    h.frames(2);
    let steps = h
        .app
        .st
        .ui
        .report
        .as_ref()
        .unwrap()
        .contents
        .steps_json
        .clone();
    assert!(
        !steps.contains("\"applied\""),
        "the Grid had not run: {steps}"
    );
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
    h.frames(2);
    let d = h.app.st.ui.report.as_ref().unwrap();
    assert!(
        d.contents.model.iter().any(|m| m.name.ends_with(".ntopo")),
        "copied"
    );
    assert!(
        d.contents.steps_json.contains("\"grid\""),
        "{}",
        d.contents.steps_json
    );
}

/// An accepted Collapse takes only the edges it was given out of the
/// selection: an edge selected while it computed stays selected.
#[test]
fn an_accepted_collapse_keeps_edges_selected_meanwhile() {
    let (mut h, _) = mesh_harness(false);
    h.key(Key::Num2, Modifiers::NONE);
    let keys: Vec<crate::selection::EdgeSel> = h
        .app
        .st
        .vd
        .edges
        .iter()
        .filter_map(|e| match &e.sel {
            Some(s @ crate::selection::EdgeSel::Key(..)) => Some(s.clone()),
            _ => None,
        })
        .collect();
    let rev = h.app.st.doc.revision;
    // The first generated edge whose Collapse the engine accepts.
    let mut taken = None;
    for e in &keys {
        h.app.st.sel.edges.clear();
        h.app.st.sel.edges.insert(e.clone());
        h.app.st.collapse_selected();
        if h.app.st.doc.revision != rev {
            taken = Some(e.clone());
            h.app.st.discard_preview();
            break;
        }
        h.app.st.ui.confirm = None;
    }
    let e = taken.expect("an edge that collapses");
    let other = keys.iter().find(|k| **k != e).unwrap().clone();
    h.app.st.sel.edges.clear();
    h.app.st.sel.edges.insert(e.clone());
    let hold = hold_next_compute(&mut h);
    h.app.st.collapse_selected();
    assert!(h.app.st.compute.busy());
    h.app.st.sel.edges.insert(other.clone());
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
    assert!(h.app.st.doc.in_preview(), "accepted");
    assert!(!h.app.st.sel.edges.contains(&e), "the collapsed edge left");
    assert!(h.app.st.sel.edges.contains(&other), "the new one stayed");
}

/// Confirming the mesh-mode warning while a computation runs is refused
/// (entering bakes the meshes through the CAD kernel); the warning stays.
#[test]
fn the_mesh_warning_waits_for_a_computation() {
    let (mut h, _) = mesh_harness(true);
    h.key(Key::M, Modifiers::NONE);
    h.frames(1);
    assert!(h.app.st.mm.dialog, "the warning is up");
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 4));
    h.app.st.confirm_mesh_warning();
    assert!(h.app.st.mm.dialog, "still up");
    assert!(!h.app.st.in_mesh_mode());
    assert!(toast_has(&h, crate::strings::COMPUTE_BUSY));
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
}

// ------------------------------------------------------------ council round 1

/// A view (Iso) worker that runs, gated by the test.
fn gated_view_job() -> (
    crate::compute::ViewJob<Vec<Vec<glam::Vec3>>>,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let g2 = gate.clone();
    let j = crate::compute::ViewJob::start(false, "Iso preview", move || {
        while g2.load(std::sync::atomic::Ordering::Relaxed) {
            newtopo_core::cancel::check();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        vec![]
    })
    .err()
    .unwrap();
    (j, gate)
}

/// B1: a running Iso worker counts as holding the kernel for every
/// UI-thread path: the panels don't evaluate, the view isn't rebuilt,
/// kernel commands are refused; leaving the Iso tool cancels the worker.
#[test]
fn an_iso_worker_holds_the_kernel_for_the_ui_thread() {
    use std::sync::atomic::Ordering;
    let k = std::sync::Arc::new(HeldKernel {
        inner: newtopo_kernel::mock::MockKernel::new(),
        held: Default::default(),
        outside: Default::default(),
        fail_once: Default::default(),
    });
    let (mut h, _) = mesh_harness_on(false, k.clone());
    h.app.st.activate_tool(Tool::Iso);
    h.frames(2);
    let rev = h.app.st.vd_rev;
    assert!(
        h.app.st.doc.scene.as_mut().unwrap().undo(),
        "unevaluated now"
    );
    h.app.st.compute.sync = false;
    // A worker that ignores its cancel until the gate opens: one inside a
    // long kernel call.
    let (j, stuck) = stuck_view_job();
    h.app.st.compute.iso = Some(j);
    assert!(!h.app.st.compute.kernel_free());
    k.held.store(true, Ordering::Relaxed);
    h.app.st.invalidate_view();
    h.frames(4);
    assert_eq!(
        k.outside.load(Ordering::Relaxed),
        0,
        "no UI-thread kernel call"
    );
    assert_eq!(h.app.st.vd_rev, rev, "the view waits");
    // A kernel command is refused, the worker being cancelled meanwhile.
    h.app.st.run(Cmd::CheckMesh);
    assert!(
        toast_has(&h, crate::strings::COMPUTE_PREVIEW_BUSY),
        "refused"
    );
    assert!(h.app.st.compute.iso.is_none(), "dropped, still stopping");
    assert!(!h.app.st.compute.kernel_free());
    k.held.store(false, Ordering::Relaxed);
    // Leaving the tool cancels the current worker (a new one here).
    let (j2, gate2) = gated_view_job();
    h.app.st.compute.iso = Some(j2);
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.st.compute.iso.is_none(), "Esc dropped it");
    stuck.store(false, Ordering::Relaxed);
    let t0 = std::time::Instant::now();
    while !h.app.st.compute.kernel_free() {
        assert!(t0.elapsed().as_secs() < 10, "the cancelled workers stop");
        h.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    drop(gate2);
    h.frames(2);
    assert_ne!(h.app.st.vd_rev, rev, "rebuilt once free");
}

/// A view worker that does not stop at a cancel until `gate` opens.
fn stuck_view_job() -> (
    crate::compute::ViewJob<Vec<Vec<glam::Vec3>>>,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let g2 = gate.clone();
    let j = crate::compute::ViewJob::start(false, "Iso preview", move || {
        while g2.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        vec![]
    })
    .err()
    .unwrap();
    (j, gate)
}

/// Tests that use the process-wide crash session take turns.
static CRASH_SESSION: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// B2: a panic caught in a direct mesh tool on the UI thread withdraws
/// the crash file the hook wrote, so a clean exit leaves none behind.
#[test]
fn a_caught_direct_tool_panic_leaves_no_crash_file() {
    let _session = CRASH_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    // The hook arms the crash file only on the thread named "main".
    std::thread::Builder::new()
        .name("main".into())
        .spawn(move || {
            let (files, _) = crate::report::crash::begin_session(&data);
            let crash = files.crash_file();
            crate::report::crash::install_hook();
            crate::report::crash::activate(files);
            let (mut h, _) = mesh_harness(false);
            enter_mesh(&mut h);
            select_loop(&mut h);
            h.app.st.mm.tool = crate::meshmode::MeshTool::EdgeSlide;
            h.app.st.mm.params.eslide_factor = 0.3;
            crate::meshmode::COMPUTE_PANICS.set(true);
            h.app.st.mesh_params_changed();
            crate::meshmode::COMPUTE_PANICS.set(false);
            let left = crash.exists();
            crate::report::crash::end_session();
            assert!(!left, "the caught panic's crash file was withdrawn");
        })
        .unwrap()
        .join()
        .unwrap();
}

/// B3: while held input keeps computations coming (a wheel run), the view
/// is rebuilt for every finished one before the next starts.
#[test]
fn the_view_follows_each_finished_step_of_a_held_gesture() {
    let (mut h, b) = mesh_harness(false);
    h.app.st.activate_tool(Tool::Grid);
    h.app.st.sel.faces.insert((b, FaceId(0)));
    h.app.st.tool.seg.u = 2;
    h.app.st.tool.seg.v = 2;
    let hold = hold_next_compute(&mut h);
    h.app.st.apply_segment(true);
    h.app.st.tool.seg.u = 5;
    h.app.st.apply_segment(true);
    assert!(h.app.st.compute.held.is_some());
    let rev_before = h.app.st.vd_rev;
    // The held tick will be held too, once it starts.
    let hold2 = hold_next_compute(&mut h);
    release(&hold);
    let t0 = std::time::Instant::now();
    while h.app.st.compute.held.is_some() {
        assert!(t0.elapsed().as_secs() < 10);
        h.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(h.app.st.compute.busy(), "the held tick runs now");
    assert_ne!(
        h.app.st.vd_rev, rev_before,
        "the view shows the first tick's result meanwhile"
    );
    h.app.st.compute.test_hold = None;
    release(&hold2);
    frames_until_done(&mut h);
}

/// B4: a held value change replays for the tool it was made for, not for
/// a tool picked meanwhile.
#[test]
fn a_held_value_change_replays_for_its_own_tool() {
    let (mut h, _) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    assert!(h.app.st.doc.in_preview());
    let hold = hold_next_compute(&mut h);
    h.app.st.mm.params.relax_iterations = 6;
    h.app.st.mesh_params_changed();
    assert!(h.app.st.compute.busy());
    h.app.st.mm.params.relax_iterations = 8;
    h.app.st.mesh_params_changed();
    // Edge Slide is picked before Relax finishes.
    h.app.st.mm.tool = crate::meshmode::MeshTool::EdgeSlide;
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
    let last = h.app.st.mm.last.as_ref().expect("an edit");
    assert_eq!(
        last.tool,
        crate::meshmode::MeshTool::Relax,
        "no Edge Slide ran"
    );
    assert_eq!(
        h.app.st.mm.shown_params.as_ref().unwrap().relax_iterations,
        8
    );
}

/// B6: an Auto-fill toggle refused while a computation runs leaves the
/// display as it was (no Compare, no preview display).
#[test]
fn a_refused_autofill_toggle_leaves_the_view() {
    let (mut h, _) = mesh_harness(false);
    let preview = h.app.st.view.preview;
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 4));
    h.app.st.run(Cmd::AutoFill);
    assert!(!h.app.st.view.compare);
    assert_eq!(h.app.st.view.preview, preview);
    assert!(h.app.st.view.compare_restore_preview.is_none());
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
}

/// B7: a Target Weld whose apply is refused keeps its source pick.
#[test]
fn a_refused_weld_keeps_its_source_pick() {
    let (mut h, _) = mesh_harness(false);
    h.key(Key::Num1, Modifiers::NONE);
    let src = h.app.st.vd.verts[0].sel.clone();
    h.app.st.tool.weld_from = Some(src.clone());
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 4));
    h.app.st.weld(0, 1);
    assert_eq!(h.app.st.tool.weld_from, Some(src), "kept");
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
}

/// B8: the overlay is rebuilt once the kernel is free, even when nothing
/// else changed (the Link/Symmetry tint waits for the kernel).
#[test]
fn the_overlay_is_rebuilt_when_the_kernel_frees() {
    let (mut h, _) = mesh_harness(false);
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 4));
    h.frames(2);
    let sig = h.app.st.overlay_sig;
    h.app.st.cancel_compute();
    release(&hold);
    frames_until_done(&mut h);
    h.frames(2);
    assert_ne!(h.app.st.overlay_sig, sig);
}

/// N3: an Iso click without a shown line places nothing.
#[test]
fn an_iso_click_without_a_shown_line_does_nothing() {
    let (mut h, b) = mesh_harness(false);
    h.app.st.activate_tool(Tool::Iso);
    let rev = h.app.st.doc.revision;
    h.app.st.tool.iso_preview = Some(crate::tools::IsoPreview {
        body: b,
        face: FaceId(0),
        value: 0.5,
        seed: 0.5,
        pts: vec![],
        snap: None,
    });
    h.app.st.iso_click();
    assert_eq!(h.app.st.doc.revision, rev);
    assert!(!h.app.st.doc.in_preview());
}

/// N15: cancelled Redo and Discard change nothing.
#[test]
fn cancelled_redo_and_discard_change_nothing() {
    let (mut h, _) = mesh_harness(false);
    h.app.st.undo();
    let undone = h.app.st.doc.scene.as_ref().unwrap().doc_arc();
    let hold = hold_next_compute(&mut h);
    h.app.st.redo();
    assert!(h.app.st.compute.busy());
    h.app.st.cancel_compute();
    release(&hold);
    frames_until_done(&mut h);
    assert!(std::sync::Arc::ptr_eq(
        &h.app.st.doc.scene.as_ref().unwrap().doc_arc(),
        &undone
    ));
    h.app.st.compute.sync = true;
    h.app.st.compute.test_hold = None;
    h.app.st.apply(grid_op(0, 3));
    assert!(h.app.st.doc.in_preview());
    let previewed = h.app.st.doc.scene.as_ref().unwrap().doc_arc();
    let hold = hold_next_compute(&mut h);
    h.app.st.discard_preview();
    assert!(h.app.st.compute.busy());
    h.app.st.cancel_compute();
    release(&hold);
    frames_until_done(&mut h);
    assert!(h.app.st.doc.in_preview(), "still previewing");
    assert!(std::sync::Arc::ptr_eq(
        &h.app.st.doc.scene.as_ref().unwrap().doc_arc(),
        &previewed
    ));
}

/// Quitting while a computation runs keeps the autosaves of unsaved work
/// (the scene is let go before cleanup, but the dirty state is read first).
#[test]
fn quitting_during_a_computation_keeps_the_autosave_of_unsaved_work() {
    // `on_exit` ends the process-wide crash session.
    let _session = CRASH_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, _) = mesh_harness(false);
    h.app.st.compute.sync = true;
    h.app.st.apply(newtopo_core::Op::SetAutofill { on: false });
    h.app.st.apply_preview();
    assert!(h.app.st.doc.is_dirty());
    let dir = tempfile::tempdir().unwrap();
    let autosave = dir.path().join("untitled.ntopo.autosave");
    std::fs::write(&autosave, b"x").unwrap();
    h.app.st.owned_autosaves.insert(autosave.clone());
    let hold = hold_next_compute(&mut h);
    h.app.st.apply(grid_op(0, 4));
    assert!(h.app.st.compute.busy());
    h.app.st.screenshot_mode = false;
    h.app.on_exit();
    assert!(autosave.exists(), "the unsaved work's autosave stays");
    release(&hold);
}

// ------------------------------------------------------------ council round 2

/// R2-B1: a Target Weld whose own computation is cancelled keeps its
/// source pick (it ends only once the weld is accepted).
#[test]
fn a_cancelled_weld_keeps_its_source_pick() {
    let (mut h, _) = mesh_harness(false);
    h.key(Key::Num1, Modifiers::NONE);
    let keyed: Vec<usize> = h
        .app
        .st
        .vd
        .verts
        .iter()
        .enumerate()
        .filter(|(_, v)| matches!(v.sel, crate::selection::VertSel::Key(..)))
        .map(|(i, _)| i)
        .take(2)
        .collect();
    let (a, b) = (keyed[0], keyed[1]);
    let src = h.app.st.vd.verts[a].sel.clone();
    h.app.st.tool.weld_from = Some(src.clone());
    let hold = hold_next_compute(&mut h);
    h.app.st.weld(a, b);
    assert!(h.app.st.compute.busy(), "the weld computes");
    h.app.st.cancel_compute();
    release(&hold);
    frames_until_done(&mut h);
    assert_eq!(h.app.st.tool.weld_from, Some(src), "the pick stays");
}

/// R2-B2: a frame with no input in which held input starts the next
/// computation asks for the next frame (nothing else would wake an idle
/// window to take its result or show its bar).
#[test]
fn a_computation_started_by_held_input_asks_for_frames() {
    let (mut h, b) = mesh_harness(false);
    h.app.st.activate_tool(Tool::Grid);
    h.app.st.sel.faces.insert((b, FaceId(0)));
    h.app.st.tool.seg.u = 2;
    h.app.st.tool.seg.v = 2;
    // The preview is open and drawn already (a bar that first appears
    // makes egui ask for a frame of its own).
    h.app.st.apply_segment(false);
    assert!(h.app.st.doc.in_preview());
    h.frames(5);
    h.app.st.tool.seg.u = 3;
    let hold = hold_next_compute(&mut h);
    // Panel changes (not the wheel, which keeps its own repaints).
    h.app.st.apply_segment(false);
    h.app.st.tool.seg.u = 5;
    h.app.st.apply_segment(false);
    assert!(h.app.st.compute.held.is_some());
    let hold2 = hold_next_compute(&mut h);
    release(&hold);
    let t0 = std::time::Instant::now();
    loop {
        assert!(t0.elapsed().as_secs() < 10);
        // Toasts ask for repaints of their own: none here.
        h.app.st.toasts.items.clear();
        h.frames(1);
        if h.app.st.compute.held.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(h.app.st.compute.busy(), "the held change computes now");
    assert!(
        h.repaint < std::time::Duration::from_secs(1),
        "the frame that started it asked for the next one: {:?}",
        h.repaint
    );
    h.app.st.compute.test_hold = None;
    release(&hold2);
    frames_until_done(&mut h);
}

/// N3: a kernel command that cancels the hovered Iso line's worker brings
/// the line back once the kernel is free (the pointer may not move).
#[test]
fn a_command_that_drops_the_iso_line_brings_it_back() {
    let (mut h, _) = mesh_harness(false);
    h.app.st.activate_tool(Tool::Iso);
    h.app.st.compute.sync = false;
    let (j, gate) = gated_view_job();
    h.app.st.compute.iso = Some(j);
    h.app.st.run(Cmd::CheckMesh);
    assert!(h.app.st.compute.hover_refresh, "the line is to be rebuilt");
    drop(gate);
    let t0 = std::time::Instant::now();
    while h.app.st.compute.hover_refresh {
        assert!(t0.elapsed().as_secs() < 10);
        h.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// N7: a held change for the running tool is not replaced by a value
/// change of a tool picked meanwhile (that one has no edit to redo yet).
#[test]
fn a_held_change_is_not_replaced_by_another_tools_values() {
    let (mut h, _) = mesh_harness(false);
    enter_mesh(&mut h);
    select_loop(&mut h);
    h.app.st.mm.params.relax_iterations = 3;
    h.app.st.run(Cmd::MeshRelax);
    let hold = hold_next_compute(&mut h);
    h.app.st.mm.params.relax_iterations = 6;
    h.app.st.mesh_params_changed();
    h.app.st.mm.params.relax_iterations = 8;
    h.app.st.mesh_params_changed();
    h.app.st.mm.tool = crate::meshmode::MeshTool::Space;
    h.app.st.mesh_params_changed();
    assert_eq!(
        h.app.st.compute.held,
        Some(crate::compute::Held::MeshParams(
            crate::meshmode::MeshTool::Relax
        ))
    );
    h.app.st.compute.test_hold = None;
    release(&hold);
    frames_until_done(&mut h);
    assert_eq!(
        h.app.st.mm.shown_params.as_ref().unwrap().relax_iterations,
        8
    );
}

/// Ops re-applied from the confirmation dialog do what their tool does on
/// acceptance: a confirmed Target Weld ends its source pick, a confirmed
/// Collapse takes its edge out of the selection.
#[test]
fn confirmed_ops_do_their_tools_follow_up() {
    let (mut h, _) = mesh_harness(false);
    h.key(Key::Num1, Modifiers::NONE);
    let keyed: Vec<(BodyId, newtopo_core::keys::VertexKey)> = h
        .app
        .st
        .vd
        .verts
        .iter()
        .filter_map(|v| match &v.sel {
            crate::selection::VertSel::Key(b, k) => Some((*b, k.clone())),
            _ => None,
        })
        .take(2)
        .collect();
    h.app.st.tool.weld_from = Some(h.app.st.vd.verts[0].sel.clone());
    let weld = newtopo_core::Op::Weld {
        body: Some(keyed[0].0),
        from: keyed[0].1.clone(),
        to: keyed[1].1.clone(),
        confirmed: false,
    };
    let rev = h.app.st.doc.revision;
    h.app.st.confirm_accepted(crate::app::Confirm {
        title: String::new(),
        body: String::new(),
        ops: vec![weld],
    });
    if h.app.st.doc.revision != rev {
        assert!(h.app.st.tool.weld_from.is_none(), "accepted: the pick ends");
    } else {
        assert!(h.app.st.tool.weld_from.is_some(), "refused: the pick stays");
    }
    // The follow-ups themselves.
    let (eb, ek) = h
        .app
        .st
        .vd
        .edges
        .iter()
        .find_map(|e| match &e.sel {
            Some(crate::selection::EdgeSel::Key(b, k)) => Some((*b, k.clone())),
            _ => None,
        })
        .expect("a generated edge");
    let e = crate::selection::EdgeSel::Key(eb, ek.clone());
    h.app.st.sel.edges.insert(e.clone());
    h.app.st.tool.weld_from = Some(h.app.st.vd.verts[0].sel.clone());
    let collapse = newtopo_core::Op::Collapse {
        body: Some(eb),
        edge: ek,
        confirmed: true,
    };
    h.app.st.after_confirmed(&[collapse]);
    assert!(!h.app.st.sel.edges.contains(&e));
    assert!(
        h.app.st.tool.weld_from.is_some(),
        "only a weld ends the pick"
    );
}

/// A mock scene with one box, gridded on two faces.
fn cache_test_scene() -> (newtopo_core::scene::Scene, BodyId) {
    use newtopo_kernel::mock::{MockBody, MockKernel};
    let mut scene = newtopo_core::scene::Scene::new(std::sync::Arc::new(MockKernel::new()));
    let body = scene
        .add_body(
            &MockBody::make_box(glam::DVec3::new(4.0, 3.0, 2.0)).to_brep_bytes(),
            newtopo_kernel::BodyAttributes {
                name: "box".into(),
                transform: glam::DMat4::IDENTITY,
                ..Default::default()
            },
            Default::default(),
        )
        .unwrap();
    for f in [0, 1] {
        scene.apply(cache_grid(body, f, 3)).unwrap();
    }
    (scene, body)
}

fn cache_grid(body: BodyId, face: u32, n: u32) -> newtopo_core::Op {
    newtopo_core::Op::Grid {
        patches: newtopo_core::ops::PatchSel {
            body: Some(body),
            faces: vec![face],
            ..Default::default()
        },
        u: n,
        v: n,
        start_on_seam: false,
        spacing: newtopo_core::doc::Spacing::ArcLength,
    }
}

/// Draw the History panel once (it shares its dock node with Statistics,
/// which the default layout shows).
fn draw_history(h: &mut Harness) {
    let ctx = egui::Context::default();
    let st = &mut h.app.st;
    let mut out = ctx.run_ui(RawInput::default(), |ui| st.history_ui(ui));
    out.textures_delta.clear();
}

/// What the Statistics and History panels show equals what reading the
/// scene now gives, and the selection numbers equal a count now.
fn check_panel_reads(h: &mut Harness, what: &str) {
    h.frames(1);
    draw_history(h);
    let st = &mut h.app.st;
    let scene = st.doc.scene.as_mut().unwrap();
    let (stats, dormant, reasons) = (
        scene.stats(),
        scene.dormant_edits().len(),
        scene.dormant_reasons(),
    );
    let reads = &st.compute.reads;
    assert_eq!(reads.stats, Some(stats), "{what}: statistics");
    assert!(
        crate::docstate::DocOf::is_current(&reads.stats_of, scene),
        "{what}: read from this document"
    );
    assert_eq!(reads.dormant, dormant, "{what}: dormant edits");
    assert_eq!(reads.dormant_reasons, reasons, "{what}: dormant reasons");
    let sel = st.topo_stats(|b, f| f.is_some_and(|f| st.sel.faces.contains(&(b, f))));
    let shown = st.ui.topo_stats_sel.as_ref().map(|(_, s)| *s);
    assert_eq!(shown, Some(sel), "{what}: selection statistics");
}

/// The panels read the scene once per document (and the selection
/// numbers once per view and selection), and what they show follows every
/// change: ops, undo, redo, a preview applied or discarded, an import, a
/// mesh edit, a new scene, a selection change. Some of the changes go to
/// the scene directly, without the app's revision counter.
#[test]
fn panel_reads_follow_every_change() {
    use newtopo_core::Op;
    use newtopo_core::keys::EdgeKey;
    let mut h = Harness::new(false);
    let (scene, b) = cache_test_scene();
    h.app.st.doc.set_scene(scene, None);
    h.app.st.mode = Mode::Face;
    h.app.st.sel.faces.insert((b, FaceId(0)));
    check_panel_reads(&mut h, "new scene");
    h.app.st.sel.faces.insert((b, FaceId(1)));
    check_panel_reads(&mut h, "selection grows");
    h.app.st.apply(cache_grid(b, 2, 4));
    check_panel_reads(&mut h, "op");
    // An edit that a lower count makes dormant.
    let scene = h.app.st.doc.scene.as_mut().unwrap();
    let edge = scene
        .output_of(b)
        .unwrap()
        .edges
        .iter()
        .filter_map(|e| e.key.clone())
        .filter(|k| matches!(k, EdgeKey::Line { .. }))
        .max()
        .unwrap();
    h.app.st.apply(Op::RemoveEdge {
        body: Some(b),
        edge,
    });
    h.app.st.apply(cache_grid(b, 2, 1));
    h.app.st.apply(cache_grid(b, 0, 1));
    h.app.st.apply(cache_grid(b, 1, 1));
    check_panel_reads(&mut h, "dormant edit");
    assert!(h.app.st.compute.reads.dormant > 0, "the edit is dormant");
    h.app.st.undo();
    check_panel_reads(&mut h, "undo");
    h.app.st.redo();
    check_panel_reads(&mut h, "redo");
    h.app.st.doc.begin_preview();
    h.app.st.apply(cache_grid(b, 3, 5));
    check_panel_reads(&mut h, "preview step");
    h.app.st.apply_preview();
    check_panel_reads(&mut h, "preview applied");
    h.app.st.doc.begin_preview();
    h.app.st.apply(cache_grid(b, 4, 5));
    check_panel_reads(&mut h, "second preview");
    h.app.st.discard_preview();
    check_panel_reads(&mut h, "preview discarded");
    // Straight into the scene, no revision bump: an import and a mesh edit.
    let scene = h.app.st.doc.scene.as_mut().unwrap();
    let brep =
        newtopo_kernel::mock::MockBody::make_box(glam::DVec3::new(1.0, 1.0, 1.0)).to_brep_bytes();
    scene
        .add_body(&brep, Default::default(), Default::default())
        .unwrap();
    check_panel_reads(&mut h, "import");
    let scene = h.app.st.doc.scene.as_mut().unwrap();
    let mut m = (*scene.editable_mesh(b).unwrap()).clone();
    let free = m.pinned.iter().position(|p| !p).unwrap();
    m.positions[free] += glam::DVec3::splat(0.01);
    assert!(scene.set_meshes(vec![(b, Some(m))]).unwrap());
    check_panel_reads(&mut h, "mesh edit");
    h.app.st.sel.faces.clear();
    check_panel_reads(&mut h, "selection cleared");
    let (other, b2) = cache_test_scene();
    h.app.st.doc.set_scene(other, None);
    h.app.st.sel.faces.insert((b2, FaceId(2)));
    check_panel_reads(&mut h, "scene replaced");
}

/// The compare view's "before" half is built once per preview: a preview
/// step leaves it, an import into the preview's starting document or a
/// display change rebuilds it, and it always equals a fresh build.
#[test]
fn the_compare_before_view_is_built_once_per_preview() {
    let mut h = Harness::new(false);
    let (scene, b) = cache_test_scene();
    h.app.st.doc.set_scene(scene, None);
    h.frames(1);
    h.app.st.doc.begin_preview();
    h.app.st.apply(cache_grid(b, 2, 3));
    let rev = |h: &mut Harness| {
        h.app.st.ensure_before_view();
        let st = &mut h.app.st;
        let params = st.display_params();
        let fresh = st
            .doc
            .scene
            .as_mut()
            .unwrap()
            .with_preview_base(|s| crate::viewdata::from_scene(s, &params))
            .unwrap();
        let (_, vd, r) = st.before_vd.as_ref().expect("built");
        assert_eq!(
            *vd.base, *fresh.base,
            "the before half is the document before the preview"
        );
        *r
    };
    let r1 = rev(&mut h);
    h.app.st.apply(cache_grid(b, 2, 4));
    h.app.st.apply(cache_grid(b, 3, 2));
    assert_eq!(rev(&mut h), r1, "preview steps don't rebuild it");
    let brep =
        newtopo_kernel::mock::MockBody::make_box(glam::DVec3::new(1.0, 1.0, 1.0)).to_brep_bytes();
    let scene = h.app.st.doc.scene.as_mut().unwrap();
    scene
        .add_body(&brep, Default::default(), Default::default())
        .unwrap();
    h.app.st.doc.bump();
    let r2 = rev(&mut h);
    assert_ne!(r2, r1, "an import changes the document before the preview");
    h.app.st.view.wireframe = !h.app.st.view.wireframe;
    assert_ne!(rev(&mut h), r2, "a display change rebuilds it");
    h.app.st.discard_preview();
    h.app.st.ensure_before_view();
    assert!(h.app.st.before_vd.is_none());
}

/// Switching the component mode only adds or drops the vertex dots, and
/// the view is then what a full rebuild gives.
#[test]
fn a_component_mode_switch_matches_a_full_rebuild() {
    let mut h = Harness::new(false);
    let (scene, _) = cache_test_scene();
    h.app.st.doc.set_scene(scene, None);
    for mode in [
        Mode::Vertex,
        Mode::Edge,
        Mode::Vertex,
        Mode::Face,
        Mode::Object,
    ] {
        h.app.st.mode = mode;
        h.frames(1);
        let st = &mut h.app.st;
        let params = st.display_params();
        let fresh = crate::viewdata::from_scene(st.doc.scene.as_mut().unwrap(), &params);
        assert_eq!(*st.vd.base, *fresh.base, "{mode:?}");
        assert_eq!(!st.vd.base.points.is_empty(), params.show_verts, "{mode:?}");
    }
}

/// Timing of the app-side paths every edit and every frame go through
/// (performance wave 1): a frame with nothing changed (Statistics and
/// History panels in the default layout), the view rebuild after an op,
/// and `from_scene` on its own. The model is `NT_PERF_STEP`
/// (a reference model from `newtopo-testmodels`, or any STEP file whose
/// largest body has a curved face: Connect is timed on one). Run with
/// `cargo test -p newtopo --release -- --ignored --nocapture perf_frame_paths`.
#[cfg(feature = "occt")]
#[test]
#[ignore = "timing; run with --release -- --ignored --nocapture"]
fn perf_frame_paths() {
    use newtopo_core::Op;
    use newtopo_core::ops::PatchSel;
    use newtopo_kernel::occt::{CadFormat, HealSettings, OcctKernel};
    use std::time::Instant;
    let Some(path) = std::env::var_os("NT_PERF_STEP").map(std::path::PathBuf::from) else {
        println!("perf_frame_paths: set NT_PERF_STEP to a STEP file");
        return;
    };
    let k = std::sync::Arc::new(OcctKernel::new());
    let file = k.import_file(&path, CadFormat::Step, 0.001).unwrap();
    let mut scene = newtopo_core::scene::Scene::new(k.clone());
    let mut bodies = Vec::new();
    for bb in file.bodies {
        let heal = k.heal(bb.body, HealSettings::default()).unwrap_or_default();
        bodies.push(
            scene
                .add_kernel_body(bb.body, bb.attrs, heal, None)
                .unwrap(),
        );
    }
    let b = *bodies
        .iter()
        .max_by_key(|b| scene.ctx(**b).unwrap().topo.faces.len())
        .unwrap();
    let _ = scene.output();
    let face = scene
        .patches(b)
        .iter()
        .find(|p| p.bend != newtopo_core::eval::lines::Bend::Flat)
        .expect("NT_PERF_STEP: the largest body needs a curved face to time Connect on")
        .face;
    let mut h = Harness::new(false);
    h.app.st.doc.set_scene(scene, None);
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
    let t = Instant::now();
    h.frames(1);
    let first = t.elapsed();
    h.frames(3);
    let reps = 20;
    let t = Instant::now();
    h.frames(reps);
    let idle = t.elapsed() / reps as u32;
    let mut edit = Vec::new();
    let mut rebuild = Vec::new();
    for a in [8u32, 9, 10, 11, 12] {
        let t = Instant::now();
        h.app.st.apply(Op::Connect {
            patches: PatchSel {
                body: Some(b),
                faces: vec![face.0],
                ..Default::default()
            },
            a,
            b: 2,
            start_on_seam: false,
        });
        let applied = t.elapsed();
        h.frames(1);
        edit.push(ms(t.elapsed()));
        rebuild.push(ms(t.elapsed() - applied));
    }
    let params = h.app.st.display_params();
    let scene = h.app.st.doc.scene.as_mut().unwrap();
    let t = Instant::now();
    for _ in 0..5 {
        std::hint::black_box(crate::viewdata::from_scene(scene, &params));
    }
    let from_scene = t.elapsed() / 5;
    let r = |v: &[f64]| {
        v.iter()
            .map(|x| (x * 10.0).round() / 10.0)
            .collect::<Vec<_>>()
    };
    println!(
        "perf {}: first frame {:.1} ms, idle frame {:.2} ms, Connect apply + next frame {:?} ms (of which the frame {:?}), from_scene {:.1} ms",
        path.file_name().unwrap().to_string_lossy(),
        ms(first),
        ms(idle),
        r(&edit),
        r(&rebuild),
        ms(from_scene)
    );
}

fn failing_kernel_harness() -> (Harness, BodyId, std::sync::Arc<HeldKernel>, Vec<u8>) {
    let k = std::sync::Arc::new(HeldKernel {
        inner: newtopo_kernel::mock::MockKernel::new(),
        held: Default::default(),
        outside: Default::default(),
        fail_once: Default::default(),
    });
    let (h, b) = mesh_harness_on(false, k.clone());
    let brep =
        newtopo_kernel::mock::MockBody::make_box(glam::DVec3::new(1.0, 1.0, 1.0)).to_brep_bytes();
    (h, b, k, brep)
}

/// A view built while the engine failed is incomplete, so a component
/// mode switch builds it again instead of adding the dots in place.
#[test]
fn a_view_built_during_an_engine_failure_is_built_again() {
    use std::sync::atomic::Ordering;
    let (mut h, _, k, brep) = failing_kernel_harness();
    h.app.st.mode = Mode::Edge;
    h.frames(2);
    // A new body, evaluated first by the view, whose evaluation fails once.
    let scene = h.app.st.doc.scene.as_mut().unwrap();
    let nb = scene
        .add_body(&brep, Default::default(), Default::default())
        .unwrap();
    h.app.st.doc.bump();
    k.fail_once.store(true, Ordering::Relaxed);
    h.frames(1);
    assert!(!k.fail_once.load(Ordering::Relaxed), "the failure happened");
    assert!(
        !h.app.st.vd.topo.contains_key(&nb),
        "the view is incomplete"
    );
    h.app.st.mode = Mode::Vertex;
    h.frames(1);
    let st = &mut h.app.st;
    let params = st.display_params();
    let fresh = crate::viewdata::from_scene(st.doc.scene.as_mut().unwrap(), &params);
    assert!(fresh.topo.contains_key(&nb) && st.vd.topo.contains_key(&nb));
    assert_eq!(*st.vd.base, *fresh.base, "built again, not patched");
}

/// The compare view's "before" half, built while the engine failed, is
/// built again on the next preview step instead of kept for the preview.
#[test]
fn a_before_view_built_during_an_engine_failure_is_built_again() {
    use std::sync::atomic::Ordering;
    let (mut h, b, k, brep) = failing_kernel_harness();
    h.frames(2);
    h.app.st.doc.begin_preview();
    h.app.st.apply(cache_grid(b, 0, 2));
    let scene = h.app.st.doc.scene.as_mut().unwrap();
    let nb2 = scene
        .add_body(&brep, Default::default(), Default::default())
        .unwrap();
    h.app.st.doc.bump();
    k.fail_once.store(true, Ordering::Relaxed);
    h.app.st.ensure_before_view();
    assert!(!k.fail_once.load(Ordering::Relaxed), "the failure happened");
    let (_, vd, _) = h.app.st.before_vd.as_ref().expect("built");
    assert!(!vd.topo.contains_key(&nb2), "the before half is incomplete");
    h.app.st.apply(cache_grid(b, 0, 3));
    h.app.st.ensure_before_view();
    let (_, vd, _) = h.app.st.before_vd.as_ref().expect("built");
    assert!(
        vd.topo.contains_key(&nb2),
        "the next preview step builds it again"
    );
}
