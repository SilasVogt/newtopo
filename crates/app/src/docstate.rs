//! The open document: an optional core `Scene` plus app-side bookkeeping
//! (path, revision counter for cache invalidation, saved marker).
//!
//! The core facade may still be partly unimplemented (`todo!()`); every
//! call goes through [`guard`] so an unimplemented engine method shows a
//! toast instead of taking the app down. Remove the guard once the engine
//! is complete.

use newtopo_core::ops::Refusal;
use newtopo_core::scene::Scene;
use newtopo_kernel::CadKernel;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Run engine code, turning a panic into an error message.
pub fn guard<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|e| {
        // A cancel is not a failure: it goes on to `cancel::run`.
        let e = newtopo_core::cancel::resume_if_cancel(e);
        let msg = e
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "engine error".into());
        // Queue it for the problem-report dialog (SPEC §5.11).
        crate::report::crash::caught(&msg);
        if msg.contains("not yet implemented") || msg.contains("not implemented") {
            format!("{} ({msg})", crate::strings::TOAST_ENGINE_MISSING)
        } else {
            msg
        }
    })
}

/// The CAD kernel used for new scenes. Wired by the lead once a kernel
/// constructor exists (API request: `newtopo_kernel::default_kernel()`).
pub fn make_kernel() -> Option<Arc<dyn CadKernel>> {
    Some(newtopo_kernel::default_kernel())
}

#[derive(Debug, Clone, PartialEq)]
pub enum ApplyError {
    NoScene,
    Refused(Refusal),
    Engine(String),
}

impl ApplyError {
    pub fn message(&self) -> String {
        match self {
            ApplyError::NoScene => crate::strings::TOAST_NO_SCENE.into(),
            ApplyError::Refused(r) => r.reason.clone(),
            ApplyError::Engine(e) => e.clone(),
        }
    }
}

/// A document snapshot, compared by identity, for caches of what was read
/// from it. A snapshot never changes (a change makes a new one), and
/// holding it keeps a later snapshot from taking its address.
#[derive(Clone, Debug)]
pub struct DocOf(pub std::sync::Arc<newtopo_core::doc::Document>);

impl DocOf {
    pub fn current(scene: &Scene) -> Self {
        DocOf(scene.doc_arc())
    }

    /// `of` is `Some` and holds this scene's current document.
    pub fn is_current(of: &Option<DocOf>, scene: &Scene) -> bool {
        of.as_ref()
            .is_some_and(|d| std::sync::Arc::ptr_eq(&d.0, &scene.doc_arc()))
    }
}

impl PartialEq for DocOf {
    fn eq(&self, o: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &o.0)
    }
}

#[derive(Default)]
pub struct DocState {
    pub scene: Option<Scene>,
    pub path: Option<PathBuf>,
    /// Bumped on every change; view caches compare against it.
    pub revision: u64,
    /// Bumped whenever the scene is replaced (new, open, close): a
    /// computation started on another scene drops its result.
    pub generation: u64,
    saved_revision: u64,
    /// The document had no unsaved changes when the open preview began, so
    /// discarding the preview leaves it clean again.
    preview_clean: bool,
}

impl DocState {
    pub fn has_scene(&self) -> bool {
        self.scene.is_some()
    }

    pub fn is_dirty(&self) -> bool {
        self.scene.is_some() && self.revision != self.saved_revision
    }

    pub fn mark_saved(&mut self) {
        self.saved_revision = self.revision;
    }

    pub fn bump(&mut self) {
        self.revision += 1;
    }

    /// After a discarded preview: the document is back to what it was when
    /// the preview began, so it is as saved as it was then. `revision`
    /// still moves forward for the view caches.
    fn restore_clean(&mut self) {
        if self.preview_clean {
            self.saved_revision = self.revision;
        }
    }

