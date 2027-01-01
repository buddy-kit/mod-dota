//! Export a single frozen recording from a read-only WAL transaction.
use crate::{model::ReviewCursor, store::Store, team_state::TeamFrame};
use anyhow::{Context, Result, ensure};
use dk2b_report_types::{ChatTurn, Cursor, Packet, PeerObservation, Plan, Report, Summary};
use rusqlite::{Connection, params};
use serde_json::{Value, json, value::RawValue};
use std::{collections::HashMap, path::Path};

pub(crate) fn export(
    path: &Path,
    match_id: i64,
    cursor: ReviewCursor,
    id: &str,
    comment: &str,
    include_chat: bool,
) -> Result<Report> {
    export_cancellable(
        path,
        match_id,
        cursor,
        id,
        comment,
        include_chat,
        &|| Ok(()),
    )
}

/// Diagnostic report export checks the cancellation flag between raw packets.
pub(crate) fn export_cancellable(
    path: &Path,
    match_id: i64,
    cursor: ReviewCursor,
    id: &str,
    comment: &str,
    include_chat: bool,
    check: &dyn Fn() -> Result<()>,
) -> Result<Report> {
    export_impl(
        path,
        match_id,
        cursor,
        id,
        comment,
        include_chat,
        false,
        None,
        check,
    )
}

/// Buddy friend shares contain one selected game's recording, not a diagnostic
/// report's private AI conversation, notes, recommendations or identity data.
#[cfg(test)]
pub(crate) fn export_for_share(path: &Path, match_id: i64, cursor: ReviewCursor) -> Result<Report> {
    Ok(export_for_share_with_preview(path, match_id, cursor, None)?.0)
}

/// The exact same frozen WAL view supplies both the full sanitized report and
/// the lightweight preview, avoiding another parse of every enriched packet.
pub(crate) fn export_for_share_with_preview(
    path: &Path,
    match_id: i64,
    cursor: ReviewCursor,
    progress: Option<(&std::sync::atomic::AtomicU8, usize)>,
) -> Result<(
    Report,
    Vec<buddy_plugin_api::share::Series>,
    Option<crate::shared_match::PreviewInventory>,
    u64,
    Vec<(i64, String)>,
    Option<dota_review::report::ReviewIndex>,
)> {
    let mut metrics = ShareMetrics {
        progress,
        ..Default::default()
    };
    let report = export_impl(
        path,
        match_id,
        cursor,
        &uuid::Uuid::new_v4().to_string(),
        "",
        false,
        true,
        Some(&mut metrics),
        &|| Ok(()),
    )?;
    let (series, inventory) = metrics.preview.finish_with_inventory();
    Ok((
        report,
        series,
        inventory,
        metrics.source_bytes,
        metrics.frames,
        metrics.index,
    ))
}

#[derive(Default)]
struct ShareMetrics<'a> {
    progress: Option<(&'a std::sync::atomic::AtomicU8, usize)>,
    preview: crate::shared_match::PreviewSeries,
    source_bytes: u64,
    frames: Vec<(i64, String)>,
    index: Option<dota_review::report::ReviewIndex>,
}

