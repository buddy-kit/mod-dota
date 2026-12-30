use super::*;
use crate::advanced_stats::{ProgressPlayer, TimedIcon};
/// Reserve identical chart columns for every row. Value width is measured
/// across the entire group, not from the current hero or current number.
#[derive(Clone, Copy)]
pub(crate) struct BarColumns {
    art: f32,
    label: f32,
    start: f32,
    end: f32,
    width: f32,
    gap: f32,
}
impl BarColumns {
    pub(crate) fn new(width: f32, value_width: f32, portrait: f32, max_name: f32) -> Self {
        let width = width.max(1.);
        let gap = 5_f32.min(width * 0.035);
        let art = portrait.min(width * 0.24);
        let value = value_width.max(1.).min(width * 0.30);
        let remaining = (width - art - value - 3. * gap).max(0.);
        let label = (remaining * 0.38).min(max_name);
        let start = art + gap + if label > 0. { label + gap } else { 0. };
        let end = (width - value - gap).max(start);
        Self {
            art,
            label,
            start,
            end,
            width,
            gap,
        }
    }
    pub(super) fn art(self, row: egui::Rect, height: f32) -> egui::Rect {
        egui::Rect::from_min_size(
            pos2(row.left(), row.center().y - height.min(row.height()) / 2.),
            vec2(self.art, height.min(row.height())),
        )
    }
    pub(super) fn label(self, row: egui::Rect) -> egui::Rect {
        egui::Rect::from_min_size(
            pos2(row.left() + self.art + self.gap, row.top()),
            vec2(self.label, row.height()),
        )
    }
    pub(crate) fn plot(self, row: egui::Rect, height: f32) -> egui::Rect {
        egui::Rect::from_min_size(
            pos2(row.left() + self.start, row.center().y - height / 2.),
            vec2(self.end - self.start, height),
        )
    }
    pub(crate) fn value(self, row: egui::Rect) -> egui::Rect {
        egui::Rect::from_min_max(
            pos2(row.left() + self.end + self.gap, row.top()),
            pos2(row.left() + self.width, row.bottom()),
        )
    }
}
pub(crate) fn bar_label(
    p: &egui::Painter,
    rect: egui::Rect,
    text: &str,
    font: egui::FontId,
    color: Color32,
    right: bool,
) {
    if rect.width() <= 0. {
        return;
    }
    let p = p.with_clip_rect(rect.intersect(p.clip_rect()));
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, rect.width());
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('\u{2026}');
    let galley = p.layout_job(job);
    let x = if right {
        rect.right() - galley.size().x
    } else {
        rect.left()
    };
    p.galley(
        pos2(x, rect.center().y - galley.size().y / 2.),
        galley,
        color,
    );
}
pub(crate) fn bar_value_width(ui: &Ui, values: impl Iterator<Item = String>) -> f32 {
    let font = egui::FontId::monospace(11.);
    values
        .map(|v| {
            ui.painter()
                .layout_no_wrap(v, font.clone(), theme::PAPER)
                .size()
                .x
        })
        .fold(0., f32::max)
        + 4.
}
/// A chart-local filter: identity incorporates its UI scope, exact category
/// type, and a deterministic match-data fallback when callers have no ID.
#[derive(Clone)]
pub(crate) struct CategoryFilter {
    pub(super) id: egui::Id,
    hidden: std::collections::BTreeSet<String>,
}
impl CategoryFilter {
    pub(super) fn new(ui: &Ui, s: &OfflineStats, chart: &str) -> Self {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        s.first_clock.map(f64::to_bits).hash(&mut h);
        s.last_clock.map(f64::to_bits).hash(&mut h);
        for player in &s.players {
            player.hero.hash(&mut h);
            player.total_gold.hash(&mut h);
            player.total_xp.hash(&mut h);
            player.kills.hash(&mut h);
            player.deaths.hash(&mut h);
            player.assists.hash(&mut h);
        }
        Self::new_scoped(ui, chart, h.finish())
    }
    pub(crate) fn new_scoped(ui: &Ui, chart: &str, identity: impl std::hash::Hash) -> Self {
        let id = ui.id().with(("category-filter", chart, identity));
        let hidden = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        Self { id, hidden }
    }
    pub(crate) fn visible(&self, key: &str) -> bool {
        !self.hidden.contains(key)
    }
    pub(super) fn save(&self, ui: &Ui) {
        ui.data_mut(|d| d.insert_temp(self.id, self.hidden.clone()));
    }
    pub(super) fn total<'a>(&self, values: impl Iterator<Item = (&'a str, u64)>) -> u64 {
        values
            .filter(|(k, _)| self.visible(k))
            .map(|(_, v)| v)
            .fold(0, u64::saturating_add)
    }
    pub(super) fn animated_fraction(
        &self,
        ui: &Ui,
        row: usize,
        key: &str,
        value: u64,
        max: u64,
    ) -> f32 {
        self.animated_ratio(ui, row, key, value as f64 / max.max(1) as f64, true)
    }
    /// Only animate category filter changes on the same dataset. A timeline
    /// seek must snap so an earlier cursor never shows future observations.
    pub(crate) fn same_sample(&self, ui: &Ui, sample: impl std::hash::Hash) -> bool {
        use std::hash::Hasher;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        sample.hash(&mut h);
        let value = h.finish();
        let id = self.id.with("sample");
        ui.data_mut(|d| {
            let old = d.get_temp::<u64>(id);
            d.insert_temp(id, value);
            old == Some(value)
        })
    }
    pub(crate) fn animated_ratio(
        &self,
        ui: &Ui,
        row: usize,
        key: &str,
        ratio: f64,
        animate: bool,
    ) -> f32 {
        let target = if self.visible(key) && ratio.is_finite() {
            ratio.clamp(0., 1.) as f32
        } else {
            0.
        };
        let value = ui.ctx().animate_value_with_time(
            self.id.with(("segment", row, key)),
            target,
            if animate { 0.12 } else { 0. },
        );
        if animate { value.clamp(0., 1.) } else { target }
    }
}
/// Measure and wrap interactive badges strictly within the plot lane. Category
/// colors and ordering are independent of the filter, so toggles don't jump.
pub(crate) fn category_badges(
    ui: &mut Ui,
    columns: BarColumns,
    categories: &[(&str, &str, Color32)],
    filter: &mut CategoryFilter,
) {
    let font = egui::FontId::proportional(11.);
    let width = (columns.end - columns.start).max(1.);
    let line = 20.;
    let mut x = 0.;
    let mut row = 0;
    let mut items = Vec::new();
    for (key, name, color) in categories
        .iter()
        .map(|(k, n, c)| (Some(*k), *n, *c))
        .chain(std::iter::once((None, "All", theme::PAPER)))
    {
        let w = (ui
            .painter()
            .layout_no_wrap(name.into(), font.clone(), color)
            .size()
            .x
            + 12.)
            .min(width);
        if x > 0. && x + w > width {
            row += 1;
            x = 0.;
        }
        items.push((key, name, color, x, row, w));
        x += w + 5.;
    }
    let (r, _) = ui.allocate_exact_size(
        vec2(columns.width, (row + 1) as f32 * line),
        egui::Sense::hover(),
    );
    for (key, name, color, x, row, w) in items {
        let cell = egui::Rect::from_min_size(
            r.min + vec2(columns.start + x, row as f32 * line),
            vec2(w, line - 3.),
        );
        let response = ui.interact(cell, filter.id.with(("badge", key)), egui::Sense::click());
        if response.clicked() {
            if let Some(key) = key {
                if !filter.hidden.remove(key) {
                    filter.hidden.insert(key.to_owned());
                }
            } else {
                filter.hidden.clear();
            }
        }
        if let Some(key) = key {
            if response.secondary_clicked() {
                filter.hidden = categories
                    .iter()
                    .map(|(k, _, _)| *k)
                    .filter(|k| *k != key)
                    .map(str::to_owned)
                    .collect();
            }
        }
        let active = key.map_or(filter.hidden.is_empty(), |k| filter.visible(k));
        let fill = if active {
            color.gamma_multiply(if response.hovered() { 0.30 } else { 0.20 })
        } else {
            theme::INK
        };
        ui.painter().rect(
            cell,
            4.,
            fill,
            Stroke::new(
                1_f32,
                color.gamma_multiply(if active { 0.95 } else { 0.35 }),
            ),
            egui::StrokeKind::Inside,
        );
        bar_label(
            ui.painter(),
            cell.shrink2(vec2(5., 0.)),
            name,
            font.clone(),
            if active {
                color
            } else {
                theme::PAPER.gamma_multiply(0.5)
            },
            false,
        );
        response.on_hover_text(if key.is_some() {
            format!("{name}: click to toggle; right-click to isolate")
        } else {
            "Show all categories".into()
        });
        #[cfg(test)]
        ui.ctx()
            .data_mut(|d| d.insert_temp(egui::Id::new(("category-badge", key)), cell));
    }
    filter.save(ui);
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new("source-legend"),
            (r.left() + columns.start, r.left() + columns.end, r),
        )
    });
}

