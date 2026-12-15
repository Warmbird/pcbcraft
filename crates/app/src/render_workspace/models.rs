//! 3D component model resolution, content-hash cached STEP tessellation, and composed world-pose
//! placement shared across the GPU raster viewport, ray tracer, and headless snapshots.

use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock, Mutex},
};

use pcbcraft_engine::{
    board::{
        model_pose::{ModelState, ResolvedFootprintModel},
        view::BoardView,
    },
    library::sources::ModelAssetResolver,
};
use solidcore_record::Vec3;
use solidcraft_viewport::vec::{Bounds, Vec3Ops};

/// Hard per-model triangle cap so a malformed or ultra-dense STEP file cannot stall the viewport.
const MAX_MODEL_TRIANGLES: usize = 100_000;
/// Maximum number of distinct content-addressed STEP meshes kept in memory at once.
const MAX_CACHED_MESHES: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelIssue {
    pub(crate) footprint: String,
    pub(crate) reference: String,
    pub(crate) state: ModelState,
    pub(crate) reason: Option<String>,
}

/// Summary of every placed footprint's 3D model state on the rendered board.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModelCoverage {
    pub(crate) bound: usize,
    pub(crate) no_body: usize,
    pub(crate) unbound: usize,
    pub(crate) record_missing: usize,
    pub(crate) geometry_unavailable: usize,
    pub(crate) hash_mismatch: usize,
    pub(crate) kernel_unavailable: usize,
    pub(crate) unreadable: usize,
    pub(crate) issues: Vec<ModelIssue>,
}

impl ModelCoverage {
    fn record(&mut self, resolved: &ResolvedFootprintModel, override_state: Option<(ModelState, String)>) {
        let (state, reason) = match override_state {
            Some((state, reason)) => (state, Some(reason)),
            None => (resolved.state, resolved.reason.clone()),
        };
        match state {
            ModelState::Bound => self.bound += 1,
            ModelState::NoBody => self.no_body += 1,
            ModelState::Unbound => self.unbound += 1,
            ModelState::RecordMissing => self.record_missing += 1,
            ModelState::GeometryUnavailable => self.geometry_unavailable += 1,
            ModelState::HashMismatch => self.hash_mismatch += 1,
            ModelState::KernelUnavailable => self.kernel_unavailable += 1,
            ModelState::Unreadable => self.unreadable += 1,
        }
        if state.is_problem() {
            self.issues.push(ModelIssue {
                footprint: resolved.footprint.clone(),
                reference: resolved.reference.clone(),
                state,
                reason,
            });
        }
    }

    /// Concise non-blocking status notice when one or more bound 3D models could not be rendered.
    pub(crate) fn notice(&self) -> Option<String> {
        let count = self.issues.len();
        if count == 0 {
            return None;
        }
        let sample: Vec<_> = self
            .issues
            .iter()
            .take(3)
            .map(|issue| if issue.reference.is_empty() { issue.footprint.as_str() } else { issue.reference.as_str() })
            .collect();
        let suffix = if count > 3 { format!("{}, +{}", sample.join(", "), count - 3) } else { sample.join(", ") };
        Some(if count == 1 {
            format!("1 3D model unavailable ({suffix})")
        } else {
            format!("{count} 3D models unavailable ({suffix})")
        })
    }

    /// Structured summary for live render-pane inspection.
    pub(crate) fn inspect(&self) -> serde_json::Value {
        serde_json::json!({
            "bound": self.bound,
            "no_body": self.no_body,
            "unbound": self.unbound,
            "record_missing": self.record_missing,
            "geometry_unavailable": self.geometry_unavailable,
            "hash_mismatch": self.hash_mismatch,
            "kernel_unavailable": self.kernel_unavailable,
            "unreadable": self.unreadable,
            "issues": self.issues.iter().map(|issue| serde_json::json!({
                "footprint": issue.footprint,
                "reference": issue.reference,
                "state": issue.state.as_str(),
                "reason": issue.reason,
            })).collect::<Vec<_>>(),
        })
    }
}

struct CachedStepMesh {
    positions_nm: Vec<[i64; 3]>,
    triangles: Vec<[u32; 3]>,
}

