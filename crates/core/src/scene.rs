//! The `Scene` facade: document + undo + kernel + evaluation cache. The app,
//! the CLI and tests all drive the core through this type.
//!
//! OWNER: engine. Signatures here are the contract the app and CLI build
//! against; keep them stable (add methods freely).
//!
//! * The document lives behind an `Arc`; every accepted op replaces it with
//!   a new snapshot and pushes the old one on the undo stack (depth 500,
//!   SPEC §4.7). [`Scene::begin_coalesce`] / [`Scene::end_coalesce`] merge a
//!   burst of ops (a wheel gesture) into one undo step.
//! * Per body the scene caches topology, display tessellation and CAD edge
//!   polylines ([`BodyCtx`]) and the last evaluation, keyed by a fingerprint
//!   of the document parts that affect the body (dirty tracking per body).

use crate::doc::{BodyEntry, Document, Layer, LayerId, PatchId, Rule};
use crate::eval::lines::{Bend, Patch, bend_class};
use crate::eval::{self, BodyCtx, BodyEval, Issue};
use crate::keys::{EdgeKey, RuleId, VertexKey};
use crate::mesh::{MeshStats, OutputMesh};
use crate::ops::{Op, OpOutcome, Refusal};
use anyhow::{Context, bail};
use glam::DVec3;
use newtopo_kernel::{
    BodyAttributes, BodyId, BodyTopology, CadKernel, FaceId, FaceMesh, HealReport,
};
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;

mod check;
mod ext;
mod meshmode;
pub use check::{MAX_RULE_COUNT, MAX_RULE_CROSSINGS};
pub(crate) use check::{near_range, norm};
pub use ext::{BendArrow, BendInfo, ReplaceReport};

/// Undo depth (SPEC §4.7).
pub const UNDO_DEPTH: usize = 500;

struct BodyCache {
    ctx: BodyCtx,
    edge_polylines: Vec<Vec<DVec3>>,
}

/// A scene owns the kernel bodies it loaded (or was handed through
/// [`Scene::add_kernel_body`]): the body is unloaded when the last scene
/// using it is dropped, so opening a new scene does not leak the old
/// model's native data. A scene and its forks ([`Scene::fork`]) share the
/// cache, so dropping a fork leaves the body loaded. Bodies of other
/// scenes sharing the kernel are untouched.
impl Drop for BodyCache {
    fn drop(&mut self) {
        self.ctx.kernel.unload(self.ctx.kbody);
    }
}

/// One body's evaluation for the document with fingerprint `fp`.
#[derive(Clone)]
struct EvalEntry {
    fp: u64,
    ev: Arc<BodyEval>,
    /// The validation issues of `ev` that block an op (all but fan
    /// fallbacks), each with its CAD face, once known. They travel with
    /// `ev`: a new evaluation is a new entry, so the list can't outlive the
    /// evaluation it describes.
    blocking: Option<Vec<BlockKey>>,
}

/// The fingerprints ([`Scene::fingerprint_of`]) of one document, per body.
/// Holding the document keeps its allocation alive, so a later document
/// can't get the same address and be mistaken for it; documents behind an
/// `Arc` are never changed in place (a change makes a new snapshot).
#[derive(Clone, Default)]
struct FpCache {
    doc: Option<Arc<Document>>,
    eval: HashMap<BodyId, u64>,
    cad: HashMap<BodyId, u64>,
}

/// Where an open preview started.
struct PreviewMark {
    doc: Arc<Document>,
    /// The whole undo stack (cheap: shared snapshots). Provisional ops may
    /// trim the live stack at the depth limit, so a length isn't enough.
    undo: Vec<Arc<Document>>,
    redo: Vec<Arc<Document>>,
}

pub struct Scene {
    pub kernel: Arc<dyn CadKernel>,
    doc: Arc<Document>,
    undo: Vec<Arc<Document>>,
    redo: Vec<Arc<Document>>,
    saved: Option<Arc<Document>>,
    /// Some(pushed) while coalescing: `pushed` says whether this gesture
    /// already pushed its undo snapshot.
    coalesce: Option<bool>,
    /// Open preview: changes are shown but not yet applied (see
    /// [`Scene::begin_preview`]).
    preview: Option<PreviewMark>,
    bodies: BTreeMap<BodyId, Arc<BodyCache>>,
    evals: BTreeMap<BodyId, EvalEntry>,
    /// Fingerprints of the current document (see [`Scene::fingerprint`]).
    fps: std::sync::Mutex<FpCache>,
    stashed: Option<(u64, BodyId, BodyEval)>,
    outputs: Vec<OutputMesh>,
    links: HashMap<BodyId, Arc<crate::link::LinkSets>>,
    mirrors: HashMap<(BodyId, crate::doc::Axis), Arc<crate::link::FaceMap>>,
    caches: std::sync::Mutex<HashMap<BodyId, eval::cache::EvalCache>>,
    /// Mesh mode: evaluated output baked into an `EditMesh`, per body,
    /// keyed by the body's evaluation fingerprint.
    baked: HashMap<BodyId, (u64, Arc<crate::meshedit::EditMesh>)>,
    /// Edited meshes converted to output, keyed by the mesh they came from.
    mesh_outputs: HashMap<BodyId, (Arc<crate::meshedit::EditMesh>, Arc<OutputMesh>)>,
    /// The document right after the last `set_meshes`/`amend_meshes`.
    amend_mark: Option<Arc<Document>>,
}

/// A body as returned to the UI for drawing the CAD model.
pub struct BodyView<'a> {
    pub entry: &'a BodyEntry,
    pub topology: &'a BodyTopology,
    /// Display tessellation per face (index = FaceId).
    pub face_meshes: &'a [FaceMesh],
    /// Polyline per CAD edge (index = EdgeId), body coordinates.
    pub edge_polylines: &'a [Vec<glam::DVec3>],
}

/// A patch as shown to the UI (SPEC §4.2, §6.2).
#[derive(Clone, Debug, PartialEq)]
pub struct PatchInfo {
    pub id: PatchId,
    pub face: FaceId,
    pub bend: Bend,
    /// Approximate area (model units²).
    pub area: f64,
    /// The spread rule owning this patch, if any.
    pub spread_rule: Option<RuleId>,
    /// No outer boundary: implicit grid / count clamp apply.
    pub closed: bool,
    pub wraps: [bool; 2],
}

impl Scene {
    pub fn new(kernel: Arc<dyn CadKernel>) -> Self {
        Scene {
            kernel,
            doc: Arc::new(Document::default()),
            undo: vec![],
            redo: vec![],
            saved: None,
            coalesce: None,
            preview: None,
            bodies: BTreeMap::new(),
            evals: BTreeMap::new(),
            fps: std::sync::Mutex::new(FpCache::default()),
            stashed: None,
            outputs: vec![],
            links: HashMap::new(),
            mirrors: HashMap::new(),
            caches: std::sync::Mutex::new(HashMap::new()),
            baked: HashMap::new(),
            mesh_outputs: HashMap::new(),
            amend_mark: None,
        }
    }

    pub fn doc(&self) -> &Document {
        &self.doc
    }

    /// A copy of the scene to compute on elsewhere (a worker thread), for
    /// the price of a few reference counts: the document and its undo
    /// history are shared snapshots, the per-body kernel data, evaluations,
    /// link sets and baked meshes are shared, and the evaluation caches are
    /// copied (their entries are shared). Changing the fork never changes
    /// this scene; keep the fork to accept what it did, or drop it to throw
    /// that away (cancel). Both use the same kernel bodies, which stay
    /// loaded while either scene exists.
    pub fn fork(&self) -> Scene {
        Scene {
            kernel: self.kernel.clone(),
            doc: self.doc.clone(),
            undo: self.undo.clone(),
            redo: self.redo.clone(),
            saved: self.saved.clone(),
            coalesce: self.coalesce,
            preview: self.preview.as_ref().map(|m| PreviewMark {
                doc: m.doc.clone(),
                undo: m.undo.clone(),
                redo: m.redo.clone(),
            }),
            bodies: self.bodies.clone(),
            evals: self.evals.clone(),
            // Same document, so the same fingerprints; the fork fills its
            // own copy from here on.
            fps: std::sync::Mutex::new(self.fps_lock().clone()),
            stashed: None,
            outputs: vec![],
            links: self.links.clone(),
            mirrors: self.mirrors.clone(),
            caches: std::sync::Mutex::new(self.caches_lock().clone()),
            baked: self.baked.clone(),
            mesh_outputs: self.mesh_outputs.clone(),
            amend_mark: self.amend_mark.clone(),
        }
    }

    /// Every body is evaluated for the current document, so the readers
    /// built on evaluation ([`Scene::output`], [`Scene::eval`],
    /// [`Scene::patches`], [`Scene::stats`], [`Scene::dormant_edits`])
    /// compute nothing. Bodies with mesh edits count too: `output` shows
    /// their edited mesh, but `eval` and the dormant-edit readers still
    /// evaluate them.
    pub fn is_evaluated(&self) -> bool {
        self.doc.bodies.iter().all(|b| {
            !self.bodies.contains_key(&b.id)
                || self
                    .evals
                    .get(&b.id)
                    .is_some_and(|e| e.fp == self.fingerprint(b.id))
        })
    }

    /// The shared document snapshot (cheap clone).
    pub fn doc_arc(&self) -> Arc<Document> {
        self.doc.clone()
    }

    /// Add a body from B-rep bytes (from the import helper or a `.ntopo`).
    /// Not an undo step: Undo never unloads an imported body.
    pub fn add_body(
        &mut self,
        brep: &[u8],
        attrs: BodyAttributes,
        heal: HealReport,
    ) -> anyhow::Result<BodyId> {
        let kbody = self
            .kernel
            .load_brep(brep)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let r = self.add_kernel_body(kbody, attrs, heal, None);
        if r.is_err() && !self.bodies.contains_key(&kbody) {
            self.kernel.unload(kbody);
        }
        r
    }

