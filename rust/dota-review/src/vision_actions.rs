use crate::icons::Icons;
use egui::{Color32, Sense, Ui};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[path = "vision_map.rs"]
mod vision_map;
use vision_map::draw_map;

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VisionActions {
    pub players: BTreeMap<u8, ActionPlayer>,
    pub wards: Vec<Ward>,
    pub duration: f64,
}
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActionPlayer {
    pub hero: Option<String>,
    pub team: Option<u8>,
    pub orders: BTreeMap<i32, u64>,
    pub bins: BTreeMap<i32, u64>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ward {
    pub sentry: bool,
    pub team: u8,
    pub owner: Option<u8>,
    pub x: f64,
    pub y: f64,
    pub placed: f64,
    pub removed: Option<f64>,
    #[serde(default)]
    pub killer: Option<String>,
    #[serde(default, skip_serializing_if = "WardEndReason::is_unknown")]
    pub end_reason: WardEndReason,
    /// A combat-log actor that was not an unambiguous real hero (for
    /// example a summoned unit or illusion). Never used as a hero portrait.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removal_actor: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WardEndReason {
    #[default]
    Unknown,
    Destroyed,
    Expired,
}
impl WardEndReason {
    fn is_unknown(&self) -> bool {
        *self == Self::Unknown
    }
}

/// Raw combat-log evidence joined with a real ward life-state transition.
#[derive(Clone, Debug, PartialEq)]
pub struct WardDeathEvent {
    pub sentry: bool,
    pub team: Option<u8>,
    pub clock: f64,
    pub position: Option<[f64; 2]>,
    pub attacker: Option<String>,
    pub attacker_illusion: bool,
}

/// Death entries often omit coordinates. Require a recorded life-state
/// transition, matching type and either target team or coordinates, and an
/// exclusive match on both sides. Never attribute via delayed entity deletion.
pub fn apply_ward_death_evidence(
    wards: &mut [Ward],
    observed_deaths: &[(usize, f64)],
    events: &[WardDeathEvent],
) {
    let mut unique_events = Vec::new();
    for event in events {
        if event.clock.is_finite() && !unique_events.contains(&event) {
            unique_events.push(event);
        }
    }
    let candidates: Vec<Vec<usize>> = unique_events
        .iter()
        .map(|e| {
            observed_deaths
                .iter()
                .filter_map(|&(i, t)| {
                    let w = wards.get(i)?;
                    if w.sentry != e.sentry
                        || (t - e.clock).abs() > 0.2
                        || w.placed > t
                        || e.team.is_some_and(|team| team != w.team)
                        || (e.team.is_none() && e.position.is_none())
                        || e.position.is_some_and(|[x, y]| {
                            !x.is_finite() || !y.is_finite() || (w.x - x).hypot(w.y - y) > 120.
                        })
                    {
                        return None;
                    }
                    Some(i)
                })
                .collect()
        })
        .collect();
    for (event, candidates_for_event) in unique_events.into_iter().zip(&candidates) {
        let [i] = candidates_for_event.as_slice() else {
            continue;
        };
        if candidates.iter().filter(|c| c.contains(i)).count() != 1 {
            continue;
        }
        let w = &mut wards[*i];
        let Some(actor) = event
            .attacker
            .as_deref()
            .filter(|name| !name.is_empty() && name.len() <= 96)
        else {
            continue;
        };
        let self_ward = if w.sentry {
            "npc_dota_sentry_wards"
        } else {
            "npc_dota_observer_wards"
        };
        if actor == self_ward {
            // Real log reports the ward itself as attacker upon expiry.
            // Corroborate with its observed nominal lifetime (360/420s).
            let lifetime = if w.sentry { 420. } else { 360. };
            if w.removed
                .is_some_and(|r| (r - w.placed - lifetime).abs() <= 1.)
            {
                w.end_reason = WardEndReason::Expired;
            }
        } else {
            w.end_reason = WardEndReason::Destroyed;
            if let Some(hero) = crate::hero_identity::hero(actor) {
                if event.attacker_illusion {
                    w.removal_actor = Some(format!("{} (illusion)", crate::hero_title(hero)));
                } else {
                    w.killer = Some(hero.to_owned());
                }
            } else if actor.starts_with("npc_dota_") {
                w.removal_actor = Some(actor.to_owned());
            }
        }
    }
}

impl Ward {
    pub fn active_at(&self, clock: f64) -> bool {
        clock.is_finite()
            && clock >= self.placed
            && self.removed.is_none_or(|removed| clock < removed)
    }
}
fn color(team: u8) -> Color32 {
    match team {
        2 => Color32::from_rgb(104, 214, 157),
        3 => Color32::from_rgb(228, 121, 118),
        _ => Color32::GRAY,
    }
}
fn player_name(v: &VisionActions, id: Option<u8>) -> String {
    id.and_then(|id| v.players.get(&id))
        .and_then(|p| p.hero.as_ref())
        .map(|s| s.replace('_', " "))
        .unwrap_or_else(|| "Unknown".into())
}
pub fn show(ui: &mut Ui, data: &VisionActions, icons: &mut dyn Icons) -> Option<f64> {
    show_with_map(ui, data, icons, None)
}
pub fn show_with_map(
    ui: &mut Ui,
    data: &VisionActions,
    icons: &mut dyn Icons,
    background: Option<&crate::review_map::MapBackground>,
) -> Option<f64> {
    show_impl(ui, data, icons, background, None, false)
}

/// With a review cursor, the map follows the selected snapshot. Older callers
/// can use show_with_map and the map's own time selector.
pub fn show_at_clock(
    ui: &mut Ui,
    data: &VisionActions,
    icons: &mut dyn Icons,
    background: Option<&crate::review_map::MapBackground>,
    clock: Option<f64>,
) -> Option<f64> {
    show_impl(ui, data, icons, background, clock, true)
}

fn show_impl(
    ui: &mut Ui,
    data: &VisionActions,
    icons: &mut dyn Icons,
    background: Option<&crate::review_map::MapBackground>,
    clock: Option<f64>,
    global_timeline: bool,
) -> Option<f64> {
    crate::offline_stats::bounded_page(ui, "vision-actions-page", |ui| {
        let mode_id = ui.id().with("vision-actions-mode");
        let filter_id = ui.id().with("ward-filter");
        let mut mode = ui.data(|d| d.get_temp::<usize>(mode_id)).unwrap_or(0);
        let mut filter = ui.data(|d| d.get_temp::<u8>(filter_id)).unwrap_or(0);
        crate::review_tabs::row(ui, crate::review_tabs::Level::View, |ui| {
            for (value, label) in [(0, "Ward log"), (1, "Actions")] {
                let response = crate::review_tabs::select(
                    ui,
                    crate::review_tabs::Level::View,
                    &mut mode,
                    value,
                    label,
                );
                #[cfg(test)]
                ui.data_mut(|d| {
                    d.insert_temp(egui::Id::new(("vision-mode", value)), response.rect)
                });
                #[cfg(not(test))]
                let _ = response;
            }
        });
        crate::review_tabs::row(ui, crate::review_tabs::Level::Filter, |ui| {
            for (v, label) in [(0, "Both teams"), (2, "Radiant"), (3, "Dire")] {
                let response = crate::review_tabs::select(
                    ui,
                    crate::review_tabs::Level::Filter,
                    &mut filter,
                    v,
                    label,
                );
                #[cfg(test)]
                ui.data_mut(|d| d.insert_temp(egui::Id::new(("vision-team", v)), response.rect));
                #[cfg(not(test))]
                let _ = response;
            }
        });
        ui.data_mut(|d| {
            d.insert_temp(mode_id, mode);
            d.insert_temp(filter_id, filter);
        });

        let body = ui.available_rect_before_wrap();
        let (log, map) = split_body(body, ui.spacing().item_spacing.x.max(8.));
        let mut log_ui = bounded_child(ui, log, "vision-log");
        let mut seek = if mode == 0 {
            ward_log(&mut log_ui, data, icons, filter)
        } else {
            actions(&mut log_ui, data, icons, filter)
        };
        let mut map_ui = bounded_child(ui, map, "vision-map");
        if let Some(map_seek) = draw_map(
            &mut map_ui,
            data,
            icons,
            background,
            filter,
            clock,
            global_timeline,
            seek,
        ) {
            seek = Some(map_seek);
        }
        ui.advance_cursor_after_rect(body);
        seek
    })
    .0
}

/// The review page is deliberately bounded; the map has an independent slot,
/// so a scrollable log or mode change cannot push it out of view.
pub(crate) fn split_body(body: egui::Rect, gap: f32) -> (egui::Rect, egui::Rect) {
    if body.width() >= 680. {
        let map_width = (body.height().max(240.) + 8.)
            .min(body.width() * 0.48)
            .min(body.width() - 330. - gap);
        let x = body.right() - map_width;
        (
            egui::Rect::from_min_max(body.min, egui::pos2(x - gap, body.bottom())),
            egui::Rect::from_min_max(egui::pos2(x, body.top()), body.max),
        )
    } else {
        let map_height = (body.height() * 0.56).min(body.width() + 45.);
        let y = body.top() + map_height;
        (
            egui::Rect::from_min_max(
                egui::pos2(body.left(), (y + gap).min(body.bottom())),
                body.max,
            ),
            egui::Rect::from_min_max(body.min, egui::pos2(body.right(), y)),
        )
    }
}

pub(crate) fn bounded_child(parent: &mut Ui, rect: egui::Rect, id: &'static str) -> Ui {
    let mut child = parent.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.set_clip_rect(rect.intersect(parent.clip_rect()));
    child.set_max_width(rect.width());
    child.set_max_height(rect.height());
    child
}

fn ward_log(ui: &mut Ui, data: &VisionActions, icons: &mut dyn Icons, filter: u8) -> Option<f64> {
    let mut seek = None;
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(
            color(2),
            format!(
                "Radiant: {}",
                data.wards.iter().filter(|w| w.team == 2).count()
            ),
        );
        ui.colored_label(
            color(3),
            format!(
                "Dire: {}",
                data.wards.iter().filter(|w| w.team == 3).count()
            ),
        );
        let wards = data
            .wards
            .iter()
            .filter(|w| filter == 0 || w.team == filter);
        ui.label(format!(
            "{} Observer · {} Sentry",
            wards.clone().filter(|w| !w.sentry).count(),
            wards.filter(|w| w.sentry).count()
        ));
    });
    let sort_id = ui.id().with("ward-sort");
    let mut sort = ui
        .data(|d| d.get_temp::<(usize, bool)>(sort_id))
        .unwrap_or((0, true));
    let mut wards: Vec<_> = data
        .wards
        .iter()
        .filter(|w| filter == 0 || filter == w.team)
        .collect();
    wards.sort_by(|a, b| {
        let c = match sort.0 {
            1 => a.sentry.cmp(&b.sentry),
            2 => player_name(data, a.owner).cmp(&player_name(data, b.owner)),
            3 => a
                .removed
                .unwrap_or(data.duration)
                .total_cmp(&b.removed.unwrap_or(data.duration)),
            4 => (a.removed.unwrap_or(data.duration) - a.placed)
                .total_cmp(&(b.removed.unwrap_or(data.duration) - b.placed)),
            5 => a.killer.cmp(&b.killer),
            _ => a.placed.total_cmp(&b.placed),
        };
        if sort.1 { c } else { c.reverse() }
    });
    if wards.is_empty() {
        ui.weak("No recorded wards for this selection.");
        return None;
    }
    // The left pane can be narrower than the six-column log. Scroll
    // horizontally as one unit so headers and rows remain aligned.
    let body_height = (ui.available_height() - 45.).max(1.);
    let widths = [58., 60., 142., 65., 66., 132.];
    egui::ScrollArea::horizontal()
        .id_salt("ward-log-columns")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, label) in ["Placed", "Type", "Owner", "Ended", "Lifetime", "Killed by"]
                    .into_iter()
                    .enumerate()
                {
                    if ui
                        .add_sized(
                            [widths[i], 23.],
                            egui::Button::new(format!(
                                "{label}{}",
                                if sort.0 == i {
                                    if sort.1 { " ↑" } else { " ↓" }
                                } else {
                                    ""
                                }
                            ))
                            .frame(false),
                        )
                        .clicked()
                    {
                        sort = (i, sort.0 != i || !sort.1);
                    }
                }
            });
            ui.data_mut(|d| d.insert_temp(sort_id, sort));
            egui::ScrollArea::vertical()
                .id_salt("ward-log-only")
                .max_height(body_height)
                .auto_shrink([false, false])
                .show_rows(ui, 25., wards.len(), |ui, range| {
                    for j in range {
                        let w = wards[j];
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(widths[0], 23.),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    if crate::offline_stats::time_link(ui, w.placed).clicked() {
                                        seek = Some(w.placed);
                                    }
                                },
                            );
                            ui.allocate_ui_with_layout(
                                egui::vec2(widths[1], 23.),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let key = if w.sentry {
                                        "ward_sentry"
                                    } else {
                                        "ward_observer"
                                    };
                                    if let Some(t) = icons.get(ui.ctx(), "items", key) {
                                        ui.add(
                                            egui::Image::new(&t)
                                                .fit_to_exact_size(egui::vec2(28., 19.)),
                                        )
                                        .on_hover_text(
                                            if w.sentry { "Sentry" } else { "Observer" },
                                        );
                                    } else {
                                        ui.colored_label(
                                            color(w.team),
                                            if w.sentry { "Sentry" } else { "Observer" },
                                        );
                                    }
                                },
                            );
                            ui.allocate_ui_with_layout(
                                egui::vec2(widths[2], 23.),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let name = player_name(data, w.owner);
                                    if let Some(h) = w
                                        .owner
                                        .and_then(|id| data.players.get(&id))
                                        .and_then(|p| p.hero.as_deref())
                                    {
                                        if let Some(tex) = icons.get(ui.ctx(), "heroes", h) {
                                            ui.add(
                                                egui::Image::new(&tex)
                                                    .fit_to_exact_size(egui::vec2(31., 20.)),
                                            );
                                        }
                                    }
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(crate::hero_title(&name))
                                                .color(color(w.team)),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                            ui.allocate_ui_with_layout(
                                egui::vec2(widths[3], 23.),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.monospace(crate::clock_label(
                                        w.removed.unwrap_or(data.duration),
                                    ));
                                },
                            );
                            ui.allocate_ui_with_layout(
                                egui::vec2(widths[4], 23.),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.monospace(crate::clock_label(
                                        (w.removed.unwrap_or(data.duration) - w.placed).max(0.),
                                    ))
                                    .on_hover_text(format!("x {:.0}, y {:.0}", w.x, w.y));
                                },
                            );
                            ui.allocate_ui_with_layout(
                                egui::vec2(widths[5], 23.),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    if let Some(k) = &w.killer {
                                        if let Some(t) = icons.get(ui.ctx(), "heroes", k) {
                                            ui.add(
                                                egui::Image::new(&t)
                                                    .fit_to_exact_size(egui::vec2(28., 19.)),
                                            );
                                        }
                                        ui.add(egui::Label::new(crate::hero_title(k)).truncate());
                                    } else {
                                        ui.weak("–");
                                    }
                                },
                            );
                        });
                    }
                });
        });
    seek
}

