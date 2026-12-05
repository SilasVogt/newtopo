//! Long computations off the UI thread, with Cancel (SPEC §5.12).
//!
//! A computation runs on a **fork** of the open scene ([`Scene::fork`]: the
//! document, undo history and caches are shared snapshots, so a fork is
//! cheap) on a worker thread, while the UI keeps drawing the scene as it
//! was. When it finishes, its `done` handler decides what to keep (for an
//! op that was accepted: the fork becomes the scene). **Cancel** sets the
//! core's cancel flag ([`newtopo_core::cancel`]), which stops the work at
//! its next check, and throws the fork away at once: the open scene was
//! never touched, so nothing needs undoing and no cache is half written.
//! A worker that does not reach a check is left to finish in the
//! background; its result is dropped.
//!
//! One computation runs at a time. While it runs, input that would change
//! the document is refused with a toast (or, for a tool's live values,
//! held and run when it ends: [`Held`]). Tests and screenshot runs set
//! [`Compute::sync`]: the computation then finishes inside the call that
//! starts it, so they stay deterministic.

use crate::app::AppState;
use crate::report::crash::Failure;
use crate::strings as S;
use crate::toasts::ToastKind;
use egui::{Color32, RichText};
use newtopo_core::Scene;
use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

/// The working indicator appears once a computation has run this long.
pub const SHOW_AFTER: Duration = Duration::from_millis(300);
/// A computation running longer than this is called out as unusually
/// long (it is never stopped without the user's Cancel).
pub const LONG_AFTER: Duration = Duration::from_secs(30);
/// A cancelled worker that has not stopped after this long is logged.
const STOP_GRACE: Duration = Duration::from_secs(5);

/// How a computation ended without a result.
#[derive(Clone, Debug)]
pub enum Ended {
    /// The user cancelled it (Cancel or Esc).
    Cancelled,
    /// The engine panicked; the failure is queued for the report dialog.
    Failed,
}

/// What a finished computation hands its `done` handler: the fork it ran
/// on and the job's value.
pub type Outcome<R> = Result<(Scene, R), Ended>;

type Done = Box<dyn FnOnce(&mut AppState, Outcome<Box<dyn Any + Send>>)>;

struct WorkerResult {
    scene: Scene,
    value: Result<Box<dyn Any + Send>, WorkerEnd>,
}

enum WorkerEnd {
    Cancelled,
    Failed(Failure),
}

struct Running {
    label: String,
    started: Instant,
    cancel: Arc<AtomicBool>,
    rx: Receiver<WorkerResult>,
    handle: Option<std::thread::JoinHandle<()>>,
    done: Done,
    warned_long: bool,
    /// [`crate::docstate::DocState::generation`] it started on.
    generation: u64,
}

/// A cancelled worker that is still finishing.
struct Stopping {
    label: String,
    since: Instant,
    handle: std::thread::JoinHandle<()>,
    logged: bool,
}

/// Input held while a computation runs, run once it ends (the newest
/// wins): a spread tool's count changed by the wheel or the panel, and a
/// mesh tool's values changed in the panel.
#[derive(Clone, Debug, PartialEq)]
pub enum Held {
    /// A spread tool's ops (as built from the selection and values when
    /// they were held) and whether they join the wheel gesture.
    Segment(Vec<newtopo_core::Op>, bool),
    /// [`AppState::mesh_params_changed`] for this tool (the one whose
    /// values changed; another tool picked meanwhile is not run).
    MeshParams(crate::meshmode::MeshTool),
}

/// What the panels last read from the evaluated scene, shown again while
/// reading would have to evaluate ([`AppState::may_evaluate`]), and
/// without reading again while the document is the one it was read from.
#[derive(Clone, Debug, Default)]
pub struct EvalReads {
    pub stats: Option<newtopo_core::MeshStats>,
    pub dormant: usize,
    pub dormant_reasons: Vec<(u32, String)>,
    /// The document each value was read from.
    pub stats_of: Option<crate::docstate::DocOf>,
    pub dormant_of: Option<crate::docstate::DocOf>,
    pub reasons_of: Option<crate::docstate::DocOf>,
}

/// What ran last, for the problem report.
#[derive(Clone, Debug, PartialEq)]
pub struct LastRun {
    pub label: String,
    pub outcome: &'static str,
    pub secs: f64,
}