    /// Add a body already loaded into the kernel (tests, import helper
    /// in-process). Not an undo step. On success the scene owns the kernel
    /// body and unloads it when dropped; on failure the caller still owns
    /// it.
    pub fn add_kernel_body(
        &mut self,
        kbody: BodyId,
        attrs: BodyAttributes,
        heal: HealReport,
        source_sha256: Option<String>,
    ) -> anyhow::Result<BodyId> {
        let ctx = BodyCtx::build(self.kernel.clone(), kbody).map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut doc = (*self.doc).clone();
        // The body is added to every stored snapshot too, so an id handed
        // out here (a new layer) must be free in all of them, not only in
        // the current document: after an undo, redo snapshots hold ids the
        // current counter would hand out again.
        doc.next_id = self
            .snapshots()
            .map(|s| s.next_id)
            .fold(doc.next_id, u32::max);
        // Document body ids equal kernel body ids (the app queries the
        // kernel with them).
        let id = kbody;
        if doc.body(id).is_some() {
            bail!("body id {id} is already in the scene");
        }
        // The body goes into every stored snapshot, in the document's unit.
        // A snapshot that holds objects in another unit (only possible
        // after `set_document` swapped in a document without them) can't
        // take it: its objects would change size.
        if self
            .snapshots()
            .any(|s| !s.bodies.is_empty() && s.settings.units != doc.settings.units)
        {
            bail!(
                "the undo history holds objects in another unit than the scene's {}",
                doc.settings.units
            );
        }
        let layer = match &attrs.layer {
            Some(name) => match doc.layers.iter().find(|l| &l.name == name) {
                Some(l) => l.id,
                None => {
                    let lid = LayerId(doc.fresh_id());
                    doc.layers.push(Layer {
                        id: lid,
                        name: name.clone(),
                        visible: true,
                        locked: false,
                    });
                    lid
                }
            },
            None => doc.active_layer,
        };
        doc.bodies.push(BodyEntry {
            id,
            name: if attrs.name.is_empty() {
                format!("Body {}", id.0)
            } else {
                attrs.name.clone()
            },
            layer,
            color: attrs.color,
            transform: attrs.transform,
            visible: true,
            locked: false,
            heal,
            source_sha256,
        });
        let edge_polylines = ctx.topo.edge_ids().map(|e| ctx.edge_polyline(e)).collect();
        self.bodies.insert(
            id,
            Arc::new(BodyCache {
                ctx,
                edge_polylines,
            }),
        );
        // Fingerprints depend on the body's CAD data too.
        self.clear_fingerprints();
        // An import is not an undo step (SPEC §4.7): the new body is added to
        // every stored snapshot too, so Undo and Redo never unload it.
        let entry = doc.bodies.last().cloned();
        let layer_rec = doc.layers.iter().find(|l| l.id == layer).cloned();
        let next_id = doc.next_id;
        let units = doc.settings.units.clone();
        self.coalesce = None;
        self.doc = Arc::new(doc);
        if let (Some(entry), Some(layer_rec)) = (entry, layer_rec) {
            let mark = self.preview.iter_mut().flat_map(|m| {
                std::iter::once(&mut m.doc)
                    .chain(m.undo.iter_mut())
                    .chain(m.redo.iter_mut())
            });
            for snap in self.undo.iter_mut().chain(self.redo.iter_mut()).chain(mark) {
                adopt_body(Arc::make_mut(snap), &entry, &layer_rec, next_id, &units);
            }
        }
        Ok(id)
    }

    /// The lowest id an op may hand out while a preview is open: above every
    /// id in the history the preview set aside. That history comes back if
    /// the preview is cancelled, and an import during the preview adds its
    /// body to it (matching layers by id), so an id taken from it by a
    /// provisional op would name two different things.
    pub(crate) fn preview_id_floor(&self) -> u32 {
        self.preview.as_ref().map_or(0, |m| {
            std::iter::once(&m.doc)
                .chain(&m.undo)
                .chain(&m.redo)
                .map(|d| d.next_id)
                .max()
                .unwrap_or(0)
        })
    }

    /// Every stored snapshot: undo, redo and those of an open preview.
    fn snapshots(&self) -> impl Iterator<Item = &Arc<Document>> {
        let mark = self.preview.iter().flat_map(|m| {
            std::iter::once(&m.doc)
                .chain(m.undo.iter())
                .chain(m.redo.iter())
        });
        self.undo.iter().chain(self.redo.iter()).chain(mark)
    }