fn portrait(
    ui: &mut Ui,
    s: &OfflineStats,
    i: usize,
    icons: &mut dyn Icons,
    size: egui::Vec2,
) -> egui::Response {
    let (r, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let p = &s.players[i];
    if let Some(h) = p.hero.as_deref() {
        if let Some(t) = icons.get(ui.ctx(), "heroes", h) {
            crate::icons::paint_fitted(ui.painter(), r, &t, Color32::WHITE);
        } else {
            ui.painter().rect_filled(r, 2., team_color(i));
        }
        response.on_hover_text(human_name(h))
    } else {
        response
    }
}
fn select_hero(ui: &mut Ui, s: &OfflineStats, icons: &mut dyn Icons, id: &str) -> usize {
    let id = ui.id().with(id);
    let mut slot = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0).min(9);
    ui.horizontal(|ui| {
        for i in 0..10 {
            let r = portrait(ui, s, i, icons, vec2(38., 26.));
            if i == slot {
                ui.painter().rect_stroke(
                    r.rect,
                    2.,
                    Stroke::new(1.5_f32, theme::GOLD),
                    egui::StrokeKind::Inside,
                );
            }
            if r.clicked() {
                slot = i;
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(id, slot));
    slot
}
fn option(v: Option<u64>) -> String {
    v.map(number_text).unwrap_or_else(|| "–".into())
}
fn lane_name(i: usize) -> &'static str {
    ["Top", "Mid", "Bottom", "Other"][i.min(3)]
}
fn lane_slot(s: &OfflineStats, i: usize) -> Option<usize> {
    let values = s.advanced.lane_seconds[i];
    let (j, n) = values.iter().take(3).enumerate().max_by_key(|(_, n)| *n)?;
    (*n >= 30 && *n > values[3] / 2).then_some(j)
}
fn paint_item(
    ui: &Ui,
    painter: &egui::Painter,
    r: egui::Rect,
    name: &str,
    icons: &mut dyn Icons,
    ability: bool,
) {
    let key = name.trim_start_matches("item_");
    if let Some(t) = icons.get(ui.ctx(), if ability { "abilities" } else { "items" }, key) {
        crate::icons::paint_fitted(painter, r, &t, Color32::WHITE);
    } else {
        painter.rect_filled(r, 2., theme::INK);
        painter.text(
            r.center(),
            Align2::CENTER_CENTER,
            "?",
            egui::FontId::proportional(11.),
            theme::PAPER,
        );
    }
}
fn item(ui: &mut Ui, e: &TimedIcon, icons: &mut dyn Icons, ability: bool) {
    let (r, response) = ui.allocate_exact_size(
        vec2(if ability { 24. } else { 29. }, 21.),
        egui::Sense::hover(),
    );
    paint_item(ui, ui.painter(), r, &e.name, icons, ability);
    response.on_hover_text(format!(
        "{} · {}{}",
        human_name(&e.name),
        crate::clock_label(e.clock),
        e.level.map(|l| format!(" · Lv {l}")).unwrap_or_default()
    ));
}
fn timeline_popup(
    r: &egui::Response,
    entries: &[&TimedIcon],
    icons: &mut dyn Icons,
    ability: bool,
) {
    egui::Popup::from_toggle_button_response(r)
        .width(310.)
        .show(|ui| {
            egui::ScrollArea::vertical()
                .max_height(280.)
                .show(ui, |ui| {
                    for e in entries {
                        ui.horizontal(|ui| {
                            item(ui, e, icons, ability);
                            ui.monospace(crate::clock_label(e.clock));
                            ui.label(human_name(&e.name));
                        });
                    }
                });
        });
}
fn is_consumable(name: &str) -> bool {
    matches!(
        name,
        "item_tango"
            | "item_flask"
            | "item_clarity"
            | "item_faerie_fire"
            | "item_tpscroll"
            | "item_smoke_of_deceit"
            | "item_ward_observer"
            | "item_ward_sentry"
    )
}
pub(super) fn purchases(ui: &mut Ui, s: &OfflineStats, icons: &mut dyn Icons, ability: bool) {
    let rows = if ability {
        &s.advanced.upgrades
    } else {
        &s.advanced.purchases
    };
    let last = s.last_clock.unwrap_or(600.).max(60.);
    let id = ui.id().with(("consumables", ability));
    let mut consumables = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    if !ability {
        ui.horizontal(|ui| {
            ui.checkbox(&mut consumables, tr(ui, "Show consumables"));
            ui.weak("Click grouped purchases for exact times");
        });
    }
    ui.data_mut(|d| d.insert_temp(id, consumables));
    let width = ui.available_width().max(1.);
    let label_w = (width * 0.15).clamp(72., 145.);
    let row_h = if ability { 29. } else { 25. };
    let header = if ability { 0. } else { 18. };
    let start = rows
        .iter()
        .flatten()
        .map(|e| e.clock)
        .fold(0., f64::min)
        .min(-1.);
    let span = (last - start).max(1.);
    let (all, _) = ui.allocate_exact_size(vec2(width, header + 10. * row_h), egui::Sense::hover());
    let p = ui.painter_at(all);
    let time_rect = egui::Rect::from_min_max(
        pos2(all.left() + label_w, all.top() + header),
        all.max - vec2(4., 0.),
    );
    let x =
        |t: f64| time_rect.left() + time_rect.width() * ((t - start) / span).clamp(0., 1.) as f32;
    if !ability {
        for k in 0..=4 {
            let t = if k == 0 { 0. } else { last * k as f64 / 4. };
            let xx = x(t);
            p.line_segment(
                [pos2(xx, time_rect.top()), pos2(xx, time_rect.bottom())],
                Stroke::new(0.65_f32, theme::EDGE.gamma_multiply(0.5)),
            );
            p.text(
                pos2(xx, all.top() + 3.),
                if k == 4 {
                    Align2::RIGHT_TOP
                } else {
                    Align2::CENTER_TOP
                },
                crate::clock_label(t),
                egui::FontId::monospace(9.5),
                theme::PAPER,
            );
        }
    }
    for i in 0..10 {
        let top = time_rect.top() + i as f32 * row_h;
        let row = egui::Rect::from_min_size(pos2(all.left(), top), vec2(width, row_h));
        if i % 2 == 0 {
            p.rect_filled(row, 0., theme::SURFACE.gamma_multiply(0.30));
        }
        if i == 5 {
            p.line_segment(
                [row.left_top(), row.right_top()],
                Stroke::new(1.0_f32, theme::EDGE),
            );
        }
        let hero = s.players[i]
            .hero
            .as_deref()
            .map(human_name)
            .unwrap_or_else(|| format!("#{}", i + 1));
        let hr = egui::Rect::from_min_size(row.min + vec2(3., 3.), vec2(29., 19.));
        if let Some(t) = s.players[i]
            .hero
            .as_deref()
            .and_then(|h| icons.get(ui.ctx(), "heroes", h))
        {
            crate::icons::paint_fitted(&p, hr, &t, Color32::WHITE);
        }
        let label = egui::Rect::from_min_max(
            row.min + vec2(36., 0.),
            pos2(time_rect.left() - 3., row.bottom()),
        );
        p.with_clip_rect(label).text(
            label.left_center(),
            Align2::LEFT_CENTER,
            &hero,
            egui::FontId::proportional(11.),
            team_color(i),
        );
        ui.interact(
            egui::Rect::from_min_max(row.min, label.max),
            ui.id().with(("timeline-hero", i)),
            egui::Sense::hover(),
        )
        .on_hover_text(&hero);
        let mut events: Vec<_> = rows[i]
            .iter()
            .filter(|e| ability || consumables || !is_consumable(&e.name))
            .collect();
        events.sort_by(|a, b| a.clock.total_cmp(&b.clock));
        if ability {
            let tile_w = 34.;
            let capacity = (time_rect.width() / tile_w).floor().max(1.) as usize;
            let shown = events.len().min(
                capacity
                    .saturating_sub(usize::from(events.len() > capacity))
                    .max(1),
            );
            for (j, e) in events.iter().take(shown).enumerate() {
                let r = egui::Rect::from_min_size(
                    pos2(time_rect.left() + j as f32 * tile_w + 1., top + 1.),
                    vec2(tile_w - 2., 27.),
                );
                let art =
                    egui::Rect::from_center_size(pos2(r.center().x, r.top() + 9.), vec2(22., 17.));
                paint_item(ui, &p, art, &e.name, icons, true);
                p.text(
                    pos2(r.center().x, r.bottom() - 1.),
                    Align2::CENTER_BOTTOM,
                    crate::clock_label(e.clock),
                    egui::FontId::monospace(9.2),
                    theme::PAPER,
                );
                ui.interact(
                    r,
                    ui.id().with(("upgrade-tile", i, j)),
                    egui::Sense::hover(),
                )
                .on_hover_text(format!(
                    "{} · {} · Lv {}",
                    human_name(&e.name),
                    crate::clock_label(e.clock),
                    e.level.unwrap_or(0)
                ));
            }
            if shown < events.len() {
                let r = egui::Rect::from_min_size(
                    pos2(time_rect.left() + shown as f32 * tile_w, top + 2.),
                    vec2(30., 25.),
                );
                let response =
                    ui.interact(r, ui.id().with(("upgrade-more", i)), egui::Sense::click());
                p.text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    format!("+{}", events.len() - shown),
                    egui::FontId::monospace(10.),
                    theme::GOLD,
                );
                timeline_popup(&response, &events[shown..], icons, true);
            }
            continue;
        }
        p.line_segment(
            [
                pos2(time_rect.left(), row.center().y),
                pos2(time_rect.right(), row.center().y),
            ],
            Stroke::new(0.7_f32, theme::EDGE.gamma_multiply(0.5)),
        );
        let tile_w = 31.;
        let mut clusters: Vec<Vec<&TimedIcon>> = vec![];
        for e in events {
            if clusters
                .last()
                .and_then(|c| c.first())
                .is_some_and(|first| x(e.clock) - x(first.clock) < tile_w)
            {
                clusters.last_mut().unwrap().push(e);
            } else {
                clusters.push(vec![e]);
            }
        }
        for (j, group) in clusters.iter().enumerate() {
            let first = group[0];
            let e = group
                .iter()
                .rev()
                .find(|e| !e.name.contains("recipe") && !is_consumable(&e.name))
                .copied()
                .unwrap_or(first);
            let xx = x(first.clock).clamp(
                time_rect.left() + 14.,
                (time_rect.right() - 14.).max(time_rect.left() + 14.),
            );
            let r = egui::Rect::from_center_size(pos2(xx, row.center().y), vec2(28., 21.));
            p.rect_filled(r, 2., theme::INK);
            paint_item(ui, &p, r, &e.name, icons, false);
            if group.len() > 1 {
                let badge =
                    egui::Rect::from_min_size(r.right_top() - vec2(13., 0.), vec2(14., 10.));
                p.rect_filled(badge, 2., Color32::from_black_alpha(225));
                p.text(
                    badge.center(),
                    Align2::CENTER_CENTER,
                    format!("+{}", group.len() - 1),
                    egui::FontId::monospace(8.),
                    theme::PAPER,
                );
            }
            let response = ui.interact(
                r,
                ui.id().with(("purchase-group", i, j)),
                egui::Sense::click(),
            );
            let response = response.on_hover_text(
                group
                    .iter()
                    .take(20)
                    .map(|e| format!("{}  {}", crate::clock_label(e.clock), human_name(&e.name)))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            if group.len() > 1 {
                timeline_popup(&response, group, icons, false);
            }
        }
    }
}
/// Use exactly the opening-lane assignment already used by the table. A
/// missing participant observation is not zero, and a lane without a measured
/// participant from each side is not evidence of a lead.
fn lane_members(s: &OfflineStats, lane: usize) -> [Vec<usize>; 2] {
    std::array::from_fn(|team| {
        (team * 5..team * 5 + 5)
            .filter(|i| lane_slot(s, *i) == Some(lane))
            .collect()
    })
}
fn lane_net(sample: &crate::advanced_stats::Progress, members: &[usize]) -> Option<u64> {
    if members.is_empty() {
        return None;
    }
    members
        .iter()
        .try_fold(0u64, |sum, &i| sum.checked_add(sample.players[i].net?))
}
fn lane_lead(sample: &crate::advanced_stats::Progress, members: &[Vec<usize>; 2]) -> Option<i128> {
    Some(i128::from(lane_net(sample, &members[0])?) - i128::from(lane_net(sample, &members[1])?))
}
fn lane_lead_series(
    s: &OfflineStats,
    members: &[Vec<usize>; 2],
    end: f64,
) -> Vec<(f64, Option<i128>)> {
    s.advanced
        .progress
        .iter()
        .filter(|p| p.clock.is_finite() && (0.0..=end).contains(&p.clock))
        .map(|p| (p.clock, lane_lead(p, members)))
        .collect()
}
fn lane_delta_label(value: i128) -> String {
    if value == 0 {
        "0".into()
    } else {
        format!(
            "{}{}",
            if value > 0 { "+" } else { "-" },
            number_text(value.unsigned_abs().min(u64::MAX as u128) as u64)
        )
    }
}
fn lane_segment(p: &egui::Painter, a: egui::Pos2, av: i128, b: egui::Pos2, bv: i128, zero: f32) {
    let color = |v| if v >= 0 { RADIANT } else { DIRE };
    let draw = |a: egui::Pos2, b: egui::Pos2, color: Color32| {
        p.add(egui::Shape::convex_polygon(
            vec![pos2(a.x, zero), a, b, pos2(b.x, zero)],
            color.gamma_multiply(0.36),
            Stroke::NONE,
        ));
        p.line_segment([a, b], Stroke::new(1.4_f32, color));
    };
    if (av < 0 && bv > 0) || (av > 0 && bv < 0) {
        let t = (av.unsigned_abs() as f64 / (av.unsigned_abs() as f64 + bv.unsigned_abs() as f64))
            as f32;
        let cross = pos2(a.x + (b.x - a.x) * t, zero);
        draw(a, cross, color(av));
        draw(cross, b, color(bv));
    } else {
        draw(a, b, color(if av == 0 { bv } else { av }));
    }
}
fn lane_lead_chart(
    ui: &mut Ui,
    s: &OfflineStats,
    members: &[Vec<usize>; 2],
    lane: usize,
    at: f64,
    end: f64,
) {
    let points = lane_lead_series(s, members, end);
    let scale = points
        .iter()
        .filter_map(|(_, v)| v.map(|n| n.unsigned_abs() as f64))
        .fold(0., f64::max)
        .max(1.);
    let scale = scale * 1.08;
    let (r, response) = ui.allocate_exact_size(
        vec2(ui.available_width().max(1.), 68.),
        egui::Sense::hover(),
    );
    let p = ui.painter_at(r);
    p.rect_filled(r, 3., theme::INK);
    let title =
        egui::Rect::from_min_size(r.min + vec2(4., 1.), vec2((r.width() - 8.).max(1.), 13.));
    bar_label(
        &p,
        title,
        "Net worth lead",
        egui::FontId::proportional(11.),
        theme::PAPER,
        false,
    );
    let gutter = 29_f32.min(r.width() * 0.28);
    let plot = egui::Rect::from_min_max(r.min + vec2(gutter, 17.), r.max - vec2(4., 13.));
    let zero = plot.center().y;
    let x = |clock: f64| plot.left() + plot.width() * (clock / end.max(1.)).clamp(0., 1.) as f32;
    let y = |value: i128| zero - (value as f64 / scale) as f32 * plot.height() * 0.5;
    let mut previous: Option<(f64, i128)> = None;
    let mut measured = 0usize;
    for &(clock, lead) in &points {
        let Some(lead) = lead else {
            previous = None;
            continue;
        };
        let current = pos2(x(clock), y(lead));
        if let Some((old, av)) = previous.filter(|(old, _)| clock > *old && clock - *old <= 15.) {
            lane_segment(&p, pos2(x(old), y(av)), av, current, lead, zero);
        } else {
            p.circle_filled(current, 1.8, if lead >= 0 { RADIANT } else { DIRE });
        }
        previous = Some((clock, lead));
        measured += 1;
    }
    p.hline(
        plot.x_range(),
        zero,
        Stroke::new(0.8_f32, theme::PAPER.gamma_multiply(0.6)),
    );
    let font = egui::FontId::monospace(9.);
    for (label, yy, color) in [
        (lane_delta_label(scale as i128), plot.top(), RADIANT),
        ("0".into(), zero, theme::PAPER),
        (lane_delta_label(-(scale as i128)), plot.bottom(), DIRE),
    ] {
        if measured == 0 && label != "0" {
            continue;
        }
        p.with_clip_rect(egui::Rect::from_min_max(
            r.min + vec2(0., 13.),
            pos2(plot.left() - 1., r.bottom() - 10.),
        ))
        .text(
            pos2(plot.left() - 3., yy),
            Align2::RIGHT_CENTER,
            label,
            font.clone(),
            color,
        );
    }
    p.text(
        pos2(plot.left(), r.bottom() - 2.),
        Align2::LEFT_BOTTOM,
        "0:00",
        font.clone(),
        theme::PAPER,
    );
    p.text(
        pos2(plot.right(), r.bottom() - 2.),
        Align2::RIGHT_BOTTOM,
        crate::clock_label(end),
        font,
        theme::PAPER,
    );
    if at >= 0. && at <= end && measured > 0 {
        p.vline(x(at), plot.y_range(), Stroke::new(0.8_f32, theme::GOLD));
    }
    if measured == 0 {
        bar_label(
            &p,
            plot,
            "No lane data",
            egui::FontId::proportional(10.),
            theme::PAPER.gamma_multiply(0.7),
            false,
        );
        response.on_hover_text(
            "No complete measured net worth for both assigned sides during opening lanes.",
        );
    } else if let Some(mouse) = response.hover_pos().filter(|pos| plot.contains(*pos)) {
        let clock = f64::from((mouse.x - plot.left()) / plot.width()) * end;
        let near = points
            .iter()
            .min_by(|a, b| (a.0 - clock).abs().total_cmp(&(b.0 - clock).abs()));
        if let Some(&(t, Some(value))) = near.filter(|p| (p.0 - clock).abs() <= 10.) {
            response.on_hover_text(format!(
                "{} · {} net worth\nRadiant positive · Dire negative\nOpening-lane participants",
                crate::clock_label(t),
                lane_delta_label(value)
            ));
        } else {
            response.on_hover_text("No complete recorded observation at this time");
        }
    } else {
        response.on_hover_text("Measured opening-lane net worth: Radiant positive, Dire negative; missing data breaks the line.");
    }
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new(("lane-lead-chart", lane)),
            (r, plot, zero, measured),
        )
    });
    #[cfg(not(test))]
    let _ = lane;
}
fn lane_card_stats(
    ui: &mut Ui,
    s: &OfflineStats,
    icons: &mut dyn Icons,
    sample: &crate::advanced_stats::Progress,
    members: &[Vec<usize>; 2],
) {
    let width = ui.available_width().max(1.);
    let totals = [lane_net(sample, &members[0]), lane_net(sample, &members[1])];
    let labels = totals.map(option);
    let value_width = bar_value_width(ui, labels.iter().cloned()).min(width * 0.45);
    for (team, color) in [(0, RADIANT), (1, DIRE)] {
        let (r, _) = ui.allocate_exact_size(vec2(width, 19.), egui::Sense::hover());
        let p = ui.painter_at(r);
        let count = members[team].len().max(1);
        let gap = 3_f32.min(width * 0.02);
        let icon_w = ((width - value_width - gap * count as f32) / count as f32).clamp(1., 28.);
        for (j, &slot) in members[team].iter().enumerate() {
            let art = egui::Rect::from_min_size(
                r.min + vec2(j as f32 * (icon_w + gap), 1.),
                vec2(icon_w, 17.),
            );
            if let Some(tex) = s.players[slot]
                .hero
                .as_deref()
                .and_then(|h| icons.get(ui.ctx(), "heroes", h))
            {
                crate::icons::paint_fitted(&p, art, &tex, Color32::WHITE);
            } else {
                p.rect_filled(art, 2., color.gamma_multiply(0.45));
            }
            ui.interact(
                art,
                ui.id().with(("lane-portrait", slot)),
                egui::Sense::hover(),
            )
            .on_hover_text(
                s.players[slot]
                    .hero
                    .as_deref()
                    .map(human_name)
                    .unwrap_or_else(|| format!("#{}", slot + 1)),
            );
        }
        let value = egui::Rect::from_min_max(pos2(r.right() - value_width, r.top()), r.max);
        bar_label(
            &p,
            value,
            &labels[team],
            egui::FontId::monospace(11.),
            color,
            true,
        );
        ui.interact(
            value,
            ui.id().with(("lane-total", team)),
            egui::Sense::hover(),
        )
        .on_hover_text(format!(
            "{}: {}",
            if team == 0 { "Radiant" } else { "Dire" },
            labels[team]
        ));
    }
    let delta = lane_lead(sample, members);
    let (label, color) = delta.map_or(
        (
            "Lead unavailable".to_owned(),
            theme::PAPER.gamma_multiply(0.65),
        ),
        |n| {
            (
                format!(
                    "{} {}",
                    if n > 0 {
                        "Radiant"
                    } else if n < 0 {
                        "Dire"
                    } else {
                        "Even"
                    },
                    number_text(n.unsigned_abs().min(u64::MAX as u128) as u64)
                ),
                if n > 0 {
                    RADIANT
                } else if n < 0 {
                    DIRE
                } else {
                    theme::PAPER
                },
            )
        },
    );
    let (r, response) = ui.allocate_exact_size(vec2(width, 17.), egui::Sense::hover());
    bar_label(
        ui.painter(),
        r,
        &label,
        egui::FontId::proportional(12.),
        color,
        false,
    );
    response.on_hover_text(label);
}
fn lane_cards(
    ui: &mut Ui,
    s: &OfflineStats,
    icons: &mut dyn Icons,
    sample: &crate::advanced_stats::Progress,
    at: f64,
    last: f64,
) {
    let mut draw = |ui: &mut Ui| {
        ui.columns(3, |cols| {
            for (lane, ui) in cols.iter_mut().enumerate() {
                let members = lane_members(s, lane);
                stats_surface().inner_margin(5.).show(ui, |ui| {
                    ui.label(RichText::new(tr(ui, lane_name(lane))).strong());
                    let width = ui.available_width().max(1.);
                    if width >= 245. {
                        let gap = ui.spacing().item_spacing.x;
                        let left = (width * 0.45).clamp(115., 154.);
                        ui.horizontal_top(|ui| {
                            ui.allocate_ui_with_layout(
                                vec2(left, 0.),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_width(left);
                                    lane_card_stats(ui, s, icons, sample, &members);
                                },
                            );
                            let right = (width - left - gap).max(1.);
                            ui.allocate_ui_with_layout(
                                vec2(right, 0.),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_width(right);
                                    lane_lead_chart(ui, s, &members, lane, at, last.min(600.));
                                },
                            );
                        });
                    } else {
                        lane_card_stats(ui, s, icons, sample, &members);
                        lane_lead_chart(ui, s, &members, lane, at, last.min(600.));
                    }
                    #[cfg(test)]
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(egui::Id::new(("lane-card", lane)), ui.min_rect())
                    });
                });
            }
        })
    };
    if ui.available_width() < 470. {
        egui::ScrollArea::horizontal()
            .id_salt("lane-cards-scroll")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_width(470.);
                draw(ui);
            });
    } else {
        draw(ui);
    }
}
pub(super) fn laning(ui: &mut Ui, s: &OfflineStats, icons: &mut dyn Icons) -> Option<f64> {
    section(
        ui,
        "Laning",
        "Opening lanes use the first ten minutes. Later checkpoints keep those lane assignments for comparison.",
    );
    if s.advanced.progress.is_empty() {
        ui.weak("Replay needs a fresh parse");
        return None;
    }
    let id = ui.id().with("lane-minute");
    let last = s
        .last_clock
        .or_else(|| s.advanced.progress.last().map(|p| p.clock))
        .unwrap_or(600.)
        .max(0.);
    let mut at = ui.data(|d| d.get_temp::<f64>(id)).unwrap_or(last.min(600.));
    at = at.min(last);
    crate::review_tabs::row(ui, crate::review_tabs::Level::Filter, |ui| {
        ui.weak("Opening lanes:");
        for m in [2, 4, 6, 8, 10, 15, 20, 25, 30, 40, 50, 60] {
            let t = m as f64 * 60.;
            if t > last {
                break;
            }
            if m == 15 {
                ui.separator();
                ui.weak("Later:");
            }
            crate::review_tabs::select(
                ui,
                crate::review_tabs::Level::Filter,
                &mut at,
                t,
                format!("{m}m"),
            );
        }
        crate::review_tabs::select(
            ui,
            crate::review_tabs::Level::Filter,
            &mut at,
            last,
            format!("End {}", crate::clock_label(last)),
        );
    });
    ui.data_mut(|d| d.insert_temp(id, at));
    let sample = s.advanced.at(at)?;
    if s.advanced.lane_known {
        lane_cards(ui, s, icons, sample, at, last);
    }
    stats_surface().inner_margin(5.).show(ui, |ui| {
        let v = |p: &ProgressPlayer, col| match col {
            2 => p.level,
            3 => p.net,
            4 => p.xp,
            5 => p.lh,
            6 => p.dn,
            _ => p.k,
        };
        data_table(
            ui,
            "laning-table",
            &[
                "Hero",
                "Lane",
                "Level",
                "Net worth",
                "Total XP",
                "Last hits",
                "Denies",
                "K/D/A",
            ],
            &[1.8, 0.9, 0.7, 1., 1., 0.9, 0.7, 1.],
            680.,
            10,
            TableSort::new(3, true),
            |i, c| match c {
                0 => hero_sort(s, i),
                1 => sort_text(lane_slot(s, i).map(lane_name)),
                _ => sort_number(v(&sample.players[i], c).map(|n| n as f64)),
            },
            |ui, i, c| {
                let p = &sample.players[i];
                match c {
                    0 => hero_cell(ui, i, &s.players[i], icons),
                    1 => {
                        let lane = lane_slot(s, i).map(lane_name).unwrap_or("–");
                        let response = ui.label(lane);
                        if s.advanced.lane_known {
                            response.on_hover_text(
                                s.advanced.lane_seconds[i]
                                    .iter()
                                    .enumerate()
                                    .map(|(i, n)| {
                                        format!(
                                            "{}: {}",
                                            lane_name(i),
                                            crate::clock_label(*n as f64)
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                            );
                        }
                    }
                    7 => {
                        ui.label(format!("{}/{}/{}", option(p.k), option(p.d), option(p.a)));
                    }
                    _ => {
                        ui.monospace(option(v(p, c)));
                    }
                }
            },
        );
    });
    None
}
fn matrix(ui: &mut Ui, s: &OfflineStats, icons: &mut dyn Icons, damage: bool) {
    outline_panel().show(ui, |ui| {
        ui.label(
            RichText::new(if damage {
                "Damage exchanged"
            } else {
                "Kills exchanged"
            })
            .strong()
            .size(13.),
        );
        ui.horizontal(|ui| {
            ui.colored_label(RADIANT, "Row → column");
            ui.colored_label(DIRE, "Column → row");
        });
        let width = ui.available_width();
        let label = 32.;
        let w = ((width - label - 18.) / 5.).clamp(43., if damage { 92. } else { 65. });
        let height = 25.;
        let (rect, _) =
            ui.allocate_exact_size(vec2(label + 5. * w, 6. * height), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        for d in 5..10 {
            let x = rect.left() + label + (d - 5) as f32 * w;
            let r = egui::Rect::from_center_size(
                pos2(x + w / 2., rect.top() + height / 2.),
                vec2(33., 21.),
            );
            if let Some(tex) = s.players[d]
                .hero
                .as_deref()
                .and_then(|h| icons.get(ui.ctx(), "heroes", h))
            {
                crate::icons::paint_fitted(&painter, r, &tex, Color32::WHITE);
            }
            painter.rect_stroke(r, 2., Stroke::new(1_f32, DIRE), egui::StrokeKind::Inside);
            ui.interact(
                r,
                ui.id().with(("matchup-col", damage, d)),
                egui::Sense::hover(),
            )
            .on_hover_text(
                s.players[d]
                    .hero
                    .as_deref()
                    .map(human_name)
                    .unwrap_or_default(),
            );
        }
        for r in 0..5 {
            let top = rect.top() + (r + 1) as f32 * height;
            let portrait = egui::Rect::from_center_size(
                pos2(rect.left() + label / 2., top + height / 2.),
                vec2(29., 20.),
            );
            if let Some(tex) = s.players[r]
                .hero
                .as_deref()
                .and_then(|h| icons.get(ui.ctx(), "heroes", h))
            {
                crate::icons::paint_fitted(&painter, portrait, &tex, Color32::WHITE);
            }
            painter.rect_stroke(
                portrait,
                2.,
                Stroke::new(1_f32, RADIANT),
                egui::StrokeKind::Inside,
            );
            ui.interact(
                portrait,
                ui.id().with(("matchup-row", damage, r)),
                egui::Sense::hover(),
            )
            .on_hover_text(
                s.players[r]
                    .hero
                    .as_deref()
                    .map(human_name)
                    .unwrap_or_default(),
            );
            for d in 5..10 {
                let a = if damage {
                    s.advanced.damage[r][d]
                } else {
                    s.advanced.kills[r][d] as u64
                };
                let b = if damage {
                    s.advanced.damage[d][r]
                } else {
                    s.advanced.kills[d][r] as u64
                };
                let cell = egui::Rect::from_min_size(
                    pos2(rect.left() + label + (d - 5) as f32 * w, top),
                    vec2(w, height),
                )
                .shrink(1.);
                let resp = ui.interact(
                    cell,
                    ui.id().with(("matchup-cell", damage, r, d)),
                    egui::Sense::hover(),
                );
                if resp.hovered() {
                    painter.rect_filled(cell, 3., theme::SURFACE);
                } else {
                    painter.rect_stroke(
                        cell,
                        2.,
                        Stroke::new(0.6_f32, theme::EDGE.gamma_multiply(0.4)),
                        egui::StrokeKind::Inside,
                    );
                }
                let font = egui::FontId::monospace(if damage { 10. } else { 12. });
                let aa = number_text(a);
                let bb = number_text(b);
                painter.text(
                    cell.center() - vec2(3., 0.),
                    Align2::RIGHT_CENTER,
                    aa,
                    font.clone(),
                    RADIANT,
                );
                painter.text(
                    cell.center() + vec2(3., 0.),
                    Align2::LEFT_CENTER,
                    bb,
                    font,
                    DIRE,
                );
                let row = s.players[r]
                    .hero
                    .as_deref()
                    .map(human_name)
                    .unwrap_or_default();
                let col = s.players[d]
                    .hero
                    .as_deref()
                    .map(human_name)
                    .unwrap_or_default();
                resp.on_hover_text(format!(
                    "{row} → {col}: {} {}\n{col} → {row}: {} {}",
                    number_text(a),
                    if damage { "damage" } else { "kills" },
                    number_text(b),
                    if damage { "damage" } else { "kills" }
                ));
            }
        }
    });
}
pub(super) fn matchups(ui: &mut Ui, s: &OfflineStats, icons: &mut dyn Icons) {
    if s.advanced.progress.is_empty() {
        ui.weak("Replay needs a fresh parse");
        return;
    }
    if ui.available_width() >= 780. {
        ui.columns(2, |cols| {
            matrix(&mut cols[0], s, icons, false);
            matrix(&mut cols[1], s, icons, true);
        });
    } else {
        let damage = submode(ui, "matchup-kind", &["Kills", "Damage"]) == 1;
        matrix(ui, s, icons, damage);
    }
}
pub(super) fn damage_sources(ui: &mut Ui, s: &OfflineStats, icons: &mut dyn Icons) {
    let i = select_hero(ui, s, icons, "damage-source-hero");
    let mut dealt: Vec<_> = s.advanced.damage_sources[i]
        .iter()
        .map(|(k, v)| (k.as_str(), v.total))
        .collect();
    let mut received: Vec<_> = s.advanced.received_sources[i]
        .iter()
        .map(|(k, v)| (k.as_str(), *v))
        .collect();
    dealt.sort_by_key(|(_, v)| std::cmp::Reverse(*v));
    received.sort_by_key(|(_, v)| std::cmp::Reverse(*v));
    let full = ui.available_width();
    let gap = 6.;
    let fraction = if full >= 800. && received.len() > dealt.len() * 2 {
        0.34
    } else if full >= 800. && dealt.len() > received.len() * 2 {
        0.66
    } else {
        0.5
    };
    let mut card = |ui: &mut Ui, left: bool, entries: &[(&str, u64)]| {
        outline_panel().show(ui, |ui| {
            let title = if left {
                "Damage dealt"
            } else {
                "Damage received"
            };
            ui.horizontal(|ui| {
                ui.strong(title);
                ui.weak(number_text(entries.iter().map(|(_, n)| *n).sum()));
            });
            let height = (page_height(ui) - 110.).max(60.);
            let max = entries.first().map(|(_, n)| *n).unwrap_or(1).max(1);
            let cols = if ui.available_width() >= 570. && entries.len() > ((height / 20.) as usize)
            {
                2
            } else {
                1
            };
            let n = entries.len().div_ceil(cols).max(1);
            egui::ScrollArea::vertical()
                .max_height(height)
                .id_salt(("damage-source-list", left))
                .show(ui, |ui| {
                    ui.columns(cols, |columns| {
                        for (column, chunk) in columns.iter_mut().zip(entries.chunks(n)) {
                            let layout = BarColumns::new(
                                column.available_width(),
                                bar_value_width(
                                    column,
                                    entries.iter().map(|(_, v)| number_text(*v)),
                                ),
                                25.,
                                132.,
                            );
                            for &(name, value) in chunk {
                                let (r, response) = column.allocate_exact_size(
                                    vec2(column.available_width().max(1.), 19.),
                                    egui::Sense::hover(),
                                );
                                let painter = column.painter_at(r);
                                let art = layout.art(r, 17.);
                                paint_item(
                                    column,
                                    &painter,
                                    art,
                                    name,
                                    icons,
                                    !name.starts_with("item_"),
                                );
                                let label = human_name(name);
                                let v = number_text(value);
                                let font = egui::FontId::monospace(11.);
                                bar_label(
                                    &painter,
                                    layout.label(r),
                                    &label,
                                    egui::FontId::proportional(11.),
                                    theme::PAPER,
                                    false,
                                );
                                let bar = layout.plot(r, 6.);
                                painter.rect_filled(bar, 2., theme::EDGE.gamma_multiply(0.35));
                                painter.rect_filled(
                                    egui::Rect::from_min_size(
                                        bar.min,
                                        vec2(bar.width() * value as f32 / max as f32, bar.height()),
                                    ),
                                    2.,
                                    team_color(i),
                                );
                                bar_label(&painter, layout.value(r), &v, font, theme::PAPER, true);
                                response.on_hover_ui(|ui| {
                                    ui.strong(format!("{label}: {v}"));
                                    if let Some(src) =
                                        s.advanced.damage_sources[i].get(name).filter(|_| left)
                                    {
                                        for (t, n) in
                                            src.targets.iter().enumerate().filter(|(_, n)| **n > 0)
                                        {
                                            ui.horizontal(|ui| {
                                                portrait(ui, s, t, icons, vec2(28., 20.));
                                                ui.label(
                                                    s.players[t]
                                                        .hero
                                                        .as_deref()
                                                        .map(human_name)
                                                        .unwrap_or_default(),
                                                );
                                                ui.monospace(number_text(*n));
                                            });
                                        }
                                    }
                                });
                            }
                        }
                    })
                });
        });
    };
    if full >= 620. {
        ui.horizontal_top(|ui| {
            let a = (full - gap) * fraction;
            ui.allocate_ui_with_layout(
                vec2(a, 0.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(a);
                    card(ui, true, &dealt);
                },
            );
            let b = (full - a - gap - ui.spacing().item_spacing.x).max(100.);
            ui.allocate_ui_with_layout(
                vec2(b, 0.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(b);
                    card(ui, false, &received);
                },
            );
        });
    } else {
        let m = submode(ui, "damage-direction", &["Dealt", "Received"]);
        card(ui, m == 0, if m == 0 { &dealt } else { &received });
    }
}
pub(super) fn deaths(ui: &mut Ui, s: &OfflineStats, icons: &mut dyn Icons) {
    let a = &s.advanced;
    stats_surface().inner_margin(5.).show(ui, |ui| {
        data_table(
            ui,
            "death-overview",
            &[
                "Hero",
                "Deaths",
                "Time dead",
                "Streak",
                "Multi-kill",
                "Biggest hit",
                "Killed by",
            ],
            &[1.6, 0.6, 0.8, 0.75, 0.75, 1.1, 2.4],
            700.,
            10,
            TableSort::new(1, true),
            |i, c| match c {
                0 => hero_sort(s, i),
                1 => sort_number(s.players[i].deaths.map(|v| v as f64)),
                2 => sort_number(Some(a.dead_seconds[i] as f64)),
                3 => sort_number(Some(a.streak[i] as f64)),
                4 => sort_number(Some(a.multi[i] as f64)),
                5 => sort_number(a.biggest_hit[i].as_ref().map(|h| h.value as f64)),
                _ => sort_number(Some(
                    a.deaths.iter().filter(|d| d.victim as usize == i).count() as f64,
                )),
            },
            |ui, i, c| match c {
                0 => hero_cell(ui, i, &s.players[i], icons),
                1 => {
                    ui.monospace(option(s.players[i].deaths));
                }
                2 => {
                    ui.monospace(crate::clock_label(a.dead_seconds[i] as f64));
                }
                3 => {
                    ui.monospace(a.streak[i].to_string());
                }
                4 => {
                    ui.monospace(a.multi[i].to_string());
                }
                5 => {
                    if let Some(h) = &a.biggest_hit[i] {
                        portrait(ui, s, h.target as usize, icons, vec2(29., 20.));
                        ui.monospace(number_text(h.value)).on_hover_text(format!(
                            "{} at {}",
                            human_name(&h.name),
                            crate::clock_label(h.clock)
                        ));
                    }
                }
                _ => {
                    let events: Vec<_> =
                        a.deaths.iter().filter(|d| d.victim as usize == i).collect();
                    let cap = ((ui.available_width() - 30.) / 32.).max(1.) as usize;
                    for d in events.iter().take(cap) {
                        if let Some(k) = d.killer {
                            portrait(ui, s, k as usize, icons, vec2(28., 20.))
                                .on_hover_text(crate::clock_label(d.clock));
                        } else {
                            ui.small("☠").on_hover_text(crate::clock_label(d.clock));
                        }
                    }
                    if events.len() > cap {
                        ui.small(format!("+{}", events.len() - cap))
                            .on_hover_ui(|ui| {
                                for d in &events {
                                    ui.horizontal(|ui| {
                                        if let Some(k) = d.killer {
                                            portrait(ui, s, k as usize, icons, vec2(29., 20.));
                                        } else {
                                            ui.small("?");
                                        }
                                        ui.monospace(crate::clock_label(d.clock));
                                        ui.label(
                                            d.killer
                                                .and_then(|k| s.players[k as usize].hero.as_deref())
                                                .map(human_name)
                                                .unwrap_or_else(|| "Other".into()),
                                        );
                                    });
                                }
                            });
                    }
                }
            },
        );
    });
}
pub(super) fn farm(ui: &mut Ui, s: &OfflineStats, icons: &mut dyn Icons) {
    let mode = submode(ui, "farm-type", &["Last hits by time", "Unit kills"]);
    let last = s.last_clock.unwrap_or(600.);
    if mode == 0 {
        let mut times: Vec<f64> = (1..=5)
            .map(|i| i as f64 * 300.)
            .filter(|t| *t <= last)
            .collect();
        if times.is_empty() {
            times.push(last);
        }
        let labels: Vec<_> = times.iter().map(|t| crate::clock_label(*t)).collect();
        let mut heads = vec!["Hero"];
        heads.extend(labels.iter().map(String::as_str));
        let weights = vec![1.; heads.len()];
        stats_surface().inner_margin(5.).show(ui, |ui| {
            data_table(
                ui,
                "farm-time",
                &heads,
                &weights,
                550.,
                10,
                TableSort::new(heads.len() - 1, true),
                |i, c| {
                    if c == 0 {
                        hero_sort(s, i)
                    } else {
                        sort_number(
                            s.advanced
                                .at(times[c - 1])
                                .and_then(|p| p.players[i].lh)
                                .map(|v| v as f64),
                        )
                    }
                },
                |ui, i, c| {
                    if c == 0 {
                        hero_cell(ui, i, &s.players[i], icons)
                    } else {
                        let n = s.advanced.at(times[c - 1]).and_then(|p| p.players[i].lh);
                        let prev = if c == 1 {
                            Some(0)
                        } else {
                            s.advanced.at(times[c - 2]).and_then(|p| p.players[i].lh)
                        };
                        ui.monospace(option(n)).on_hover_text(format!(
                            "+{}",
                            option(n.zip(prev).map(|(n, p)| n.saturating_sub(p)))
                        ));
                    }
                },
            );
        });
    } else {
        let kinds = [
            "Lane creeps",
            "Neutral creeps",
            "Towers",
            "Couriers",
            "Roshan",
            "Wards",
            "Other units",
        ];
        let mut headers = vec!["Hero"];
        headers.extend(kinds);
        stats_surface().inner_margin(5.).show(ui, |ui| {
            data_table(
                ui,
                "unit-kill-grid",
                &headers,
                &[1.7, 1., 1., 0.8, 0.8, 0.8, 0.8, 1.],
                680.,
                10,
                TableSort::new(1, true),
                |i, c| {
                    if c == 0 {
                        hero_sort(s, i)
                    } else {
                        sort_number(Some(
                            *s.advanced.unit_kills[i].get(kinds[c - 1]).unwrap_or(&0) as f64,
                        ))
                    }
                },
                |ui, i, c| {
                    if c == 0 {
                        hero_cell(ui, i, &s.players[i], icons)
                    } else {
                        ui.monospace(
                            s.advanced.unit_kills[i]
                                .get(kinds[c - 1])
                                .copied()
                                .unwrap_or(0)
                                .to_string(),
                        );
                    }
                },
            )
        });
    }
}
pub(super) fn income(ui: &mut Ui, s: &OfflineStats, icons: &mut dyn Icons) {
    let xp = submode(ui, "income-kind", &["Gold sources", "XP sources"]) == 1;
    let mut data = if xp {
        s.advanced.experience.clone()
    } else {
        s.advanced.income.clone()
    };
    for i in 0..10 {
        let total = if xp {
            s.players[i].total_xp
        } else {
            s.players[i].total_gold
        };
        if let Some(total) = total {
            let observed = count_sum(&data[i]);
            if total > observed {
                data[i].insert("Unallocated".into(), total - observed);
            }
        }
    }
    let data = &data;
    let mut categories: BTreeMap<&str, u64> = BTreeMap::new();
    for row in data {
        for (k, v) in row {
            let total = categories.entry(k).or_default();
            *total = total.saturating_add(*v);
        }
    }
    let mut categories: Vec<_> = categories.into_iter().collect();
    categories.sort_by_key(|(_, v)| std::cmp::Reverse(*v));
    if categories.is_empty() {
        ui.weak("No income events in this replay");
        return;
    }
    let badges: Vec<_> = categories
        .iter()
        .enumerate()
        .map(|(i, (name, _))| (*name, *name, COLORS[i % 10]))
        .collect();
    let mut filter = CategoryFilter::new(ui, s, if xp { "xp-sources" } else { "gold-sources" });
    stats_surface().inner_margin(5.).show(ui, |ui| {
        let width = ui.available_width().max(1.);
        let columns = BarColumns::new(
            width,
            bar_value_width(ui, data.iter().map(|row| number_text(count_sum(row)))),
            32.,
            126.,
        );
        category_badges(ui, columns, &badges, &mut filter);
        let totals: [u64; 10] =
            std::array::from_fn(|i| filter.total(data[i].iter().map(|(k, v)| (k.as_str(), *v))));
        let max = totals.iter().copied().max().unwrap_or(1).max(1);
        for i in 0..10 {
            let (row, response) = ui.allocate_exact_size(vec2(width, 24.), egui::Sense::hover());
            let painter = ui.painter_at(row);
            let portrait = columns.art(row, 20.);
            let player = &s.players[i];
            let title = player
                .hero
                .as_deref()
                .map(human_name)
                .unwrap_or_else(|| format!("#{}", i + 1));
            if let Some(texture) = player
                .hero
                .as_deref()
                .and_then(|hero| icons.get(ui.ctx(), "heroes", hero))
            {
                crate::icons::paint_fitted(&painter, portrait, &texture, Color32::WHITE);
            } else {
                painter.rect_filled(portrait, 2., team_color(i).gamma_multiply(0.35));
            }
            bar_label(
                &painter,
                columns.label(row),
                &title,
                egui::FontId::proportional(13.),
                team_color(i),
                false,
            );
            let r = columns.plot(row, 17.);
            painter.rect_filled(r, 3., theme::INK);
            let mut x = r.left();
            let mut tooltip = String::new();
            for (j, (k, _)) in categories.iter().enumerate() {
                let n = data[i].get(*k).copied().unwrap_or(0);
                let end =
                    (x + r.width() * filter.animated_fraction(ui, i, k, n, max)).min(r.right());
                if end > x {
                    painter.rect_filled(
                        egui::Rect::from_min_max(pos2(x, r.top()), pos2(end, r.bottom())),
                        0.,
                        COLORS[j % 10],
                    );
                    x = end;
                }
                if n > 0 && filter.visible(k) {
                    tooltip.push_str(&format!(
                        "{} {k}: {}\n",
                        crate::phosphor::glyph(if xp { "lightning" } else { "coins" }),
                        number_text(n)
                    ));
                }
            }
            let total = number_text(totals[i]);
            bar_label(
                &painter,
                columns.value(row),
                &total,
                egui::FontId::monospace(11.),
                theme::PAPER,
                true,
            );
            response.on_hover_text(format!("{title}: {total}\n{tooltip}"));
            #[cfg(test)]
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    egui::Id::new(("source-bar-total", i)),
                    (totals[i], max, x - r.left()),
                );
                d.insert_temp(
                    egui::Id::new(("source-bar-row", i)),
                    (row, portrait, columns.label(row), r, columns.value(row)),
                )
            });
        }
    });
}
pub(super) fn objective_damage(ui: &mut Ui, s: &OfflineStats, icons: &mut dyn Icons) {
    let kinds = [
        "Top towers",
        "Mid towers",
        "Bottom towers",
        "Base",
        "Other buildings",
        "Total",
    ];
    let cat = |name: &str| {
        if name.contains("tower") && name.contains("top") {
            0
        } else if name.contains("tower") && name.contains("mid") {
            1
        } else if name.contains("tower") && (name.contains("bot") || name.contains("bottom")) {
            2
        } else if name.contains("tower")
            || name.contains("rax")
            || name.contains("barracks")
            || name.contains("fort")
            || name.contains("ancient")
        {
            3
        } else {
            4
        }
    };
    let groups: [[u64; 6]; 10] = std::array::from_fn(|i| {
        let mut a = [0; 6];
        for (n, v) in &s.advanced.objective_damage[i] {
            a[cat(n)] += *v;
            a[5] += *v;
        }
        a
    });
    let max: [u64; 6] =
        std::array::from_fn(|j| groups.iter().map(|v| v[j]).max().unwrap_or(1).max(1));
    let mut heads = vec!["Hero"];
    heads.extend(kinds);
    outline_panel().show(ui, |ui| {
        data_table(
            ui,
            "objective-all",
            &heads,
            &[1.6, 1., 1., 1., 1., 1., 1.],
            630.,
            10,
            TableSort::new(6, true),
            |i, c| {
                if c == 0 {
                    hero_sort(s, i)
                } else {
                    sort_number(Some(groups[i][c - 1] as f64))
                }
            },
            |ui, i, c| {
                if c == 0 {
                    hero_cell(ui, i, &s.players[i], icons)
                } else {
                    let j = c - 1;
                    let v = groups[i][j];
                    let (r, response) = ui.allocate_exact_size(
                        vec2(ui.available_width().max(1.), 19.),
                        egui::Sense::hover(),
                    );
                    let p = ui.painter_at(r);
                    let bar = egui::Rect::from_min_size(
                        r.min + vec2(1., 8.),
                        vec2((r.width() - 6.) * (v as f32 / max[j] as f32), 5.),
                    );
                    p.rect_filled(bar, 2., team_color(i).gamma_multiply(0.55));
                    p.text(
                        r.right_center() - vec2(1., 0.),
                        Align2::RIGHT_CENTER,
                        number_text(v),
                        egui::FontId::monospace(11.),
                        theme::PAPER,
                    );
                    response.on_hover_text(
                        s.advanced.objective_damage[i]
                            .iter()
                            .filter(|(n, _)| j == 5 || cat(n) == j)
                            .map(|(n, v)| format!("{}: {}", human_name(n), number_text(*v)))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                }
            },
        );
    });
}
#[derive(Clone, Copy, Debug)]
pub(super) struct FightMarker {
    pub(super) slot: usize,
    pub(super) anchor: egui::Pos2,
    pub(super) card: egui::Rect,
}

fn fight_markers(
    map: egui::Rect,
    positions: &[Option<[f64; 2]>; 10],
    bounds: (f64, f64, f64, f64),
) -> Vec<FightMarker> {
    let w = (map.width() * 0.075).clamp(13., 28.);
    anchored_markers(map, positions, bounds, vec2(w, w * 0.65))
}

pub(super) fn anchored_markers(
    map: egui::Rect,
    positions: &[Option<[f64; 2]>; 10],
    bounds: (f64, f64, f64, f64),
    size: egui::Vec2,
) -> Vec<FightMarker> {
    let (min_x, max_x, min_y, max_y) = bounds;
    if ![min_x, max_x, min_y, max_y].iter().all(|n| n.is_finite())
        || min_x >= max_x
        || min_y >= max_y
        || map.width().min(map.height()) < 24.
    {
        return Vec::new();
    }
    let anchors: Vec<_> = positions
        .iter()
        .enumerate()
        .filter_map(|(slot, xy)| {
            let [x, y] = (*xy)?;
            if !x.is_finite()
                || !y.is_finite()
                || !(min_x..=max_x).contains(&x)
                || !(min_y..=max_y).contains(&y)
            {
                return None;
            }
            let p = pos2(
                map.left() + map.width() * ((x - min_x) / (max_x - min_x)) as f32,
                map.bottom() - map.height() * ((y - min_y) / (max_y - min_y)) as f32,
            );
            Some((slot, p))
        })
        .collect();
    // Portrait cards are intentionally small, rectangular and independent of
    // the map's world scale. A collision only displaces the card, never the
    // recorded anchor; leaders connect displaced cards to their exact points.
    let size = size.min(map.size() - vec2(6., 6.));
    let step = size + vec2(5., 5.);
    let safe = map.shrink(3.);
    let card_at = |center: egui::Pos2| egui::Rect::from_center_size(center, size);
    let mut placed: Vec<FightMarker> = Vec::new();
    for &(slot, anchor) in &anchors {
        let free = |rect: egui::Rect, centered: bool| {
            safe.contains_rect(rect)
                && placed.iter().all(|m| !m.card.expand(2.).intersects(rect))
                && anchors
                    .iter()
                    .all(|(other, p)| centered && *other == slot || !rect.expand(3.).contains(*p))
        };
        let centered = card_at(anchor);
        let card = if free(centered, true) {
            Some(centered)
        } else {
            // Deterministic near-anchor screen-space search. Every candidate
            // avoids other cards and all true anchor dots, including its own.
            let mut candidates = Vec::new();
            for ring in 1i32..=10 {
                for dy in -ring..=ring {
                    for dx in -ring..=ring {
                        if dx.abs().max(dy.abs()) != ring {
                            continue;
                        }
                        let center = anchor + vec2(dx as f32 * step.x, dy as f32 * step.y);
                        let center = pos2(
                            center
                                .x
                                .clamp(safe.left() + size.x / 2., safe.right() - size.x / 2.),
                            center
                                .y
                                .clamp(safe.top() + size.y / 2., safe.bottom() - size.y / 2.),
                        );
                        candidates.push(card_at(center));
                    }
                }
                if candidates.iter().any(|r| free(*r, false)) {
                    break;
                }
            }
            candidates
                .into_iter()
                .filter(|r| free(*r, false))
                .min_by(|a, b| {
                    a.center()
                        .distance_sq(anchor)
                        .total_cmp(&b.center().distance_sq(anchor))
                })
                .or_else(|| {
                    // A compact edge/corner cluster may require an absolute
                    // grid fallback instead of a ring around its anchor.
                    let cols = (safe.width() / step.x).floor() as usize + 1;
                    let rows = (safe.height() / step.y).floor() as usize + 1;
                    (0..rows)
                        .flat_map(|y| (0..cols).map(move |x| (x, y)))
                        .map(|(x, y)| {
                            card_at(
                                safe.min + size * 0.5 + vec2(x as f32 * step.x, y as f32 * step.y),
                            )
                        })
                        .filter(|r| free(*r, false))
                        .min_by(|a, b| {
                            a.center()
                                .distance_sq(anchor)
                                .total_cmp(&b.center().distance_sq(anchor))
                        })
                })
        };
        if let Some(card) = card {
            placed.push(FightMarker { slot, anchor, card });
        }
    }
    placed
}

fn fight_map(
    ui: &mut Ui,
    s: &OfflineStats,
    f: &crate::advanced_stats::Fight,
    icons: &mut dyn Icons,
    background: Option<&crate::review_map::MapBackground>,
    side: f32,
    selected_slot: &mut Option<usize>,
) -> Option<f64> {
    ui.label(RichText::new(tr(ui, "Fight positions")).strong());
    let (r, _) = ui.allocate_exact_size(vec2(side, side), egui::Sense::hover());
    let painter = ui.painter_at(r);
    painter.rect_filled(r, 3., theme::INK);
    let bounds = background
        .map(|b| (b.min_x, b.max_x, b.min_y, b.max_y))
        .unwrap_or((-10000., 10000., -10000., 10000.));
    if let Some(bg) = background {
        painter.image(
            bg.texture,
            r,
            egui::Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            Color32::WHITE.gamma_multiply(0.82),
        );
    }
    let markers = fight_markers(r, &f.positions, bounds);
    for m in &markers {
        if m.card.center().distance_sq(m.anchor) > 1. {
            let color = team_color(m.slot);
            painter.line_segment([m.anchor, m.card.center()], Stroke::new(1.0_f32, color));
            painter.circle_filled(m.anchor, 3.6, Color32::BLACK);
            painter.circle_filled(m.anchor, 2.1, color);
        }
    }
    let mut seek = None;
    for m in &markers {
        let slot = m.slot;
        let color = team_color(slot);
        let hero = s.players[slot].hero.as_deref();
        let name = hero
            .map(human_name)
            .unwrap_or_else(|| format!("#{}", slot + 1));
        let [x, y] = f.positions[slot].expect("marker has recorded position");
        let response = ui.interact(
            m.card,
            ui.id().with(("fight-marker", slot)),
            egui::Sense::click(),
        );
        let deaths = f.deaths[slot];
        let tooltip = format!(
            "{name} · {}
{}: {x:.0}, {y:.0}
{}: {deaths}
{}",
            tr(ui, if slot < 5 { "Radiant" } else { "Dire" }),
            tr(ui, "Recorded position"),
            tr(ui, "Deaths"),
            tr(ui, "Seek fight start")
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tooltip);
        if response.clicked() {
            *selected_slot = Some(slot);
            // Fight records store positions, not a per-marker clock. The
            // only honest seek target here is the selected interval start.
            seek = Some(f.start);
        }
        let selected = *selected_slot == Some(slot);
        painter.rect_filled(m.card, 3., Color32::from_rgb(29, 24, 24));
        if let Some(t) = hero.and_then(|h| icons.get(ui.ctx(), "heroes", h)) {
            crate::icons::paint_fitted(&painter, m.card.shrink(1.5), &t, Color32::WHITE);
        } else {
            let short = name.chars().take(3).collect::<String>();
            painter.text(
                m.card.center(),
                Align2::CENTER_CENTER,
                short,
                egui::FontId::proportional(9.),
                theme::PAPER,
            );
        }
        painter.rect_stroke(
            m.card,
            3.,
            Stroke::new(
                if selected || response.hovered() {
                    1.8_f32
                } else {
                    1.2_f32
                },
                if selected { theme::GOLD } else { color },
            ),
            egui::StrokeKind::Inside,
        );
        if deaths > 0 {
            // Small death badge, not an incorrectly attributed death position:
            // the stored coordinate may be the start-of-fight fallback.
            let c = m.card.right_top() + vec2(-3., 3.);
            painter.circle_filled(c, 3.5, Color32::from_rgb(70, 25, 25));
            painter.line_segment(
                [c + vec2(-1.5, -1.5), c + vec2(1.5, 1.5)],
                Stroke::new(1.0_f32, Color32::WHITE),
            );
            painter.line_segment(
                [c + vec2(1.5, -1.5), c + vec2(-1.5, 1.5)],
                Stroke::new(1.0_f32, Color32::WHITE),
            );
        }
        #[cfg(test)]
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                egui::Id::new(("teamfight-marker-test", slot)),
                (m.anchor, m.card),
            )
        });
    }
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new("teamfight-map-test"), r));
    if background.is_none() {
        ui.small(tr(ui, "Coordinates only"));
    } else if let Some(bg) = background.filter(|b| b.approximate) {
        ui.small(&bg.label);
    }
    seek
}
pub(super) fn teamfights(
    ui: &mut Ui,
    s: &OfflineStats,
    icons: &mut dyn Icons,
    background: Option<&crate::review_map::MapBackground>,
) -> Option<f64> {
    section(
        ui,
        "Teamfights",
        "Nearby clusters of at least two deaths; fight events are bounded by this interval.",
    );
    let fights = &s.advanced.fights;
    if fights.is_empty() {
        ui.weak("No multi-hero fight clusters in replay");
        return None;
    }
    let id = ui.id().with("fight-index");
    let mut i = ui
        .data(|d| d.get_temp::<usize>(id))
        .unwrap_or(0)
        .min(fights.len() - 1);
    let mut seek = None;
    egui::ScrollArea::horizontal()
        .id_salt("fight-picker")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (j, f) in fights.iter().enumerate() {
                    let radiant = f.deaths[5..].iter().sum::<u32>();
                    let dire = f.deaths[..5].iter().sum::<u32>();
                    let (r, response) =
                        ui.allocate_exact_size(vec2(69., 35.), egui::Sense::click());
                    let p = ui.painter_at(r);
                    p.rect_stroke(
                        r,
                        4.,
                        Stroke::new(
                            if i == j { 1.5_f32 } else { 0.7_f32 },
                            if i == j { theme::GOLD } else { theme::EDGE },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    p.text(
                        pos2(r.center().x, r.top() + 3.),
                        Align2::CENTER_TOP,
                        format!(
                            "{} {}",
                            crate::phosphor::glyph("timer"),
                            crate::clock_label(f.start)
                        ),
                        egui::FontId::proportional(11.),
                        theme::PAPER,
                    );
                    p.text(
                        pos2(r.center().x - 4., r.bottom() - 4.),
                        Align2::RIGHT_BOTTOM,
                        radiant.to_string(),
                        egui::FontId::monospace(12.),
                        RADIANT,
                    );
                    p.text(
                        pos2(r.center().x + 4., r.bottom() - 4.),
                        Align2::LEFT_BOTTOM,
                        dire.to_string(),
                        egui::FontId::monospace(12.),
                        DIRE,
                    );
                    p.text(
                        pos2(r.center().x, r.bottom() - 4.),
                        Align2::CENTER_BOTTOM,
                        ":",
                        egui::FontId::monospace(11.),
                        theme::PAPER,
                    );
                    #[cfg(test)]
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(egui::Id::new(("teamfight-picker-test", j)), response.rect)
                    });
                    let response = response.on_hover_text(format!(
                        "{} – {} · Radiant {radiant} kills / Dire {dire} kills",
                        crate::clock_label(f.start),
                        crate::clock_label(f.end)
                    ));
                    if response.clicked() {
                        i = j;
                        seek = Some(f.start);
                    }
                }
            })
        });
    ui.data_mut(|d| d.insert_temp(id, i));
    let f = &fights[i];
    let marker_id = ui.id().with(("fight-selected-marker", i));
    let mut selected_slot = ui.data(|d| d.get_temp::<usize>(marker_id));
    ui.horizontal(|ui| {
        ui.label(format!(
            "{} – {}",
            crate::clock_label(f.start),
            crate::clock_label(f.end)
        ));
        let dead = [
            f.deaths[..5].iter().sum::<u32>(),
            f.deaths[5..].iter().sum::<u32>(),
        ];
        ui.colored_label(RADIANT, format!("Radiant {} kills", dead[1]));
        ui.colored_label(DIRE, format!("Dire {} kills", dead[0]));
    });
    let selected_before = selected_slot;
    let table = |ui: &mut Ui, icons: &mut dyn Icons| {
        stats_surface().inner_margin(5.).show(ui, |ui| {
            data_table(
                ui,
                "fight-stats",
                &[
                    "Hero",
                    "Deaths",
                    "Damage",
                    "Healing",
                    "Net change",
                    "XP change",
                    "Ability casts",
                    "Items",
                ],
                &[1.7, 0.65, 0.9, 0.85, 1., 0.9, 2.4, 2.4],
                710.,
                10,
                TableSort::new(2, true),
                |i, c| match c {
                    0 => hero_sort(s, i),
                    1 => sort_number(Some(f.deaths[i] as f64)),
                    2 => sort_number(Some(f.damage[i] as f64)),
                    3 => sort_number(Some(f.healing[i] as f64)),
                    4 => sort_number(f.gold[i].map(|v| v as f64)),
                    5 => sort_number(f.xp[i].map(|v| v as f64)),
                    6 => sort_number(Some(count_sum(&f.casts[i]) as f64)),
                    _ => sort_number(Some(count_sum(&f.items[i]) as f64)),
                },
                |ui, i, c| match c {
                    0 => {
                        let card = ui
                            .scope(|ui| hero_cell(ui, i, &s.players[i], icons))
                            .response
                            .rect;
                        if selected_before == Some(i) {
                            ui.painter().rect_stroke(
                                card,
                                3.,
                                Stroke::new(1.3_f32, theme::GOLD),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                    1 => {
                        ui.monospace(f.deaths[i].to_string());
                    }
                    2 => {
                        ui.monospace(number_text(f.damage[i]));
                    }
                    3 => {
                        ui.monospace(number_text(f.healing[i]));
                    }
                    4 => {
                        ui.monospace(
                            f.gold[i]
                                .map(|n| format!("{n:+}"))
                                .unwrap_or_else(|| "–".into()),
                        );
                    }
                    5 => {
                        ui.monospace(
                            f.xp[i]
                                .map(|n| format!("{n:+}"))
                                .unwrap_or_else(|| "–".into()),
                        );
                    }
                    6 => counter_tiles(ui, &f.casts[i], 0, CastKind::Abilities, true, icons),
                    _ => counter_tiles(ui, &f.items[i], 0, CastKind::Items, true, icons),
                },
            );
        });
    };
    let width = ui.available_width().max(1.);
    let height = ui.available_height().max(60.);
    let has_positions = f.positions.iter().any(Option::is_some);
    if has_positions && width >= 920. && height >= 150. {
        // The map always owns the right-hand column on desktop and consumes
        // as much of the available height as a square can use. The stats pane
        // scrolls independently and never pushes the map out of the viewport.
        let gap = 8.;
        let side = (height - 39.).min(width * 0.44).min(520.).max(110.);
        let left_width = (width - side - gap).max(1.);
        let (area, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
        let left = egui::Rect::from_min_size(area.min, vec2(left_width, height));
        let right =
            egui::Rect::from_min_size(pos2(left.right() + gap, area.top()), vec2(side, height));
        let mut left_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("fight-table-pane")
                .max_rect(left)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        left_ui.set_clip_rect(left.intersect(ui.clip_rect()));
        left_ui.set_width(left_width);
        egui::ScrollArea::vertical()
            .id_salt("fight-table-scroll")
            .max_height(height)
            .auto_shrink([false, false])
            .show(&mut left_ui, |ui| table(ui, icons));
        #[cfg(test)]
        ui.ctx()
            .data_mut(|d| d.insert_temp(egui::Id::new("teamfight-table-test"), left));
        let mut right_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("fight-map-pane")
                .max_rect(right)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        right_ui.set_clip_rect(right.intersect(ui.clip_rect()));
        right_ui.set_width(side);
        seek = fight_map(
            &mut right_ui,
            s,
            f,
            icons,
            background,
            side,
            &mut selected_slot,
        )
        .or(seek);
    } else {
        // On narrow/short windows keep the map accessible above the full
        // stats table in one scrollable content area rather than hiding it.
        egui::ScrollArea::vertical()
            .id_salt("fight-stacked-content")
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if has_positions {
                    let side = ui.available_width().min(420.).max(24.);
                    seek =
                        fight_map(ui, s, f, icons, background, side, &mut selected_slot).or(seek);
                }
                let table_top = ui.cursor().top();
                table(ui, icons);
                #[cfg(test)]
                ui.ctx().data_mut(|d| {
                    d.insert_temp(
                        egui::Id::new("teamfight-table-test"),
                        egui::Rect::from_min_max(
                            pos2(ui.min_rect().left(), table_top),
                            ui.min_rect().max,
                        ),
                    )
                });
                #[cfg(not(test))]
                let _ = table_top;
            });
    }
    if let Some(slot) = selected_slot {
        ui.data_mut(|d| d.insert_temp(marker_id, slot));
    }
    seek
}

pub(super) fn advancement(ui: &mut Ui, s: &OfflineStats, icons: &mut dyn Icons) -> Option<f64> {
    let mode = submode(
        ui,
        "progress-metric",
        &["Level & farm", "Damage & healing", "Gold & experience"],
    );
    let mut seek = None;
    half_panels(ui, |ui, left| {
        let (title, metric) = match (mode, left) {
            (0, true) => ("Level", 0),
            (0, false) => ("Last hits", 1),
            (1, true) => ("Hero damage", 2),
            (1, false) => ("Hero healing", 3),
            (_, true) => ("Total gold", 4),
            (_, false) => ("Total XP", 5),
        };
        let v = |p: &ProgressPlayer| match metric {
            0 => p.level,
            1 => p.lh,
            2 => Some(p.damage),
            3 => Some(p.healing),
            4 => p.gold,
            _ => p.xp,
        };
        ui.label(RichText::new(tr(ui, title)).strong());
        let data = &s.advanced.progress;
        let Some((start, end)) = data
            .first()
            .zip(data.last())
            .map(|(a, b)| (a.clock, b.clock))
            .filter(|(a, b)| b > a)
        else {
            return;
        };
        let max = data
            .iter()
            .flat_map(|p| p.players.iter().filter_map(v))
            .max()
            .unwrap_or(1)
            .max(1);
        let (r, response) = ui.allocate_exact_size(
            vec2(
                ui.available_width().max(120.),
                (ui.available_height() - 18.)
                    .min(page_height(ui) - 145.)
                    .clamp(42., 380.),
            ),
            egui::Sense::click(),
        );
        let painter = ui.painter_at(r);
        painter.rect_filled(r, 4., theme::INK);
        let plot = egui::Rect::from_min_max(r.min + vec2(38., 8.), r.max - vec2(20., 25.));
        #[cfg(test)]
        if left {
            ui.ctx()
                .data_mut(|d| d.insert_temp(egui::Id::new("ranked-progress-plot"), plot));
        }
        let x = |t: f64| plot.left() + plot.width() * ((t - start) / (end - start)) as f32;
        let y = |v: u64| plot.bottom() - plot.height() * v as f32 / max as f32;
        for k in 0..=4 {
            let n = max * k / 4;
            let yy = y(n);
            painter.line_segment(
                [pos2(plot.left(), yy), pos2(plot.right(), yy)],
                Stroke::new(0.7_f32, theme::EDGE),
            );
            painter.text(
                pos2(plot.left() - 4., yy),
                Align2::RIGHT_CENTER,
                number_text(n),
                egui::FontId::proportional(10.),
                theme::PAPER,
            );
            let t = start + (end - start) * k as f64 / 4.;
            painter.text(
                pos2(x(t), plot.bottom() + 3.),
                Align2::CENTER_TOP,
                crate::clock_label(t),
                egui::FontId::proportional(10.),
                theme::PAPER,
            );
        }
        for i in 0..10 {
            let pts: Vec<_> = data
                .iter()
                .filter_map(|p| v(&p.players[i]).map(|n| pos2(x(p.clock), y(n))))
                .collect();
            if pts.len() > 1 {
                painter.add(egui::Shape::line(pts, Stroke::new(1.4_f32, COLORS[i])));
            }
        }
        if let Some(cursor) = response.hover_pos().filter(|p| plot.contains(*p)) {
            let clock =
                start + (end - start) * (cursor.x - plot.left()) as f64 / plot.width() as f64;
            let at = data
                .partition_point(|p| p.clock < clock)
                .min(data.len() - 1);
            let point = &data[at];
            painter.line_segment(
                [
                    pos2(x(point.clock), plot.top()),
                    pos2(x(point.clock), plot.bottom()),
                ],
                Stroke::new(1.0_f32, theme::GOLD),
            );
            ranked_graph_tooltip(
                ui,
                &painter,
                r,
                cursor,
                point.clock,
                s,
                icons,
                false,
                (0..10)
                    .filter_map(|i| v(&point.players[i]).map(|n| (i, n)))
                    .collect(),
            );
            if response.clicked() {
                seek = Some(point.clock);
            }
        }
    });
    seek
}

#[cfg(test)]
mod fight_renderer_tests {
    use super::*;
    use crate::advanced_stats::Fight;

    #[test]
    fn overlapping_fight_cards_keep_exact_anchors_and_do_not_cover_each_other() {
        for side in [140., 320., 520.] {
            let map = egui::Rect::from_min_size(pos2(10., 20.), vec2(side, side));
            for point in [[0., 0.], [-10000., 10000.], [10000., -10000.]] {
                let positions = [Some(point); 10];
                let cards = fight_markers(map, &positions, (-10000., 10000., -10000., 10000.));
                assert_eq!(cards.len(), 10, "map side {side}, coords {point:?}");
                let anchor = pos2(
                    map.left() + side * ((point[0] + 10000.) / 20000.) as f32,
                    map.bottom() - side * ((point[1] + 10000.) / 20000.) as f32,
                );
                for (i, m) in cards.iter().enumerate() {
                    assert_eq!(m.slot, i);
                    assert_eq!(m.anchor, anchor);
                    assert!(map.contains_rect(m.card));
                    assert!(
                        !m.card.expand(3.).contains(anchor),
                        "cluster cards must not conceal the shared point"
                    );
                    for other in &cards[..i] {
                        assert!(!m.card.expand(1.).intersects(other.card));
                    }
                }
            }
        }
        let map = egui::Rect::from_min_size(pos2(0., 0.), vec2(400., 400.));
        let mut positions = [None; 10];
        positions[0] = Some([1234., -5678.]);
        positions[1] = Some([f64::NAN, 0.]);
        positions[2] = Some([20000., 0.]);
        let cards = fight_markers(map, &positions, (-10000., 10000., -10000., 10000.));
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].slot, 0);
        assert_eq!(cards[0].anchor, cards[0].card.center());
    }

    struct FixtureIcon(egui::TextureHandle);
    impl Icons for FixtureIcon {
        fn get(&mut self, _: &egui::Context, _: &str, _: &str) -> Option<egui::TextureHandle> {
            Some(self.0.clone())
        }
    }
    fn fixture() -> OfflineStats {
        let mut s = OfflineStats::default();
        for (i, p) in s.players.iter_mut().enumerate() {
            p.hero = Some(
                if i < 5 {
                    "npc_dota_hero_axe"
                } else {
                    "npc_dota_hero_sniper"
                }
                .into(),
            );
        }
        let mut fight = Fight {
            start: 80.,
            end: 110.,
            positions: [Some([0., 0.]); 10],
            ..Default::default()
        };
        fight.deaths[0] = 1;
        fight.deaths[5] = 1;
        s.advanced.fights.push(fight.clone());
        fight.start = 120.;
        fight.end = 142.;
        s.advanced.fights.push(fight);
        s
    }
    fn input(width: f32, height: f32, events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0., 0.), vec2(width, height))),
            events,
            ..Default::default()
        }
    }
    #[test]
    fn teamfight_renderer_map_right_on_desktop_and_visible_on_narrow_with_seek() {
        let stats = fixture();
        for (width, height) in [(1400., 720.), (390., 640.)] {
            let ctx = egui::Context::default();
            let portrait = ctx.load_texture(
                "synthetic hero",
                egui::ColorImage::filled([48, 24], theme::GOLD),
                Default::default(),
            );
            let portrait_id = portrait.id();
            let mut icons = FixtureIcon(portrait);
            let background_texture = ctx.load_texture(
                "synthetic map",
                egui::ColorImage::filled([64, 64], theme::MINT),
                Default::default(),
            );
            let background = crate::review_map::MapBackground {
                texture: background_texture.id(),
                min_x: -10000.,
                max_x: 10000.,
                min_y: -10000.,
                max_y: 10000.,
                label: "Synthetic reference".into(),
                approximate: false,
            };
            let mut render = |events| {
                let mut seek = None;
                let out = ctx.run(input(width, height, events), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        seek = crate::offline_stats::show_teamfights_with_map(
                            ui,
                            &stats,
                            &mut icons,
                            Some(&background),
                        );
                    });
                });
                (out, seek)
            };
            let _ = render(vec![]);
            let (out, _) = render(vec![]);
            let map = ctx
                .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("teamfight-map-test")))
                .expect("map rendered");
            let table = ctx
                .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("teamfight-table-test")))
                .expect("stats rendered");
            if width > 900. {
                assert!(map.width() > 350., "desktop map should be large: {map:?}");
                assert!(
                    table.right() <= map.left(),
                    "stats left, map right: {table:?}, {map:?}"
                );
            } else {
                assert!(map.width() > 250.);
                assert!(
                    map.bottom() <= table.top(),
                    "stacked map must remain visible above stats"
                );
            }
            assert!(map.right() <= width && map.bottom() <= height);
            let markers: Vec<_> = (0..10)
                .map(|slot| {
                    ctx.data(|d| {
                        d.get_temp::<(egui::Pos2, egui::Rect)>(egui::Id::new((
                            "teamfight-marker-test",
                            slot,
                        )))
                    })
                    .expect("every marker is rendered")
                })
                .collect();
            for (anchor, card) in &markers {
                assert_eq!(*anchor, map.center());
                assert!(map.contains_rect(*card));
                let expected_art = crate::icons::fitted_rect(card.shrink(1.5), vec2(48., 24.));
                assert!((expected_art.width() / expected_art.height() - 2.).abs() < 0.01);
                assert!(out.shapes.iter().any(|shape|matches!(&shape.shape,egui::Shape::Mesh(mesh) if mesh.texture_id==portrait_id && mesh.calc_bounds()==expected_art)),"portrait artwork stays inside a real render card");
            }
            let pos = markers[5].1.center();
            let press = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let _ = render(vec![egui::Event::PointerMoved(pos), press(pos, true)]);
            let (_, seek) = render(vec![press(pos, false)]);
            assert_eq!(
                seek,
                Some(80.),
                "clicking a displaced marker seeks the recorded interval"
            );
            let pos = ctx
                .data(|d| {
                    d.get_temp::<egui::Rect>(egui::Id::new(("teamfight-picker-test", 1usize)))
                })
                .unwrap()
                .center();
            let _ = render(vec![egui::Event::PointerMoved(pos), press(pos, true)]);
            let (_, seek) = render(vec![press(pos, false)]);
            assert_eq!(
                seek,
                Some(120.),
                "existing fight picker remains interactive"
            );
        }
    }
}