fn export_impl(
    path: &Path,
    match_id: i64,
    cursor: ReviewCursor,
    id: &str,
    comment: &str,
    include_chat: bool,
    share_only: bool,
    mut metrics: Option<&mut ShareMetrics<'_>>,
    check: &dyn Fn() -> Result<()>,
) -> Result<Report> {
    check()?;
    let comment = comment.trim();
    ensure!(
        comment.len() <= dk2b_report_types::MAX_COMMENT_BYTES,
        "Invalid report comment"
    );
    uuid::Uuid::parse_str(id).context("Invalid report ID")?;
    ensure!(
        cursor.requested_clock.is_none_or(f64::is_finite),
        "Invalid report clock"
    );

    let reader = Store::read_only(path)?;
    let db = reader.connection().unchecked_transaction()?;
    let valid: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM gsi_packets WHERE match_id=?1 AND id=?2)",
        params![match_id, cursor.packet_id],
        |r| r.get(0),
    )?;
    ensure!(
        valid,
        "Selected snapshot does not belong to the reported match"
    );
    let summary = db.query_row(
        "SELECT dota_match_id,hero,mode,result,first_seen,last_seen FROM matches WHERE id=?1",
        [match_id],
        |r| {
            Ok(Summary {
                dota_match_id: r.get(0)?,
                hero: r.get(1)?,
                mode: r.get(2)?,
                result: r.get(3)?,
                first_seen: r.get(4)?,
                last_seen: r.get(5)?,
            })
        },
    )?;
    if let Some(metrics) = metrics.as_deref_mut() {
        metrics.source_bytes = crate::store::blocks::recording_bytes(&db, match_id)?;
    }
    let mut combat = crate::kill_events::history(&db, match_id)?;
    if let Some((p, _)) = metrics.as_ref().and_then(|m| m.progress) {
        p.fetch_max(4, std::sync::atomic::Ordering::Relaxed);
    }
    let offline = crate::store::offline_replay::ExportReplay::load(&db, match_id)?;
    if let Some((p, _)) = metrics.as_ref().and_then(|m| m.progress) {
        p.fetch_max(9, std::sync::atomic::Ordering::Relaxed);
    }
    check()?;
    if let Some(replay) = offline.as_ref() {
        replay.combat(&mut combat);
    }
    // Nicknames only: never serialize contact endpoint IDs into the draft strip.
    let party_names: [Option<String>; 10] =
        std::array::from_fn(|i| match combat.party_slots[i].as_ref()? {
            crate::model::ArchivedParticipant::Local => Some(String::new()),
            crate::model::ArchivedParticipant::Peer { nickname, .. } => Some(if share_only {
                format!("Participant {}", i + 1)
            } else {
                nickname.clone()
            }),
        });
    let hero = summary.hero.clone();
    let mut report = Report {
        game_id: dk2b_report_types::DOTA_GAME_ID.into(),
        version: dk2b_report_types::VERSION,
        id: id.to_owned(),
        agent_version: env!("CARGO_PKG_VERSION").to_owned(),
        nickname: String::new(),
        comment: comment.to_owned(),
        created_ms: crate::model::now_ms(),
        summary,
        reference: crate::game_reference::read(&db, match_id)?
            .map(|b| serde_json::to_value(b))
            .transpose()?,
        cursor: Cursor {
            packet_id: cursor.packet_id,
            requested_clock: cursor.requested_clock,
        },
        packets: packets(
            &db,
            match_id,
            &hero,
            if share_only { None } else { offline.as_ref() },
            share_only,
            metrics.as_deref_mut(),
            check,
        )?,
        plans: if share_only {
            Vec::new()
        } else {
            plans(&db, match_id)?
        },
        teammates: teammates(&db, match_id)?,
        chat: include_chat.then(|| chat(&db, match_id)).transpose()?,
        timeline: json!({
            "offline_stats": offline.as_ref().and_then(|o|o.stats()),
            "offline_chat": if include_chat {offline.as_ref().and_then(|o|o.chat())} else {None},
            "offline_tracks":offline.as_ref().map(|o|o.tracks()),
            "notes": if share_only {Vec::new()} else {crate::dev_notes::notes(&db, match_id)?},
            "heroes": combat.heroes,
            "party_names": party_names,
            "final_stats": combat.final_stats,
            "events": crate::kill_events::local_marks(&db, match_id)?,
            "kills": combat.kills,
            "tavern": crate::tavern::intervals(&db, match_id)?,
            "sessions": sessions(&db, match_id)?,
        }),
    };
    check()?;
    if let Some(m) = metrics {
        m.index = if let Some(replay) = offline {
            let index = replay.review();
            m.frames = replay.shared_frames()?;
            Some(index)
        } else {
            crate::store::blocks::ReviewCache::default().get(&db, match_id)?
        };
        if let Some(index) = &mut m.index {
            index.recommendations = Default::default();
        }
    }
    db.commit()?;
    if share_only {
        // GSI and replay frames are independently scrubbed; the rest of the
        // report needs the same recursive privacy filtering.
        for peer in &mut report.teammates {
            scrub_share_value(&mut peer.state);
            peer.nickname = peer.peer.replace("peer-", "Participant ");
        }
        scrub_share_value(&mut report.timeline);
        if let Some(reference) = &mut report.reference {
            scrub_share_value(reference);
        }
    }
    report.validate().map_err(anyhow::Error::msg)?;
    Ok(report)
}

