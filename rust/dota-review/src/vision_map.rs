//! Persistent Vision map. Locations are the recorded ward world coordinates,
//! projected against the same calibrated terrain rectangle as Overview.
use super::{VisionActions, Ward, color, player_name};
use crate::review_map::MapBackground;
use egui::{Color32, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};

#[derive(Clone, Copy)]
struct Bounds {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
}

impl Bounds {
    fn calibrated(background: Option<&MapBackground>) -> Self {
        background
            .map(|b| Self {
                x0: b.min_x,
                x1: b.max_x,
                y0: b.min_y,
                y1: b.max_y,
            })
            .filter(|b| {
                [b.x0, b.x1, b.y0, b.y1].iter().all(|v| v.is_finite()) && b.x0 < b.x1 && b.y0 < b.y1
            })
            .unwrap_or(Self {
                x0: -10000.,
                x1: 10000.,
                y0: -10000.,
                y1: 10000.,
            })
    }

    fn project(self, rect: Rect, x: f64, y: f64) -> Option<Pos2> {
        if !x.is_finite()
            || !y.is_finite()
            || x < self.x0
            || x > self.x1
            || y < self.y0
            || y > self.y1
        {
            return None;
        }
        Some(pos2(
            rect.left() + rect.width() * ((x - self.x0) / (self.x1 - self.x0)) as f32,
            rect.top() + rect.height() * ((self.y1 - y) / (self.y1 - self.y0)) as f32,
        ))
    }
}

fn matching(data: &VisionActions, team: u8, time: Option<f64>) -> impl Iterator<Item = &Ward> {
    data.wards.iter().filter(move |ward| {
        (team == 0 || team == ward.team) && time.is_none_or(|t| ward.active_at(t))
    })
}

