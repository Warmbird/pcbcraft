//! A movable, resizable report that stays open beside the canvas, with collapsible groups of
//! full-width rows drawn like the Update PCB report. It dims and blocks nothing behind it.
use crate::{
    Tokens, catalog,
    pcb_update::{Kind, group_heading, paint_glyph},
};
use egui::{Align, Context, Galley, Id, Layout, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2};
use solidcraft_ui_kit as kit;
use std::{collections::BTreeSet, sync::Arc};

/// The size a report opens with, and the smallest one it can be resized to.
const DEFAULT_SIZE: Vec2 = vec2(540.0, 620.0);
const MIN_SIZE: Vec2 = vec2(300.0, 260.0);
/// Rows this close to the visible part are drawn too, so Tab can move on to them.
const OVERSCAN: f32 = 96.0;

/// How the window was used in this pass.
#[derive(Clone, Copy, Debug)]
pub struct Shown {
    /// The header's close button was clicked.
    pub close: bool,
    /// Where the window was drawn.
    pub rect: Rect,
    /// This pass only measured the window; nothing was painted.
    pub sizing: bool,
    /// Whether a press in this pass landed on the window, when there was one.
    pub pressed: Option<bool>,
    /// A control in the window has keyboard focus.
    pub focused: bool,
}

/// Show the window over the canvas and below menus and modals. The header and footer stay fixed
/// around `body`, and dragging either of them moves the window. `raise` brings it to the front.
#[allow(clippy::too_many_arguments)]
pub fn show<T>(
    ctx: &Context,
    id: &str,
    title: &str,
    enabled: bool,
    raise: bool,
    state: &mut T,
    body: impl FnOnce(&mut Ui, &mut T),
    footer: impl FnOnce(&mut Ui, &mut T),
) -> Shown {
    let t = Tokens::get();
    let id = Id::unique(id);
    let footer_key = id.with("footer_height");
    let screen = ctx.content_rect();
    // Leave half of a narrow screen to the canvas, so a finding can be shown beside the report.
    let size = vec2(DEFAULT_SIZE.x.min(screen.width() / 2.0).max(MIN_SIZE.x), DEFAULT_SIZE.y);
    let (mut close, mut sizing) = (false, false);
    let window = egui::Window::new(format!("{title} report"))
        .id(id)
        .title_bar(false)
        .collapsible(false)
        .resizable(true)
        .fade_in(false)
        .enabled(enabled)
        .frame(kit::navigation_popup_frame().inner_margin(0))
        .min_size(MIN_SIZE)
        .default_size(size)
        .default_pos(pos2(screen.right() - size.x - t.space_24, screen.top() + t.control_height * 6.0))
        .show(ctx, |ui| {
            sizing = ui.is_sizing_pass() || !ui.is_visible();
            if ui.is_sizing_pass() {
                ctx.request_discard("report window sizing pass");
            }
            // The window grows to fit its content, so the content takes exactly the size it has.
            let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
            let mut header = ui.new_child(UiBuilder::new().id_salt("report_header").max_rect(area));
            let top = kit::scope(&mut header, |ui| {
                let (header, clicked) = catalog::form_header(ui, title);
                close = clicked;
                header.bottom()
            });
            let footer_height = ctx.data(|data| data.get_temp::<f32>(footer_key)).unwrap_or(t.form_footer_height);
            let split = (area.bottom() - footer_height).max(top);

            let body_rect = Rect::from_min_max(pos2(area.left(), top), pos2(area.right(), split));
            // Take drags over the body, so only the header and footer move the window.
            ui.interact(body_rect, id.with("body"), Sense::DRAG);
            let inner = body_rect.shrink2(vec2(t.space_12, t.space_8));
            let mut content = ui.new_child(UiBuilder::new().id_salt("report_body").max_rect(inner));
            content.set_clip_rect(ui.clip_rect().intersect(inner));
            body(&mut content, state);

            ui.painter().hline(area.x_range(), split, Stroke::new(1.0, t.dialog_rule));
            let bar = Rect::from_min_max(pos2(area.left(), split), area.max).shrink2(vec2(t.space_12, t.space_8));
            let mut actions = ui.new_child(UiBuilder::new().id_salt("report_footer").max_rect(bar));
            actions.horizontal_wrapped(|ui| footer(ui, state));
            // A narrow window wraps the actions, so their height is known only once drawn.
            let used = actions.min_rect().height() + 2.0 * t.space_8;
            if !sizing && (used - footer_height).abs() > 0.5 {
                ctx.data_mut(|data| data.insert_temp(footer_key, used));
                ctx.request_discard("report footer height changed");
            }
        });
    let Some(window) = window else {
        return Shown { close, rect: Rect::NOTHING, sizing, pressed: None, focused: false };
    };
    let layer = window.response.layer_id;
    if raise {
        ctx.move_to_top(layer);
    }
    let press = ctx.input(|input| if input.pointer.any_pressed() { input.pointer.interact_pos() } else { None });
    let focused = ctx.memory(|memory| memory.focused()).and_then(|id| ctx.read_response(id)).is_some_and(|response| response.layer_id == layer);
    Shown { close, rect: window.response.rect, sizing, pressed: press.map(|at| ctx.layer_id_at(at) == Some(layer)), focused }
}