pub(crate) fn scrub_share_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|key, _| {
                let normalized;
                let normalized = if key
                    .bytes()
                    .any(|b| b.is_ascii_uppercase() || matches!(b, b'_' | b'-'))
                {
                    normalized = key.to_ascii_lowercase().replace(['_', '-'], "");
                    normalized.as_str()
                } else {
                    key.as_str()
                };
                !matches!(
                    normalized,
                    "auth"
                        | "token"
                        | "password"
                        | "apikey"
                        | "accesstoken"
                        | "refreshtoken"
                        | "sessiontoken"
                        | "authorization"
                        | "privatekey"
                        | "secretkey"
                        | "secret"
                        | "steamid"
                        | "steamid64"
                        | "accountid"
                        | "endpointid"
                        | "deviceid"
                        | "devicename"
                        | "accountname"
                        | "chat"
                        | "chatlog"
                        | "gamechat"
                        | "aichat"
                        | "chatmessages"
                )
            });
            // Some GSI versions use a numeric Steam64 as an object key. Keep
            // the observed player's fields but replace the account identifier
            // with a local, deterministic match-observation label.
            let private_keys: Vec<_> = map
                .keys()
                .filter(|key| {
                    key.len() == 17
                        && key.starts_with("7656119")
                        && key.bytes().all(|b| b.is_ascii_digit())
                })
                .cloned()
                .collect();
            let mut alias = 0usize;
            for key in private_keys {
                if let Some(value) = map.remove(&key) {
                    loop {
                        alias += 1;
                        let label = format!("participant_{alias}");
                        if !map.contains_key(&label) {
                            map.insert(label, value);
                            break;
                        }
                    }
                }
            }
            for v in map.values_mut() {
                scrub_share_value(v);
            }
        }
        Value::Array(values) => {
            for v in values {
                scrub_share_value(v);
            }
        }
        _ => {}
    }
}

struct PacketInput {
    id: i64,
    session_id: i64,
    received_ms: i64,
    clock: Option<f64>,
    raw: String,
}

fn share_packet(
    input: PacketInput,
    offline: Option<&crate::store::offline_replay::ExportReplay>,
    hero: &str,
) -> Result<(Packet, Value)> {
    let mut data = serde_json::from_str::<Value>(&input.raw)?;
    if let Some(replay) = offline {
        replay.enrich(&mut data, input.clock, hero);
    }
    scrub_share_value(&mut data);
    // Only the two small fields needed for the preview cross the worker boundary.
    let preview = serde_json::json!({"player": &data["player"], "items": &data["items"]});
    let raw = serde_json::value::to_raw_value(&data)?;
    Ok((
        Packet {
            id: input.id,
            session_id: input.session_id,
            received_ms: input.received_ms,
            clock: input.clock,
            raw,
        },
        preview,
    ))
}

fn process_share_batch(
    batch: Vec<PacketInput>,
    offline: Option<&crate::store::offline_replay::ExportReplay>,
    hero: &str,
    workers: usize,
) -> Result<Vec<(Packet, Value)>> {
    if batch.len() < 32 || workers <= 1 {
        return batch
            .into_iter()
            .map(|p| share_packet(p, offline, hero))
            .collect();
    }
    let chunk_size = batch.len().div_ceil(workers);
    let mut input = batch.into_iter();
    std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        loop {
            let chunk: Vec<_> = input.by_ref().take(chunk_size).collect();
            if chunk.is_empty() {
                break;
            }
            jobs.push(scope.spawn(move || {
                chunk
                    .into_iter()
                    .map(|p| share_packet(p, offline, hero))
                    .collect::<Result<Vec<_>>>()
            }));
        }
        let mut out = Vec::new();
        // Preserve the original packet ordering and preview observation order.
        for job in jobs {
            out.extend(
                job.join()
                    .map_err(|_| anyhow::anyhow!("Share worker stopped"))??,
            );
        }
        Ok(out)
    })
}