#[cfg(test)]
mod source_bar_tests {
    use super::*;
    struct NoIcons;
    impl Icons for NoIcons {
        fn get(&mut self, _: &egui::Context, _: &str, _: &str) -> Option<egui::TextureHandle> {
            None
        }
    }
    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        // dota-review intentionally disables egui default-font assets; use a
        // real bundled font so text widths/wrapping are exercised in this test.
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "fixture".into(),
            egui::FontData::from_static(include_bytes!(
                "../../app/assets/cormorant-sc/CormorantSC-SemiBold.ttf"
            ))
            .into(),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "fixture".into());
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, "fixture".into());
        ctx.set_fonts(fonts);
        ctx
    }
    fn fixture() -> OfflineStats {
        let mut s = OfflineStats::default();
        for (i, p) in s.players.iter_mut().enumerate() {
            p.hero = Some(
                if i % 2 == 0 {
                    "keeper_of_the_light"
                } else {
                    "axe"
                }
                .into(),
            );
        }
        s.players[0].total_gold = Some(1000);
        s.players[1].total_gold = Some(200);
        s.advanced.income[0].insert("Hero kills".into(), 900);
        s.advanced.income[0].insert("Lane creeps".into(), 100);
        s.advanced.income[1].insert("Lane creeps".into(), 200);
        s.advanced.experience[0].insert("Hero kills".into(), 600);
        s.advanced.experience[0].insert("Lane creeps".into(), 50);
        s.players[0].physical = 900;
        s.players[0].magical = 100;
        s.players[5].magical = 200;
        s.evidence.hero_damage = true;
        s
    }
    type Row = (egui::Rect, egui::Rect, egui::Rect, egui::Rect, egui::Rect);
    fn row(ctx: &egui::Context, i: usize) -> Row {
        ctx.data(|d| d.get_temp(egui::Id::new(("source-bar-row", i))).unwrap())
    }
    fn total(ctx: &egui::Context, i: usize) -> (u64, u64, f32) {
        ctx.data(|d| d.get_temp(egui::Id::new(("source-bar-total", i))).unwrap())
    }
    fn badge(ctx: &egui::Context, key: Option<&str>) -> egui::Pos2 {
        ctx.data(|d| {
            d.get_temp::<egui::Rect>(egui::Id::new(("category-badge", key)))
                .unwrap()
        })
        .center()
    }
    fn input(width: f32, t: f64, events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0., 0.), vec2(width, 700.))),
            time: Some(t),
            events,
            ..Default::default()
        }
    }
    fn press(at: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }
    }
    fn draw(ctx: &egui::Context, s: &OfflineStats, width: f32, t: f64, events: Vec<egui::Event>) {
        let _ = ctx.run(input(width, t, events), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| income(ui, s, &mut NoIcons));
        });
    }
    fn click(ctx: &egui::Context, s: &OfflineStats, width: f32, t: f64, at: egui::Pos2) {
        draw(
            ctx,
            s,
            width,
            t,
            vec![egui::Event::PointerMoved(at), press(at, true)],
        );
        draw(ctx, s, width, t + 0.01, vec![press(at, false)]);
    }
    #[test]
    fn income_legend_and_rows_align_and_wrap_on_narrow_view() {
        let mut s = fixture();
        for i in 0..5 {
            s.advanced.income[2].insert(format!("Other category {i}"), i as u64 + 1);
        }
        for width in [320., 1000.] {
            let ctx = context();
            draw(&ctx, &s, width, 0., vec![]);
            draw(&ctx, &s, width, 0.1, vec![]);
            let first = row(&ctx, 0);
            for i in 1..10 {
                let r = row(&ctx, i);
                assert!((r.3.left() - first.3.left()).abs() < 0.1);
                assert!((r.3.width() - first.3.width()).abs() < 0.1);
                assert_eq!(r.1.size(), first.1.size());
                assert!(r.2.right() < r.3.left());
                assert!(r.3.right() < r.4.left());
                assert!(r.4.right() <= r.0.right() + 0.1);
            }
            let (left, right, legend): (f32, f32, egui::Rect) =
                ctx.data(|d| d.get_temp(egui::Id::new("source-legend")).unwrap());
            assert!((left - first.3.left()).abs() < 0.1);
            assert!((right - first.3.right()).abs() < 0.1);
            let first_badge = ctx.data(|d| {
                d.get_temp::<egui::Rect>(egui::Id::new(("category-badge", Some("Hero kills"))))
                    .unwrap()
            });
            assert!((first_badge.left() - left).abs() < 0.1);
            assert!(
                legend.height() >= if width < 400. { 40. } else { 20. },
                "viewport {width}, legend {legend:?}, plot {left}..{right}, row {first:?}"
            );
        }
    }
    #[test]
    fn income_filter_changes_actual_totals_scale_and_isolates_modes() {
        let s = fixture();
        let ctx = context();
        let w = 900.;
        draw(&ctx, &s, w, 0., vec![]);
        draw(&ctx, &s, w, 0.10, vec![]);
        let plot = row(&ctx, 0).3.width();
        assert_eq!((total(&ctx, 0).0, total(&ctx, 0).1), (1000, 1000));
        click(&ctx, &s, w, 0.2, badge(&ctx, Some("Hero kills")));
        assert_eq!((total(&ctx, 0).0, total(&ctx, 0).1), (100, 200));
        draw(&ctx, &s, w, 0.25, vec![]);
        let moving = total(&ctx, 0).2;
        assert!(
            moving > plot * 0.5 && moving < plot + 0.1,
            "animation {moving} plot {plot}"
        );
        draw(&ctx, &s, w, 0.6, vec![]);
        assert!((total(&ctx, 0).2 - plot * 0.5).abs() < 0.2);
        assert!((total(&ctx, 1).2 - plot).abs() < 0.2);
        click(&ctx, &s, w, 0.7, badge(&ctx, Some("Lane creeps")));
        draw(&ctx, &s, w, 1.0, vec![]);
        assert_eq!(total(&ctx, 0).0, 0);
        assert!(total(&ctx, 0).2 < 0.1);
        let xp = ctx
            .data(|d| {
                d.get_temp::<egui::Rect>(egui::Id::new(("submode-test", "income-kind", 1)))
                    .unwrap()
            })
            .center();
        click(&ctx, &s, w, 1.1, xp);
        assert_eq!(total(&ctx, 0).0, 650);
        let gold = ctx
            .data(|d| {
                d.get_temp::<egui::Rect>(egui::Id::new(("submode-test", "income-kind", 0)))
                    .unwrap()
            })
            .center();
        click(&ctx, &s, w, 1.2, gold);
        assert_eq!(total(&ctx, 0).0, 0);
        // Different replay fingerprint gets its own default-visible state.
        let mut other = s.clone();
        other.first_clock = Some(-100.);
        draw(&ctx, &other, w, 1.3, vec![]);
        assert_eq!(total(&ctx, 0).0, 1000);
        draw(&ctx, &s, w, 1.4, vec![]);
        assert_eq!(total(&ctx, 0).0, 0);
        click(&ctx, &s, w, 1.5, badge(&ctx, None));
        assert_eq!(total(&ctx, 0).0, 1000);
    }
    #[test]
    fn team_damage_mix_filter_updates_visible_totals() {
        let s = fixture();
        let ctx = context();
        let draw = |t, events| {
            let _ = ctx.run(input(600., t, events), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| super::super::team_damage_mix(ui, &s));
            });
        };
        let total = |side: usize| {
            ctx.data(|d| {
                d.get_temp::<u64>(egui::Id::new(("team-damage-total", side)))
                    .unwrap()
            })
        };
        draw(0., vec![]);
        draw(0.1, vec![]);
        assert_eq!(total(0), 1000);
        let at = badge(&ctx, Some("Physical"));
        draw(0.2, vec![egui::Event::PointerMoved(at), press(at, true)]);
        draw(0.21, vec![press(at, false)]);
        assert_eq!(total(0), 100);
        assert_eq!(total(1), 200);
    }
    #[test]
    fn combat_summary_filter_updates_damage_mix_rows() {
        let s = fixture();
        let ctx = context();
        let draw = |t, events| {
            let _ = ctx.run(input(1400., t, events), |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| super::super::combat(ui, &s, &mut NoIcons));
            });
        };
        let total = |slot: usize| {
            ctx.data(|d| {
                d.get_temp::<(u64, u64)>(egui::Id::new(("hero-damage-total", slot)))
                    .unwrap()
            })
        };
        draw(0., vec![]);
        draw(0.1, vec![]);
        assert_eq!(total(0), (1000, 1000));
        let at = badge(&ctx, Some("Physical"));
        draw(0.2, vec![egui::Event::PointerMoved(at), press(at, true)]);
        draw(0.21, vec![press(at, false)]);
        assert_eq!(total(0), (100, 200));
        assert_eq!(total(5), (200, 200));
    }
}