    pub fn body_view(&self, body: BodyId) -> Option<BodyView<'_>> {
        let entry = self.doc.body(body)?;
        let c = self.bodies.get(&body)?;
        Some(BodyView {
            entry,
            topology: &c.ctx.topo,
            face_meshes: &c.ctx.face_meshes,
            edge_polylines: &c.edge_polylines,
        })
    }

    /// Static evaluation context of a body.
    pub fn ctx(&self, body: BodyId) -> Option<&BodyCtx> {
        self.bodies.get(&body).map(|c| &c.ctx)
    }

    fn commit(&mut self, doc: Document) {
        let old = std::mem::replace(&mut self.doc, Arc::new(doc));
        match self.coalesce {
            Some(true) => {}
            Some(false) => {
                self.undo.push(old);
                self.coalesce = Some(true);
            }
            None => self.undo.push(old),
        }
        if self.undo.len() > UNDO_DEPTH {
            let n = self.undo.len() - UNDO_DEPTH;
            self.undo.drain(0..n);
        }
        self.redo.clear();
    }

    /// Apply one op as one undo step. On refusal nothing changes. Every op
    /// that changes a body's evaluation is refused if the output would gain
    /// validation problems (SPEC §11: either the output validates or the op
    /// is refused with a reason).
    pub fn apply(&mut self, op: Op) -> Result<OpOutcome, Refusal> {
        let (doc, outcome) = self.run_op(&op)?;
        self.check_mesh_locks(&doc)?;
        self.gate_and_commit(doc)?;
        Ok(outcome)
    }

    /// Apply an op without the validation gate (debugging, scripts that
    /// want to inspect an invalid result). Still one undo step.
    pub fn apply_unchecked(&mut self, op: Op) -> Result<OpOutcome, Refusal> {
        let (doc, outcome) = self.run_op(&op)?;
        self.check_mesh_locks(&doc)?;
        if doc != *self.doc {
            self.commit(doc);
        }
        Ok(outcome)
    }

    /// Apply several ops as one undo step, all or nothing (the result of the
    /// whole batch must validate).
    pub fn apply_all(&mut self, ops: Vec<Op>) -> Result<Vec<OpOutcome>, Refusal> {
        let (fin, outs) = self.with_scratch_doc(|s| {
            let mut outs = Vec::with_capacity(ops.len());
            for op in &ops {
                let (d, o) = s.run_op(op)?;
                s.doc = Arc::new(d);
                outs.push(o);
            }
            Ok(((*s.doc).clone(), outs))
        })?;
        self.check_mesh_locks(&fin)?;
        self.gate_and_commit(fin)?;
        Ok(outs)
    }

    /// Run `f`, which may put intermediate documents in `self.doc`. The
    /// document it started with is back when this returns, also if `f`
    /// panics (callers catch panics and keep using the scene).
    fn with_scratch_doc<R>(&mut self, f: impl FnOnce(&mut Scene) -> R) -> R {
        let orig = self.doc.clone();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.doc = orig;
        self.stashed = None;
        match r {
            Ok(r) => r,
            Err(e) => std::panic::resume_unwind(e),
        }
    }

    /// Validation gate shared by [`Scene::apply`] and [`Scene::apply_all`].
    fn gate_and_commit(&mut self, doc: Document) -> Result<(), Refusal> {
        if doc == *self.doc {
            return Ok(());
        }
        // Bodies with mesh edits export their edited mesh, not the
        // evaluation, so only the others are gated.
        let ids: Vec<BodyId> = doc
            .bodies
            .iter()
            .map(|b| b.id)
            .filter(|b| self.bodies.contains_key(b) && !doc.meshes.contains_key(b))
            .collect();
        let mut fresh: Vec<(BodyId, u64, BodyEval, Vec<BlockKey>)> = Vec::new();
        let mut fps: Vec<(BodyId, u64)> = Vec::new();
        for b in ids {
            crate::cancel::check();
            let fp_new = self.fingerprint_of(&doc, b);
            fps.push((b, fp_new));
            if self.evals.get(&b).is_some_and(|e| e.fp == fp_new) {
                continue;
            }
            let before = self.blocking_issues(b);
            let ev = match self
                .stashed
                .take()
                .filter(|(f, bb, _)| *f == fp_new && *bb == b)
            {
                Some((_, _, ev)) => ev,
                None => match self.eval_doc(&doc, b) {
                    Some(e) => e,
                    None => continue,
                },
            };
            let issues: Vec<Issue> = eval::validate_body(&self.bodies[&b].ctx, &ev)
                .into_iter()
                .filter(|i| i.kind != eval::IssueKind::FanFallback)
                .collect();
            if issues.len() > before.len() {
                let added = first_added(&issues, &ev.mesh, before);
                return Err(Refusal::new(format!(
                    "can't do that: {}",
                    self.added_reason(&doc, b, &ev.mesh, added)
                )));
            }
            let blocking = block_keys(&issues, Some(&ev.mesh));
            fresh.push((b, fp_new, ev, blocking));
        }
        self.commit(doc);
        // The fingerprints just computed are those of the committed
        // document (`commit` moved it into `self.doc` unchanged).
        self.seed_fingerprints(fps);
        for (b, fp, ev, blocking) in fresh {
            self.evals.insert(
                b,
                EvalEntry {
                    fp,
                    ev: Arc::new(ev),
                    blocking: Some(blocking),
                },
            );
        }
        Ok(())
    }

    /// Blocking issues of a body's current output (all but fan
    /// fallbacks), each with its CAD face: what [`Scene::validate`] would
    /// find, read from the evaluation's entry once it was listed (by the
    /// gate that accepted it, or by an earlier call).
    fn blocking_issues(&mut self, b: BodyId) -> Vec<BlockKey> {
        if self.has_mesh_edits(b) {
            // Mesh issues name no polygon, so they have no CAD face; don't
            // evaluate the CAD stage of a mesh-edited body for them.
            return block_keys(&self.mesh_issues(b), None);
        }
        if self.eval(b).is_none() {
            return vec![];
        }
        let e = &self.evals[&b];
        let ctx = &self.bodies[&b].ctx;
        if let Some(k) = &e.blocking {
            debug_assert_eq!(
                *k,
                block_keys(&eval::validate_body(ctx, &e.ev), Some(&e.ev.mesh)),
                "stale blocking issues"
            );
            return k.clone();
        }
        let k = block_keys(&eval::validate_body(ctx, &e.ev), Some(&e.ev.mesh));
        if let Some(e) = self.evals.get_mut(&b) {
            e.blocking = Some(k.clone());
        }
        k
    }

    /// How many validation issues of the body's current output block an op.
    #[cfg(test)]
    fn blocking_count(&mut self, b: BodyId) -> usize {
        self.blocking_issues(b).len()
    }

    /// Toast text for an issue an op would add. If the op puts spread lines
    /// on a face and a polygon folds, it says what helps: segments on the
    /// curved edge they bulge past, or another count.
    fn added_reason(
        &self,
        doc: &Document,
        b: BodyId,
        mesh: &OutputMesh,
        issue: &Issue,
    ) -> &'static str {
        let ctx = &self.bodies[&b].ctx;
        let faces = new_line_faces(&self.doc.rules, &doc.rules, |r| eval::rule_faces(r, b, ctx));
        if issue.kind == eval::IssueKind::Flipped
            && !faces.is_empty()
            && let Some(f) = issue_face(mesh, issue)
        {
            return if faces.contains(&f) {
                "a polygon would fold over with this many lines; try another count"
            } else {
                "a neighbouring face would fold over: its curved edge has too few \
                 segments. Add lines to the faces along that edge first"
            };
        }
        issue_reason(issue)
    }

    /// Keep an evaluation computed for a candidate document (saves the
    /// second evaluation in `apply`).
    pub(crate) fn stash_eval(&mut self, doc: &Document, body: BodyId, ev: BodyEval) {
        let fp = self.fingerprint_of(doc, body);
        self.stashed = Some((fp, body, ev));
    }

    /// Start merging subsequent ops into one undo step (a wheel gesture).
    pub fn begin_coalesce(&mut self) {
        if self.coalesce.is_none() {
            self.coalesce = Some(false);
        }
    }

    /// End the current coalesced gesture (call once the wheel has been idle
    /// for 400 ms, SPEC §4.7).
    pub fn end_coalesce(&mut self) {
        self.coalesce = None;
    }

    /// Apply an op as part of the current gesture (starts one if needed).
    pub fn apply_coalesced(&mut self, op: Op) -> Result<OpOutcome, Refusal> {
        self.begin_coalesce();
        self.apply(op)
    }

    /// Start a preview: the ops that follow change the scene as usual, but
    /// stay provisional until [`Scene::commit_preview`] turns them into one
    /// undo step or [`Scene::cancel_preview`] puts everything back. Does
    /// nothing if a preview is already open.
    pub fn begin_preview(&mut self) {
        if self.preview.is_none() {
            self.coalesce = None;
            // A mesh edit from before the preview is not amended inside it
            // (the amendment would become a step of its own on commit).
            self.amend_mark = None;
            self.preview = Some(PreviewMark {
                doc: self.doc.clone(),
                undo: self.undo.clone(),
                redo: self.redo.clone(),
            });
        }
    }

    pub fn in_preview(&self) -> bool {
        self.preview.is_some()
    }

    /// A preview is open but nothing has changed in it.
    pub fn preview_is_empty(&self) -> bool {
        self.preview.as_ref().is_some_and(|m| *m.doc == *self.doc)
    }

    /// The document as it was when the preview started.
    pub fn preview_base(&self) -> Option<&Document> {
        self.preview.as_ref().map(|m| m.doc.as_ref())
    }

    /// [`Scene::preview_base`], shared (cheap). It is the same snapshot for
    /// the whole preview unless an import adds its body to it.
    pub fn preview_base_arc(&self) -> Option<Arc<Document>> {
        self.preview.as_ref().map(|m| m.doc.clone())
    }

    /// Run `f` on the scene as it was before the preview (read-only use:
    /// views, stats), then return to the previewed state. `None` without a
    /// preview.
    pub fn with_preview_base<R>(&mut self, f: impl FnOnce(&mut Scene) -> R) -> Option<R> {
        let mark = self.preview.take()?;
        let current = std::mem::replace(&mut self.doc, mark.doc.clone());
        let coalesce = self.coalesce.take();
        // The previewed document's evaluations stay: `f` evaluating the
        // base would otherwise leave the scene to evaluate the preview
        // again on its next read (the evaluation caches keep the work).
        let evals = self.evals.clone();
        // Likewise the fingerprints (they name the document they are for).
        let fps = self.fps_lock().clone();
        // Put the preview back even if `f` panics (callers catch panics).
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.doc = current;
        self.coalesce = coalesce;
        self.preview = Some(mark);
        self.evals = evals;
        *self.fps_lock() = fps;
        self.stashed = None;
        match r {
            Ok(r) => Some(r),
            Err(e) => std::panic::resume_unwind(e),
        }
    }

    /// Keep the previewed changes as one undo step.
    pub fn commit_preview(&mut self) {
        let Some(m) = self.preview.take() else {
            return;
        };
        self.coalesce = None;
        // The preview is one step now: a mesh edit made in it can no
        // longer be amended on its own (that would rewrite the whole step,
        // or, if nothing changed, the step before the preview).
        self.amend_mark = None;
        self.undo = m.undo;
        if *m.doc != *self.doc {
            self.undo.push(m.doc);
            if self.undo.len() > UNDO_DEPTH {
                let n = self.undo.len() - UNDO_DEPTH;
                self.undo.drain(0..n);
            }
        } else {
            // Nothing changed after all: keep the redo history too.
            self.redo = m.redo;
        }
    }

    /// Drop the previewed changes: document, undo and redo are as before.
    pub fn cancel_preview(&mut self) {
        let Some(m) = self.preview.take() else {
            return;
        };
        self.coalesce = None;
        self.amend_mark = None;
        self.doc = m.doc;
        self.undo = m.undo;
        self.redo = m.redo;
    }

    pub fn undo(&mut self) -> bool {
        // Undo while previewing discards the preview.
        if self.preview.is_some() {
            self.cancel_preview();
            return true;
        }
        self.coalesce = None;
        match self.undo.pop() {
            Some(d) => {
                let cur = std::mem::replace(&mut self.doc, d);
                self.redo.push(cur);
                true
            }
            None => false,
        }
    }
    pub fn redo(&mut self) -> bool {
        if self.preview.is_some() {
            return false;
        }
        self.coalesce = None;
        match self.redo.pop() {
            Some(d) => {
                let cur = std::mem::replace(&mut self.doc, d);
                self.undo.push(cur);
                true
            }
            None => false,
        }
    }
    pub fn can_undo(&self) -> bool {
        self.preview.is_some() || !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        self.preview.is_none() && !self.redo.is_empty()
    }
    /// True if the document changed since the last save/load.
    pub fn is_modified(&self) -> bool {
        match &self.saved {
            Some(s) => !Arc::ptr_eq(s, &self.doc) && **s != *self.doc,
            None => self.can_undo() || !self.doc.bodies.is_empty(),
        }
    }

    /// [`Scene::fingerprint_of`] the current document, computed once per
    /// document and body.
    fn fingerprint(&self, body: BodyId) -> u64 {
        if !self.bodies.contains_key(&body) {
            return 0;
        }
        let mut c = self.fps_for_doc();
        if let Some(&f) = c.eval.get(&body) {
            debug_assert_eq!(f, self.fingerprint_of(&self.doc, body), "stale fingerprint");
            return f;
        }
        let f = self.fingerprint_of(&self.doc, body);
        c.eval.insert(body, f);
        f
    }

    /// The fingerprint cache, emptied first if it was for another document.
    fn fps_for_doc(&self) -> std::sync::MutexGuard<'_, FpCache> {
        let mut c = self.fps_lock();
        if !c.doc.as_ref().is_some_and(|d| Arc::ptr_eq(d, &self.doc)) {
            *c = FpCache {
                doc: Some(self.doc.clone()),
                ..Default::default()
            };
        }
        c
    }

    /// Fingerprints computed for the document that is now current.
    fn seed_fingerprints(&self, fps: Vec<(BodyId, u64)>) {
        let mut c = self.fps_for_doc();
        for (b, f) in fps {
            debug_assert_eq!(f, self.fingerprint_of(&self.doc, b));
            c.eval.insert(b, f);
        }
    }

    /// Forget every fingerprint (a body's CAD data was added).
    fn clear_fingerprints(&self) {
        *self.fps_lock() = FpCache::default();
    }

    /// A panic while computing a fingerprint leaves the lock poisoned and
    /// maybe an entry missing, never a wrong one: carry on with it emptied.
    fn fps_lock(&self) -> std::sync::MutexGuard<'_, FpCache> {
        self.fps.lock().unwrap_or_else(|poisoned| {
            let mut g = poisoned.into_inner();
            *g = FpCache::default();
            self.fps.clear_poison();
            g
        })
    }

    fn fingerprint_of(&self, d: &Document, body: BodyId) -> u64 {
        let Some(c) = self.bodies.get(&body) else {
            return 0;
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let rules: Vec<&crate::doc::RuleEntry> = d
            .rules
            .iter()
            .filter(|r| !eval::rule_faces(&r.rule, body, &c.ctx).is_empty())
            .collect();
        let splits: Vec<&crate::doc::SplitLine> =
            d.split_lines.iter().filter(|s| s.body == body).collect();
        let edits: Vec<&crate::doc::EditEntry> =
            d.edits.iter().filter(|e| e.edit.body() == body).collect();
        let phases: Vec<_> = d
            .phase_overrides
            .iter()
            .filter(|(k, _)| matches!(k, crate::doc::PhaseTarget::Face(b, _) | crate::doc::PhaseTarget::Edge(b, _) if *b == body))
            .collect();
        serde_json::to_string(&(
            rules,
            splits,
            edits,
            phases,
            d.settings.autofill,
            d.settings.sharp_angle_deg,
            d.settings.min_closed_segments,
        ))
        .unwrap_or_default()
        .hash(&mut h);
        h.finish()
    }

    /// The evaluation caches. An evaluation that panicked leaves the lock
    /// poisoned and its cache possibly half written; drop the caches and
    /// carry on, so one failed operation does not break every later one.
    fn caches_lock(&self) -> std::sync::MutexGuard<'_, HashMap<BodyId, eval::cache::EvalCache>> {
        self.caches.lock().unwrap_or_else(|poisoned| {
            let mut g = poisoned.into_inner();
            g.clear();
            self.caches.clear_poison();
            g
        })
    }

    /// Evaluate one body (cached).
    pub fn eval(&mut self, body: BodyId) -> Option<&BodyEval> {
        let fp = self.fingerprint(body);
        let fresh = self.evals.get(&body).is_some_and(|e| e.fp == fp);
        if !fresh {
            let c = self.bodies.get(&body)?;
            let mut caches = self.caches_lock();
            let cache = caches.entry(body).or_default();
            let ev = eval::evaluate_with(&c.ctx, &self.doc, body, cache);
            drop(caches);
            self.evals.insert(
                body,
                EvalEntry {
                    fp,
                    ev: Arc::new(ev),
                    blocking: None,
                },
            );
        }
        self.evals.get(&body).map(|e| &*e.ev)
    }

    /// Evaluate a body for a candidate document (no caching).
    pub(crate) fn eval_doc(&mut self, doc: &Document, body: BodyId) -> Option<BodyEval> {
        let c = self.bodies.get(&body)?;
        let mut caches = self.caches_lock();
        let cache = caches.entry(body).or_default();
        Some(eval::evaluate_with(&c.ctx, doc, body, cache))
    }

    /// Patches of a body for a document (stage 1 only, cached).
    pub(crate) fn patches_cached(
        &self,
        doc: &Document,
        body: BodyId,
    ) -> Vec<crate::eval::lines::Patch> {
        let Some(c) = self.bodies.get(&body) else {
            return vec![];
        };
        let mut caches = self.caches_lock();
        let cache = caches.entry(body).or_default();
        eval::body_patches_with(&c.ctx, doc, body, cache)
    }

    /// Cache hits / misses of the last evaluation of a body, per level
    /// (face patches, face arrangement, region bridging+fill).
    pub fn cache_stats(&self, body: BodyId) -> Option<[(usize, usize); 3]> {
        self.caches_lock().get(&body).map(|c| c.last)
    }

    /// Output for every body, as shown, counted and exported: a body's
    /// edited mesh if it has mesh edits (SPEC §9.5), otherwise its
    /// evaluated output (lazy; only dirty bodies re-evaluate).
    pub fn output(&mut self) -> &[OutputMesh] {
        self.outputs = self.output_vec();
        &self.outputs
    }

    /// [`Scene::output`] as a vector of its own (one copy of the meshes).
    pub fn output_vec(&mut self) -> Vec<OutputMesh> {
        let mut out = Vec::with_capacity(self.doc.bodies.len());
        self.each_output(|m| out.push(m.clone()));
        out
    }

    /// Evaluate what [`Scene::output`] shows, without copying it (a
    /// computation ends with this, so the view built after it evaluates
    /// nothing).
    pub fn prepare_output(&mut self) {
        self.each_output(|_| {});
    }

    /// Visit the output of every body, in document order, as
    /// [`Scene::output`] lists it.
    fn each_output(&mut self, mut f: impl FnMut(&OutputMesh)) {
        let ids: Vec<BodyId> = self.doc.bodies.iter().map(|b| b.id).collect();
        for id in ids {
            if let Some(m) = self.mesh_output_shared(id) {
                f(&m);
            } else if let Some(ev) = self.eval(id) {
                f(&ev.mesh);
            }
        }
    }

    /// Evaluated (CAD-stage) output of one body, which the CAD tools work
    /// on. For a body with mesh edits this is not what it exports; see
    /// [`Scene::effective_output_of`].
    pub fn output_of(&mut self, body: BodyId) -> Option<&OutputMesh> {
        self.eval(body).map(|e| &e.mesh)
    }

    /// Totals of [`Scene::output`], read in place.
    pub fn stats(&mut self) -> MeshStats {
        let mut s = MeshStats::default();
        self.each_output(|m| s += m.stats());
        s
    }

    /// Edits whose keys no longer exist (SPEC §4.5), by edit id.
    pub fn dormant_edits(&mut self) -> Vec<u32> {
        let ids: Vec<BodyId> = self.doc.bodies.iter().map(|b| b.id).collect();
        let mut out = Vec::new();
        for id in ids {
            if let Some(ev) = self.eval(id) {
                out.extend(ev.dormant.iter().copied());
            }
        }
        out.sort();
        out
    }

    /// Dormant edits with the reason each one doesn't apply.
    pub fn dormant_reasons(&mut self) -> Vec<(u32, String)> {
        let ids: Vec<BodyId> = self.doc.bodies.iter().map(|b| b.id).collect();
        let mut out = Vec::new();
        for id in ids {
            if let Some(ev) = self.eval(id) {
                out.extend(ev.dormant_reasons.iter().cloned());
            }
        }
        out
    }

    /// Validation issues of a body's output (SPEC §4.6 step 8).
    /// For a body with mesh edits, the problems of its edited mesh.
    pub fn validate(&mut self, body: BodyId) -> Vec<Issue> {
        if self.has_mesh_edits(body) {
            return self.mesh_issues(body);
        }
        if self.eval(body).is_none() {
            return vec![];
        }
        eval::validate_body(&self.bodies[&body].ctx, &self.evals[&body].ev)
    }

    /// Validation issues of every body, excluding informational ones.
    pub fn validate_all(&mut self) -> Vec<(BodyId, Issue)> {
        let ids: Vec<BodyId> = self.doc.bodies.iter().map(|b| b.id).collect();
        let mut out = Vec::new();
        for id in ids {
            for i in self.validate(id) {
                if i.kind != eval::IssueKind::FanFallback {
                    out.push((id, i));
                }
            }
        }
        out
    }

    /// Patches of a body with bend class and owning spread rule.
    pub fn patches(&mut self, body: BodyId) -> Vec<PatchInfo> {
        if self.eval(body).is_none() {
            return vec![];
        }
        let ev = &self.evals[&body].ev;
        let c = &self.bodies[&body];
        // Once per face: freeform faces sample the surface.
        let mut bends: HashMap<FaceId, Bend> = HashMap::new();
        ev.patches
            .iter()
            .map(|p| PatchInfo {
                id: p.id,
                face: p.face,
                bend: *bends
                    .entry(p.face)
                    .or_insert_with(|| bend_class(&c.ctx, c.ctx.face(p.face))),
                area: p.area,
                spread_rule: self.rule_on_patch(&p.id),
                closed: p.closed_patch(c.ctx.face(p.face)),
                wraps: p.wraps,
            })
            .collect()
    }

    /// Raw patch records (with UV extents) of a body.
    pub fn patch_records(&mut self, body: BodyId) -> Vec<Patch> {
        self.eval(body)
            .map(|e| e.patches.clone())
            .unwrap_or_default()
    }

    /// The spread rule that owns a patch (SPEC §4.3).
    pub fn rule_on_patch(&self, p: &PatchId) -> Option<RuleId> {
        self.doc
            .rules
            .iter()
            .find(|r| rule_owns(&r.rule, p))
            .map(|r| r.id)
    }

    /// Nearest output vertex of a body to a point (body coordinates).
    pub fn nearest_output_vertex(&mut self, body: BodyId, p: DVec3) -> Option<(u32, VertexKey)> {
        let m = self.output_of(body)?;
        m.vertices
            .iter()
            .enumerate()
            .min_by(|a, b| {
                (a.1.position - p)
                    .length()
                    .total_cmp(&(b.1.position - p).length())
            })
            .map(|(i, v)| (i as u32, v.key.clone()))
    }

    /// Nearest output edge (index into `OutputMesh::edges`, and its key).
    pub fn nearest_output_edge(
        &mut self,
        body: BodyId,
        p: DVec3,
    ) -> Option<(usize, Option<EdgeKey>)> {
        let m = self.output_of(body)?;
        let mut best: Option<(f64, usize)> = None;
        for (i, e) in m.edges.iter().enumerate() {
            for w in e.path.windows(2) {
                let (a, b) = (w[0], w[1]);
                let ab = b - a;
                let t = if ab.length_squared() > 0.0 {
                    ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let d = (a + ab * t - p).length();
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, i));
                }
            }
        }
        best.map(|(_, i)| (i, m.edges[i].key.clone()))
    }

    /// Save as `.ntopo` (SPEC §8.2): zip with `scene.json`,
    /// `cad/<body>.bbrep` and `cad/source.sha256`.
    pub fn save(&mut self, path: &Path) -> anyhow::Result<()> {
        self.write_ntopo(path)?;
        self.saved = Some(self.doc.clone());
        Ok(())
    }

    /// Write a copy (autosave): like [`Scene::save`] but the modified marker
    /// stays as it is.
    pub fn save_copy(&mut self, path: &Path) -> anyhow::Result<()> {
        self.write_ntopo(path)
    }

    /// Write the archive to a temporary sibling of `path`, sync it, then
    /// rename it over `path`, so a failed save never destroys the previous
    /// file. `persist` replaces an existing destination on every platform
    /// (`rename(2)` on Unix, `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` on
    /// Windows). The temporary file is removed if anything fails.
    fn write_ntopo(&self, path: &Path) -> anyhow::Result<()> {
        let dir = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d,
            _ => Path::new("."),
        };
        let name = path
            .file_name()
            .with_context(|| format!("{} is not a file path", path.display()))?;
        let mut prefix = std::ffi::OsString::from(".");
        prefix.push(name);
        prefix.push(".");
        let mut builder = tempfile::Builder::new();
        builder.prefix(&prefix).suffix(".tmp");
        // Temp files default to 0600; a saved scene should get the usual
        // permissions: the existing file's mode when replacing it, otherwise
        // 0666 filtered by the process umask (like `File::create`).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o7777)
                .unwrap_or(0o666);
            builder.permissions(std::fs::Permissions::from_mode(mode));
        }
        let tmp = builder
            .tempfile_in(dir)
            .with_context(|| format!("create a temporary file in {}", dir.display()))?;
        let file = self.write_zip(tmp.reopen()?)?;
        file.sync_all()
            .with_context(|| format!("sync {}", tmp.path().display()))?;
        drop(file);
        tmp.persist(path)
            .map_err(|e| e.error)
            .with_context(|| format!("replace {}", path.display()))?;
        #[cfg(unix)]
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    }

    fn write_zip(&self, file: std::fs::File) -> anyhow::Result<std::fs::File> {
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("scene.json", opts)?;
        // Format 1 while there are no mesh edits, so such files stay
        // readable by builds that read only format 1 (v0.1.0); format 2
        // only when the file holds mesh edits.
        let file_format = if self.doc.meshes.is_empty() {
            1
        } else {
            crate::doc::FORMAT_VERSION
        };
        if self.doc.format_version == file_format {
            zip.write_all(serde_json::to_string_pretty(&*self.doc)?.as_bytes())?;
        } else {
            let mut d = (*self.doc).clone();
            d.format_version = file_format;
            zip.write_all(serde_json::to_string_pretty(&d)?.as_bytes())?;
        }
        let mut shas = String::new();
        for b in &self.doc.bodies {
            let c = self.bodies.get(&b.id).context("body without kernel data")?;
            let bytes = self
                .kernel
                .save_brep(c.ctx.kbody)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            zip.start_file(format!("cad/{}.bbrep", b.id.0), opts)?;
            zip.write_all(&bytes)?;
            if let Some(s) = &b.source_sha256 {
                shas.push_str(&format!("{} {}\n", b.id.0, s));
            }
        }
        zip.start_file("cad/source.sha256", opts)?;
        zip.write_all(shas.as_bytes())?;
        // Mesh-mode edits (format 2): one entry per edited body.
        for (b, m) in &self.doc.meshes {
            zip.start_file(format!("mesh/{}.json", b.0), opts)?;
            serde_json::to_writer(&mut zip, &*m.0)?;
        }
        Ok(zip.finish()?)
    }

    /// Load a `.ntopo` into a fresh scene. Newer formats are refused, and
    /// so are archives over the default [`LoadLimits`] and scenes whose
    /// references do not match their CAD data.
    pub fn load(kernel: Arc<dyn CadKernel>, path: &Path) -> anyhow::Result<Scene> {
        Self::load_with_limits(kernel, path, &LoadLimits::default())
    }

    /// [`Scene::load`] with explicit size limits for untrusted archives.
    pub fn load_with_limits(
        kernel: Arc<dyn CadKernel>,
        path: &Path,
        limits: &LoadLimits,
    ) -> anyhow::Result<Scene> {
        let file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
        let mut zip = zip::ZipArchive::new(file).context("not a .ntopo archive")?;
        if zip.len() > limits.max_entries {
            bail!(
                "the archive has {} entries (at most {} allowed)",
                zip.len(),
                limits.max_entries
            );
        }
        let mut budget = limits.max_total;
        let json = read_entry(&mut zip, "scene.json", limits.max_scene_json, &mut budget)?;
        let json = String::from_utf8(json).context("scene.json is not UTF-8")?;
        let raw: serde_json::Value = serde_json::from_str(&json)?;
        drop(json);
        let ver = raw
            .get("format_version")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        if ver > crate::doc::FORMAT_VERSION {
            bail!(
                "this scene was saved by a newer version of newtopo (format {ver}, this build reads up to {}); please update the app",
                crate::doc::FORMAT_VERSION
            );
        }
        let mut doc: Document = migrate(raw)?;
        // Edited meshes (format 2): `scene.json` lists the bodies, each mesh
        // is its own entry.
        let ids: Vec<BodyId> = doc.meshes.keys().copied().collect();
        for b in ids {
            if doc.body(b).is_none() {
                bail!("mesh edits for body {}, which the scene doesn't have", b.0);
            }
            let bytes = read_entry(
                &mut zip,
                &format!("mesh/{}.json", b.0),
                limits.max_brep,
                &mut budget,
            )?;
            let mut m: crate::meshedit::EditMesh = serde_json::from_slice(&bytes)
                .with_context(|| format!("mesh/{}.json is not a mesh", b.0))?;
            m.body = b;
            doc.meshes.insert(b, crate::doc::MeshRef::new(m));
        }
        let mut scene = Scene::new(kernel);
        let mut remap: BTreeMap<BodyId, BodyId> = BTreeMap::new();
        for b in &doc.bodies {
            if remap.contains_key(&b.id) {
                bail!("body {} is listed twice", b.id.0);
            }
            let bytes = read_entry(
                &mut zip,
                &format!("cad/{}.bbrep", b.id.0),
                limits.max_brep,
                &mut budget,
            )?;
            let kbody = scene
                .kernel
                .load_brep(&bytes)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            drop(bytes);
            // Bodies already in `scene.bodies` are unloaded when `scene`
            // drops on an early return; this one is not there yet.
            let ctx = match BodyCtx::build(scene.kernel.clone(), kbody) {
                Ok(c) => c,
                Err(e) => {
                    scene.kernel.unload(kbody);
                    bail!("{e}");
                }
            };
            let edge_polylines = ctx.topo.edge_ids().map(|e| ctx.edge_polyline(e)).collect();
            if let Some(m) = doc.meshes.get(&b.id)
                && let Err(e) = meshmode::check_mesh(m, ctx.topo.faces.len())
            {
                scene.kernel.unload(kbody);
                bail!("the mesh edits of body {} are broken: {e}", b.id.0);
            }
            remap.insert(b.id, kbody);
            scene.bodies.insert(
                kbody,
                Arc::new(BodyCache {
                    ctx,
                    edge_polylines,
                }),
            );
        }
        if remap.iter().any(|(a, b)| a != b) {
            doc.remap_bodies(&remap);
        }
        scene
            .check_document(&doc)
            .context("the scene does not match its CAD data")?;
        scene.doc = Arc::new(doc);
        scene.saved = Some(scene.doc.clone());
        Ok(scene)
    }

    /// Check that every body, face, edge and vertex a document names exists
    /// in this scene's CAD data.
    pub fn check_document(&self, doc: &Document) -> anyhow::Result<()> {
        check::check_document(doc, |b| self.bodies.get(&b).map(|c| &c.ctx.topo))
    }

    /// Replace the document wholesale as one undo step (used by import
    /// replace flows and scripts). Bodies must already be known. Only for
    /// documents built in-process; use [`Scene::try_set_document`] for
    /// anything read from outside.
    pub fn set_document(&mut self, doc: Document) {
        debug_assert!(
            self.check_document(&doc).is_ok(),
            "set_document: {:?}",
            self.check_document(&doc)
        );
        self.commit(doc);
    }

    /// [`Scene::set_document`] for untrusted documents: refuses one whose
    /// references do not match the loaded CAD data.
    pub fn try_set_document(&mut self, doc: Document) -> anyhow::Result<()> {
        self.check_document(&doc)?;
        self.commit(doc);
        Ok(())
    }

    /// Bodies known to the scene (document order).
    pub fn body_ids(&self) -> Vec<BodyId> {
        self.doc.bodies.iter().map(|b| b.id).collect()
    }

    /// Per-rule generated line counts of a body (pieces), for panels.
    pub fn lines_per_rule(&mut self, body: BodyId) -> HashMap<RuleId, u32> {
        self.eval(body)
            .map(|e| e.lines_per_rule.clone())
            .unwrap_or_default()
    }
}

