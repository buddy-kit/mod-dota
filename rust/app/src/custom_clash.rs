//! Custom Hero Clash uses a separate local capture and HUD. Standard match analytics must
//! never interpret arcade-specific teams, items or rounds as normal Dota.
use crate::model::text_at;
use serde_json::{Value, json};

const ADDON: &str = "custom_hero_clash";
pub const MODE: &str = "Custom CHC";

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
            "game_time",
            "matchid",
            "round_type",
            "game_mode_name",
            "name",
            "team_size",
            "paused",
            "round",
            "wave",
            "duel_state",
            "boss_name",
        ],
    );
    map["customgamename"] = json!(ADDON);
    // Verified map names in the installed Workshop VPK; only after addon identity is known.
    match text_at(raw, "/map/name").as_str() {
        "duos" => {
            map["team_size"] = json!(2);
            map["game_mode_name"] = json!("Duos");
        }
        "ffa" => {
            map["team_size"] = json!(1);
            map["game_mode_name"] = json!("FFA");
        }
        "6v6" => {
            map["team_size"] = json!(6);
            map["game_mode_name"] = json!("6v6");
        }
        _ => {}
    }
    json!({
        "map":map,
        "hero":fields(&raw["hero"], &["name","level","health","max_health","mana","max_mana","alive"]),
        "player":fields(&raw["player"], &["gold","kills","deaths","assists"]),
        "abilities":slots(&raw["abilities"], &["name","level","cooldown","can_cast"], "ability"),
        "items":slots(&raw["items"], &["name","cooldown","charges"], "slot"),
        "chc_partner":partner(raw),
    })
}

// Only explicitly identified same-team observations, no enemy roster or inferred partner.
fn partner(raw: &Value) -> Value {
    let team = text_at(raw, "/player/team_name");
    let own = text_at(raw, "/player/steamid");
    if team.is_empty()
        || own.is_empty()
        || (raw["map"]["team_size"].as_u64() != Some(2) && text_at(raw, "/map/name") != "duos")
    {
        return Value::Null;
    }
    let Some(players) = raw["teammates"].as_object() else {
        return Value::Null;
    };
    let mut candidates = players.values().filter(|p| {
        let id = text_at(p, "/steamid");
        !id.is_empty() && id != own && text_at(p, "/team_name") == team
    });
    let Some(p) = candidates.next() else {
        return Value::Null;
    };
    if candidates.next().is_some() {
        return Value::Null;
    }
    json!({
        "hero":fields(&p["hero"], &["name","level","health","max_health","mana","max_mana","alive"]),
        "player":fields(p, &["gold"]),
        "abilities":slots(&p["abilities"], &["name","level","cooldown","can_cast"], "ability"),
        "items":slots(&p["items"], &["name","cooldown","charges"], "slot")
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
    fn local_capture_keeps_rounds_together_and_separates_modes() {
        let d = tempfile::tempdir().unwrap();
        let mut s = crate::store::Store::open(&d.path().join("matches.sqlite3")).unwrap();
        let mut p = packet();
        p["map"]["clock_time"] = json!(50);
        let id = s.append(&p, 1000).unwrap();
        p["map"]["wave"] = json!(5);
        p["map"]["clock_time"] = json!(2);
        assert_eq!(s.append(&p, 2000).unwrap(), id);
        p["map"]["matchid"] = json!("12345678");
        assert_eq!(s.append(&p, 3000).unwrap(), id);
        let detail = s.detail_at(id, Some(1.)).unwrap();
        assert_eq!(detail.summary.mode, MODE);
        assert_eq!(detail.summary.packets, 3);
        assert_eq!(detail.latest["map"]["wave"], 5);
        assert_eq!(detail.clock_bounds, Some([0., 2.]));
        assert!(detail.latest.get("auth").is_none());
        assert!(detail.latest["player"].get("steamid").is_none());
        assert!(detail.graphs.is_empty());
        s.close_sessions("left Custom Hero Clash").unwrap();
        p["map"]["matchid"] = json!("0");
        assert_ne!(s.append(&p, 4000).unwrap(), id);
        p["map"]["customgamename"] = json!("");
        p["map"]["name"] = json!("dota");
        p["map"]["game_mode"] = json!(23);
        p["map"]["matchid"] = json!("12345678");
        p["player"]["team_name"] = json!("radiant");
        let vanilla = s.append(&p, 5000).unwrap();
        assert_ne!(vanilla, id);
        assert_eq!(
            s.list()
                .unwrap()
                .iter()
                .find(|r| r.id == vanilla)
                .unwrap()
                .mode,
            "Turbo"
        );
    }

    #[test]
    fn inspect_existing_local_archive_if_requested() {
        let Ok(path) = std::env::var("CHC_INSPECT_ARCHIVE") else {
            return;
        };
        let s = crate::store::Store::read_only(std::path::Path::new(&path)).unwrap();
        let mut q = s
            .connection()
            .prepare("SELECT mode,COUNT(*) FROM matches GROUP BY mode ORDER BY mode")
            .unwrap();
        let rows = q
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .unwrap();
        for row in rows {
            let (mode, count) = row.unwrap();
            println!("Archive mode {mode}: {count}");
        }
        let count:i64=s.connection().query_row("SELECT COUNT(*) FROM matches m WHERE EXISTS (SELECT 1 FROM gsi_packets_read p WHERE p.match_id=m.id AND (lower(json_extract(p.raw_json,'$.map.customgamename')) IN ('custom_hero_clash','2141071809') OR lower(json_extract(p.raw_json,'$.map.name'))='custom_hero_clash'))",[],|r|r.get(0)).unwrap();
        println!("Recorded CHC matches: {count}");
    }

    #[test]
    fn duo_partner_is_explicit_and_never_enemy_or_identity() {
        let mut p = packet();
        p["map"]["team_size"] = json!(2);
        p["teammates"] = json!({"a":{"steamid":"76561197960265730","team_name":"custom1","hero":{"name":"npc_dota_hero_lina","health":100}},"b":{"steamid":"76561197960265731","team_name":"custom2","hero":{"name":"npc_dota_hero_axe"}}});
        let d = display_packet(&p);
        assert_eq!(d["chc_partner"]["hero"]["name"], "npc_dota_hero_lina");
        assert!(!d.to_string().contains("76561197960265730"));
        p["map"]["team_size"] = json!(1);
        assert!(display_packet(&p)["chc_partner"].is_null());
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