#[cfg(test)]
mod lane_lead_tests {
    use super::*;
    use crate::advanced_stats::Progress;
    struct NoIcons;
    impl Icons for NoIcons {
        fn get(&mut self, _: &egui::Context, _: &str, _: &str) -> Option<egui::TextureHandle> {
            None
        }
    }
    fn fixture() -> OfflineStats {
        let mut s = OfflineStats::default();
        s.advanced.lane_known = true;
        s.last_clock = Some(800.);
        // Top: two Radiant vs one Dire. Mid and bottom each one per side.
        for (i, lane) in [(0, 0), (1, 0), (2, 1), (3, 2), (5, 0), (6, 1), (7, 2)] {
            s.advanced.lane_seconds[i][lane] = 300;
            s.players[i].hero = Some("keeper_of_the_light".into());
        }
        s.players[4].hero = Some("axe".into()); // not assigned to any lane
        for (clock, net0, net1, net5) in [
            (0., Some(100), Some(100), Some(300)),
            (5., Some(300), Some(200), Some(300)),
            (10., None, Some(300), Some(300)),
            (15., Some(100), Some(100), Some(500)),
            (20., Some(400), Some(400), Some(500)),
            (600., Some(500), Some(400), Some(500)),
            (605., Some(8000), Some(400), Some(1)),
        ] {
            let mut p = Progress {
                clock,
                ..Default::default()
            };
            p.players[0].net = net0;
            p.players[1].net = net1;
            p.players[5].net = net5;
            for i in [2, 3, 6, 7] {
                p.players[i].net = Some(100 + clock as u64);
            }
            p.players[4].net = Some(999999);
            s.advanced.progress.push(p);
        }
        s
    }
    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "fixture".into(),
            egui::FontData::from_static(include_bytes!(
                "../../app/assets/cormorant-sc/CormorantSC-SemiBold.ttf"
            ))
            .into(),
        );
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, "fixture".into());
        }
        ctx.set_fonts(fonts);
        ctx
    }
    #[test]
    fn lane_lead_requires_observed_cohorts_and_limits_opening_interval() {
        let s = fixture();
        let members = lane_members(&s, 0);
        assert_eq!(members, [vec![0, 1], vec![5]]);
        let points = lane_lead_series(&s, &members, 600.);
        assert_eq!(
            points,
            vec![
                (0., Some(-100)),
                (5., Some(200)),
                (10., None),
                (15., Some(-300)),
                (20., Some(300)),
                (600., Some(400))
            ]
        );
        assert!(lane_lead(&s.advanced.progress[0], &[vec![0], vec![]]).is_none());
        assert_eq!(lane_net(&s.advanced.progress[2], &members[0]), None);
    }
    #[test]
    fn actual_lane_graph_renders_both_signs_centered_and_breaks_missing_samples() {
        let s = fixture();
        let members = lane_members(&s, 0);
        let ctx = context();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0., 0.), vec2(340., 150.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| lane_lead_chart(ui, &s, &members, 0, 15., 600.));
            },
        );
        let (_, plot, zero, measured): (egui::Rect, egui::Rect, f32, usize) = ctx.data(|d| {
            d.get_temp(egui::Id::new(("lane-lead-chart", 0usize)))
                .unwrap()
        });
        assert!((zero - plot.center().y).abs() < 0.001);
        assert_eq!(measured, 5);
        let mut signed = Vec::new();
        for shape in output.shapes {
            if let egui::Shape::Path(path) = shape.shape {
                if path.fill == RADIANT.gamma_multiply(0.36)
                    || path.fill == DIRE.gamma_multiply(0.36)
                {
                    signed.push(path);
                }
            }
        }
        assert!(
            signed
                .iter()
                .any(|p| p.fill == RADIANT.gamma_multiply(0.36))
        );
        assert!(signed.iter().any(|p| p.fill == DIRE.gamma_multiply(0.36)));
        // Missing t=10 and the gap 20..600 never create a spanning polygon.
        let x = |t: f32| plot.left() + plot.width() * t / 600.;
        for shape in signed {
            let lo = shape
                .points
                .iter()
                .map(|p| p.x)
                .fold(f32::INFINITY, f32::min);
            let hi = shape
                .points
                .iter()
                .map(|p| p.x)
                .fold(f32::NEG_INFINITY, f32::max);
            assert!(!(lo < x(10.) && hi > x(10.)));
            assert!(!(lo < x(300.) && hi > x(300.)));
        }
        let empty = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(pos2(0., 0.), vec2(340., 150.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    lane_lead_chart(ui, &s, &[vec![0], vec![]], 0, 15., 600.)
                });
            },
        );
        assert!(!empty.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Path(path) if path.fill==RADIANT.gamma_multiply(0.36)||path.fill==DIRE.gamma_multiply(0.36))));
        assert_eq!(
            ctx.data(|d| d
                .get_temp::<(egui::Rect, egui::Rect, f32, usize)>(egui::Id::new((
                    "lane-lead-chart",
                    0usize
                )))
                .unwrap())
                .3,
            0
        );
    }
    #[test]
    fn laning_cards_contain_actual_graphs_at_wide_and_narrow_widths() {
        let s = fixture();
        for width in [390., 1200.] {
            let ctx = context();
            for _ in 0..2 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            pos2(0., 0.),
                            vec2(width, 700.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            laning(ui, &s, &mut NoIcons);
                        });
                    },
                );
            }
            for lane in 0..3usize {
                let card = ctx.data(|d| {
                    d.get_temp::<egui::Rect>(egui::Id::new(("lane-card", lane)))
                        .unwrap()
                });
                let (chart, plot, _, _) = ctx.data(|d| {
                    d.get_temp::<(egui::Rect, egui::Rect, f32, usize)>(egui::Id::new((
                        "lane-lead-chart",
                        lane,
                    )))
                    .unwrap()
                });
                assert!(
                    card.expand(1.).contains_rect(chart),
                    "card {card:?} chart {chart:?}"
                );
                assert!(plot.height() >= 35. && plot.width() >= 70.);
                if width > 900. {
                    assert!(chart.left() > card.left() + 100.);
                } else {
                    assert!((chart.left() - card.left()).abs() < 1.);
                }
            }
        }
    }
}