/// Size limits for reading a `.ntopo` (an untrusted zip archive).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadLimits {
    /// Entries in the archive.
    pub max_entries: usize,
    /// Decompressed bytes of `scene.json`.
    pub max_scene_json: u64,
    /// Decompressed bytes of each `cad/<body>.bbrep`.
    pub max_brep: u64,
    /// Decompressed bytes read in all.
    pub max_total: u64,
}

impl Default for LoadLimits {
    fn default() -> Self {
        LoadLimits {
            max_entries: 4096,
            max_scene_json: 64 << 20,
            max_brep: 1 << 30,
            max_total: 4 << 30,
        }
    }
}

/// Read one archive entry, refusing it once it decompresses past `limit` or
/// past what is left of the shared `budget`. The size the archive declares
/// is only used to refuse early; the read itself is bounded.
fn read_entry(
    zip: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
    limit: u64,
    budget: &mut u64,
) -> anyhow::Result<Vec<u8>> {
    let cap = limit.min(*budget);
    let entry = zip
        .by_name(name)
        .with_context(|| format!("{name} missing"))?;
    let too_big = || {
        if cap < limit {
            anyhow::anyhow!("the archive decompresses to more than {} bytes", *budget)
        } else {
            anyhow::anyhow!("{name} is larger than {limit} bytes")
        }
    };
    if entry.size() > cap {
        return Err(too_big());
    }
    let mut out = Vec::with_capacity(entry.size().min(64 << 20) as usize);
    entry
        .take(cap + 1)
        .read_to_end(&mut out)
        .with_context(|| format!("read {name}"))?;
    if out.len() as u64 > cap {
        return Err(too_big());
    }
    *budget -= out.len() as u64;
    Ok(out)
}

