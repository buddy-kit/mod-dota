use super::{Icons, OfflineStats, human_name, integer, team_color};
use crate::{
    review_map::{MapBackground, WorldBounds},
    vision_actions::{bounded_child, split_body},
};
use egui::{Color32, Rect, Sense, Stroke, Ui, pos2, vec2};

type Point = [f64; 4];

fn valid(p: &Point) -> bool {
    p.iter().all(|n| n.is_finite()) && matches!(p[3], 0. | 1.)
}

// The path uses the same conservative cutoff as Overview. A sampled chord
// is evidence of movement, not a reconstructed exact path or a teleport.
fn connected(a: &Point, b: &Point) -> bool {
    let dt = b[0] - a[0];
    valid(a)
        && valid(b)
        && a[3] == 1.
        && b[3] == 1.
        && dt > 0.
        && dt <= 3.
        && (b[1] - a[1]).hypot(b[2] - a[2]) <= 700. * dt + 100.
}

#[derive(Default)]
struct Route {
    samples: Vec<Point>,
    segments: Vec<[Point; 2]>,
    distance: f64,
    seconds: f64,
    breaks: usize,
    current: Option<Point>,
}

fn route(track: &[Point], end: f64, recent: bool) -> Route {
    let mut result = Route::default();
    if !end.is_finite() {
        return result;
    }
    let start = if recent {
        end - 180.
    } else {
        f64::NEG_INFINITY
    };
    // Never synthesize a point at a gap, advance an earlier point to the
    // selected clock, or interpolate across death/jumps.
    let mut previous: Option<Point> = None;
    for &p in track {
        if !valid(&p) {
            previous = None;
            continue;
        }
        if p[0] > end {
            break;
        }
        if p[0] < start {
            previous = None;
            continue;
        }
        result.current = Some(p);
        if p[3] == 1. {
            result.samples.push(p);
        }
        if let Some(a) = previous {
            if connected(&a, &p) {
                result.distance += (p[1] - a[1]).hypot(p[2] - a[2]);
                result.seconds += p[0] - a[0];
                result.segments.push([a, p]);
            } else {
                result.breaks += 1;
            }
        }
        previous = Some(p);
    }
    result.current = result.current.filter(|p| end - p[0] <= 3.);
    result
}

fn hero_available(s: &OfflineStats, i: usize) -> bool {
    s.players[i].hero.is_some() || !s.movement_tracks[i].is_empty()
}

fn hero_name(s: &OfflineStats, i: usize) -> String {
    s.players[i]
        .hero
        .as_deref()
        .map(human_name)
        .unwrap_or_else(|| format!("Player {}", i + 1))
}

pub(super) fn show(
    ui: &mut Ui,
    s: &OfflineStats,
    icons: &mut dyn Icons,
    background: Option<&MapBackground>,
    external_clock: Option<f64>,
    mode: usize,
) -> Option<f64> {
    let id = ui.id().with("movement-selected-hero");
    let default = (0..10)
        .find(|i| !s.movement_tracks[*i].is_empty())
        .or_else(|| (0..10).find(|i| hero_available(s, *i)))
        .unwrap_or(0);
    let old = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(default);
    let mut selected = if old < 10 && hero_available(s, old) {
        old
    } else {
        default
    };
    let body = ui.available_rect_before_wrap();
    let (log, map) = split_body(body, ui.spacing().item_spacing.x.max(8.));
    // Render hero selection first, even in stacked layout, so a click updates
    // the map during the same UI frame.
    let mut left = bounded_child(ui, log, "movement-stats");
    hero_list(&mut left, s, icons, &mut selected, mode);
    ui.data_mut(|d| d.insert_temp(id, selected));
    let mut right = bounded_child(ui, map, "movement-route");
    let seek = draw_map(&mut right, s, selected, background, external_clock);
    ui.advance_cursor_after_rect(body);
    seek
}

