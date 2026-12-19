//! View-local routing review. Selection filters paint only, never the edit being checked.
use crate::{
    PcbApp,
    board_drc::jobs::{Queue, Request},
    canvas_camera::Camera,
};
use egui::{Color32, Rect, Ui};
use pcbcraft_engine::{
    Session,
    board::{
        routing_proposal::{RoutingJob, RoutingJobReport, RoutingProposal},
        view::BoardTarget,
    },
};

#[derive(Debug)]
struct Preview {
    proposal: RoutingProposal,
    nets: Vec<String>,
    selected: Option<usize>,
    runtime_ms: u64,
    report: Option<RoutingJobReport>,
}

#[derive(Debug)]
pub(super) struct Review {
    first: usize,
    pub(super) count: usize,
    offset_mm: f64,
    bridge: bool,
    queue: Queue<RoutingJob>,
    preview: Option<Preview>,
    error: Option<String>,
}

impl Default for Review {
    fn default() -> Self {
        Self { first: 1, count: 1, offset_mm: -2.54, bridge: false, queue: Queue::default(), preview: None, error: None }
    }
}

impl Review {
    fn start(&mut self, session: &Session, target: BoardTarget) -> Result<(), String> {
        let (proposal, run) = session
            .sketch_airwires(target, self.first - 1, self.count, (self.offset_mm * 1e6).round() as i64, self.bridge)
            .map_err(|e| e.to_string())?;
        let mut nets = Vec::new();
        for id in proposal.tracks().map(|t| t.id).chain(proposal.vias().map(|v| v.id)) {
            let net = proposal.net_hint(id).ok_or("Missing sketch net")?;
            if !nets.iter().any(|name| name == net) {
                nets.push(net.to_owned());
            }
        }
        let runtime_ms = run.runtime_ms;
        let job = session.routing_job(proposal.clone(), run).map_err(|e| e.to_string())?;
        self.preview = Some(Preview { proposal, nets, selected: None, runtime_ms, report: None });
        self.queue.submit(Request { id: 1, job });
        Ok(())
    }

    pub(super) fn invalidate(&mut self, session: &Session, target: Option<BoardTarget>) {
        if self.preview.as_ref().is_some_and(|p| Some(p.proposal.authority().target()) != target || !p.proposal.is_current(session)) {
            self.queue.cancel();
            self.preview = None;
            self.error = Some("Board changed. Preview again before applying.".into());
        }
    }

