//! Files written by other software: LASzip through laspy, and copclib. All hold the same 400 points.

#![allow(clippy::expect_used)]

use oxigeo_copc::{BoundingBox3D, CopcReader, PointReader, RawPoint};

/// Point `i` as the files were made: a grid of 20 x 20 with a pattern of heights.
fn expected(i: i32) -> RawPoint {
    RawPoint {
        x: (i % 20) * 500,
        y: (i / 20) * 500,
        z: 10_000 + (i * 37) % 211,
        classification: if i % 5 == 0 { 2 } else { 1 },
        withheld: i % 50 == 0,
    }
}

fn read(bytes: &[u8]) -> Vec<RawPoint> {
    let reader = PointReader::new(bytes).expect("header");
    let (scale, offset) = reader.transform();
    assert_eq!(scale, [0.001; 3]);
    assert_eq!(offset, [-35_000.0, -7_000.0, 0.0]);
    let mut points = Vec::new();
    let n = reader.for_each(None, |p| points.push(p)).expect("points");
    assert_eq!(n, points.len() as u64);
    points
}

#[test]
fn las_and_laz_of_every_common_format() {
    let all: Vec<RawPoint> = (0..400).map(expected).collect();
    for (name, bytes, format) in [
        ("1.2 pf3", &include_bytes!("data/v2_pf3.las")[..], 3),
        ("1.4 pf6", include_bytes!("data/v4_pf6.las"), 6),
        ("1.2 pf0 laz", include_bytes!("data/v2_pf0.laz"), 0),
        ("1.2 pf1 laz", include_bytes!("data/v2_pf1.laz"), 1),
        ("1.2 pf3 laz", include_bytes!("data/v2_pf3.laz"), 3),
        ("1.3 pf2 laz", include_bytes!("data/v3_pf2.laz"), 2),
        ("1.4 pf6 laz", include_bytes!("data/v4_pf6.laz"), 6),
        ("1.4 pf7 laz", include_bytes!("data/v4_pf7.laz"), 7),
        ("1.4 pf8 laz", include_bytes!("data/v4_pf8.laz"), 8),
    ] {
        assert_eq!(read(bytes), all, "{name}");
        let reader = PointReader::new(bytes).expect("header");
        assert_eq!(reader.header().point_data_format_id, format, "{name}");
        assert_eq!(reader.is_compressed(), name.ends_with("laz"), "{name}");
    }
}

const COPC: &[u8] = include_bytes!("data/octree.copc.laz");
/// The same points with the four children in a hierarchy page of their own each.
const PAGES: &[u8] = include_bytes!("data/pages.copc.laz");

fn sorted(mut points: Vec<RawPoint>) -> Vec<RawPoint> {
    points.sort_by_key(|p| (p.y, p.x));
    points
}

#[test]
fn copc_as_a_whole_and_by_region() {
    for file in [COPC, PAGES] {
        whole_and_region(file);
    }
}

fn whole_and_region(file: &[u8]) {
    let all: Vec<RawPoint> = (0..400).map(expected).collect();
    assert_eq!(sorted(read(file)), all);

    let reader = PointReader::new(file).expect("header");
    assert!(reader.copc_info().is_some());
    let mut part = Vec::new();
    // The south-west corner: the root node and one of its four children.
    let region = [-35_000.0, -7_000.0, -34_999.0, -6_999.0];
    let n = reader
        .for_each(Some(region), |p| part.push(p))
        .expect("points");
    assert!(n > 134 && n < 300, "{n} points");
    for p in all.iter().filter(|p| p.x <= 1000 && p.y <= 1000) {
        assert!(part.contains(p), "{p:?}");
    }
    assert!(part.iter().all(|p| all.contains(p)));
}

/// The hierarchy is an extended VLR and the points have format 6, as in every COPC file.
#[test]
fn the_copc_reader_reads_real_files() {
    for file in [COPC, PAGES] {
        copc_reader(file);
    }
}

fn copc_reader(file: &[u8]) {
    let reader = CopcReader::from_bytes(file).expect("open");
    let points = reader.all_points().expect("points");
    assert_eq!(points.len(), 400);
    let corner =
        BoundingBox3D::new(-35_000.1, -7_000.1, 0.0, -34_998.9, -6_998.9, 100.0).expect("bounds");
    let corner = reader.query_points_in_bbox(&corner).expect("query");
    assert_eq!(corner.len(), 9);
}

#[test]
fn damaged_files_are_errors() {
    for bytes in [
        &include_bytes!("data/v2_pf3.las")[..],
        include_bytes!("data/v2_pf3.laz"),
        include_bytes!("data/v4_pf6.laz"),
        COPC,
    ] {
        for end in [0, 100, 226, 300, bytes.len() / 2] {
            let failed = PointReader::new(&bytes[..end])
                .and_then(|r| r.for_each(None, |_| {}))
                .is_err();
            assert!(failed, "{end} of {} bytes", bytes.len());
        }
    }
}
