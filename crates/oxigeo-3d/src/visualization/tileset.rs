//! 3D Tiles tileset model (`tileset.json`)
//!
//! Pure data model with no dependency on the mesh or point-cloud modules, so a
//! streaming client can use it with only the `tiles3d-read` feature enabled.

use crate::bounds::Bounds3d;
use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

/// 3D Tiles asset information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Asset {
    /// Version (must be "1.0")
    pub version: String,
    /// Optional tileset version
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tileset_version: Option<String>,
    /// Optional generator
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generator: Option<String>,
}

impl Default for Asset {
    fn default() -> Self {
        Self {
            version: "1.0".to_string(),
            tileset_version: None,
            generator: Some("OxiGeo 3D".to_string()),
        }
    }
}

/// Bounding volume types
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BoundingVolume {
    /// Box (center_x, center_y, center_z, half_x_axis, half_y_axis, half_z_axis, ...)
    Box(Vec<f64>),
    /// Region (west, south, east, north, min_height, max_height)
    Region(Vec<f64>),
    /// Sphere (center_x, center_y, center_z, radius)
    Sphere(Vec<f64>),
}

impl BoundingVolume {
    /// Create a box bounding volume from bounds
    pub fn from_bounds(bounds: &Bounds3d) -> Self {
        let center_x = (bounds.min_x + bounds.max_x) / 2.0;
        let center_y = (bounds.min_y + bounds.max_y) / 2.0;
        let center_z = (bounds.min_z + bounds.max_z) / 2.0;

        let half_x = (bounds.max_x - bounds.min_x) / 2.0;
        let half_y = (bounds.max_y - bounds.min_y) / 2.0;
        let half_z = (bounds.max_z - bounds.min_z) / 2.0;

        BoundingVolume::Box(vec![
            center_x, center_y, center_z, half_x, 0.0, 0.0, 0.0, half_y, 0.0, 0.0, 0.0, half_z,
        ])
    }

    /// Create a sphere bounding volume
    pub fn sphere(center_x: f64, center_y: f64, center_z: f64, radius: f64) -> Self {
        BoundingVolume::Sphere(vec![center_x, center_y, center_z, radius])
    }
}

/// Refinement strategy
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Refinement {
    /// Replace parent tile with child tiles
    #[serde(alias = "replace")]
    Replace,
    /// Add child tiles to parent tile
    #[serde(alias = "add")]
    Add,
}

/// Tile content reference
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TileContent {
    /// URI of the tile content
    ///
    /// Pre-1.0 tilesets (still found in the wild) spell this member `url`.
    #[serde(alias = "url")]
    pub uri: String,
    /// Optional bounding volume (tighter than tile bounding volume)
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "boundingVolume")]
    pub bounding_volume: Option<BoundingVolume>,
}

/// 3D Tile
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tile {
    /// Bounding volume
    pub bounding_volume: BoundingVolume,
    /// Geometric error (in meters)
    pub geometric_error: f64,
    /// Optional refinement strategy
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refine: Option<Refinement>,
    /// Optional content
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<TileContent>,
    /// Optional child tiles
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<Tile>>,
    /// Optional viewer request volume
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewer_request_volume: Option<BoundingVolume>,
    /// Optional 4x4 column-major transform from this tile's local frame to its
    /// parent's frame (identity when absent)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<[f64; 16]>,
}

impl Tile {
    /// Create a new tile
    pub fn new(bounding_volume: BoundingVolume, geometric_error: f64) -> Self {
        Self {
            bounding_volume,
            geometric_error,
            refine: None,
            content: None,
            children: None,
            viewer_request_volume: None,
            transform: None,
        }
    }

    /// Set content
    pub fn with_content(mut self, uri: impl Into<String>) -> Self {
        self.content = Some(TileContent {
            uri: uri.into(),
            bounding_volume: None,
        });
        self
    }

    /// Set refinement
    pub fn with_refinement(mut self, refine: Refinement) -> Self {
        self.refine = Some(refine);
        self
    }

    /// Set the local-to-parent transform (4x4, column-major)
    pub fn with_transform(mut self, transform: [f64; 16]) -> Self {
        self.transform = Some(transform);
        self
    }

    /// Add child tiles
    pub fn with_children(mut self, children: Vec<Tile>) -> Self {
        self.children = Some(children);
        self
    }
}

/// 3D Tileset
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tileset {
    /// Asset information
    pub asset: Asset,
    /// Root tile
    pub root: Tile,
    /// Optional geometric error (default error for tileset)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geometric_error: Option<f64>,
}

impl Tileset {
    /// Create a new tileset
    pub fn new(root: Tile) -> Self {
        Self {
            asset: Asset::default(),
            root,
            geometric_error: None,
        }
    }

    /// Write tileset to JSON file
    pub fn write<P: AsRef<Path>>(&self, path: P) -> Result<()> {
        let file = File::create(path)?;
        let writer = BufWriter::new(file);
        serde_json::to_writer_pretty(writer, self)?;
        Ok(())
    }

    /// Parse a tileset from in-memory JSON bytes (e.g. an HTTP response body)
    ///
    /// A leading UTF-8 byte order mark is tolerated.
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        Ok(serde_json::from_slice(body)?)
    }

    /// Read tileset from JSON file
    pub fn read<P: AsRef<Path>>(path: P) -> Result<Self> {
        let file = File::open(path)?;
        let tileset = serde_json::from_reader(file)?;
        Ok(tileset)
    }
}
