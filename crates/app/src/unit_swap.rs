//! Revision-bound chooser and snapshot preparation for a schematic unit exchange.

use crate::{Dialog, PcbApp, ViewInput};
use pcbcraft_chrome::{automation, controls, shell};
use pcbcraft_engine::{PreparedUnitSwap, Project, schematic::SymbolPlacement};
use serde_json::{Value, json};

#[cfg(not(target_arch = "wasm32"))]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

/// One occupied slot per editor, held until actual worker exit even if the dialog is closed.
#[derive(Debug, Default)]
pub(super) struct Worker {
    #[cfg(not(target_arch = "wasm32"))]
    occupied: Arc<AtomicBool>,
}

#[cfg(not(target_arch = "wasm32"))]
struct Permit(Arc<AtomicBool>);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Debug)]
pub(super) struct Pending<T> {
    #[cfg(not(target_arch = "wasm32"))]
    result: mpsc::Receiver<T>,
    #[cfg(target_arch = "wasm32")]
    result: Option<T>,
}

impl Worker {
    /// Wait until any in-flight native worker finishes and releases its slot (tests only).
    #[cfg(test)]
    pub(super) fn wait_idle(&self, timeout: std::time::Duration) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let until = std::time::Instant::now() + timeout;
            while self.occupied.load(Ordering::Acquire) {
                assert!(std::time::Instant::now() < until, "unit swap worker did not release its slot");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = timeout;
    }

    /// Run native work from immutable inputs. The browser caller first checks its work budget.
    pub(super) fn start<T: Send + 'static>(
        &self,
        ctx: &egui::Context,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<Pending<T>, pcbcraft_engine::CommandError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            use pcbcraft_engine::CommandError;
            if self.occupied.swap(true, Ordering::AcqRel) {
                return Err(CommandError::Unavailable("A unit swap is still preparing; try again when it finishes.".into()));
            }
            let permit = Permit(self.occupied.clone());
            let ctx = ctx.clone();
            let (send, result) = mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("pcbcraft-unit-swap".into())
                .spawn(move || {
                    let value = work();
                    drop(permit);
                    let _ = send.try_send(value);
                    ctx.request_repaint();
                })
                .map_err(|error| CommandError::Unavailable(format!("Could not start unit swap preparation: {error}")))?;
            Ok(Pending { result })
        }
        #[cfg(target_arch = "wasm32")]
        {
            ctx.request_repaint();
            Ok(Pending { result: Some(work()) })
        }
    }
}

impl<T> Pending<T> {
    /// Return without waiting, including a terminal error if the worker exited without output.
    pub(super) fn take(&mut self) -> Option<Result<T, String>> {
        #[cfg(not(target_arch = "wasm32"))]
        match self.result.try_recv() {
            Ok(result) => Some(Ok(result)),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err("Unit swap preparation stopped.".into())),
        }
        #[cfg(target_arch = "wasm32")]
        self.result.take().map(Ok)
    }
}

#[derive(Debug)]
struct Slot {
    label: String,
    part_instance: String,
    unit: String,
    address: Value,
}

impl Slot {
    /// Capture the stable slot address rather than the display label shown in the dialog.
    fn new(symbol: &SymbolPlacement, label: String) -> Self {
        let part_instance = symbol.component_id();
        let unit = symbol.unit_id().to_owned();
        Self { label, address: json!({"part_instance":part_instance,"unit":unit}), part_instance, unit }
    }
}

#[derive(Debug)]
struct Choices {
    a: Slot,
    choices: Vec<Slot>,
}