fn actions(ui: &mut Ui, data: &VisionActions, icons: &mut dyn Icons, filter: u8) -> Option<f64> {
    let mut seek = None;
    ui.heading("Actions");
    if data
        .players
        .values()
        .all(|p| p.orders.is_empty() || (filter != 0 && p.team != Some(filter)))
    {
        ui.weak("Player unit orders not available for this selection.");
        return None;
    }
    ui.weak("Recorded unit orders per minute; not mouse clicks or keyboard inputs.");
    let id = ui.id().with("action_sort");
    let mut sort = ui
        .data_mut(|d| d.get_temp::<(usize, bool)>(id))
        .unwrap_or((1, false));
    let counts = |p: &ActionPlayer| {
        let get = |keys: &[i32]| {
            keys.iter()
                .map(|k| p.orders.get(k).copied().unwrap_or(0))
                .sum::<u64>()
        };
        let total = p.orders.values().sum::<u64>();
        let movement = get(&[1, 2, 28, 29, 39]);
        let attacks = get(&[3, 4]);
        let casts = get(&[5, 6, 7, 8, 9, 20, 26, 40]);
        [
            0,
            total,
            movement,
            attacks,
            casts,
            total.saturating_sub(movement + attacks + casts),
        ]
    };
    let mut rows: Vec<_> = data
        .players
        .iter()
        .filter(|(_, p)| !p.orders.is_empty() && (filter == 0 || p.team == Some(filter)))
        .collect();
    rows.sort_by(|(aid, a), (bid, b)| {
        let cmp = if sort.0 == 0 {
            a.hero.cmp(&b.hero)
        } else {
            counts(a)[sort.0].cmp(&counts(b)[sort.0])
        };
        (if sort.1 { cmp } else { cmp.reverse() }).then_with(|| aid.cmp(bid))
    });
    let wide = ui.available_width() >= 560.;
    egui::ScrollArea::both()
        .id_salt("action-table-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new(id.with("table"))
                .striped(true)
                .num_columns(if wide { 7 } else { 3 })
                .show(ui, |ui| {
                    for (i, heading) in ["Hero", "Orders/min", "Move", "Attack", "Cast", "Other"]
                        .into_iter()
                        .enumerate()
                        .take(if wide { 6 } else { 2 })
                    {
                        let label = if sort.0 == i {
                            format!("{heading} {}", if sort.1 { "↑" } else { "↓" })
                        } else {
                            heading.to_owned()
                        };
                        if ui.small_button(label).clicked() {
                            sort = if sort.0 == i {
                                (i, !sort.1)
                            } else {
                                (i, i == 0)
                            };
                            ui.data_mut(|d| d.insert_temp(id, sort));
                            ui.ctx().request_repaint();
                        }
                    }
                    ui.weak("Activity");
                    ui.end_row();
                    for (pid, p) in rows {
                        let c = counts(p);
                        ui.horizontal(|ui| {
                            if let Some(hero) = p.hero.as_deref() {
                                if let Some(tex) = icons.get(ui.ctx(), "heroes", hero) {
                                    ui.add(
                                        egui::Image::new(&tex)
                                            .fit_to_exact_size(egui::vec2(34., 20.)),
                                    )
                                    .on_hover_text(crate::hero_title(hero));
                                }
                            }
                            ui.label(
                                egui::RichText::new(player_name(data, Some(*pid)))
                                    .color(color(p.team.unwrap_or(0))),
                            );
                        });
                        ui.label(format!(
                            "{:.1}",
                            c[1] as f64 / (data.duration / 60.).max(1.)
                        ))
                        .on_hover_text(format!("{} unit orders", c[1]));
                        if wide {
                            for v in c.iter().skip(2) {
                                ui.monospace(v.to_string());
                            }
                        }
                        let (rect, response) = ui.allocate_exact_size(
                            egui::vec2(if wide { 150. } else { 75. }, 22.),
                            Sense::click(),
                        );
                        let painter = ui.painter_at(rect);
                        painter.rect_filled(rect, 3., Color32::from_gray(35));
                        let end = (data.duration / 60.).ceil().max(1.) as i32;
                        let max = p.bins.values().copied().max().unwrap_or(1).max(1);
                        for (minute, n) in p.bins.iter().filter(|(m, _)| **m >= 0 && **m < end) {
                            let width = rect.width() / end as f32;
                            let height = rect.height() * (*n as f32 / max as f32);
                            painter.rect_filled(
                                egui::Rect::from_min_size(
                                    egui::pos2(
                                        rect.left() + width * (*minute as f32),
                                        rect.bottom() - height,
                                    ),
                                    egui::vec2(width.max(1.) - 0.5, height),
                                ),
                                0.,
                                color(p.team.unwrap_or(0)),
                            );
                        }
                        if let Some(mouse) = response.hover_pos() {
                            let minute = (((mouse.x - rect.left()) / rect.width()) * end as f32)
                                .floor()
                                .clamp(0., (end - 1) as f32)
                                as i32;
                            if response.clicked() {
                                seek = Some(minute as f64 * 60.);
                            }
                            response.on_hover_text(format!(
                                "{} · {} orders",
                                crate::clock_label(minute as f64 * 60.),
                                p.bins.get(&minute).unwrap_or(&0)
                            ));
                        }
                        ui.end_row();
                    }
                });
        });
    seek
}

