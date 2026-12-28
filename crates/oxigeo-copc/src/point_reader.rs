//! Points of any LAS, LAZ or COPC file held in memory, one after the other.
//!
//! [`PointReader`] borrows the file and keeps one buffer of points, so its memory does not grow with the
//! file. Compressed points go through the `laz` crate, a LASzip in pure Rust that knows every point format.
//!
//! ```ignore
//! let reader = PointReader::new(&bytes)?;
//! let (scale, offset) = reader.transform();
//! reader.for_each(None, |p| {
//!     let x = f64::from(p.x) * scale[0] + offset[0];
//! })?;
//! ```

use crate::copc_vlr::{CopcInfo, Vlr};
use crate::crs_vlr::CrsInfo;
use crate::error::CopcError;
use crate::extended_vlr::{ExtendedVlr, parse_evlr_chain};
use crate::hierarchy::{HierarchyEntry, query_hierarchy_with_page_pointers};
use crate::las_header::LasHeader;
use crate::point::BoundingBox3D;
use crate::point_format::min_record_size;
use crate::vlr_chain;
use laz::laszip::{ChunkTable, LazVlr};
use laz::{DecompressionSelection, LasZipDecompressor};
use std::io::{Cursor, Seek, SeekFrom};

/// Points that are decompressed at a time.
const BUFFERED_POINTS: usize = 8192;

/// Position and class of a point as they are in the file: apply [`PointReader::transform`] to the position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawPoint {
    /// X before scale and offset.
    pub x: i32,
    /// Y before scale and offset.
    pub y: i32,
    /// Z before scale and offset.
    pub z: i32,
    /// ASPRS class: 2 = ground, 7 = low noise.
    pub classification: u8,
    /// Marked as deleted.
    pub withheld: bool,
}

/// A LAS, LAZ or COPC file held in memory.
pub struct PointReader<'a> {
    data: &'a [u8],
    header: LasHeader,
    vlrs: Vec<Vlr>,
    evlrs: Vec<ExtendedVlr>,
    copc: Option<CopcInfo>,
    compressed: bool,
}

impl<'a> PointReader<'a> {
    /// Reads the header and the variable length records.
    ///
    /// # Errors
    /// Returns [`CopcError`] for anything that is not a LAS file, and for damaged headers.
    pub fn new(data: &'a [u8]) -> Result<Self, CopcError> {
        let header = LasHeader::parse(data)?;
        let format = header.point_data_format_id;
        let record = usize::from(header.point_data_record_length);
        if record < min_record_size(format)? {
            return Err(CopcError::InvalidFormat(format!(
                "Point records of {record} bytes are too short for format {format}"
            )));
        }
        if header.offset_to_point_data as usize > data.len() {
            return Err(CopcError::InvalidFormat(
                "The point data starts after the end of the file".into(),
            ));
        }
        for value in [
            header.scale_x,
            header.scale_y,
            header.scale_z,
            header.offset_x,
            header.offset_y,
            header.offset_z,
        ] {
            if !value.is_finite() {
                return Err(CopcError::InvalidFormat(
                    "Scale or offset is not a number".into(),
                ));
            }
        }
        let vlrs = vlr_chain::parse_vlrs(data, &header)?;
        // Extended records are optional metadata; a damaged chain costs the coordinate system only.
        let evlrs = parse_evlr_chain(data, header.start_of_first_evlr, header.number_of_evlrs)
            .unwrap_or_default();
        let compressed = laszip_record(&vlrs).is_some();
        // The two highest bits of the format mark compression.
        if !compressed && data[104] & 0xC0 != 0 {
            return Err(CopcError::InvalidFormat(
                "The points are compressed, but the LASzip record is missing".into(),
            ));
        }
        let copc = vlr_chain::find_copc_info(&vlrs).ok();
        Ok(Self {
            data,
            header,
            vlrs,
            evlrs,
            copc,
            compressed,
        })
    }

