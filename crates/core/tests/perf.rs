//! Timing against the SPEC §4.6 budgets (run with --release --ignored).
mod common;
use common::*;
use newtopo_core::Op;
use newtopo_core::doc::Spacing;
use newtopo_core::ops::PatchSel;
use newtopo_kernel::mock::MockBody;
use std::time::Instant;

#[test]
#[ignore = "timing; run with --release -- --ignored --nocapture"]
fn perf_budgets() {
    for (n, m) in [(2u32, 2u32), (5, 5), (10, 10)] {
        let t = Instant::now();
        let (mut s, b) = scene_with(MockBody::plate_with_holes(n, m));
        let build = t.elapsed();
        let faces = s.ctx(b).unwrap().topo.faces.len();
        let t = Instant::now();
        let st = s.output_of(b).unwrap().stats();
        let full = t.elapsed();
        // One-patch change: a grid on one hole wall.
        let t = Instant::now();
        s.apply(Op::Grid {
            patches: PatchSel {
                faces: vec![6],
                ..Default::default()
            },
            u: 4,
            v: 2,
            start_on_seam: false,
            spacing: Spacing::ArcLength,
        })
        .unwrap();
        let one = t.elapsed();
        let t = Instant::now();
        s.apply(Op::Grid {
            patches: PatchSel {
                faces: vec![6],
                ..Default::default()
            },
            u: 5,
            v: 2,
            start_on_seam: false,
            spacing: Spacing::ArcLength,
        })
        .unwrap();
        let one2 = t.elapsed();
        // Count change only (wheel step), output only (no validation gate).
        let t = Instant::now();
        s.apply_unchecked(Op::Grid {
            patches: PatchSel {
                faces: vec![6],
                ..Default::default()
            },
            u: 6,
            v: 2,
            start_on_seam: false,
            spacing: Spacing::ArcLength,
        })
        .unwrap();
        let _ = s.output_of(b);
        let eval_only = t.elapsed();
        println!(
            "plate {n}x{m}: {faces} faces, ctx build {build:?}, full eval {full:?} ({} polys), one-patch apply {one:?} / {one2:?}, one-patch eval only {eval_only:?}, cache {:?}",
            st.faces,
            s.cache_stats(b)
        );
    }
}

#[test]
#[ignore = "timing; run with --release -- --ignored --nocapture"]
fn perf_occt_models() {
    use newtopo_kernel::occt::{CadFormat, HealSettings, OcctKernel};
    use std::sync::Arc;
    for name in ["filleted_box", "plate_holes", "flange"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{name}.step"));
        newtopo_testmodels::write_model(newtopo_testmodels::model(name).unwrap(), &path).unwrap();
        let k = Arc::new(OcctKernel::new());
        let file = k.import_file(&path, CadFormat::Step, 0.001).unwrap();
        let mut s = newtopo_core::Scene::new(k.clone());
        let bb = file.bodies.into_iter().next().unwrap();
        let heal = k.heal(bb.body, HealSettings::default()).unwrap_or_default();
        let b = s.add_kernel_body(bb.body, bb.attrs, heal, None).unwrap();
        let t = Instant::now();
        let _ = s.output_of(b);
        let full = t.elapsed();
        let curved = s
            .ctx(b)
            .unwrap()
            .topo
            .face_ids()
            .find(|f| {
                s.ctx(b).unwrap().topo.face(*f).surface.kind != newtopo_kernel::SurfaceKind::Plane
            })
            .unwrap();
        let mut times = Vec::new();
        for a in [4u32, 6, 8] {
            let t = Instant::now();
            let _ = s.apply(Op::Connect {
                patches: PatchSel {
                    body: Some(b),
                    faces: vec![curved.0],
                    ..Default::default()
                },
                a,
                b: 0,
                start_on_seam: false,
            });
            times.push(t.elapsed());
        }
        println!(
            "occt {name}: {} faces, full eval {full:?}, Connect count changes {times:?}, cache {:?}",
            s.ctx(b).unwrap().topo.faces.len(),
            s.cache_stats(b)
        );
    }
}

