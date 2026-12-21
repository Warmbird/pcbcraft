//! Derived copper surfaces for the 3D board view, in the same frame as the substrate.

use std::collections::{BTreeMap, BTreeSet};

use super::inspection::Tag;
use pcbcraft_board_solid::board1_xy;
use pcbcraft_chrome::render_workspace::Visibility;
use pcbcraft_engine::{
    board::{
        arc::{ArcTrack, Direction, geometry::ArcGeometry},
        definition::CopperBinding,
        setup::{Layer, Side, Stratum},
        view::{BoardView, CopperLayers, FootprintView},
    },
    schematic::Point,
};
use pcbcraft_geometry::{
    Result,
    planar::{DisplayMesh, Operation, Regions},
};
use solidcore_record::Vec3;

pub(super) const MM_PER_NM: f64 = 1e-6;
/// Preserve depth separation in the raster pass. Ray tracing can keep copper closer to the laminate.
pub(super) const RASTER_OFFSET_MM: f64 = 0.035;
#[cfg(not(target_arch = "wasm32"))]
pub(super) const RAYTRACE_OFFSET_MM: f64 = 0.001;
/// Maximum chord error for round details in both the laminate and copper.
pub(super) const CHORD_NM: i64 = 500;

/// Named copper records in physical order, including layers without copper objects.
pub(super) fn layers(board: BoardView<'_>) -> Vec<&Layer> {
    let Some(setup) = board.setup() else { return Vec::new() };
    setup
        .stackup()
        .strata
        .iter()
        .filter_map(|stratum| {
            let Stratum::Copper { layer, .. } = stratum else { return None };
            setup.layers().iter().find(|record| record.id == *layer)
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(super) struct Face {
    pub(super) side: Side,
    pub(super) z: f64,
    layer: Option<uuid::Uuid>,
}

/// Resolve selected copper faces through the same physical order for every copper primitive. Inner
/// layers lie at the depths that via holes and the exported board use.
pub(super) fn visible_faces(
    board: BoardView<'_>,
    stack: &[&Layer],
    thickness_nm: i64,
    offset_mm: f64,
    visible_layers: u128,
) -> BTreeMap<uuid::Uuid, Face> {
    let depths = pcbcraft_board_solid::copper_depths_nm(board, thickness_nm);
    let front = Face { side: Side::Front, z: offset_mm, layer: None };
    let back = Face { side: Side::Back, z: -thickness_nm as f64 * MM_PER_NM - offset_mm, layer: None };
    stack
        .iter()
        .enumerate()
        .filter_map(|(index, layer)| {
            if visible_layers & super::scene::layer_bit(index) == 0 {
                return None;
            }
            let face = match layer.side {
                Some(Side::Front) => front,
                Some(Side::Back) => back,
                None => {
                    let depth = depths.iter().find(|(id, _)| *id == layer.id).map_or(0, |(_, nm)| *nm);
                    Face { side: Side::Front, z: -depth as f64 * MM_PER_NM, layer: None }
                }
            };
            Some((layer.id, Face { layer: Some(layer.id), ..face }))
        })
        .collect()
}

/// Emit selected layers in physical stack order. Hiding via lands does not close drill openings.
pub(super) fn visit(
    board: BoardView<'_>,
    thickness_nm: i64,
    offset_mm: f64,
    chord_nm: i64,
    visible_layers: u128,
    visibility: Visibility,
    mut emit: impl FnMut(Option<uuid::Uuid>, [Vec3; 3], Tag),
) -> Result<()> {
    let front = Face { side: Side::Front, z: offset_mm, layer: None };
    let back = Face { side: Side::Back, z: -thickness_nm as f64 * MM_PER_NM - offset_mm, layer: None };
    let stack = layers(board);
    let faces = visible_faces(board, &stack, thickness_nm, offset_mm, visible_layers);
    if !stack.is_empty() && faces.is_empty() {
        return Ok(());
    }
    let footprints: Vec<_> = board.footprints().collect();
    let slots = slot_cutters(&footprints)?;
    let drills = round_drills(board, &footprints);
    let max_drill = drills.iter().map(|(_, diameter)| *diameter).max().unwrap_or_default();
    let recesses: Vec<_> = board.machined_recesses().collect();
    let mut by_depth = BTreeMap::new();
    if !recesses.is_empty() {
        for face in std::iter::once(front).chain(std::iter::once(back)).chain(faces.values().copied()) {
            let depth = face_depth(face, thickness_nm);
            by_depth.entry(depth).or_insert_with(|| {
                let holes = drill_at_depth(&drills, &recesses, depth, thickness_nm);
                let extent = holes.iter().map(|(_, diameter)| *diameter).max().unwrap_or_default();
                (holes, extent)
            });
        }
    }
    let recess_drills =
        |face: Face| by_depth.get(&face_depth(face, thickness_nm)).map_or((&drills, max_drill), |(holes, extent)| (holes.as_ref(), *extent));

    let subtract_face_openings = |copper: &mut Regions, face: Face| -> Result<()> {
        let (holes, extent) = recess_drills(face);
        subtract_drills(copper, holes, extent)?;
        subtract_slots(copper, &slots)
    };

    for track in board.tracks().iter().filter(|_| visibility.tracks) {
        let mut emit = |layer, points| emit(layer, points, Tag::Track(track.id));
        let Some(face) = faces.get(&track.layer).copied() else { continue };
        let mut copper = Regions::rounded_core(&[board1_xy(track.start), board1_xy(track.end)], track.width_nm as f64 * 0.5)?;
        subtract_face_openings(&mut copper, face)?;
        visit_face(&copper.display_mesh(chord_nm)?, face, &mut emit);
    }

    for track in board.arc_tracks().iter().filter(|_| visibility.tracks) {
        let mut emit = |layer, points| emit(layer, points, Tag::Track(track.id));
        let Some(face) = faces.get(&track.layer).copied() else { continue };
        let mut copper = arc_region(track)?;
        subtract_face_openings(&mut copper, face)?;
        visit_face(&copper.display_mesh(chord_nm)?, face, &mut emit);
    }

    let shows_pad = |pad: &pcbcraft_engine::board::view::PadView| if pad.through_hole { visibility.through_hole } else { visibility.smd };
    for footprint in footprints {
        if visibility.tracks || visibility.smd || visibility.through_hole {
            use pcbcraft_engine::board::user_artwork::CopperOwner;
            let shows_artwork = |owner: &CopperOwner| match owner {
                CopperOwner::Pad { number } => footprint.pads.iter().any(|pad| pad.number == *number && shows_pad(pad)),
                CopperOwner::NetTie { .. } => true,
            };
            for graphic in footprint.user_graphics.iter().filter(|graphic| graphic.copper_owner.as_ref().is_some_and(shows_artwork)) {
                let tag = match &graphic.copper_owner {
                    Some(CopperOwner::Pad { number }) => footprint.pads.iter().find(|p| p.number == *number).map_or(Tag::Art, Tag::pad),
                    _ => Tag::Art,
                };
                let mut emit = |layer, points| emit(layer, points, tag);
                let Some(face) = faces.get(&graphic.layer).copied() else { continue };
                let mut copper = Regions::polygon(&graphic.points.iter().copied().map(board1_xy).collect::<Vec<_>>())?;
                subtract_face_openings(&mut copper, face)?;
                visit_face(&copper.display_mesh(chord_nm)?, face, &mut emit);
            }
        }
        for pad in footprint.pads.into_iter().filter(shows_pad) {
            let tag = Tag::pad(&pad);
            let mut emit = |layer, points| emit(layer, points, tag);
            let Some(base) = pad.default_copper_land() else { continue };
            let overrides = pad.copper_overrides();
            let sides: Vec<_> = match &pad.copper_layers {
                Some(CopperLayers::Resolved { layers, .. }) => {
                    layers.iter().filter(|id| overrides.iter().all(|(layer, _)| layer != *id)).filter_map(|id| faces.get(id).copied()).collect()
                }
                Some(CopperLayers::Unconfigured { binding }) if stack.is_empty() => match binding {
                    CopperBinding::AllCopper => vec![front, back],
                    CopperBinding::ComponentSide => vec![if footprint.bottom { back } else { front }],
                },
                _ => Vec::new(),
            };
            let mut emit_land = |land: pcbcraft_engine::board::view::PadLand, faces: &[Face]| -> Result<()> {
                if faces.is_empty() {
                    return Ok(());
                }
                let mut copper = land.analytic_material().map_or_else(|| land.contour().planar_region(board1_xy, 0), Regions::reflect_y)?;
                subtract_drills(&mut copper, &drills, max_drill)?;
                subtract_slots(&mut copper, &slots)?;
                if recesses.is_empty() {
                    let mesh = copper.display_mesh(chord_nm)?;
                    for &face in faces {
                        visit_face(&mesh, face, &mut emit);
                    }
                } else {
                    for &face in faces {
                        let mut copper = copper.clone();
                        let (holes, extent) = recess_drills(face);
                        subtract_drills(&mut copper, holes, extent)?;
                        visit_face(&copper.display_mesh(chord_nm)?, face, &mut emit);
                    }
                }
                Ok(())
            };
            emit_land(base, &sides)?;
            for (layer, land) in overrides {
                if let (Some(land), Some(face)) = (land, faces.get(layer)) {
                    emit_land(land.clone(), std::slice::from_ref(face))?;
                }
            }
        }
    }

    if !visibility.vias {
        return Ok(());
    }
    let copper_order = board.copper_order();
    let all_via_faces: Vec<_> = if stack.is_empty() { vec![front, back] } else { faces.values().copied().collect() };
    let resolved_via_groups = if !copper_order.is_empty() && !stack.is_empty() { Some(board.resolve_all_via_copper_groups()) } else { None };

    // Reuse the display contour of each via size. Translate every instance before clipping,
    // since overlapping or coincident drills can remove material from a neighboring land.
    let mut meshes = BTreeMap::new();
    for via in board.vias() {
        let at = board1_xy(via.at);
        let mut emit = |layer, points| emit(layer, points, Tag::Via(via.id));
        let groups: Vec<(i64, Vec<Face>)> = if let Some(resolved) = &resolved_via_groups
            && (via.has_pad_stack() || via.span.is_some())
        {
            resolved
                .get(&via.id)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|(diameter_nm, group_layers)| {
                    let group_faces = group_layers.into_iter().filter_map(|layer| faces.get(&layer).copied()).collect();
                    (diameter_nm, group_faces)
                })
                .filter(|(_, group_faces): &(i64, Vec<Face>)| !group_faces.is_empty())
                .collect()
        } else {
            let via_faces: Vec<Face> =
                all_via_faces.iter().copied().filter(|face| face.layer.is_none_or(|layer| via.reaches(layer))).collect();
            if via_faces.is_empty() { Vec::new() } else { vec![(via.diameter_nm, via_faces)] }
        };
        for (diameter_nm, via_faces) in groups {
            if !recesses.is_empty() {
                for &face in &via_faces {
                    let mut copper = Regions::circle(at, diameter_nm)?;
                    subtract_face_openings(&mut copper, face)?;
                    visit_face(&copper.display_mesh(chord_nm)?, face, &mut emit);
                }
                continue;
            }
            let dims = (diameter_nm, via.drill_nm);
            let radius = diameter_nm as f64 * 0.5;
            let envelope = [at[0] as f64 - radius, at[1] as f64 - radius, at[0] as f64 + radius, at[1] as f64 + radius];
            let overlaps = nearby_drills(&drills, envelope, max_drill)
                .any(|(point, diameter)| (*point, *diameter) != (at, via.drill_nm) && overlaps_circle(envelope, *point, *diameter));
            let mesh = if overlaps || slots.iter().any(|(bounds, _)| overlap_bounds(envelope, *bounds)) {
                let mut copper = Regions::circle(at, diameter_nm)?;
                subtract_face_openings(&mut copper, front)?;
                copper.display_mesh(chord_nm)?
            } else {
                let mesh = match meshes.entry(dims) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => entry.insert(
                        Regions::circle([0, 0], dims.0)?.boolean(&Regions::circle([0, 0], dims.1)?, Operation::Difference)?.display_mesh(chord_nm)?,
                    ),
                };
                let mut mesh = mesh.clone();
                for p in &mut mesh.vertices_nm {
                    p[0] += at[0] as f64;
                    p[1] += at[1] as f64;
                }
                mesh
            };
            for &face in &via_faces {
                visit_face(&mesh, face, &mut emit);
            }
        }
    }
    Ok(())
}

/// Build a round-ended circular stroke region in board/1 from validated Y-down arc geometry.
fn arc_geometry_region(center: Point, arc: ArcGeometry) -> Result<Regions> {
    let sweep = match arc.direction() {
        Direction::Clockwise => -arc.sweep(),
        Direction::Counterclockwise => arc.sweep(),
    };
    Regions::circular_stroke(board1_xy(center), arc.radius(), -arc.start_angle(), sweep, arc.half_width())
}

/// Build a round-ended copper region in board/1, reflecting the editor's Y-down arc without
/// changing the authored sweep, width or layer. Both exposed copper and mask tint use it.
pub(super) fn arc_region(track: &ArcTrack) -> Result<Regions> {
    let arc = ArcGeometry::from_track(track)
        .map_err(|message| pcbcraft_geometry::GeometryError::new(pcbcraft_geometry::ErrorCode::InvalidParams, message))?;
    arc_geometry_region(track.center, arc)
}

/// Build a round-ended drawing arc stroke in board/1, reflecting the editor's Y-down sweep.
pub(super) fn drawing_arc_region(center: Point, start: Point, end: Point, direction: Direction, width_nm: i64) -> Result<Regions> {
    let arc = ArcGeometry::from_stroke(center, start, end, direction, width_nm)
        .map_err(|message| pcbcraft_geometry::GeometryError::new(pcbcraft_geometry::ErrorCode::InvalidParams, message))?;
    arc_geometry_region(center, arc)
}

/// Collect the same supported round openings as the board substrate, suppressing duplicates. The hole
/// of a blind or buried via is left out, as it doesn't go through the board.
pub(super) fn round_drills(board: BoardView<'_>, footprints: &[FootprintView<'_>]) -> BTreeSet<([i64; 2], i64)> {
    let vias = board.vias().iter().filter(|via| via.span.is_none()).map(|via| (board1_xy(via.at), via.drill_nm));
    let footprint_drills = footprints.iter().flat_map(|footprint| {
        let pads = footprint.pads.iter().filter_map(|pad| Some((board1_xy(pad.center), pad.drill_nm?)));
        let holes = footprint.non_plated_holes.iter().map(|hole| (board1_xy(hole.center), hole.diameter_nm));
        pads.chain(holes)
    });
    vias.chain(footprint_drills).collect()
}

