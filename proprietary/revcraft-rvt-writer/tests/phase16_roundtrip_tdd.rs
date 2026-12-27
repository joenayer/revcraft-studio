#![forbid(unsafe_code)]

use revcraft_rvt_writer::{
    CategoryId, CompoundLayerSpec, ElementSpec, ElementTransformRecord, FeetBox, GeometryBody, LayerFunction, LevelSpec, MaterialSpec,
    RvtWriter, decode_element_transform_catalog, encode_element_transform_catalog, read_rvt_roundtrip, tessellate_cantilevered_slab_m,
    tessellate_curved_wall_m, tessellate_sloped_element_m,
};

fn elem(id: u32, category: CategoryId, min_m: [f64; 3], max_m: [f64; 3]) -> ElementSpec {
    ElementSpec { id, category, placed: true, bbox: FeetBox::from_meters(min_m, max_m).expect("bbox"), refs: vec![1001] }
}

#[test]
fn phase16_rvt_2026_multi_category_geometry_transform_material_roundtrip() {
    let mut w = RvtWriter::new_project(2026, "phase16_test.rvt");
    w.add_level(LevelSpec::from_meters(1001, "Level 1", 0.0).expect("level"));
    w.add_material(MaterialSpec { id: 3001, name: "Sandstone Masonry".to_string(), rgb: Some([188, 165, 134]), transparency: 0.0 });
    w.add_material(MaterialSpec { id: 3002, name: "Reinforced Concrete".to_string(), rgb: Some([180, 180, 178]), transparency: 0.0 });
    w.add_material(MaterialSpec { id: 3003, name: "Standing Seam Copper".to_string(), rgb: Some([130, 165, 145]), transparency: 0.0 });
    w.add_compound_type(
        9876,
        CategoryId::Wall,
        "Wall-Stone-300mm",
        vec![CompoundLayerSpec { function: LayerFunction::Structure, material_id: Some(3001), width_m: 0.30 }],
    );

    // Multi-category elements across Architecture (21), Structure (22), MEP (23)
    w.add_element(elem(2001, CategoryId::Wall, [0.0, 0.0, 0.0], [8.0, 0.3, 3.2]));
    w.add_element(elem(2002, CategoryId::Floor, [0.0, 0.0, 3.2], [10.0, 6.0, 3.5]));
    w.add_element(elem(2003, CategoryId::Roof, [0.0, 0.0, 6.4], [10.0, 6.0, 7.6]));
    w.add_element(elem(2004, CategoryId::Column, [1.0, 1.0, 0.0], [1.4, 1.4, 3.2]));
    w.add_element(elem(2005, CategoryId::Beam, [1.0, 1.0, 2.8], [6.0, 1.3, 3.2]));
    w.add_element(elem(2006, CategoryId::Pipe, [2.0, 2.0, 2.5], [7.0, 2.1, 2.6]));
    w.add_element(elem(2007, CategoryId::Duct, [2.0, 3.0, 2.6], [7.0, 3.4, 2.9]));
    w.assign_partition(2004, 22);
    w.assign_partition(2005, 22);
    w.assign_partition(2006, 23);
    w.assign_partition(2007, 23);

    // Curved wall, cantilevered slab, sloped roof transforms + materials
    w.add_element_transform(ElementTransformRecord {
        element_id: 2001,
        category: CategoryId::Wall,
        partition_id: 21,
        bbox_min_m: [0.0, 0.0, 0.0],
        bbox_max_m: [8.0, 0.3, 3.2],
        yaw_rad: 0.25,
        slope_deg: 0.0,
        arc_sagitta_m: 1.25,
        cantilever_m: 0.0,
        material_id: Some(3001),
        material_name: "Sandstone Masonry".to_string(),
    });
    w.add_element_transform(ElementTransformRecord {
        element_id: 2002,
        category: CategoryId::Floor,
        partition_id: 21,
        bbox_min_m: [0.0, 0.0, 3.2],
        bbox_max_m: [10.0, 6.0, 3.5],
        yaw_rad: 0.0,
        slope_deg: 0.0,
        arc_sagitta_m: 0.0,
        cantilever_m: 3.5,
        material_id: Some(3002),
        material_name: "Reinforced Concrete".to_string(),
    });
    w.add_element_transform(ElementTransformRecord {
        element_id: 2003,
        category: CategoryId::Roof,
        partition_id: 21,
        bbox_min_m: [0.0, 0.0, 6.4],
        bbox_max_m: [10.0, 6.0, 7.6],
        yaw_rad: 0.0,
        slope_deg: 18.0,
        arc_sagitta_m: 0.0,
        cantilever_m: 0.0,
        material_id: Some(3003),
        material_name: "Standing Seam Copper".to_string(),
    });

    let bytes = w.to_bytes().expect("serialize revit 2026 rvt");
    let rt = read_rvt_roundtrip(&bytes).expect("round-trip read revit 2026 rvt");

    assert_eq!(rt.revit_release, 2026);
    assert!(rt.elem_table_ids.contains(&9876), "compound_types ID must be present in /Global/ElemTable");
    assert_eq!(rt.partitions_read, vec![21, 22, 23]);
    assert_eq!(rt.elements.len(), 7);

    let wall = rt.elements.iter().find(|e| e.element_id == 2001).expect("wall 2001");
    assert_eq!(wall.category, CategoryId::Wall);
    assert_eq!(wall.partition_id, 21);
    assert!((wall.yaw_rad - 0.25).abs() < 1e-6);
    assert!((wall.arc_sagitta_m - 1.25).abs() < 1e-6);
    assert_eq!(wall.material_id, Some(3001));
    assert_eq!(wall.material_name, "Sandstone Masonry");
    assert!(matches!(wall.geometry, Some(GeometryBody::TriMesh { ref triangles, .. }) if triangles.len() >= 32));

    let slab = rt.elements.iter().find(|e| e.element_id == 2002).expect("slab 2002");
    assert!((slab.cantilever_m - 3.5).abs() < 1e-6);
    assert_eq!(slab.material_name, "Reinforced Concrete");
    assert!(matches!(slab.geometry, Some(GeometryBody::TriMesh { ref triangles, .. }) if triangles.len() >= 12));

    let roof = rt.elements.iter().find(|e| e.element_id == 2003).expect("roof 2003");
    assert!((roof.slope_deg - 18.0).abs() < 1e-6);
    assert_eq!(roof.material_name, "Standing Seam Copper");
    assert!(matches!(roof.geometry, Some(GeometryBody::TriMesh { ref triangles, .. }) if triangles.len() >= 8));

    let beam = rt.elements.iter().find(|e| e.element_id == 2005).expect("beam 2005");
    assert_eq!(beam.partition_id, 22);
    assert!(beam.geometry.is_some(), "standard beam must auto-emit clean-room GeometryTable entry");

    let duct = rt.elements.iter().find(|e| e.element_id == 2007).expect("duct 2007");
    assert_eq!(duct.partition_id, 23);
    assert!(duct.geometry.is_some(), "standard duct must auto-emit clean-room GeometryTable entry");
}