/// The paths every edit and every frame go through (performance wave 1):
/// cold evaluation, one Connect, ten Connect count changes (the wheel), the
/// Statistics panel's per-frame reads and the view's bend arrows. The model
/// is `NT_PERF_STEP` (a STEP file whose largest body has a curved face:
/// Connect is timed on one) if set, else the `flange` reference model.
/// Run with `--release -- --ignored --nocapture perf_frame_and_edit_paths`.
#[test]
#[ignore = "timing; run with --release -- --ignored --nocapture"]
fn perf_frame_and_edit_paths() {
    use newtopo_core::eval::lines::Bend;
    use newtopo_kernel::occt::{CadFormat, HealSettings, OcctKernel};
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let path = match std::env::var_os("NT_PERF_STEP") {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            let p = dir.path().join("flange.step");
            newtopo_testmodels::write_model(newtopo_testmodels::model("flange").unwrap(), &p)
                .unwrap();
            p
        }
    };
    let k = Arc::new(OcctKernel::new());
    let file = k.import_file(&path, CadFormat::Step, 0.001).unwrap();
    let mut s = newtopo_core::Scene::new(k.clone());
    let mut bodies = Vec::new();
    for bb in file.bodies {
        let heal = k.heal(bb.body, HealSettings::default()).unwrap_or_default();
        bodies.push(s.add_kernel_body(bb.body, bb.attrs, heal, None).unwrap());
    }
    // The body with the most faces.
    let b = *bodies
        .iter()
        .max_by_key(|b| s.ctx(**b).unwrap().topo.faces.len())
        .unwrap();
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
    let t = Instant::now();
    let _ = s.output();
    let cold = t.elapsed();
    let patches = s.patches(b);
    // A face that takes both counts if there is one, else any curved face.
    let face = patches
        .iter()
        .find(|p| p.bend == Bend::Two)
        .or_else(|| patches.iter().find(|p| p.bend != Bend::Flat))
        .expect("NT_PERF_STEP: the largest body needs a curved face to time Connect on")
        .face;
    let connect = |a: u32, bb: u32| Op::Connect {
        patches: PatchSel {
            body: Some(b),
            faces: vec![face.0],
            ..Default::default()
        },
        a,
        b: bb,
        start_on_seam: false,
    };
    let t = Instant::now();
    s.apply(connect(8, 2)).unwrap();
    let _ = s.output();
    let one = t.elapsed();
    let mut wheel = Vec::new();
    for a in 3..13u32 {
        let t = Instant::now();
        let _ = s.apply(connect(a, 2));
        let _ = s.output();
        wheel.push(ms(t.elapsed()));
    }
    // One frame of the Statistics and History panels (all warm).
    let reps = 20;
    let t = Instant::now();
    for _ in 0..reps {
        std::hint::black_box(s.stats());
        std::hint::black_box(s.dormant_edits());
        std::hint::black_box(s.dormant_reasons());
    }
    let frame = t.elapsed() / reps;
    let t = Instant::now();
    for _ in 0..reps {
        std::hint::black_box(s.output());
    }
    let output = t.elapsed() / reps;
    let t = Instant::now();
    let issues = s.validate(b).len();
    let validate = t.elapsed();
    // The view's Connect arrows: bend info of every patch of every body.
    let t = Instant::now();
    let mut arrows = 0;
    for &body in &bodies {
        for p in s.patches(body) {
            arrows += usize::from(s.bend_info(&p.id).is_some());
        }
    }
    let bend = t.elapsed();
    let st = s.stats();
    println!(
        "perf {}: {} bodies, {} faces in the largest, {} patches; output {} faces, {} verts",
        path.file_name().unwrap().to_string_lossy(),
        bodies.len(),
        s.ctx(b).unwrap().topo.faces.len(),
        patches.len(),
        st.faces,
        st.verts,
    );
    println!(
        "  cold evaluation (output of every body): {:.1} ms",
        ms(cold)
    );
    println!(
        "  Connect A=8 B=2 applied + output:       {:.1} ms",
        ms(one)
    );
    println!(
        "  Connect x10 (A=3..12): total {:.1} ms, each {:?}",
        wheel.iter().sum::<f64>(),
        wheel
            .iter()
            .map(|x| (x * 10.0).round() / 10.0)
            .collect::<Vec<_>>()
    );
    println!(
        "  stats + dormant_edits + dormant_reasons (one panel frame): {:.3} ms",
        ms(frame)
    );
    println!("  output() warm: {:.3} ms", ms(output));
    println!(
        "  validate(largest) warm: {:.1} ms ({issues} issues)",
        ms(validate)
    );
    println!(
        "  bend_info for every patch: {:.1} ms ({arrows} arrows)",
        ms(bend)
    );
}

/// A single corrugated solid of revolution: 1,998 conical bands and two
/// planar caps. Time only the first evaluation, after import and indexing.
#[test]
#[ignore = "timing; run with --release -- --ignored --nocapture"]
fn perf_2000_face_rebuild() {
    use newtopo_kernel::occt::{CadFormat, OcctKernel};
    use newtopo_testmodels::{RefModel, node, write_model_brep};
    use std::sync::Arc;

    let model = RefModel {
        name: "corrugated_shaft",
        build: |b| {
            let mut profile = vec![(0.0, 0.0)];
            for i in 0..=1998 {
                profile.push((10.0 + f64::from(i % 2), f64::from(i)));
            }
            profile.push((0.0, 1998.0));
            let solid = b.revolve(&profile, (-1, -1))?;
            Ok(vec![node(
                "Shaft",
                -1,
                solid as i32,
                "",
                None,
                glam::DMat4::IDENTITY,
            )])
        },
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shaft.brep");
    write_model_brep(&model, &path).unwrap();
    let k = Arc::new(OcctKernel::new());
    let file = k.import_file(&path, CadFormat::Brep, 0.001).unwrap();
    assert_eq!(file.bodies.len(), 1);
    let bb = file.bodies.into_iter().next().unwrap();
    let mut scene = newtopo_core::Scene::new(k);
    let b = scene
        .add_kernel_body(bb.body, bb.attrs, Default::default(), None)
        .unwrap();
    assert_eq!(scene.ctx(b).unwrap().topo.faces.len(), 2000);
    let t = Instant::now();
    let mesh = scene.output_of(b).unwrap();
    println!(
        "2,000 CAD faces: cold evaluation {:?}, {} polygons, {} vertices",
        t.elapsed(),
        mesh.polygons.len(),
        mesh.vertices.len()
    );
    let face = scene
        .ctx(b)
        .unwrap()
        .topo
        .face_ids()
        .find(|&f| scene.ctx(b).unwrap().face(f).info.kind == newtopo_kernel::SurfaceKind::Cone)
        .unwrap();
    let t = Instant::now();
    scene
        .apply(Op::Connect {
            patches: PatchSel {
                body: Some(b),
                faces: vec![face.0],
                ..Default::default()
            },
            a: 8,
            b: 0,
            start_on_seam: false,
        })
        .unwrap();
    let _ = scene.output();
    println!(
        "2,000 CAD faces: one-band Connect A=8 + output {:?}",
        t.elapsed()
    );
}