pub(super) fn face_depth(face: Face, thickness_nm: i64) -> i64 {
    ((-face.z / MM_PER_NM).round() as i64).clamp(0, thickness_nm)
}

type DrillSet = BTreeSet<([i64; 2], i64)>;

/// Each face sees the through pilots and any wider circles left by secondary tools at its depth.
pub(super) fn drill_at_depth<'a>(
    drills: &'a DrillSet,
    recesses: &[pcbcraft_engine::board::post_machining::ResolvedRecess],
    depth_nm: i64,
    thickness_nm: i64,
) -> std::borrow::Cow<'a, DrillSet> {
    let mut result = std::borrow::Cow::Borrowed(drills);
    for recess in recesses {
        if let Some(diameter) = recess.diameter_at_depth(depth_nm.clamp(0, thickness_nm), thickness_nm) {
            let center = board1_xy(recess.center);
            let drills = result.to_mut();
            drills.remove(&(center, recess.pilot_nm));
            drills.insert((center, diameter));
        }
    }
    result
}

/// Reject disjoint candidates without asking the Boolean kernel to clip them.
fn overlaps_circle(bounds: [f64; 4], point: [i64; 2], diameter: i64) -> bool {
    let [x, y] = point.map(|v| v as f64);
    let r = diameter as f64 * 0.5;
    x + r >= bounds[0] && y + r >= bounds[1] && x - r <= bounds[2] && y - r <= bounds[3]
}