    fn controls(&mut self, ui: &mut Ui, session: &Session, target: BoardTarget) -> bool {
        self.invalidate(session, Some(target));
        if let Some(done) = self.queue.poll()
            && let Some(preview) = &mut self.preview
        {
            match done.report.and_then(|result| result.ok_or_else(|| "Review canceled".to_owned())).and_then(|r| r.map_err(|e| e.to_string())) {
                Ok(report) => preview.report = Some(report),
                Err(error) => self.error = Some(error),
            }
        }
        if self.queue.busy() {
            ui.ctx().request_repaint();
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let Some(preview) = &mut self.preview else {
            ui.label("Sketch accepted airwires in board order, including hidden nets. Top copper, 0.25 mm wide. No obstacle search.");
            ui.horizontal(|ui| {
                let first = ui.label("First airwire");
                ui.add(egui::DragValue::new(&mut self.first).range(1..=1_000_000)).labelled_by(first.id);
                let count = ui.label("Count");
                ui.add(egui::DragValue::new(&mut self.count).range(1..=16)).labelled_by(count.id);
            });
            ui.horizontal(|ui| {
                let offset = ui.label("Alternating offset");
                ui.add(egui::DragValue::new(&mut self.offset_mm).speed(0.1).range(-100.0..=100.0).suffix(" mm")).labelled_by(offset.id);
            });
            ui.checkbox(&mut self.bridge, "Bottom bridge with two through vias per airwire");
            if ui.add_enabled(!self.queue.busy(), egui::Button::new("Preview copper")).clicked() {
                self.error = self.start(session, target).err();
            }
            return false;
        };
        let proposal = &preview.proposal;
        let length: i64 = proposal.tracks().map(|t| t.length_nm()).sum();
        ui.label(format!("{} tracks · {} through vias · {:.3} mm", proposal.tracks().count(), proposal.vias().count(), length as f64 / 1e6));
        ui.label(format!("Sketch: {} ms · Memory and reference limits not measured", preview.runtime_ms));
        ui.label("Overlay includes hidden layers. Filtering does not change Apply.");
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut preview.selected, None, "All nets");
            for (i, net) in preview.nets.iter().enumerate() {
                ui.selectable_value(&mut preview.selected, Some(i), net);
            }
        });
        if let Some(i) = preview.selected {
            let (tracks, vias) = proposal.items_for_net(&preview.nets[i]);
            ui.label(format!("Showing {} tracks and {} vias", tracks.len(), vias.len()));
        }
        if let Some(progress) = self.queue.progress() {
            ui.label(format!("{} · {}/{}", progress.stage, progress.completed, progress.total));
        }
        let mut apply = false;
        if let Some(report) = &preview.report
            && let Some(drc) = report.drc()
        {
            let totals = format!("DRC: {} → {} findings", drc.baseline.total, drc.candidate.total);
            let confirmed = drc.confirmed_new_violations();
            if let Some(findings) = confirmed {
                ui.label(format!("{totals} · {} new", findings.len()));
            } else {
                ui.label(totals);
                ui.label("Incomplete comparison: the DRC list is truncated. Apply is disabled because new findings cannot be determined.");
            }
            let rules = &drc.candidate.rules;
            ui.label(format!(
                "Board rules: {:.3} mm clearance · {:.3} mm minimum width · {} parallel-run limits",
                rules.clearance_nm as f64 / 1e6,
                rules.min_track_width_nm as f64 / 1e6,
                drc.candidate.parallel_runs.len()
            ));
            if !drc.checks_complete() {
                ui.label("Incomplete design check. Check board outline and rule support.");
            }
            if let Some([before, after]) = report.unrouted_before_after() {
                ui.label(format!("Airwires: {before} → {after}"));
            } else {
                ui.label("Remaining connections unavailable");
            }
            ui.label(format!("Not checked: {}", report.unsupported_checks().join(", ")));
            if let Some(findings) = confirmed.filter(|items| !items.is_empty()) {
                egui::ScrollArea::vertical().max_height(100.).show(ui, |ui| {
                    for finding in findings {
                        ui.label(&finding.message);
                    }
                });
            }
            apply = ui.add_enabled(drc.checks_complete() && drc.introduces_no_new_findings(), egui::Button::new("Apply all nets")).clicked();
        }
        if ui.button(if self.queue.busy() { "Cancel review" } else { "Discard preview" }).clicked() {
            self.queue.cancel();
            self.preview = None;
            self.error = None;
            return false;
        }
        apply
    }

    pub(super) fn paint(&self, p: &egui::Painter, camera: &Camera, rect: Rect) {
        let Some(preview) = &self.preview else { return };
        let proposal = &preview.proposal;
        let visible = |id| preview.selected.is_none_or(|i| proposal.net_hint(id) == Some(preview.nets[i].as_str()));
        let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
        let color = Color32::from_rgba_unmultiplied(50, 230, 255, 200);
        for track in proposal.tracks().filter(|t| visible(t.id)) {
            p.line_segment(
                [camera.screen(track.start, rect), camera.screen(track.end, rect)],
                egui::Stroke::new((track.width_nm as f32 * scale).max(2.), color),
            );
        }
        for via in proposal.vias().filter(|v| visible(v.id)) {
            let center = camera.screen(via.at, rect);
            p.circle_filled(center, (via.diameter_nm as f32 * scale / 2.).max(4.), color);
            p.circle_filled(center, (via.drill_nm as f32 * scale / 2.).max(2.), Color32::BLACK);
        }
    }
}

impl PcbApp {
    pub(super) fn routing_review_window(&mut self, ui: &Ui) -> Rect {
        let enabled = matches!(self.dialog, crate::Dialog::None)
            && !self.files.busy()
            && !self.project_action_pending()
            && !self.views.active.board.editing_footprint()
            && !self.views.active.board.tracks.committing();
        let view = &mut self.views.active;
        let id = view.id();
        let Some(target) = view.board.target else { return Rect::NOTHING };
        let Some(review) = &mut view.board.routing_review else { return Rect::NOTHING };
        let mut open = true;
        let mut apply = false;
        let window = egui::Window::new("Routing review")
            .id(egui::Id::unique(("routing_review", id)))
            .open(&mut open)
            .collapsible(false)
            .default_width(355.)
            .vscroll(true)
            .show(ui.ctx(), |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    apply = review.controls(ui, &self.session, target);
                });
            });
        if open
            && enabled
            && apply
            && let Some(report) = review.preview.as_ref().and_then(|p| p.report.as_ref())
        {
            match report.apply(&mut self.session) {
                Ok(_) => {
                    open = false;
                    self.message = None;
                }
                Err(error) => review.error = Some(error.to_string()),
            }
        }
        if !open {
            review.queue.cancel();
            view.board.routing_review = None;
            self.views.sync(&self.session);
            self.repaint_editors(ui.ctx());
        }
        window.map_or(Rect::NOTHING, |w| w.response.rect)
    }
}