/// List the compatible-definition destinations from the captured document, never the active editor.
fn choices(project: &Project, sheet: pcbcraft_engine::SheetTarget, id: &str) -> Result<Choices, String> {
    let source_sheet = sheet;
    let sheet = project.for_sheet(sheet).ok_or("The source sheet is not open.")?;
    let symbol =
        sheet.symbols().iter().find(|s| s.id() == id && s.definition.units().len() > 1).ok_or("Select one placed multi-unit symbol to swap.")?;
    let a = Slot::new(symbol, symbol.display_reference(&sheet.reference(symbol)));
    let mut choices = Vec::new();
    let owner = symbol.component_id();
    for info in project.sheets() {
        let Some(candidate) = project.for_sheet(info.target) else { continue };
        for other in candidate.symbols().iter().filter(|s| s.component_id() == owner && s.unit_id() != symbol.unit_id()) {
            choices.push((
                info.target != source_sheet,
                Slot::new(other, format!("{} — {}", other.display_reference(&candidate.reference(other)), info.name)),
            ));
        }
    }
    choices.sort_by(|(off_a, a), (off_b, b)| off_a.cmp(off_b).then_with(|| a.label.cmp(&b.label)));
    Ok(Choices { a, choices: choices.into_iter().map(|(_, slot)| slot).collect() })
}

#[derive(Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    source_id: Option<(pcbcraft_engine::SheetTarget, String)>,
    loading: Option<Pending<Result<Choices, String>>>,
    choices: Option<Choices>,
    selected: Option<usize>,
    preparing: Option<Pending<Result<PreparedUnitSwap, pcbcraft_engine::CommandError>>>,
    preview: Option<PreparedUnitSwap>,
    error: Option<String>,
}

impl Edit {
    /// Named cancel target published by the Swap Units dialog.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("swap_units:{}:cancel", self.source.view().0)
    }

    /// Adopt finished results for the dialog's current selection, or display a terminal refusal.
    fn update(&mut self) {
        if let Some(result) = self.loading.as_mut().and_then(Pending::take) {
            self.loading = None;
            match result.and_then(|r| r) {
                Ok(choices) => self.choices = Some(choices),
                Err(error) => self.error = Some(error),
            }
        }
        if let Some(result) = self.preparing.as_mut().and_then(Pending::take) {
            self.preparing = None;
            match result.and_then(|r| r.map_err(|e| e.to_string())) {
                Ok(ready) => self.preview = Some(ready),
                Err(error) => self.error = Some(error),
            }
        }
    }
}

impl PcbApp {
    /// Capture a view's revision and list matching placements without traversing the native editor frame.
    pub(super) fn begin_unit_swap(&mut self, id: &str) {
        let Some(source) = self.views.active.input(&self.session) else { return };
        let Some(crate::editor_view::DocumentTarget::Sheet(sheet)) = self.views.active.target() else { return };
        self.dialog = Dialog::SwapUnits(Box::new(Edit {
            source,
            source_id: Some((sheet, id.to_owned())),
            loading: None,
            choices: None,
            selected: None,
            preparing: None,
            preview: None,
            error: None,
        }));
    }