/// Older formats → current (SPEC §8.2). Format 2 is current; saving
/// writes format 1 for scenes without mesh edits (see `write_zip`).
///
/// - 1 → 2: format 2 adds mesh-mode edits (`meshes` in `scene.json`, one
///   `mesh/<body>.json` entry each). A format 1 scene has none, so it only
///   gets the new version number. A format 2 scene is refused by builds
///   that read format 1, which would otherwise drop its mesh edits.
pub(crate) fn migrate(mut raw: serde_json::Value) -> anyhow::Result<Document> {
    let ver = raw
        .get("format_version")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if ver <= 1
        && let Some(o) = raw.as_object_mut()
    {
        o.remove("meshes");
        o.insert(
            "format_version".into(),
            serde_json::json!(crate::doc::FORMAT_VERSION),
        );
    }
    Ok(serde_json::from_value(raw)?)
}

/// Does a spread rule own this patch?
pub fn rule_owns(r: &Rule, p: &PatchId) -> bool {
    match r {
        Rule::Connect { patches, .. } => patches.contains(p),
        Rule::Grid { patch, .. } => patch == p,
        Rule::Slice {
            scope: crate::doc::SliceScope::Body(b),
            ..
        } => *b == p.body,
        Rule::Slice {
            scope: crate::doc::SliceScope::Patches(list),
            ..
        } => list.contains(p),
        _ => false,
    }
}

