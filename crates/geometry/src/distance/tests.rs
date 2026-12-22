use super::*;
use crate::{
    read_step,
    substrate::{BoardPoint, OutlinePath},
    write_step,
};
use Geometry::*;

const MM: i64 = 1_000_000;

#[test]
fn mesh_pair_budget_is_a_size_limit_but_empty_geometry_is_not() {
    let mesh = |count| substrate::BoardMesh { positions_nm: vec![[0; 3], [MM, 0, 0], [0, MM, 0]], triangles: vec![[0, 1, 2]; count] };
    let large = mesh(1500);
    let over = mesh::estimate(&large, &large).unwrap_err();
    assert_eq!(over.code(), ErrorCode::OperationFailed);
    assert!(over.is_size_limit());
    let empty = mesh::estimate(&large, &mesh(0)).unwrap_err();
    assert_eq!(empty.code(), ErrorCode::OperationFailed);
    assert!(!empty.is_size_limit());
    // Exactly two million pairs are permitted; identical first faces stop the scan early.
    assert_eq!(mesh::estimate(&mesh(1000), &mesh(2000)).unwrap().distance_nm, 0);
}

fn box_mesh(origin: [i64; 3], side: i64) -> substrate::BoardMesh {
    // Duplicate vertices across faces like a tessellator with separate surface patches.
    let mut mesh = substrate::BoardMesh { positions_nm: Vec::new(), triangles: Vec::new() };
    for face in [[0_i64, 2, 3, 1], [0, 1, 5, 4], [1, 3, 7, 5], [3, 2, 6, 7], [2, 0, 4, 6], [4, 5, 7, 6]] {
        let i = mesh.positions_nm.len() as u32;
        for corner in face {
            mesh.positions_nm.push(std::array::from_fn(|axis| origin[axis] + side * ((corner >> axis) & 1)));
        }
        mesh.triangles.extend([[i, i + 1, i + 2], [i, i + 2, i + 3]]);
    }
    mesh
}

#[test]
fn containment_requires_a_closed_oriented_target_in_either_direction() {
    let nested = box_mesh([4 * MM; 3], MM);
    let outside = box_mesh([4 * MM, 4 * MM, 11 * MM], MM);
    let mut shell = box_mesh([0; 3], 10 * MM);
    fn check(a: &substrate::BoardMesh, b: &substrate::BoardMesh, gap: i64) {
        assert_eq!(mesh::estimate(a, b).unwrap().distance_nm, gap);
        assert_eq!(mesh::estimate(b, a).unwrap().distance_nm, gap);
    }
    check(&nested, &shell, 0);
    // Invert the lid, then remove it. Neither surface encloses a volume.
    for triangle in &mut shell.triangles[10..] {
        triangle.swap(1, 2);
    }
    check(&outside, &shell, MM);
    shell.triangles.truncate(10);
    check(&nested, &shell, 4 * MM);
}

#[test]
fn unit_cubes_gap_touch_and_penetration() {
    let cube = Body::cuboid("cube", [0; 3], [MM; 3]).unwrap();
    for (x, gap, relation) in [(1_500_000, 500_000, Relation::Separated), (MM, 0, Relation::Touching), (750_000, 0, Relation::Penetrating)] {
        let other = cube.transformed(&Transform::translation([x, 0, 0])).unwrap();
        let expected = Measurement { distance_nm: gap, on_subject_nm: [x.min(MM), 0, 0], on_reference_nm: [x, 0, 0] };
        assert_eq!(minimum(Placed(&cube), Placed(&other)).unwrap(), Distance::Analytic(expected, relation));
    }
}

#[test]
fn diagonal_and_nested_blocks() {
    let cube = Body::cuboid("cube", [0; 3], [MM; 3]).unwrap();
    let other = Body::cuboid("offset", [MM + 300_000, MM + 400_000, 0], [MM; 3]).unwrap();
    let nested = Body::cuboid("inside", [100_000; 3], [100_000; 3]).unwrap();
    assert!(matches!(
        minimum(Placed(&other), Placed(&cube)).unwrap(),
        Distance::Analytic(Measurement { distance_nm: 500_000, .. }, Relation::Separated)
    ));
    assert!(matches!(
        minimum(Placed(&nested), Placed(&cube)).unwrap(),
        Distance::Analytic(Measurement { distance_nm: 0, .. }, Relation::Penetrating)
    ));
}

