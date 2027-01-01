//! Custom Hero Clash is a live-only local HUD. Standard match analytics must
//! never interpret arcade-specific teams, items or rounds as normal Dota.
use crate::model::text_at;
use serde_json::{Value, json};

const ADDON: &str = "custom_hero_clash";

pub fn recognized(raw: &Value) -> bool {
    let name = text_at(raw, "/map/customgamename");
    let map = text_at(raw, "/map/name");
    let name = if name.is_empty() { map } else { name };
    name.eq_ignore_ascii_case(ADDON) || name == "2141071809"
}

pub fn eligible(raw: &Value, own_account: Option<&str>) -> bool {
    if !recognized(raw)
        || raw.pointer("/provider/appid").and_then(Value::as_u64) != Some(570)
        || text_at(raw, "/player/activity") != "playing"
        || matches!(
            text_at(raw, "/player/team_name").as_str(),
            "spectator" | "spectators" | "unassigned" | "noteam"
        )
        || ["/map/is_replay", "/map/is_demo"]
            .iter()
            .any(|p| raw.pointer(p).and_then(Value::as_bool) == Some(true))
    {
        return false;
    }
    let player = text_at(raw, "/player/steamid");
    let provider = text_at(raw, "/provider/steamid");
    if player
        .parse::<u64>()
        .ok()
        .filter(|id| *id >= 76561197960265728)
        .is_none()
    {
        return false;
    }
    if !provider.is_empty() {
        if player != provider {
            return false;
        }
    } else {
        let own = player
            .parse::<u64>()
            .ok()
            .and_then(|n| n.checked_sub(76561197960265728))
            .map(|n| n.to_string());
        if own_account.is_none() || own.as_deref() != own_account {
            return false;
        }
    }
    match text_at(raw, "/map/game_state").as_str() {
        "DOTA_GAMERULES_STATE_CUSTOM_GAME_SETUP"
        | "DOTA_GAMERULES_STATE_HERO_SELECTION"
        | "DOTA_GAMERULES_STATE_STRATEGY_TIME"
        | "DOTA_GAMERULES_STATE_PRE_GAME"
        | "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS"
        | "DOTA_GAMERULES_STATE_POST_GAME" => true,
        "" => !text_at(raw, "/hero/name").is_empty(),
        _ => false,
    }
}

// Only local display values are retained. The transport token, Steam IDs,
// other players, custom arbitrary objects and chat never enter the HUD.
fn fields(value: &Value, keys: &[&str]) -> Value {
    let mut out = serde_json::Map::new();
    for &key in keys {
        if let Some(v) = value.get(key) {
            match v {
                Value::String(s) => {
                    out.insert(key.into(), Value::String(s.chars().take(120).collect()));
                }
                Value::Number(_) | Value::Bool(_) => {
                    out.insert(key.into(), v.clone());
                }
                _ => {}
            }
        }
    }
    Value::Object(out)
}

fn slots(value: &Value, keys: &[&str], prefix: &str) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(items) = value.as_object() {
        for (k, v) in items
            .iter()
            .filter(|(k, _)| k.starts_with(prefix) && k.len() <= 24)
            .take(32)
        {
            out.insert(k.clone(), fields(v, keys));
        }
    }
    Value::Object(out)
}

pub fn display_packet(raw: &Value) -> Value {
    let mut map = fields(
        &raw["map"],
        &[
            "game_state",
            "clock_time",
            "paused",
            "round",
            "wave",
            "duel_state",
            "boss_name",
        ],
    );
    map["customgamename"] = json!(ADDON);
    json!({
        "map":map,
        "hero":fields(&raw["hero"], &["name","level","health","max_health","mana","max_mana","alive"]),
        "player":fields(&raw["player"], &["gold","kills","deaths","assists"]),
        "abilities":slots(&raw["abilities"], &["name","level","cooldown","can_cast"], "ability"),
        "items":slots(&raw["items"], &["name","cooldown","charges"], "slot"),
    })
}

// Diagnostic schema only: useful when the addon exposes additional GSI fields.
// No values, account identifiers, auth, chat, arbitrary nested data or files.
pub fn schema(raw: &Value) -> String {
    ["map", "hero", "player", "abilities", "items"]
        .into_iter()
        .map(|section| {
            let mut keys = raw[section]
                .as_object()
                .into_iter()
                .flat_map(|o| o.keys())
                .filter(|k| {
                    k.len() <= 48 && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                })
                .take(64)
                .cloned()
                .collect::<Vec<_>>();
            keys.sort();
            format!("{section}=[{}]", keys.join(","))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet() -> Value {
        json!({"auth":{"token":"private"},"provider":{"appid":570,"steamid":"76561197960265729"},
        "player":{"steamid":"76561197960265729","activity":"playing","team_name":"custom1","gold":500},
        "map":{"customgamename":"custom_hero_clash","name":"arena","matchid":"0","game_state":"DOTA_GAMERULES_STATE_GAME_IN_PROGRESS","wave":4},
        "hero":{"name":"npc_dota_hero_axe","health":500,"max_health":700},
        "abilities":{"ability0":{"name":"axe_berserkers_call","cooldown":3,"level":1}},
        "items":{"slot0":{"name":"item_blink"}},"allplayers":{"secret":true}})
    }
    #[test]
    fn exact_addon_and_own_player_including_custom_teams() {
        let mut p = packet();
        assert!(eligible(&p, Some("1")));
        assert!(crate::store::classify(&p, Some("1")).is_err());
        p["map"]["customgamename"] = json!("2141071809");
        assert!(eligible(&p, Some("1")));
        p["map"]["customgamename"] = json!("custom_hero_clash_fake");
        assert!(!eligible(&p, Some("1")));
        p["map"]["customgamename"] = json!("");
        p["map"]["name"] = json!("custom_hero_clash");
        assert!(eligible(&p, Some("1")));
    }
    #[test]
    fn reject_other_players_menu_replays_and_missing_identity() {
        let mut p = packet();
        p["player"]["steamid"] = json!("76561197960265730");
        assert!(!eligible(&p, Some("1")));
        let mut p = packet();
        p["map"]["is_replay"] = json!(true);
        assert!(!eligible(&p, Some("1")));
        let mut p = packet();
        p["map"]["game_state"] = json!("DOTA_GAMERULES_STATE_DISCONNECT");
        assert!(!eligible(&p, Some("1")));
        let mut p = packet();
        p["provider"].as_object_mut().unwrap().remove("steamid");
        assert!(!eligible(&p, None));
        assert!(eligible(&p, Some("1")));
        let mut p = packet();
        p["player"]["team_name"] = json!("spectator");
        assert!(!eligible(&p, Some("1")));
    }
    #[test]
    fn display_is_local_only_and_preserves_known_data() {
        let p = packet();
        let d = display_packet(&p);
        assert!(recognized(&d));
        assert_eq!(d["map"]["wave"], 4);
        assert_eq!(d["abilities"]["ability0"]["cooldown"], 3);
        assert_eq!(d["player"]["gold"], 500);
        for key in ["auth", "provider", "allplayers"] {
            assert!(d.get(key).is_none());
        }
        assert!(d["player"].get("steamid").is_none());
        assert!(!schema(&p).contains("private"));
        assert!(!schema(&p).contains("76561197960265729"));
    }
}