fn packets(
    db: &Connection,
    id: i64,
    hero: &str,
    offline: Option<&crate::store::offline_replay::ExportReplay>,
    share_only: bool,
    mut metrics: Option<&mut ShareMetrics<'_>>,
    check: &dyn Fn() -> Result<()>,
) -> Result<Vec<Packet>> {
    let query = if share_only {
        "SELECT id,session_id,received_at,game_clock,raw_json FROM gsi_packets_read WHERE match_id=?1 ORDER BY id"
    } else {
        "SELECT id,session_id,received_at,game_clock,
         json_remove(raw_json,'$.auth','$.previously.auth','$.added.auth','$.removed.auth')
         FROM gsi_packets_read WHERE match_id=?1 ORDER BY id"
    };
    let mut q = db.prepare(query)?;
    let mut rows = q.query([id])?;
    let mut packets = Vec::new();
    if share_only {
        let workers = std::thread::available_parallelism()
            .map_or(2, |n| n.get())
            .clamp(1, 6);
        loop {
            check()?;
            let mut batch = Vec::with_capacity(192);
            let mut bytes = 0usize;
            while batch.len() < 192 && bytes < 16 * 1024 * 1024 {
                let Some(row) = rows.next()? else {
                    break;
                };
                let input = PacketInput {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    received_ms: row.get(2)?,
                    clock: row.get(3)?,
                    raw: row.get(4)?,
                };
                bytes = bytes.saturating_add(input.raw.len());
                batch.push(input);
            }
            if batch.is_empty() {
                break;
            }
            for (packet, preview) in process_share_batch(batch, offline, hero, workers)? {
                if let Some(m) = metrics.as_deref_mut() {
                    m.preview.observe(packet.clock, &preview);
                }
                packets.push(packet);
            }
            if let Some((p, total)) = metrics.as_ref().and_then(|m| m.progress) {
                let pct = (packets.len().saturating_mul(53) / total.max(1)).min(53) as u8;
                p.fetch_max(9 + pct, std::sync::atomic::Ordering::Relaxed);
            }
        }
        if let Some((p, _)) = metrics.as_ref().and_then(|m| m.progress) {
            p.fetch_max(63, std::sync::atomic::Ordering::Relaxed);
        }
        return Ok(packets);
    }
    while let Some(row) = rows.next()? {
        check()?;
        let clock = row.get(3)?;
        let mut raw: String = row.get(4)?;
        if let Some(replay) = offline {
            let mut data = serde_json::from_str(&raw)?;
            replay.enrich(&mut data, clock, hero);
            raw = serde_json::to_string(&data)?;
        }
        packets.push(Packet {
            id: row.get(0)?,
            session_id: row.get(1)?,
            received_ms: row.get(2)?,
            clock,
            raw: RawValue::from_string(raw)?,
        });
    }
    Ok(packets)
}
fn sessions(db: &Connection, id: i64) -> Result<Vec<Value>> {
    let mut q = db.prepare("SELECT id,started_at,ended_at,close_reason FROM capture_sessions WHERE match_id=?1 ORDER BY id")?;
    Ok(q.query_map([id], |r| {
        Ok(json!({
            "id": r.get::<_, i64>(0)?, "started_at": r.get::<_, i64>(1)?,
            "ended_at": r.get::<_, Option<i64>>(2)?, "close_reason": r.get::<_, Option<String>>(3)?
        }))
    })?
    .collect::<rusqlite::Result<_>>()?)
}

fn plans(db: &Connection, id: i64) -> Result<Vec<Plan>> {
    let mut q = db.prepare(
        "SELECT packet_id,game_clock,applied_ms,plan FROM recorded_overlay_plans
        WHERE match_id=?1 ORDER BY packet_id,id",
    )?;
    let mut rows = q.query([id])?;
    let mut plans = Vec::new();
    while let Some(row) = rows.next()? {
        let plan: Option<String> = row.get(3)?;
        let plan = plan
            .map(|s| -> Result<Value> {
                let mut plan: Value = serde_json::from_str(&s)?;
                // Provider diagnostics can contain a private URL or CLI path.
                if !plan["error"].is_null() {
                    plan["error"] = json!("Recommendation generation failed");
                }
                Ok(plan)
            })
            .transpose()?;
        plans.push(Plan {
            packet_id: row.get(0)?,
            clock: row.get(1)?,
            applied_ms: row.get(2)?,
            plan,
        });
    }
    Ok(plans)
}