/// Limit drill candidates by their sorted center X, expanded by the largest drill radius.
pub(super) fn nearby_drills(drills: &BTreeSet<([i64; 2], i64)>, bounds: [f64; 4], max_diameter: i64) -> impl Iterator<Item = &([i64; 2], i64)> {
    let radius = max_diameter as f64 * 0.5;
    let left = (bounds[0] - radius).floor() as i64;
    let right = (bounds[2] + radius).ceil() as i64;
    drills.range(([left, i64::MIN], i64::MIN)..=([right, i64::MAX], i64::MAX))
}

/// Whether a display envelope may include any round drill. A false result proves it
/// safe to tessellate contained artwork directly, without generating a Boolean operand.
pub(super) fn may_overlap_drill(drills: &BTreeSet<([i64; 2], i64)>, bounds: [f64; 4], max_diameter: i64) -> bool {
    nearby_drills(drills, bounds, max_diameter).any(|&(point, diameter)| overlaps_circle(bounds, point, diameter))
}

/// Every intersecting round drill remains air, including holes centered at a track endpoint.
pub(super) fn subtract_drills(copper: &mut Regions, drills: &BTreeSet<([i64; 2], i64)>, max_drill: i64) -> Result<()> {
    let Some(bounds) = copper.bounds_nm() else { return Ok(()) };
    for &(point, diameter) in nearby_drills(drills, bounds, max_drill) {
        if overlaps_circle(bounds, point, diameter) {
            *copper = copper.boolean(&Regions::circle(point, diameter)?, Operation::Difference)?;
        }
    }
    Ok(())
}

