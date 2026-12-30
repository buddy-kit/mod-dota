//! Match-only telemetry widget; social controls live exclusively in Buddy.
use crate::{i18n::lang, icons::Icons, model::UiSnapshot};
use eframe::egui::{self, Ui};

pub(super) fn overlay_roster(ui: &mut Ui, icons: &mut Icons, snapshot: &UiSnapshot) {
    let l = lang(ui);
    let party = &snapshot.party;
    if let Some(game) = &party.local_game {
        ui.small(format!("{} · {}", l.text("Match"), game.match_id));
    } else {
        ui.weak(l.text("No live match"));
        return;
    }
    for peer in &party.match_members {
        if !peer.online {
            continue;
        }
        let Some(game) = &peer.game else {
            continue;
        };
        ui.horizontal(|ui| {
            if let Some(texture) = icons.get(
                ui.ctx(),
                "heroes",
                game.hero.trim_start_matches("npc_dota_hero_"),
            ) {
                ui.add(egui::Image::new(&texture).fit_to_exact_size(egui::vec2(18., 18.)));
            }
            ui.label(&peer.nickname);
            ui.weak(format!(
                "{}/{}/{}",
                game.kills.unwrap_or(0),
                game.deaths.unwrap_or(0),
                game.assists.unwrap_or(0)
            ));
        });
    }
}