#[test]
fn step_reference_checks_board_and_occurrences_without_certifying_a_mesh() {
    let bytes = write_step("original", &[Body::cuboid("reference", [0; 3], [MM; 3]).unwrap()]).unwrap();
    let read = read_step(&bytes).unwrap();
    assert!(read.refused.is_empty());
    let reference = read.bodies[0].transformed(&Transform::translation([0, 0, 1_500_000])).unwrap();
    let outline = OutlinePath { points: [[0, 0], [MM, 0], [MM, MM], [0, MM]].map(BoardPoint).to_vec(), closed: true };
    let board = substrate::build(&[outline], &[], MM).unwrap();
    let component = Body::cuboid("model", [0, 0, MM], [MM; 3]).unwrap();
    let subjects = [("board", Placed(&board)), ("U1", Placed(&component)), ("U2", Missing), ("U3", Unsupported)];
    let check = || against_reference(subjects, ("case", Placed(&reference))).map(|(a, b, r)| (a, b, r.unwrap())).collect::<Vec<_>>();
    let rows = check();
    assert_eq!(rows, check());
    assert!(matches!(
        rows.as_slice(),
        [
            ("board", "case", Distance::Approximate(Measurement { distance_nm: 500_000, .. })),
            ("U1", "case", Distance::Approximate(Measurement { distance_nm: 0, .. })),
            ("U2", "case", Distance::Missing),
            ("U3", "case", Distance::Unsupported),
        ]
    ));
    let nested = Body::cuboid("inside", [100_000, 100_000, 1_600_000], [100_000; 3]).unwrap();
    assert!(matches!(minimum(Placed(&nested), Placed(&reference)).unwrap(), Distance::Approximate(Measurement { distance_nm: 0, .. })));
    assert_eq!(minimum(Placed(&board), Missing).unwrap(), Distance::Missing);
    assert_eq!(minimum(Placed(&board), Unsupported).unwrap(), Distance::Unsupported);
}

#[test]
fn horizontal_minimum_ignores_vertical_separation_for_analytic_and_step_bodies() {
    let lower = Body::cuboid("lower", [0, 0, 0], [MM, MM, MM]).unwrap();
    let stacked = Body::cuboid("stacked", [0, 0, 3 * MM], [MM, MM, MM]).unwrap();
    let offset = Body::cuboid("offset", [1_500_000, 0, 3 * MM], [MM, MM, MM]).unwrap();
    let touching_xy = Body::cuboid("touching", [MM, 0, 3 * MM], [MM, MM, MM]).unwrap();

    assert_eq!(vertical_gap_nm(&lower.bounding_box().unwrap(), &stacked.bounding_box().unwrap()), 2 * MM);
    assert_eq!(vertical_gap_nm(&lower.bounding_box().unwrap(), &lower.bounding_box().unwrap()), 0);

    assert!(matches!(
        minimum(Placed(&lower), Placed(&stacked)).unwrap(),
        Distance::Analytic(Measurement { distance_nm: 2_000_000, .. }, Relation::Separated)
    ));
    assert_eq!(
        horizontal_minimum(Placed(&lower), Placed(&stacked)).unwrap(),
        Distance::Analytic(Measurement { distance_nm: 0, on_subject_nm: [0, 0, MM], on_reference_nm: [0, 0, 3 * MM] }, Relation::Penetrating)
    );
    assert_eq!(
        horizontal_minimum(Placed(&lower), Placed(&touching_xy)).unwrap(),
        Distance::Analytic(Measurement { distance_nm: 0, on_subject_nm: [MM, 0, MM], on_reference_nm: [MM, 0, 3 * MM] }, Relation::Touching)
    );
    assert_eq!(
        horizontal_minimum(Placed(&lower), Placed(&offset)).unwrap(),
        Distance::Analytic(
            Measurement { distance_nm: 500_000, on_subject_nm: [MM, 0, MM], on_reference_nm: [1_500_000, 0, 3 * MM] },
            Relation::Separated
        )
    );
    assert_eq!(horizontal_minimum(Placed(&lower), Missing).unwrap(), Distance::Missing);
    assert_eq!(horizontal_minimum(Unsupported, Missing).unwrap(), Distance::Missing);
    assert_eq!(horizontal_minimum(Placed(&lower), Unsupported).unwrap(), Distance::Unsupported);

    // Round-trip through STEP to exercise mesh::estimate_horizontal without certifying Analytic.
    let step = write_step("cube", &[Body::cuboid("cube", [0; 3], [MM; 3]).unwrap()]).unwrap();
    let read = read_step(&step).unwrap();
    let mesh_lower = read.bodies[0].transformed(&Transform::IDENTITY).unwrap();
    let mesh_stacked = read.bodies[0].transformed(&Transform::translation([0, 0, 3 * MM])).unwrap();
    let mesh_offset = read.bodies[0].transformed(&Transform::translation([1_500_000, 0, 3 * MM])).unwrap();
    assert!(matches!(
        horizontal_minimum(Placed(&mesh_lower), Placed(&mesh_stacked)).unwrap(),
        Distance::Approximate(Measurement { distance_nm: 0, .. })
    ));
    assert!(matches!(
        horizontal_minimum(Placed(&mesh_lower), Placed(&mesh_offset)).unwrap(),
        Distance::Approximate(Measurement { distance_nm: 500_000, .. })
    ));

    // Horizontal mesh budget matches 3D mesh budget.
    let mesh = |count| substrate::BoardMesh { positions_nm: vec![[0; 3], [MM, 0, 0], [0, MM, 0]], triangles: vec![[0, 1, 2]; count] };
    let over = mesh::estimate_horizontal(&mesh(1500), &mesh(1500)).unwrap_err();
    assert_eq!(over.code(), ErrorCode::OperationFailed);
    assert!(over.is_size_limit());
    assert!(!mesh::estimate_horizontal(&mesh(1), &mesh(0)).unwrap_err().is_size_limit());
}