fn teammates(db: &Connection, id: i64) -> Result<Vec<PeerObservation>> {
    let mut q = db.prepare(
        "SELECT endpoint_id,nickname,clock,observed_clock,received_ms,stale,checkpoint,body
        FROM teammate_changes WHERE match_id=?1 ORDER BY id",
    )?;
    let mut rows = q.query([id])?;
    let mut frames = HashMap::<String, TeamFrame>::new();
    let mut aliases = HashMap::new();
    let mut observations = Vec::new();
    while let Some(row) = rows.next()? {
        let endpoint: String = row.get(0)?;
        let checkpoint: Option<i64> = row.get(6)?;
        let body = row.get_ref(7)?.as_str()?;
        let frame = if checkpoint.is_none() {
            let frame: TeamFrame = serde_json::from_str(body)?;
            frames.entry(endpoint).insert_entry(frame).into_mut()
        } else {
            let frame = frames
                .get_mut(&endpoint)
                .context("Missing teammate checkpoint")?;
            crate::team_state::merge(&mut frame.state, &serde_json::from_str(body)?);
            frame
        };
        let n = aliases.len() + 1;
        let alias = aliases
            .entry(frame.account_id.clone())
            .or_insert_with(|| format!("peer-{n}"));
        observations.push(PeerObservation {
            peer: alias.clone(),
            nickname: row.get(1)?,
            clock: row.get(2)?,
            observed_clock: row.get(3)?,
            received_ms: row.get(4)?,
            stale: row.get(5)?,
            state: frame.state.clone(),
        });
    }
    Ok(observations)
}