    /// The public header.
    pub fn header(&self) -> &LasHeader {
        &self.header
    }

    /// Whether the points are compressed (LAZ).
    pub fn is_compressed(&self) -> bool {
        self.compressed
    }

    /// The octree of a COPC file.
    pub fn copc_info(&self) -> Option<&CopcInfo> {
        self.copc.as_ref()
    }

    /// The records that describe the coordinate system, not interpreted.
    pub fn crs(&self) -> CrsInfo {
        crate::crs_vlr::extract_crs_info(&self.vlrs, &self.evlrs)
    }

    /// Scale and offset: `coordinate = raw * scale + offset`.
    pub fn transform(&self) -> ([f64; 3], [f64; 3]) {
        let h = &self.header;
        (
            [h.scale_x, h.scale_y, h.scale_z],
            [h.offset_x, h.offset_y, h.offset_z],
        )
    }

    /// Hands every point to `visit`, in the order of the file, and returns their number.
    ///
    /// With a `region` (`[min x, min y, max x, max y]`), a COPC file is only decompressed where its
    /// octree meets the region. This is a coarse selection: points outside can come too, and files
    /// without an octree always give all their points.
    ///
    /// # Errors
    /// Returns [`CopcError`] when the points end early or the compressed data is damaged. `visit` has
    /// then seen the points before the fault.
    pub fn for_each(
        &self,
        region: Option<[f64; 4]>,
        mut visit: impl FnMut(RawPoint),
    ) -> Result<u64, CopcError> {
        let extended = self.header.point_data_format_id >= 6;
        let record_length = usize::from(self.header.point_data_record_length);
        let mut seen = 0u64;
        let mut each = |record: &[u8]| {
            seen += 1;
            visit(raw_point(record, extended));
        };
        let selection = DecompressionSelection::base()
            .decompress_z()
            .decompress_classification()
            .decompress_flags();
        if !self.compressed {
            let start = self.header.offset_to_point_data as usize;
            let points = usize::try_from(self.header.number_of_point_records)
                .ok()
                .and_then(|n| n.checked_mul(record_length))
                .and_then(|length| self.data.get(start..start.checked_add(length)?))
                .ok_or_else(|| {
                    CopcError::InvalidFormat(format!(
                        "The file ends before its {} points",
                        self.header.number_of_point_records
                    ))
                })?;
            points.chunks_exact(record_length).for_each(&mut each);
        } else if let (Some(info), Some([min_x, min_y, max_x, max_y])) = (&self.copc, region) {
            let bounds = BoundingBox3D {
                min_x,
                min_y,
                min_z: f64::NEG_INFINITY,
                max_x,
                max_y,
                max_z: f64::INFINITY,
            };
            let nodes = query_hierarchy_with_page_pointers(
                self.data,
                info,
                info.root_hier_offset,
                info.root_hier_size,
                &bounds,
            )?;
            decompress_nodes(
                self.data,
                &self.header,
                &self.vlrs,
                &nodes,
                selection,
                &mut each,
            )?;
        } else {
            let (mut source, _) = decompressor(self.data, &self.header, &self.vlrs, selection)?;
            decompress(
                &mut source,
                self.header.number_of_point_records,
                record_length,
                &mut each,
            )?;
        }
        Ok(seen)
    }
}

fn raw_point(record: &[u8], extended: bool) -> RawPoint {
    let at =
        |o: usize| i32::from_le_bytes([record[o], record[o + 1], record[o + 2], record[o + 3]]);
    let (classification, withheld) = if extended {
        (record[16], record[15] & 0x04 != 0)
    } else {
        (record[15] & 0x1F, record[15] & 0x80 != 0)
    };
    RawPoint {
        x: at(0),
        y: at(4),
        z: at(8),
        classification,
        withheld,
    }
}

fn laszip_record(vlrs: &[Vlr]) -> Option<&Vlr> {
    vlrs.iter()
        .find(|v| v.key.user_id == "laszip encoded" && v.key.record_id == 22204)
}

