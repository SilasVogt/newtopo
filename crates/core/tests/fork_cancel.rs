//! Computing on a fork of the scene, and cancelling it (SPEC §5.12): the
//! original never changes, a kept fork has the result, and the kernel
//! bodies live as long as either scene.
mod common;
use glam::{DMat4, DVec3};
use newtopo_core::cancel;
use newtopo_core::ops::PatchSel;
use newtopo_core::{Op, Scene};
use newtopo_kernel::mock::{MockBody, MockKernel};
use newtopo_kernel::{BodyAttributes, HealReport};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn grid(f: u32, u: u32, v: u32) -> Op {
    Op::Grid {
        patches: PatchSel {
            faces: vec![f],
            ..Default::default()
        },
        u,
        v,
        start_on_seam: false,
        spacing: newtopo_core::doc::Spacing::ArcLength,
    }
}

#[test]
fn a_fork_changes_nothing_in_the_original() {
    let (mut s, b) = common::scene_with(MockBody::make_box(DVec3::splat(4.0)));
    s.apply(grid(0, 3, 3)).unwrap();
    let before = s.doc_arc();
    let faces_before = s.output_of(b).unwrap().polygons.len();
    let mut f = s.fork();
    f.apply(grid(1, 4, 4)).unwrap();
    assert!(f.output_of(b).unwrap().polygons.len() > faces_before);
    assert!(Arc::ptr_eq(&s.doc_arc(), &before), "same document");
    assert_eq!(s.output_of(b).unwrap().polygons.len(), faces_before);
    // The original's undo history is its own.
    while f.undo() {}
    assert!(!f.can_undo());
    assert!(s.can_undo());
    assert!(Arc::ptr_eq(&s.doc_arc(), &before));
    // A preview opened on the fork is not open on the original.
    f.begin_preview();
    assert!(!s.in_preview());
}

#[test]
fn kernel_bodies_live_while_any_fork_does() {
    let k = Arc::new(MockKernel::new());
    let mut s = Scene::new(k.clone());
    let body = MockBody::make_box(DVec3::splat(2.0));
    let attrs = BodyAttributes {
        name: "box".into(),
        transform: DMat4::IDENTITY,
        ..Default::default()
    };
    let b = s
        .add_body(&body.to_brep_bytes(), attrs, HealReport::default())
        .unwrap();
    assert_eq!(k.body_count(), 1);
    let mut f = s.fork();
    drop(s);
    assert_eq!(k.body_count(), 1, "the fork still uses the body");
    assert!(f.output_of(b).is_some(), "and can evaluate it");
    drop(f);
    assert_eq!(k.body_count(), 0, "unloaded with the last scene");
}

#[test]
fn a_cancelled_op_leaves_the_original_as_it_was() {
    let (mut s, b) = common::scene_with(MockBody::make_box(DVec3::splat(4.0)));
    s.apply(grid(0, 2, 2)).unwrap();
    let before = s.doc_arc();
    let out_before = s.output_of(b).unwrap().clone();
    let stats = s.cache_stats(b);
    // A run on a fork that is dropped (cancelled, superseded) does not
    // touch the original's warm caches: the fork has its own copy, so its
    // cache generations and evictions stay there.
    let mut warm = s.fork();
    warm.apply(grid(1, 6, 6)).unwrap();
    warm.undo();
    warm.output();
    drop(warm);
    assert_eq!(s.cache_stats(b), stats, "the original's cache as it was");
    let flag = Arc::new(AtomicBool::new(true));
    let mut f = s.fork();
    let r = cancel::run(flag, || f.apply(grid(1, 6, 6)));
    assert_eq!(r.err(), Some(cancel::Cancelled), "the evaluation stopped");
    drop(f);
    assert!(Arc::ptr_eq(&s.doc_arc(), &before));
    assert_eq!(*s.output_of(b).unwrap(), out_before);
    assert!(s.is_evaluated(), "no cache was touched");
    // The scene works on as before.
    s.apply(grid(1, 3, 3)).unwrap();
    assert!(s.undo());
    assert!(Arc::ptr_eq(&s.doc_arc(), &before));
}

#[test]
fn a_cancel_on_another_thread_stops_the_work() {
    let (s, b) = common::scene_with(MockBody::make_box(DVec3::splat(4.0)));
    let flag = Arc::new(AtomicBool::new(false));
    let mut f = s.fork();
    let f2 = flag.clone();
    let h = std::thread::spawn(move || {
        cancel::run(f2, || {
            // A computation that never ends, but checks.
            loop {
                f.apply(grid(1, 5, 5)).ok();
                f.undo();
                cancel::check();
            }
        })
    });
    flag.store(true, Ordering::Relaxed);
    let r: Result<(), cancel::Cancelled> = h.join().unwrap();
    assert_eq!(r, Err(cancel::Cancelled));
    let mut s = s;
    assert!(s.output_of(b).is_some());
}

#[test]
fn is_evaluated_follows_the_document() {
    let (mut s, b) = common::scene_with(MockBody::make_box(DVec3::splat(4.0)));
    s.output_of(b);
    assert!(s.is_evaluated());
    s.apply(grid(0, 2, 2)).unwrap();
    assert!(s.is_evaluated(), "apply evaluates for its gate");
    s.undo();
    assert!(!s.is_evaluated(), "undo swaps the document only");
    s.output();
    assert!(s.is_evaluated());
}

#[test]
fn reading_the_preview_base_keeps_the_preview_evaluated() {
    let (mut s, b) = common::scene_with(MockBody::make_box(DVec3::splat(4.0)));
    s.output_of(b);
    s.begin_preview();
    s.apply(grid(0, 3, 3)).unwrap();
    assert!(s.is_evaluated());
    let base = s.with_preview_base(|s| s.output_of(b).unwrap().polygons.len());
    assert!(base.is_some());
    assert!(
        s.is_evaluated(),
        "the previewed document's evaluation is still there"
    );
}
