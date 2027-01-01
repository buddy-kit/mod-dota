//! Explicit single-match share: frozen read-only report export, then a local
//! SDK offer. Buddy, not Dota, chooses recipients and sends the recording.
use anyhow::{Context, Result, ensure};
use buddy_plugin_api::share::{self, Cell, Draft, Series};
use dk2b_report_types::{ArchiveTimeline, Report};
use eframe::egui::{self, TextureHandle};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
        mpsc,
    },
};

#[path = "share_blocks.rs"]
mod blocks;
pub const FORMAT: &str = "dota-match-v2";
const MAX_PACKETS: usize = 100_000;
const MAX_OBSERVATIONS: usize = 200_000;
const MAX_PACKET_BYTES: usize = 2 * 1024 * 1024;

fn text(value: &str, chars: usize, bytes: usize) -> String {
    let mut out = String::new();
    for c in value
        .trim()
        .chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(chars)
    {
        if out.len() + c.len_utf8() > bytes {
            break;
        }
        out.push(c);
    }
    out
}
fn hero_title(hero: &str) -> String {
    dota_review::hero_title(hero.trim_start_matches("npc_dota_hero_"))
}
fn number(value: &Value) -> String {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .map_or_else(|| "—".into(), |n| n.to_string())
}

// Only read existing public game art; no network calls, private avatars, or
// externally supplied URLs. Strict size/dimension bounds precede decoding.
fn cached_icon(root: &Path, kind: &str, id: &str) -> Option<image::DynamicImage> {
    if !matches!(kind, "heroes" | "items" | "abilities") || !dk2b_dota_assets::valid(kind, id) {
        return None;
    }
    let path = root.join(kind).join(format!("{id}.png"));
    let file = std::fs::File::open(&path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > 512 * 1024 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(512 * 1024 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 512 * 1024 {
        return None;
    }
    let reader = image::ImageReader::with_format(Cursor::new(&bytes), image::ImageFormat::Png);
    let (w, h) = reader.into_dimensions().ok()?;
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return None;
    }
    image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).ok()
}
// Median-cut palette keeps recognizable Valve art within the transport budget.
// Operates on <=1024 pixels; no external dependency beyond image's PNG codec.
fn indexed_icon(art: &image::DynamicImage, size: u32, colors: usize) -> Option<Vec<u8>> {
    let img = art.thumbnail(size, size).to_rgba8();
    let (w, h) = img.dimensions();
    let pixels: Vec<[u8; 3]> = img
        .pixels()
        .map(|p| {
            // Composite transparent edges onto a dark neutral background.
            let a = u16::from(p[3]);
            [0, 1, 2].map(|c| ((u16::from(p[c]) * a + 24 * (255 - a)) / 255) as u8)
        })
        .collect();
    let mut bins = vec![pixels.clone()];
    while bins.len() < colors {
        let Some((slot, channel, spread)) = bins
            .iter()
            .enumerate()
            .filter(|(_, bin)| bin.len() > 1)
            .map(|(i, bin)| {
                let (channel, spread) = (0..3)
                    .map(|c| {
                        let lo = bin.iter().map(|p| p[c]).min().unwrap();
                        let hi = bin.iter().map(|p| p[c]).max().unwrap();
                        (c, hi - lo)
                    })
                    .max_by_key(|(_, range)| *range)
                    .unwrap();
                (i, channel, spread)
            })
            .max_by_key(|(_, _, spread)| *spread)
        else {
            break;
        };
        if spread == 0 {
            break;
        }
        let mut bin = bins.swap_remove(slot);
        bin.sort_unstable_by_key(|p| p[channel]);
        let other = bin.split_off(bin.len() / 2);
        bins.push(bin);
        bins.push(other);
    }
    let palette: Vec<[u8; 3]> = bins
        .iter()
        .map(|bin| {
            [0, 1, 2].map(|c| {
                (bin.iter().map(|p| u32::from(p[c])).sum::<u32>() / bin.len() as u32) as u8
            })
        })
        .collect();
    let indexed: Vec<u8> = pixels
        .iter()
        .map(|p| {
            palette
                .iter()
                .enumerate()
                .min_by_key(|(_, q)| {
                    (0..3)
                        .map(|c| (i32::from(p[c]) - i32::from(q[c])).pow(2))
                        .sum::<i32>()
                })
                .unwrap()
                .0 as u8
        })
        .collect();
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, w, h);
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_palette(palette.into_iter().flatten().collect::<Vec<u8>>());
        encoder.set_compression(png::Compression::High);
        encoder
            .write_header()
            .ok()?
            .write_image_data(&indexed)
            .ok()?;
    }
    Some(bytes)
}
fn public_icon_root() -> Option<PathBuf> {
    directories::ProjectDirs::from("io", "Doka", "Doka2 Buddy")
        .map(|dir| dir.data_local_dir().join("icons"))
}
fn tiny_icon(roots: &[PathBuf], kind: &str, id: &str) -> Option<Vec<u8>> {
    let art = roots.iter().find_map(|root| cached_icon(root, kind, id))?;
    // Five items + hero can all fit at <=680 bytes each (4080 total).
    for (size, colors) in [(32, 32), (32, 16), (24, 32), (24, 16), (20, 16), (16, 16)] {
        if let Some(bytes) = indexed_icon(&art, size, colors).filter(|b| b.len() <= 680) {
            return Some(bytes);
        }
    }
    None
}
fn field(label: &str, value: &str, tooltip: &str, icon_png: Option<Vec<u8>>) -> Cell {
    Cell {
        label: text(label, 24, 64),
        value: text(value, 48, 128),
        tooltip: text(tooltip, 120, 240),
        icon_png,
    }
}