    /// Render only visible rows. Arrow keys preview a choice, Enter applies, and Escape cancels.
    pub(super) fn unit_swap_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.active.accepts(edit.source, &self.session);
        if current {
            if let Some((sheet, id)) = edit.source_id.take()
                && let Some(project) = self.session.snapshot()
            {
                if cfg!(target_arch = "wasm32") && !project.fits_browser_unit_swap_budget() {
                    edit.error = Some("This project exceeds the browser unit-swap budget. Open it in the desktop app to swap units.".into());
                } else {
                    match self.unit_swap_worker.start(ctx, move || choices(&project, sheet, &id)) {
                        Ok(loading) => edit.loading = Some(loading),
                        Err(error) => edit.error = Some(error.to_string()),
                    }
                }
            }
            edit.update();
        }
        let busy = edit.loading.is_some() || edit.preparing.is_some();
        if current && busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(8));
        }
        let scope = format!("swap_units:{}", edit.source.view().0);
        let (mut picked, mut apply, mut cancel) = (None, false, false);
        let closing = shell::dialog(ctx, "swap_units", "Swap Units", |ui| {
            use egui::{Key, Modifiers};
            cancel = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            if !current {
                ui.label("The document changed. Close this dialog and choose the units again.");
            } else if let Some(choices) = &edit.choices {
                ui.label(format!("Exchange {} with another placed unit.", choices.a.label));
                if choices.choices.is_empty() {
                    ui.label("Place another unit of this component before swapping.");
                } else {
                    ui.label("Use Up or Down to choose, Enter to swap, or Esc to cancel.");
                    let last = choices.choices.len() - 1;
                    let keyboard = if busy {
                        None
                    } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
                        Some(edit.selected.map_or(0, |i| (i + 1).min(last)))
                    } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
                        Some(edit.selected.unwrap_or(0).saturating_sub(1))
                    } else {
                        None
                    };
                    picked = keyboard.filter(|index| Some(*index) != edit.selected);
                    let mut area = egui::ScrollArea::vertical().max_height(180.);
                    let row_height = ui.spacing().interact_size.y;
                    if let Some(index) = keyboard {
                        area = area.vertical_scroll_offset(index.saturating_sub(2) as f32 * (row_height + ui.spacing().item_spacing.y));
                    }
                    area.show_rows(ui, row_height, choices.choices.len(), |ui, rows| {
                        for index in rows {
                            let Some(choice) = choices.choices.get(index) else { continue };
                            let response = ui.add_enabled(!busy, egui::Button::selectable(edit.selected == Some(index), &choice.label).truncate());
                            automation::publish(ui, &response, format!("{scope}:choice:{}:{}", choice.part_instance, choice.unit));
                            if response.on_hover_text(&choice.label).clicked() {
                                picked = Some(index);
                            }
                        }
                    });
                    if let Some(preview) = &edit.preview {
                        show_preview(ui, preview.changes());
                    }
                }
            }
            if current && busy {
                ui.label("Preparing unit swap…");
            }
            if current && let Some(error) = &edit.error {
                ui.label(shell::error(error));
            }
            let can_apply = current && !busy && edit.preview.is_some();
            ui.horizontal(|ui| {
                apply = controls::named_button(ui, can_apply, "Swap", format!("{scope}:swap")).clicked();
                cancel |= controls::named_button(ui, true, "Cancel", format!("{scope}:cancel")).clicked();
            });
            apply |= can_apply && !cancel && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        });
        if closing || cancel {
            return;
        }
        if !current {
            edit.loading = None;
            edit.preparing = None;
            edit.preview = None;
        } else if let Some(index) = picked
            && let Some(choices) = &edit.choices
            && let Some(choice) = choices.choices.get(index)
        {
            edit.selected = Some(index);
            edit.preview = None;
            edit.error = None;
            let params = json!({"a":choices.a.address,"b":choice.address,"dry_run":true,"expected_revision":edit.source.revision});
            match self.session.unit_swap_job(&params).and_then(|job| self.unit_swap_worker.start(ctx, move || job.prepare())) {
                Ok(preparing) => edit.preparing = Some(preparing),
                Err(error) => edit.error = Some(error.to_string()),
            }
        } else if apply && let Some(ready) = edit.preview.take() {
            self.file_notice = None;
            self.message = self.session.finish_unit_swap(ready, true).err().map(|error| error.to_string());
            self.views.sync(&self.session);
            self.repaint_editors(ctx);
            return;
        }
        self.dialog = Dialog::SwapUnits(edit);
    }
}

/// Display the preview's two pin maps before offering the single committing action.
fn show_preview(ui: &mut egui::Ui, changes: &[Value]) {
    egui::ScrollArea::vertical().id_salt("pin_changes").max_height(120.).show(ui, |ui| {
        for change in changes {
            for pair in change["pad_changes"].as_array().into_iter().flatten() {
                ui.label(format!(
                    "Pin {} → {}: pads {} → {}",
                    pair["from_pin"].as_str().unwrap_or_default(),
                    pair["to_pin"].as_str().unwrap_or_default(),
                    pair["from_pads"],
                    pair["to_pads"]
                ));
            }
            let remaps: Vec<_> = change["remapped_terminals"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(from, to)| Some(format!("{from} → {}", to.as_str()?)))
                .collect();
            if !remaps.is_empty() {
                ui.label(format!(
                    "{} → {} pins: {}",
                    change["from_unit"].as_str().unwrap_or(""),
                    change["to_unit"].as_str().unwrap_or(""),
                    remaps.join(", ")
                ));
            }
        }
    });
    ui.label("Wires stay in place. Review any PCB net changes separately.");
}
