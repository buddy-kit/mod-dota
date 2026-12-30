//! Cheap, cached estimate of the actual GZIP export, not on-disk zstd bytes.
//! Only a few contiguous recorded packet windows are sampled on a cache miss.
//! A completed archive supplies a real measured byte count for later display.
use anyhow::Result;
use dk2b_report_types::Packet;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use std::{io::Read, path::{Path, PathBuf}, sync::mpsc};
use crate::model::MatchSummary;

const WINDOW: i64 = 24;
const MAX_SAMPLE_RAW: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Revision {
    id: i64,
    match_key: String,
    packets: i64,
    last_seen: i64,
    replay_stamp: Option<(i64,i64,String)>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Measured {
    bytes: u64,
    measured_ms: i64,
}

#[derive(Default)]
pub(super) struct Cache {
    value: Option<(Revision, u64, Option<Measured>, bool)>,
    pending: Option<(Revision, mpsc::Receiver<Option<u64>>)>,

}

fn measurement_path(db: &Path, id: i64) -> Option<PathBuf> {
    if id <= 0 { return None; }
    Some(db.parent()?.join("report-sizes-v1").join(format!("{id}.json")))
}

pub(crate) fn record(db: &Path, id: i64, bytes: usize) -> Result<()> {
    let Some(path) = measurement_path(db, id) else { return Ok(()) };
    if bytes == 0 || bytes > dk2b_report_wire::MAX_COMPRESSED { return Ok(()) }
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut file, &Measured {
        bytes: bytes as u64, measured_ms: crate::model::now_ms(),
    })?;
    file.persist(path)?;
    Ok(())
}

fn measured_file(db: &Path, id: i64, first_seen: i64) -> Option<Measured> {
    let path = measurement_path(db, id)?;
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(512).read_to_end(&mut bytes).ok()?;
    let measured: Measured = serde_json::from_slice(&bytes).ok()?;
    (measured.bytes > 0 && measured.bytes <= dk2b_report_wire::MAX_COMPRESSED as u64
        && measured.measured_ms >= first_seen).then_some(measured)
}

/// Older prepared reports already retain exact compressed bytes. Query byte
/// length only, never load the archive or any comment/chat, and never mutate
/// the old outbox just to populate the size badge.
fn old_outbox(db: &Path, id: i64, first_seen: i64) -> Option<Measured> {
    let path = db.parent()?.join("report-outbox.sqlite3");
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    conn.busy_timeout(std::time::Duration::from_millis(100)).ok()?;
    conn.query_row(
        "SELECT length(payload),updated_ms FROM outgoing
         WHERE payload IS NOT NULL AND updated_ms>=?2 AND json_extract(draft,'$.match_id')=?1
         ORDER BY updated_ms DESC LIMIT 1",
        params![id,first_seen],
        |r| Ok(Measured { bytes: r.get(0)?, measured_ms:r.get(1)? }),
    ).optional().ok().flatten().filter(|m| m.bytes>0 && m.bytes <= dk2b_report_wire::MAX_COMPRESSED as u64)
}