    pub fn title(&self) -> String {
        match &self.path {
            Some(p) => p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string()),
            None => crate::strings::UNTITLED.to_string(),
        }
    }

    /// Take a fork that a computation changed ([`crate::compute`]) as the
    /// open scene. `changed`: the document changed (view caches rebuild).
    /// A preview the fork opened starts from the document as it is now;
    /// one it closed by discarding leaves the document as saved as it was
    /// when that preview began.
    pub fn adopt(&mut self, scene: Scene, changed: bool) {
        let was_preview = self.in_preview();
        let now_preview = guard(|| scene.in_preview()).unwrap_or(false);
        if !was_preview && now_preview {
            self.preview_clean = !self.is_dirty();
        }
        self.scene = Some(scene);
        if changed {
            self.bump();
        }
    }

    /// After a computation that discarded the open preview: the document
    /// is back to what it was when the preview began.
    pub fn preview_discarded(&mut self) {
        self.restore_clean();
    }

    /// Replace the scene (new, opened or first import).
    pub fn set_scene(&mut self, scene: Scene, path: Option<PathBuf>) {
        self.scene = Some(scene);
        self.generation += 1;
        self.path = path;
        self.bump();
        self.saved_revision = self.revision;
    }

    pub fn close(&mut self) {
        self.scene = None;
        self.generation += 1;
        self.path = None;
        self.bump();
        self.saved_revision = self.revision;
    }

    /// Create an empty scene if none exists (first import).
    pub fn ensure_scene(&mut self) -> Result<&mut Scene, String> {
        if self.scene.is_none() {
            let kernel =
                make_kernel().ok_or_else(|| crate::strings::TOAST_KERNEL_MISSING.to_string())?;
            let scene = guard(|| Scene::new(kernel))?;
            self.scene = Some(scene);
            self.generation += 1;
            self.path = None;
            self.bump();
            // A brand-new scene counts as modified once something is added.
            self.saved_revision = self.revision;
        }
        Ok(self.scene.as_mut().expect("scene"))
    }

    pub fn end_gesture(&mut self) {
        if let Some(scene) = self.scene.as_mut() {
            let _ = guard(|| scene.end_coalesce());
        }
    }

    /// Store mesh-mode edits (SPEC §9.5): one undo step, or with `amend`
    /// a replacement of the last mesh step (a tool redone with new values).
    /// Returns whether the document changed (an amend always counts); a
    /// new step that changes nothing makes no undo step and no revision.
    pub fn set_meshes(
        &mut self,
        changes: Vec<(
            newtopo_kernel::BodyId,
            Option<newtopo_core::meshedit::EditMesh>,
        )>,
        amend: bool,
    ) -> Result<bool, ApplyError> {
        let Some(scene) = self.scene.as_mut() else {
            return Err(ApplyError::NoScene);
        };
        match guard(|| {
            if amend {
                scene.amend_meshes(changes).map(|()| true)
            } else {
                scene.set_meshes(changes)
            }
        }) {
            Ok(Ok(changed)) => {
                if changed {
                    self.bump();
                }
                Ok(changed)
            }
            Ok(Err(r)) => Err(ApplyError::Refused(r)),
            Err(e) => {
                self.bump();
                Err(ApplyError::Engine(e))
            }
        }
    }

    /// Drop the mesh edits of these bodies (one undo step).
    pub fn discard_meshes(
        &mut self,
        bodies: &[newtopo_kernel::BodyId],
    ) -> Result<usize, ApplyError> {
        let Some(scene) = self.scene.as_mut() else {
            return Err(ApplyError::NoScene);
        };
        match guard(|| scene.discard_mesh_edits(bodies)) {
            Ok(Ok(n)) => {
                if n > 0 {
                    self.bump();
                }
                Ok(n)
            }
            Ok(Err(r)) => Err(ApplyError::Refused(r)),
            Err(e) => Err(ApplyError::Engine(e)),
        }
    }

    pub fn can_amend_meshes(&self) -> bool {
        self.scene
            .as_ref()
            .is_some_and(|s| guard(|| s.can_amend_meshes()).unwrap_or(false))
    }

    /// Open a preview (no-op without a scene or if one is open).
    pub fn begin_preview(&mut self) {
        if !self.in_preview() {
            self.preview_clean = !self.is_dirty();
        }
        if let Some(s) = self.scene.as_mut() {
            let _ = guard(|| s.begin_preview());
        }
    }

    pub fn in_preview(&self) -> bool {
        self.scene
            .as_ref()
            .is_some_and(|s| guard(|| s.in_preview()).unwrap_or(false))
    }

    /// Close a preview in which nothing changed (a refused op opened it).
    /// Leaves a preview with real changes alone.
    pub fn close_empty_preview(&mut self) {
        if let Some(s) = self.scene.as_mut()
            && guard(|| s.preview_is_empty()).unwrap_or(false)
        {
            let _ = guard(|| s.cancel_preview());
        }
    }

    /// Keep the previewed changes (one undo step).
    pub fn commit_preview(&mut self) {
        if let Some(s) = self.scene.as_mut() {
            let _ = guard(|| s.commit_preview());
            self.bump();
        }
    }

    pub fn can_undo(&self) -> bool {
        self.scene
            .as_ref()
            .is_some_and(|s| guard(|| s.can_undo()).unwrap_or(false))
    }

    pub fn can_redo(&self) -> bool {
        self.scene
            .as_ref()
            .is_some_and(|s| guard(|| s.can_redo()).unwrap_or(false))
    }

    pub fn save(&mut self, path: &Path) -> Result<(), String> {
        // A preview is never written (SPEC §5.10).
        if self.in_preview() {
            return Err(crate::strings::PREVIEW_PENDING.into());
        }
        let Some(scene) = self.scene.as_mut() else {
            return Err(crate::strings::TOAST_NO_SCENE.into());
        };
        guard(|| scene.save(path))?.map_err(|e| format!("{e:#}"))?;
        self.path = Some(path.to_path_buf());
        self.mark_saved();
        Ok(())
    }

    /// Save a copy without changing the document's path or saved marker.
    pub fn save_copy(&mut self, path: &Path) -> Result<(), String> {
        let Some(scene) = self.scene.as_mut() else {
            return Err(crate::strings::TOAST_NO_SCENE.into());
        };
        guard(|| scene.save_copy(path))?.map_err(|e| format!("{e:#}"))
    }

    /// Store the viewport camera in the document (not an undo step).
    pub fn set_camera(&mut self, c: newtopo_core::doc::Camera) {
        if let Some(scene) = self.scene.as_mut() {
            let _ = guard(|| scene.set_camera(c));
        }
    }

    pub fn open(&mut self, path: &Path) -> Result<(), String> {
        let kernel =
            make_kernel().ok_or_else(|| crate::strings::TOAST_KERNEL_MISSING.to_string())?;
        let scene = guard(|| Scene::load(kernel, path))?.map_err(|e| format!("{e:#}"))?;
        self.set_scene(scene, Some(path.to_path_buf()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_catches_todo() {
        let r: Result<(), String> = guard(|| todo!("engine"));
        assert!(
            r.unwrap_err()
                .contains(crate::strings::TOAST_ENGINE_MISSING)
        );
        assert_eq!(guard(|| 3), Ok(3));
    }

    #[test]
    fn no_scene_degrades() {
        let mut d = DocState::default();
        assert!(!d.is_dirty());
        assert!(!d.can_undo());
        assert!(!d.in_preview());
        assert_eq!(d.title(), crate::strings::UNTITLED);
        assert!(d.ensure_scene().is_ok(), "default kernel available");
    }
}