/// One group of rows. The count is the exact total, which can exceed the rows listed.
#[derive(Clone, Debug)]
pub struct Group {
    /// Stable automation suffix, as in `SCOPE:group:KEY`.
    pub key: &'static str,
    /// Heading text.
    pub title: &'static str,
    /// Severity mark drawn on each row.
    pub kind: Kind,
    /// Exact number of records, listed or not.
    pub total: usize,
    /// What the list leaves out, when it is cut short.
    pub note: Option<String>,
    /// The caller's indices of the rows listed.
    pub rows: Vec<usize>,
}

/// What one row says. Every text wraps to the full width.
#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    /// The finding itself, which is the row's accessible name.
    pub text: &'a str,
    /// A dim line below it.
    pub note: Option<&'a str>,
    /// Where the current row's finding is, shown only on that row.
    pub detail: Option<&'a str>,
    /// Clicking the text selects the row.
    pub selectable: bool,
    /// Reserve a line for the caller's buttons.
    pub actions: bool,
}

/// Collapsed groups and measured row heights. Scrolling, selecting and new results keep the
/// collapsed groups.
#[derive(Clone, Debug, Default)]
pub struct ListState {
    collapsed: BTreeSet<&'static str>,
    heights: Vec<f32>,
    measured: Option<(u64, u32, u32)>,
    current: Option<usize>,
    focused: Option<Id>,
}

/// The rows to draw and which of them is current. `generation` changes with the rows.
#[derive(Clone, Copy, Debug)]
pub struct List<'a> {
    /// Automation prefix of the group headings.
    pub scope: &'a str,
    /// Summary lines above the groups, scrolling with them.
    pub lines: &'a [String],
    /// Groups in display order; empty ones are left out.
    pub groups: &'a [Group],
    /// Total number of rows the groups index.
    pub rows: usize,
    /// Identifies these rows, so their heights are measured once per width.
    pub generation: u64,
    /// The row shown as current.
    pub current: Option<usize>,
    /// Whether rows can be selected. Outdated rows stay readable in dim ink.
    pub enabled: bool,
}

/// Draw the list in the remaining space and return the row whose text was clicked. Only rows in
/// or near the visible part are drawn; the others keep their measured space.
pub fn list<'a>(
    ui: &mut Ui,
    state: &mut ListState,
    list: List<'_>,
    entry: impl Fn(usize) -> Entry<'a>,
    mut actions: impl FnMut(&mut Ui, usize),
) -> Option<usize> {
    let t = Tokens::get();
    let mut clicked = None;
    // A solid bar takes its own gutter instead of floating over row text and buttons.
    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
    egui::ScrollArea::vertical().id_salt((list.scope, "rows")).auto_shrink([false, false]).show(ui, |ui| {
        crate::workspace::describe_scroll_viewport(ui);
        let width = ui.available_width().max(0.0);
        let key = (list.generation, width.to_bits(), ui.ctx().pixels_per_point().to_bits());
        let measure = |index: usize| RowLayout::new(ui, &entry(index), width, list.enabled).height;
        if state.measured != Some(key) || state.heights.len() != list.rows {
            state.heights = (0..list.rows).map(measure).collect();
            state.measured = Some(key);
        } else if state.current != list.current {
            // Only the rows that lose and gain the place line change height.
            for index in [state.current, list.current].into_iter().flatten().filter(|index| *index < list.rows) {
                state.heights[index] = measure(index);
            }
        }
        state.current = list.current;
        let focus = ui.ctx().memory(|memory| memory.focused());
        let focus_moved = focus != state.focused;
        state.focused = focus;
        ui.push_id("summary", |ui| {
            ui.spacing_mut().item_spacing.y = t.space_4;
            for line in list.lines {
                ui.add(egui::Label::new(crate::shell::dim(line.as_str())).wrap());
            }
        });
        ui.spacing_mut().item_spacing.y = 0.0;
        for group in list.groups.iter().filter(|group| group.total > 0 || !group.rows.is_empty()) {
            ui.push_id(group.key, |ui| {
                let mut open = !state.collapsed.contains(group.key);
                group_heading(ui, list.scope, group.title, group.key, group.total, &mut open);
                if !open {
                    state.collapsed.insert(group.key);
                    return;
                }
                state.collapsed.remove(group.key);
                if let Some(note) = &group.note {
                    ui.add(egui::Label::new(crate::shell::dim(note.as_str())).wrap());
                }
                for &index in &group.rows {
                    let rect = Rect::from_min_size(ui.cursor().min, vec2(width, state.heights[index]));
                    if !ui.clip_rect().expand2(vec2(0.0, OVERSCAN)).intersects(rect) {
                        ui.allocate_space(rect.size());
                        continue;
                    }
                    ui.push_id(("row", index), |ui| {
                        if row(ui, rect, &entry(index), group.kind, list.current == Some(index), list.enabled, |ui| actions(ui, index)) {
                            clicked = Some(index);
                        }
                        let focused = focus.and_then(|id| ui.ctx().read_response(id));
                        if focus_moved && focused.is_some_and(|control| control.layer_id == ui.layer_id() && rect.contains_rect(control.rect)) {
                            ui.scroll_to_rect(rect, None);
                        }
                    });
                }
            });
        }
    });
    clicked
}