fn hero_list(
    ui: &mut Ui,
    s: &OfflineStats,
    icons: &mut dyn Icons,
    selected: &mut usize,
    mode: usize,
) {
    let p = &s.players[*selected];
    let title = hero_name(s, *selected);
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(team_color(*selected), egui::RichText::new(title).strong());
        ui.weak("Match totals");
    });
    if p.observed_alive_seconds > 0. {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} units", integer(p.observed_distance)))
                .on_hover_text("Recorded travel distance, excluding jumps and gaps");
            ui.label(format!(
                "{} alive",
                crate::clock_label(p.observed_alive_seconds)
            ));
            ui.label(format!(
                "{:.0}% moving",
                100. * (p.walking_seconds / p.observed_alive_seconds).clamp(0., 1.)
            ));
            ui.label(format!("{} jumps", p.discontinuities))
                .on_hover_text("Abrupt recorded position changes; not a count of proven teleports");
        });
    } else {
        ui.weak("Match movement metrics unavailable");
    }
    ui.separator();
    let max_distance = s
        .players
        .iter()
        .filter(|p| p.observed_alive_seconds > 0.)
        .map(|p| p.observed_distance)
        .fold(1., f64::max);
    // No full-page scrollbar. Compact, selectable rows within the left pane.
    egui::ScrollArea::vertical()
        .id_salt("hero-movement-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for i in (0..10).filter(|i| hero_available(s, *i)) {
                if i == 5 {
                    ui.separator();
                }
                let p = &s.players[i];
                let active = *selected == i;
                let wide = ui.available_width() >= 330.;
                let height = if mode == 1 { 36. } else { 27. };
                let (rect, response) = ui.allocate_exact_size(
                    vec2(ui.available_width().max(1.), height),
                    Sense::click(),
                );
                let painter = ui.painter_at(rect);
                if active || response.hovered() {
                    painter.rect_filled(
                        rect,
                        3.,
                        if active {
                            team_color(i).gamma_multiply(0.22)
                        } else {
                            ui.visuals().widgets.hovered.bg_fill
                        },
                    );
                }
                if active {
                    painter.rect_stroke(
                        rect,
                        3.,
                        Stroke::new(1_f32, team_color(i)),
                        egui::StrokeKind::Inside,
                    );
                }
                let icon_rect = Rect::from_center_size(
                    pos2(rect.left() + 20., rect.center().y),
                    vec2(32., 20.),
                );
                if let Some(tex) = p
                    .hero
                    .as_deref()
                    .and_then(|key| icons.get(ui.ctx(), "heroes", key))
                {
                    crate::icons::paint_fitted(&painter, icon_rect, &tex, Color32::WHITE);
                } else {
                    painter.rect_filled(icon_rect, 2., team_color(i).gamma_multiply(0.35));
                }
                let metric = if p.observed_alive_seconds > 0. {
                    if mode == 1 && wide {
                        format!(
                            "{}  ·  {:.0}%",
                            integer(p.observed_distance),
                            100. * (p.walking_seconds / p.observed_alive_seconds).clamp(0., 1.)
                        )
                    } else {
                        integer(p.observed_distance)
                    }
                } else {
                    "—".into()
                };
                let text = painter.layout_no_wrap(
                    metric,
                    egui::FontId::monospace(12.),
                    ui.visuals().text_color(),
                );
                let text_x = rect.right() - text.size().x - 6.;
                painter.galley(
                    pos2(text_x, rect.center().y - text.size().y * 0.5),
                    text,
                    Color32::WHITE,
                );
                let label_clip = Rect::from_min_max(
                    pos2(icon_rect.right() + 5., rect.top()),
                    pos2(text_x - 6., rect.bottom()),
                );
                painter.with_clip_rect(label_clip).text(
                    pos2(label_clip.left(), rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    hero_name(s, i),
                    egui::FontId::proportional(13.),
                    team_color(i),
                );
                if mode == 1 && p.observed_alive_seconds > 0. {
                    let bar_rect = Rect::from_min_size(
                        pos2(rect.left() + 5., rect.bottom() - 4.),
                        vec2(
                            (rect.width() - 10.).max(1.)
                                * (p.observed_distance / max_distance).clamp(0., 1.) as f32,
                            2.,
                        ),
                    );
                    painter.rect_filled(bar_rect, 1., team_color(i));
                }
                if response.clicked() {
                    *selected = i;
                }
                response.on_hover_text(format!(
                    "{} · {} · {}\n{}",
                    hero_name(s, i),
                    if i < 5 { "Radiant" } else { "Dire" },
                    if s.movement_tracks[i].is_empty() {
                        "No recorded path"
                    } else {
                        "Select recorded route"
                    },
                    if p.observed_alive_seconds > 0. {
                        format!(
                            "Alive {} · Moving {:.0}% · Jumps {}",
                            crate::clock_label(p.observed_alive_seconds),
                            100. * (p.walking_seconds / p.observed_alive_seconds).clamp(0., 1.),
                            p.discontinuities
                        )
                    } else {
                        "No observed movement metrics".into()
                    }
                ));
                #[cfg(test)]
                ui.data_mut(|d| d.insert_temp(egui::Id::new(("movement-hero-row", i)), rect));
            }
        });
}