type SlotCutter = ([f64; 4], Regions);

/// Build each through-slot profile once, using the same placed openings as the substrate.
fn slot_cutters(footprints: &[FootprintView<'_>]) -> Result<Vec<SlotCutter>> {
    let slots = footprints
        .iter()
        .flat_map(|footprint| footprint.pads.iter().filter_map(|pad| pad.plated_slot).chain(footprint.mechanical_slots.iter().copied()));
    let mut cutters = Vec::new();
    for slot in slots {
        let profile = Regions::rounded_core(&slot.cap_centres().map(board1_xy), slot.width_nm() as f64 * 0.5)?;
        if let Some(bounds) = profile.bounds_nm() {
            cutters.push((bounds, profile));
        }
    }
    Ok(cutters)
}

fn overlap_bounds(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

/// Clip only where a board-wide slot can intersect the copper envelope.
fn subtract_slots(copper: &mut Regions, slots: &[SlotCutter]) -> Result<()> {
    let Some(bounds) = copper.bounds_nm() else { return Ok(()) };
    for (_, profile) in slots.iter().filter(|(slot, _)| overlap_bounds(bounds, *slot)) {
        *copper = copper.boolean(profile, Operation::Difference)?;
    }
    Ok(())
}

/// Place a copper face at its display depth with consistent outer-face winding.
fn visit_face(mesh: &DisplayMesh, face: Face, emit: &mut impl FnMut(Option<uuid::Uuid>, [Vec3; 3])) {
    for &[a, b, c] in &mesh.triangles {
        let indices = if face.side == Side::Front { [a, b, c] } else { [a, c, b] };
        emit(
            face.layer,
            indices.map(|i| {
                let [x, y] = mesh.vertices_nm[i as usize];
                Vec3::new(x * MM_PER_NM, y * MM_PER_NM, face.z)
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every copper category leaves a slot owned by a different footprint open.
    #[test]
    fn mechanical_slots_clip_intersecting_copper_across_the_board() {
        use crate::render_workspace::pick;
        use pcbcraft_engine::kicad_import;
        use solidcraft_viewport::vec::Bounds;
        let schematic = "(kicad_sch (version 20231120) (lib_symbols))";
        let source = r#"(kicad_pcb (version 20260206)
            (gr_rect (start 0 0) (end 30 20) (layer "Edge.Cuts"))
            (footprint "Original:Slots" (layer "F.Cu") (at 0 0) (attr board_only) (property "Reference" "H1")
              (pad "" np_thru_hole oval (at 5 10) (size 1.2 0.5) (drill oval 1.2 0.5) (layers "*.Cu"))
              (pad "" np_thru_hole oval (at 10 9) (size 1.2 0.5) (drill oval 1.2 0.5) (layers "*.Cu"))
              (pad "" np_thru_hole oval (at 15 10) (size 1.2 0.5) (drill oval 1.2 0.5) (layers "*.Cu"))
              (pad "" np_thru_hole oval (at 20 10) (size 1.2 0.5) (drill oval 1.2 0.5) (layers "*.Cu")))
            (footprint "Original:Land" (layer "F.Cu") (at 15 10) (attr board_only) (property "Reference" "TP1")
              (pad "1" smd rect (at 0 0) (size 2 2) (layers "F.Cu")))
            (segment (start 3 10) (end 7 10) (width 0.2) (layer "F.Cu") (net 0))
            (arc (start 9 10) (mid 10 9) (end 11 10) (width 0.2) (layer "F.Cu") (net 0))
            (via (at 15.5 10.65) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 0))
            (via (at 20 10) (size 0.9) (drill 0.3) (layers "F.Cu" "B.Cu") (net 0))
            (via (at 24 10) (size 0.9) (drill 0.3) (layers "F.Cu" "B.Cu") (net 0)))"#;
        let project = kicad_import::board::import(kicad_import::import(schematic, "Slot render").unwrap(), source).unwrap().project;
        let board = project.boards().next().unwrap();
        let mut triangles = Vec::new();
        visit(board, 1_600_000, RASTER_OFFSET_MM, CHORD_NM, u128::MAX, Visibility::ALL, |layer, triangle, _| triangles.push((layer, triangle)))
            .unwrap();
        let stack = layers(board);
        let front = stack.iter().find(|layer| layer.side == Some(Side::Front)).unwrap().id;
        let back = stack.iter().find(|layer| layer.side == Some(Side::Back)).unwrap().id;
        let covers = |layer, x: f64, y: f64| {
            triangles.iter().filter(|(id, _)| *id == Some(layer)).any(|(_, [a, b, c])| {
                let cross = |p: &Vec3, q: &Vec3| (q.x - p.x) * (-y - p.y) - (q.y - p.y) * (x - p.x);
                let sides = [cross(a, b), cross(b, c), cross(c, a)];
                sides.iter().all(|&side| side >= 0.) || sides.iter().all(|&side| side <= 0.)
            })
        };
        for (cut, intact) in [([5., 10.], [6.5, 10.]), ([10., 9.], [10.8, 9.4]), ([15., 10.], [15., 10.65]), ([20., 10.21], [20., 10.38])] {
            assert!(!covers(front, cut[0], cut[1]), "slot covered at {cut:?}");
            assert!(covers(front, intact[0], intact[1]), "copper missing at {intact:?}");
        }
        assert!(!covers(back, 20., 10.21));
        assert!(covers(back, 20., 10.38));
        assert!(covers(front, 24., 10.21), "disjoint same-size via still uses its full land");

        let stock = Bounds { min: Vec3::new(0., -20., -1.6), max: Vec3::new(30., 0., 0.) };
        let ids = board.footprint_ids().collect();
        let openings = pick::Openings::new(board);
        let pads = pick::pad_faces(board, &stock, pick::CopperPass::Raster, u128::MAX, Visibility::ALL, &Default::default(), &ids);
        let tp = pick::footprint_number(&board.footprints().find(|fp| fp.reference == "TP1").unwrap().id).unwrap();
        let hit = |x: f64, y: f64| pick::pick(Vec3::new(x - 15., 10. - y, 100.), Vec3::new(0., 0., -1.), None, &pads, None, &openings);
        assert_eq!(hit(15., 10.), None, "H1 cuts through TP1");
        assert_eq!(hit(15., 10.65), Some(tp));
        assert!(!covers(front, 15.5, 10.65));
        assert_eq!(hit(15.5, 10.65), None, "via drill in TP1");
        assert!(covers(front, 15.7, 10.65));
        assert_eq!(hit(15.7, 10.65), Some(tp), "copper beside the via drill");
    }

    #[test]
    fn net_tie_bridge_renders_between_the_pads_on_its_copper_face() {
        use pcbcraft_engine::kicad_import;
        let schematic = "(kicad_sch (version 20231120) (lib_symbols))";
        let source = r#"(kicad_pcb (version 20260206)
            (gr_rect (start 0 0) (end 20 20) (layer "Edge.Cuts"))
            (footprint "Original:Bridge" (layer "B.Cu") (at 10 10) (attr board_only) (property "Reference" "NT1")
              (net_tie_pad_groups "1,2")
              (pad "1" smd rect (at -1 0) (size 1 1) (layers "B.Cu"))
              (pad "2" smd rect (at 1 0) (size 1 1) (layers "B.Cu"))
              (fp_rect (start -0.75 -0.2) (end 0.75 0.2) (stroke (width 0) (type default)) (fill yes) (layer "B.Cu"))))"#;
        let project = kicad_import::board::import(kicad_import::import(schematic, "Bridge render").unwrap(), source).unwrap().project;
        let board = project.boards().next().unwrap();
        let stack = layers(board);
        let back = stack.iter().find(|layer| layer.side == Some(Side::Back)).unwrap().id;
        let mut found = false;
        visit(board, 1_600_000, RASTER_OFFSET_MM, CHORD_NM, u128::MAX, Visibility::ALL, |layer, points, _| {
            if points.iter().any(|p| p.x < 9.3) && points.iter().any(|p| p.x > 10.7) {
                assert_eq!(layer, Some(back));
                assert!(points.iter().all(|p| (p.z + 1.6 + RASTER_OFFSET_MM).abs() < 1e-9));
                found = true;
            }
        })
        .unwrap();
        assert!(found);
    }

    #[test]
    fn installed_recess_uses_the_cross_section_at_each_copper_depth() {
        use pcbcraft_engine::{
            board::post_machining::Operation as Machining, board::post_machining::ResolvedRecess, board::user_artwork::LocalSide, schematic::Point,
        };

        let at = [1_000_000, -2_000_000];
        let pilot = 800_000;
        let thickness = 1_600_000;
        let drills = BTreeSet::from([(at, pilot)]);
        let recesses = [ResolvedRecess {
            center: Point { x_nm: at[0], y_nm: -at[1] },
            pilot_nm: pilot,
            from_bottom: true,
            operation: Machining::Countersink { side: LocalSide::Mounting, diameter_nm: 1_600_000, angle_mdeg: 90_000 },
        }];
        assert_eq!(drill_at_depth(&drills, &recesses, 0, thickness).as_ref(), &drills);
        assert_eq!(drill_at_depth(&drills, &recesses, 1_400_000, thickness).as_ref(), &BTreeSet::from([(at, 1_200_000)]));
        assert_eq!(drill_at_depth(&drills, &recesses, thickness, thickness).as_ref(), &BTreeSet::from([(at, 1_600_000)]));
    }

    /// A copper track ending at a through via must leave the drilled air open on the face.
    #[test]
    fn a_track_ending_at_a_via_leaves_the_drill_open() {
        let mut copper = Regions::rounded_core(&[[-1_000_000, 0], [0, 0]], 200_000.0).unwrap();
        subtract_drills(&mut copper, &BTreeSet::from([([0, 0], 300_000)]), 300_000).unwrap();
        assert_eq!(copper.contains([0, 0]).unwrap(), Some(false));
        assert_eq!(copper.contains([-500_000, 0]).unwrap(), Some(true));
    }

    /// Per-layer via pad stacks render each copper layer at its resolved land diameter and emit
    /// no copper mesh on layers where the land is omitted.
    #[test]
    fn per_layer_via_renders_outer_inner_and_omitted_lands_independently() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &serde_json::json!({"create_board": true})).unwrap();
        session
            .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers": 4, "expected_revision": session.revision()}))
            .unwrap();
        let outline_layer = session
            .project()
            .unwrap()
            .boards()
            .next()
            .unwrap()
            .layers()
            .iter()
            .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
            .unwrap()
            .id;
        session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &serde_json::json!({
                    "layer": outline_layer,
                    "closed": true,
                    "points": [
                        {"x_nm": 0, "y_nm": 0},
                        {"x_nm": 20_000_000, "y_nm": 0},
                        {"x_nm": 20_000_000, "y_nm": 20_000_000},
                        {"x_nm": 0, "y_nm": 20_000_000}
                    ],
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        session
            .apply(
                pcbcraft_engine::ADD_VIA,
                &serde_json::json!({
                    "at": {"x_nm": 10_000_000, "y_nm": 10_000_000},
                    "via_diameter_nm": 600_000,
                    "via_drill_nm": 300_000,
                    "pad_stack": {
                        "copper": [
                            {"layer": {"side": "front"}, "feature": {"kind": "circle", "diameter_nm": 800_000}},
                            {"layer": {"side": "inner", "index": 1}, "feature": {"kind": "circle", "diameter_nm": 500_000}},
                            {"layer": {"side": "inner", "index": 2}, "feature": {"kind": "omitted"}}
                        ]
                    },
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();

        let project = session.project().unwrap();
        let board = project.boards().next().unwrap();
        let order = board.copper_order();
        assert_eq!(order.len(), 4);
        let [front, inner1, inner2, back] = [order[0], order[1], order[2], order[3]];

        let mut by_layer: std::collections::BTreeMap<uuid::Uuid, Vec<[Vec3; 3]>> = std::collections::BTreeMap::new();
        visit(board, 1_600_000, RASTER_OFFSET_MM, CHORD_NM, u128::MAX, Visibility::ALL, |layer, points, _| {
            if let Some(layer) = layer {
                by_layer.entry(layer).or_default().push(points);
            }
        })
        .unwrap();

        let covers = |layer: uuid::Uuid, x: f64, y: f64| -> bool {
            by_layer.get(&layer).is_some_and(|tris| {
                tris.iter().any(|[a, b, c]| {
                    let s = |p: Vec3, q: Vec3| (x - q.x) * (p.y - q.y) - (p.x - q.x) * (y - q.y);
                    let (d1, d2, d3) = (s(*a, *b), s(*b, *c), s(*c, *a));
                    !(d1 < 0.0 || d2 < 0.0 || d3 < 0.0) || !(d1 > 0.0 || d2 > 0.0 || d3 > 0.0)
                })
            })
        };

        assert!(covers(front, 10.35, -10.0), "front 0.8 mm land should cover r=0.35 mm");
        assert!(!covers(front, 10.45, -10.0), "front 0.8 mm land should not cover r=0.45 mm");
        assert!(covers(inner1, 10.20, -10.0), "inner1 0.5 mm land should cover r=0.20 mm");
        assert!(!covers(inner1, 10.30, -10.0), "inner1 0.5 mm land should not cover r=0.30 mm");
        assert!(!by_layer.contains_key(&inner2), "omitted inner2 land should emit no copper triangles");
        assert!(covers(back, 10.26, -10.0), "back inherited 0.6 mm land should cover r=0.26 mm");
        assert!(!covers(back, 10.35, -10.0), "back inherited 0.6 mm land should not cover r=0.35 mm");
    }

    /// 3D Done Test: via with `unconnected_inner: none` renders its full land on connected In1,
    /// omits the land on unconnected In2, drops In1 when its track is deleted, and restores In1
    /// on undo without any stale render cache.
    #[test]
    fn unconnected_inner_via_renders_and_updates_across_track_delete_and_undo() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &serde_json::json!({"create_board": true})).unwrap();
        session
            .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers": 4, "expected_revision": session.revision()}))
            .unwrap();
        let outline_layer = session
            .project()
            .unwrap()
            .boards()
            .next()
            .unwrap()
            .layers()
            .iter()
            .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
            .unwrap()
            .id;
        session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &serde_json::json!({
                    "layer": outline_layer,
                    "closed": true,
                    "points": [
                        {"x_nm": 0, "y_nm": 0},
                        {"x_nm": 20_000_000, "y_nm": 0},
                        {"x_nm": 20_000_000, "y_nm": 20_000_000},
                        {"x_nm": 0, "y_nm": 20_000_000}
                    ],
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        let order = session.project().unwrap().boards().next().unwrap().copper_order();
        let [front, inner1, inner2, back] = [order[0], order[1], order[2], order[3]];

        session
            .apply(
                pcbcraft_engine::ADD_VIA,
                &serde_json::json!({
                    "at": {"x_nm": 10_000_000, "y_nm": 10_000_000},
                    "via_diameter_nm": 600_000,
                    "via_drill_nm": 300_000,
                    "pad_stack": {"unconnected_lands": "remove"},
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        session
            .apply(
                pcbcraft_engine::ADD_TRACKS,
                &serde_json::json!({
                    "layer": inner1,
                    "width_nm": 200_000,
                    "points": [{"x_nm": 6_000_000, "y_nm": 10_000_000}, {"x_nm": 10_000_000, "y_nm": 10_000_000}],
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        let track_id = session.project().unwrap().boards().next().unwrap().tracks()[0].id;

        let render_layers = |s: &pcbcraft_engine::Session| -> std::collections::BTreeMap<uuid::Uuid, Vec<[Vec3; 3]>> {
            let project = s.project().unwrap();
            let board = project.boards().next().unwrap();
            let mut by_layer: std::collections::BTreeMap<uuid::Uuid, Vec<[Vec3; 3]>> = std::collections::BTreeMap::new();
            visit(board, 1_600_000, RASTER_OFFSET_MM, CHORD_NM, u128::MAX, Visibility::ALL, |layer, points, _| {
                if let Some(layer) = layer {
                    by_layer.entry(layer).or_default().push(points);
                }
            })
            .unwrap();
            by_layer
        };
        let covers = |by_layer: &std::collections::BTreeMap<uuid::Uuid, Vec<[Vec3; 3]>>, layer: uuid::Uuid, x: f64, y: f64| -> bool {
            by_layer.get(&layer).is_some_and(|tris| {
                tris.iter().any(|[a, b, c]| {
                    let s = |p: Vec3, q: Vec3| (x - q.x) * (p.y - q.y) - (p.x - q.x) * (y - q.y);
                    let (d1, d2, d3) = (s(*a, *b), s(*b, *c), s(*c, *a));
                    !(d1 < 0.0 || d2 < 0.0 || d3 < 0.0) || !(d1 > 0.0 || d2 > 0.0 || d3 > 0.0)
                })
            })
        };

        // 1. Track on In1 connects via -> Front, In1, Back have 0.6 mm ring (r=0.25 mm on +X side of via,
        // away from the -X track), In2 has no copper at all.
        let before = render_layers(&session);
        assert!(covers(&before, front, 10.25, -10.0), "front should render full via land");
        assert!(covers(&before, inner1, 10.25, -10.0), "connected In1 should render full via land");
        assert!(!before.contains_key(&inner2), "unconnected In2 should emit no copper triangles");
        assert!(covers(&before, back, 10.25, -10.0), "back should render full via land");

        // 2. Delete In1 track -> In1 emits no copper triangles; Front and Back remain.
        session
            .apply(pcbcraft_engine::board::track::DELETE_TRACKS, &serde_json::json!({"tracks": [track_id], "expected_revision": session.revision()}))
            .unwrap();
        let deleted = render_layers(&session);
        assert!(!deleted.contains_key(&inner1), "unconnected In1 should emit no copper triangles after track delete");
        assert!(covers(&deleted, front, 10.25, -10.0));
        assert!(covers(&deleted, back, 10.25, -10.0));

        // 3. Undo -> In1 regains its 0.6 mm via land!
        session.apply("edit.undo", &serde_json::Value::Null).unwrap();
        let restored = render_layers(&session);
        assert!(covers(&restored, inner1, 10.25, -10.0), "undo must restore In1 via land in 3D render");
        assert!(!restored.contains_key(&inner2), "In2 must remain unconnected after undo");
    }
    #[test]
    fn six_layer_land_preview_matches_rendered_rings_barrel_and_gerbers_through_undo() {
        use super::super::scene::{self, Material, Selection};
        use serde_json::json;
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &serde_json::json!({"create_board": true})).unwrap();
        session
            .apply(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &serde_json::json!({"copper_layers": 6, "expected_revision": session.revision()}))
            .unwrap();
        let outline_layer = session
            .project()
            .unwrap()
            .boards()
            .next()
            .unwrap()
            .layers()
            .iter()
            .find(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
            .unwrap()
            .id;
        session
            .apply(
                pcbcraft_engine::ADD_DRAWING,
                &serde_json::json!({
                    "layer": outline_layer,
                    "closed": true,
                    "points": [
                        {"x_nm": 0, "y_nm": 0},
                        {"x_nm": 20_000_000, "y_nm": 0},
                        {"x_nm": 20_000_000, "y_nm": 20_000_000},
                        {"x_nm": 0, "y_nm": 20_000_000}
                    ],
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
        let order = session.project().unwrap().boards().next().unwrap().copper_order();

        let at = json!({"x_nm": 10_000_000,"y_nm":10_000_000});
        session
            .apply("pcb.add_via", &json!({"at":at,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":session.revision()}))
            .unwrap();
        for layer in [order[0], order[2]] {
            session.apply("pcb.add_tracks",&json!({"layer":layer,"points":[{"x_nm":6_000_000,"y_nm":10_000_000},at],"width_nm":200_000,"expected_revision":session.revision()})).unwrap();
        }
        let via = session.project().unwrap().boards().next().unwrap().vias()[0].id;
        let check = |s: &pcbcraft_engine::Session, removed: bool| {
            let board = s.project().unwrap().boards().next().unwrap();
            let (mesh, thickness) = pcbcraft_board_solid::display_board(board, CHORD_NM).unwrap();
            let thickness = thickness.nm();
            let mut rings = std::collections::BTreeSet::new();
            let mut barrel = (f64::INFINITY, f64::NEG_INFINITY);
            scene::visit(
                &mesh,
                board,
                thickness,
                RASTER_OFFSET_MM,
                Selection { layers: u128::MAX, visibility: Visibility::ALL, fill: None, artwork_only: false },
                |material, layer, points, _| {
                    if material != Material::Copper {
                        return;
                    }
                    for point in points {
                        if let Some(layer) = layer {
                            // Only the annulus extends right of the drill: both tracks enter from the left.
                            if point.x > 0.2 {
                                rings.insert(layer);
                            }
                        } else {
                            barrel.0 = barrel.0.min(point.z);
                            barrel.1 = barrel.1.max(point.z);
                        }
                    }
                },
            )
            .unwrap();
            assert!(barrel.1 - barrel.0 >= thickness as f64 * 1e-6);
            let plots = board.fabrication_outputs().unwrap();
            for (idx, layer) in order.iter().enumerate() {
                let expected = !removed || matches!(idx, 0 | 2 | 5);
                assert_eq!(rings.contains(layer), expected, "rendered layer {}", idx + 1);
                let marker = format!("Copper,L{},", idx + 1);
                assert_eq!(plots.iter().find(|file| file.contents.contains(&marker)).unwrap().contents.contains("ViaPad"), expected);
            }
        };
        check(&session, false);
        let rev = session.revision();
        let mut params = json!({"vias":[via],"unconnected_lands":"remove","dry_run":true,"expected_revision":rev});
        let preview = session.execute("pcb.set_via_pad_stack", &params).unwrap();
        assert_eq!(session.revision(), rev);
        for (row, index) in preview["land_changes"].as_array().unwrap().iter().zip(1..5) {
            assert_eq!(row["layer"], json!(order[index]));
            assert_eq!(row["removed"], json!(usize::from(index != 2)));
        }
        assert_eq!(preview["land_changes"].as_array().unwrap().len(), 4);
        params["dry_run"] = json!(false);
        session.execute("pcb.set_via_pad_stack", &params).unwrap();
        check(&session, true);
        session.apply("edit.undo", &serde_json::Value::Null).unwrap();
        check(&session, false);

        // Hide tracks to isolate the via triangles, including when a track lies outside the new span.
        for start in [0, 1] {
            session
                .apply("pcb.set_via_span", &json!({"vias":[via],"span":{"start":order[start],"end":order[3]},"expected_revision":session.revision()}))
                .unwrap();
            for policy in ["keep", "remove"] {
                session
                    .apply("pcb.set_via_pad_stack", &json!({"vias":[via],"unconnected_lands":policy,"expected_revision":session.revision()}))
                    .unwrap();
                let board = session.project().unwrap().boards().next().unwrap();
                let mut rendered = std::collections::BTreeSet::new();
                visit(board, 1_600_000, RASTER_OFFSET_MM, CHORD_NM, u128::MAX, Visibility { tracks: false, ..Visibility::ALL }, |layer, _, _| {
                    rendered.extend(layer);
                })
                .unwrap();
                for (i, layer) in order.iter().enumerate() {
                    assert_eq!(rendered.contains(layer), (start..=3).contains(&i) && (policy == "keep" || i == 0 || i == 2));
                }
            }
        }
    }
}