/// A blocking issue as the gate compares it: its kind and CAD face.
type BlockKey = (eval::IssueKind, Option<FaceId>);

/// The blocking issues (all but fan fallbacks) of `mesh`, as keys, sorted:
/// validation lists some issues in hash-map order, so the same output can
/// list them in another order; sorted keys compare as the multiset they
/// are (duplicates kept).
fn block_keys(issues: &[Issue], mesh: Option<&OutputMesh>) -> Vec<BlockKey> {
    let mut keys: Vec<BlockKey> = issues
        .iter()
        .filter(|i| i.kind != eval::IssueKind::FanFallback)
        .map(|i| (i.kind, mesh.and_then(|m| issue_face(m, i))))
        .collect();
    keys.sort_by_key(|&(kind, face)| (kind as u8, face.map(|f| f.0)));
    keys
}

/// CAD face of the polygon an issue is about.
fn issue_face(mesh: &OutputMesh, i: &Issue) -> Option<FaceId> {
    i.polygon
        .and_then(|p| mesh.polygons.get(p as usize))
        .map(|p| p.face)
}

/// Faces that an op gives new spread lines (Connect, Grid, Slice). Ops add
/// such lines as rules with fresh ids; a rule that keeps its id keeps its
/// lines, also when a takeover removed some of its patches.
fn new_line_faces(
    old: &[crate::doc::RuleEntry],
    new: &[crate::doc::RuleEntry],
    faces: impl Fn(&Rule) -> Vec<FaceId>,
) -> Vec<FaceId> {
    new.iter()
        .filter(|r| !old.iter().any(|o| o.id == r.id))
        .filter(|r| {
            matches!(
                r.rule,
                Rule::Connect { .. } | Rule::Grid { .. } | Rule::Slice { .. }
            )
        })
        .flat_map(|r| faces(&r.rule))
        .collect()
}

/// The first issue that wasn't there before (a body can have old ones, for
/// example from its import), or the first of all.
fn first_added<'a>(issues: &'a [Issue], mesh: &OutputMesh, mut before: Vec<BlockKey>) -> &'a Issue {
    debug_assert!(!issues.is_empty(), "called only when the op adds issues");
    issues
        .iter()
        .find(|i| {
            let key = (i.kind, issue_face(mesh, i));
            match before.iter().position(|o| *o == key) {
                Some(k) => {
                    before.swap_remove(k);
                    false
                }
                None => true,
            }
        })
        .unwrap_or(&issues[0])
}

/// Toast text for a validation issue that blocks an op.
pub fn issue_reason(i: &Issue) -> &'static str {
    use eval::IssueKind::*;
    match i.kind {
        Flipped => "a face would flip against the CAD surface",
        NonManifold => "the mesh would become non-manifold",
        Degenerate | TooFewVertices => "a face would become degenerate",
        ZeroLengthEdge => "an edge would get zero length",
        NotSimple | RepeatedVertex => "a polygon could not be made simple",
        OpenBoundary | MissingEdge => "the mesh would get a hole",
        AnchorOff => "a vertex would leave its CAD anchor",
        FanFallback => "a polygon could only be fan-filled",
    }
}

/// Add an imported body to a stored snapshot. The body goes on the layer it
/// was imported to; a snapshot that doesn't have that layer uses its layer
/// of the same name, or gets the layer. The snapshot takes the document's
/// unit: the body's geometry is stored in it, and a document with bodies
/// never changes unit (`Op::SetUnits` is refused), so a snapshot in another
/// unit had no bodies to reinterpret.
fn adopt_body(snap: &mut Document, entry: &BodyEntry, layer: &Layer, next_id: u32, units: &str) {
    if snap.body(entry.id).is_some() {
        return;
    }
    let mut entry = entry.clone();
    if !snap.layers.iter().any(|l| l.id == layer.id) {
        match snap.layers.iter().find(|l| l.name == layer.name) {
            Some(l) => entry.layer = l.id,
            None => snap.layers.push(layer.clone()),
        }
    }
    snap.bodies.push(entry);
    snap.next_id = snap.next_id.max(next_id);
    if snap.settings.units != units {
        snap.settings.units = units.to_owned();
    }
}

#[cfg(test)]
mod added_issue_tests {
    use super::*;
    use crate::doc::{PatchBound, RuleEntry};
    use crate::mesh::OutPolygon;
    use eval::IssueKind::{self, *};

    #[test]
    fn a_takeover_remnant_gets_no_new_lines() {
        let patch = |f| PatchId {
            body: BodyId(1),
            face: FaceId(f),
            u_lo: PatchBound::FaceBoundary,
            u_hi: PatchBound::FaceBoundary,
            v_lo: PatchBound::FaceBoundary,
            v_hi: PatchBound::FaceBoundary,
            region: 0,
        };
        let connect = |id, faces: &[u32], a| RuleEntry {
            id: RuleId(id),
            ordinal: id,
            rule: Rule::Connect {
                patches: faces.iter().map(|f| patch(*f)).collect(),
                count_a: a,
                count_b: 0,
                start_on_seam: false,
                flipped: vec![],
            },
            link_group: None,
        };
        let faces = |r: &Rule| match r {
            Rule::Connect { patches, .. } => patches.iter().map(|p| p.face).collect(),
            _ => vec![],
        };
        // Connect 8 on faces 7 and 8, then Connect 43 on face 7: the old
        // rule keeps face 8 and its lines.
        let old = [connect(1, &[7, 8], 8)];
        let new = [connect(1, &[8], 8), connect(2, &[7], 43)];
        assert_eq!(new_line_faces(&old, &new, faces), vec![FaceId(7)]);
    }

    /// Validation lists some issues in hash-map order; the kept keys must
    /// not depend on it (a debug check compares them with a fresh list).
    #[test]
    fn blocking_keys_do_not_depend_on_the_issue_order() {
        let poly = |f| OutPolygon {
            verts: vec![],
            face: FaceId(f),
            normals: vec![],
            fan_fallback: false,
        };
        let mesh = OutputMesh {
            polygons: vec![poly(3), poly(9)],
            ..Default::default()
        };
        let issue = |kind: IssueKind, polygon| Issue {
            kind,
            message: String::new(),
            polygon,
            vertices: vec![],
        };
        let mut issues = vec![
            issue(NonManifold, None),
            issue(MissingEdge, None),
            issue(Flipped, Some(1)),
            issue(NonManifold, None),
            issue(FanFallback, Some(0)),
            issue(Flipped, Some(0)),
        ];
        let keys = block_keys(&issues, Some(&mesh));
        issues.reverse();
        assert_eq!(block_keys(&issues, Some(&mesh)), keys);
        assert_eq!(keys.len(), 5, "fan fallbacks left out, duplicates kept");
    }

    #[test]
    fn the_reason_is_about_an_issue_the_op_adds() {
        let poly = |f| OutPolygon {
            verts: vec![],
            face: FaceId(f),
            normals: vec![],
            fan_fallback: false,
        };
        let mesh = OutputMesh {
            polygons: vec![poly(7), poly(8)],
            ..Default::default()
        };
        let issue = |kind: IssueKind, polygon| Issue {
            kind,
            message: String::new(),
            polygon,
            vertices: vec![],
        };
        // The body already had a flipped polygon on face 7.
        let issues = [
            issue(Flipped, Some(0)),
            issue(NonManifold, None),
            issue(Flipped, Some(1)),
        ];
        let old = vec![(Flipped, Some(FaceId(7)))];
        assert_eq!(first_added(&issues, &mesh, old).kind, NonManifold);
        let old = vec![(Flipped, Some(FaceId(7))), (NonManifold, None)];
        assert_eq!(first_added(&issues, &mesh, old).polygon, Some(1));
    }
}