// Use only measured observations. Time is elapsed from the first observed
// game-clock value (also supports pre-game negative clock values). The host's
// native viewer --buddy-share-at uses this same origin.
/// Extract only preview scalars while the source packet is already being
/// decoded for the full, separately downloadable report. No raw frame is kept.
#[derive(Default)]
pub(crate) struct PreviewSeries {
    first: Option<i64>,
    gpm: BTreeMap<i64, i32>,
    xpm: BTreeMap<i64, i32>,
    kills: BTreeMap<i64, i32>,
    inventory: BTreeMap<(i64, u8), Option<String>>,
    last_inventory: [Option<(i64, Option<String>)>; 6],
    inventory_overflow: bool,
}
impl PreviewSeries {
    pub(crate) fn observe(&mut self, clock: Option<f64>, raw: &Value) {
        fn measured(v: &Value) -> Option<i32> {
            let value = v.as_u64().or_else(|| v.as_str()?.parse().ok())?;
            i32::try_from(value).ok()
        }
        // Bound exactly as the eventual recording validator does.
        let Some(t) = clock.filter(|t| (-1800. ..=24000.).contains(t)) else {
            return;
        };
        let stamp = (t * 1000.).round() as i64;
        self.first = Some(self.first.map_or(stamp, |first| first.min(stamp)));
        let player = &raw["player"];
        if t >= 30. {
            if let Some(v) = measured(&player["gpm"]) {
                self.gpm.insert(stamp, v);
            }
            if let Some(v) = measured(&player["xpm"]) {
                self.xpm.insert(stamp, v);
            }
        }
        if let Some(v) = measured(&player["kills"]) {
            self.kills.insert(stamp, v);
        }
        // Missing item observations do not imply a sale or empty slot. Read
        // only the locally observed hero's public game item IDs, no courier or
        // teammate records, player identities, raw JSON or report fields.
        if !self.inventory_overflow
            && let Some(items) = raw["items"].as_object()
        {
            for slot in 0..6u8 {
                let Some(value) = items.get(&format!("slot{slot}")) else {
                    continue;
                };
                let Some(name) = value.as_str().or_else(|| value["name"].as_str()) else {
                    continue;
                };
                let next = match dota_review::inventory::item_name(value) {
                    Some(id) => Some(id.to_owned()),
                    None if matches!(name, "empty" | "item_empty") => None,
                    None => continue,
                };
                let previous = &mut self.last_inventory[usize::from(slot)];
                if previous.as_ref().is_some_and(|(t, _)| *t > stamp) {
                    continue;
                }
                if previous.as_ref().and_then(|(_, v)| v.as_ref()) != next.as_ref() {
                    self.inventory.insert((stamp, slot), next.clone());
                    if self.inventory.len() > 384 {
                        self.inventory.clear();
                        self.inventory_overflow = true;
                        break;
                    }
                }
                *previous = Some((stamp, next));
            }
        }
    }
    pub(crate) fn finish_with_inventory(self) -> (Vec<Series>, Option<PreviewInventory>) {
        let inventory = self.first.and_then(|first| {
            if self.inventory_overflow || self.inventory.is_empty() {
                return None;
            }
            let mut ids = Vec::<String>::new();
            let mut changes = Vec::new();
            let mut slots = [None; 6];
            for ((time, slot), item) in &self.inventory {
                let time = u32::try_from(*time - first).ok()?;
                let index = if let Some(id) = item {
                    let index = ids.iter().position(|v| v == id).unwrap_or(ids.len());
                    if index >= 64 {
                        return None;
                    }
                    if index == ids.len() {
                        ids.push(id.clone());
                    }
                    Some(index as u8)
                } else {
                    None
                };
                if slots[usize::from(*slot)] != index {
                    slots[usize::from(*slot)] = index;
                    changes.push((time, *slot, index));
                }
            }
            (!changes.is_empty()).then_some(PreviewInventory { ids, changes })
        });
        let series = self.finish();
        let inventory = if series.iter().any(|s| s.points.len() >= 2) {
            inventory
        } else {
            None
        };
        (series, inventory)
    }
    pub(crate) fn finish(self) -> Vec<Series> {
        fn points(data: BTreeMap<i64, i32>, first: i64) -> Vec<(u32, i32)> {
            let data: Vec<_> = data
                .into_iter()
                .filter_map(|(t, v)| Some((u32::try_from(t - first).ok()?, v)))
                .collect();
            if data.len() <= 64 {
                return data;
            }
            (0..64).map(|i| data[i * (data.len() - 1) / 63]).collect()
        }
        let Some(first) = self.first else {
            return Vec::new();
        };
        [
            ("GPM", "gold/min", self.gpm),
            ("XPM", "xp/min", self.xpm),
            ("Kills", "kills", self.kills),
        ]
        .into_iter()
        .filter(|(_, _, rate)| !rate.is_empty())
        .take(2)
        .map(|(label, unit, rate)| Series {
            label: label.into(),
            unit: unit.into(),
            points: points(rate, first),
        })
        .collect()
    }
}
pub(crate) struct PreviewInventory {
    ids: Vec<String>,
    changes: Vec<(u32, u8, Option<u8>)>,
}
impl PreviewInventory {
    fn with_art(self, roots: &[PathBuf]) -> Option<share::InventoryTimeline> {
        let items: Vec<_> = self
            .ids
            .iter()
            .map(|id| text(&dota_review::hero_title(id), 32, 64))
            .collect();
        if items.iter().any(String::is_empty)
            || items
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != items.len()
        {
            return None;
        }
        let mut inventory = share::InventoryTimeline {
            items,
            icons: BTreeMap::new(),
            changes: self.changes,
        };
        if serde_json::to_vec(&inventory).ok()?.len() > 8192 {
            return None;
        }
        // Tiny game-art dictionary, never duplicate icon bytes per observation.
        // Remaining labels are still useful if art is missing or exceeds budget.
        for (index, id) in self.ids.iter().enumerate() {
            if let Some(art) = roots.iter().find_map(|r| cached_icon(r, "items", id))
                && let Some(png) = indexed_icon(&art, 20, 16).filter(|p| p.len() <= 1024)
            {
                inventory.icons.insert(
                    index as u8,
                    png.iter().map(|b| format!("{b:02x}")).collect(),
                );
                if serde_json::to_vec(&inventory).ok()?.len() > 8192 {
                    inventory.icons.remove(&(index as u8));
                }
            }
        }
        Some(inventory)
    }
}

#[cfg(test)]
fn draft(report: &Report, path: PathBuf, icons: &[PathBuf]) -> Result<Draft> {
    let mut preview = PreviewSeries::default();
    for p in &report.packets {
        if let Ok(raw) = p.state() {
            preview.observe(p.clock, &raw);
        }
    }
    draft_with_preview(report, path, icons, preview.finish(), None)
}
fn draft_with_preview(
    report: &Report,
    path: PathBuf,
    icons: &[PathBuf],
    series: Vec<Series>,
    source_bytes: Option<u64>,
) -> Result<Draft> {
    let latest = report
        .packets
        .iter()
        .rev()
        .find_map(|p| {
            let raw = p.state().ok()?;
            (raw["hero"]["name"].is_string() || raw["player"].is_object()).then_some(raw)
        })
        .context("No observed player snapshot in match")?;
    let hero = latest["hero"]["name"]
        .as_str()
        .filter(|id| !id.is_empty())
        .unwrap_or(&report.summary.hero);
    let hero_name = hero_title(hero);
    let end = report
        .packets
        .iter()
        .filter_map(|p| p.clock)
        .max_by(f64::total_cmp);
    let player = &latest["player"];
    let kda = format!(
        "{}/{}/{}",
        number(&player["kills"]),
        number(&player["deaths"]),
        number(&player["assists"])
    );
    let mut stats = Vec::new();
    let choices = [
        ("K/D/A", kda.clone()),
        (
            "Time",
            end.map_or_else(|| "Unknown".into(), dota_review::clock_label),
        ),
        ("GPM", number(&player["gpm"])),
    ];
    for (key, val) in choices {
        let val = text(&val, 48, 128);
        if !val.is_empty() && val != "-" {
            stats.push((key.into(), val));
        }
    }
    if let Some(bytes) = source_bytes {
        // Standard v1 stat, not an opaque extension or executable reference.
        // ShareCard.size_bytes is still the exact full downloadable archive.
        stats.push((
            "Stored recording".into(),
            format!("{:.1} MB", bytes as f64 / 1_000_000.),
        ));
    }
    let mut cells = Vec::new();
    if !hero_name.is_empty() {
        cells.push(field(
            "Hero",
            &hero_name,
            &format!(
                "{hero_name} | K/D/A {kda} | GPM {} | XPM {}",
                number(&player["gpm"]),
                number(&player["xpm"])
            ),
            tiny_icon(icons, "heroes", hero.trim_start_matches("npc_dota_hero_")),
        ));
    }
    // The latest observed hero inventory only. Neither purchases from other
    // players nor unobserved items are synthesized.
    let inventory = if latest["items"].is_object() {
        latest["items"].clone()
    } else {
        report
            .packets
            .iter()
            .rev()
            .find_map(|p| {
                let raw = p.state().ok()?;
                raw["items"].is_object().then(|| raw["items"].clone())
            })
            .unwrap_or(Value::Null)
    };
    for slot in 0..6 {
        if let Some(id) = dota_review::inventory::item_name(&inventory[format!("slot{slot}")]) {
            let title = dota_review::hero_title(id);
            cells.push(field(
                "Item",
                &title,
                &format!("{title} | Slot {}", slot + 1),
                tiny_icon(icons, "items", id),
            ));
        }
    }
    // At most five KiB of icon data in the card. Keep text if art is absent.
    let mut bytes = 0usize;
    for cell in &mut cells {
        if let Some(png) = &cell.icon_png {
            if bytes + png.len() > 5120 {
                cell.icon_png = None;
            } else {
                bytes += png.len();
            }
        }
    }
    let title = if hero_name.is_empty() {
        "Dota 2 match".into()
    } else if report.summary.result.is_empty() {
        hero_name
    } else {
        format!("{hero_name} · {}", report.summary.result)
    };
    Ok(Draft {
        title: text(&title, 120, 240),
        stats,
        cells,
        series,
        accent: Some([239, 197, 105]),
        format: FORMAT.into(),
        path,
    })
}