type MeshCacheMap = BTreeMap<(String, u64), Result<Arc<CachedStepMesh>, String>>;

static MESH_CACHE: LazyLock<Mutex<MeshCacheMap>> = LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn tessellate_step_cached(sha256: &str, size_bytes: u64, bytes: &[u8]) -> Result<Arc<CachedStepMesh>, String> {
    let key = (sha256.to_owned(), size_bytes);
    if let Ok(cache) = MESH_CACHE.lock()
        && let Some(hit) = cache.get(&key)
    {
        return hit.clone();
    }
    let built = tessellate_step(bytes).map(Arc::new);
    if let Ok(mut cache) = MESH_CACHE.lock() {
        if cache.len() >= MAX_CACHED_MESHES
            && let Some(oldest) = cache.keys().next().cloned()
        {
            cache.remove(&oldest);
        }
        cache.insert(key, built.clone());
    }
    built
}

fn tessellate_step(bytes: &[u8]) -> Result<CachedStepMesh, String> {
    let read = pcbcraft_geometry::read_step(bytes).map_err(|e| e.to_string())?;
    if !read.refused.is_empty() {
        return Err(format!("STEP reader refused {} item(s): {}", read.refused.len(), read.refused[0].message));
    }
    if read.placements.is_empty() {
        return Err("STEP file contains no solid bodies".into());
    }
    let mut positions_nm = Vec::new();
    let mut triangles = Vec::new();
    for placement in &read.placements {
        let body = read
            .bodies
            .get(placement.body)
            .ok_or_else(|| "STEP placement references a missing body".to_owned())?
            .transformed(&placement.transform)
            .map_err(|e| e.to_string())?;
        let bbox = body.bounding_box().map_err(|e| e.to_string())?;
        let max_extent = (0..3).map(|i| bbox.max_nm[i].saturating_sub(bbox.min_nm[i])).max().unwrap_or(1_000_000);
        // Keep chord tolerance fine enough for small pins while staying above the kernel's 1e-6 * extent floor.
        let chord_nm = (max_extent / 200).clamp(20_000, 500_000).max(max_extent / 500_000 + 1);
        let mesh = pcbcraft_geometry::substrate::tessellate(&body, chord_nm).map_err(|e| e.to_string())?;
        if triangles.len().saturating_add(mesh.triangles.len()) > MAX_MODEL_TRIANGLES {
            return Err(format!("3D model exceeds the {MAX_MODEL_TRIANGLES}-triangle display budget"));
        }
        let base = u32::try_from(positions_nm.len()).map_err(|_| "3D model vertex count overflow".to_owned())?;
        positions_nm.extend_from_slice(&mesh.positions_nm);
        for [a, b, c] in mesh.triangles {
            triangles.push([base + a, base + b, base + c]);
        }
    }
    if triangles.is_empty() {
        return Err("STEP body produced no renderable triangles".into());
    }
    Ok(CachedStepMesh { positions_nm, triangles })
}