#[test]
fn phase16_rvt_2023_narrow_roundtrip_and_mesh_tessellation() {
    let mut w = RvtWriter::new_project(2023, "phase16_2023.rvt");
    w.add_level(LevelSpec::from_meters(1001, "Ground", 0.0).expect("level"));
    w.add_element(elem(2101, CategoryId::Wall, [0.0, 0.0, 0.0], [6.0, 0.25, 3.0]));
    let bytes = w.to_bytes().expect("serialize revit 2023 rvt");
    let rt = read_rvt_roundtrip(&bytes).expect("round-trip read revit 2023 rvt");
    assert_eq!(rt.revit_release, 2023);
    assert_eq!(rt.elements.len(), 1);
    assert_eq!(rt.elements[0].element_id, 2101);

    let curved = tessellate_curved_wall_m([0.0, 0.0, 0.0], [8.0, 0.3, 3.2], 0.0, 1.5);
    assert!(curved.len() >= 32);
    let sloped = tessellate_sloped_element_m([0.0, 0.0, 0.0], [6.0, 4.0, 2.0], 0.0, 20.0, true);
    assert!(sloped.len() >= 8);
    let cant = tessellate_cantilevered_slab_m([0.0, 0.0, 3.0], [10.0, 5.0, 3.4], 0.0, 3.0);
    assert!(cant.len() >= 12);

    // Verify positive signed volume (outward CCW normals) on all 3 tessellators
    let signed_vol = |tris: &[[[f64; 3]; 3]]| -> f64 {
        tris.iter()
            .map(|[a, b, c]| {
                let cx = b[1] * c[2] - b[2] * c[1];
                let cy = b[2] * c[0] - b[0] * c[2];
                let cz = b[0] * c[1] - b[1] * c[0];
                (a[0] * cx + a[1] * cy + a[2] * cz) / 6.0
            })
            .sum()
    };
    assert!(signed_vol(&curved) > 0.0, "curved wall must have outward CCW normals (vol={})", signed_vol(&curved));
    assert!(signed_vol(&sloped) > 0.0, "sloped roof must have outward CCW normals (vol={})", signed_vol(&sloped));
    assert!(signed_vol(&cant) > 0.0, "cantilevered slab must have outward CCW normals (vol={})", signed_vol(&cant));
}