fn rect_box_mesh(min: [i64; 3], max: [i64; 3]) -> substrate::BoardMesh {
    let mut mesh = substrate::BoardMesh { positions_nm: Vec::new(), triangles: Vec::new() };
    for face in [[0_usize, 2, 3, 1], [0, 1, 5, 4], [1, 3, 7, 5], [3, 2, 6, 7], [2, 0, 4, 6], [4, 5, 7, 6]] {
        let i = mesh.positions_nm.len() as u32;
        for corner in face {
            mesh.positions_nm.push(std::array::from_fn(|axis| if ((corner >> axis) & 1) == 0 { min[axis] } else { max[axis] }));
        }
        mesh.triangles.extend([[i, i + 1, i + 2], [i, i + 2, i + 3]]);
    }
    mesh
}

fn append_mesh(dst: &mut substrate::BoardMesh, src: &substrate::BoardMesh) {
    let base = dst.positions_nm.len() as u32;
    dst.positions_nm.extend_from_slice(&src.positions_nm);
    dst.triangles.extend(src.triangles.iter().map(|&[a, b, c]| [a + base, b + base, c + base]));
}

#[test]
fn horizontal_within_vertical_gap_handles_hollow_enclosure_and_sloped_faces() {
    // 100 x 60 x 20 mm hollow enclosure: outer [0..100, 0..60, -5..15], inner cavity [2..98, 2..58, -3..15].
    let mut enclosure = rect_box_mesh([0, 0, -5 * MM], [100 * MM, 60 * MM, -3 * MM]); // floor
    append_mesh(&mut enclosure, &rect_box_mesh([0, 0, -3 * MM], [2 * MM, 60 * MM, 15 * MM])); // left wall
    append_mesh(&mut enclosure, &rect_box_mesh([98 * MM, 0, -3 * MM], [100 * MM, 60 * MM, 15 * MM])); // right wall
    append_mesh(&mut enclosure, &rect_box_mesh([2 * MM, 0, -3 * MM], [98 * MM, 2 * MM, 15 * MM])); // front wall
    append_mesh(&mut enclosure, &rect_box_mesh([2 * MM, 58 * MM, -3 * MM], [98 * MM, 60 * MM, 15 * MM])); // back wall

    // Board [5..95, 5..55, -1.6..0]: 3.0 mm from every wall and 1.4 mm above the floor.
    let board = rect_box_mesh([5 * MM, 5 * MM, -1_600_000], [95 * MM, 55 * MM, 0]);
    // Global horizontal distance is 0 (overlaps floor in XY).
    assert_eq!(mesh::estimate_horizontal(&board, &enclosure).unwrap().distance_nm, 0);
    // With vertical_gap_nm = 1.0 mm, the floor (1.4 mm below) is excluded and wall clearance is 3.0 mm.
    let clear = mesh::estimate_horizontal_within_vertical_gap(&board, &enclosure, MM, None).unwrap().unwrap();
    assert_eq!(clear.distance_nm, 3 * MM);
    // With vertical_gap_nm = 2.0 mm, the floor (1.4 mm below) enters the band -> horizontal distance 0.
    let floor_hit = mesh::estimate_horizontal_within_vertical_gap(&board, &enclosure, 2 * MM, None).unwrap().unwrap();
    assert_eq!(floor_hit.distance_nm, 0);
    assert_eq!(floor_hit.on_subject_nm[2].abs_diff(floor_hit.on_reference_nm[2]), 1_400_000);

    // Component 0.2 mm from the left wall, 3.0 mm above the floor.
    let near_wall = rect_box_mesh([2_200_000, 10 * MM, 0], [5 * MM, 15 * MM, 2 * MM]);
    let wall_hit = mesh::estimate_horizontal_within_vertical_gap(&near_wall, &enclosure, MM, Some(500_000)).unwrap().unwrap();
    assert_eq!(wall_hit.distance_nm, 200_000);
    let wall_xy = ((wall_hit.on_subject_nm[0] - wall_hit.on_reference_nm[0]) as f64)
        .hypot((wall_hit.on_subject_nm[1] - wall_hit.on_reference_nm[1]) as f64)
        .round() as i64;
    assert_eq!(wall_xy, 200_000);
    assert!(wall_hit.on_subject_nm[2].abs_diff(wall_hit.on_reference_nm[2]) < MM as u64);

    // Parallel sloped triangles: T1 lies on z = 0.5x, T2 lies on z = 0.5x + 2 mm (x in [0..10 mm]).
    // With vertical_gap_nm = 1 mm, the closed-slab infimum is dx = 2 mm at the excluded boundary |dz| = 1 mm.
    let slope_a = substrate::BoardMesh { positions_nm: vec![[0, 0, 0], [10 * MM, 0, 5 * MM], [0, MM, 0]], triangles: vec![[0, 1, 2]] };
    let slope_b = substrate::BoardMesh { positions_nm: vec![[0, 0, 2 * MM], [10 * MM, 0, 7 * MM], [0, MM, 2 * MM]], triangles: vec![[0, 1, 2]] };
    let sloped_inf = mesh::estimate_horizontal_within_vertical_gap(&slope_a, &slope_b, MM, None).unwrap().unwrap();
    assert_eq!(sloped_inf.distance_nm, 2 * MM);
    // Under a 2.1 mm horizontal rule, the returned witness must be strictly inside |dz| < 1 mm
    // and strictly below 2.1 mm horizontally (reconstructed from the returned points).
    let sloped_viol = mesh::estimate_horizontal_within_vertical_gap(&slope_a, &slope_b, MM, Some(2_100_000)).unwrap().unwrap();
    let dx = (sloped_viol.on_subject_nm[0] - sloped_viol.on_reference_nm[0]) as f64;
    let dy = (sloped_viol.on_subject_nm[1] - sloped_viol.on_reference_nm[1]) as f64;
    let dz = sloped_viol.on_subject_nm[2].abs_diff(sloped_viol.on_reference_nm[2]) as i64;
    let xy_from_pts = dx.hypot(dy).round() as i64;
    assert_eq!(sloped_viol.distance_nm, xy_from_pts);
    assert!(xy_from_pts > 2 * MM && xy_from_pts < 2_100_000, "expected interior violating XY in (2.0, 2.1) mm, got {xy_from_pts}");
    assert!(dz < MM, "expected witness strictly inside |dz| < 1 mm, got dz={dz}");
    // Under a 2.0 mm horizontal rule, the infimum clears (>= 2.0 mm).
    let sloped_clear = mesh::estimate_horizontal_within_vertical_gap(&slope_a, &slope_b, MM, Some(2 * MM)).unwrap().unwrap();
    assert_eq!(sloped_clear.distance_nm, 2 * MM);

    // Pair budget and empty mesh checks match estimate_horizontal.
    let mesh = |count| substrate::BoardMesh { positions_nm: vec![[0; 3], [MM, 0, 0], [0, MM, 0]], triangles: vec![[0, 1, 2]; count] };
    let over = mesh::estimate_horizontal_within_vertical_gap(&mesh(1500), &mesh(1500), MM, None).unwrap_err();
    assert_eq!(over.code(), ErrorCode::OperationFailed);
    assert!(over.is_size_limit());
    assert!(!mesh::estimate_horizontal_within_vertical_gap(&mesh(1), &mesh(0), MM, None).unwrap_err().is_size_limit());
}