/// Emit tessellated triangles for every placed footprint with a readable bound 3D model,
/// transformed into the board's centered millimeter display frame (`P - center_mm`), expanding
/// `board_bounds` (in uncentered board millimeters) when models are emitted.
pub(super) fn visit(
    board: BoardView<'_>,
    thickness_nm: i64,
    resolver: Option<&ModelAssetResolver>,
    center_mm: Vec3,
    board_bounds: &mut Bounds,
    mut emit: impl FnMut([Vec3; 3], [Vec3; 3]),
) -> ModelCoverage {
    let mut coverage = ModelCoverage::default();
    for (resolved, bytes) in board.footprint_models_with_bytes(resolver) {
        if resolved.state != ModelState::Bound {
            coverage.record(&resolved, None);
            continue;
        }
        let (Some(bytes), Some(record)) = (bytes, resolved.record.as_deref()) else {
            coverage.record(&resolved, Some((ModelState::GeometryUnavailable, "model bytes were not supplied".into())));
            continue;
        };
        let Some(world_pose) = resolved.pose_for(resolved.position, resolved.rotation, resolved.bottom, thickness_nm) else {
            coverage.record(&resolved, Some((ModelState::RecordMissing, "model transform could not be composed".into())));
            continue;
        };
        let mesh = match tessellate_step_cached(&record.geometry.sha256, record.geometry.size_bytes, &bytes) {
            Ok(mesh) => mesh,
            Err(error) => {
                coverage.record(&resolved, Some((ModelState::Unreadable, error)));
                continue;
            }
        };
        let transformed: Vec<Vec3> = mesh
            .positions_nm
            .iter()
            .map(|&p_nm| {
                let placed = world_pose.apply_point_nm(p_nm);
                let mm = Vec3::new(placed[0] as f64, placed[1] as f64, placed[2] as f64) * 1e-6;
                board_bounds.add(mm);
                mm - center_mm
            })
            .collect();
        for &[i0, i1, i2] in &mesh.triangles {
            let points = [transformed[i0 as usize], transformed[i1 as usize], transformed[i2 as usize]];
            if let Some(normal) = (points[1] - points[0]).cross(points[2] - points[0]).normalized() {
                emit(points, [normal; 3]);
            }
        }
        coverage.record(&resolved, None);
    }
    coverage
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::Arc;

    use pcbcraft_board_solid::display_board;
    use pcbcraft_chrome::{render_workspace::Visibility, units::Unit};
    use pcbcraft_engine::{
        INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, Session,
        board::{
            drawing::ADD_DRAWING,
            model_pose::{ModelState, composed_model_pose},
            setup::LayerPurpose,
        },
        library::{
            parts::{Alignment, BOUND_PART_FORMAT, ModelRecord, PointNm, RotationMdeg, SourceFrame, UpAxis},
            sources::{Documents, NativeSource},
        },
        persistence::{decode_documents, encode_documents, prepare_opened},
        schematic::Point,
    };
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::{
        board_panels::properties as panel_props,
        editor_view::ViewId,
        render_workspace::{
            gpu::PreviewCache,
            native::Request,
            scene::{self, Colors, Material},
            snapshot::{StandardView, render_board_with_models},
        },
    };

    fn apply(session: &mut Session, id: &str, mut params: Value) {
        params["expected_revision"] = json!(session.revision());
        session.apply(id, &params).unwrap_or_else(|e| panic!("{id}: {e}"));
    }

    fn make_part_library(
        step_bytes: &[u8],
        source_frame: Option<Value>,
        alignment: Value,
        reader_bytes: Option<Vec<u8>>,
    ) -> NativeSource {
        let sha = format!("{:x}", Sha256::digest(step_bytes));
        let manifest = json!({"format":"pcbcraft-library/1","id":"mech-demo","name":"Mech Demo","license":"CC0-1.0"});
        let symbol = json!({
            "format":"pcbcraft-symbol/1","library":"mech-demo","id":"ic","revision":1,
            "name":"IC","reference_prefix":"U","default_value":"IC",
            "units":[{"unit":1,"pins":[
                {"number":"1","name":"P1","electrical_type":"passive","at":{"x_nm":-5_080_000,"y_nm":0},"length_nm":2_540_000,"orientation":"right"},
                {"number":"2","name":"P2","electrical_type":"passive","at":{"x_nm":5_080_000,"y_nm":0},"length_nm":2_540_000,"orientation":"left"}
            ],"shapes":[{"kind":"rectangle","start":{"x_nm":-2_540_000,"y_nm":-2_540_000},"end":{"x_nm":2_540_000,"y_nm":2_540_000}}]}]
        });
        let footprint = json!({
            "format":"pcbcraft-footprint/1","library":"mech-demo","id":"pkg-a","revision":1,
            "name":"PKG_A","reference_prefix":"U",
            "pads":[
                {"number":"1","at":{"x_nm":-1_000_000,"y_nm":0},"width_nm":800_000,"height_nm":1_200_000,"kind":"smd","shape":"rectangle","side":"front"},
                {"number":"2","at":{"x_nm":1_000_000,"y_nm":0},"width_nm":800_000,"height_nm":1_200_000,"kind":"smd","shape":"rectangle","side":"front"}
            ]
        });
        let mut model_json = json!({
            "format":"pcbcraft-model/1","library":"mech-demo","id":"body-a","revision":1,
            "name":"Body A","license":"CC0-1.0",
            "source":{"kind":"original","reference":"mech-test","locator":"spec86"},
            "redistribution":"allowed",
            "geometry":{"kind":"step","sha256":sha,"size_bytes":step_bytes.len()}
        });
        if let Some(sf) = source_frame {
            model_json["source_frame"] = sf;
        }
        let part = json!({
            "format":BOUND_PART_FORMAT,"library":"mech-demo","id":"ic-part","revision":1,
            "name":"IC Part","description":"Test IC","default_value":"IC","reference_prefix":"U",
            "symbol":{"library":"mech-demo","id":"ic","revision":1},
            "default_package":"pkg-a",
            "packages":{"pkg-a":{
                "footprint":{"library":"mech-demo","id":"pkg-a","revision":1},
                "pin_map":{"1":["1"],"2":["2"]},
                "model":{"kind":"library","definition":{"library":"mech-demo","id":"body-a","revision":1},"alignment":alignment}
            }}
        });
        let docs = Documents::from([
            ("library.json".into(), manifest.to_string()),
            ("symbols/ic.r1.json".into(), symbol.to_string()),
            ("footprints/pkg-a.r1.json".into(), footprint.to_string()),
            ("models/body-a.r1.json".into(), model_json.to_string()),
            ("parts/ic-part.r1.json".into(), part.to_string()),
        ]);
        let mut source = NativeSource::load(&docs).unwrap();
        if let Some(bytes) = reader_bytes {
            source = source.with_model_reader(move |_: &ModelRecord| Ok(bytes.clone()));
        }
        source
    }

    fn build_spec86_session(step_bytes: &[u8], source_frame: Option<Value>, alignment: Value) -> (Session, String, String, String) {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": true})).unwrap();
        let source = make_part_library(step_bytes, source_frame, alignment, Some(step_bytes.to_vec()));
        session.install_library_source("mech-demo", Arc::new(source)).unwrap();

        let project = session.snapshot().unwrap();
        let board_target = project.board_target().unwrap();
        let board_id = board_target.board.to_string();
        apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"board": board_id, "copper_layers": 2}));
        let mut setup = session.inspect()["project"]["board"]["setup"].clone();
        setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
        setup["stackup"]["declared_minimum_thickness_nm"] = json!(1_500_000);
        apply(&mut session, SET_BOARD_SETUP, json!({"board": board_id, "setup": setup}));

        // Outer closed 40 x 30 mm board outline + interior 8 x 6 mm cutout + 3 mm mounting hole.
        let outline_layer = session
            .snapshot()
            .unwrap()
            .board_view(board_target)
            .unwrap()
            .layers()
            .into_iter()
            .find(|l| l.purpose == LayerPurpose::Outline)
            .unwrap()
            .id
            .to_string();
        apply(
            &mut session,
            ADD_DRAWING,
            json!({
                "board": board_id, "layer": outline_layer, "closed": true, "stroke_nm": 100_000,
                "points": [
                    {"x_nm": 0, "y_nm": 0}, {"x_nm": 40_000_000, "y_nm": 0},
                    {"x_nm": 40_000_000, "y_nm": 30_000_000}, {"x_nm": 0, "y_nm": 30_000_000}
                ]
            }),
        );
        apply(
            &mut session,
            ADD_DRAWING,
            json!({
                "board": board_id, "layer": outline_layer, "closed": true, "stroke_nm": 100_000,
                "points": [
                    {"x_nm": 24_000_000, "y_nm": 12_000_000}, {"x_nm": 32_000_000, "y_nm": 12_000_000},
                    {"x_nm": 32_000_000, "y_nm": 18_000_000}, {"x_nm": 24_000_000, "y_nm": 18_000_000}
                ]
            }),
        );
        apply(
            &mut session,
            "pcb.add_via",
            json!({"board": board_id, "at": {"x_nm": 4_000_000, "y_nm": 4_000_000}, "via_diameter_nm": 4_000_000, "via_drill_nm": 3_000_000}),
        );

        // Place U1 and U2 from library part and push to board.
        let resolved = session
            .execute("library.resolve_part", &json!({"library":"mech-demo","definition":"ic-part","definition_revision":1}))
            .unwrap();
        let digest = resolved["digest"].as_str().unwrap().to_owned();
        for x in [10_000_000, 30_000_000] {
            apply(
                &mut session,
                "schematic.place_part",
                json!({"library":"mech-demo","definition":"ic-part","definition_revision":1,"definition_digest":digest,"x_nm":x,"y_nm":0}),
            );
        }
        let preview = session
            .execute("pcb.preview_update", &json!({"board": board_id, "expected_revision": session.revision()}))
            .unwrap();
        let token = preview["board_update_preview"]["plan_token"].as_str().unwrap().to_owned();
        apply(&mut session, "pcb.apply_update", json!({"board": board_id, "plan_token": token}));

        let inspected = session.inspect();
        let fps = inspected["project"]["board"]["footprints"].as_array().unwrap();
        assert_eq!(fps.len(), 2);
        let fp1 = fps[0]["id"].as_str().unwrap().to_owned();
        let fp2 = fps[1]["id"].as_str().unwrap().to_owned();

        // U1 on Top at (8, 8) mm, rot 0°; U2 on Bottom at (10, 10) mm, rot 180° (Scope 114 fixture).
        apply(
            &mut session,
            "pcb.set_footprint_transform",
            json!({"board": board_id, "footprint": fp1, "x_nm": 8_000_000, "y_nm": 8_000_000, "rotation": 0, "side": "front"}),
        );
        apply(
            &mut session,
            "pcb.set_footprint_transform",
            json!({"board": board_id, "footprint": fp2, "x_nm": 10_000_000, "y_nm": 10_000_000, "rotation": 180, "side": "back"}),
        );
        (session, board_id, fp1, fp2)
    }

    #[test]
    fn spec86_board_cutout_holes_top_bottom_models_move_undo_offline_and_missing_states() {
        let Ok(cuboid) = pcbcraft_geometry::Body::cuboid("body", [-1_000_000, 500_000, -1_500_000], [2_000_000, 1_000_000, 3_000_000]) else {
            return;
        };
        let step_bytes = pcbcraft_geometry::write_step("body", &[cuboid]).unwrap();
        // Y-up with origin_offset (0, 0, -0.5 mm) maps cuboid file bounds
        // X[-1,1] Y[0.5,1.5] Z[-1.5,1.5] -> model bounds X[-1,1] Y[-1.5,1.5] Z[0,1] mm!
        let sf_json = json!({"up_axis":"y","origin_offset":{"x_nm":0,"y_nm":0,"z_nm":-500_000}});
        let align_json = json!({"offset":{"x_nm":1_000_000,"y_nm":2_000_000,"z_nm":500_000},"rotation_mdeg":{"x":0,"y":0,"z":90_000}});
        let (mut session, board_id, fp1, fp2) = build_spec86_session(&step_bytes, Some(sf_json), align_json);

        // 1. Verify MCP / session.inspect() exposes composed world_pose within 1 nm for U1 (top) and U2 (bottom Scope 114 fixture).
        let inspected = session.inspect();
        let fps = inspected["project"]["board"]["footprints"].as_array().unwrap();
        let u1 = fps.iter().find(|f| f["id"] == fp1).unwrap();
        assert_eq!(u1["model"]["state"], "bound", "{u1}");
        let u2 = fps.iter().find(|f| f["id"] == fp2).unwrap();
        assert_eq!(u2["model"]["state"], "bound", "{u2}");
        assert_eq!(u2["model"]["storage"], "link");
        let expected_sf = SourceFrame { up_axis: Some(UpAxis::Y), origin_offset: Some(PointNm { x_nm: 0, y_nm: 0, z_nm: -500_000 }) };
        let expected_align = Alignment::new(PointNm { x_nm: 1_000_000, y_nm: 2_000_000, z_nm: 500_000 }, RotationMdeg { x: 0, y: 0, z: 90_000 })
            .unwrap()
            .unwrap();
        let thickness = session.snapshot().unwrap().board_view(session.snapshot().unwrap().board_target().unwrap()).unwrap().declared_thickness_nm().unwrap();
        let expected_pose = composed_model_pose(Point { x_nm: 10_000_000, y_nm: 10_000_000 }, 180, true, thickness, Some(&expected_align), Some(&expected_sf));
        let got_t = u2["model"]["world_pose"]["translation_nm"].as_array().unwrap();
        for i in 0..3 {
            assert!((got_t[i].as_i64().unwrap() - expected_pose.translation_nm[i]).abs() <= 1, "axis {i}: {u2}");
        }

        // 2. Verify Properties UI formatting exposes composed pose, source_frame, alignment and state.
        let project = session.snapshot().unwrap();
        let target = project.board_target().unwrap();
        let board = project.board_view(target).unwrap();
        let resolver = session.model_asset_resolver();
        let resolved_u2 = board.footprint_model(&fp2, Some(&resolver)).unwrap();
        assert_eq!(resolved_u2.state, ModelState::Bound);
        assert!(panel_props::format_source_frame(resolved_u2.source_frame.as_ref().unwrap(), Unit::Mm).contains("Y-up"));
        assert!(panel_props::format_alignment(resolved_u2.alignment.as_ref().unwrap(), Unit::Mm).contains("90°"));
        let pose_str = panel_props::format_model_transform(resolved_u2.world_pose.as_ref().unwrap(), Unit::Mm);
        assert!(pose_str.contains("11") && pose_str.contains("-12"), "unexpected pose label: {pose_str}");

        // 3. Verify 3D render_workspace renders both top (+Z > 0) and bottom (-Z < -thickness) models,
        //    cutout + mounting hole substrate succeeds, and snapshot pixels show ComponentBody on both sides.
        let (stock, mesh_thickness) = display_board(board, crate::render_workspace::copper::CHORD_NM).unwrap();
        let mut board_bounds = scene::substrate_bounds(&stock);
        let center = board_bounds.center();
        let mut tris = Vec::new();
        let coverage = visit(board, mesh_thickness.nm(), Some(&resolver), center, &mut board_bounds, |pts, _| tris.push(pts));
        assert_eq!(coverage.bound, 2);
        assert!(coverage.issues.is_empty());
        assert!(coverage.notice().is_none());
        assert!(!tris.is_empty());
        // Top model protrudes above Z = 0 (+0.5..+1.5 mm); bottom model protrudes below Z = -thickness (-2.1..-3.1 mm).
        assert!(board_bounds.max.z > 1.4, "top model Z extent missing: {:?}", board_bounds);
        assert!(board_bounds.min.z < -(mesh_thickness.nm() as f64 * 1e-6) - 1.4, "bottom model Z extent missing: {:?}", board_bounds);

        let mut cache = PreviewCache::new(&project, board, session.revision()).unwrap();
        let req = Request {
            view: ViewId(0),
            target,
            revision: session.revision(),
            models_fingerprint: resolver.fingerprint(),
            fill_generation: None,
            color_generation: 0,
            visible_layers: u128::MAX,
            visibility: Visibility::ALL,
        };
        let (gpu_bounds, gpu_scene, gpu_cov) = cache.scene(board, req, None, &Colors::default(), Some(&resolver)).unwrap();
        assert_eq!(gpu_cov.bound, 2);
        assert!(!gpu_scene.tris.is_empty());
        assert!(gpu_bounds.max.z > 1.0);

        let top_snap = render_board_with_models(board, Some(&resolver), StandardView::Top, [200, 150]).unwrap();
        let bottom_snap = render_board_with_models(board, Some(&resolver), StandardView::Bottom, [200, 150]).unwrap();
        let has_body_pixel = |img: &crate::render_workspace::snapshot::Image| {
            let [br, bg, bb, _] = Material::ComponentBody.rgba();
            img.rgba().as_chunks::<4>().0.iter().any(|px| {
                px[3] == 255
                    && (i16::from(px[0]) - i16::from(br)).abs() <= 35
                    && (i16::from(px[1]) - i16::from(bg)).abs() <= 35
                    && (i16::from(px[2]) - i16::from(bb)).abs() <= 35
            })
        };
        assert!(has_body_pixel(&top_snap.image), "top snapshot should show component body");
        assert!(has_body_pixel(&bottom_snap.image), "bottom snapshot should show bottom-side component body");

        // 4. Move U2 and undo: verify pose and 3D bounds shift and restore cleanly.
        let bounds_before = board_bounds;
        apply(
            &mut session,
            "pcb.set_footprint_transform",
            json!({"board": board_id, "footprint": fp2, "x_nm": 18_000_000, "y_nm": 12_000_000, "rotation": 90, "side": "back"}),
        );
        let moved = session.inspect();
        let u2_moved = moved["project"]["board"]["footprints"].as_array().unwrap().iter().find(|f| f["id"] == fp2).unwrap();
        assert_ne!(u2_moved["model"]["world_pose"], u2["model"]["world_pose"]);

        session.apply("edit.undo", &json!({})).unwrap();
        let undone = session.inspect();
        let u2_undone = undone["project"]["board"]["footprints"].as_array().unwrap().iter().find(|f| f["id"] == fp2).unwrap();
        assert_eq!(u2_undone["model"]["world_pose"], u2["model"]["world_pose"]);
        let undone_project = session.snapshot().unwrap();
        let undone_board = undone_project.board_view(target).unwrap();
        let mut undone_bounds = scene::substrate_bounds(&stock);
        visit(undone_board, mesh_thickness.nm(), Some(&resolver), undone_bounds.center(), &mut undone_bounds, |_, _| {});
        assert!((undone_bounds.min.x - bounds_before.min.x).abs() < 1e-6);
        assert!((undone_bounds.min.z - bounds_before.min.z).abs() < 1e-6);

        // 5. Embed models, save, and reopen offline with ZERO libraries installed.
        apply(&mut session, "project.set_model_storage", json!({"default": "embed"}));
        let docs = encode_documents(session.snapshot().unwrap()).unwrap();
        let reopened = prepare_opened(decode_documents(&docs).unwrap()).unwrap();
        let offline_board = reopened.board_view(target).unwrap();
        let mut offline_bounds = scene::substrate_bounds(&stock);
        let offline_cov = visit(offline_board, mesh_thickness.nm(), None, offline_bounds.center(), &mut offline_bounds, |_, _| {});
        assert_eq!(offline_cov.bound, 2, "embedded models must render offline without any library source");
        assert!(offline_cov.issues.is_empty());

        // 6. Exercise missing-model states: linked without library (GeometryUnavailable) + tampered hash (HashMismatch).
        apply(&mut session, "project.set_model_storage", json!({"default": "link"}));
        let linked_docs = encode_documents(session.snapshot().unwrap()).unwrap();
        let linked_offline = prepare_opened(decode_documents(&linked_docs).unwrap()).unwrap();
        let missing_board = linked_offline.board_view(target).unwrap();
        let mut missing_bounds = scene::substrate_bounds(&stock);
        let missing_cov = visit(missing_board, mesh_thickness.nm(), None, missing_bounds.center(), &mut missing_bounds, |_, _| {});
        assert_eq!(missing_cov.bound, 0);
        assert_eq!(missing_cov.geometry_unavailable, 2);
        assert!(missing_cov.notice().unwrap().contains("2 3D models unavailable"));

        // Tampered bytes from a library produce HashMismatch cleanly without aborting board render.
        let mut tampered_session = Session::default();
        let bad_source = make_part_library(&step_bytes, None, json!({}), Some(b"tampered".to_vec()));
        tampered_session.install_library_source("mech-demo", Arc::new(bad_source)).unwrap();
        let bad_resolver = tampered_session.model_asset_resolver();
        let mut bad_bounds = scene::substrate_bounds(&stock);
        let bad_cov = visit(missing_board, mesh_thickness.nm(), Some(&bad_resolver), bad_bounds.center(), &mut bad_bounds, |_, _| {});
        assert_eq!(bad_cov.hash_mismatch, 2);
        assert!(bad_cov.notice().is_some());
    }
}
