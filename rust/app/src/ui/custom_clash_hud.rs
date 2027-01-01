//! Compact, read-only arcade HUD. Unknown addon fields stay unknown instead of
//! pretending that vanilla Dota timers or Roshan apply to Clash.
use eframe::egui::{Color32, ProgressBar, RichText, Ui};
use serde_json::Value;

fn number(v: &Value) -> Option<String> {
    v.as_f64()
        .filter(|n| n.is_finite() && *n >= 0.)
        .map(|n| format!("{n:.0}"))
}
fn name(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    if text.is_empty() || text == "empty" || text == "item_empty" {
        return None;
    }
    Some(
        text.trim_start_matches("npc_dota_hero_")
            .trim_start_matches("item_")
            .replace('_', " "),
    )
}
fn localized<'a>(ru: bool, en: &'a str, russian: &'a str) -> &'a str {
    if ru { russian } else { en }
}
fn bar(ui: &mut Ui, current: &Value, maximum: &Value, title: &str, color: Color32) {
    let Some((cur, max)) = current
        .as_f64()
        .zip(maximum.as_f64())
        .filter(|(_, m)| *m > 0.)
    else {
        return;
    };
    ui.add(
        ProgressBar::new((cur / max).clamp(0., 1.) as f32)
            .fill(color)
            .text(format!("{title} {cur:.0}/{max:.0}")),
    );
}
fn stat(ui: &mut Ui, label: &str, value: &Value) {
    if let Some(value) = number(value) {
        ui.label(format!("{label}: {value}"));
    }
}
fn list(ui: &mut Ui, value: &Value, title: &str, ru: bool) {
    let rows = value
        .as_object()
        .into_iter()
        .flat_map(|o| o.values())
        .filter_map(|v| {
            Some((
                name(&v["name"])?,
                number(&v["level"]),
                v["cooldown"].as_f64().filter(|n| *n >= 0.),
                number(&v["charges"]),
            ))
        })
        .collect::<Vec<_>>();
    ui.add_space(4.);
    ui.label(
        RichText::new(title)
            .strong()
            .color(Color32::from_rgb(180, 204, 234)),
    );
    if rows.is_empty() {
        ui.small(localized(ru, "No data", "Нет данных"));
        return;
    }
    for (name, level, cd, charges) in rows {
        let mut status = String::new();
        if let Some(lvl) = level {
            status.push_str(&format!(" • Lv {lvl}"));
        }
        if let Some(charges) = charges {
            status.push_str(&format!(" ×{charges}"));
        }
        if let Some(cd) = cd {
            status.push_str(&format!(" | CD {cd:.1}s"));
        }
        ui.label(format!("{name}{status}"));
    }
}

pub(super) fn render(ui: &mut Ui, raw: &Value, ru: bool) {
    ui.label(
        RichText::new("CUSTOM HERO CLASH")
            .strong()
            .color(Color32::from_rgb(228, 184, 99)),
    );
    ui.small(localized(
        ru,
        "Arcade • Local live HUD",
        "Кастомка • Локальный HUD",
    ));
    if let Some(mode) = name(&raw["map"]["game_mode_name"]) {
        ui.strong(mode);
    }
    ui.separator();
    if let Some(hero) = name(&raw["hero"]["name"]) {
        ui.heading(hero);
    }
    stat(ui, localized(ru, "Level", "Уровень"), &raw["hero"]["level"]);
    stat(ui, localized(ru, "Gold", "Золото"), &raw["player"]["gold"]);
    bar(
        ui,
        &raw["hero"]["health"],
        &raw["hero"]["max_health"],
        "HP",
        Color32::from_rgb(71, 165, 101),
    );
    bar(
        ui,
        &raw["hero"]["mana"],
        &raw["hero"]["max_mana"],
        "MP",
        Color32::from_rgb(72, 113, 202),
    );
    if let Some(clock) = raw["map"]["clock_time"].as_i64() {
        let seconds = clock.unsigned_abs();
        let sign = if clock < 0 { "-" } else { "" };
        ui.label(format!(
            "{}: {sign}{}:{:02}",
            localized(ru, "Time", "Время"),
            seconds / 60,
            seconds % 60
        ));
    }
    if raw["map"]["paused"].as_bool() == Some(true) {
        ui.label(localized(ru, "Paused", "Пауза"));
    }
    stat(ui, localized(ru, "Round", "Раунд"), &raw["map"]["round"]);
    stat(ui, localized(ru, "Wave", "Волна"), &raw["map"]["wave"]);
    for (key, en, rus) in [
        ("boss_name", "Boss", "Босс"),
        ("duel_state", "Duel", "Дуэль"),
    ] {
        if let Some(value) = name(&raw["map"][key]) {
            ui.label(format!("{}: {value}", localized(ru, en, rus)));
        }
    }
    if ["round", "wave", "boss_name", "duel_state"]
        .iter()
        .all(|key| raw["map"][key].is_null())
    {
        ui.small(localized(
            ru,
            "Round / duel data not supplied",
            "Данных о раунде и дуэли нет",
        ));
    }
    list(
        ui,
        &raw["abilities"],
        localized(ru, "Drafted abilities", "Выбранные способности"),
        ru,
    );
    list(ui, &raw["items"], localized(ru, "Items", "Предметы"), ru);
    if raw["map"]["team_size"].as_u64() == Some(2) {
        ui.separator();
        ui.heading(localized(ru, "Duo partner", "Напарник"));
        let p = &raw["chc_partner"];
        if p.is_null() {
            ui.small(localized(
                ru,
                "Partner telemetry not supplied",
                "Нет данных напарника",
            ));
        } else {
            if let Some(hero) = name(&p["hero"]["name"]) {
                ui.strong(hero);
            }
            stat(ui, localized(ru, "Level", "Уровень"), &p["hero"]["level"]);
            bar(
                ui,
                &p["hero"]["health"],
                &p["hero"]["max_health"],
                "HP",
                Color32::from_rgb(71, 165, 101),
            );
            bar(
                ui,
                &p["hero"]["mana"],
                &p["hero"]["max_mana"],
                "MP",
                Color32::from_rgb(72, 113, 202),
            );
            list(
                ui,
                &p["abilities"],
                localized(ru, "Abilities", "Способности"),
                ru,
            );
            list(ui, &p["items"], localized(ru, "Items", "Предметы"), ru);
        }
    }
}