/// A view computation (the hovered iso line) on its own worker thread. It
/// changes nothing in the document, so it runs beside [`Compute`]'s one
/// computation and is simply dropped (and cancelled) when it is no longer
/// needed.
pub struct ViewJob<T> {
    cancel: Arc<AtomicBool>,
    rx: Receiver<ViewEnd<T>>,
    /// True while its worker runs (it may be inside a kernel call).
    alive: Arc<AtomicBool>,
}

/// How a [`ViewJob`] ended.
enum ViewEnd<T> {
    Done(T),
    /// Cancelled (superseded): nothing to say.
    Cancelled,
    /// The engine panicked: the record for the problem report.
    Failed(Failure),
}

fn panic_message(e: &(dyn Any + Send)) -> String {
    e.downcast_ref::<String>()
        .cloned()
        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "engine error".into())
}

impl<T: Send + 'static> ViewJob<T> {
    /// Start `f` on a worker; with `sync` (tests), run it here and return
    /// its value. `label` names it in a problem report when it fails: a
    /// failure is queued for the report dialog as an engine panic caught on
    /// the UI thread is (a cancel stays silent).
    pub fn start(
        sync: bool,
        label: &str,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, ViewJob<T>> {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let context = label.to_string();
        let run = move || match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            newtopo_core::cancel::run(flag, f)
        })) {
            Ok(Ok(v)) => ViewEnd::Done(v),
            Ok(Err(_)) => ViewEnd::Cancelled,
            Err(e) => {
                let msg = panic_message(&*e);
                let mut f = crate::report::crash::take_last()
                    .unwrap_or_else(|| Failure::from_message(&msg));
                f.context = Some(context);
                ViewEnd::Failed(f)
            }
        };
        if sync {
            return match run() {
                ViewEnd::Done(v) => Ok(v),
                end => {
                    if let ViewEnd::Failed(f) = end {
                        crate::report::crash::caught_failure(f);
                    }
                    let (_, rx) = channel();
                    let alive = Arc::new(AtomicBool::new(false));
                    Err(ViewJob { cancel, rx, alive })
                }
            };
        }
        let (tx, rx) = channel();
        let alive = Arc::new(AtomicBool::new(true));
        let alive2 = alive.clone();
        let spawned = std::thread::Builder::new()
            .name("view-compute".into())
            .stack_size(32 << 20)
            .spawn(move || {
                let r = run();
                alive2.store(false, Ordering::Relaxed);
                let _ = tx.send(r);
            });
        if let Err(e) = spawned {
            log::warn!("could not start a worker thread: {e}");
            alive.store(false, Ordering::Relaxed);
        }
        Err(ViewJob { cancel, rx, alive })
    }

    /// Its worker still runs.
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// `Some(value)` once it ended (`Some(None)`: it failed or was
    /// cancelled), `None` while it runs. A failure is queued for the
    /// problem report (call on the UI thread).
    pub fn poll(&self) -> Option<Option<T>> {
        match self.rx.try_recv() {
            Ok(ViewEnd::Done(v)) => Some(Some(v)),
            Ok(ViewEnd::Cancelled) => Some(None),
            Ok(ViewEnd::Failed(f)) => {
                log::warn!(
                    "{} failed: {}",
                    f.context.as_deref().unwrap_or("view"),
                    f.message
                );
                crate::report::crash::queue(f);
                Some(None)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(None),
        }
    }
}

impl<T> Drop for ViewJob<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct Compute {
    running: Option<Running>,
    /// The hovered iso line being computed.
    pub iso: Option<ViewJob<Vec<Vec<glam::Vec3>>>>,
    /// Superseded view workers that have not stopped yet (see
    /// [`Compute::view_busy`]).
    view_stopping: Vec<Arc<AtomicBool>>,
    /// A hover preview was skipped because the kernel was held: build it
    /// once the kernel is free (the pointer may not move again).
    pub hover_refresh: bool,
    stopping: Vec<Stopping>,
    /// Finish every computation inside the call that starts it (tests and
    /// screenshot runs).
    pub sync: bool,
    pub held: Option<Held>,
    pub last: Option<LastRun>,
    /// See [`EvalReads`].
    pub reads: EvalReads,
    /// When the last "still working" refusal toast was shown.
    last_refusal: Option<Instant>,
    /// Test hook: a started worker waits after its job while this is set
    /// (a computation that does not end until the test lets it).
    #[cfg(test)]
    pub test_hold: Option<Arc<AtomicBool>>,
}