fn draw_map(
    ui: &mut Ui,
    s: &OfflineStats,
    selected: usize,
    background: Option<&MapBackground>,
    external_clock: Option<f64>,
) -> Option<f64> {
    let track = &s.movement_tracks[selected];
    let recent_id = ui.id().with("recent");
    let clock_id = ui.id().with("clock");
    let mut recent = ui.data(|d| d.get_temp::<bool>(recent_id)).unwrap_or(false);
    let earliest = s
        .first_clock
        .or_else(|| track.first().map(|p| p[0]))
        .filter(|v| v.is_finite())
        .unwrap_or(0.);
    let latest = s
        .last_clock
        .or_else(|| track.last().map(|p| p[0]))
        .filter(|v| v.is_finite())
        .unwrap_or(earliest)
        .max(earliest + 1.);
    let mut clock = external_clock
        .filter(|v| v.is_finite())
        .or_else(|| ui.data(|d| d.get_temp::<f64>(clock_id)))
        .unwrap_or(latest)
        .clamp(earliest, latest);
    let mut seek = None;
    ui.horizontal_wrapped(|ui| {
        ui.strong("Recorded route");
        ui.selectable_value(&mut recent, false, "Full match");
        let response = ui.selectable_value(&mut recent, true, "Last 3 min");
        #[cfg(test)]
        ui.data_mut(|d| d.insert_temp(egui::Id::new("movement-recent"), response.rect));
        #[cfg(not(test))]
        let _ = response;
    });
    ui.horizontal(|ui| {
        ui.monospace(crate::clock_label(clock));
        ui.spacing_mut().slider_width = (ui.available_width() - 15.).clamp(20., 210.);
        if ui
            .add(
                egui::Slider::new(&mut clock, earliest..=latest)
                    .step_by(1.)
                    .show_value(false),
            )
            .changed()
        {
            seek = Some(clock);
        }
    });
    ui.data_mut(|d| {
        d.insert_temp(recent_id, recent);
        d.insert_temp(clock_id, clock);
    });
    let route = route(track, clock, recent);
    let reserve = if ui.available_height() > 110. {
        34.
    } else {
        0.
    };
    let side = ui
        .available_width()
        .min((ui.available_height() - reserve).max(1.))
        .max(1.);
    let (rect, response) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    let plot = rect.shrink(1_f32.min(side * 0.25));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2., Color32::from_rgb(20, 28, 34));
    let painter = painter.with_clip_rect(plot);
    let bounds = WorldBounds::calibrated(background);
    if let Some(bg) = background {
        painter.image(
            bg.texture,
            plot,
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::from_gray(185),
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
    let project = |p: &Point| bounds.project(plot, p[1], p[2]);
    let c = team_color(selected);
    let mut shown = 0usize;
    for [a, b] in &route.segments {
        if let Some((from, to)) = project(a).zip(project(b)) {
            let fade = (1. - (clock - b[0]) / 180.).clamp(0., 1.) as f32;
            let width = 1.1 + 1.3 * fade;
            painter.line_segment(
                [from, to],
                Stroke::new(width, c.gamma_multiply(0.45 + 0.55 * fade)),
            );
            shown += 1;
        }
    }
    if let Some(start) = route.samples.iter().find_map(project) {
        painter.circle_filled(start, 3., Color32::WHITE);
        painter.circle_stroke(start, 4., Stroke::new(1.2_f32, c));
    }
    if let Some(p) = &route.current {
        if let Some(at) = project(p) {
            if p[3] == 1. {
                painter.circle_filled(at, 5., c);
                painter.circle_stroke(at, 7., Stroke::new(1.8_f32, Color32::WHITE));
            } else {
                painter.line_segment(
                    [at - vec2(4., 4.), at + vec2(4., 4.)],
                    Stroke::new(2_f32, Color32::WHITE),
                );
                painter.line_segment(
                    [at - vec2(4., -4.), at + vec2(4., -4.)],
                    Stroke::new(2_f32, Color32::WHITE),
                );
            }
        }
    }
    // A precise historical sample can also seek the common match timeline.
    if let Some(mouse) = response.hover_pos() {
        let hit = route
            .samples
            .iter()
            .filter_map(|p| project(p).map(|pos| (p, pos)))
            .filter(|(_, pos)| pos.distance(mouse) < 7.)
            .min_by(|(_, a), (_, b)| a.distance_sq(mouse).total_cmp(&b.distance_sq(mouse)));
        if let Some((point, pos)) = hit {
            painter.circle_stroke(pos, 5., Stroke::new(1.5_f32, Color32::WHITE));
            if response.clicked() {
                seek = Some(point[0]);
            }
            response.clone().on_hover_text(format!(
                "{} · ({:.0}, {:.0})\nClick to seek observed sample",
                crate::clock_label(point[0]),
                point[1],
                point[2]
            ));
        }
    }
    let status = if track.is_empty() {
        "No recorded trajectory".to_owned()
    } else if route.samples.is_empty() {
        "No samples in this time range".to_owned()
    } else {
        format!(
            "{} units · {} path segments",
            integer(route.distance),
            shown
        )
    };
    let text = painter.layout_no_wrap(status, egui::FontId::proportional(11.), Color32::WHITE);
    let badge = Rect::from_min_size(rect.left_top() + vec2(4., 4.), text.size() + vec2(8., 4.));
    painter.rect_filled(badge, 3., Color32::from_black_alpha(205));
    painter.galley(badge.min + vec2(4., 2.), text, Color32::WHITE);
    ui.painter().rect_stroke(
        rect,
        2.,
        Stroke::new(1_f32, Color32::from_gray(84)),
        egui::StrokeKind::Inside,
    );
    if reserve > 0. {
        ui.horizontal_wrapped(|ui| {
            ui.weak(format!(
                "{} connected · {} breaks",
                crate::clock_label(route.seconds),
                route.breaks
            ));
            if let Some(current) = route.current {
                ui.weak(format!("Sample {}", crate::clock_label(current[0])));
            } else if !track.is_empty() {
                ui.weak("Position unavailable at cursor");
            }
        });
        ui.weak(
            background
                .map(|b| {
                    if b.approximate {
                        "Approx. terrain"
                    } else {
                        "Terrain reference"
                    }
                })
                .unwrap_or("World-coordinate schematic"),
        )
        .on_hover_text(
            background
                .map(|b| b.label.as_str())
                .unwrap_or("World coordinates ±10000, no terrain image"),
        );
    }
    #[cfg(test)]
    ui.data_mut(|d| {
        d.insert_temp(
            egui::Id::new("movement-map-probe"),
            (rect, selected, clock, shown, route.current),
        )
    });
    seek
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trajectory_respects_deaths_discontinuities_and_time() {
        let track = [
            [0., 0., 0., 1.],
            [2., 200., 0., 1.],
            [4., 8000., 0., 1.], // abrupt jump
            [6., 8200., 0., 1.],
            [9., 8200., 0., 0.],
            [11., 100., 0., 1.], // death
            [20., 200., 0., 1.],
            [22., 500., 0., 1.], // long gap
            [24., 900., 0., 1.],
        ];
        let r = route(&track, 22., false);
        assert_eq!(r.segments.len(), 3);
        assert_eq!(r.distance, 700.);
        assert_eq!(r.current, Some(track[7]));
        assert_eq!(r.samples.len(), 7);
        let r = route(&track, 17., false);
        assert!(r.current.is_none());
        assert_eq!(r.segments.len(), 2);
    }
    struct NoIcons;
    impl Icons for NoIcons {
        fn get(&mut self, _: &egui::Context, _: &str, _: &str) -> Option<egui::TextureHandle> {
            None
        }
    }
    #[test]
    fn real_renderer_changes_hero_and_cursor_in_wide_and_narrow_layout() {
        use egui::{Event, Id, PointerButton};
        let mut s = OfflineStats {
            first_clock: Some(0.),
            last_clock: Some(20.),
            ..Default::default()
        };
        for i in 0..2 {
            s.players[i].hero = Some(if i == 0 { "sniper" } else { "axe" }.into());
        }
        s.movement_tracks[0] = vec![[0., 0., 0., 1.], [2., 200., 0., 1.], [4., 400., 0., 1.]];
        s.movement_tracks[1] = vec![
            [0., 1000., 0., 1.],
            [2., 1200., 0., 1.],
            [4., 1400., 0., 1.],
            [6., 1600., 0., 1.],
        ];
        for (w, h) in [(1400., 650.), (390., 360.)] {
            let ctx = egui::Context::default();
            let screen = Rect::from_min_size(pos2(0., 0.), vec2(w, h));
            let mut icons = NoIcons;
            let mut render = |events, clock| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            super::super::show_movement_with_map(
                                ui,
                                &s,
                                &mut icons,
                                None,
                                Some(clock),
                            );
                        });
                    },
                );
            };
            let probe = || {
                ctx.data(|d| {
                    d.get_temp::<(Rect, usize, f64, usize, Option<Point>)>(Id::new(
                        "movement-map-probe",
                    ))
                })
                .unwrap()
            };
            render(vec![], 4.);
            render(vec![], 4.);
            let (rect, hero, clock, segments, pos) = probe();
            assert!(screen.contains_rect(rect));
            if w > 1000. {
                assert!(rect.left() > w / 2. && rect.width() > 350.);
            }
            assert_eq!(
                (hero, clock, segments, pos),
                (0, 4., 2, Some(s.movement_tracks[0][2]))
            );
            let row = ctx
                .data(|d| d.get_temp::<Rect>(Id::new(("movement-hero-row", 1usize))))
                .unwrap();
            let point = row.center();
            let button = |pressed| Event::PointerButton {
                pos: point,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            render(vec![Event::PointerMoved(point), button(true)], 4.);
            render(vec![button(false)], 4.);
            render(vec![], 4.);
            let (b, hero, _, segments, pos) = probe();
            assert_eq!(b, rect);
            assert_eq!((hero, segments, pos), (1, 2, Some(s.movement_tracks[1][2])));
            render(vec![], 6.);
            let (_, hero, clock, segments, pos) = probe();
            assert_eq!(
                (hero, clock, segments, pos),
                (1, 6., 3, Some(s.movement_tracks[1][3]))
            );
        }
    }
}