fn chat(db: &Connection, id: i64) -> Result<Vec<ChatTurn>> {
    // Older archives may predate AI. Never initialize AiDb from an exporter:
    // its startup recovery marks active generations as interrupted.
    let available = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='ai_requests' AND type='table')",
        [],
        |r| r.get::<_, bool>(0),
    )?;
    if !available {
        return Ok(Vec::new());
    }
    let mut q = db.prepare("SELECT question,answer,status,anchor_packet_id,coalesce(requested_clock,anchor_clock),created_at
        FROM ai_requests WHERE match_id=?1 ORDER BY created_at,rowid")?;
    Ok(q.query_map([id], |r| {
        Ok(ChatTurn {
            question: r.get(0)?,
            answer: r.get(1)?,
            status: r.get(2)?,
            packet_id: r.get(3)?,
            clock: r.get(4)?,
            created_ms: r.get(5)?,
        })
    })?
    .collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ai_db::AiDb,
        model::OverlayPlan,
        replay,
        team_state::{self, TeamMember},
    };

    fn packet(match_id: &str, hero: &str, clock: i64, gold: i64) -> Value {
        json!({"auth":{"token":"never-export-this-token"},"removed":{"auth":{"token":"never-export-this-token"}},
            "previously":{"auth":{"token":"never-export-this-token"}},
            "map":{"matchid":match_id,"clock_time":clock,"name":"start","game_state":"DOTA_GAMERULES_STATE_GAME_IN_PROGRESS"},
            "hero":{"name":hero,"alive":true,"level":7},
            "player":{"steamid":"100","team_name":"radiant","gold":gold}})
    }

    #[test]
    fn parallel_share_packets_equal_serial_and_preserve_order() -> Result<()> {
        let make = || {
            (1..=192)
                .map(|id| PacketInput {
                    id,
                    session_id: 1,
                    received_ms: id * 250,
                    clock: Some(id as f64 / 4.),
                    raw: serde_json::json!({"auth":{"token":"secret"},
                "player":{"steamid":"private-id","gpm":350+id},
                "hero":{"name":"sniper"},"items":{"slot0":{"name":"item_boots"}}})
                    .to_string(),
                })
                .collect::<Vec<_>>()
        };
        let single = process_share_batch(make(), None, "sniper", 1)?;
        let parallel = process_share_batch(make(), None, "sniper", 6)?;
        assert_eq!(single.len(), parallel.len());
        for ((a, ap), (b, bp)) in single.iter().zip(&parallel) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.raw.get(), b.raw.get());
            assert_eq!(ap, bp);
            assert!(!b.raw.get().contains("secret"));
            assert!(!b.raw.get().contains("private-id"));
        }
        Ok(())
    }
    #[test]
    fn freezes_exact_packet_with_future_history_and_only_consented_match_chat() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("matches.sqlite3");
        let mut store = Store::open(&path)?;
        AiDb::new(path.clone())?;
        let match_id = store.append(&packet("42", "sniper", 77, 990), 1000)?;
        let anchor = store.detail(match_id)?.packet_id;
        let mut reference = dk2b_dota_assets::reference::Bundle {
            items: json!({"gungir":{"cost":4650}}),
            abilities: json!({}),
            ..Default::default()
        };
        reference.seal();
        crate::game_reference::save(store.connection(), match_id, &reference)?;
        let recorded = OverlayPlan {
            hero: "sniper".into(),
            selected_intent: "attack".into(),
            ..Default::default()
        };
        replay::record_visible(store.connection(), match_id, Some(&recorded))?;
        store.append(&packet("42", "sniper", 77, 1100), 2000)?;
        replay::record_visible(store.connection(), match_id, None)?;
        store.append(&packet("42", "sniper", 80, 1200), 5000)?;
        let other = store.append(&packet("43", "lion", 88, 9), 6000)?;
        let other_packet = store.detail(other)?.packet_id;
        for (id, packet_id, question) in [
            (match_id, anchor, "Why Dragon Lance?"),
            (other, other_packet, "private other question"),
        ] {
            store.connection().execute("INSERT INTO ai_requests(id,match_id,question,answer,status,created_at,updated_at,anchor_packet_id,model)
                VALUES(?1,?2,?3,'Positioning','completed',2000,2001,?4,'private-model-path')",
                params![question, id, question, packet_id])?;
        }

        let mut ally = packet("42", "enigma", 75, 850);
        ally["player"]["steamid"] = json!("200");
        for (k, mana) in [200, 300].into_iter().enumerate() {
            ally["hero"]["mana"] = json!(mana);
            ally["map"]["clock_time"] = json!(75 + k);
            let member = TeamMember {
                proximity_trend: None,
                endpoint_id: "private-peer-address".into(),
                nickname: "Teammate".into(),
                frame: TeamFrame::from_gsi(&ally).unwrap(),
                stale: false,
            };
            team_state::record(store.connection(), match_id, &member, 700 + k as i64)?;
        }
        let cursor = ReviewCursor {
            packet_id: anchor,
            requested_clock: Some(77.5),
        };
        let report_id = uuid::Uuid::new_v4().to_string();
        let report = export(&path, match_id, cursor, &report_id, " Bad purchase ", true)?;
        let bytes = serde_json::to_string(&report)?;
        for secret in [
            "never-export-this-token",
            "private-peer-address",
            "private other question",
            "private-model-path",
        ] {
            assert!(!bytes.contains(secret), "{secret}");
        }
        let decoded: Report = serde_json::from_str(&bytes)?;
        assert_eq!(
            decoded.reference.as_ref().unwrap()["digest"],
            reference.digest
        );
        decoded.validate().map_err(anyhow::Error::msg)?;
        assert_eq!(decoded.comment, "Bad purchase");
        assert_eq!(decoded.cursor.requested_clock, Some(77.5));
        assert_eq!(decoded.packets.len(), 3);
        assert_eq!(decoded.selected().unwrap().state()?["player"]["gold"], 990);
        assert_eq!(decoded.packets[1].clock, Some(77.));
        assert_eq!(decoded.packets[2].clock, Some(80.));
        assert_eq!(
            decoded.plan_at(anchor, Some(77.5)).unwrap()["selected_intent"],
            "attack"
        );
        assert!(decoded.plan_at(decoded.packets[2].id, Some(80.)).is_none());
        assert_eq!(decoded.chat.as_ref().unwrap().len(), 1);
        assert_eq!(
            decoded.chat.as_ref().unwrap()[0].question,
            "Why Dragon Lance?"
        );
        assert_eq!(decoded.teammates.len(), 2);
        assert_eq!(decoded.teammates[0].peer, decoded.teammates[1].peer);
        assert_eq!(decoded.teammates[0].state["hero"]["mana"], 200);
        assert_eq!(decoded.teammates[1].state["hero"]["mana"], 300);
        assert_eq!(decoded.teammates[1].state["player"]["gold"], 850);
        assert_eq!(decoded.timeline["sessions"].as_array().unwrap().len(), 1);
        assert!(
            export(&path, match_id, cursor, &report_id, "No chat", false)?
                .chat
                .is_none()
        );
        assert!(export(&path, other, cursor, &report_id, "Mismatched match", true).is_err());
        let shared = export_for_share(&path, match_id, cursor)?;
        assert_eq!(shared.summary.dota_match_id, "42");
        assert_eq!(shared.packets.len(), 3);
        assert!(shared.plans.is_empty() && shared.chat.is_none());
        assert!(
            shared.timeline["notes"]
                .as_array()
                .is_some_and(Vec::is_empty)
        );
        let encoded = serde_json::to_string(&shared)?;
        for forbidden in [
            "never-export-this-token",
            "private-peer-address",
            "private other question",
            "Why Dragon Lance?",
            "Teammate",
            "steamid",
            "private-model-path",
        ] {
            assert!(!encoded.contains(forbidden), "Share contains {forbidden}");
        }
        assert!(export_for_share(&path, other, cursor).is_err());
        Ok(())
    }
}