#[cfg(test)]
mod import_undo_tests {
    use super::*;

    #[test]
    fn undo_and_redo_never_unload_an_imported_body() {
        let k = Arc::new(newtopo_kernel::mock::MockKernel::default());
        let mut scene = Scene::new(k.clone());
        let a = scene
            .add_kernel_body(
                k.add_box([1.0, 1.0, 1.0].into()),
                Default::default(),
                Default::default(),
                None,
            )
            .unwrap();
        assert!(!scene.can_undo(), "an import is not an undo step");
        assert!(!scene.undo());
        assert!(scene.doc().body(a).is_some());

        let rename = |name: &str| Op::RenameBody {
            body: a,
            name: name.into(),
        };
        scene.apply(rename("one")).unwrap();
        scene.apply(rename("two")).unwrap();
        assert!(scene.undo());
        // A second import, on a layer of its own, with undo and redo history.
        let attrs = BodyAttributes {
            layer: Some("Imported".into()),
            ..Default::default()
        };
        let b = scene
            .add_kernel_body(
                k.add_box([2.0, 1.0, 1.0].into()),
                attrs,
                Default::default(),
                None,
            )
            .unwrap();
        let layer = scene.doc().body(b).unwrap().layer;
        let next_id = scene.doc().next_id;

        assert!(scene.undo(), "the rename is undone");
        assert!(!scene.undo(), "nothing else to undo");
        for _ in 0..2 {
            assert!(scene.redo());
        }
        assert!(!scene.redo());
        assert_eq!(scene.doc().body(a).unwrap().name, "two");
        for _ in 0..2 {
            let d = scene.doc();
            assert_eq!(d.body(b).map(|e| e.layer), Some(layer));
            assert!(d.layers.iter().any(|l| l.id == layer));
            assert_eq!(d.next_id, next_id, "ids handed out stay unique");
            scene.undo();
        }
    }
}

#[cfg(test)]
mod import_history_tests {
    use super::*;

    fn import(
        scene: &mut Scene,
        k: &newtopo_kernel::mock::MockKernel,
        layer: Option<&str>,
    ) -> BodyId {
        let attrs = BodyAttributes {
            layer: layer.map(str::to_owned),
            ..Default::default()
        };
        scene
            .add_kernel_body(
                k.add_box([1.0, 1.0, 1.0].into()),
                attrs,
                Default::default(),
                None,
            )
            .unwrap()
    }

    #[test]
    fn an_import_layer_never_takes_the_id_of_a_layer_in_redo_history() {
        let k = Arc::new(newtopo_kernel::mock::MockKernel::default());
        let mut scene = Scene::new(k.clone());
        scene.apply(Op::CreateLayer { name: "Old".into() }).unwrap();
        let old = scene
            .doc()
            .layers
            .iter()
            .find(|l| l.name == "Old")
            .unwrap()
            .id;
        assert!(scene.undo());
        let b = import(&mut scene, &k, Some("Imported"));
        let layer = scene.doc().body(b).unwrap().layer;
        assert_ne!(layer, old, "the id is free in every snapshot");
        assert!(scene.redo());
        let d = scene.doc();
        assert_eq!(d.body(b).unwrap().layer, layer);
        let name = |id| {
            d.layers
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.name.as_str())
        };
        assert_eq!(name(layer), Some("Imported"));
        assert_eq!(name(old), Some("Old"));
    }

    /// A layer made in a preview, after an undo, must not take the id of a
    /// layer in the redo history the preview set aside: cancelling the
    /// preview brings that history back with the imported body in it.
    #[test]
    fn a_preview_layer_never_takes_the_id_of_a_layer_in_set_aside_history() {
        let k = Arc::new(newtopo_kernel::mock::MockKernel::default());
        let mut scene = Scene::new(k.clone());
        scene.apply(Op::CreateLayer { name: "Old".into() }).unwrap();
        let old = scene
            .doc()
            .layers
            .iter()
            .find(|l| l.name == "Old")
            .unwrap()
            .id;
        scene
            .apply(Op::SetLayerVisible {
                layer: old,
                visible: false,
            })
            .unwrap();
        assert!(scene.undo() && scene.undo());
        scene.begin_preview();
        scene
            .apply(Op::CreateLayer {
                name: "Imported".into(),
            })
            .unwrap();
        let b = import(&mut scene, &k, Some("Imported"));
        assert_ne!(scene.doc().body(b).unwrap().layer, old);
        scene.cancel_preview();
        assert!(scene.doc().body(b).is_some());
        assert!(scene.redo() && scene.redo());
        let d = scene.doc();
        let on = d.body(b).unwrap().layer;
        let layer = d.layers.iter().find(|l| l.id == on).unwrap();
        assert_eq!(layer.name, "Imported");
        assert!(layer.visible);
        assert!(d.layers.iter().any(|l| l.id == old && !l.visible));
    }

    /// An op that hands out no id leaves the counter alone in a preview.
    #[test]
    fn a_preview_op_without_new_ids_keeps_the_counter() {
        let k = Arc::new(newtopo_kernel::mock::MockKernel::default());
        let mut scene = Scene::new(k.clone());
        let a = import(&mut scene, &k, None);
        scene.apply(Op::CreateLayer { name: "Old".into() }).unwrap();
        assert!(scene.undo());
        let next = scene.doc().next_id;
        scene.begin_preview();
        scene
            .apply(Op::RenameBody {
                body: a,
                name: "x".into(),
            })
            .unwrap();
        assert_eq!(scene.doc().next_id, next);
    }

    /// History that holds objects in another unit refuses an import
    /// instead of relabelling them.
    #[test]
    fn an_import_is_refused_when_history_holds_objects_in_another_unit() {
        let k = Arc::new(newtopo_kernel::mock::MockKernel::default());
        let mut scene = Scene::new(k.clone());
        let a = import(&mut scene, &k, None);
        scene.try_set_document(Document::default()).unwrap();
        scene.apply(Op::SetUnits { units: "m".into() }).unwrap();
        let before = scene.doc().clone();
        let r = scene.add_kernel_body(
            k.add_box([1.0, 1.0, 1.0].into()),
            Default::default(),
            Default::default(),
            None,
        );
        assert!(r.unwrap_err().to_string().contains("another unit"));
        assert_eq!(*scene.doc(), before);
        while scene.undo() {}
        assert!(scene.doc().body(a).is_some());
        assert_eq!(scene.doc().settings.units, "mm");
    }

    #[test]
    fn undo_keeps_the_unit_of_the_imported_geometry() {
        let k = Arc::new(newtopo_kernel::mock::MockKernel::default());
        let mut scene = Scene::new(k.clone());
        assert_eq!(scene.doc().settings.units, "mm");
        // What the app does for a first import in another unit.
        scene.apply(Op::SetUnits { units: "m".into() }).unwrap();
        let b = import(&mut scene, &k, None);
        while scene.undo() {}
        assert!(scene.doc().body(b).is_some());
        assert_eq!(
            scene.doc().settings.units,
            "m",
            "the body is stored in metres"
        );
        while scene.redo() {}
        assert_eq!(scene.doc().settings.units, "m");
    }
}

#[cfg(test)]
mod poison_tests {
    use super::*;

    #[test]
    fn a_panic_in_a_batch_leaves_the_document_as_it_was() {
        let mut scene = Scene::new(Arc::new(newtopo_kernel::mock::MockKernel::default()));
        let before = scene.doc.clone();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scene.with_scratch_doc(|s| {
                let mut d = (*s.doc).clone();
                d.settings.autofill = !d.settings.autofill;
                s.doc = Arc::new(d);
                panic!("the second op failed");
            })
        }));
        assert!(r.is_err());
        assert!(Arc::ptr_eq(&scene.doc, &before), "no partial batch is kept");
    }

    #[test]
    fn a_panicked_evaluation_does_not_break_the_caches() {
        let scene = Scene::new(Arc::new(newtopo_kernel::mock::MockKernel::default()));
        // A result that may be half written when the evaluation dies.
        scene.caches.lock().unwrap().entry(BodyId(1)).or_default();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = scene.caches.lock().unwrap();
            panic!("evaluation failed");
        }));
        assert!(r.is_err());
        assert!(scene.caches.is_poisoned());
        assert!(scene.caches_lock().is_empty(), "the cache is dropped");
        assert!(!scene.caches.is_poisoned());
        scene.caches_lock().entry(BodyId(1)).or_default();
        assert_eq!(scene.caches_lock().len(), 1, "and usable again");
    }
}

/// The per-document caches (fingerprints, the gate's blocking count, the
/// statistics read in place) always give what a scene without them would
/// compute now: after ops, undo, redo, previews, imports, mesh edits, a
/// replaced document or body, and on forks.
#[cfg(test)]
mod cache_tests {
    use super::*;
    use crate::doc::Spacing;
    use crate::ops::PatchSel;
    use newtopo_kernel::mock::{MockBody, MockKernel};

    fn grid(b: BodyId, face: u32, n: u32) -> Op {
        Op::Grid {
            patches: PatchSel {
                body: Some(b),
                faces: vec![face],
                ..Default::default()
            },
            u: n,
            v: n,
            start_on_seam: false,
            spacing: Spacing::ArcLength,
        }
    }

    fn import(s: &mut Scene, k: &MockKernel, x: f64) -> BodyId {
        s.add_kernel_body(
            k.add_box([x, 1.0, 1.0].into()),
            Default::default(),
            Default::default(),
            None,
        )
        .unwrap()
    }

