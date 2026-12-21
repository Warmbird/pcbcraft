//! Bridge the disposable board mesh to SolidCraft's GPU renderer.
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{Arc, Weak},
};

use super::inspection::{Membership, Tag};
type Slots = BTreeMap<(Material, Option<uuid::Uuid>, Tag), PaletteIndex>;
use super::scene::{self, Colors, Material, Selection};
use pcbcraft_board_solid::{Thickness, display_board};
use pcbcraft_chrome::render_workspace::Visibility;
use pcbcraft_engine::{
    Project,
    board::{
        setup::{LayerPurpose, Side},
        view::{BoardTarget, BoardView},
    },
};
use pcbcraft_geometry::substrate::BoardMesh;
use solidcore_record::Vec3;
use solidcraft_viewport::vec::Bounds;
use solidcraft_viewport_gpu::view::{GpuScene, Palette, PaletteIndex};

pub(super) use crate::native_viewport::{Pipeline, paint, pipeline};

/// Pack the shared board surface triangles into SolidCraft's shaded viewport buffers.
fn scene(
    mesh: &BoardMesh,
    board: BoardView<'_>,
    thickness_nm: i64,
    selection: Selection<'_>,
    slots: &mut Slots,
) -> Result<(Bounds, GpuScene), String> {
    let mut gpu = GpuScene::default();
    let bounds = scene::visit_tagged(
        mesh,
        board,
        thickness_nm,
        super::copper::RASTER_OFFSET_MM,
        scene::Detail::STANDARD,
        selection,
        |material, layer, points, normals, tag| {
            let next = PaletteIndex((Material::ALL.len() + slots.len()) as u32);
            let color = *slots.entry((material, layer, tag)).or_insert(next);
            for (p, normal) in points.into_iter().zip(normals) {
                gpu.tri(vector(p), vector(normal), color);
            }
        },
    )?;
    Ok((bounds, gpu))
}

/// Retain one immutable board snapshot. Copper and substrate share a pass, and each exterior
/// face and artwork purpose has its own slot so toggling it can reuse the other surfaces.
pub(super) struct PreviewCache {
    project: Weak<Project>,
    target: BoardTarget,
    revision: u64,
    pub(super) thickness: Thickness,
    pub(super) stock: BoardMesh,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) openings: Arc<super::pick::Openings>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) meshes: Option<super::components::MeshCache>,
    #[cfg(not(target_arch = "wasm32"))]
    bodies: Option<(u64, Arc<super::components::Bodies>)>,
    slots: Slots,
    members: Option<(Option<u64>, Option<Membership>)>,
    pub(super) inspection: super::inspection::Inspection,
    base: Option<(u128, Visibility, Option<u64>, Bounds, GpuScene)>,
    artwork: [Option<(ArtworkKey, Vec<u8>)>; 4],
    pours: Option<PackedPours>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ArtworkKey {
    layers: u128,
    tracks: bool,
    vias: bool,
    fill_generation: Option<u64>,
}

struct PackedPours {
    generation: u64,
    layers: BTreeMap<u128, Vec<u8>>,
}

impl PreviewCache {
    /// Resolve the substrate once for this snapshot, including its drill openings.
    pub(super) fn new(project: &Arc<Project>, board: BoardView<'_>, revision: u64) -> Result<Self, String> {
        let cache = Self::without_mesh_cache(project, board, revision)?;
        #[cfg(not(target_arch = "wasm32"))]
        let cache = Self { meshes: super::components::MeshCache::open(), ..cache };
        Ok(cache)
    }