// Legacy encoder retained solely to reproduce corrupt v1 output in regression tests.
#[cfg(test)]
mod legacy {
    use super::*;
    #[cfg(test)]
    pub(super) fn encode_share(report: &Report) -> Result<Vec<u8>> {
        encode_share_with_progress(report, None)
    }

    pub(super) struct ProgressWriter<'a, W> {
        pub(super) inner: W,
        pub(super) done: u64,
        pub(super) expected: u64,
        pub(super) progress: Option<&'a AtomicU8>,
    }
    impl<W: Write> Write for ProgressWriter<'_, W> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let n = self.inner.write(buf)?;
            self.done = self.done.saturating_add(n as u64);
            if let Some(p) = self.progress {
                let step = (self.done.saturating_mul(28) / self.expected.max(1)).min(28) as u8;
                p.fetch_max(65 + step, Ordering::Relaxed);
            }
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.inner.flush()
        }
    }
    // Independent raw deflate blocks end with Z_SYNC_FLUSH (byte aligned, nonfinal).
    // The concatenated blocks plus a single final block form ONE standard gzip
    // member; old GzDecoder readers still decode the complete archive.
    fn deflate_chunk(bytes: &[u8], level: flate2::Compression) -> std::io::Result<Vec<u8>> {
        use flate2::{Compress, FlushCompress};
        let mut c = Compress::new(level, false);
        let mut out = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let start = c.total_in() as usize;
            let before = c.total_out();
            c.compress(&bytes[start..], &mut buffer, FlushCompress::Sync)
                .map_err(std::io::Error::other)?;
            let n = (c.total_out() - before) as usize;
            out.extend_from_slice(&buffer[..n]);
            // A non-full output buffer means the sync flush is complete.
            if c.total_in() as usize == bytes.len() && n < buffer.len() {
                break;
            }
            if n == 0 && c.total_in() as usize == start {
                return Err(std::io::Error::other("Deflate made no progress"));
            }
        }
        Ok(out)
    }

    pub(super) struct ParallelGzip {
        level: flate2::Compression,
        current: Vec<u8>,
        chunks: Vec<Vec<u8>>,
        workers: usize,
        output: Vec<u8>,
        crc: flate2::Crc,
        too_large: bool,
    }
    impl ParallelGzip {
        pub(super) const CHUNK: usize = 2 * 1024 * 1024;
        pub(super) fn new(level: flate2::Compression, workers: usize) -> Self {
            Self {
                level,
                current: Vec::with_capacity(Self::CHUNK),
                chunks: Vec::new(),
                workers: workers.clamp(1, 6),
                output: vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255],
                crc: flate2::Crc::new(),
                too_large: false,
            }
        }
        fn append(&mut self, data: &[u8]) -> std::io::Result<()> {
            if self
                .output
                .len()
                .saturating_add(data.len())
                .saturating_add(10)
                > dk2b_report_wire::MAX_COMPRESSED
            {
                self.too_large = true;
                return Err(std::io::Error::other(
                    "Compressed recording exceeds size limit",
                ));
            }
            self.output.extend_from_slice(data);
            Ok(())
        }
        fn batch(&mut self) -> std::io::Result<()> {
            let chunks = std::mem::take(&mut self.chunks);
            let level = self.level;
            let blocks = std::thread::scope(|scope| {
                let jobs: Vec<_> = chunks
                    .into_iter()
                    .map(|chunk| scope.spawn(move || deflate_chunk(&chunk, level)))
                    .collect();
                jobs.into_iter()
                    .map(|job| {
                        job.join()
                            .map_err(|_| std::io::Error::other("Deflate worker stopped"))?
                    })
                    .collect::<std::io::Result<Vec<_>>>()
            })?;
            for block in blocks {
                self.append(&block)?;
            }
            Ok(())
        }
        pub(super) fn finish(mut self) -> std::io::Result<Vec<u8>> {
            if !self.current.is_empty() {
                self.chunks.push(std::mem::take(&mut self.current));
            }
            self.batch()?;
            // Last empty fixed-Huffman deflate block (BFINAL=1). All preceding
            // chunks were flushed to a byte boundary without an end-of-stream.
            self.output.extend_from_slice(&[0x03, 0x00]);
            self.output.extend_from_slice(&self.crc.sum().to_le_bytes());
            self.output
                .extend_from_slice(&self.crc.amount().to_le_bytes());
            Ok(self.output)
        }
    }
    impl Write for ParallelGzip {
        fn write(&mut self, mut bytes: &[u8]) -> std::io::Result<usize> {
            let total = bytes.len();
            self.crc.update(bytes);
            while !bytes.is_empty() {
                let n = (Self::CHUNK - self.current.len()).min(bytes.len());
                self.current.extend_from_slice(&bytes[..n]);
                bytes = &bytes[n..];
                if self.current.len() == Self::CHUNK {
                    self.chunks.push(std::mem::replace(
                        &mut self.current,
                        Vec::with_capacity(Self::CHUNK),
                    ));
                    if self.chunks.len() >= self.workers {
                        self.batch()?;
                    }
                }
            }
            Ok(total)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    pub(super) fn encode_share_with_progress(
        report: &Report,
        progress: Option<&AtomicU8>,
    ) -> Result<Vec<u8>> {
        report.validate().map_err(anyhow::Error::msg)?;
        let expected = report
            .packets
            .iter()
            .map(|p| p.raw.get().len() as u64 + 128)
            .sum::<u64>();
        // Keep fast compression when it fits; balanced compression before the
        // expensive maximum-level fallback avoids a second costly best-level run.
        for level in [
            flate2::Compression::fast(),
            flate2::Compression::default(),
            flate2::Compression::best(),
        ] {
            let workers = std::thread::available_parallelism()
                .map_or(2, |n| n.get())
                .clamp(1, 6);
            let encoder = ParallelGzip::new(level, workers);
            let mut writer = ProgressWriter {
                inner: encoder,
                done: 0,
                expected,
                progress,
            };
            let encoded = serde_json::to_writer(&mut writer, report);
            if writer.inner.too_large {
                continue;
            }
            encoded?;
            let bytes = match writer.inner.finish() {
                Ok(bytes) => bytes,
                Err(e) if e.to_string() == "Compressed recording exceeds size limit" => continue,
                Err(e) => return Err(e.into()),
            };
            if bytes.len() <= dk2b_report_wire::MAX_COMPRESSED {
                if let Some(p) = progress {
                    p.fetch_max(94, Ordering::Relaxed);
                }
                return Ok(bytes);
            }
        }
        anyhow::bail!("Compressed recording exceeds size limit")
    }
}
#[cfg(test)]
use legacy::*;
#[derive(Clone, Debug, PartialEq)]
struct ShareKey {
    db: PathBuf,
    id: i64,
    first_seen: i64,
    last_seen: i64,
    packets: i64,
    result: String,
    replay: crate::model::OfflineReplayStatus,
    source_bytes: Option<u64>,
    cursor: crate::model::ReviewCursor,
}
impl ShareKey {
    fn new(db: PathBuf, detail: &crate::model::MatchDetail) -> Self {
        Self {
            db,
            id: detail.summary.id,
            first_seen: detail.summary.first_seen,
            last_seen: detail.summary.last_seen,
            packets: detail.summary.packets,
            result: detail.summary.result.clone(),
            replay: detail.summary.offline_replay,
            source_bytes: detail.snapshot_bytes,
            cursor: crate::model::ReviewCursor {
                packet_id: detail.packet_id,
                requested_clock: detail.requested_clock,
            },
        }
    }
}

#[derive(Clone)]
struct PreparedShare {
    key: ShareKey,
    draft: Draft,
    inventory: Option<share::InventoryTimeline>,
    bytes: u64,
    modified: std::time::SystemTime,
}
impl PreparedShare {
    fn usable(&self, key: &ShareKey) -> bool {
        &self.key == key
            && self.draft.path.symlink_metadata().is_ok_and(|meta| {
                meta.is_file()
                    && !meta.file_type().is_symlink()
                    && meta.len() == self.bytes
                    && meta.modified().ok() == Some(self.modified)
            })
    }
    fn offer(&self) -> Result<()> {
        // The host consumes the offer marker, not the immutable export.
        // Every click still opens a fresh recipient picker; no automatic send.
        share::CardView {
            lead: Some("Hero"),
            slots: Some(6),
            ..Default::default()
        }
        .offer_with_inventory(self.draft.clone(), self.inventory.clone())?;
        Ok(())
    }
}

fn export(key: ShareKey, stage: &AtomicU8) -> Result<PreparedShare> {
    let db = &key.db;
    let match_id = key.id;
    let cursor = key.cursor;
    stage.store(1, Ordering::Relaxed);
    let (report, series, inventory, source_bytes, frames, index) =
        crate::report_export::export_for_share_with_preview(
            db,
            match_id,
            cursor,
            Some((stage, key.packets.max(1) as usize)),
        )?;
    bounded(&report)?;
    stage.fetch_max(65, Ordering::Relaxed);

    let path = share::new_export("dotamatch")?;
    let icons = db
        .parent()
        .context("Match store directory unavailable")?
        .join("icons");
    let mut roots = vec![icons];
    // Public game-only cache fallback is useful when Buddy runs a separate
    // isolated profile. Never touch the account's history, avatars or files.
    if let Some(root) = public_icon_root().filter(|root| !roots.contains(root)) {
        roots.push(root);
    }
    let draft = draft_with_preview(&report, path.clone(), &roots, series, Some(source_bytes))?;
    let index = index.or_else(|| Some(dota_review::report::index(&report)));
    let bytes = blocks::encode(report, frames, index)?;
    stage.fetch_max(94, Ordering::Relaxed);
    let inventory = inventory.and_then(|timeline| timeline.with_art(&roots));
    stage.fetch_max(98, Ordering::Relaxed);
    let mut created = false;
    let written = (|| -> Result<PreparedShare> {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?;
        created = true;
        file.write_all(&bytes)?;
        file.sync_all()?;
        let modified = file.metadata()?.modified()?;
        drop(file);
        let prepared = PreparedShare {
            key: key.clone(),
            draft,
            inventory,
            bytes: bytes.len() as u64,
            modified,
        };
        prepared.offer()?;
        Ok(prepared)
    })();
    if created && written.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    if written.is_ok() {
        let _ = crate::store::report_size::record(db, match_id, bytes.len());
    }
    written
}

#[derive(Default)]
pub(crate) struct ExportState {
    pending: Option<mpsc::Receiver<Result<PreparedShare>>>,
    stage: Arc<AtomicU8>,
    recent: Vec<PreparedShare>,
}
impl ExportState {
    pub(crate) fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub(crate) fn progress(&self) -> f32 {
        f32::from(self.stage.load(Ordering::Relaxed)) / 100.0
    }
    pub(crate) fn poll(&mut self) -> Option<Result<()>> {
        match self.pending.as_ref()?.try_recv() {
            Ok(result) => {
                self.pending = None;
                Some(result.map(|prepared| {
                    self.recent.retain(|entry| entry.key != prepared.key);
                    self.recent.push(prepared);
                    if self.recent.len() > 8 {
                        self.recent.remove(0);
                    }
                }))
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                Some(Err(anyhow::anyhow!("Match export stopped")))
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
    pub(crate) fn begin(
        &mut self,
        ctx: &egui::Context,
        db: PathBuf,
        detail: &crate::model::MatchDetail,
    ) {
        if self.pending.is_some() {
            return;
        }
        let key = ShareKey::new(db, detail);
        let cached = self
            .recent
            .iter()
            .rev()
            .find(|entry| entry.usable(&key))
            .cloned();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.stage
            .store(if cached.is_some() { 98 } else { 1 }, Ordering::Relaxed);
        let stage = self.stage.clone();
        std::thread::spawn(move || {
            // If the cached export disappeared since validation, regenerate it.
            let result = if let Some(prepared) = cached {
                match prepared.offer() {
                    Ok(()) => Ok(prepared),
                    Err(_) => export(key, &stage),
                }
            } else {
                export(key, &stage)
            };
            if result.is_ok() {
                stage.store(100, Ordering::Relaxed);
            }
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
}
fn bounded(report: &Report) -> Result<()> {
    ensure!(
        report.game_id == dk2b_report_types::DOTA_GAME_ID,
        "Not a Dota match recording"
    );
    ensure!(
        report.packets.len() <= MAX_PACKETS && report.teammates.len() <= MAX_OBSERVATIONS,
        "Match recording has too many observations"
    );
    ensure!(
        report
            .packets
            .iter()
            .all(|p| p.raw.get().len() <= MAX_PACKET_BYTES),
        "An observation exceeds the permitted size"
    );
    ensure!(
        report
            .packets
            .iter()
            .filter_map(|p| p.clock)
            .all(|t| (-1800. ..=24000.).contains(&t)),
        "Unsupported game clock in recording"
    );
    Ok(())
}
fn read_inbox(path: &Path, inbox: &Path) -> Result<(Report, Option<blocks::Blocks>)> {
    ensure!(
        path.is_absolute() && inbox.is_absolute(),
        "Expected a local Buddy inbox path"
    );
    let parent = inbox.canonicalize()?;
    ensure!(
        parent.is_dir() && !inbox.symlink_metadata()?.file_type().is_symlink(),
        "Invalid Buddy inbox directory"
    );
    let metadata = path.symlink_metadata()?;
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "Expected a regular match recording"
    );
    let canonical = path.canonicalize()?;
    ensure!(
        canonical.parent() == Some(parent.as_path()),
        "Match recording is outside Buddy inbox"
    );
    ensure!(
        metadata.len() > 0 && metadata.len() <= dk2b_report_wire::MAX_COMPRESSED as u64,
        "Match recording exceeds size limit"
    );
    let mut bytes = Vec::new();
    std::fs::File::open(canonical)?
        .take(dk2b_report_wire::MAX_COMPRESSED as u64 + 1)
        .read_to_end(&mut bytes)?;
    let (mut report, blocks) = blocks::decode(&bytes)?;
    bounded(&report)?;
    // No imported plans/chat/notes are interpreted or rendered, even if a
    // compatible older portable report happens to contain them.
    report.plans.clear();
    report.chat = None;
    if let Some(t) = report.timeline.as_object_mut() {
        t.remove("offline_chat");
        t.remove("notes");
    }
    Ok((report, blocks))
}

#[derive(Default)]
struct ReadOnlyCatalog;
impl dota_review::icons::Catalog for ReadOnlyCatalog {
    fn definition(&self, _: &str, _: &str) -> Option<Value> {
        None
    }
    fn attach_tooltip(
        &self,
        _: &egui::Response,
        _: egui::Rect,
        _: &str,
        _: &str,
        _: Option<(String, egui::Color32)>,
    ) -> bool {
        false
    }
}
struct ReadOnlyIcons {
    cache: Vec<PathBuf>,
    textures: BTreeMap<String, Option<TextureHandle>>,
}
impl Default for ReadOnlyIcons {
    fn default() -> Self {
        let mut cache = Vec::new();
        if let Some(dir) = std::env::var_os("DOKA_DATA_DIR") {
            cache.push(PathBuf::from(dir).join("icons"));
        }
        if let Some(root) = public_icon_root().filter(|root| !cache.contains(root)) {
            cache.push(root);
        }
        Self {
            cache,
            textures: BTreeMap::new(),
        }
    }
}
impl dota_review::icons::Icons for ReadOnlyIcons {
    fn get(&mut self, ctx: &egui::Context, kind: &str, name: &str) -> Option<TextureHandle> {
        let key = format!("{kind}/{name}");
        if let Some(value) = self.textures.get(&key) {
            return value.clone();
        }
        let art = self
            .cache
            .iter()
            .find_map(|root| cached_icon(root, kind, name))
            .map(|image| {
                let rgba = image.thumbnail(256, 256).to_rgba8();
                let texture = egui::ColorImage::from_rgba_unmultiplied(
                    [rgba.width() as usize, rgba.height() as usize],
                    rgba.as_raw(),
                );
                ctx.load_texture(&key, texture, egui::TextureOptions::LINEAR)
            });
        if self.textures.len() < 2048 {
            self.textures.insert(key, art.clone());
        }
        art
    }
}

/// Read-only native reviewer of the same portable report index used by reports-web.
/// It does not open the local match database, start the recorder, or call network APIs.
pub struct Viewer {
    block_error: bool,
    blocks: Option<blocks::Blocks>,
    report: Report,
    index: dota_review::report::ReviewIndex,
    timeline: ArchiveTimeline,
    combat: dota_review::scoreboard::Combat,
    offline: Option<dota_review::offline_stats::OfflineStats>,
    times: Vec<(f64, i64)>,
    cursor: dk2b_report_types::Cursor,
    raw: Value,
    peer_tracks: BTreeMap<String, Vec<usize>>,
    current_peers: Vec<usize>,
    icons: ReadOnlyIcons,
}
impl Viewer {
    pub fn open(path: &Path) -> Result<Self> {
        let root = std::env::var_os("BUDDY_SHARE_INBOX")
            .map(PathBuf::from)
            .context("Shared match must be opened by Buddy")?;
        Self::new(read_inbox(path, &root)?)
    }
    fn new((report, mut blocks): (Report, Option<blocks::Blocks>)) -> Result<Self> {
        let mut times: Vec<_> = report
            .packets
            .iter()
            .filter_map(|p| Some((p.clock?, p.id)))
            .collect();
        times.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut peer_tracks: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, p) in report.teammates.iter().enumerate() {
            peer_tracks.entry(p.peer.clone()).or_default().push(i);
        }
        for track in peer_tracks.values_mut() {
            track.sort_unstable_by(|a, b| {
                report.teammates[*a]
                    .observed_clock
                    .total_cmp(&report.teammates[*b].observed_clock)
            });
        }
        let cursor = report.cursor;
        let mut timeline: ArchiveTimeline =
            serde_json::from_value(report.timeline.clone()).unwrap_or_default();
        timeline.notes.clear();
        timeline.events.retain(|e| e.clock.is_finite());
        timeline.events.sort_by(|a, b| a.clock.total_cmp(&b.clock));
        timeline
            .tavern
            .retain(|r| r.start.is_finite() && r.end.is_finite() && r.end >= r.start);
        let combat = dota_review::scoreboard::Combat {
            heroes: serde_json::from_value(report.timeline["heroes"].clone()).unwrap_or_default(),
            party_names: Default::default(),
            kills: serde_json::from_value::<Vec<dota_review::scoreboard::HeroKill>>(
                report.timeline["kills"].clone(),
            )
            .unwrap_or_default()
            .into_iter()
            .filter(|k| {
                k.clock.is_finite()
                    && k.killer.is_none_or(|i| i < 10)
                    && k.victim.is_none_or(|i| i < 10)
            })
            .collect(),
        };
        let mut offline = serde_json::from_value::<dota_review::offline_stats::OfflineStats>(
            report.timeline["offline_stats"].clone(),
        )
        .ok()
        .filter(|s| s.has_data());
        if let Some(stats) = &mut offline
            && let Ok(tracks) = serde_json::from_value::<dota_review::replay_tracks::Tracks>(
                report.timeline["offline_tracks"].clone(),
            )
        {
            stats.attach_movement_tracks(&tracks);
        }
        let index = if let Some(b) = blocks.as_mut() {
            b.index.take().context("Missing review index")?
        } else {
            dota_review::report::index(&report)
        };
        let mut viewer = Self {
            block_error: false,
            blocks,
            report,
            index,
            timeline,
            combat,
            offline,
            times,
            cursor,
            raw: Value::Null,
            peer_tracks,
            current_peers: Vec::new(),
            icons: Default::default(),
        };
        viewer.set_cursor(cursor)?;
        Ok(viewer)
    }
    fn set_cursor(&mut self, cursor: dk2b_report_types::Cursor) -> Result<()> {
        let packet = self
            .report
            .packet(cursor.packet_id)
            .context("Unknown match packet")?;
        let clock = cursor.requested_clock.or(packet.clock);
        self.raw = if let Some(blocks) = &mut self.blocks {
            let pos = self
                .report
                .packets
                .binary_search_by_key(&cursor.packet_id, |p| p.id)
                .map_err(|_| anyhow::anyhow!("Missing packet"))?;
            blocks.state(pos, packet.clock, &self.report.summary.hero)?
        } else {
            packet.state()?
        };
        self.cursor = cursor;
        self.current_peers.clear();
        if let Some(time) = clock {
            for track in self.peer_tracks.values() {
                let i = track.partition_point(|i| self.report.teammates[*i].observed_clock <= time);
                if i > 0 {
                    self.current_peers.push(track[i - 1]);
                }
            }
        }
        Ok(())
    }
    pub fn seek_millis(&mut self, millis: u32) {
        if let (Some(first), Some(last)) = (
            self.times.first().map(|p| p.0),
            self.times.last().map(|p| p.0),
        ) {
            self.seek((first + f64::from(millis) / 1000.).clamp(first, last));
        }
    }

    fn seek(&mut self, clock: f64) {
        if !clock.is_finite() || self.times.is_empty() {
            return;
        }
        let pos = self
            .times
            .partition_point(|p| p.0 <= clock)
            .saturating_sub(1);
        self.block_error = self
            .set_cursor(dk2b_report_types::Cursor {
                packet_id: self.times[pos].1,
                requested_clock: Some(clock),
            })
            .is_err();
    }
    fn step(&mut self, delta: isize) {
        if let Ok(i) = self
            .report
            .packets
            .binary_search_by_key(&self.cursor.packet_id, |p| p.id)
        {
            let p = &self.report.packets[i
                .saturating_add_signed(delta)
                .min(self.report.packets.len() - 1)];
            self.block_error = self
                .set_cursor(dk2b_report_types::Cursor {
                    packet_id: p.id,
                    requested_clock: p.clock,
                })
                .is_err();
        }
    }
    pub fn draw(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("shared_dota_header").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading(format!(
                    "Shared Dota 2 · {}",
                    hero_title(&self.report.summary.hero)
                ));
                ui.weak("Read only");
                if self.block_error {
                    ui.colored_label(egui::Color32::LIGHT_RED, "Damaged recording block");
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{} observations", self.report.packets.len()));
                if ui
                    .button("◀")
                    .on_hover_text("Previous recorded snapshot")
                    .clicked()
                {
                    self.step(-1);
                }
                if ui
                    .button("▶")
                    .on_hover_text("Next recorded snapshot")
                    .clicked()
                {
                    self.step(1);
                }
                ui.monospace(
                    self.cursor
                        .requested_clock
                        .or_else(|| {
                            self.report
                                .packet(self.cursor.packet_id)
                                .and_then(|p| p.clock)
                        })
                        .map_or_else(|| "Clock unavailable".into(), dota_review::clock_label),
                );
            });
            if let (Some(first), Some(last)) = (
                self.times.first().map(|p| p.0),
                self.times.last().map(|p| p.0),
            ) {
                if first < last {
                    let clock = self
                        .cursor
                        .requested_clock
                        .or_else(|| {
                            self.report
                                .packet(self.cursor.packet_id)
                                .and_then(|p| p.clock)
                        })
                        .unwrap_or(first)
                        .clamp(first, last);
                    let (seek, _) = dota_review::timeline::rail(
                        ui,
                        [first, last],
                        clock,
                        &self.timeline,
                        &self.combat.heroes,
                        egui::Id::new("shared_dota_timeline"),
                        None,
                    );
                    if let Some(t) = seek {
                        self.seek(t);
                    }
                }
            }
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            let seeking = egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| -> Option<f64> {
                    if let Some(stats) = &self.offline {
                        let tab =
                            dota_review::offline_stats::tabs_with_chat(ui, &self.report.id, false);
                        if tab != dota_review::offline_stats::Tab::Overview {
                            let clock = self.cursor.requested_clock.or_else(|| {
                                self.report
                                    .packet(self.cursor.packet_id)
                                    .and_then(|p| p.clock)
                            });
                            let background = if matches!(
                                tab,
                                dota_review::offline_stats::Tab::Vision
                                    | dota_review::offline_stats::Tab::Movement
                                    | dota_review::offline_stats::Tab::Teamfights
                            ) {
                                crate::ui::review_map::background(
                                    ui,
                                    &self.raw,
                                    Some(self.report.summary.first_seen),
                                )
                            } else {
                                None
                            };
                            return ui
                                .push_id(("shared-match-analysis", &self.report.id), |ui| {
                                    dota_review::dashboard::analysis(
                                        ui,
                                        tab,
                                        Some(stats),
                                        None,
                                        background.as_ref(),
                                        clock,
                                        &mut self.icons,
                                    )
                                })
                                .inner;
                        }
                    }
                    let clock = self.cursor.requested_clock.or_else(|| {
                        self.report
                            .packet(self.cursor.packet_id)
                            .and_then(|p| p.clock)
                    });
                    let peers: Vec<_> = self
                        .current_peers
                        .iter()
                        .map(|i| &self.report.teammates[*i])
                        .map(|p| dota_review::scoreboard::Peer {
                            state: &p.state,
                            team: p.state["player"]["team_name"].as_str().unwrap_or(""),
                            nickname: &p.peer,
                            clock: p.clock,
                            stale: p.stale,
                        })
                        .collect();
                    let data = dota_review::dashboard::Overview {
                        raw: &self.raw,
                        result: &self.report.summary.result,
                        mode: &self.report.summary.mode,
                        end_clock: self.times.last().map(|p| p.0),
                        clock,
                        peers: &peers,
                        combat: Some(&self.combat),
                        analytics: Some(dota_review::dashboard::Analytics {
                            graphs: &self.index.graphs,
                            recommendations: &self.index.recommendations,
                            activity: &self.index.activity,
                            background: None,
                            vision: self.offline.as_ref().map(|s| &s.vision_actions),
                        }),
                    };
                    let stacked = ui.available_width() < 760.;
                    dota_review::dashboard::show(
                        ui,
                        &data,
                        stacked,
                        &mut self.icons,
                        &ReadOnlyCatalog,
                    )
                })
                .inner;
            if let Some(clock) = seeking {
                self.seek(clock);
            }
        });
    }
}

impl eframe::App for Viewer {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.draw(ctx);
    }
}

