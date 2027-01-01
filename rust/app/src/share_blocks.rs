//! Dota v2. A bounded gzip directory followed by independent BRB1 frames.
//! Only the directory, selected packet block and nearest replay block are decoded on open.
use super::*;
use buddy_report_blocks as codec;
use dota_review::report::ReviewIndex;
use serde::{Deserialize, Serialize};
const MAGIC: &[u8; 4] = b"DM02";
const HEADER_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Entry {
    first: usize,
    count: usize,
    len: usize,
}
#[derive(Default)]
pub(super) struct Stream {
    entries: Vec<Entry>,
    bytes: Vec<u8>,
    cached: Option<(usize, Vec<String>)>,
}
impl Stream {
    fn load(entries: Vec<Entry>, bytes: &mut &[u8], expected: usize) -> Result<Self> {
        let (mut count, mut size) = (0, 0);
        for e in &entries {
            ensure!(
                e.first == count
                    && (1..=codec::MAX_PACKETS).contains(&e.count)
                    && e.len > 0
                    && e.len <= bytes.len() - size,
                "Bad block directory"
            );
            count += e.count;
            size += e.len;
        }
        ensure!(count == expected, "Incomplete block directory");
        let (head, rest) = bytes.split_at(size);
        *bytes = rest;
        Ok(Self {
            entries,
            bytes: head.to_vec(),
            cached: None,
        })
    }
    fn build(raw: &[&str]) -> Result<Self> {
        let mut out = Self::default();
        let mut batches = vec![];
        let mut start = 0;
        while start < raw.len() {
            let mut end = start;
            let mut size = 0;
            while end < raw.len() && end - start < codec::MAX_PACKETS && size < codec::TARGET_BYTES
            {
                ensure!(raw[end].len() <= MAX_PACKET_BYTES, "Packet too large");
                size += raw[end].len();
                end += 1;
            }
            batches.push((start, &raw[start..end]));
            start = end;
        }
        for group in batches.chunks(6) {
            std::thread::scope(|s| -> Result<()> {
                let jobs = group
                    .iter()
                    .map(|&(first, rows)| {
                        (
                            first,
                            rows.len(),
                            s.spawn(move || codec::encode(rows.iter().copied())),
                        )
                    })
                    .collect::<Vec<_>>();
                for (first, count, job) in jobs {
                    let buf = job
                        .join()
                        .map_err(|_| anyhow::anyhow!("Block worker stopped"))??;
                    out.entries.push(Entry {
                        first,
                        count,
                        len: buf.len(),
                    });
                    out.bytes.extend(buf);
                }
                Ok(())
            })?;
        }
        Ok(out)
    }
    fn at(&mut self, pos: usize) -> Result<Value> {
        let n = self
            .entries
            .partition_point(|e| e.first <= pos)
            .checked_sub(1)
            .context("Missing block")?;
        let e = &self.entries[n];
        if self.cached.as_ref().map(|c| c.0) != Some(n) {
            let offset: usize = self.entries[..n].iter().map(|x| x.len).sum();
            let rows = codec::decode(&self.bytes[offset..offset + e.len])?;
            ensure!(
                rows.len() == e.count && rows.iter().all(|s| s.len() <= MAX_PACKET_BYTES),
                "Invalid block"
            );
            self.cached = Some((n, rows));
        }
        let value: Value = serde_json::from_str(
            self.cached
                .as_ref()
                .unwrap()
                .1
                .get(pos - e.first)
                .context("Bad packet slot")?,
        )?;
        ensure!(value.is_object(), "Invalid snapshot");
        Ok(value)
    }
}
pub(super) struct Blocks {
    gsi: Stream,
    replay: Stream,
    clocks: Vec<i64>,
    pub index: Option<ReviewIndex>,
}
impl Blocks {
    #[cfg(test)]
    pub fn sizes(&self) -> (usize, usize) {
        (self.gsi.bytes.len(), self.replay.bytes.len())
    }
    pub fn state(&mut self, pos: usize, time: Option<f64>, hero: &str) -> Result<Value> {
        let mut raw = self.gsi.at(pos)?;
        if let Some(t) = time
            && let Some(n) = self
                .clocks
                .partition_point(|&c| c as f64 <= t)
                .checked_sub(1)
            && t - self.clocks[n] as f64 <= 3.
        {
            let overlay = self.replay.at(n)?;
            crate::store::offline_replay::apply_shared(&mut raw, overlay, hero);
        }
        Ok(raw)
    }
}
pub(super) fn encode(
    mut report: Report,
    frames: Vec<(i64, String)>,
    index: Option<ReviewIndex>,
) -> Result<Vec<u8>> {
    let gsi = Stream::build(
        &report
            .packets
            .iter()
            .map(|p| p.raw.get())
            .collect::<Vec<_>>(),
    )?;
    let replay = Stream::build(&frames.iter().map(|f| f.1.as_str()).collect::<Vec<_>>())?;
    let clocks = frames.iter().map(|f| f.0).collect::<Vec<_>>();
    for p in &mut report.packets {
        p.raw = serde_json::value::RawValue::from_string("{}".into())?;
    }
    let header = serde_json::to_vec(&(report, index, clocks, gsi.entries, replay.entries))?;
    ensure!(
        header.len() as u64 <= HEADER_LIMIT,
        "Oversized match directory"
    );
    let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    writer.write_all(&header)?;
    let header = writer.finish()?;
    let mut out = MAGIC.to_vec();
    out.extend((header.len() as u32).to_le_bytes());
    out.extend(header);
    out.extend(gsi.bytes);
    out.extend(replay.bytes);
    ensure!(
        out.len() <= dk2b_report_wire::MAX_COMPRESSED,
        "Archive too large"
    );
    Ok(out)
}
pub(super) fn decode(bytes: &[u8]) -> Result<(Report, Option<Blocks>)> {
    if !bytes.starts_with(MAGIC) {
        return Ok((dk2b_report_wire::decode(bytes)?, None));
    }
    let len = u32::from_le_bytes(bytes.get(4..8).context("Missing length")?.try_into()?) as usize;
    let mut header = Vec::new();
    flate2::read::GzDecoder::new(bytes.get(8..8 + len).context("Truncated header")?)
        .take(HEADER_LIMIT + 1)
        .read_to_end(&mut header)?;
    ensure!(header.len() as u64 <= HEADER_LIMIT, "Oversized directory");
    let (report, index, clocks, gsi, replay): (
        Report,
        Option<ReviewIndex>,
        Vec<i64>,
        Vec<Entry>,
        Vec<Entry>,
    ) = serde_json::from_slice(&header)?;
    report.validate().map_err(anyhow::Error::msg)?;
    bounded(&report)?;
    ensure!(
        clocks.len() <= MAX_PACKETS && clocks.is_sorted(),
        "Invalid replay order"
    );
    let mut tail = &bytes[8 + len..];
    let gsi = Stream::load(gsi, &mut tail, report.packets.len())?;
    let replay = Stream::load(replay, &mut tail, clocks.len())?;
    ensure!(tail.is_empty(), "Trailing blocks");
    Ok((
        report,
        Some(Blocks {
            gsi,
            replay,
            clocks,
            index,
        }),
    ))
}