impl Compute {
    pub fn new(sync: bool) -> Self {
        Compute {
            sync,
            ..Default::default()
        }
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// A computation runs, or a cancelled one has not stopped yet: either
    /// may be inside a long call into the CAD kernel, which serves one call
    /// at a time, so the UI thread makes no kernel calls of its own
    /// (hover previews, autosave, the report's scene copy) and changes
    /// nothing.
    pub fn kernel_busy(&self) -> bool {
        self.running.is_some() || self.stopping.iter().any(|s| !s.handle.is_finished())
    }

    /// Something runs or waits that only a later frame can pick up: a
    /// computation, a cancelled one stopping, a view worker, held input or
    /// a skipped hover preview.
    pub fn needs_polling(&self) -> bool {
        self.running.is_some()
            || !self.kernel_free()
            || self.iso.is_some()
            || self.held.is_some()
            || self.hover_refresh
    }

    /// **The** question for the UI thread: may it call the CAD kernel, or
    /// evaluate the scene (which calls the kernel), now? Not while a
    /// computation runs or a cancelled one has not stopped
    /// ([`Compute::kernel_busy`]), nor while a view worker (the hovered
    /// iso line, or one it replaced) still runs ([`Compute::view_busy`]):
    /// any of them may be inside a kernel call, and the kernel serves one
    /// call at a time. Every UI-thread path into the kernel or evaluation
    /// asks this (directly, through [`AppState::may_evaluate`], or through
    /// [`AppState::refuse_unless_kernel_free`]).
    pub fn kernel_free(&self) -> bool {
        !self.kernel_busy() && !self.view_busy()
    }

    /// A view worker (the hovered iso line, or one it replaced) still
    /// runs and may be inside a kernel call: the next hover preview, which
    /// calls the kernel on the UI thread first, waits for it.
    pub fn view_busy(&self) -> bool {
        self.iso.as_ref().is_some_and(|j| j.alive())
            || self.view_stopping.iter().any(|a| a.load(Ordering::Relaxed))
    }

    /// Drop the hovered iso line's job (cancelling it), keeping track of
    /// its worker until it stops.
    pub fn drop_iso(&mut self) {
        if let Some(j) = self.iso.take()
            && j.alive()
        {
            self.view_stopping.push(j.alive.clone());
        }
    }

    /// Screenshots: make the running computation look as if it started
    /// `by` earlier (the indicator shows after a delay, the warning after
    /// a long one).
    pub fn backdate(&mut self, by: Duration) {
        if let Some(r) = self.running.as_mut()
            && let Some(t) = r.started.checked_sub(by)
        {
            r.started = t;
        }
    }

    /// The running computation's name and how long it has run.
    pub fn running(&self) -> Option<(&str, Duration)> {
        self.running
            .as_ref()
            .map(|r| (r.label.as_str(), r.started.elapsed()))
    }

    /// One line for the problem report: what is running, or what ran last
    /// and how it ended.
    pub fn report_line(&self) -> Option<String> {
        if let Some((label, t)) = self.running() {
            return Some(format!(
                "Running when the report was made: {label}, for {:.1} s",
                t.as_secs_f64()
            ));
        }
        self.last.as_ref().map(|l| {
            format!(
                "Last long computation: {}, {} after {:.1} s",
                l.label, l.outcome, l.secs
            )
        })
    }
}

impl AppState {
    /// Run `job` on a fork of the open scene off the UI thread, then
    /// `done` on the UI thread with the fork and the job's value (or how
    /// it ended). Returns false, with a toast, when no scene is open or
    /// another computation is running.
    pub fn start_compute<R: Send + 'static>(
        &mut self,
        label: impl Into<String>,
        job: impl FnOnce(&mut Scene) -> R + Send + 'static,
        done: impl FnOnce(&mut AppState, Outcome<R>) + 'static,
    ) -> bool {
        let label = label.into();
        if self.refuse_if_busy() {
            return false;
        }
        let Some(scene) = self.doc.scene.as_ref() else {
            self.toast(ToastKind::Info, S::TOAST_NO_SCENE);
            return false;
        };
        let fork = match crate::docstate::guard(|| scene.fork()) {
            Ok(f) => f,
            Err(e) => {
                self.toast(ToastKind::Error, e);
                return false;
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let flag = cancel.clone();
        #[cfg(test)]
        let hold = self.compute.test_hold.clone();
        let context = label.clone();
        let work = move || {
            let mut scene = fork;
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                newtopo_core::cancel::run(flag.clone(), || {
                    let v = job(&mut scene);
                    #[cfg(test)]
                    while hold.as_ref().is_some_and(|h| h.load(Ordering::Relaxed)) {
                        newtopo_core::cancel::check();
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    v
                })
            }));
            let value = match r {
                Ok(Ok(v)) => Ok(Box::new(v) as Box<dyn Any + Send>),
                Ok(Err(newtopo_core::cancel::Cancelled)) => Err(WorkerEnd::Cancelled),
                Err(e) => {
                    let msg = e
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_else(|| "engine error".into());
                    let mut f = crate::report::crash::take_last()
                        .unwrap_or_else(|| Failure::from_message(&msg));
                    f.context = Some(context);
                    Err(WorkerEnd::Failed(f))
                }
            };
            if let Err(e) = tx.send(WorkerResult { scene, value })
                && let Err(WorkerEnd::Failed(f)) = &e.0.value
            {
                // Cancelled meanwhile: nobody takes the result, but a real
                // failure is still worth a log line.
                log::warn!(
                    "{} failed after it was cancelled: {}",
                    f.context.as_deref().unwrap_or("computation"),
                    f.message
                );
            }
        };
        let done: Done = Box::new(move |st: &mut AppState, out| {
            let out = out.map(|(s, v): (Scene, Box<dyn Any + Send>)| {
                (s, *v.downcast::<R>().expect("the job's own value type"))
            });
            done(st, out)
        });
        log::info!("computing: {label}");
        let handle = std::thread::Builder::new()
            .name("compute".into())
            // Evaluation recurses (fill, bridging): more than the default.
            .stack_size(32 << 20)
            .spawn(work);
        let handle = match handle {
            Ok(h) => Some(h),
            Err(e) => {
                log::warn!("could not start a worker thread: {e}");
                self.toast(ToastKind::Error, format!("{label}: {e}"));
                return false;
            }
        };
        self.compute.running = Some(Running {
            label,
            started: Instant::now(),
            cancel,
            rx,
            handle,
            done,
            warned_long: false,
            generation: self.doc.generation,
        });
        if self.compute.sync {
            self.wait_compute();
        }
        true
    }

