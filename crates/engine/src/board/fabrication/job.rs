//! A cooperatively polled fabrication writer and lifecycle preflight over one immutable snapshot.
use super::{Build, Captured, CommandError, EXPORT_FABRICATION, Selection, Session, Value, lifecycle};
use crate::board::work::{Progress, Source};
use serde_json::json;
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};

/// A headless export runs the same continuation to completion. Its only pending points
/// are explicit work boundaries, never I/O or external events.
pub(super) fn finish<F: Future>(writer: F) -> F::Output {
    let mut writer = std::pin::pin!(writer);
    let mut ctx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = writer.as_mut().poll(&mut ctx) {
            return value;
        }
    }
}

type Writer = Pin<Box<dyn Future<Output = Result<Value, CommandError>> + Send>>;

/// Read-only live export. Dropping the job discards its private partial files and scan state.
pub struct FabricationExportJob {
    preflight: lifecycle::Job,
    writer: Option<Writer>,
    completed: usize,
    generated: Option<Result<Value, CommandError>>,
    include_preflight: bool,
}

impl FabricationExportJob {
    /// Authority the host rechecks before it publishes any result.
    pub fn source(&self) -> &Source {
        self.preflight.source()
    }
    /// Completed work units across file generation and lifecycle preflight; monotonic within one job.
    pub fn progress(&self) -> Progress {
        if self.writer.is_some() {
            Progress { stage: "Writing fabrication outputs", completed: self.completed, total: self.completed.saturating_add(1) }
        } else if self.include_preflight {
            let preflight = self.preflight.progress();
            Progress {
                stage: preflight.stage,
                completed: self.completed.saturating_add(preflight.completed),
                total: self.completed.saturating_add(preflight.total),
            }
        } else {
            Progress { stage: "Writing fabrication outputs", completed: self.completed, total: self.completed.max(1) }
        }
    }
    /// Advance up to `budget` cooperative boundaries on the worker, never on the editor.
    pub fn step(&mut self, budget: usize) -> bool {
        if budget == 0 {
            return false;
        }
        let mut remaining = budget;
        if let Some(writer) = &mut self.writer {
            let mut ctx = Context::from_waker(Waker::noop());
            while remaining > 0 {
                remaining -= 1;
                self.completed = self.completed.saturating_add(1);
                if let Poll::Ready(result) = writer.as_mut().poll(&mut ctx) {
                    let failed = result.is_err();
                    self.generated = Some(result);
                    self.writer = None;
                    if failed || !self.include_preflight {
                        return true;
                    }
                    break;
                }
            }
            if self.writer.is_some() {
                return false;
            }
        }
        if self.generated.as_ref().is_some_and(Result::is_err) || !self.include_preflight {
            return true;
        }
        if remaining == 0 {
            return false;
        }
        self.preflight.step(remaining)
    }
    /// Take the completed report once, never returning a partially assembled warning list.
    pub fn take_result(&mut self) -> Option<Result<Value, CommandError>> {
        if self.writer.is_some() {
            return None;
        }
        if self.generated.as_ref()?.is_err() {
            return self.generated.take();
        }
        let warnings = if self.include_preflight { Some(self.preflight.take_report()?.warnings) } else { None };
        let mut report = self.generated.take()?.ok()?;
        if let Some(warnings) = warnings {
            report["preflight_warnings"] = json!(warnings);
        }
        Some(Ok(report))
    }
}

impl Session {
    /// Capture a recipe-free snapshot and configuration; no copper or file generation here.
    pub fn prepare_fabrication_export(&self, params: &Value) -> Result<FabricationExportJob, CommandError> {
        self.validate_project_command(EXPORT_FABRICATION, params)?;
        if super::requested_recipe(params)?.is_some() {
            return Err(CommandError::InvalidParams("Deferred fabrication export does not run saved output recipes.".into()));
        }
        self.fabrication_report_job(params)
    }

    /// Validate the fabrication command exactly as in a headless session, then capture its
    /// source without generating outputs or scanning advisory data on the calling thread.
    pub fn fabrication_report_job(&self, params: &Value) -> Result<FabricationExportJob, CommandError> {
        self.authorize_command(EXPORT_FABRICATION)?;
        self.refuse_stale(EXPORT_FABRICATION, params)?;
        self.validate_project_command(EXPORT_FABRICATION, params)?;
        let read_only = self.scope() == crate::SessionScope::ReadOnly;
        let build = Build::requested(self.open_project()?, params)?;
        let variant = build.variant.map(|build| build.id);
        let skip_unfitted_paste = build.skip_unfitted_paste;
        let archive_name = if super::wants_archive(params) { Some(self.fabrication_archive_name(params)?) } else { None };
        let include_preflight = archive_name.is_none();
        let (preflight, writer): (lifecycle::Job, Writer) = if let Some(recipe) = super::requested_recipe(params)? {
            let capture = self.capture_fabrication_recipe(params, recipe, true)?;
            let preflight = self.lifecycle_job(capture.target()).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
            let snapshot = preflight.source().snapshot.clone();
            let writer = Box::pin(async move {
                let build = Build {
                    variant: variant.and_then(|id| snapshot.assembly_variants().iter().find(|build| build.id == id)),
                    skip_unfitted_paste,
                };
                let generated = capture.generate_for_build(build, false).map_err(CommandError::Unavailable)?;
                match archive_name {
                    Some(name) => {
                        let run = json!(generated.record());
                        let archive = generated.into_archive().map_err(CommandError::Unavailable)?;
                        let mut reply = super::archive_reply(name, &archive, super::MAX_ARCHIVE_REPLY_BYTES)?;
                        reply["run"] = run;
                        Ok(reply)
                    }
                    None => {
                        let record = generated.record();
                        let mut report = json!({
                            "files": generated.files(),
                            "origin": record.origin,
                            "drill_chart": generated.drill_chart(),
                            "drill_census": record.drill_census,
                            "outline": generated.outline(),
                            "manifest": record.manifest,
                            "run": record,
                        });
                        if !generated.panel_findings.is_empty() {
                            report["panel_findings"] = json!(generated.panel_findings);
                        }
                        Ok(report)
                    }
                }
            });
            (preflight, writer)
        } else {
            let (target, content) = self.fabrication_request(params)?;
            let neutral = params.get("neutral_net_names").and_then(Value::as_bool) == Some(true);
            let preflight = self.lifecycle_job(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
            let snapshot = preflight.source().snapshot.clone();
            let writer = Box::pin(async move {
                let view = snapshot.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
                let selection = Selection::output_setup(content.as_ref());
                if read_only {
                    super::pour_missing_fill(view, selection)?;
                }
                let build = Build {
                    variant: variant.and_then(|id| snapshot.assembly_variants().iter().find(|build| build.id == id)),
                    skip_unfitted_paste,
                };
                let captured = Captured::inline(view, selection, build, neutral).await?;
                match archive_name {
                    Some(name) => super::archive_reply(name, &captured.into_archive()?, super::MAX_ARCHIVE_REPLY_BYTES),
                    None => Ok(captured.report()),
                }
            });
            (preflight, writer)
        };
        Ok(FabricationExportJob { preflight, writer: Some(writer), completed: 0, generated: None, include_preflight })
    }
}