/// The wrapped texts of one row and the height they need with its line of buttons.
struct RowLayout {
    texts: [Option<Arc<Galley>>; 3],
    left: f32,
    actions: f32,
    height: f32,
}

impl RowLayout {
    fn new(ui: &Ui, entry: &Entry<'_>, width: f32, enabled: bool) -> Self {
        let t = solidcraft_theme::Tokens::get();
        let indent = t.form_section_icon_size + t.form_gap_y;
        let left = indent * 2.0;
        let body = egui::TextStyle::Body.resolve(ui.style());
        let small = egui::FontId::proportional(Tokens::get().font_small);
        let ink = if enabled { t.form_ink } else { t.form_dim };
        let wrap = (width - left - t.space_4).max(0.0);
        let layout = |text: &str, font, ink| ui.ctx().fonts_mut(|fonts| fonts.layout(text.to_owned(), font, ink, wrap));
        let texts = [
            Some(layout(entry.text, body, ink)),
            entry.detail.map(|text| layout(text, small.clone(), ink)),
            entry.note.map(|text| layout(text, small, t.form_dim)),
        ];
        let actions = if entry.actions { t.control_height.max(t.form_button_height) + t.space_4 } else { 0.0 };
        let text: f32 = texts.iter().flatten().map(|galley| galley.size().y).sum();
        Self { texts, left, actions, height: (text + 2.0 * t.space_4).max(t.control_height) + actions }
    }
}

/// One row: severity mark, wrapped text, the current row's place, a note, then its buttons.
/// The text selects the row by pointer only; the buttons are its keyboard stops.
fn row(ui: &mut Ui, rect: Rect, entry: &Entry<'_>, kind: Kind, current: bool, enabled: bool, actions: impl FnOnce(&mut Ui)) -> bool {
    let t = solidcraft_theme::Tokens::get();
    let layout = RowLayout::new(ui, entry, rect.width(), enabled);
    let hit = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - layout.actions));
    let id = ui.scope_id().with("text");
    let sense = if enabled && entry.selectable { Sense::CLICK } else { Sense::hover() };
    let response = ui.interact(hit, id, sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, enabled, entry.text));
    ui.ctx().accesskit_node_builder(id, |node| node.set_selected(current));
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(rect));
    if current {
        painter.rect_filled(rect, t.radius_sm, Tokens::get().selected_bg);
        painter.rect_stroke(rect, t.radius_sm, Stroke::new(1.0, t.form_primary), StrokeKind::Inside);
    } else if response.hovered() && sense == Sense::CLICK {
        painter.rect_filled(hit, t.radius_sm, t.hover);
    }
    let mut top = rect.top() + t.space_4;
    for (index, (text, galley)) in [Some(entry.text), entry.detail, entry.note].into_iter().zip(layout.texts).enumerate() {
        let (Some(text), Some(galley)) = (text, galley) else { continue };
        let place = Rect::from_min_size(pos2(rect.left() + layout.left, top), galley.size());
        if index == 0 {
            let line = galley.rows.first().map_or(galley.size().y, |row| row.height());
            paint_glyph(ui, pos2(rect.left() + layout.left - t.form_section_icon_size / 2.0 - t.form_gap_y, top + line / 2.0), kind);
        } else {
            ui.interact(place, id.with(index), Sense::hover()).widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, enabled, text));
        }
        top = place.bottom();
        painter.galley(place.min, galley, t.form_ink);
    }
    if entry.actions {
        let line = Rect::from_min_max(pos2(rect.left() + layout.left, hit.bottom()), pos2(rect.right() - t.space_4, rect.bottom() - t.space_4));
        ui.scope_builder(UiBuilder::new().max_rect(line).layout(Layout::left_to_right(Align::Center)), actions);
    }
    ui.advance_cursor_after_rect(rect);
    let response = if sense == Sense::CLICK { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response };
    response.clicked()
}
