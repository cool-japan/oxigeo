//! Visualization modules for web-based 3D mapping
//!
//! This module provides support for:
//! - 3D Tiles (Cesium) format
//! - Tileset JSON generation
//! - B3DM (Batched 3D Model) tiles
//! - PNTS (Point Cloud) tiles
//! - Hierarchical LOD structures

pub mod b3dm;
#[cfg(feature = "tiles3d")]
pub mod tiles3d;
pub mod tileset;

// Re-exports
pub use b3dm::{B3dm, Glb};
#[cfg(feature = "tiles3d")]
pub use tiles3d::{TilesetOptions, create_3d_tileset, write_3d_tiles};
pub use tileset::{Asset, BoundingVolume, Refinement, Tile, TileContent, Tileset};