pub fn launch_native(viewer: Viewer) -> Result<()> {
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Buddy · Shared Dota 2 match")
            .with_icon(crate::plugin::icon())
            .with_inner_size([1080., 720.])
            .with_min_inner_size([640., 412.]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Shared Dota match",
        native,
        Box::new(move |cc| {
            cc.egui_ctx.set_fonts(crate::plugin::font_definitions());
            crate::plugin::Desktop::apply_theme(&cc.egui_ctx);
            Ok(Box::new(viewer))
        }),
    )
    .map_err(|e| anyhow::anyhow!("Shared match viewer: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires isolated match DB and staging directory"]
    fn real_share_round_trip() -> Result<()> {
        use std::time::Instant;
        let path = PathBuf::from(std::env::var_os("BUDDY_SAMPLE").unwrap());
        let id = std::env::var("BUDDY_MATCH")?.parse::<i64>()?;
        let store = crate::store::Store::read_only(&path)?;
        let detail = store.detail(id)?;
        let ctx = egui::Context::default();
        let mut state = ExportState::default();
        for _ in 0..2 {
            let t = Instant::now();
            state.begin(&ctx, path.clone(), &detail);
            loop {
                if let Some(done) = state.poll() {
                    done?;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let p = &state.recent[0];
            eprintln!(
                "share id={id} {:?} {} bytes {:?}",
                t.elapsed(),
                p.bytes,
                p.key.replay
            );
            let t = Instant::now();
            let decoded = read_inbox(&p.draft.path, p.draft.path.parent().unwrap())?;
            eprintln!(
                "decode {:?} blocks {:?}",
                t.elapsed(),
                decoded.1.as_ref().map(|b| b.sizes())
            );
            let t = Instant::now();
            let mut viewer = Viewer::new(decoded)?;
            eprintln!("open {:?}", t.elapsed());
            let t = Instant::now();
            let output = ctx.run(Default::default(), |ctx| viewer.draw(ctx));
            assert!(!output.shapes.is_empty());
            eprintln!("draw {:?}", t.elapsed());
            let t = Instant::now();
            for i in 1..=50 {
                viewer.seek_millis(i * 38000);
            }
            eprintln!(
                "50 seeks {:?} overlay {}",
                t.elapsed(),
                viewer.raw["dk2b_offline_replay"] == true
            );
        }
        if std::env::var_os("BUDDY_COMPARE").is_some() {
            let t = Instant::now();
            let (mut report, _, _, _, frames, index) =
                crate::report_export::export_for_share_with_preview(
                    &path,
                    id,
                    state.recent[0].key.cursor,
                    None,
                )?;
            eprintln!("GSI and frames {:?}", t.elapsed());
            let t = Instant::now();
            let replay = crate::store::offline_replay::ExportReplay::load(store.connection(), id)?;
            eprintln!("offline load {:?} frames {}", t.elapsed(), frames.len());
            let t = Instant::now();
            if let Some(replay) = replay {
                for p in &mut report.packets {
                    let mut raw = p.state()?;
                    replay.enrich(&mut raw, p.clock, &report.summary.hero);
                    crate::report_export::scrub_share_value(&mut raw);
                    p.raw = serde_json::value::to_raw_value(&raw)?;
                }
            }
            eprintln!("sequential enrichment incl reparse {:?}", t.elapsed());
            let t = Instant::now();
            let gzip = encode_share(&report)?;
            eprintln!("gzip {} {:?}", gzip.len(), t.elapsed());
            let t = Instant::now();
            let old = match dk2b_report_wire::decode(&gzip) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("invalid legacy gzip after {:?}: {e:#}", t.elapsed());
                    let mut writer =
                        flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(4));
                    serde_json::to_writer(&mut writer, &report)?;
                    let bytes = writer.finish()?;
                    eprintln!("serial gzip {}", bytes.len());
                    let t = Instant::now();
                    let decoded = dk2b_report_wire::decode(&bytes)?;
                    eprintln!("serial decode {:?}", t.elapsed());
                    decoded
                }
            };
            eprintln!("legacy decode including fallback {:?}", t.elapsed());
            let t = Instant::now();
            let _view = Viewer::new((old, None))?;
            eprintln!("legacy open {:?}", t.elapsed());
            let t = Instant::now();
            let z = blocks::encode(report, vec![], index)?;
            eprintln!("merged BRB1 {} {:?}", z.len(), t.elapsed());
        }
        Ok(())
    }

    #[test]
    fn block_round_trip_and_truncation() -> Result<()> {
        let r = sample();
        let index = dota_review::report::index(&r);
        let bytes = blocks::encode(r, vec![], Some(index))?;
        assert!(blocks::decode(&bytes[..bytes.len() - 1]).is_err());
        let mut view = Viewer::new(blocks::decode(&bytes)?)?;
        assert_eq!(view.raw["player"]["gold"], 100);
        view.step(1);
        assert_eq!(view.raw["player"]["gold"], 101);
        Ok(())
    }
    fn sample() -> Report {
        serde_json::from_value(serde_json::json!({"version":1,"game_id":"dota2","id":"00000000-0000-0000-0000-000000000001","agent_version":"test","nickname":"","comment":"","created_ms":0,"summary":{"dota_match_id":"42","hero":"npc_dota_hero_sniper","mode":"All Pick","result":"Win","first_seen":0,"last_seen":1000},"cursor":{"packet_id":1,"requested_clock":30.},"packets":[{"id":1,"session_id":1,"received_ms":0,"clock":30.,"raw":{"hero":{"name":"npc_dota_hero_sniper","alive":true},"player":{"gold":100,"kills":5,"deaths":1,"assists":2,"gpm":400},"items":{"slot0":{"name":"item_boots"}}}},{"id":2,"session_id":1,"received_ms":1000,"clock":31.,"raw":{"hero":{"name":"npc_dota_hero_sniper","alive":true},"player":{"gold":101,"kills":6,"deaths":1,"assists":3,"gpm":405},"items":{"slot0":{"name":"item_boots"},"slot1":{"name":"item_blink"}}}}],"plans":[],"teammates":[],"chat":null,"timeline":{"heroes":["axe",null,null,null,null,"lina",null,null,null,null],"notes":[],"events":[],"tavern":[]}})).unwrap()
    }
    #[test]
    fn parallel_gzip_is_single_member_across_many_chunks_and_validates_crc() {
        let size = ParallelGzip::CHUNK * 4 + 123;
        let mut state = 0x10203040u32;
        let data: Vec<u8> = (0..size)
            .map(|i| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                if i % 4 == 0 {
                    state as u8
                } else {
                    (i % 251) as u8
                }
            })
            .collect();
        let mut gzip = ParallelGzip::new(flate2::Compression::fast(), 4);
        for chunk in data.chunks(8191) {
            gzip.write_all(chunk).unwrap();
        }
        let bytes = gzip.finish().unwrap();
        let mut decoded = Vec::new();
        flate2::bufread::GzDecoder::new(bytes.as_slice())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, data);
        let mut corrupt = bytes.clone();
        let n = corrupt.len();
        corrupt[n - 8] ^= 0x01;
        assert!(
            flate2::bufread::GzDecoder::new(corrupt.as_slice())
                .read_to_end(&mut Vec::new())
                .is_err()
        );
    }
    #[test]
    fn compression_progress_tracks_written_bytes_and_keeps_wire_compatible() {
        let progress = AtomicU8::new(65);
        let mut writer = ProgressWriter {
            inner: Vec::new(),
            done: 0,
            expected: 100,
            progress: Some(&progress),
        };
        writer.write_all(&[0; 25]).unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), 72);
        writer.write_all(&[0; 25]).unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), 79);
        writer.write_all(&[0; 100]).unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), 93);
        let report = sample();
        let compressed = encode_share_with_progress(&report, Some(&progress)).unwrap();
        assert_eq!(progress.load(Ordering::Relaxed), 94);
        assert_eq!(
            serde_json::to_value(report).unwrap(),
            serde_json::to_value(dk2b_report_wire::decode(&compressed).unwrap()).unwrap()
        );
    }
    #[test]
    fn prepared_export_reused_only_for_same_recording_and_cursor() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("prepared.dotamatch");
        let bytes = encode_share(&sample()).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let key = ShareKey {
            db: tmp.path().join("matches.sqlite3"),
            id: 1,
            first_seen: 0,
            last_seen: 1000,
            packets: 2,
            result: "Win".into(),
            replay: crate::model::OfflineReplayStatus::Ready,
            source_bytes: Some(2000),
            cursor: crate::model::ReviewCursor {
                packet_id: 1,
                requested_clock: Some(30.),
            },
        };
        let prepared = PreparedShare {
            key: key.clone(),
            draft: draft(&sample(), path.clone(), &[]).unwrap(),
            inventory: None,
            bytes: bytes.len() as u64,
            modified: path.metadata().unwrap().modified().unwrap(),
        };
        assert!(prepared.usable(&key));
        let mut changed = key.clone();
        changed.cursor.packet_id = 2;
        assert!(!prepared.usable(&changed));
        changed = key.clone();
        changed.replay = crate::model::OfflineReplayStatus::Processing;
        assert!(!prepared.usable(&changed));
        changed = key.clone();
        changed.source_bytes = Some(3000);
        assert!(!prepared.usable(&changed));
        std::fs::write(&path, b"changed").unwrap();
        assert!(!prepared.usable(&key));
        std::fs::remove_file(path).unwrap();
        assert!(!prepared.usable(&key));
    }
    #[test]
    fn inventory_preview_only_emits_observed_delta_events() {
        let mut preview = PreviewSeries::default();
        for (t, items) in [
            (0., serde_json::json!({"slot0":{"name":"item_boots"}})),
            (30., serde_json::json!({"slot0":{"name":"item_boots"}})),
            (31., serde_json::json!({"slot1":{"name":"item_blink"}})),
            (60., serde_json::json!({"slot0":{"name":"empty"}})),
            (61., serde_json::json!({})),
        ] {
            preview.observe(
                Some(t),
                &serde_json::json!({"player":{"gpm":350,"xpm":500},"items":items}),
            );
        }
        let (series, inventory) = preview.finish_with_inventory();
        assert_eq!(series.len(), 2);
        let inventory = inventory.unwrap().with_art(&[]).unwrap();
        assert_eq!(inventory.items.len(), 2);
        assert_eq!(
            inventory.changes,
            vec![(0, 0, Some(0)), (31_000, 1, Some(1)), (60_000, 0, None)]
        );
        assert!(serde_json::to_vec(&inventory).unwrap().len() < 8192);
    }
    #[test]
    fn compact_preview_stored_size_and_gzip_keep_existing_v1_decoder() {
        let mut preview = PreviewSeries::default();
        for i in 0..300 {
            preview.observe(
                Some(i as f64),
                &serde_json::json!({"player":{"gpm":350+i,"xpm":500+i}}),
            );
        }
        let series = preview.finish();
        assert_eq!(series.len(), 2);
        assert_eq!(series[0].points.len(), 64);
        assert_eq!(series[0].points.first(), Some(&(30_000, 380)));
        assert_eq!(series[0].points.last(), Some(&(299_000, 649)));
        let report = sample();
        let bytes = encode_share(&report).unwrap();
        let decoded = dk2b_report_wire::decode(&bytes).unwrap();
        assert_eq!(
            serde_json::to_value(&report).unwrap(),
            serde_json::to_value(decoded).unwrap()
        );
        let path = PathBuf::from("match.dotamatch");
        let card = draft_with_preview(&report, path, &[], series, Some(12_300_000)).unwrap();
        assert!(
            card.stats
                .contains(&("Stored recording".into(), "12.3 MB".into()))
        );
        assert!(serde_json::to_vec(&card).unwrap().len() < 16 * 1024);
        assert!(card.cells.len() <= 7 && card.series.len() <= 2);
    }

    #[test]
    #[ignore = "synthetic timing comparison; run explicitly"]
    fn synthetic_enriched_share_compression_benchmark() {
        use std::time::Instant;
        let mut report = sample();
        report.packets.clear();
        // 4,000 repeated enriched frames, 10 heroes with slowly changing
        // attributes and item slots. No real matches are read by this test.
        for i in 1..=4_000i64 {
            let heroes: Vec<_> = (0..10).map(|p| {
                let items: Vec<_> = (0..6).map(|slot|serde_json::json!({"name":format!("item_{p}_{slot}"),"charges":(i/(slot+1))%10,"cooldown":i%17})).collect();
                let abilities: Vec<_> = (0..6).map(|slot|serde_json::json!({"name":format!("ability_{p}_{slot}"),"level":(i/250).min(4),"cooldown":i%29})).collect();
                serde_json::json!({"hero":format!("npc_dota_hero_{p}"),"position":[(i*7919+p*19)%12000,(i*1193+p*47)%12000],"health":1500+i%51,"mana":650+i%43,"items":items,"abilities":abilities})
            }).collect();
            let raw = serde_json::json!({"hero":{"name":"npc_dota_hero_sniper"},"player":{"gpm":350+i%300,"xpm":550+i%150},"allplayers":heroes});
            report.packets.push(dk2b_report_types::Packet {
                id: i,
                session_id: 1,
                received_ms: i * 250,
                clock: Some(i as f64 / 4.),
                raw: serde_json::value::RawValue::from_string(raw.to_string()).unwrap(),
            });
        }
        report.summary.last_seen = 1_000_000;
        let start = Instant::now();
        let best = dk2b_report_wire::encode(&report).unwrap();
        let best_time = start.elapsed();
        let start = Instant::now();
        let fast = encode_share(&report).unwrap();
        let fast_time = start.elapsed();
        let expected = serde_json::to_vec(&report).unwrap();
        assert_eq!(
            serde_json::to_vec(&dk2b_report_wire::decode(&fast).unwrap()).unwrap(),
            expected
        );
        println!(
            "synthetic expanded {} bytes, level9 {} bytes {:?}, balanced {} bytes {:?}",
            expected.len(),
            best.len(),
            best_time,
            fast.len(),
            fast_time
        );
    }

    #[test]
    fn shared_match_offer_metadata_matches_observed_recording_without_fabricated_icons() {
        let tmp = tempfile::tempdir().unwrap();
        let card = draft(
            &sample(),
            tmp.path().join("one.dotamatch"),
            &[tmp.path().to_owned()],
        )
        .unwrap();
        assert!(card.title.contains("Sniper"));
        assert!(card.stats.iter().any(|(k, v)| k == "K/D/A" && v == "6/1/3"));
        assert!(card.cells.iter().any(|c| c.value == "Blink"));
        assert!(
            card.cells
                .iter()
                .all(|c| matches!(c.label.as_str(), "Hero" | "Item"))
        );
        assert!(card.title.contains("Win"));
        assert!(card.cells.iter().all(|c| c.icon_png.is_none()));
        assert!(card.cells.len() <= 6);
        assert_eq!(card.series.len(), 2);
        assert_eq!(card.series[0].label, "GPM");
        assert_eq!(card.series[0].points, vec![(0, 400), (1000, 405)]);
        assert_eq!(card.series[1].label, "Kills");
        assert_eq!(card.series[1].points, vec![(0, 5), (1000, 6)]);
    }
    #[test]
    fn shared_match_indexed_icon_uses_bounded_png() {
        let art = image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(144, 96, |x, y| {
            image::Rgba([(x * 7) as u8, (y * 13) as u8, ((x + y) * 5) as u8, 255])
        }));
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("heroes")).unwrap();
        art.save(root.path().join("heroes/test.png")).unwrap();
        let data = tiny_icon(&[root.path().to_owned()], "heroes", "test").unwrap();
        assert!(data.len() <= 680);
        let decoded = image::load_from_memory_with_format(&data, image::ImageFormat::Png).unwrap();
        assert!(decoded.width() <= 32 && decoded.height() <= 32 && decoded.width() >= 20);
    }
    #[test]
    fn preview_uses_both_measured_rates_and_all_six_inventory_slots() {
        let mut data = serde_json::to_value(sample()).unwrap();
        for packet in data["packets"].as_array_mut().unwrap() {
            packet["raw"]["player"]["xpm"] = serde_json::json!(480);
        }
        let items = data["packets"][1]["raw"]["items"].as_object_mut().unwrap();
        for (i, name) in [
            "item_boots",
            "item_blink",
            "item_maelstrom",
            "item_dragon_lance",
            "item_black_king_bar",
            "item_manta",
        ]
        .into_iter()
        .enumerate()
        {
            items.insert(format!("slot{i}"), serde_json::json!({"name":name}));
        }
        let report: Report = serde_json::from_value(data).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let card = draft(&report, temp.path().join("test.dotamatch"), &[]).unwrap();
        assert_eq!(
            card.series
                .iter()
                .map(|s| s.label.as_str())
                .collect::<Vec<_>>(),
            vec!["GPM", "XPM"]
        );
        assert_eq!(card.cells.iter().filter(|c| c.label == "Item").count(), 6);
        assert_eq!(card.cells.len(), 7);
    }

    #[test]
    fn shared_match_inbox_is_bounded_and_read_only_with_real_seek() {
        let inbox = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let path = inbox.path().join("match.dotamatch");
        let encoded = dk2b_report_wire::encode(&sample()).unwrap();
        std::fs::write(&path, &encoded).unwrap();
        let outside = other.path().join("outside.dotamatch");
        std::fs::write(&outside, &encoded).unwrap();
        assert!(read_inbox(&outside, inbox.path()).is_err());
        let bad = inbox.path().join("bad.dotamatch");
        std::fs::write(&bad, b"not-a-match").unwrap();
        assert!(read_inbox(&bad, inbox.path()).is_err());
        let mut view = Viewer::new(read_inbox(&path, inbox.path()).unwrap()).unwrap();
        assert_eq!(view.raw["player"]["gold"], 100);
        view.seek_millis(1000);
        assert_eq!(view.raw["player"]["gold"], 101);
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640., 480.),
                )),
                ..Default::default()
            },
            |ctx| view.draw(ctx),
        );
        assert_eq!(std::fs::read(&path).unwrap(), encoded);
        assert!(!inbox.path().join("matches.sqlite3").exists());
    }
}
