use egui::TextureId;
use serde_json::Value;
pub struct MapBackground {
    pub texture: TextureId,
    pub min_x: f64,
    pub max_x: f64,
    pub min_y: f64,
    pub max_y: f64,
    pub label: String,
    pub approximate: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct WorldBounds {
    pub(crate) x0: f64,
    pub(crate) x1: f64,
    pub(crate) y0: f64,
    pub(crate) y1: f64,
}

impl WorldBounds {
    pub(crate) fn calibrated(background: Option<&MapBackground>) -> Self {
        background
            .map(|b| Self {
                x0: b.min_x,
                x1: b.max_x,
                y0: b.min_y,
                y1: b.max_y,
            })
            .filter(|b| {
                [b.x0, b.x1, b.y0, b.y1].iter().all(|v| v.is_finite()) && b.x0 < b.x1 && b.y0 < b.y1
            })
            .unwrap_or(Self {
                x0: -10000.,
                x1: 10000.,
                y0: -10000.,
                y1: 10000.,
            })
    }

    pub(crate) fn project(self, rect: egui::Rect, x: f64, y: f64) -> Option<egui::Pos2> {
        if !x.is_finite()
            || !y.is_finite()
            || x < self.x0
            || x > self.x1
            || y < self.y0
            || y > self.y1
        {
            return None;
        }
        Some(egui::pos2(
            rect.left() + rect.width() * ((x - self.x0) / (self.x1 - self.x0)) as f32,
            rect.top() + rect.height() * ((self.y1 - y) / (self.y1 - self.y0)) as f32,
        ))
    }
}

pub fn verified_build(raw: &Value) -> Option<&'static str> {
    crate::lanes::verified_742a_build(raw)
}
pub fn standard_map(raw: &Value) -> bool {
    raw["map"]["name"]
        .as_str()
        .is_none_or(|name| matches!(name, "dota" | "dota_8" | "start"))
        && raw["map"]["customgamename"]
            .as_str()
            .is_none_or(str::is_empty)
}
pub fn technical_label(raw: &Value) -> (String, String) {
    let build = raw["dk2b_game_version"]["client"]
        .as_str()
        .filter(|v| !v.is_empty());
    let label = match (verified_build(raw), build) {
        (Some(build), _) => format!("Dota 7.42a · {build}"),
        (_, Some(build)) => format!("Dota · {build}"),
        _ => "Dota · —".into(),
    };
    let detail = if let Some(build) = verified_build(raw) {
        format!("7.42 terrain reference / 7.42a build {build}")
    } else if standard_map(raw) {
        "Approximate 7.42 terrain reference when available; recorded build unverified".into()
    } else {
        "World-coordinate schematic (+/- 10000, not game terrain)".into()
    };
    (label, detail)
}

use egui::ColorImage;
use sha2::{Digest, Sha256};
pub const URL: &str = "https://raw.githubusercontent.com/whanyu1212/gem-dota/bb923cbba476abe38ae8bcfe49d28074698878f1/assets/maps/Game_map_7.42.jpg";
pub const SHA256: &str = "cbc9590038d44ccb024f20dae10be198750e12b4fd8264aa208835947273d698";
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;
pub const CACHE_NAME: &str = "terrain-742-cbc9590038d4.jpg";
pub const MIN_X: f64 = 7487. - 16384.;
pub const MAX_X: f64 = 25809. - 16384.;
pub const MIN_Y: f64 = 7693. - 16384.;
pub const MAX_Y: f64 = 26015. - 16384.;

pub fn hash_matches(bytes: &[u8]) -> bool {
    bytes.len() as u64 <= MAX_BYTES && format!("{:x}", Sha256::digest(bytes)) == SHA256
}

pub fn decode(bytes: &[u8]) -> anyhow::Result<ColorImage> {
    anyhow::ensure!(hash_matches(bytes), "Map reference fingerprint mismatch");
    let source = image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)?;
    // The published full frame is rectangular; the calibrated world window is
    // its centered square of side 2259. Crop, never stretch, then downsample
    // locally to limit GUI texture memory. Integer crop introduces <1 px error.
    anyhow::ensure!(
        source.width() == 2400 && source.height() == 2259,
        "Unexpected map dimensions"
    );
    let side = source.height();
    let square = source
        .crop_imm((source.width() - side) / 2, 0, side, side)
        .resize_exact(768, 768, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied(
        [square.width() as usize, square.height() as usize],
        square.as_raw(),
    ))
}

pub fn background(texture: TextureId, raw: &Value) -> Option<MapBackground> {
    if !standard_map(raw) {
        return None;
    }
    let build = verified_build(raw);
    Some(MapBackground {
        texture,
        min_x: MIN_X,
        max_x: MAX_X,
        min_y: MIN_Y,
        max_y: MAX_Y,
        label: build.map_or_else(
            || "7.42 reference map; recorded terrain may differ".into(),
            |build| format!("7.42 terrain reference / 7.42a build {build}"),
        ),
        approximate: build.is_none(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn standard_unknown_uses_labeled_reference_but_custom_maps_do_not() {
        let texture = TextureId::Managed(1);
        let unknown = serde_json::json!({"map":{"name":"dota"}});
        assert!(background(texture, &unknown).unwrap().approximate);
        let known = serde_json::json!({"map":{"name":"dota"},"dk2b_game_version":{"client":"7052","server":"7052","revision":"11365878"}});
        assert!(!background(texture, &known).unwrap().approximate);
        assert!(
            background(
                texture,
                &serde_json::json!({"map":{"name":"dota","customgamename":"arcade"}})
            )
            .is_none()
        );
    }
}