    /// Build the preview without opening or pruning the user's STEP cache.
    pub(super) fn without_mesh_cache(project: &Arc<Project>, board: BoardView<'_>, revision: u64) -> Result<Self, String> {
        let (stock, thickness) = display_board(board, super::copper::CHORD_NM).map_err(|error| error.to_string())?;
        Ok(Self {
            project: Arc::downgrade(project),
            target: board.target,
            revision,
            thickness,
            stock,
            #[cfg(not(target_arch = "wasm32"))]
            openings: Arc::new(super::pick::Openings::new(board)),
            #[cfg(not(target_arch = "wasm32"))]
            meshes: None,
            #[cfg(not(target_arch = "wasm32"))]
            bodies: None,
            slots: Slots::new(),
            members: None,
            inspection: Default::default(),
            base: None,
            artwork: Default::default(),
            pours: None,
        })
    }

    /// The substrate's box in board/1 millimetres before centring. Its centre is the origin of
    /// the scene frame, and its top and bottom are the board's front and back faces.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn stock_bounds(&self) -> Bounds {
        let mut bounds = Bounds::EMPTY;
        for &[x, y, z] in &self.stock.positions_nm {
            bounds.add(Vec3::new(x as f64, y as f64, z as f64) * 1e-6);
        }
        bounds
    }

    /// Reject cache entries after edits, project replacement, or a different board target.
    pub(super) fn matches(&self, project: &Arc<Project>, request: super::native::Request) -> bool {
        self.project.as_ptr() == Arc::as_ptr(project) && self.target == request.target && self.revision == request.revision
    }

    /// Reuse STEP geometry when only board colors, fills or visibility change.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn components(
        &mut self,
        project: &Project,
        catalog: &pcbcraft_engine::library::sources::Catalog,
        previous: Option<&super::components::Bodies>,
        progress: impl FnMut(&super::components::Bodies),
    ) -> Arc<super::components::Bodies> {
        if let Some((generation, bodies)) = &self.bodies
            && *generation == catalog.generation()
        {
            return Arc::clone(bodies);
        }
        let bodies = Arc::new(super::components::Bodies::build(
            project,
            Some(catalog),
            &self.stock,
            self.thickness.nm(),
            previous,
            self.meshes.as_ref(),
            progress,
        ));
        if bodies.skipped > 0 {
            crate::diagnostics::skipped_models(self.revision, bodies.skipped);
        }
        self.bodies = Some((catalog.generation(), Arc::clone(&bodies)));
        bodies
    }

    /// Reuse packed triangles for unchanged passes. Every pass writes the same palette in the
    /// same order, which lets the renderer upload a single scene with shared depth.
    pub(super) fn scene(
        &mut self,
        board: BoardView<'_>,
        request: super::native::Request,
        fill: Option<&pcbcraft_engine::board::fill::Fill>,
        colors: &Colors,
    ) -> Result<(Bounds, GpuScene), String> {
        // Keep the original material, layer and mask-tint palette prefix stable.
        // Object-specific slots follow it and survive recoloring and probe changes.
        if self.slots.is_empty() {
            for material in [Material::Copper, Material::MaskOverCopper] {
                for &id in colors.0.keys() {
                    let index = PaletteIndex((Material::ALL.len() + self.slots.len()) as u32);
                    self.slots.insert((material, Some(id), Tag::Art), index);
                }
            }
        }
        let visible = request.visible_layers;
        let visibility = Visibility { pours: false, components: false, ..request.visibility };
        let mut copper = 0;
        let mut artwork = [0; 4];
        let mut exterior = [(0, None); 2];
        for (index, layer) in super::scene::layers(board).iter().enumerate() {
            let bit = visible & super::scene::layer_bit(index);
            match (layer.purpose, layer.side) {
                (LayerPurpose::Copper, side) => {
                    copper |= bit;
                    match side {
                        Some(Side::Front) if bit != 0 => exterior[0] = (bit, Some(layer.id)),
                        Some(Side::Back) if bit != 0 => exterior[1] = (bit, Some(layer.id)),
                        _ => {}
                    }
                }
                (LayerPurpose::Mask, Some(Side::Front)) => artwork[0] |= bit,
                (LayerPurpose::Mask, Some(Side::Back)) => artwork[1] |= bit,
                (LayerPurpose::Silkscreen, Some(Side::Front)) => artwork[2] |= bit,
                (LayerPurpose::Silkscreen, Some(Side::Back)) => artwork[3] |= bit,
                _ => {}
            }
        }
        let thickness = self.thickness.nm();
        let base_fill = fill.filter(|_| board.has_dynamic_unconnected_inner());
        let base_fill_gen = base_fill.and(request.fill_generation);
        let base_key = (copper, visibility, base_fill_gen);
        if self.base.as_ref().is_none_or(|(layers, filters, generation, _, _)| (*layers, *filters, *generation) != base_key) {
            let selection = Selection { layers: copper, visibility, fill: base_fill, artwork_only: false };
            let (bounds, gpu) = scene(&self.stock, board, thickness, selection, &mut self.slots)?;
            self.base = Some((copper, visibility, base_fill_gen, bounds, gpu));
        }
        let (_, _, _, bounds, base) = self.base.as_ref().ok_or("Board geometry is unavailable.")?;
        let mut merged = base.clone();
        let no_copper = Visibility {
            substrate: false,
            tracks: false,
            pours: false,
            smd: false,
            through_hole: false,
            vias: false,
            plating: false,
            components: false,
        };
        for (index, (slot, bits)) in self.artwork.iter_mut().zip(artwork).enumerate() {
            if bits == 0 {
                continue;
            }
            let (face_copper, layer) = exterior.get(index).copied().unwrap_or_default();
            let face_fill = fill.filter(|_| request.visibility.pours).filter(|fill| fill.zones.iter().any(|zone| Some(zone.layer) == layer));
            let key = ArtworkKey {
                layers: bits | face_copper,
                tracks: face_copper != 0 && visibility.tracks,
                vias: face_copper != 0 && visibility.vias,
                fill_generation: face_fill.and(request.fill_generation),
            };
            if slot.as_ref().is_none_or(|(cached, _)| *cached != key) {
                let selection = Selection {
                    layers: key.layers,
                    visibility: Visibility { tracks: key.tracks, vias: key.vias, ..no_copper },
                    fill: face_fill,
                    artwork_only: true,
                };
                let (_, gpu) = scene(&self.stock, board, thickness, selection, &mut self.slots)?;
                *slot = Some((key, gpu.tris));
            }
            if let Some((_, tris)) = slot {
                merged.tris.extend_from_slice(tris);
            }
        }
        if let (Some(generation), Some(fill)) = (request.fill_generation, fill.filter(|_| request.visibility.pours)) {
            if self.pours.as_ref().is_none_or(|cached| cached.generation != generation) {
                self.pours = Some(PackedPours { generation, layers: BTreeMap::new() });
            }
            if let Some(cached) = &mut self.pours {
                for (index, layer) in super::copper::layers(board).iter().enumerate() {
                    let bit = super::scene::layer_bit(index);
                    if copper & bit == 0 || !fill.zones.iter().any(|zone| zone.layer == layer.id) {
                        continue;
                    }
                    let tris = match cached.layers.entry(bit) {
                        Entry::Occupied(entry) => entry.into_mut(),
                        Entry::Vacant(entry) => {
                            let selection =
                                Selection { layers: bit, visibility: Visibility { pours: true, ..no_copper }, fill: Some(fill), artwork_only: false };
                            let (_, gpu) = scene(&self.stock, board, thickness, selection, &mut self.slots)?;
                            entry.insert(gpu.tris)
                        }
                    };
                    merged.tris.extend_from_slice(tris);
                }
            }
        }
        if colors.1.net.is_some() && self.members.as_ref().is_none_or(|(generation, _)| *generation != request.fill_generation) {
            self.members = Some((request.fill_generation, Membership::collect(board, fill).ok()));
        }
        let members = self.members.as_ref().and_then(|(_, members)| members.as_ref());
        // Unsupported connectivity (for example teardrops) must not suppress the board itself.
        self.inspection.clone_from(&colors.1);
        if members.is_none() {
            self.inspection.net = None;
        }
        let mut entries = Material::ALL.map(Material::rgba).to_vec();
        entries[Material::Component as usize] = self.inspection.color(Tag::Component, None, Material::Component.rgba(), members);
        entries.resize(entries.len() + self.slots.len(), [0; 4]);
        for (&(material, layer, tag), slot) in &self.slots {
            entries[slot.0 as usize] = self.inspection.color(tag, layer, colors.rgba(material, layer), members);
        }
        if self.inspection.active() {
            split_passes(&mut merged, &entries);
        }
        merged.palette = Arc::new(Palette::with_stable(entries));
        Ok((*bounds, merged))
    }
}