pub(super) fn draw_map(
    ui: &mut Ui,
    data: &VisionActions,
    background: Option<&MapBackground>,
    team: u8,
    clock: Option<f64>,
    seek_from_log: bool,
) -> Option<f64> {
    let time_id = ui.id().with("map-time-mode");
    let clock_id = ui.id().with("map-clock");
    let range_id = ui.id().with("map-range");
    let clock = clock.filter(|v| v.is_finite());
    let mut at_time = ui
        .data(|d| d.get_temp::<bool>(time_id))
        .unwrap_or(clock.is_some());
    if seek_from_log {
        at_time = true;
    }
    let earliest = data
        .wards
        .iter()
        .map(|w| w.placed)
        .filter(|v| v.is_finite())
        .fold(0.0, f64::min);
    let latest = data
        .wards
        .iter()
        .flat_map(|w| [Some(w.placed), w.removed])
        .flatten()
        .chain([data.duration])
        .filter(|v| v.is_finite())
        .fold(0.0, f64::max)
        .max(earliest + 1.);
    let mut selected = clock
        .or_else(|| ui.data(|d| d.get_temp::<f64>(clock_id)))
        .unwrap_or(latest)
        .clamp(earliest, latest);
    let mut ranges = ui.data(|d| d.get_temp::<bool>(range_id)).unwrap_or(false);
    let mut seek = None;
    ui.horizontal_wrapped(|ui| {
        ui.strong("Ward map");
        for (value, label) in [(false, "All placements"), (true, "At time")] {
            let response = ui.selectable_value(&mut at_time, value, label);
            #[cfg(test)]
            ui.data_mut(|d| {
                d.insert_temp(
                    egui::Id::new(("vision-map-time-mode", value)),
                    response.rect,
                )
            });
            #[cfg(not(test))]
            let _ = response;
        }
    });
    if at_time {
        ui.horizontal(|ui| {
            ui.monospace(crate::clock_label(selected));
            let slider_width = (ui.available_width() - 65.).clamp(20., 210.);
            ui.spacing_mut().slider_width = slider_width;
            if ui
                .add(
                    egui::Slider::new(&mut selected, earliest..=latest)
                        .step_by(1.)
                        .show_value(false),
                )
                .changed()
            {
                seek = Some(selected);
            }
        });
    }
    ui.data_mut(|d| {
        d.insert_temp(time_id, at_time);
        d.insert_temp(clock_id, selected);
    });

    let time = at_time.then_some(selected);
    let bounds = Bounds::calibrated(background);
    let total = matching(data, team, time).count();
    let legend = |ui: &mut Ui| {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(color(2), "Radiant");
            ui.colored_label(color(3), "Dire");
            ui.weak("● Observer  ◆ Sentry");
        });
    };
    // Reserve one readable line for terrain provenance and one for the
    // legend if viewport height allows it. Even very short pages keep the map.
    let footer_height = if ui.available_height() > 110. {
        34.
    } else {
        0.
    };
    let side = ui
        .available_width()
        .min((ui.available_height() - footer_height).max(1.))
        .max(1.);
    let (rect, response) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    let plot = rect.shrink(1.0_f32.min(side * 0.25));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2., Color32::from_rgb(20, 28, 34));
    let painter = painter.with_clip_rect(plot);
    if let Some(bg) = background {
        painter.image(
            bg.texture,
            plot,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::from_gray(222),
        );
    } else {
        for i in 1..4 {
            let f = i as f32 / 4.;
            let x = egui::lerp(plot.x_range(), f);
            let y = egui::lerp(plot.y_range(), f);
            let stroke = Stroke::new(0.6_f32, Color32::from_gray(55));
            painter.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], stroke);
            painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], stroke);
        }
    }
    let visible: Vec<_> = matching(data, team, time)
        .filter_map(|ward| bounds.project(plot, ward.x, ward.y).map(|at| (ward, at)))
        .collect();

    // Ranges are a nominal geometric visualization, not fog-of-war
    // reconstruction. Disable in all-placements mode to avoid implying that
    // historical wards simultaneously covered terrain.
    if at_time && ranges {
        for (ward, at) in &visible {
            let c = color(ward.team);
            let radius = (if ward.sentry { 1000. } else { 1600. } / (bounds.x1 - bounds.x0)) as f32
                * plot.width();
            painter.circle_filled(*at, radius, c.gamma_multiply(0.10));
            painter.circle_stroke(*at, radius, Stroke::new(0.8_f32, c.gamma_multiply(0.65)));
        }
    }
    let marker = (side / 75.).clamp(3., 7.);
    let hit = response.hover_pos().and_then(|mouse| {
        visible
            .iter()
            .filter(|(_, at)| mouse.distance(*at) <= marker + 4.)
            .min_by(|(_, a), (_, b)| mouse.distance(*a).total_cmp(&mouse.distance(*b)))
    });
    for (ward, at) in &visible {
        let c = color(ward.team);
        let selected = hit.is_some_and(|(hit, _)| std::ptr::eq(*ward, *hit));
        let radius = marker + if selected { 2. } else { 0. };
        if ward.sentry {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    *at - vec2(0., radius),
                    *at + vec2(radius, 0.),
                    *at + vec2(0., radius),
                    *at - vec2(radius, 0.),
                ],
                c,
                Stroke::new(1.2_f32, Color32::from_gray(15)),
            ));
        } else {
            painter.circle(*at, radius, c, Stroke::new(1.2_f32, Color32::from_gray(15)));
            painter.circle_filled(*at, (radius * 0.3).max(1.), Color32::from_gray(24));
        }
    }
    if let Some((ward, _)) = hit {
        if response.clicked() {
            seek = Some(ward.placed);
            ui.data_mut(|d| {
                d.insert_temp(time_id, true);
                d.insert_temp(clock_id, ward.placed);
            });
        }
        response.clone().on_hover_text(format!(
            "{} · {} · {}\\nPlaced {} · Ended {}\\nClick to seek placement",
            if ward.team == 2 {
                "Radiant"
            } else if ward.team == 3 {
                "Dire"
            } else {
                "Unknown team"
            },
            if ward.sentry { "Sentry" } else { "Observer" },
            crate::hero_title(&player_name(data, ward.owner)),
            crate::clock_label(ward.placed),
            ward.removed
                .map(crate::clock_label)
                .unwrap_or_else(|| "Not recorded".into()),
        ));
    }
    // Compact in-map status preserves the map even for empty data.
    let label = if total == 0 {
        if at_time {
            "No active recorded wards".to_owned()
        } else {
            "No recorded wards".to_owned()
        }
    } else if visible.len() != total {
        format!(
            "{} shown · {} outside map",
            visible.len(),
            total - visible.len()
        )
    } else {
        format!(
            "{} {}",
            visible.len(),
            if at_time { "active" } else { "placements" }
        )
    };
    let font = egui::FontId::proportional(11.);
    let status = ui.painter().layout_no_wrap(label, font, Color32::WHITE);
    let badge = Rect::from_min_size(rect.left_top() + vec2(4., 4.), status.size() + vec2(8., 4.));
    painter.rect_filled(badge, 3., Color32::from_black_alpha(205));
    painter.galley(badge.min + vec2(4., 2.), status, Color32::WHITE);
    ui.painter().rect_stroke(
        rect,
        2.,
        Stroke::new(1.0_f32, Color32::from_gray(84)),
        egui::StrokeKind::Inside,
    );
    let provenance = background
        .map(|b| b.label.as_str())
        .unwrap_or("World-coordinate schematic ±10000 (terrain unavailable)");
    if footer_height > 0. {
        legend(ui);
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(if background.is_some() {
                if background.is_some_and(|b| b.approximate) { "Approx. terrain" } else { "Terrain reference" }
            } else { "Schematic" }).weak()).truncate()).on_hover_text(provenance);
            if at_time {
                ui.checkbox(&mut ranges, "Ranges").on_hover_text("Nominal vision / true sight radius; terrain occlusion and time of day are not modeled");
                ui.data_mut(|d| d.insert_temp(range_id, ranges));
            }
        });
    } else {
        response.on_hover_text(provenance);
    }
    #[cfg(test)]
    ui.data_mut(|d| {
        d.insert_temp(
            egui::Id::new("vision-map-probe"),
            (rect, team, time, visible.len()),
        )
    });
    seek
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn map_coordinates_use_calibration_and_reject_unknown_or_outside() {
        let rect = Rect::from_min_size(pos2(10., 20.), vec2(200., 200.));
        let bg = MapBackground {
            texture: egui::TextureId::Managed(0),
            min_x: -100.,
            max_x: 100.,
            min_y: -200.,
            max_y: 200.,
            label: String::new(),
            approximate: true,
        };
        let b = Bounds::calibrated(Some(&bg));
        assert_eq!(b.project(rect, -100., 200.), Some(rect.min));
        assert_eq!(b.project(rect, 100., -200.), Some(rect.max));
        assert_eq!(b.project(rect, 0., 0.), Some(rect.center()));
        assert_eq!(b.project(rect, f64::NAN, 0.), None);
        assert_eq!(b.project(rect, 101., 0.), None);
    }
}