    /// Block until the running computation ends and handle its result
    /// (tests, screenshot runs; [`Compute::sync`]).
    pub fn wait_compute(&mut self) {
        let Some(r) = self.compute.running.as_ref() else {
            return;
        };
        match r.rx.recv() {
            Ok(res) => self.finish_compute(res),
            Err(_) => self.lost_compute(),
        }
    }

    /// Once a frame: finish a computation that ended, keep the window
    /// drawing while one runs, and log cancelled workers that hang on.
    pub fn poll_compute(&mut self, ctx: &egui::Context) {
        self.poll_running(ctx);
        self.compute
            .view_stopping
            .retain(|a| a.load(Ordering::Relaxed));
        if !self.compute.kernel_free() {
            // Nothing else may wake an idle window when a cancelled worker
            // stops: keep looking (work waits for the kernel meanwhile).
            if self.compute.running.is_none() {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        } else {
            // Held input first: it rebuilds the view, which the hover
            // preview then uses.
            self.run_held();
            if std::mem::take(&mut self.compute.hover_refresh) {
                self.on_hover_changed();
            }
        }
    }

    fn poll_running(&mut self, ctx: &egui::Context) {
        self.compute.stopping.retain_mut(|s| {
            if s.handle.is_finished() {
                return false;
            }
            if !s.logged && s.since.elapsed() > STOP_GRACE {
                s.logged = true;
                log::warn!(
                    "cancelled computation still running in the background: {}",
                    s.label
                );
            }
            true
        });
        let Some(r) = self.compute.running.as_mut() else {
            // Input held while a cancelled computation was stopping runs
            // from `poll_compute` once the kernel is free.
            return;
        };
        match r.rx.try_recv() {
            Ok(res) => self.finish_compute(res),
            Err(TryRecvError::Disconnected) => self.lost_compute(),
            Err(TryRecvError::Empty) => {
                let t = r.started.elapsed();
                if t >= LONG_AFTER && !r.warned_long {
                    r.warned_long = true;
                    let label = r.label.clone();
                    log::warn!("{label} is still running after {} s", t.as_secs());
                }
                // Redraw for the elapsed time and to pick the result up.
                ctx.request_repaint_after(if t < SHOW_AFTER {
                    Duration::from_millis(30)
                } else {
                    Duration::from_millis(100)
                });
            }
        }
    }

    fn finish_compute(&mut self, res: WorkerResult) {
        let Some(r) = self.compute.running.take() else {
            return;
        };
        if let Some(h) = r.handle {
            let _ = h.join();
        }
        let secs = r.started.elapsed().as_secs_f64();
        if r.generation != self.doc.generation {
            // The scene it ran on was replaced meanwhile: its result is
            // not for this one.
            log::info!("dropped: {} (the scene was replaced)", r.label);
            (r.done)(self, Err(Ended::Cancelled));
            self.compute.held = None;
            return;
        }
        let out = match res.value {
            Ok(v) => {
                log::info!("computed: {} ({secs:.2} s)", r.label);
                self.note_last(&r.label, "finished", secs);
                Ok((res.scene, v))
            }
            Err(WorkerEnd::Cancelled) => {
                // A cancel that arrived just as the work ended.
                drop(res.scene);
                self.note_last(&r.label, "cancelled", secs);
                Err(Ended::Cancelled)
            }
            Err(WorkerEnd::Failed(f)) => {
                drop(res.scene);
                log::warn!("{} failed: {}", r.label, f.message);
                self.note_last(&r.label, "failed", secs);
                let msg = f.message.clone();
                crate::report::crash::queue(f);
                self.toast(ToastKind::Error, format!("{}: {msg}", r.label));
                Err(Ended::Failed)
            }
        };
        (r.done)(self, out);
        self.run_held();
    }

    /// The UI thread wants the kernel or evaluation for a command: refuse
    /// it, with a toast saying why, unless [`Compute::kernel_free`]. A
    /// superseded view worker is cancelled first (it stops at its next
    /// check). True when refused.
    pub fn refuse_unless_kernel_free(&mut self) -> bool {
        // The hovered line is cancelled for the kernel's sake; it is built
        // again once the kernel is free.
        if self.compute.iso.is_some() {
            self.tool.iso_preview = None;
            self.compute.hover_refresh = true;
        }
        self.compute.drop_iso();
        if self.refuse_if_busy() {
            return true;
        }
        if self.compute.kernel_free() {
            return false;
        }
        self.refusal_toast(S::COMPUTE_PREVIEW_BUSY.to_string());
        true
    }

    /// The worker ended without a result (it can't, short of an abort).
    fn lost_compute(&mut self) {
        if let Some(r) = self.compute.running.take() {
            log::warn!("{} ended without a result", r.label);
            self.toast(
                ToastKind::Error,
                format!("{}: {}", r.label, S::COMPUTE_LOST),
            );
            (r.done)(self, Err(Ended::Failed));
        }
        self.run_held();
    }

    fn note_last(&mut self, label: &str, outcome: &'static str, secs: f64) {
        // Only what the user could have seen running is worth a report
        // line, however it ended (a short cancel or failure does not
        // replace a long run; a failure has its own report).
        if secs >= SHOW_AFTER.as_secs_f64() {
            self.compute.last = Some(LastRun {
                label: label.to_string(),
                outcome,
                secs,
            });
        }
    }

    /// Cancel the running computation (Cancel button, Esc). The document
    /// stays exactly as it was before it started. True if one was running.
    pub fn cancel_compute(&mut self) -> bool {
        let Some(r) = self.compute.running.take() else {
            return false;
        };
        r.cancel.store(true, Ordering::Relaxed);
        let secs = r.started.elapsed().as_secs_f64();
        log::info!("cancelled: {} after {secs:.1} s", r.label);
        self.session.event("cancel_computation");
        self.note_last(&r.label, "cancelled", secs);
        if let Some(handle) = r.handle {
            self.compute.stopping.push(Stopping {
                label: r.label.clone(),
                since: Instant::now(),
                handle,
                logged: false,
            });
        }
        // Held input belonged to what was cancelled.
        self.compute.held = None;
        self.toast(
            ToastKind::Info,
            format!("{} {}", r.label, S::COMPUTE_CANCELLED),
        );
        (r.done)(self, Err(Ended::Cancelled));
        true
    }

    /// Whether the UI thread may read what needs the scene evaluated
    /// (statistics, dormant edits): not while the CAD kernel may be held
    /// ([`Compute::kernel_busy`]) and reading would evaluate, which calls
    /// the kernel and would wait for the computation. Readers then show
    /// what they last read ([`EvalReads`]).
    pub fn may_evaluate(&self) -> bool {
        self.compute.kernel_free()
            || self
                .doc
                .scene
                .as_ref()
                .is_none_or(|s| crate::docstate::guard(|| s.is_evaluated()).unwrap_or(false))
    }

    /// Refuse input that would change the document while a computation
    /// runs: a toast says so (not more than one every 1.5 s). True when
    /// refused.
    pub fn refuse_if_busy(&mut self) -> bool {
        let msg = match self.compute.running() {
            Some((label, _)) => format!("{} {label}. {}", S::COMPUTE_BUSY, S::COMPUTE_BUSY_HINT),
            None if self.compute.kernel_busy() => S::COMPUTE_STOPPING.to_string(),
            None => return false,
        };
        self.refusal_toast(msg);
        true
    }

    fn refusal_toast(&mut self, msg: String) {
        let quiet = self
            .compute
            .last_refusal
            .is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
        if !quiet {
            self.compute.last_refusal = Some(Instant::now());
            self.toast(ToastKind::Info, msg);
        }
    }

    /// Run input held while the last computation ran, once the kernel is
    /// free. The view (and the meshes) are rebuilt for the finished result
    /// first, so the viewport follows every step of a held gesture (a
    /// wheel run, a value drag) instead of waiting for its end.
    fn run_held(&mut self) {
        if self.compute.held.is_none() || !self.compute.kernel_free() {
            return;
        }
        self.ensure_view_data();
        match self.compute.held.take() {
            Some(Held::Segment(ops, coalesce)) => self.apply_segment_ops(ops, coalesce),
            Some(Held::MeshParams(tool)) => self.mesh_params_changed_for(tool),
            None => {}
        }
    }

    /// Hold input for when the running computation ends. True if one is
    /// running (the input is then held, not run).
    pub fn hold_if_busy(&mut self, h: Held) -> bool {
        if !self.compute.kernel_busy() {
            return false;
        }
        self.compute.held = Some(h);
        true
    }

    /// The working indicator over the viewport: what runs, for how long,
    /// and Cancel. Shown once the computation has run [`SHOW_AFTER`].
    pub fn compute_bar(&mut self, ctx: &egui::Context) {
        let Some((label, t)) = self.compute.running() else {
            return;
        };
        if t < SHOW_AFTER {
            return;
        }
        let label = label.to_string();
        let long = t >= LONG_AFTER;
        let held = self.compute.held.is_some();
        let pal = self.pal;
        let rect = if self.view.shown {
            self.view.rect
        } else {
            ctx.content_rect()
        };
        let bottom = self
            .view
            .chip_rect
            .filter(|_| self.view.shown)
            .map(|c| c.top() - 10.0)
            .unwrap_or(rect.bottom() - 16.0)
            .min(if self.in_mesh_mode() {
                rect.bottom() - 56.0
            } else {
                f32::INFINITY
            });
        let mut cancel = false;
        let mut report = false;
        egui::Area::new(egui::Id::new("compute-bar"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(egui::pos2(rect.center().x, bottom))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(pal.panel_raised)
                    .stroke(egui::Stroke::new(
                        1.0,
                        if long { pal.warn } else { pal.accent }.gamma_multiply(0.6),
                    ))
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
                            ui.add(egui::Spinner::new().size(14.0).color(pal.accent));
                            ui.label(
                                RichText::new(format!("{} {label}…", S::COMPUTE_WORKING))
                                    .font(crate::theme::medium(13.5))
                                    .color(pal.text),
                            );
                            ui.label(
                                RichText::new(format!("{:.1} s", t.as_secs_f64()))
                                    .small()
                                    .monospace()
                                    .color(pal.text_dim),
                            );
                            if held {
                                ui.label(
                                    RichText::new(S::COMPUTE_HELD).small().color(pal.text_dim),
                                );
                            }
                            ui.add_space(10.0);
                            if ui
                                .add(
                                    egui::Button::new(S::COMPUTE_CANCEL)
                                        .min_size(egui::vec2(72.0, 26.0)),
                                )
                                .on_hover_text(S::COMPUTE_CANCEL_HINT)
                                .clicked()
                            {
                                cancel = true;
                            }
                        });
                        if long {
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(S::COMPUTE_LONG).small().color(pal.warn));
                                if ui.small_button(S::COMPUTE_REPORT).clicked() {
                                    report = true;
                                }
                            });
                        }
                    });
            });
        if cancel {
            self.cancel_compute();
        }
        if report {
            self.open_report(None, crate::report::ui::Origin::Manual);
        }
    }
}