#[cfg(test)]
mod tests {
    use super::*;
    struct NoIcons;
    impl Icons for NoIcons {
        fn get(&mut self, _: &egui::Context, _: &str, _: &str) -> Option<egui::TextureHandle> {
            None
        }
    }

    fn fixture() -> VisionActions {
        let ward = |team, x, placed, removed| Ward {
            sentry: team == 3,
            team,
            owner: Some(team),
            x,
            y: 1000.,
            placed,
            removed,
            killer: None,
            end_reason: Default::default(),
            removal_actor: None,
        };
        VisionActions {
            duration: 180.,
            players: [2, 3]
                .into_iter()
                .map(|team| {
                    (
                        team,
                        ActionPlayer {
                            hero: Some("sniper".to_owned()),
                            team: Some(team),
                            orders: [(1, 10)].into(),
                            bins: [(1, 10)].into(),
                        },
                    )
                })
                .collect(),
            wards: vec![
                ward(2, -6000., 0., Some(90.)),
                ward(3, 3000., 30., Some(120.)),
                ward(2, 7000., 100., None),
            ],
        }
    }

    #[test]
    fn persistent_map_in_every_mode_and_team_at_wide_and_narrow_sizes() {
        use egui::{Event, Id, PointerButton, Rect, pos2, vec2};
        for (width, height) in [(1400., 650.), (720., 412.), (390., 360.)] {
            let ctx = egui::Context::default();
            let data = fixture();
            let mut icons = NoIcons;
            let screen = Rect::from_min_size(pos2(0., 0.), vec2(width, height));
            let mut render = |clock, events| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            show_at_clock(ui, &data, &mut icons, None, Some(clock));
                        });
                    },
                );
            };
            let probe = || {
                ctx.data(|d| {
                    d.get_temp::<(Rect, u8, Option<f64>, usize)>(Id::new("vision-map-probe"))
                })
                .unwrap()
            };
            render(60., vec![]);
            render(60., vec![]);
            let (original, team, time, count) = probe();
            assert!(
                screen.contains_rect(original),
                "{original:?} outside {screen:?}"
            );
            assert!(original.width() >= 70., "unreadably small: {original:?}");
            if width > 1000. {
                assert!(original.left() > width / 2. && original.width() > 350.);
            }
            assert_eq!((team, time, count), (0, Some(60.), 2));
            for (id, expected_team, expected_count) in [
                (Id::new(("vision-team", 2u8)), 2, 1),
                (Id::new(("vision-team", 3u8)), 3, 1),
                (Id::new(("vision-team", 0u8)), 0, 2),
                (Id::new(("vision-mode", 1usize)), 0, 2),
                (Id::new(("vision-mode", 0usize)), 0, 2),
            ] {
                let pos = ctx.data(|d| d.get_temp::<Rect>(id)).unwrap().center();
                let button = |pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                };
                render(60., vec![Event::PointerMoved(pos), button(true)]);
                render(60., vec![button(false)]);
                render(60., vec![]);
                let (rect, team, time, count) = probe();
                assert_eq!(rect, original, "map moved after changing filter or mode");
                assert_eq!(
                    (team, time, count),
                    (expected_team, Some(60.), expected_count)
                );
            }
            render(125., vec![]);
            let (_, team, time, count) = probe();
            assert_eq!((team, time, count), (0, Some(125.), 3));
            let pos = ctx
                .data(|d| d.get_temp::<Rect>(Id::new(("vision-map-time-mode", false))))
                .unwrap()
                .center();
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            render(125., vec![Event::PointerMoved(pos), button(true)]);
            render(125., vec![button(false)]);
            render(125., vec![]);
            let (_, team, time, count) = probe();
            assert_eq!((team, time, count), (0, None, 3));
        }
    }

    #[test]
    fn mutually_unique_life_state_joins_coordinate_less_kills_and_self_expiry() {
        let make = |sentry, team, placed, removed| Ward {
            sentry,
            team,
            owner: None,
            x: 0.,
            y: 0.,
            placed,
            removed: Some(removed),
            killer: None,
            end_reason: Default::default(),
            removal_actor: None,
        };
        let mut wards = vec![
            make(false, 2, 10., 50.),
            make(true, 3, 10., 430.),
            make(false, 3, 10., 50.),
            make(false, 2, 10., 80.),
            make(false, 2, 11., 80.),
        ];
        let life = [(0, 50.), (1, 430.), (2, 50.), (3, 80.), (4, 80.)];
        let event = |sentry, team, clock, attacker: &str| WardDeathEvent {
            sentry,
            team: Some(team),
            clock,
            position: None,
            attacker: Some(attacker.into()),
            attacker_illusion: false,
        };
        let logs = vec![
            event(false, 2, 50., "npc_dota_hero_axe"),
            event(true, 3, 430., "npc_dota_sentry_wards"),
            event(false, 3, 50., "npc_dota_shadow_shaman_ward_1"),
            event(false, 2, 80., "npc_dota_hero_sniper"),
        ];
        apply_ward_death_evidence(&mut wards, &life, &logs);
        assert_eq!(wards[0].killer.as_deref(), Some("axe"));
        assert_eq!(wards[0].end_reason, WardEndReason::Destroyed);
        assert_eq!(wards[1].end_reason, WardEndReason::Expired);
        assert_eq!(wards[1].killer, None);
        assert_eq!(wards[2].end_reason, WardEndReason::Destroyed);
        assert_eq!(
            wards[2].removal_actor.as_deref(),
            Some("npc_dota_shadow_shaman_ward_1")
        );
        assert_eq!(
            (wards[3].end_reason, wards[4].end_reason),
            (WardEndReason::Unknown, WardEndReason::Unknown)
        );
    }
    #[test]
    fn deletion_alone_conflicting_events_or_missing_target_identity_never_invent_a_killer() {
        let mut wards = vec![Ward {
            sentry: false,
            team: 2,
            owner: None,
            x: 0.,
            y: 0.,
            placed: 0.,
            removed: Some(360.),
            killer: None,
            end_reason: Default::default(),
            removal_actor: None,
        }];
        let mut event = WardDeathEvent {
            sentry: false,
            team: Some(2),
            clock: 360.,
            position: None,
            attacker: Some("npc_dota_hero_axe".into()),
            attacker_illusion: false,
        };
        apply_ward_death_evidence(&mut wards, &[], &[event.clone()]);
        assert_eq!(wards[0].end_reason, WardEndReason::Unknown);
        let mut conflict = event.clone();
        conflict.attacker = Some("npc_dota_hero_sniper".into());
        apply_ward_death_evidence(&mut wards, &[(0, 360.)], &[event.clone(), conflict]);
        assert_eq!(wards[0].end_reason, WardEndReason::Unknown);
        event.team = None;
        apply_ward_death_evidence(&mut wards, &[(0, 360.)], &[event]);
        assert_eq!(wards[0].end_reason, WardEndReason::Unknown);
    }

    #[test]
    fn ward_visible_only_at_recorded_lifetime() {
        let w = Ward {
            sentry: false,
            team: 2,
            owner: Some(1),
            x: 100.,
            y: 200.,
            placed: -25.,
            removed: Some(80.),
            killer: None,
            end_reason: Default::default(),
            removal_actor: None,
        };
        assert!(!w.active_at(-26.));
        assert!(w.active_at(-25.));
        assert!(w.active_at(79.99));
        assert!(!w.active_at(80.));
        assert!(!w.active_at(f64::NAN));
        let open = Ward { removed: None, ..w };
        assert!(open.active_at(500.));
        let payload = VisionActions {
            wards: vec![open],
            ..Default::default()
        };
        assert_eq!(
            serde_json::from_str::<VisionActions>(&serde_json::to_string(&payload).unwrap())
                .unwrap(),
            payload
        );
    }
}