fn extra_bytes(db: &Connection, id: i64, stored: u64) -> Result<(u64,u64,f64)> {
    let replay: (u64,i64,i64) = db.query_row(
        "SELECT COALESCE(SUM(octet_length(body)),0),COALESCE(SUM(last_clock-first_clock+1),0),
         COALESCE((SELECT count(*) FROM gsi_packets WHERE match_id=?1 AND game_clock BETWEEN
            (SELECT MIN(first_clock) FROM match_offline_replay_blocks WHERE match_id=?1)
            AND (SELECT MAX(last_clock)+3 FROM match_offline_replay_blocks WHERE match_id=?1)),0)
         FROM match_offline_replay_blocks WHERE match_id=?1",
        [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    )?;
    let local = super::blocks::stored_bytes(db,id)?;
    let meta = stored.saturating_sub(local).saturating_sub(replay.0);
    let density = if replay.1 > 0 { replay.2.max(0) as f64/replay.1 as f64 } else { 0. };
    Ok((meta,replay.0,density))
}

/// Immediate estimate uses compressed storage contribution and GSI/replay
/// observation density. It is refined asynchronously for completed matches.
fn aggregate(db: &Connection, row: &MatchSummary, stored: u64) -> Result<u64> {
    let (meta,replay,density)=extra_bytes(db,row.id,stored)?;
    let gsi=stored.saturating_sub(meta).saturating_sub(replay);
    let metadata=(meta as f64*0.30).round() as u64+1024;
    Ok(gsi.saturating_add((replay as f64*density*1.5) as u64).saturating_add(metadata))
}

fn estimate(db: &Connection, row: &MatchSummary, stored: u64) -> Result<u64> {
    let count = row.packets.max(1);
    let (meta,_,_) = extra_bytes(db,row.id,stored)?;
    let mut compressed = 0usize;
    let mut sampled = 0usize;
    // Three independent, contiguous windows preserve dictionary locality.
    // No full replay/frame traversal; each window is bounded by packet count
    // and raw GSI bytes. Sampling uses the same enrichment as report export.
    let offsets = if count <= WINDOW { vec![0] }
        else if count <= WINDOW*2 { vec![0,count-WINDOW] }
        else { vec![count/8,(count-WINDOW)/2,count-WINDOW] };
    for offset in offsets {
        let mut stmt=db.prepare(
            "SELECT id,session_id,received_at,game_clock,
             json_remove(raw_json,'$.auth','$.previously.auth','$.added.auth','$.removed.auth')
             FROM gsi_packets_read WHERE match_id=?1 ORDER BY id LIMIT ?2 OFFSET ?3"
        )?;
        let mut rows=stmt.query(params![row.id,WINDOW,offset])?;
        let mut packets=Vec::new();
        let mut states=Vec::new();
        let mut raw_bytes=0usize;
        while let Some(p)=rows.next()? {
            let raw:String=p.get(4)?;
            raw_bytes+=raw.len();
            if raw_bytes>MAX_SAMPLE_RAW {break;}
            let clock=p.get::<_,Option<f64>>(3)?;
            states.push((clock,serde_json::from_str::<Value>(&raw)?));
            packets.push((p.get::<_,i64>(0)?,p.get::<_,i64>(1)?,p.get::<_,i64>(2)?,clock));
        }
        if states.is_empty() {continue;}
        if super::offline_replay::enrich_size_sample(db,row.id,&row.hero,&mut states).is_err() {continue;}
        let packets:Vec<_>=packets.into_iter().zip(states).map(|((id,session_id,received_ms,clock),(_,raw))|
            Ok::<_,anyhow::Error>(Packet{id,session_id,received_ms,clock,raw:RawValue::from_string(serde_json::to_string(&raw)?)?})
        ).collect::<Result<_>>()?;
        let mut encoder=flate2::write::GzEncoder::new(Vec::new(),flate2::Compression::default());
        serde_json::to_writer(&mut encoder,&packets)?;
        compressed+=encoder.finish()?.len();
        sampled+=packets.len();
    }
    // Non-packet report metadata is already a separate stored aggregate.
    // It consists mostly of JSON timeline/index entries; estimate its GZIP
    // contribution modestly instead of treating its raw byte count as wire.
    let metadata=(meta as f64*0.30).round() as u64+1024;
    if sampled>0 {
        Ok((compressed as f64/sampled as f64*count as f64).round() as u64+metadata)
    } else {
        // No sample available (oversized/missing rows). Keep an explicitly
        // approximate aggregate including replay density, not stored bytes
        // masquerading as the transfer size.
        aggregate(db,row,stored)
    }
}

impl Cache {
    #[cfg(test)]
    pub(super) fn pending(&self) -> bool { self.pending.is_some() }

    pub(super) fn get(&mut self, db:&Connection,row:&MatchSummary,stored:u64)->(Option<u64>,Option<u64>) {
        // Repacking zstd blocks does not change wire contents. The packet
        // count and replay import stamp invalidate only on actual new data.
        let replay_stamp=db.query_row("SELECT version,modified_ms,status FROM match_offline_replay WHERE match_id=?1",
            [row.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().ok().flatten();
        let key=Revision{id:row.id,match_key:row.dota_match_id.clone(),packets:row.packets,last_seen:row.last_seen,replay_stamp};
        let path=db.path().map(Path::new);
        // First return a cheap aggregate and old measured archive size. Never
        // compress sample windows while holding the archive-reader/UI lock.
        if self.value.as_ref().is_none_or(|v|v.0!=key) {
            let fallback=path.and_then(|p|old_outbox(p,row.id,row.first_seen));
            let size=aggregate(db,row,stored).unwrap_or(0);
            self.value=Some((key.clone(),size,fallback,false));
        }
        if let Some((revision,rx))=&self.pending {
            match rx.try_recv() {
                Ok(result) => {
                    if let Some(value)=self.value.as_mut().filter(|v|&v.0==revision) {
                        if let Some(size)=result { value.1=size; }
                        value.3=true;
                    }
                    self.pending=None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    if let Some(value)=self.value.as_mut().filter(|v|&v.0==revision) { value.3=true; }
                    self.pending=None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        // Only one bounded worker per Store, even when the player rapidly
        // switches matches. A stale revision's result cannot replace the new
        // match's estimate. Live recordings keep their cheap aggregate.
        if self.pending.is_none()
            && self.value.as_ref().is_some_and(|v| !v.3)
            && super::blocks::closed(db,row.id).unwrap_or(false)
        {
            if let Some(path)=path.map(Path::to_owned) {
                let draft=row.clone();
                let (tx,rx)=mpsc::channel();
                if std::thread::Builder::new().name("report-size-sample".into()).spawn(move||{
                    let result=(||->Result<u64>{
                        let store=super::Store::read_only(&path)?;
                        let read=store.connection().unchecked_transaction()?;
                        let value=estimate(&read,&draft,stored)?;
                        read.commit()?;
                        Ok(value)
                    })().ok();
                    let _=tx.send(result);
                }).is_ok() {
                    self.pending=Some((key,rx));
                } else if let Some(value)=self.value.as_mut() { value.3=true; }
            }
        }
        let (_,estimate,old,_)=self.value.as_ref().unwrap();
        let file=path.and_then(|p|measured_file(p,row.id,row.first_seen));
        let last=file.into_iter().chain(*old).max_by_key(|m|m.measured_ms);
        ((*estimate>0).then_some(*estimate),last.map(|m|m.bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_outbox_length_is_recovered_without_touching_payload() -> Result<()> {
        let dir=tempfile::tempdir()?;
        let db=dir.path().join("matches.sqlite3");
        let outbox=Connection::open(dir.path().join("report-outbox.sqlite3"))?;
        outbox.execute_batch(r#"CREATE TABLE outgoing(draft TEXT,payload BLOB,updated_ms INTEGER);
            INSERT INTO outgoing VALUES('{"match_id":1}',zeroblob(480000),1000);
            INSERT INTO outgoing VALUES('{"match_id":2}',zeroblob(1),2000);"#)?;
        assert_eq!(old_outbox(&db,1,0).unwrap().bytes,480_000);
        assert_eq!(old_outbox(&db,2,0).unwrap().bytes,1);
        assert!(old_outbox(&db,1,1001).is_none());
        assert_eq!(outbox.query_row("SELECT length(payload) FROM outgoing WHERE updated_ms=1000",[],|r|r.get::<_,u64>(0))?,480_000);
        Ok(())
    }
}