fn damaged(e: impl std::fmt::Display) -> CopcError {
    CopcError::LazDecoderError(e.to_string())
}

type Source<'a> = LasZipDecompressor<'a, Cursor<&'a [u8]>>;

fn decompressor<'a>(
    data: &'a [u8],
    header: &LasHeader,
    vlrs: &[Vlr],
    selection: DecompressionSelection,
) -> Result<(Source<'a>, LazVlr), CopcError> {
    let record = laszip_record(vlrs)
        .ok_or_else(|| CopcError::InvalidFormat("The LASzip record is missing".into()))?;
    let vlr = LazVlr::from_buffer(&record.data).map_err(damaged)?;
    if vlr.items_size() != u64::from(header.point_data_record_length) {
        return Err(CopcError::InvalidFormat(format!(
            "The LASzip record describes points of {} bytes, the header of {}",
            vlr.items_size(),
            header.point_data_record_length
        )));
    }
    let mut cursor = Cursor::new(data);
    cursor.seek(SeekFrom::Start(u64::from(header.offset_to_point_data)))?;
    let source = LasZipDecompressor::selective(cursor, vlr.clone(), selection).map_err(damaged)?;
    Ok((source, vlr))
}

fn decompress(
    source: &mut Source<'_>,
    count: u64,
    record_length: usize,
    each: &mut impl FnMut(&[u8]),
) -> Result<(), CopcError> {
    let mut buffer = vec![0u8; BUFFERED_POINTS * record_length];
    let mut left = count;
    while left > 0 {
        let n = usize::try_from(left)
            .unwrap_or(usize::MAX)
            .min(BUFFERED_POINTS);
        let part = &mut buffer[..n * record_length];
        source.decompress_many(part).map_err(damaged)?;
        part.chunks_exact(record_length).for_each(&mut *each);
        left -= n as u64;
    }
    Ok(())
}

/// Decompresses the chunks of the given octree nodes and hands every record to `each`.
pub(crate) fn decompress_nodes(
    data: &[u8],
    header: &LasHeader,
    vlrs: &[Vlr],
    nodes: &[HierarchyEntry],
    selection: DecompressionSelection,
    mut each: impl FnMut(&[u8]),
) -> Result<(), CopcError> {
    let (mut source, vlr) = decompressor(data, header, vlrs, selection)?;
    let start = u64::from(header.offset_to_point_data);
    let mut cursor = Cursor::new(data);
    cursor.seek(SeekFrom::Start(start))?;
    let table = ChunkTable::read_from(&mut cursor, &vlr).map_err(damaged)?;
    // Offset, first point and number of points of every chunk; in ascending order.
    let mut chunks = Vec::with_capacity(table.len());
    let mut offset = start + ChunkTable::OFFSET_SIZE as u64;
    let mut first = 0u64;
    for chunk in table.as_ref() {
        chunks.push((offset, first, chunk.point_count));
        offset = offset.saturating_add(chunk.byte_count);
        first = first.saturating_add(chunk.point_count);
    }
    let mut wanted = Vec::with_capacity(nodes.len());
    for node in nodes {
        let chunk = chunks
            .binary_search_by_key(&node.offset, |c| c.0)
            .map(|k| chunks[k])
            .ok()
            .filter(|c| i64::from(node.point_count) == i64::try_from(c.2).unwrap_or(-1))
            .ok_or_else(|| {
                CopcError::InvalidFormat(format!(
                    "The octree node at offset {} is no chunk of the file",
                    node.offset
                ))
            })?;
        wanted.push(chunk);
    }
    wanted.sort_unstable();
    let record_length = usize::from(header.point_data_record_length);
    for (_, first, count) in wanted {
        source.seek(first).map_err(damaged)?;
        decompress(&mut source, count, record_length, &mut each)?;
    }
    Ok(())
}