#[test]
fn phase16_large_paged_stream_over_32kib_roundtrips_without_double_unpaging() {
    let mut w = RvtWriter::new_project(2026, "phase16_large_paged.rvt");
    w.add_level(LevelSpec::from_meters(1001, "Level 1", 0.0).expect("level"));
    // Create enough distinct elements & unique high-entropy material names so compressed
    // /Global/ElementTransformCatalog exceeds 32,768 bytes and triggers CFB paging.
    let count = 900u32;
    for i in 0..count {
        let id = 20_000 + i;
        let x = f64::from(i % 30) * 4.0;
        let y = f64::from(i / 30) * 4.0;
        w.add_element(elem(id, CategoryId::Wall, [x, y, 0.0], [x + 3.5, y + 0.3, 3.0]));
        w.add_element_transform(ElementTransformRecord {
            element_id: id,
            category: CategoryId::Wall,
            partition_id: 21,
            bbox_min_m: [x, y, 0.0],
            bbox_max_m: [x + 3.5, y + 0.3, 3.0],
            yaw_rad: (f64::from(i % 12) * 0.15),
            slope_deg: 0.0,
            arc_sagitta_m: 0.0,
            cantilever_m: 0.0,
            material_id: None,
            material_name: format!("Mat-{id:05}-{:016x}-{:016x}", u64::from(id).wrapping_mul(0x9e3779b97f4a7c15), u64::from(id ^ 0x5a5a)),
        });
    }
    let bytes = w.to_bytes().expect("serialize large paged rvt");
    let rt = read_rvt_roundtrip(&bytes).expect("round-trip read large paged rvt");
    assert_eq!(rt.elements.len(), count as usize);
    let last = rt.elements.iter().find(|e| e.element_id == 20_000 + count - 1).expect("last element");
    assert!(last.material_name.starts_with("Mat-20899-"));
}

#[test]
fn phase16_transform_catalog_rejects_malformed_and_out_of_bounds_inputs() {
    let base = ElementTransformRecord {
        element_id: 2001,
        category: CategoryId::Wall,
        partition_id: 21,
        bbox_min_m: [0.0, 0.0, 0.0],
        bbox_max_m: [4.0, 0.25, 3.0],
        yaw_rad: 0.0,
        slope_deg: 0.0,
        arc_sagitta_m: 0.0,
        cantilever_m: 0.0,
        material_id: None,
        material_name: "Concrete".to_string(),
    };

    let mut bad_slope = base.clone();
    bad_slope.slope_deg = 61.0; // exceeds 60 deg limit
    assert!(encode_element_transform_catalog(&[bad_slope]).is_err());

    let mut bad_nan = base.clone();
    bad_nan.yaw_rad = f64::NAN;
    assert!(encode_element_transform_catalog(&[bad_nan]).is_err());

    let mut bad_cant = base.clone();
    bad_cant.cantilever_m = -0.5;
    assert!(encode_element_transform_catalog(&[bad_cant]).is_err());

    // Duplicate element ID must be rejected
    assert!(encode_element_transform_catalog(&[base.clone(), base.clone()]).is_err());

    // Malformed gzip / bad magic / corrupt or truncated .rvt
    assert!(decode_element_transform_catalog(b"not-a-gzip-stream").is_err());
    assert!(read_rvt_roundtrip(b"not-an-ole2-cfb-file").is_err());
    assert!(read_rvt_roundtrip(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0x00]).is_err());
}