    /// A small valid edit of a baked mesh: free vertices moved off their
    /// faces a little.
    fn edited(m: &crate::meshedit::EditMesh, by: f64) -> crate::meshedit::EditMesh {
        let mut out = m.clone();
        let mut push = vec![DVec3::ZERO; m.positions.len()];
        for p in &m.polygons {
            for (k, &v) in p.verts.iter().enumerate() {
                push[v as usize] += p.normals[k];
            }
        }
        for (i, p) in out.positions.iter_mut().enumerate() {
            if !m.pinned[i] {
                *p += push[i].normalize_or_zero() * by;
            }
        }
        out
    }

    /// Every cached value equals what is computed from scratch for the
    /// current document (a fresh evaluation cache, no fingerprint cache).
    fn check(s: &mut Scene, what: &str) {
        let doc = s.doc_arc();
        let mut total = MeshStats::default();
        for b in s.body_ids() {
            assert_eq!(
                s.fingerprint(b),
                s.fingerprint_of(&doc, b),
                "{what}: fingerprint"
            );
            assert_eq!(
                s.current_cad_fingerprint(b),
                s.cad_fingerprint(&doc, b),
                "{what}: CAD fingerprint"
            );
            let (keys, mesh) = match doc.meshes.get(&b) {
                Some(m) => (block_keys(&s.mesh_issues(b), None), m.0.to_output()),
                None => {
                    let ctx = &s.bodies[&b].ctx;
                    let ev = eval::evaluate(ctx, &doc, b);
                    let issues = eval::validate_body(ctx, &ev);
                    (block_keys(&issues, Some(&ev.mesh)), ev.mesh)
                }
            };
            assert_eq!(s.blocking_issues(b), keys, "{what}: blocking issues");
            // Compare every key, position, normal, path and polygon. JSON's
            // float representation also distinguishes the sign of zero.
            let actual = s.output().iter().find(|m| m.body == b).unwrap();
            assert!(
                serde_json::to_vec(actual).unwrap() == serde_json::to_vec(&mesh).unwrap(),
                "{what}: body {b:?} output"
            );
            total += mesh.stats();
        }
        assert_eq!(s.stats(), total, "{what}: statistics");
        let out: Vec<MeshStats> = s.output().iter().map(|m| m.stats()).collect();
        let mut sum = MeshStats::default();
        out.into_iter().for_each(|m| sum += m);
        assert_eq!(sum, total, "{what}: output");
    }

    #[test]
    fn caches_follow_every_change_of_the_document() {
        let k = Arc::new(MockKernel::default());
        let mut s = Scene::new(k.clone());
        let a = import(&mut s, &k, 2.0);
        check(&mut s, "import");
        s.apply(grid(a, 0, 3)).unwrap();
        check(&mut s, "op");
        s.apply(grid(a, 0, 5)).unwrap();
        check(&mut s, "count change");
        assert!(s.undo());
        check(&mut s, "undo");
        assert!(s.redo());
        check(&mut s, "redo");
        s.apply_all(vec![grid(a, 1, 2), grid(a, 2, 2)]).unwrap();
        check(&mut s, "batch");

        s.begin_preview();
        check(&mut s, "preview begin");
        s.apply(grid(a, 3, 4)).unwrap();
        check(&mut s, "preview step");
        s.with_preview_base(|s| check(s, "preview base"));
        check(&mut s, "back from the preview base");
        s.commit_preview();
        check(&mut s, "preview commit");
        s.begin_preview();
        s.apply(grid(a, 4, 4)).unwrap();
        let b = import(&mut s, &k, 3.0);
        check(&mut s, "import in a preview");
        s.cancel_preview();
        check(&mut s, "preview cancel");
        s.begin_preview();
        s.apply(grid(b, 0, 2)).unwrap();
        assert!(s.undo(), "undo cancels the preview");
        check(&mut s, "undo in a preview");

        // Mesh edits: stored, amended, locked, undone, discarded.
        let m = s.editable_mesh(a).unwrap();
        assert!(s.set_meshes(vec![(a, Some(edited(&m, 0.01)))]).unwrap());
        check(&mut s, "mesh edit");
        s.amend_meshes(vec![(a, Some(edited(&m, 0.02)))]).unwrap();
        check(&mut s, "amended mesh edit");
        assert!(s.apply(grid(a, 5, 3)).is_err(), "the CAD lock holds");
        check(&mut s, "refused op");
        s.apply(grid(b, 1, 3)).unwrap();
        check(&mut s, "op next to a mesh edit");
        assert!(s.undo());
        check(&mut s, "undo next to a mesh edit");
        assert_eq!(s.discard_mesh_edits(&[a]).unwrap(), 1);
        check(&mut s, "mesh edits discarded");
        assert!(s.undo());
        check(&mut s, "discard undone");

        // A fork computes on its own copy and leaves this scene's alone.
        let mut f = s.fork();
        check(&mut f, "fork");
        f.apply(grid(b, 2, 5)).unwrap();
        check(&mut f, "op on the fork");
        check(&mut s, "scene beside a changed fork");
        assert_ne!(f.fingerprint(b), s.fingerprint(b));
        s = f;
        check(&mut s, "adopted fork");

        // The document or a body replaced.
        let brep = MockBody::make_box(DVec3::new(2.0, 1.0, 1.0)).to_brep_bytes();
        assert!(s.discard_mesh_edits(&[a]).unwrap() == 1);
        let r = s
            .replace_body_with_report(a, &brep, Default::default(), Default::default())
            .unwrap();
        check(&mut s, "body replaced");
        assert!(r.new_body.is_some());
        s.try_set_document(Document::default()).unwrap();
        check(&mut s, "document replaced");
        assert!(s.undo());
        check(&mut s, "replaced document undone");

        let k = Arc::new(MockKernel::default());
        s = Scene::new(k.clone());
        assert_eq!(import(&mut s, &k, 7.0), a);
        check(&mut s, "scene replaced, body and face ids reused");
    }

    /// The gate compares the new output's problems with the old output's;
    /// a count kept from an earlier validation is the one a validation now
    /// would give, also for an evaluation the gate did not make.
    #[test]
    fn the_blocking_count_is_kept_with_its_evaluation() {
        let k = Arc::new(MockKernel::default());
        let mut s = Scene::new(k.clone());
        let a = import(&mut s, &k, 2.0);
        let _ = s.output();
        assert_eq!(s.evals[&a].blocking, None, "not counted yet");
        s.apply(grid(a, 0, 3)).unwrap();
        assert!(s.evals[&a].blocking.is_some(), "the gate counted it");
        assert!(s.undo());
        let _ = s.output();
        assert_eq!(s.evals[&a].blocking, None, "a new evaluation, not counted");
        check(&mut s, "after undo");
        assert!(s.evals[&a].blocking.is_some(), "counted once read");
    }

    /// With problems in the current output (kept by `apply_unchecked`),
    /// an op that adds none is accepted and one that adds some is refused,
    /// whether the gate counts the old problems or reads a kept count.
    #[test]
    fn the_gate_compares_with_the_problems_already_there() {
        let k = Arc::new(MockKernel::default());
        let mut s = Scene::new(k.clone());
        let b = s
            .add_kernel_body(
                k.add_box([8.0, 4.0, 2.0].into()),
                Default::default(),
                Default::default(),
                None,
            )
            .unwrap();
        s.apply(grid(b, 1, 3)).unwrap();
        let m = s.output_of(b).unwrap().clone();
        // A weld inside one polygon that the gate refuses for what it does
        // to the output (not for a reason of its own).
        let gate_reasons: Vec<String> = [
            eval::IssueKind::Flipped,
            eval::IssueKind::NonManifold,
            eval::IssueKind::Degenerate,
            eval::IssueKind::ZeroLengthEdge,
            eval::IssueKind::NotSimple,
            eval::IssueKind::OpenBoundary,
            eval::IssueKind::AnchorOff,
        ]
        .into_iter()
        .map(|kind| {
            let i = Issue {
                kind,
                message: String::new(),
                polygon: None,
                vertices: vec![],
            };
            format!("can't do that: {}", issue_reason(&i))
        })
        .collect();
        let weld = m
            .polygons
            .iter()
            .flat_map(|p| {
                p.verts
                    .iter()
                    .flat_map(|&i| p.verts.iter().map(move |&j| (i, j)))
            })
            .filter(|(i, j)| i != j)
            .map(|(i, j)| Op::Weld {
                body: Some(b),
                from: m.vertices[i as usize].key.clone(),
                to: m.vertices[j as usize].key.clone(),
                confirmed: true,
            })
            .find(|op| {
                s.fork()
                    .apply(op.clone())
                    .is_err_and(|r| gate_reasons.contains(&r.reason))
            })
            .expect("a weld the gate refuses");
        s.apply_unchecked(weld).unwrap();
        let n = s.blocking_count(b);
        assert!(n > 0, "the output has problems now");
        check(&mut s, "invalid output");
        // Grids on the other faces: some leave the problems as they are
        // (accepted), some add to them (refused). Each is decided against
        // the count kept from the step before.
        let (mut accepted, mut refused) = (0, 0);
        for f in [0, 2, 3, 4, 5] {
            for n_lines in [2, 3] {
                let kept = s.evals[&b].blocking.clone();
                assert!(kept.is_some(), "the count is kept");
                let fresh = s.fork().apply(grid(b, f, n_lines)).is_ok();
                match s.apply(grid(b, f, n_lines)) {
                    Ok(_) => {
                        assert!(fresh);
                        accepted += 1;
                        assert!(
                            s.evals[&b].blocking.as_ref().unwrap().len()
                                <= kept.as_ref().unwrap().len()
                        );
                    }
                    Err(_) => {
                        assert!(!fresh);
                        refused += 1;
                    }
                }
                check(&mut s, "a grid next to the problems");
            }
        }
        assert!(accepted > 0 && refused > 0, "{accepted} / {refused}");
        while s.undo() {
            check(&mut s, "undo");
        }
    }
}