/// Convert the shared camera/geometry vector to the GPU's vertex layout.
pub(super) fn vector(v: Vec3) -> [f32; 3] {
    [v.x as f32, v.y as f32, v.z as f32]
}

/// Partition cached triangles without tessellating again. Each face has one flat
/// palette index after the position and normal in the shared GPU vertex format.
fn split_passes(scene: &mut GpuScene, entries: &[[u8; 4]]) {
    const FACE: usize = 3 * solidcraft_viewport_gpu::view::TRI_SIZE;
    let mut end = 0;
    for offset in (0..scene.tris.len()).step_by(FACE) {
        let face = &scene.tris[offset..offset + FACE];
        let slot = u32::from_le_bytes([face[24], face[25], face[26], face[27]]) as usize;
        match entries[slot][3] {
            0 => {}
            255 => {
                if offset != end {
                    scene.tris.copy_within(offset..offset + FACE, end);
                }
                end += FACE;
            }
            _ => scene.trans.extend_from_slice(face),
        }
    }
    scene.tris.truncate(end);
}

#[test]
fn separates_ghosted_faces_and_keeps_only_the_probed_net_opaque() {
    use super::inspection::Inspection;
    let mut style = Inspection { net: Some(3), ..Default::default() };
    let members = Membership::default();
    let layer = uuid::Uuid::nil();
    style.layers.insert(layer, 50);
    style.opacity.tracks = 40;
    style.opacity.components = 0;
    let color = |tag, layer| style.color(tag, layer, Material::Copper.rgba(), Some(&members));
    let colors = [
        color(Tag::Pad(false, Some(4)), None),
        color(Tag::Pad(false, Some(3)), None),
        color(Tag::Component, None),
        color(Tag::Track(layer), Some(layer)),
    ];
    assert_eq!(colors.map(|c| c[3]), [48, 255, 0, 10]);
    let mut scene = GpuScene::default();
    for index in 0..4 {
        for _ in 0..3 {
            scene.tri([index as f32; 3], [0.; 3], PaletteIndex(index));
        }
    }
    split_passes(&mut scene, &colors);
    let face = 3 * solidcraft_viewport_gpu::view::TRI_SIZE;
    assert_eq!(scene.tris.len(), face);
    assert_eq!(scene.tris[24], 1);
    assert_eq!(scene.trans.len(), 2 * face);
    assert_eq!(scene.trans[face + 24], 3);
}

