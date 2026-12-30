use super::{Icons, OfflineStats, human_name, integer, team_color, tr};
use crate::{
    review_map::{MapBackground, WorldBounds},
    review_tabs::{self, Level},
    vision_actions::{bounded_child, split_body},
};
use egui::{Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use std::sync::Arc;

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

fn route(track: &[Point], end: f64, window: Option<u32>, ordered: bool) -> Route {
    let mut result = Route::default();
    if !end.is_finite() {
        return result;
    }
    let start = window.map_or(f64::NEG_INFINITY, |seconds| end - f64::from(seconds));
    // Recorded tracks are normally ordered. Find the window in O(log n),
    // without walking the entire match each frame. Malformed/unordered
    // imported tracks use a conservative linear fallback, never interpolation.
    let track = if ordered {
        let lo = track.partition_point(|p| p[0] < start);
        let hi = track.partition_point(|p| p[0] <= end);
        &track[lo.min(hi)..hi]
    } else {
        track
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
            previous = None;
            continue;
        }
        if p[0] < start {
            previous = None;
            continue;
        }
        if result.current.is_none_or(|current| p[0] >= current[0]) {
            result.current = Some(p);
        }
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

// A match's tracks are immutable once attached. Retain only the latest
// route per slot, so paused review frames don't reallocate or scan full paths.
#[derive(Clone, Copy, PartialEq, Eq)]
struct TrackKey {
    address: usize,
    len: usize,
    first: [u64; 4],
    middle: [u64; 4],
    last: [u64; 4],
}
impl TrackKey {
    fn of(track: &[Point]) -> Self {
        let bits = |sample: Option<&Point>| sample.copied().unwrap_or([0.; 4]).map(f64::to_bits);
        Self {
            address: track.as_ptr() as usize,
            len: track.len(),
            first: bits(track.first()),
            middle: bits(track.get(track.len() / 2)),
            last: bits(track.last()),
        }
    }
}
#[derive(Clone)]
struct CachedRoute {
    key: TrackKey,
    ordered: bool,
    clock: u64,
    window: Option<u32>,
    route: Arc<Route>,
}
fn cached_route(
    ui: &Ui,
    slot: usize,
    track: &[Point],
    clock: f64,
    window: Option<u32>,
) -> Arc<Route> {
    let id = ui.id().with(("movement-route-cache", slot));
    let key = TrackKey::of(track);
    let old = ui
        .data(|d| d.get_temp::<CachedRoute>(id))
        .filter(|r| r.key == key);
    if let Some(old) = &old {
        if old.clock == clock.to_bits() && old.window == window {
            return old.route.clone();
        }
    }
    let ordered = old.as_ref().map(|r| r.ordered).unwrap_or_else(|| {
        track.iter().all(|p| p[0].is_finite()) && track.windows(2).all(|w| w[0][0] <= w[1][0])
    });
    let result = Arc::new(route(track, clock, window, ordered));
    ui.data_mut(|d| {
        d.insert_temp(
            id,
            CachedRoute {
                key,
                ordered,
                clock: clock.to_bits(),
                window,
                route: result.clone(),
            },
        )
    });
    result
}
fn time_bounds(s: &OfflineStats) -> (f64, f64) {
    let first = s
        .first_clock
        .filter(|v| v.is_finite())
        .or_else(|| {
            s.movement_tracks
                .iter()
                .filter_map(|t| t.first().map(|p| p[0]).filter(|n| n.is_finite()))
                .min_by(f64::total_cmp)
        })
        .unwrap_or(0.);
    let last = s
        .last_clock
        .filter(|v| v.is_finite())
        .or_else(|| {
            s.movement_tracks
                .iter()
                .filter_map(|t| t.last().map(|p| p[0]).filter(|n| n.is_finite()))
                .max_by(f64::total_cmp)
        })
        .unwrap_or(first)
        .max(first + 1.);
    (first, last)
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
    linked: bool,
    mode: usize,
) -> Option<f64> {
    let id = ui.id().with("movement-selected-hero");
    let default = (0..10)
        .find(|i| !s.movement_tracks[*i].is_empty())
        .or_else(|| (0..10).find(|i| hero_available(s, *i)))
        .unwrap_or(0);
    let all_id = ui.id().with("movement-all-players");
    let mut all = ui.data(|d| d.get_temp::<bool>(all_id)).unwrap_or(true);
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
    hero_list(&mut left, s, icons, &mut selected, &mut all, mode);
    let mut right = bounded_child(ui, map, "movement-route");
    let seek = draw_map(
        &mut right,
        s,
        icons,
        &mut selected,
        all,
        background,
        external_clock,
        linked,
    );
    ui.data_mut(|d| {
        d.insert_temp(id, selected);
        d.insert_temp(all_id, all);
    });
    ui.advance_cursor_after_rect(body);
    seek
}

fn hero_list(
    ui: &mut Ui,
    s: &OfflineStats,
    icons: &mut dyn Icons,
    selected: &mut usize,
    all: &mut bool,
    mode: usize,
) {
    review_tabs::row(ui, Level::Filter, |ui| {
        let r = review_tabs::select(ui, Level::Filter, all, true, tr(ui, "All players"));
        #[cfg(test)]
        ui.data_mut(|d| d.insert_temp(egui::Id::new("movement-all-mode"), r.rect));
        #[cfg(not(test))]
        let _ = r;
        let r = review_tabs::select(ui, Level::Filter, all, false, tr(ui, "Selected player"));
        #[cfg(test)]
        ui.data_mut(|d| d.insert_temp(egui::Id::new("movement-single-mode"), r.rect));
        #[cfg(not(test))]
        let _ = r;
    });
    let p = &s.players[*selected];
    let title = hero_name(s, *selected);
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(team_color(*selected), egui::RichText::new(title).strong());
        ui.weak(if *all {
            "Focused player · Match totals"
        } else {
            "Match totals"
        });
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
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, hero_name(s, i))
                });
                response.on_hover_text(format!(
                    "{} · {} · {}\n{}",
                    hero_name(s, i),
                    if i < 5 { "Radiant" } else { "Dire" },
                    if s.movement_tracks[i].is_empty() {
                        "No recorded path"
                    } else {
                        if *all {
                            "Focus in all-player view"
                        } else {
                            "Select recorded route"
                        }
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
    icons: &mut dyn Icons,
    selected: &mut usize,
    all: bool,
    background: Option<&MapBackground>,
    external_clock: Option<f64>,
    linked: bool,
) -> Option<f64> {
    let recent_id = ui.id().with("recent");
    let clock_id = ui.id().with("local-clock");
    let mut recent = ui.data(|d| d.get_temp::<bool>(recent_id)).unwrap_or(true);
    let (earliest, latest) = time_bounds(s);
    // The desktop/shared viewer owns the only timeline. A temporarily absent
    // global cursor displays no fabricated current position, not a local slider.
    let mut clock = if linked {
        external_clock.filter(|v| v.is_finite())
    } else {
        Some(
            ui.data(|d| d.get_temp::<f64>(clock_id))
                .filter(|v| v.is_finite())
                .unwrap_or(latest)
                .clamp(earliest, latest),
        )
    };
    let mut seek = None;
    review_tabs::row(ui, Level::Filter, |ui| {
        ui.strong(if all {
            "Recorded positions"
        } else {
            "Recorded route"
        });
        if all {
            ui.weak("45 s trails · Focus 3 min");
        } else {
            review_tabs::select(ui, Level::Filter, &mut recent, false, tr(ui, "Full match"));
            let r = review_tabs::select(ui, Level::Filter, &mut recent, true, tr(ui, "Last 3 min"));
            #[cfg(test)]
            ui.data_mut(|d| d.insert_temp(egui::Id::new("movement-recent"), r.rect));
            #[cfg(not(test))]
            let _ = r;
        }
    });
    if linked {
        ui.monospace(
            clock
                .map(crate::clock_label)
                .unwrap_or_else(|| "Waiting for timeline".into()),
        );
    } else if let Some(t) = &mut clock {
        ui.horizontal(|ui| {
            ui.monospace(crate::clock_label(*t));
            ui.spacing_mut().slider_width = (ui.available_width() - 15.).clamp(20., 210.);
            let r = ui.add(
                egui::Slider::new(t, earliest..=latest)
                    .step_by(1.)
                    .show_value(false),
            );
            #[cfg(test)]
            ui.data_mut(|d| d.insert_temp(egui::Id::new("movement-local-slider"), r.rect));
            #[cfg(not(test))]
            let _ = r;
        });
    }
    ui.data_mut(|d| {
        d.insert_temp(recent_id, recent);
        if !linked {
            if let Some(t) = clock {
                d.insert_temp(clock_id, t);
            }
        }
    });
    let routes: [Option<Arc<Route>>; 10] = std::array::from_fn(|i| {
        let t = clock?;
        if !all && i != *selected {
            return None;
        }
        let window = if all {
            Some(if i == *selected { 180 } else { 45 })
        } else if recent {
            Some(180)
        } else {
            None
        };
        Some(cached_route(ui, i, &s.movement_tracks[i], t, window))
    });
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
    let mut shown = [0usize; 10];
    for i in (0..10)
        .filter(|i| *i != *selected)
        .chain(std::iter::once(*selected))
    {
        let Some(route) = routes[i].as_ref() else {
            continue;
        };
        let color = team_color(i);
        let selected = i == *selected;
        let duration = if all && !selected { 45. } else { 180. };
        for [a, b] in &route.segments {
            if let Some((from, to)) = project(a).zip(project(b)) {
                let fade = (1. - (clock.unwrap_or(b[0]) - b[0]) / duration).clamp(0., 1.) as f32;
                let opacity = if all && !selected {
                    0.20 + 0.42 * fade
                } else {
                    0.45 + 0.55 * fade
                };
                let width = if all && !selected {
                    0.7 + fade * 0.65
                } else {
                    1.1 + 1.2 * fade
                };
                painter.line_segment(
                    [from, to],
                    Stroke::new(width, color.gamma_multiply(opacity)),
                );
                shown[i] += 1;
            }
        }
        if !all {
            if let Some(start) = route.samples.iter().find_map(project) {
                painter.circle_filled(start, 3., Color32::WHITE);
                painter.circle_stroke(start, 4., Stroke::new(1.2_f32, color));
            }
        }
    }
    // Share the Teamfights collision layout; only portrait callout rectangles
    // are displaced. Exact recorded coordinates remain leader anchors.
    let positions = std::array::from_fn(|i| {
        routes[i]
            .as_ref()
            .and_then(|r| r.current)
            .map(|p| [p[1], p[2]])
    });
    let diameter = (side * 0.045).clamp(14., 20.);
    let markers = super::advanced_ui::anchored_markers(
        plot,
        &positions,
        (bounds.x0, bounds.x1, bounds.y0, bounds.y1),
        vec2(diameter, diameter),
    );
    for m in &markers {
        if m.anchor.distance_sq(m.card.center()) > 1. {
            painter.line_segment(
                [m.anchor, m.card.center()],
                Stroke::new(0.9_f32, team_color(m.slot)),
            );
            painter.circle_filled(m.anchor, 3., Color32::BLACK);
            painter.circle_filled(m.anchor, 1.8, team_color(m.slot));
        }
    }
    let mut marker_clicked = false;
    for m in &markers {
        let i = m.slot;
        let p = routes[i]
            .as_ref()
            .and_then(|route| route.current)
            .expect("marker has observed position");
        let center = m.card.center();
        let radius = (m.card.height() * 0.5).max(2.);
        let color = team_color(i);
        let r = ui.interact(m.card, ui.id().with(("movement-marker", i)), Sense::click());
        let name = hero_name(s, i);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
        let r = r
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!(
                "{name} · {}
{} · ({:.0}, {:.0})
{}",
                if i < 5 { "Radiant" } else { "Dire" },
                crate::clock_label(p[0]),
                p[1],
                p[2],
                if p[3] == 1. {
                    "Recorded alive position"
                } else {
                    "Recorded dead position"
                }
            ));
        if r.clicked() {
            *selected = i;
            marker_clicked = true;
        }
        let focus = i == *selected;
        painter.circle_filled(center, radius + 0.7, Color32::from_black_alpha(230));
        if let Some(tex) = s.players[i]
            .hero
            .as_deref()
            .and_then(|key| icons.get(ui.ctx(), "heroes", key))
        {
            crate::review_activity::circular_portrait(
                &painter,
                center,
                (radius - 1.).max(1.),
                &tex,
                if p[3] == 1. {
                    Color32::WHITE
                } else {
                    Color32::from_gray(125)
                },
            );
        } else {
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                name.chars().take(2).collect::<String>(),
                egui::FontId::proportional((radius * 0.95).max(5.)),
                color,
            );
        }
        painter.circle_stroke(
            center,
            radius,
            Stroke::new(
                if focus || r.hovered() {
                    1.7_f32
                } else {
                    1.2_f32
                },
                if focus { crate::theme::GOLD } else { color },
            ),
        );
        if p[3] == 0. {
            let c = center + vec2(radius * 0.6, -radius * 0.6);
            painter.circle_filled(c, 3.3, Color32::from_rgb(80, 25, 25));
            painter.line_segment(
                [c - vec2(1.5, 1.5), c + vec2(1.5, 1.5)],
                Stroke::new(1.0_f32, Color32::WHITE),
            );
            painter.line_segment(
                [c - vec2(1.5, -1.5), c + vec2(1.5, -1.5)],
                Stroke::new(1.0_f32, Color32::WHITE),
            );
        }
        #[cfg(test)]
        ui.data_mut(|d| {
            d.insert_temp(
                egui::Id::new(("movement-marker-probe", i)),
                (m.anchor, m.card, p),
            )
        });
    }
    // An explicit click on a historical sample in SOLO mode can seek the
    // global timeline. Selecting a portrait or navigating all-player mode
    // never changes time. No duplicate timeline input in linked mode.
    if !all && !marker_clicked {
        if let Some(mouse) = response
            .hover_pos()
            .filter(|p| !markers.iter().any(|m| m.card.contains(*p)))
        {
            if let Some(route) = routes[*selected].as_ref() {
                let hit = route
                    .samples
                    .iter()
                    .filter_map(|p| project(p).map(|pos| (p, pos)))
                    .filter(|(_, pos)| pos.distance(mouse) < 7.)
                    .min_by(|(_, a), (_, b)| a.distance_sq(mouse).total_cmp(&b.distance_sq(mouse)));
                if let Some((point, pos)) = hit {
                    painter.circle_stroke(pos, 5., Stroke::new(1.5_f32, Color32::WHITE));
                    if response.clicked() {
                        if linked {
                            seek = Some(point[0]);
                        } else {
                            ui.data_mut(|d| d.insert_temp(clock_id, point[0]));
                        }
                    }
                    response.clone().on_hover_text(format!(
                        "{} · ({:.0}, {:.0})
Click to inspect observed sample",
                        crate::clock_label(point[0]),
                        point[1],
                        point[2]
                    ));
                }
            }
        }
    }
    let selected_route = routes[*selected].as_ref();
    let observed = positions.iter().flatten().count();
    let status = if clock.is_none() {
        "Waiting for timeline".to_owned()
    } else if all {
        if observed == markers.len() {
            format!("{observed}/10 recorded positions")
        } else {
            format!("{observed}/10 recorded · {} mapped", markers.len())
        }
    } else if s.movement_tracks[*selected].is_empty() {
        "No recorded trajectory".into()
    } else if selected_route.is_none_or(|r| r.samples.is_empty()) {
        "No samples in this time range".into()
    } else {
        format!(
            "{} units · {} path segments",
            integer(selected_route.unwrap().distance),
            shown[*selected]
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
            if let Some(route) = selected_route {
                ui.weak(format!(
                    "{} connected · {} breaks",
                    crate::clock_label(route.seconds),
                    route.breaks
                ));
                if let Some(current) = route.current {
                    ui.weak(format!("Sample {}", crate::clock_label(current[0])));
                } else if !s.movement_tracks[*selected].is_empty() {
                    ui.weak("Position unavailable at cursor");
                }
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
            (
                rect,
                *selected,
                clock.unwrap_or(f64::NAN),
                shown[*selected],
                selected_route.and_then(|r| r.current),
            ),
        );
        d.insert_temp(
            egui::Id::new("movement-all-probe"),
            (all, linked, positions, shown, markers.len()),
        );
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
        let r = route(&track, 22., None, true);
        assert_eq!(r.segments.len(), 3);
        assert_eq!(r.distance, 700.);
        assert_eq!(r.current, Some(track[7]));
        assert_eq!(r.samples.len(), 7);
        let r = route(&track, 17., None, true);
        assert!(r.current.is_none());
        assert_eq!(r.segments.len(), 2);
    }
    #[test]
    fn recent_route_partition_and_paused_cache_do_not_scan_entire_match() {
        let track: Vec<Point> = (0..10000)
            .map(|i| [i as f64 * 2., i as f64, 0., 1.])
            .collect();
        let r = route(&track, 18000., Some(45), true);
        assert_eq!(r.samples.len(), 23);
        assert_eq!(r.segments.len(), 22);
        assert_eq!(r.current, Some(track[9000]));
        let ctx = egui::Context::default();
        let mut cached = None;
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let v = cached_route(ui, 0, &track, 18000., Some(45));
                    if let Some(previous) = cached.as_ref() {
                        assert!(Arc::ptr_eq(&v, previous));
                    }
                    cached = Some(v);
                });
            });
        }
        let malformed = [[0., 1., 1., 1.], [8., 8., 8., 1.], [2., 2., 2., 1.]];
        assert_eq!(
            route(&malformed, 4., Some(45), false).current,
            Some(malformed[2])
        );
        assert!(route(&malformed, 30., Some(45), false).current.is_none());
    }
    struct FixtureIcon(egui::TextureHandle);
    impl Icons for FixtureIcon {
        fn get(&mut self, _: &egui::Context, _: &str, _: &str) -> Option<egui::TextureHandle> {
            Some(self.0.clone())
        }
    }
    #[test]
    fn all_players_real_renderer_portraits_focus_and_authoritative_cursor() {
        use egui::{Event, Id, PointerButton};
        let mut s = OfflineStats {
            first_clock: Some(0.),
            last_clock: Some(320.),
            ..Default::default()
        };
        for i in 0..10 {
            s.players[i].hero = Some(format!("hero_{i}"));
            s.movement_tracks[i] = (0..=160)
                .map(|j| {
                    let t = j as f64 * 2.;
                    [
                        t,
                        i as f64 * 1100. - 5000. + t,
                        (i % 5) as f64 * 1400. - 3000.,
                        if i == 9 && t >= 300. { 0. } else { 1. },
                    ]
                })
                .collect();
        }
        for (w, h) in [(1400., 720.), (390., 640.)] {
            let ctx = egui::Context::default();
            let texture = ctx.load_texture(
                "synthetic portrait",
                egui::ColorImage::filled([48, 24], Color32::WHITE),
                Default::default(),
            );
            let texid = texture.id();
            let mut icons = FixtureIcon(texture);
            let screen = Rect::from_min_size(pos2(0., 0.), vec2(w, h));
            let mut render = |events, clock| {
                let mut seek = None;
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            seek = super::super::show_movement_with_map(
                                ui, &s, &mut icons, None, clock,
                            );
                        });
                    },
                );
                (out, seek)
            };
            let probe = || {
                ctx.data(|d| {
                    d.get_temp::<(bool, bool, [Option<[f64; 2]>; 10], [usize; 10], usize)>(Id::new(
                        "movement-all-probe",
                    ))
                })
                .unwrap()
            };
            let map_probe = || {
                ctx.data(|d| {
                    d.get_temp::<(Rect, usize, f64, usize, Option<Point>)>(Id::new(
                        "movement-map-probe",
                    ))
                })
                .unwrap()
            };
            let _ = render(vec![], Some(300.));
            let (out, seek) = render(vec![], Some(300.));
            assert_eq!(seek, None);
            let (all, linked, positions, segments, count) = probe();
            assert!(all && linked);
            assert_eq!(count, 10);
            assert_eq!(segments[0], 90);
            assert!(segments[1..].iter().all(|x| *x <= 22));
            let (map, focus, clock, _, _) = map_probe();
            assert_eq!((focus, clock), (0, 300.));
            assert!(screen.contains_rect(map));
            if w > 1000. {
                assert!(map.left() > w / 2. && map.width() > 350.);
            }
            let plot = map.shrink(1.);
            for i in 0..10 {
                let (anchor, card, sample) = ctx
                    .data(|d| {
                        d.get_temp::<(egui::Pos2, Rect, Point)>(Id::new((
                            "movement-marker-probe",
                            i,
                        )))
                    })
                    .unwrap();
                let point = s.movement_tracks[i][150];
                assert_eq!(sample, point);
                assert_eq!(positions[i], Some([point[1], point[2]]));
                assert!(map.contains_rect(card));
                assert!(
                    anchor.distance(
                        WorldBounds::calibrated(None)
                            .project(plot, point[1], point[2])
                            .unwrap()
                    ) < 0.01
                );
                let c = card.center();
                assert!(out.shapes.iter().any(|shape|matches!(&shape.shape,egui::Shape::Mesh(mesh) if mesh.texture_id==texid&&mesh.vertices.len()==34&&mesh.vertices[0].pos==c)),"portrait {i} must be painted as a circular Overview avatar");
            }
            assert!(
                ctx.data(|d| d.get_temp::<Rect>(Id::new("movement-local-slider")))
                    .is_none()
            );
            let marker = ctx
                .data(|d| {
                    d.get_temp::<(egui::Pos2, Rect, Point)>(Id::new((
                        "movement-marker-probe",
                        5usize,
                    )))
                })
                .unwrap()
                .1
                .center();
            let button = |pos, pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            assert_eq!(
                render(
                    vec![Event::PointerMoved(marker), button(marker, true)],
                    Some(300.)
                )
                .1,
                None
            );
            assert_eq!(render(vec![button(marker, false)], Some(300.)).1, None);
            assert_eq!(render(vec![], Some(300.)).1, None);
            assert_eq!(map_probe().1, 5);
            assert!(probe().0, "focusing a hero retains all mode");
            assert_eq!(probe().4, 10);
            // Explicitly enter solo mode; no implicit seek.
            let solo = ctx
                .data(|d| d.get_temp::<Rect>(Id::new("movement-single-mode")))
                .unwrap()
                .center();
            let _ = render(
                vec![Event::PointerMoved(solo), button(solo, true)],
                Some(300.),
            );
            assert_eq!(render(vec![button(solo, false)], Some(300.)).1, None);
            assert!(!probe().0);
            assert_eq!(probe().4, 1);
            let all = ctx
                .data(|d| d.get_temp::<Rect>(Id::new("movement-all-mode")))
                .unwrap()
                .center();
            let _ = render(
                vec![Event::PointerMoved(all), button(all, true)],
                Some(300.),
            );
            assert_eq!(render(vec![button(all, false)], Some(300.)).1, None);
            assert!(probe().0);
            // Timeline movement updates every current sample; scroll/idle
            // never chooses a different clock or triggers another seek.
            assert_eq!(render(vec![], Some(302.)).1, None);
            let (_, _, _, _, point) = map_probe();
            assert_eq!(point, Some(s.movement_tracks[5][151]));
            assert_eq!(render(vec![], Some(302.)).1, None);
            assert_eq!(map_probe().2, 302.);
            assert_eq!(render(vec![], Some(500.)).1, None);
            assert_eq!(map_probe().2, 500.);
            assert_eq!(
                probe().4,
                0,
                "do not clamp external time to last recorded position"
            );
            assert_eq!(render(vec![], None).1, None);
            assert!(map_probe().2.is_nan());
            assert_eq!(probe().4, 0);
            assert!(
                ctx.data(|d| d.get_temp::<Rect>(Id::new("movement-local-slider")))
                    .is_none()
            );
        }
    }
    #[test]
    fn standalone_movement_has_local_slider_but_no_implicit_seek() {
        let mut stats = OfflineStats {
            first_clock: Some(0.),
            last_clock: Some(20.),
            ..Default::default()
        };
        stats.players[0].hero = Some("axe".into());
        stats.movement_tracks[0] = vec![[0., 0., 0., 1.], [20., 1000., 0., 1.]];
        let ctx = egui::Context::default();
        let mut icons = NoIcons;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1200., 620.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert_eq!(
                        super::super::show(ui, super::super::Tab::Movement, &stats, &mut icons),
                        None
                    );
                });
            },
        );
        assert!(
            ctx.data(|d| d.get_temp::<Rect>(egui::Id::new("movement-local-slider")))
                .is_some()
        );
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
