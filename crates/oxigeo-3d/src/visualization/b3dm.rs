//! B3DM (Batched 3D Model) and GLB container readers
//!
//! Zero-copy views over in-memory tiles. The glTF payload is exposed as its raw
//! JSON document plus the binary chunk rather than through a full glTF importer:
//! real-world tiles (PLATEAU, for example) list `CESIUM_RTC`,
//! `KHR_draco_mesh_compression` and `EXT_texture_webp` in `extensionsRequired`,
//! which a validating importer rejects outright.

use crate::error::{Error, Result};
use serde_json::Value;

const B3DM_MAGIC: &[u8] = b"b3dm";
const B3DM_HEADER_LEN: usize = 28;
const GLB_MAGIC: &[u8] = b"glTF";
const GLB_HEADER_LEN: usize = 12;
const GLB_CHUNK_JSON: u32 = 0x4E4F_534A;
const GLB_CHUNK_BIN: u32 = 0x004E_4942;

fn malformed(what: &str) -> Error {
    Error::Gltf(format!("malformed tile: {what}"))
}

fn read_u32(data: &[u8], offset: usize) -> Result<u32> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| malformed("offset overflow"))?;
    let bytes: [u8; 4] = data
        .get(offset..end)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| malformed("truncated header"))?;
    Ok(u32::from_le_bytes(bytes))
}

/// Splits `len` bytes off the front of `data`.
fn take<'a>(data: &mut &'a [u8], len: usize, what: &str) -> Result<&'a [u8]> {
    if len > data.len() {
        return Err(malformed(what));
    }
    let (head, tail) = data.split_at(len);
    *data = tail;
    Ok(head)
}

/// A parsed B3DM tile borrowing from the source buffer
#[derive(Debug, Clone, Copy)]
pub struct B3dm<'a> {
    /// Feature table JSON (may be padded with trailing spaces)
    pub feature_table_json: &'a [u8],
    /// Feature table binary body
    pub feature_table_binary: &'a [u8],
    /// Batch table JSON (may be padded with trailing spaces)
    pub batch_table_json: &'a [u8],
    /// Batch table binary body
    pub batch_table_binary: &'a [u8],
    /// Embedded binary glTF
    pub glb: &'a [u8],
}

impl<'a> B3dm<'a> {
    /// Parse a B3DM tile
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if !data.starts_with(B3DM_MAGIC) {
            return Err(malformed("bad b3dm magic"));
        }
        let version = read_u32(data, 4)?;
        if version != 1 {
            return Err(Error::Unsupported(format!("b3dm version {version}")));
        }
        let total = read_u32(data, 8)? as usize;
        let ft_json = read_u32(data, 12)? as usize;
        let ft_bin = read_u32(data, 16)? as usize;
        let bt_json = read_u32(data, 20)? as usize;
        let bt_bin = read_u32(data, 24)? as usize;
        let mut body = data
            .get(B3DM_HEADER_LEN..total)
            .ok_or_else(|| malformed("truncated b3dm"))?;
        Ok(Self {
            feature_table_json: take(&mut body, ft_json, "feature table JSON")?,
            feature_table_binary: take(&mut body, ft_bin, "feature table binary")?,
            batch_table_json: take(&mut body, bt_json, "batch table JSON")?,
            batch_table_binary: take(&mut body, bt_bin, "batch table binary")?,
            glb: body,
        })
    }

    /// Feature table as JSON (an empty object when absent)
    pub fn feature_table(&self) -> Result<Value> {
        if self.feature_table_json.is_empty() {
            return Ok(Value::Object(serde_json::Map::new()));
        }
        Ok(serde_json::from_slice(self.feature_table_json)?)
    }

    /// Batch table as JSON (an empty object when absent)
    pub fn batch_table(&self) -> Result<Value> {
        if self.batch_table_json.is_empty() {
            return Ok(Value::Object(serde_json::Map::new()));
        }
        Ok(serde_json::from_slice(self.batch_table_json)?)
    }

    /// `RTC_CENTER` from the feature table, inline or in the binary body
    pub fn rtc_center(&self) -> Result<Option<[f64; 3]>> {
        let table = self.feature_table()?;
        let Some(entry) = table.get("RTC_CENTER") else {
            return Ok(None);
        };
        if let Some(values) = entry.as_array() {
            return Ok(vec3(values));
        }
        let offset = entry
            .get("byteOffset")
            .and_then(Value::as_u64)
            .and_then(|o| usize::try_from(o).ok())
            .ok_or_else(|| malformed("RTC_CENTER"))?;
        let mut out = [0.0; 3];
        for (i, slot) in out.iter_mut().enumerate() {
            let at = offset
                .checked_add(i * 4)
                .ok_or_else(|| malformed("RTC_CENTER offset"))?;
            *slot = f64::from(f32::from_bits(read_u32(self.feature_table_binary, at)?));
        }
        Ok(Some(out))
    }
}

fn vec3(values: &[Value]) -> Option<[f64; 3]> {
    match values {
        [x, y, z] => Some([x.as_f64()?, y.as_f64()?, z.as_f64()?]),
        _ => None,
    }
}

/// A parsed GLB container
#[derive(Debug, Clone)]
pub struct Glb<'a> {
    /// The glTF JSON document
    pub json: Value,
    /// The binary chunk (empty when absent)
    pub bin: &'a [u8],
}

