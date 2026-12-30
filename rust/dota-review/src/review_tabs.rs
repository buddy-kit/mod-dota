//! Match-review navigation: sections, child views and local filters share one
//! interaction contract while retaining distinct visual levels.
use crate::theme;
use egui::{
    self, Button, Color32, Response, RichText, Stroke, Ui, Vec2, WidgetInfo, WidgetType, pos2, vec2,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    Section,
    View,
    Filter,
}
impl Level {
    fn height(self) -> f32 {
        match self {
            Self::Section => 24.,
            Self::View => 22.,
            Self::Filter => 19.,
        }
    }
    fn padding(self) -> Vec2 {
        match self {
            Self::Section => vec2(7., 2.),
            Self::View => vec2(7., 1.),
            Self::Filter => vec2(5., 0.),
        }
    }
    fn selected_fill(self) -> Color32 {
        match self {
            Self::Section => theme::CRIMSON,
            Self::View => theme::SURFACE,
            Self::Filter => Color32::TRANSPARENT,
        }
    }
}

/// A wrapping navigation rail, not a series of separately framed buttons.
/// The rail stays compact even when labels or localized strings wrap.
pub(crate) fn row(ui: &mut Ui, level: Level, add: impl FnOnce(&mut Ui)) {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = level.padding();
        ui.spacing_mut().interact_size = vec2(0., level.height());
        ui.spacing_mut().item_spacing = vec2(if level == Level::Filter { 3. } else { 2. }, 2.);
        let right = ui.available_rect_before_wrap().right();
        let rail = ui.horizontal_wrapped(add).response.rect;
        if level != Level::Filter {
            let y = rail.bottom();
            ui.painter().line_segment(
                [pos2(rail.left(), y), pos2(right, y)],
                Stroke::new(1_f32, theme::EDGE.gamma_multiply(0.55)),
            );
        }
    });
}

/// All levels use the same active gold foreground and underlined selection.
/// Primary sections have the strongest fill; secondary views have a quieter
/// surface; local filters are text-only. Focus and hover remain visible.
pub(crate) fn select<T: Copy + PartialEq>(
    ui: &mut Ui,
    level: Level,
    current: &mut T,
    value: T,
    label: impl AsRef<str>,
) -> Response {
    counted(ui, level, current, value, label.as_ref(), None)
}

pub(crate) fn counted<T: Copy + PartialEq>(
    ui: &mut Ui,
    level: Level,
    current: &mut T,
    value: T,
    label: &str,
    count: Option<&str>,
) -> Response {
    let selected = *current == value;
    let color = if selected {
        theme::GOLD
    } else {
        theme::PAPER.gamma_multiply(0.79)
    };
    let size = if level == Level::Filter { 12. } else { 13. };
    let text: egui::WidgetText = if let Some(count) = count {
        let mut job = egui::text::LayoutJob::default();
        job.append(
            label,
            0.,
            egui::TextFormat {
                font_id: egui::FontId::proportional(size),
                color,
                ..Default::default()
            },
        );
        job.append(
            count,
            6.,
            egui::TextFormat {
                font_id: egui::FontId::monospace(size - 1.),
                color: if selected {
                    theme::PAPER
                } else {
                    theme::PAPER.gamma_multiply(0.6)
                },
                ..Default::default()
            },
        );
        job.into()
    } else {
        let text = RichText::new(label).size(size).color(color);
        if level == Level::Section {
            text.strong().into()
        } else {
            text.into()
        }
    };
    let response = ui.add(
        Button::new(text)
            .selected(selected)
            .fill(if selected {
                level.selected_fill()
            } else {
                Color32::TRANSPARENT
            })
            .stroke(Stroke::NONE)
            .corner_radius(2.)
            .min_size(vec2(0., level.height())),
    );
    let label = count.map_or_else(|| label.to_owned(), |count| format!("{label} {count}"));
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            &label,
        )
    });
    if response.clicked() {
        *current = value;
    }
    if selected || response.hovered() || response.has_focus() {
        let y = response.rect.bottom() - 1.5;
        let stroke = if selected {
            Stroke::new(
                if level == Level::Section {
                    2_f32
                } else {
                    1.5_f32
                },
                theme::GOLD,
            )
        } else {
            Stroke::new(1_f32, theme::GOLD.gamma_multiply(0.65))
        };
        ui.painter().line_segment(
            [
                pos2(response.rect.left() + 2., y),
                pos2(response.rect.right() - 2., y),
            ],
            stroke,
        );
    }
    response
}
