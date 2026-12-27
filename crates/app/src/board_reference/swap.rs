//! Revision-bound swap review in the board reference properties.

use super::{Action, Edit, Value};
use crate::board_drc::jobs::Queue;
use pcbcraft_chrome::{properties, units};
use pcbcraft_engine::TerminalSwapJob;

#[derive(Debug, Default)]
pub(super) struct SwapDraft {
    gate: bool,
    allow_routed: bool,
    from: String,
    to: String,
    pub(super) review: Option<Value>,
    pub(super) queue: Queue<TerminalSwapJob>,
    pub(super) pending: bool,
}

impl SwapDraft {
    /// Return only the capability produced by a successful review of the current inputs.
    fn token(&self) -> Option<String> {
        Some(self.review.as_ref()?.get("plan_token")?.as_str()?.to_owned())
    }
}

/// Review stable unit or terminal IDs in a scrollable form; editing any input invalidates Apply.
pub(super) fn show(ui: &mut egui::Ui, edit: &mut Edit, enabled: bool, body_height: f32) -> Option<Action> {
    egui::ScrollArea::vertical()
        .id_salt("terminal_swap")
        .max_height(body_height)
        .show(ui, |ui| {
            let draft = edit.swap.as_mut()?;
            ui.label("Exchange two terminals or units from the same group in the pinned symbol. Review the pad connections before applying.");
            let changed = ui.checkbox(&mut draft.gate, "Swap gates (units)").changed()
                | ui.checkbox(&mut draft.allow_routed, "Include routed connections").changed()
                | properties::text(ui, "First ID", &mut draft.from).changed()
                | properties::text(ui, "Second ID", &mut draft.to).changed();
            if changed {
                let old_token = draft.token();
                draft.queue.cancel();
                draft.pending = false;
                draft.review = None;
                edit.error = None;
                if let Some(token) = old_token {
                    return Some(Action::CancelSwap { token });
                }
            }
            if ui.button("Discard swap proposal").clicked() {
                let token = draft.token();
                edit.swap = None;
                edit.error = None;
                return token.map(|token| Action::CancelSwap { token });
            }
            if draft.pending {
                ui.label("Preparing swap review…");
            }
            if ui
                .add_enabled(enabled && !draft.queue.busy() && !draft.from.is_empty() && !draft.to.is_empty(), egui::Button::new("Preview swap"))
                .clicked()
            {
                edit.error = None;
                return Some(Action::PreviewSwap {
                    source: edit.source,
                    footprint: edit.footprint.clone(),
                    gate: draft.gate,
                    from: draft.from.clone(),
                    to: draft.to.clone(),
                    allow_routed: draft.allow_routed,
                });
            }
            if let Some(change) = draft.review.as_ref().and_then(|review| review.get("changes")?.get(0)) {
                let text = |key: &str| change.get(key).and_then(Value::as_str).unwrap_or_default();
                ui.strong(format!("{} {}: {} ↔ {}", text("reference"), text("kind"), text("from"), text("to")));
                let partial = change.get("length_estimate_partial").and_then(Value::as_bool).unwrap_or(false);
                if let Some(saved_nm) = change.get("estimated_length_saved_nm").and_then(Value::as_i64) {
                    let suffix = if partial { " (partial)" } else { "" };
                    let summary = if saved_nm >= 0 {
                        format!("Estimated length saved: {}{suffix}", units::label(saved_nm, edit.unit))
                    } else {
                        format!("Estimated length change: +{} longer{suffix}", units::label(saved_nm.saturating_neg(), edit.unit))
                    };
                    ui.label(summary);
                }
                if let Some(missing) = change.get("missing_endpoints").and_then(Value::as_array) {
                    for endpoint in missing {
                        let part = endpoint.get("part_instance").and_then(Value::as_str).unwrap_or("?");
                        let terminal = endpoint.get("terminal").and_then(Value::as_str).unwrap_or("?");
                        let reason = endpoint.get("reason").and_then(Value::as_str).unwrap_or("missing");
                        let label = format!("Missing counterpart: {part} terminal {terminal} ({reason})");
                        ui.label(&label).on_hover_text(label);
                    }
                }
                if change.get("touches_routed_copper").and_then(Value::as_bool).unwrap_or(false) {
                    ui.label("Touches routed copper; existing routing is left unchanged.");
                }
                if let Some(pads) = change.get("pads").and_then(Value::as_array) {
                    for row in pads {
                        let pad = row.get("pad").and_then(Value::as_str).unwrap_or("?");
                        let before = row.get("before_net").and_then(Value::as_str).unwrap_or("Unconnected");
                        let after = row.get("after_net").and_then(Value::as_str).unwrap_or("Unconnected");
                        let before_nc = row.get("before_no_connect").and_then(Value::as_bool).unwrap_or(false);
                        let after_nc = row.get("after_no_connect").and_then(Value::as_bool).unwrap_or(false);
                        let nc = match (before_nc, after_nc) {
                            (true, false) => " (no-connect: marked → unmarked)",
                            (false, true) => " (no-connect: unmarked → marked)",
                            (true, true) => " (no-connect: marked)",
                            (false, false) => "",
                        };
                        let details = format!("Pad {pad}: {before} → {after}{nc}");
                        ui.label(&details).on_hover_text(details);
                    }
                }
            }
            let token = draft.token();
            let apply = ui.add_enabled(enabled && token.is_some(), pcbcraft_chrome::settings::action_button("Apply swap", true)).clicked();
            if let Some(error) = &edit.error {
                ui.label(error);
            }
            token.filter(|_| apply).map(|token| Action::ApplySwap { source: edit.source, token })
        })
        .inner
}