#[test]
fn zone_connected_inner_lands_update_in_explicit_fill_scene_and_preview_cache() {
    use pcbcraft_engine::{
        ADD_DRAWING, CONNECT_PINS, INITIALIZE_BOARD_SETUP, PLACE_FOOTPRINT, PLACE_RESISTOR, Session,
        board::{
            fill,
            setup::LayerPurpose,
            track::{ADD_VIA, SET_VIA_PAD_STACK},
            zones::{ADD_ZONE, Options as ZoneOptions},
        },
    };
    use serde_json::json;

    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": session.revision()})).unwrap();
    let outline_layer = session.project().unwrap().boards().next().unwrap().layers().iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
    session
        .apply(
            ADD_DRAWING,
            &json!({
                "layer": outline_layer,
                "closed": true,
                "points": [
                    {"x_nm": 0, "y_nm": 0},
                    {"x_nm": 40_000_000, "y_nm": 0},
                    {"x_nm": 40_000_000, "y_nm": 20_000_000},
                    {"x_nm": 0, "y_nm": 20_000_000},
                ],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Place two resistors connected on pin 1 and assign standard through-hole footprints.
    session.apply(PLACE_RESISTOR, &json!({"x_nm": 0, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    session.apply(PLACE_RESISTOR, &json!({"x_nm": 20_000_000, "y_nm": 0, "expected_revision": session.revision()})).unwrap();
    let symbols: Vec<_> = session.project().unwrap().symbols().iter().map(|sym| sym.id()).collect();
    session
        .apply(
            CONNECT_PINS,
            &json!({
                "from": {"symbol": symbols[0], "terminal": "1"},
                "to": {"symbol": symbols[1], "terminal": "1"},
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    for (symbol, x_nm) in [(&symbols[0], 10_000_000), (&symbols[1], 30_000_000)] {
        session
            .apply(
                PLACE_FOOTPRINT,
                &json!({
                    "symbol": symbol,
                    "definition": "header-1x02-254",
                    "mapping": {"1": "1", "2": "2"},
                    "x_nm": x_nm,
                    "y_nm": 10_000_000,
                    "expected_revision": session.revision(),
                }),
            )
            .unwrap();
    }
    session.apply(pcbcraft_engine::board::update::INITIALIZE_BASELINE, &json!({"expected_revision": session.revision()})).unwrap();

    let board0 = session.project().unwrap().boards().next().unwrap();
    let order = board0.copper_order();
    let [_, in1, in2, _] = [order[0], order[1], order[2], order[3]];
    let fp_id = board0.footprints().next().unwrap().id;
    let pad_center = board0.footprints().find(|f| f.id == fp_id).unwrap().pads.into_iter().find(|p| p.number == "1").unwrap().center;
    let net_target = board0.net_class_target_for_copper(&format!("{fp_id}:1")).unwrap().unwrap();

    let via_at = json!({"x_nm": pad_center.x_nm + 4_000_000, "y_nm": pad_center.y_nm});
    session
        .apply(
            ADD_VIA,
            &json!({
                "at": via_at,
                "via_diameter_nm": 600_000,
                "via_drill_nm": 300_000,
                "target": net_target,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();
    let via_id = session.project().unwrap().boards().next().unwrap().vias()[0].id;

    // Add a same-net zone on In1 covering both pad 1 and the via; leave In2 empty.
    session
        .apply(
            ADD_ZONE,
            &json!({
                "layer": in1,
                "target": net_target,
                "options": ZoneOptions::default(),
                "points": [
                    {"x_nm": pad_center.x_nm - 3_000_000, "y_nm": pad_center.y_nm - 3_000_000},
                    {"x_nm": pad_center.x_nm + 7_000_000, "y_nm": pad_center.y_nm - 3_000_000},
                    {"x_nm": pad_center.x_nm + 7_000_000, "y_nm": pad_center.y_nm + 3_000_000},
                    {"x_nm": pad_center.x_nm - 3_000_000, "y_nm": pad_center.y_nm + 3_000_000},
                ],
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Enable dynamic unconnected inner-land removal on both the via and plated pad 1.
    session
        .execute(
            SET_VIA_PAD_STACK,
            &json!({
                "vias": [via_id],
                "pads": [{"footprint": fp_id, "pad": "1"}],
                "unconnected_lands": "remove",
                "dry_run": false,
                "expected_revision": session.revision(),
            }),
        )
        .unwrap();

    // Compute fill on demand WITHOUT populating project.board_fill (matching WASM/snapshot/raytrace).
    let project = Arc::new(session.project().unwrap().clone());
    let board = project.boards().next().unwrap();
    assert!(board.completed_zone_fill().is_none(), "live board_fill slot must remain empty");
    let computed_fill = fill::compute(board).unwrap();

    // 1. Explicit-fill scene::visit_tagged must render In1 via and pad rings and omit pours when pours=false.
    let (stock, thickness) = display_board(board, super::copper::CHORD_NM).unwrap();
    let collect_inner = |explicit_fill: Option<&fill::Fill>| {
        let mut inner_tags = std::collections::BTreeMap::<uuid::Uuid, (usize, usize, usize)>::new();
        scene::visit_tagged(
            &stock,
            board,
            thickness.nm(),
            super::copper::RASTER_OFFSET_MM,
            scene::Detail::STANDARD,
            Selection { layers: u128::MAX, visibility: Visibility { pours: false, ..Visibility::ALL }, fill: explicit_fill, artwork_only: false },
            |material, layer, _, _, tag| {
                if material != Material::Copper {
                    return;
                }
                let Some(layer) = layer else { return };
                let counts = inner_tags.entry(layer).or_default();
                match tag {
                    Tag::Via(_) => counts.0 += 1,
                    Tag::Pad(..) => counts.1 += 1,
                    Tag::Pour(_) => counts.2 += 1,
                    _ => {}
                }
            },
        )
        .unwrap();
        inner_tags
    };

    let without_fill = collect_inner(None);
    assert_eq!(without_fill.get(&in1).copied().unwrap_or_default().0, 0, "unfilled In1 must omit via ring");
    assert_eq!(without_fill.get(&in2).copied().unwrap_or_default().0, 0, "unused In2 must omit via ring");

    let with_fill = collect_inner(Some(&computed_fill));
    let (in1_via, in1_pad, in1_pour) = with_fill.get(&in1).copied().unwrap_or_default();
    let (in2_via, in2_pad, _) = with_fill.get(&in2).copied().unwrap_or_default();
    assert!(in1_via > 0, "explicit-fill scene must draw zone-connected via ring on In1");
    assert!(in1_pad > without_fill.get(&in1).copied().unwrap_or_default().1, "explicit-fill scene must draw zone-connected plated pad ring on In1");
    assert_eq!(in1_pour, 0, "visibility.pours=false must not emit pour triangles into base");
    assert_eq!(in2_via, 0, "unused In2 must still omit via ring");
    assert_eq!(in2_pad, without_fill.get(&in2).copied().unwrap_or_default().1, "unused In2 must still omit dynamic pad ring");

    // 2. PreviewCache::scene must rebuild base when fill_generation transitions None -> Some(1) -> None.
    let mut cache = PreviewCache::new(&project, board, session.revision()).unwrap();
    let colors = Colors::default();
    let mut request = super::native::Request {
        #[cfg(not(target_arch = "wasm32"))]
        view: crate::ViewId(0),
        target: board.target,
        revision: session.revision(),
        net_inspected: false,
        fill_generation: None,
        library_generation: 0,
        color_generation: 0,
        visible_layers: u128::MAX,
        visibility: Visibility { pours: false, components: false, ..Visibility::ALL },
    };
    let (_, scene_unfilled) = cache.scene(board, request, None, &colors).unwrap();
    request.fill_generation = Some(1);
    let (_, scene_filled) = cache.scene(board, request, Some(&computed_fill), &colors).unwrap();
    assert!(
        scene_filled.tris.len() > scene_unfilled.tris.len(),
        "PreviewCache::base must rebuild and add zone-connected inner rings when fill arrives"
    );
    request.visibility.pours = true;
    let (_, scene_with_pours) = cache.scene(board, request, Some(&computed_fill), &colors).unwrap();
    assert!(scene_with_pours.tris.len() > scene_filled.tris.len(), "enabling visibility.pours must still emit pour triangles");
    request.visibility.pours = false;
    request.fill_generation = None;
    let (_, scene_cleared) = cache.scene(board, request, None, &colors).unwrap();
    assert_eq!(scene_cleared.tris.len(), scene_unfilled.tris.len(), "PreviewCache::base must drop zone-connected inner rings when fill is cleared");
}
