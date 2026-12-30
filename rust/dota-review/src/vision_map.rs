//! Persistent Vision map. Locations are the recorded ward world coordinates,
//! projected against the same calibrated terrain rectangle as Overview.
use super::{VisionActions, Ward, color, player_name};
use crate::review_map::MapBackground;
use egui::{Color32, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::review_map::WorldBounds as Bounds;

// Valve's current item data (7.42a), not a reconstruction of terrain or fog:
// https://www.dota2.com/datafeed/itemdata?item_id=42&language=english
// https://www.dota2.com/datafeed/itemdata?item_id=43&language=english
const OBSERVER_VISION: f64 = 1600.;
const SENTRY_TRUE_SIGHT: f64 = 1050.;
const OBSERVER_LIFETIME: f64 = 360.;
const SENTRY_LIFETIME: f64 = 420.;
const GHOST_SECONDS: f64 = 60.;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Marker<'a> {
    Active,
    Placement,
    Removed { age: f64, cause: Cause<'a> },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cause<'a> {
    Hero(&'a str),
    LifetimeConsistent,
    Unknown,
}

fn classify(ward: &Ward, time: Option<f64>, known_rules: bool) -> Option<Marker<'_>> {
    let Some(clock) = time else {
        return Some(Marker::Placement);
    };
    if ward.active_at(clock) {
        return Some(Marker::Active);
    }
    let removed = ward.removed?;
    let age = clock - removed;
    if !ward.placed.is_finite() || removed < ward.placed || !(0. ..=GHOST_SECONDS).contains(&age) {
        return None;
    }
    let lifetime = if ward.sentry {
        SENTRY_LIFETIME
    } else {
        OBSERVER_LIFETIME
    };
    let cause = if let Some(hero) = ward.killer.as_deref().and_then(crate::hero_identity::hero) {
        Cause::Hero(hero)
    } else if known_rules && ward.killer.is_none() && (removed - ward.placed - lifetime).abs() <= 1.
    {
        // Deletion alone never proves expiry; exact observed nominal lifetime
        // on a verified ruleset is evidence, not proof. Label the timer as
        // lifetime-consistent (not confirmed), and never infer it from a
        // missing killer alone or an unknown-version recording.
        Cause::LifetimeConsistent
    } else {
        Cause::Unknown
    };
    Some(Marker::Removed { age, cause })
}

fn matching(
    data: &VisionActions,
    team: u8,
    time: Option<f64>,
    known_rules: bool,
) -> impl Iterator<Item = (&Ward, Marker<'_>)> {
    data.wards
        .iter()
        .filter(move |ward| team == 0 || team == ward.team)
        .filter_map(move |ward| classify(ward, time, known_rules).map(|state| (ward, state)))
}

fn draw_halo(painter: &egui::Painter, ward: &Ward, at: egui::Pos2, scale: f32) {
    let c = color(ward.team);
    if ward.sentry {
        // True Sight amplifies allied vision; a dashed outline avoids
        // visually implying that the area has its own ground vision.
        let radius = SENTRY_TRUE_SIGHT as f32 * scale;
        let dash = std::f32::consts::TAU / 32.;
        for i in 0..32 {
            let start = dash * i as f32;
            let end = start + dash * 0.56;
            let point = |angle: f32| at + vec2(angle.cos(), angle.sin()) * radius;
            painter.line_segment(
                [point(start), point(end)],
                Stroke::new(1.4_f32, c.gamma_multiply(0.92)),
            );
        }
    } else {
        let radius = OBSERVER_VISION as f32 * scale;
        painter.circle_filled(at, radius, c.gamma_multiply(0.17));
        painter.circle_stroke(at, radius, Stroke::new(1.15_f32, c.gamma_multiply(0.9)));
    }
}

fn paint_ward(
    painter: &egui::Painter,
    ward: &Ward,
    at: egui::Pos2,
    radius: f32,
    c: Color32,
    ghost: bool,
) {
    let fill = if ghost {
        Color32::from_black_alpha(140)
    } else {
        c
    };
    let outline = Stroke::new(1.4_f32, if ghost { c } else { Color32::from_gray(15) });
    if ward.sentry {
        painter.add(egui::Shape::convex_polygon(
            vec![
                at - vec2(0., radius),
                at + vec2(radius, 0.),
                at + vec2(0., radius),
                at - vec2(radius, 0.),
            ],
            fill,
            outline,
        ));
    } else {
        painter.circle(at, radius, fill, outline);
        if !ghost {
            painter.circle_filled(at, (radius * 0.3).max(1.), Color32::from_gray(24));
        }
    }
}

fn killer_portrait_rect(at: egui::Pos2, radius: f32) -> Rect {
    let width = (radius * 4.4).clamp(19., 32.);
    let height = width * 0.64;
    Rect::from_center_size(
        at - vec2(0., radius + height / 2. + 3.),
        vec2(width, height),
    )
}

fn paint_removed_badge(
    ui: &Ui,
    painter: &egui::Painter,
    icons: &mut dyn crate::icons::Icons,
    at: egui::Pos2,
    radius: f32,
    age: f64,
    cause: Cause<'_>,
) -> bool {
    let alpha = (220. - 100. * (age / GHOST_SECONDS)) as u8;
    let c = Color32::from_white_alpha(alpha);
    match cause {
        Cause::Hero(hero) => {
            let portrait = killer_portrait_rect(at, radius);
            let height = portrait.height();
            painter.line_segment(
                [at - vec2(0., radius), portrait.center_bottom()],
                Stroke::new(1.2_f32, c),
            );
            painter.rect_filled(portrait.expand(1.), 2., Color32::from_black_alpha(200));
            if let Some(texture) = icons.get(ui.ctx(), "heroes", hero) {
                crate::icons::paint_fitted(painter, portrait, &texture, c);
                painter.rect_stroke(
                    portrait.expand(1.),
                    2.,
                    Stroke::new(1.0_f32, c),
                    egui::StrokeKind::Inside,
                );
                true
            } else {
                // The kill is known even when portrait art has not yet loaded.
                painter.text(
                    portrait.center(),
                    egui::Align2::CENTER_CENTER,
                    crate::phosphor::glyph("skull"),
                    egui::FontId::proportional(height),
                    c,
                );
                false
            }
        }
        Cause::LifetimeConsistent => {
            let r = radius * 0.65;
            painter.circle_stroke(at, r, Stroke::new(1.1_f32, c));
            painter.line_segment([at, at - vec2(0., r * 0.66)], Stroke::new(1.1_f32, c));
            painter.line_segment([at, at + vec2(r * 0.52, 0.)], Stroke::new(1.1_f32, c));
            false
        }
        Cause::Unknown => {
            // A hollow neutral dash is not a kill or timer.
            painter.line_segment(
                [at - vec2(radius * 0.45, 0.), at + vec2(radius * 0.45, 0.)],
                Stroke::new(1.2_f32, c),
            );
            false
        }
    }
}

pub(super) fn draw_map(
    ui: &mut Ui,
    data: &VisionActions,
    icons: &mut dyn crate::icons::Icons,
    background: Option<&MapBackground>,
    team: u8,
    clock: Option<f64>,
    global_timeline: bool,
    seek_from_log: Option<f64>,
) -> Option<f64> {
    let time_id = ui.id().with("map-time-mode");
    let clock_id = ui.id().with("map-clock");
    let range_id = ui.id().with("map-range");
    let clock = clock.filter(|v| v.is_finite());
    let mut at_time = ui
        .data(|d| d.get_temp::<bool>(time_id))
        .unwrap_or(global_timeline || clock.is_some());
    if seek_from_log.is_some() {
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
    let mut selected = seek_from_log
        .or(clock)
        .or_else(|| {
            (!global_timeline)
                .then(|| ui.data(|d| d.get_temp::<f64>(clock_id)))
                .flatten()
        })
        .unwrap_or(latest);
    if !global_timeline {
        selected = selected.clamp(earliest, latest);
    }
    let mut ranges = ui.data(|d| d.get_temp::<bool>(range_id)).unwrap_or(true);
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
    if at_time && global_timeline {
        // This is a read-only readout of the outer review cursor, not a
        // second time control. A frame redraw cannot initiate another seek.
        ui.horizontal_wrapped(|ui| {
            ui.monospace(crate::clock_label(selected)).on_hover_text("Match timeline");
            ui.weak("● Vision · ◇ True sight").on_hover_text("Nominal observer vision 1600 (solid), sentry true sight 1050 (dashed). Not actual fog of war.");
        });
    } else if at_time {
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
        if !global_timeline {
            d.insert_temp(clock_id, selected);
        }
    });

    let time = at_time.then_some(selected);
    let bounds = Bounds::calibrated(background);
    let known_rules = background.is_some_and(|b| !b.approximate && b.label.contains("7.42a build"));
    let total = matching(data, team, time, known_rules).count();
    let legend = |ui: &mut Ui| {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(color(2), "Radiant");
            ui.colored_label(color(3), "Dire");
            ui.weak("● Observer · ◇ Sentry");
        });
    };
    // Reserve one readable line for terrain provenance and one for the
    // legend if viewport height allows it. Even very short pages keep the map.
    let footer_height = if ui.available_height() > 150. {
        48.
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
    let mut visible: Vec<_> = matching(data, team, time, known_rules)
        .filter_map(|(ward, state)| {
            bounds
                .project(plot, ward.x, ward.y)
                .map(|at| (ward, at, state))
        })
        .collect();
    // Paint fading ghosts first, so new wards at the same location stay visible.
    visible.sort_by_key(|(_, _, state)| !matches!(state, Marker::Removed { .. }));

    let mut halo_count = [0usize; 2];
    if at_time && ranges {
        let scale = plot.width() / (bounds.x1 - bounds.x0) as f32;
        for (ward, at, state) in &visible {
            if matches!(state, Marker::Active) {
                draw_halo(&painter, ward, *at, scale);
                halo_count[usize::from(ward.sentry)] += 1;
            }
        }
    }
    let marker = (side / 75.).clamp(3., 7.);
    let hit = response.hover_pos().and_then(|mouse| {
        visible
            .iter()
            .rev()
            .filter_map(|entry @ (_, at, state)| {
                let marker_dist = mouse.distance(*at);
                let portrait_dist = if matches!(
                    state,
                    Marker::Removed {
                        cause: Cause::Hero(_),
                        ..
                    }
                ) {
                    let portrait = killer_portrait_rect(*at, marker);
                    portrait
                        .expand(2.)
                        .contains(mouse)
                        .then(|| mouse.distance(portrait.center()))
                } else {
                    None
                };
                (marker_dist <= marker + 4. || portrait_dist.is_some()).then(|| {
                    (
                        entry,
                        marker_dist.min(portrait_dist.unwrap_or(f32::INFINITY)),
                    )
                })
            })
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(entry, _)| entry)
    });
    let mut ghost_counts = [0usize; 4]; // hero, lifetime, unknown, actual portrait
    for (ward, at, state) in &visible {
        let c = color(ward.team);
        let selected = hit.is_some_and(|(hit, _, _)| std::ptr::eq(*ward, *hit));
        let radius = if matches!(state, Marker::Removed { .. }) {
            marker
        } else {
            marker + if selected { 2. } else { 0. }
        };
        if selected && matches!(state, Marker::Removed { .. }) {
            painter.circle_stroke(*at, marker + 2., Stroke::new(1.0_f32, Color32::WHITE));
        }
        match *state {
            Marker::Removed { age, cause } => {
                let alpha = 0.80 - 0.38 * (age / GHOST_SECONDS) as f32;
                paint_ward(&painter, ward, *at, radius, c.gamma_multiply(alpha), true);
                let portrait = paint_removed_badge(ui, &painter, icons, *at, radius, age, cause);
                ghost_counts[match cause {
                    Cause::Hero(_) => 0,
                    Cause::LifetimeConsistent => 1,
                    Cause::Unknown => 2,
                }] += 1;
                ghost_counts[3] += usize::from(portrait);
            }
            _ => paint_ward(&painter, ward, *at, radius, c, false),
        }
    }
    if let Some((ward, _, state)) = hit {
        let (when, detail, action) = match *state {
            Marker::Removed { cause, .. } => {
                let detail = match cause {
                    Cause::Hero(hero) => format!("Recorded killer: {}", crate::hero_title(hero)),
                    Cause::LifetimeConsistent => {
                        "Likely timer expiry: recorded lifetime matches the nominal duration (not confirmed)".into()
                    }
                    Cause::Unknown => "Removal recorded; cause unknown".into(),
                };
                (
                    ward.removed.unwrap_or(ward.placed),
                    detail,
                    "Click to seek removal",
                )
            }
            Marker::Active => (
                ward.placed,
                if ward.sentry {
                    "Nominal true sight 1050; only within existing allied vision".into()
                } else {
                    "Nominal ground vision 1600; not terrain-adjusted".into()
                },
                "Click to seek placement",
            ),
            Marker::Placement => (
                ward.placed,
                "Recorded placement; no simultaneous coverage".into(),
                "Click to seek placement",
            ),
        };
        if response.clicked() {
            seek = Some(when);
            ui.data_mut(|d| {
                d.insert_temp(time_id, true);
                if !global_timeline {
                    d.insert_temp(clock_id, when);
                }
            });
        }
        response.clone().on_hover_text(format!(
            "{} · {} · {}\nPlaced {} · Ended {}\n{}\n{}",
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
            detail,
            action,
        ));
    }
    // Compact in-map status preserves the map even for empty data.
    let label = if total == 0 {
        if at_time {
            "No active or recently removed wards".to_owned()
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
        if at_time {
            let ghosts = ghost_counts[..3].iter().sum::<usize>();
            format!(
                "{} active · {} removed ≤60s",
                visible.len() - ghosts,
                ghosts
            )
        } else {
            format!("{} placements", visible.len())
        }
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
        ui.horizontal_wrapped(|ui| {
            ui.weak("Solid: vision 1600 · dashed: true sight 1050").on_hover_text("Nominal 7.42a ranges, not actual fog of war. Sentry provides detection only within existing allied vision; terrain, height and obstructions are not modeled. Older versions may differ.");
        });
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(if background.is_some() {
                if background.is_some_and(|b| b.approximate) { "Approx. terrain" } else { "Terrain reference" }
            } else { "Schematic" }).weak()).truncate()).on_hover_text(provenance);
            if at_time {
                ui.checkbox(&mut ranges, "Halos").on_hover_text("Toggle nominal observer ground vision and sentry true sight. Removed wards have no halo. Timer badges indicate lifetime-consistent expiry, not confirmation.");
                ui.data_mut(|d| d.insert_temp(range_id, ranges));
            }
        });
    } else {
        response.on_hover_text(format!("{provenance}\nNominal observer vision 1600 (solid), sentry true sight 1050 (dashed); terrain and existing allied vision not reconstructed. Ghosts remain 60s; clock indicates lifetime-consistent expiry, not confirmation."));
    }
    #[cfg(test)]
    ui.data_mut(|d| {
        d.insert_temp(
            egui::Id::new("vision-map-probe"),
            (rect, team, time, visible.len()),
        );
        d.insert_temp(
            egui::Id::new("vision-marker-probe"),
            (halo_count, ghost_counts, at_time && !global_timeline),
        );
    });
    seek
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ward(
        sentry: bool,
        x: f64,
        y: f64,
        placed: f64,
        removed: Option<f64>,
        killer: Option<&str>,
    ) -> Ward {
        Ward {
            sentry,
            team: if sentry { 3 } else { 2 },
            owner: None,
            x,
            y,
            placed,
            removed,
            killer: killer.map(str::to_owned),
        }
    }

    #[test]
    fn removal_is_bounded_and_expiry_requires_timing_evidence_and_known_rules() {
        let killed = ward(false, 0., 0., 10., Some(370.), Some("axe"));
        assert_eq!(classify(&killed, Some(369.999), true), Some(Marker::Active));
        assert_eq!(
            classify(&killed, Some(430.), true),
            Some(Marker::Removed {
                age: 60.,
                cause: Cause::Hero("axe")
            })
        );
        assert_eq!(classify(&killed, Some(430.001), true), None);
        let likely = ward(true, 0., 0., 10., Some(430.), None);
        assert_eq!(
            classify(&likely, Some(430.), true),
            Some(Marker::Removed {
                age: 0.,
                cause: Cause::LifetimeConsistent
            })
        );
        assert_eq!(
            classify(&likely, Some(430.), false),
            Some(Marker::Removed {
                age: 0.,
                cause: Cause::Unknown
            })
        );
        let unknown = ward(false, 0., 0., 10., Some(80.), None);
        assert_eq!(
            classify(&unknown, Some(80.), true),
            Some(Marker::Removed {
                age: 0.,
                cause: Cause::Unknown
            })
        );
        let unrecognized = ward(false, 0., 0., 10., Some(370.), Some("unknown_unit"));
        assert_eq!(
            classify(&unrecognized, Some(370.), true),
            Some(Marker::Removed {
                age: 0.,
                cause: Cause::Unknown
            })
        );
        let future = ward(false, 0., 0., 40., None, None);
        assert_eq!(classify(&future, Some(20.), true), None);
    }

    struct TestIcons {
        portrait: egui::TextureHandle,
        requests: Vec<String>,
    }
    impl crate::icons::Icons for TestIcons {
        fn get(
            &mut self,
            _: &egui::Context,
            kind: &str,
            name: &str,
        ) -> Option<egui::TextureHandle> {
            if kind == "heroes" && name == "axe" {
                self.requests.push(name.to_owned());
                Some(self.portrait.clone())
            } else {
                None
            }
        }
    }

    #[test]
    fn actual_vision_renderer_draws_both_active_halos_and_removal_badges_without_extra_seek() {
        use egui::{Event, Id, PointerButton};
        let ctx = egui::Context::default();
        let texture = ctx.load_texture(
            "test-map",
            egui::ColorImage::filled([4, 4], Color32::from_gray(80)),
            Default::default(),
        );
        let portrait = ctx.load_texture(
            "test-killer",
            egui::ColorImage::filled([4, 3], Color32::WHITE),
            Default::default(),
        );
        let mut icons = TestIcons {
            portrait,
            requests: vec![],
        };
        let data = VisionActions {
            duration: 800.,
            wards: vec![
                ward(false, -3000., 3000., 470., None, None),
                ward(true, 3500., 3000., 480., None, None),
                ward(false, -3500., -3000., 200., Some(480.), Some("axe")),
                ward(false, 0., -3000., 100., Some(460.), None),
                ward(true, 3500., -3000., 230., Some(490.), None),
            ],
            ..Default::default()
        };
        let bg = crate::review_map::background(texture.id(), &serde_json::json!({ "map":{"name":"dota"}, "dk2b_game_version":{"client":"7052","server":"7052","revision":"11365878"}})).unwrap();
        let mut render = |clock: Option<f64>, events: Vec<Event>| {
            let mut seek = None;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1400., 650.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        seek = super::super::show_at_clock(ui, &data, &mut icons, Some(&bg), clock);
                    });
                },
            );
            (seek, output)
        };
        let probe = || {
            ctx.data(|d| {
                d.get_temp::<([usize; 2], [usize; 4], bool)>(Id::new("vision-marker-probe"))
            })
            .unwrap()
        };
        let map_rect = || {
            ctx.data(|d| d.get_temp::<(Rect, u8, Option<f64>, usize)>(Id::new("vision-map-probe")))
                .unwrap()
        };
        assert_eq!(render(Some(500.), vec![]).0, None);
        let (seek, frame) = render(Some(500.), vec![]);
        assert_eq!(seek, None);
        assert_eq!(probe(), ([1, 1], [1, 1, 1, 1], false));
        let (rect, _, time, count) = map_rect();
        assert_eq!((time, count), (Some(500.), 5));
        // Both halos must have nonzero painter primitives; actual glyphs are
        // tested via the probe and portrait texture, not just classifier.
        let plot = rect.shrink(1.);
        let bounds = Bounds::calibrated(Some(&bg));
        let observer_radius =
            OBSERVER_VISION as f32 * plot.width() / (bounds.x1 - bounds.x0) as f32;
        let sentry_radius =
            SENTRY_TRUE_SIGHT as f32 * plot.width() / (bounds.x1 - bounds.x0) as f32;
        let observer_at = bounds.project(plot, -3000., 3000.).unwrap();
        let sentry_at = bounds.project(plot, 3500., 3000.).unwrap();
        assert!(frame.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Circle(c) if c.center.distance(observer_at)<0.5 && (c.radius-observer_radius).abs()<0.5)));
        assert_eq!(frame.shapes.iter().filter(|s| matches!(&s.shape,egui::Shape::LineSegment{points,..} if points.iter().all(|p| (p.distance(sentry_at)-sentry_radius).abs()<0.5))).count(),32);
        // Ghost click seeks the recorded removal exactly once, without the
        // map owning its own slider or re-issuing that seek on redraw.
        let ghost_at = bounds.project(plot, -3500., -3000.).unwrap();
        let ghost = killer_portrait_rect(ghost_at, (rect.width() / 75.).clamp(3., 7.)).center();
        let button = |pressed| Event::PointerButton {
            pos: ghost,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        assert_eq!(
            render(Some(500.), vec![Event::PointerMoved(ghost), button(true)]).0,
            None
        );
        assert_eq!(render(Some(500.), vec![button(false)]).0, Some(480.));
        assert_eq!(render(Some(500.), vec![]).0, None);
        assert_eq!(map_rect().2, Some(500.));
        assert_eq!(render(Some(520.), vec![]).0, None);
        assert_eq!(probe(), ([1, 1], [1, 1, 1, 1], false));
        assert_eq!(render(Some(521.), vec![]).0, None);
        assert_eq!(probe(), ([1, 1], [1, 0, 1, 1], false));
        assert_eq!(render(Some(541.), vec![]).0, None);
        assert_eq!(probe(), ([1, 1], [0, 0, 1, 0], false));
        assert_eq!(render(Some(551.), vec![]).0, None);
        assert_eq!(probe(), ([1, 1], [0, 0, 0, 0], false));
        assert_eq!(render(None, vec![]).0, None);
        assert!(!probe().2);
        assert!(!icons.requests.is_empty());
    }

    #[test]
    fn standalone_fallback_clock_only_appears_when_explicitly_selected() {
        use egui::{Event, Id, PointerButton};
        let ctx = egui::Context::default();
        let tex = ctx.load_texture(
            "stub",
            egui::ColorImage::filled([2, 2], Color32::WHITE),
            Default::default(),
        );
        let mut icons = TestIcons {
            portrait: tex,
            requests: vec![],
        };
        let data = VisionActions {
            duration: 100.,
            wards: vec![ward(false, 0., 0., 0., None, None)],
            ..Default::default()
        };
        let mut render = |events| {
            let mut seek = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1200., 650.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        seek = super::super::show_with_map(ui, &data, &mut icons, None)
                    });
                },
            );
            seek
        };
        let probe = || {
            ctx.data(|d| {
                d.get_temp::<([usize; 2], [usize; 4], bool)>(Id::new("vision-marker-probe"))
            })
            .unwrap()
        };
        assert_eq!(render(vec![]), None);
        assert_eq!(render(vec![]), None);
        assert!(!probe().2);
        let pos = ctx
            .data(|d| d.get_temp::<Rect>(Id::new(("vision-map-time-mode", true))))
            .unwrap()
            .center();
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        assert_eq!(render(vec![Event::PointerMoved(pos), button(true)]), None);
        assert_eq!(render(vec![button(false)]), None);
        assert!(probe().2);
        assert_eq!(render(vec![]), None);
    }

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