/// A closed 60 mm deep lid over x 0..`width`, whose underside falls from `z0` to `z1` along X.
fn sloped_lid(width: i64, z0: i64, z1: i64) -> substrate::BoardMesh {
    let mut lid = rect_box_mesh([0, 0, 0], [width, 60 * MM, 20 * MM]);
    for p in lid.positions_nm.iter_mut().filter(|p| p[2] == 0) {
        p[2] = if p[0] == 0 { z0 } else { z1 };
    }
    lid
}

#[test]
fn overlap_in_the_vertical_band_reports_the_smallest_vertical_gap() {
    // Component x 20..30, y 20..30, z 0..2 mm.
    let component = rect_box_mesh([20 * MM, 20 * MM, 0], [30 * MM, 30 * MM, 2 * MM]);
    let other_diagonals = {
        let mut mesh = rect_box_mesh([20 * MM, 20 * MM, 0], [30 * MM, 30 * MM, 2 * MM]);
        for quad in mesh.triangles.chunks_exact_mut(2) {
            let ([a, b, c], d) = (quad[0], quad[1][2]);
            quad.copy_from_slice(&[[b, c, d], [b, d, a]]);
        }
        mesh
    };
    // (lid, x of the smallest gap, gap): under a component corner, then under the lid's own edge
    // at x = 25 mm, which crosses the component without a vertex of either body in the overlap.
    for (lid, x, gap) in [
        (sloped_lid(100 * MM, 5_100_000, -4_900_000), 30 * MM, 100_000),
        (sloped_lid(100 * MM, 200_000, 10_200_000), 20 * MM, 200_000),
        (sloped_lid(25 * MM, 4_600_000, 2_100_000), 25 * MM, 100_000),
    ] {
        for component in [&component, &other_diagonals] {
            for min_clearance in [None, Some(0), Some(500_000)] {
                for (first, second) in [(component, &lid), (&lid, component)] {
                    let m = mesh::estimate_horizontal_within_vertical_gap(first, second, MM, min_clearance).unwrap().unwrap();
                    let ([ax, ay, az], [bx, by, bz]) = (m.on_subject_nm, m.on_reference_nm);
                    assert_eq!((m.distance_nm, ax, bx, ay), (0, x, x, by), "{m:?}");
                    assert_eq!(az.abs_diff(bz), gap, "{m:?}");
                    assert!((20 * MM..=30 * MM).contains(&ay), "{m:?}");
                }
            }
        }
    }

    // Faces that cross inside the overlap meet at one shared point.
    let crossing = sloped_lid(100 * MM, 4_500_000, -5_500_000);
    let m = mesh::estimate_horizontal_within_vertical_gap(&component, &crossing, MM, Some(500_000)).unwrap().unwrap();
    assert_eq!((m.distance_nm, m.on_subject_nm), (0, m.on_reference_nm));

    // A gap of exactly the limit is outside the band; one nanometre less is inside.
    let above = |z| rect_box_mesh([0, 0, z], [100 * MM, 60 * MM, z + MM]);
    assert_eq!(mesh::estimate_horizontal_within_vertical_gap(&component, &above(3 * MM), MM, Some(500_000)).unwrap(), None);
    let inside = mesh::estimate_horizontal_within_vertical_gap(&component, &above(3 * MM - 1), MM, Some(500_000)).unwrap().unwrap();
    assert_eq!(inside.on_subject_nm[2].abs_diff(inside.on_reference_nm[2]), 999_999);
}

#[test]
fn horizontal_clearance_within_vertical_gap_validates_inputs() {
    assert_eq!(horizontal_clearance_within_vertical_gap(Missing, Missing, -1, MM).unwrap_err().code(), ErrorCode::InvalidParams);
    assert_eq!(horizontal_clearance_within_vertical_gap(Missing, Missing, MM, -1).unwrap_err().code(), ErrorCode::InvalidParams);
    assert_eq!(horizontal_clearance_within_vertical_gap(Missing, Unsupported, MM, MM).unwrap(), Some(Distance::Missing));
    assert_eq!(horizontal_clearance_within_vertical_gap(Unsupported, Unsupported, MM, MM).unwrap(), Some(Distance::Unsupported));
}