impl<'a> Glb<'a> {
    /// Parse a GLB container (glTF 2.0)
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if !data.starts_with(GLB_MAGIC) {
            return Err(malformed("bad glb magic"));
        }
        let version = read_u32(data, 4)?;
        if version != 2 {
            return Err(Error::Unsupported(format!("glb version {version}")));
        }
        let total = read_u32(data, 8)? as usize;
        let mut body = data
            .get(GLB_HEADER_LEN..total)
            .ok_or_else(|| malformed("truncated glb"))?;
        let mut json = None;
        let mut bin: &[u8] = &[];
        while body.len() >= 8 {
            let len = read_u32(body, 0)? as usize;
            let kind = read_u32(body, 4)?;
            take(&mut body, 8, "chunk header")?;
            let chunk = take(&mut body, len, "chunk")?;
            match kind {
                GLB_CHUNK_JSON if json.is_none() => json = Some(serde_json::from_slice(chunk)?),
                GLB_CHUNK_BIN if bin.is_empty() => bin = chunk,
                _ => {}
            }
        }
        Ok(Self {
            json: json.ok_or_else(|| malformed("missing JSON chunk"))?,
            bin,
        })
    }

    /// Bytes of a buffer view that lives in the binary chunk
    pub fn buffer_view(&self, index: usize) -> Result<&'a [u8]> {
        let view = self
            .json
            .get("bufferViews")
            .and_then(|v| v.get(index))
            .ok_or_else(|| malformed("bufferView index"))?;
        let field = |name: &str| {
            view.get(name)
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
        };
        if field("buffer").unwrap_or(0) != 0 {
            return Err(Error::Unsupported("external glTF buffer".to_string()));
        }
        let start = field("byteOffset").unwrap_or(0);
        let len = field("byteLength").ok_or_else(|| malformed("bufferView length"))?;
        start
            .checked_add(len)
            .and_then(|end| self.bin.get(start..end))
            .ok_or_else(|| malformed("bufferView range"))
    }

    /// `CESIUM_RTC` centre, when present
    pub fn cesium_rtc_center(&self) -> Option<[f64; 3]> {
        self.json
            .pointer("/extensions/CESIUM_RTC/center")
            .and_then(Value::as_array)
            .and_then(|v| vec3(v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(GLB_MAGIC);
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&((12 + 8 + json.len() + 8 + bin.len()) as u32).to_le_bytes());
        for (kind, body) in [(GLB_CHUNK_JSON, json.as_bytes()), (GLB_CHUNK_BIN, bin)] {
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(body);
        }
        out
    }

    fn b3dm(feature: &str, feature_bin: &[u8], batch: &str, glb: &[u8]) -> Vec<u8> {
        let total = 28 + feature.len() + feature_bin.len() + batch.len() + glb.len();
        let mut out = B3DM_MAGIC.to_vec();
        for v in [
            1,
            total,
            feature.len(),
            feature_bin.len(),
            batch.len(),
            0usize,
        ] {
            out.extend_from_slice(&(v as u32).to_le_bytes());
        }
        out.extend_from_slice(feature.as_bytes());
        out.extend_from_slice(feature_bin);
        out.extend_from_slice(batch.as_bytes());
        out.extend_from_slice(glb);
        out
    }

    #[test]
    fn parses_tables_rtc_and_buffer_views() {
        let g = glb(
            r#"{"extensions":{"CESIUM_RTC":{"center":[1,2,3]}},"bufferViews":[{"byteOffset":1,"byteLength":2}]}"#,
            &[9, 8, 7, 6],
        );
        let mut rtc = Vec::new();
        for v in [4.0f32, 5.0, 6.0] {
            rtc.extend_from_slice(&v.to_le_bytes());
        }
        let tile = b3dm(
            r#"{"BATCH_LENGTH":2,"RTC_CENTER":{"byteOffset":0}}  "#,
            &rtc,
            r#"{"h":[1,2]} "#,
            &g,
        );
        let parsed = B3dm::parse(&tile).expect("valid b3dm");
        assert_eq!(parsed.rtc_center().expect("rtc"), Some([4.0, 5.0, 6.0]));
        assert_eq!(parsed.batch_table().expect("batch")["h"][1], 2);
        let glb = Glb::parse(parsed.glb).expect("valid glb");
        assert_eq!(glb.cesium_rtc_center(), Some([1.0, 2.0, 3.0]));
        assert_eq!(glb.buffer_view(0).expect("view"), &[8, 7]);
        assert!(glb.buffer_view(1).is_err());
    }

    #[test]
    fn truncation_never_panics() {
        let tile = b3dm(
            r#"{"BATCH_LENGTH":0} "#,
            &[],
            "",
            &glb(r#"{"bufferViews":[]}"#, &[0; 4]),
        );
        for n in 0..tile.len() {
            assert!(B3dm::parse(&tile[..n]).is_err(), "prefix {n}");
        }
        let inner = B3dm::parse(&tile).expect("valid").glb;
        for n in 0..inner.len() {
            assert!(Glb::parse(&inner[..n]).is_err(), "glb prefix {n}");
        }
    }

    #[test]
    fn tileset_reads_transform_url_alias_and_lowercase_refine() {
        let json = br#"{"asset":{"version":"1.0"},"geometricError":9,
            "root":{"boundingVolume":{"sphere":[0,0,0,1]},"geometricError":5,"refine":"add",
            "transform":[1,0,0,0,0,1,0,0,0,0,1,0,7,8,9,1],"content":{"url":"a.b3dm"}}}"#;
        let set = crate::visualization::Tileset::from_slice(json).expect("tileset");
        assert_eq!(set.root.transform.map(|m| m[12]), Some(7.0));
        assert_eq!(set.root.content.map(|c| c.uri), Some("a.b3dm".to_string()));
        assert_eq!(set.root.refine, Some(crate::visualization::Refinement::Add));
    }
}
