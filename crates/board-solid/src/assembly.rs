//! The board solid and its placed component models as one STEP assembly, which SolidCraft
//! inserts with Insert STEP: one product for the board, one per used model, and one occurrence
//! per bound footprint at its component pose.
//!
//! The caller supplies the models and binds them to footprints; nothing here reads or stores a
//! model record. The assembly is derived from one immutable board snapshot and the same input
//! gives the same bytes. A placement-only move that leaves the substrate unchanged moves only
//! the affected model occurrence; moving a footprint with drills can change the substrate too.

use std::collections::BTreeMap;
use std::fmt;

use pcbcraft_engine::board::view::{BoardTarget, BoardView};
pub use pcbcraft_engine::board::model_pose::{component_pose, composed_model_pose, model_to_footprint_transform};
use pcbcraft_geometry::{AssemblyPart, Body, GeometryError, Occurrence, Transform, write_step_assembly};

use crate::BoardSolid;

/// The board's product and occurrence name in the assembly.
pub const BOARD_NAME: &str = "board";

/// A model bound to one placed footprint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Binding {
    /// The model placed (index into the models given to [`BoardAssembly::build`]).
    pub model: usize,
    /// Where the model sits in the footprint's model frame: the binding's alignment after any
    /// correction of the model file's own frame. A rotation and a translation only.
    pub alignment: Transform,
}

/// One placed footprint with a model.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedComponent {
    /// The footprint's ID.
    pub footprint: String,
    /// The model placed (index into the models given to [`BoardAssembly::build`]).
    pub model: usize,
    /// The model's pose in the board/1 frame.
    pub transform: Transform,
}

/// Why an assembly was not made.
#[derive(Clone, Debug, PartialEq)]
pub enum AssemblyError {
    /// Board Setup declares no finished thickness. Bottom parts sit on the bottom surface, so no
    /// nominal value stands in for it.
    NoFinishedThickness,
    /// A binding names a footprint that is not on the board.
    UnknownFootprint(String),
    /// A binding names a model that was not supplied.
    UnknownModel { footprint: String, model: usize },
    /// The board solid or the STEP writer refused.
    Geometry(GeometryError),
}

impl fmt::Display for AssemblyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoFinishedThickness => f.write_str("declare the finished board thickness in Board Setup before exporting the assembly"),
            Self::UnknownFootprint(id) => write!(f, "a model is bound to {id}, which is not on the board"),
            Self::UnknownModel { footprint, model } => write!(f, "{footprint} is bound to model {model}, which was not supplied"),
            Self::Geometry(e) => fmt::Display::fmt(e, f),
        }
    }
}

impl std::error::Error for AssemblyError {}

impl From<GeometryError> for AssemblyError {
    fn from(e: GeometryError) -> Self {
        Self::Geometry(e)
    }
}

/// A board and its bound component models as one STEP assembly. Derived data: never store it in
/// the project or history.
#[derive(Debug)]
pub struct BoardAssembly {
    pub target: BoardTarget,
    /// The declared finished thickness, in nanometres.
    pub thickness_nm: i64,
    /// Each placed footprint with a model, in board order.
    pub components: Vec<PlacedComponent>,
    /// The placed footprints without a binding, in board order. They get no body.
    pub unbound: Vec<String>,
    /// The AP242 STEP assembly: the board at the identity, then each component at its pose.
    pub step: Vec<u8>,
}

impl BoardAssembly {
    /// Make the assembly `name` of the explicitly addressed immutable board: its board solid
    /// ([`BoardSolid::build`]) and, for each placed footprint with a binding, its model at the
    /// component pose ([`component_pose`]). Each model is written once, however often it is
    /// placed; models no binding uses are neither validated nor written. Building changes no
    /// board state or undo.
    ///
    /// # Errors
    ///
    /// [`AssemblyError::NoFinishedThickness`] without a declared finished thickness; a binding to
    /// a footprint the board does not have or to a model not supplied; and the refusals of the
    /// board solid and [`write_step_assembly`].
    pub fn build(board: BoardView<'_>, name: &str, models: &[&Body], bindings: &BTreeMap<String, Binding>) -> Result<Self, AssemblyError> {
        let Some(thickness_nm) = board.setup().and_then(|setup| setup.stackup().finished_thickness_nm) else {
            return Err(AssemblyError::NoFinishedThickness);
        };
        let mut components = Vec::new();
        let mut unbound = Vec::new();
        for footprint in board.footprints() {
            let Some(binding) = bindings.get(&footprint.id) else {
                unbound.push(footprint.id);
                continue;
            };
            if binding.model >= models.len() {
                return Err(AssemblyError::UnknownModel { footprint: footprint.id, model: binding.model });
            }
            let transform = component_pose(footprint.position, footprint.rotation, footprint.bottom, thickness_nm, &binding.alignment);
            components.push(PlacedComponent { footprint: footprint.id, model: binding.model, transform });
        }
        if let Some(id) = bindings.keys().find(|id| !components.iter().any(|c| &c.footprint == *id)) {
            return Err(AssemblyError::UnknownFootprint(id.clone()));
        }

        let solid = BoardSolid::build(board)?;
        let board_bodies = [&solid.body];
        // Only pass bound models to the STEP writer, in caller order. Keep caller indices in
        // `components`, and remap only the STEP occurrences (whose part 0 is the board).
        let mut part_indices: BTreeMap<_, _> = components.iter().map(|c| (c.model, 0)).collect();
        let model_bodies: Vec<[&Body; 1]> = part_indices
            .iter_mut()
            .enumerate()
            .map(|(i, (&model, part))| {
                *part = i + 1;
                [models[model]]
            })
            .collect();
        let mut parts = vec![AssemblyPart { name: BOARD_NAME, bodies: &board_bodies }];
        parts.extend(model_bodies.iter().map(|bodies| AssemblyPart { name: bodies[0].name(), bodies }));
        let names: Vec<String> = components.iter().map(|c| format!("component:{}", c.footprint)).collect();
        let mut occurrences = vec![Occurrence { part: 0, name: BOARD_NAME, transform: Transform::IDENTITY }];
        occurrences.extend(components.iter().zip(&names).map(|(c, name)| Occurrence { part: part_indices[&c.model], name, transform: c.transform }));
        let step = write_step_assembly(name, &parts, &occurrences)?;
        Ok(Self { target: solid.target, thickness_nm, components, unbound, step })
    }
}
