//! Board-owned impedance targets, declared dimensions and optional board-stack calculations.
//! Net classes bound to a profile take its declared width (and pair gap) on each layer.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Waker};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::super::work::{Progress, Source, yield_unit};
use super::super::{
    Board,
    materials::{Construction, MaterialRef},
    setup::{BoardSetup, Stratum},
};
use super::{CalculationStatus, Topology};
use crate::{CommandError, Project, Session};

/// Replace the board's impedance profile catalog, optionally as a dry run.
pub const SET: &str = "pcb.set_impedance_profiles";
/// Maximum number of profiles on one board.
pub const MAX_PROFILES: usize = 64;
/// Maximum number of signal rows in a profile.
pub const MAX_LAYERS: usize = 64;
const MAX_NAME: usize = 80;
const MAX_METHOD_NAME: usize = 120;
/// Largest declared track width or gap, in nanometers.
pub const MAX_DIMENSION_NM: u32 = 100_000_000;

/// Which electrical target the profile represents. Neither variant implies qualification.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    SingleEnded,
    Differential,
}

impl<'de> Deserialize<'de> for Mode {
    /// Accept only the documented string forms, not externally tagged objects.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "single_ended" => Ok(Self::SingleEnded),
            "differential" => Ok(Self::Differential),
            value => Err(serde::de::Error::unknown_variant(value, &["single_ended", "differential"])),
        }
    }
}

/// Nominal target and symmetric tolerance in integer milliohms, independent of geometry.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Target {
    pub mode: Mode,
    pub nominal_milliohm: u32,
    pub tolerance_milliohm: u32,
}

/// Declared trace geometry in integer nanometers, not a calculated impedance result.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Dimensions {
    pub width_nm: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap_nm: Option<u32>,
}

/// Bound calculation summary for one signal layer row, sharing `pcb.calculate_impedance` /
/// `pcb.estimate_impedance`'s contract (status, method, topology, reference layers and optional
/// impedance figure) plus an engine-computed fingerprint of the relevant board stackup inputs.
/// Binding a calculation never promotes an unverified estimate to a qualification.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CalculationBinding {
    pub status: CalculationStatus,
    pub method: String,
    pub topology: Topology,
    pub reference_layers: Vec<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selector: Option<super::DielectricSelector>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub z0_milliohm: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zdiff_milliohm: Option<u32>,
    /// Engine-owned digest tying the trial and its result to the relevant stack inputs.
    pub stack_fingerprint: String,
}

impl CalculationBinding {
    fn fingerprint(&self, stack: &str, signal: Uuid, dimensions: &Dimensions) -> String {
        let payload = json!([
            stack, signal, dimensions, self.topology, self.reference_layers, self.selector,
            self.method, self.status, self.z0_milliohm, self.zdiff_milliohm
        ]);
        format!("{:x}", Sha256::digest(payload.to_string().as_bytes()))
    }

    /// The caller can submit a result to bind, not confer a status. Reproduce it using the
    /// board-stack forward command's solver and defaults, including missing/unsupported states.
    fn reproduce(&self, setup: &BoardSetup, signal: Uuid, dimensions: &Dimensions) -> Result<Self, CommandError> {
        let request = super::ImpedanceRequest {
            signal_layer: signal,
            reference_layers: self.reference_layers.clone(),
            topology: self.topology,
            mode: super::CalculationMode::Forward,
            width_nm: Some(i64::from(dimensions.width_nm)),
            gap_nm: dimensions.gap_nm.map(i64::from),
            target_z0_milliohm: None,
            target_zdiff_milliohm: None,
            selector: self.selector.clone().unwrap_or_default(),
            model: None,
            cover_height_nm: None,
            cover_dk_millionths: None,
            uncoated: false,
        };
        let result = super::calculate_impedance(Some(setup), &request, super::command_solver(self.topology))?;
        let milliohms = |ohms: f64| (ohms * 1000.0).round() as u32;
        let estimate = result.estimate.unwrap_or_default();
        Ok(Self {
            status: result.status,
            method: result.method.name,
            topology: self.topology,
            reference_layers: request.reference_layers,
            selector: self.selector.clone(),
            z0_milliohm: estimate.z0_ohms.map(milliohms),
            zdiff_milliohm: estimate.zdiff_ohms.map(milliohms),
            stack_fingerprint: String::new(),
        })
    }
}

/// One signal copper layer. Calculation references do not assign routing reference intent.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Layer {
    pub signal: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Dimensions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calculation: Option<CalculationBinding>,
}

/// Engine-owned warning, not a measurement or a qualification.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
enum Status {
    #[serde(rename = "stale")]
    Stale,
}

impl<'de> Deserialize<'de> for Status {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "stale" => Ok(Self::Stale),
            other => Err(serde::de::Error::unknown_variant(other, &["stale"])),
        }
    }
}

/// A board-owned target and its declared geometry.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Profile {
    pub id: Uuid,
    pub name: String,
    pub target: Target,
    pub layers: Vec<Layer>,
    /// Project net classes whose routes on this board default to this profile's layer
    /// dimensions. The binding lives with the board because each board has its own stack.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classes: Option<Vec<Uuid>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<Status>,
}

impl Profile {
    /// Comparison key for catalog uniqueness and for choosing an unused editor default.
    /// Keep the original spelling in the record; do not normalize accents or whitespace.
    pub fn name_key(name: &str) -> String {
        unicase::UniCase::new(name).to_folded_case()
    }

    /// Start a target-only draft with a fresh stable identity and no layer declarations.
    pub fn new_target(name: String, target: Target) -> Result<Self, CommandError> {
        Ok(Self { id: crate::fresh_id()?, name, target, layers: Vec::new(), classes: None, status: None })
    }

    /// Has a physical edit invalidated this profile's stack context?
    pub fn is_stale(&self) -> bool {
        self.status.is_some()
    }

    pub(crate) fn mark_stale(&mut self) {
        self.status = Some(Status::Stale);
    }

    /// Bound class identities; an unbound profile has none.
    pub fn bound_classes(&self) -> &[Uuid] {
        self.classes.as_deref().unwrap_or_default()
    }
}

/// The layer dimensions one bound profile contributes to classified copper, keyed by signal
/// layer. Layers without declared dimensions are absent and keep the class or board default.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Binding {
    pub profile: Uuid,
    pub name: String,
    pub layers: BTreeMap<Uuid, Dimensions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<Status>,
}

/// Index one canonical board snapshot's class bindings. Only matched profiles materialize
/// their dimensions, and policies for different nets can share the same result.
#[derive(Clone)]
pub(crate) struct BindingIndex {
    by_class: BTreeMap<Uuid, usize>,
    bindings: Vec<OnceLock<Arc<Binding>>>,
}

#[cfg(test)]
thread_local! {
    static PROFILE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static BINDINGS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl BindingIndex {
    pub(crate) fn new(profiles: &[Profile]) -> Self {
        let mut by_class = BTreeMap::new();
        for (index, profile) in profiles.iter().enumerate() {
            #[cfg(test)]
            PROFILE_VISITS.set(PROFILE_VISITS.get() + 1);
            by_class.extend(profile.bound_classes().iter().map(|class| (*class, index)));
        }
        Self { by_class, bindings: vec![OnceLock::new(); profiles.len()] }
    }

    /// Return matches once each, in catalog order, independent of class order.
    pub(crate) fn resolve(&self, profiles: &[Profile], classes: &[Uuid]) -> Vec<Arc<Binding>> {
        let matches: BTreeSet<_> = classes.iter().filter_map(|class| self.by_class.get(class).copied()).collect();
        matches
            .into_iter()
            .map(|index| {
                self.bindings[index]
                    .get_or_init(|| {
                        #[cfg(test)]
                        BINDINGS_BUILT.set(BINDINGS_BUILT.get() + 1);
                        let profile = &profiles[index];
                        Arc::new(Binding {
                            profile: profile.id,
                            status: profile.status,
                            name: profile.name.clone(),
                            layers: profile.layers.iter().filter_map(|row| Some((row.signal, row.dimensions.clone()?))).collect(),
                        })
                    })
                    .clone()
            })
            .collect()
    }
}

/// Collect pinned material references used by dielectric strata in sorted order.
fn referenced_materials(strata: &[Stratum]) -> BTreeSet<MaterialRef> {
    let mut refs = BTreeSet::new();
    for stratum in strata {
        if let Stratum::Dielectric { construction: Some(construction), .. } = stratum {
            match construction {
                Construction::Core { material: Some(mat_ref), .. } => {
                    refs.insert(*mat_ref);
                }
                Construction::Core { material: None, .. } => {}
                Construction::Prepreg { plies } => {
                    for ply in plies {
                        if let Some(mat_ref) = ply.material {
                            refs.insert(mat_ref);
                        }
                    }
                }
            }
        }
    }
    refs
}

/// Compare only the stratum fields that impedance calculators read: order, identity, copper
/// finished thickness/tolerance/basis (excluding `role` and `base_copper`), and dielectric
/// thickness/tolerance/material/construction.
fn relevant_stratum_changed(before: &Stratum, after: &Stratum) -> bool {
    match (before, after) {
        (
            Stratum::Copper { layer: l1, thickness_nm: t1, thickness_tolerance_nm: tol1, thickness_basis: b1, .. },
            Stratum::Copper { layer: l2, thickness_nm: t2, thickness_tolerance_nm: tol2, thickness_basis: b2, .. },
        ) => l1 != l2 || t1 != t2 || tol1 != tol2 || b1 != b2,
        (
            Stratum::Dielectric { id: i1, material: m1, construction: c1, thickness_tolerance_nm: tol1, thickness_nm: t1 },
            Stratum::Dielectric { id: i2, material: m2, construction: c2, thickness_tolerance_nm: tol2, thickness_nm: t2 },
        ) => i1 != i2 || m1 != m2 || c1 != c2 || tol1 != tol2 || t1 != t2,
        _ => true,
    }
}

/// Compare only the dielectric reports of materials referenced by dielectric strata.
fn relevant_materials_changed(before: &BoardSetup, after: &BoardSetup) -> bool {
    let before_refs = referenced_materials(&before.stackup().strata);
    let after_refs = referenced_materials(&after.stackup().strata);
    if before_refs != after_refs {
        return true;
    }
    before_refs.into_iter().any(|mat_ref| {
        let old_dielectric = before.materials().iter().find(|m| m.reference() == mat_ref).map(|m| m.dielectric.as_slice());
        let new_dielectric = after.materials().iter().find(|m| m.reference() == mat_ref).map(|m| m.dielectric.as_slice());
        old_dielectric != new_dielectric
    })
}

/// All signals share the physical stack; only the two outer layers add a mask. Avoid
/// serializing the same material catalog for every bound row, including during reopen.
#[derive(Default)]
struct StackFingerprints {
    front: OnceLock<String>,
    back: OnceLock<String>,
    inner: OnceLock<String>,
}

impl StackFingerprints {
    fn get(&self, setup: &BoardSetup, signal: Uuid) -> &str {
        let strata = &setup.stackup().strata;
        let slot = if matches!(strata.first(), Some(Stratum::Copper { layer, .. }) if *layer == signal) {
            &self.front
        } else if matches!(strata.last(), Some(Stratum::Copper { layer, .. }) if *layer == signal) {
            &self.back
        } else {
            &self.inner
        };
        slot.get_or_init(|| relevant_stack_fingerprint(setup, signal))
    }
}

/// Deterministic SHA-256 fingerprint of the board stackup inputs relevant to `signal`:
/// stratum order/identity, copper finished thickness/tolerance/basis, dielectric
/// thickness/tolerance/material/construction, referenced material dielectric reports,
/// and the corresponding surface solder mask when `signal` is an outer copper layer.
fn relevant_stack_fingerprint(setup: &BoardSetup, signal: Uuid) -> String {
    let stackup = setup.stackup();
    let strata: Vec<Value> = stackup
        .strata
        .iter()
        .map(|stratum| match stratum {
            Stratum::Copper { layer, thickness_nm, thickness_tolerance_nm, thickness_basis, .. } => json!({
                "kind": "copper",
                "layer": layer,
                "thickness_nm": thickness_nm,
                "thickness_tolerance_nm": thickness_tolerance_nm,
                "thickness_basis": thickness_basis,
            }),
            Stratum::Dielectric { id, material, construction, thickness_tolerance_nm, thickness_nm } => json!({
                "kind": "dielectric",
                "id": id,
                "material": material,
                "construction": construction,
                "thickness_tolerance_nm": thickness_tolerance_nm,
                "thickness_nm": thickness_nm,
            }),
        })
        .collect();
    let materials: Vec<Value> = referenced_materials(&stackup.strata)
        .into_iter()
        .map(|mat_ref| {
            let dielectric = setup.materials().iter().find(|m| m.reference() == mat_ref).map(|m| &m.dielectric);
            json!({"ref": mat_ref, "dielectric": dielectric})
        })
        .collect();
    let front_mask = matches!(stackup.strata.first(), Some(Stratum::Copper { layer, .. }) if *layer == signal).then_some(&stackup.front_solder_mask);
    let back_mask = matches!(stackup.strata.last(), Some(Stratum::Copper { layer, .. }) if *layer == signal).then_some(&stackup.back_solder_mask);
    let payload = json!({
        "strata": strata,
        "materials": materials,
        "front_solder_mask": front_mask,
        "back_solder_mask": back_mask,
    });
    format!("{:x}", Sha256::digest(payload.to_string().as_bytes()))
}

/// Reference selection is a calculation input, not owned by a profile. Without a
/// pinned reference, a signal row can span the stack. Cover affects only its surface.
/// Compares only fields read by impedance calculators (excluding copper role and base copper).
pub(crate) fn affected_profiles(profiles: &[Profile], before: &BoardSetup, after: &BoardSetup) -> BTreeSet<Uuid> {
    let old = before.stackup();
    let new = after.stackup();
    let changed = old.strata.len() != new.strata.len()
        || old.strata.iter().zip(&new.strata).any(|(a, b)| relevant_stratum_changed(a, b))
        || relevant_materials_changed(before, after);
    let front = old.front_solder_mask != new.front_solder_mask;
    let back = old.back_solder_mask != new.back_solder_mask;
    profiles
        .iter()
        .filter(|profile| {
            profile.layers.iter().any(|row| {
                changed
                    || (front && matches!(old.strata.first(), Some(Stratum::Copper { layer, .. }) if *layer == row.signal))
                    || (back && matches!(old.strata.last(), Some(Stratum::Copper { layer, .. }) if *layer == row.signal))
            })
        })
        .map(|profile| profile.id)
        .collect()
}

/// After a three-way project merge, mark any profile stale whose source copy had a different
/// relevant stackup from the merged board.
pub(crate) fn reconcile_merged_staleness(
    profiles: &mut [Profile],
    merged_setup: Option<&BoardSetup>,
    ours: (&[Profile], Option<&BoardSetup>),
    theirs: (&[Profile], Option<&BoardSetup>),
) {
    let Some(after) = merged_setup else { return };
    // The document reader has already reconciled calculation fingerprints. Declarations
    // without a calculation still need to be checked against the copy they came from.
    for profile in profiles.iter_mut() {
        if profile.layers.is_empty() || profile.is_stale() {
            continue;
        }
        let in_ours = ours.0.iter().find(|p| p.id == profile.id);
        let in_theirs = theirs.0.iter().find(|p| p.id == profile.id);
        let check_ours = match (in_ours, in_theirs) {
            (Some(o), Some(t)) if o != t => profile != t,
            (Some(_), _) => true,
            (None, _) => false,
        };
        let check_theirs = match (in_ours, in_theirs) {
            (Some(o), Some(t)) if o != t => profile != o,
            (_, Some(_)) => true,
            (_, None) => false,
        };
        let differs = |source_setup: Option<&BoardSetup>| match source_setup {
            Some(before) => !affected_profiles(std::slice::from_ref(profile), before, after).is_empty(),
            None => true,
        };
        if (check_ours && differs(ours.1)) || (check_theirs && differs(theirs.1)) {
            profile.mark_stale();
        }
    }
}

/// Attach matching declared profile entries to a fresh calculation result.
/// A fresh calculation on the current stack is not itself stale: `profile_stale` describes the
/// stored profile declaration, and `bound_calculation_current` reports whether any bound
/// calculation fingerprint on that row still matches the current stack.
pub(super) fn matches_for_trial(project: &Project, signal: Uuid, width: i64, gap: Option<i64>) -> Vec<Value> {
    let fingerprints = StackFingerprints::default();
    project
        .impedance_profiles()
        .iter()
        .filter_map(|profile| {
            let row = profile.layers.binary_search_by_key(&signal, |row| row.signal).ok()?;
            let layer = &profile.layers[row];
            let dimensions = layer.dimensions.as_ref()?;
            (i64::from(dimensions.width_nm) == width && dimensions.gap_nm.map(i64::from) == gap).then(|| {
                let mut entry = json!({
                    "profile": profile.id,
                    "target": profile.target,
                    "profile_stale": profile.is_stale(),
                });
                if let Some(calc) = &layer.calculation {
                    entry["bound_calculation_status"] = json!(calc.status);
                    let current = !profile.is_stale()
                        && project.board_setup().is_some_and(|setup| {
                            calc.stack_fingerprint == calc.fingerprint(fingerprints.get(setup, signal), signal, dimensions)
                        });
                    entry["bound_calculation_current"] = json!(current);
                }
                entry
            })
        })
        .collect()
}

/// Refuse class bindings that name no class in the project catalog. Kept apart from `validate`
/// because board documents decode before the project catalog is installed.
pub(crate) fn validate_bindings(profiles: &[Profile], catalog: &crate::net_classes::Catalog) -> Result<(), String> {
    match profiles.iter().find(|profile| profile.bound_classes().iter().any(|class| catalog.get(*class).is_none())) {
        Some(profile) => Err(format!("impedance profile {}: bound net classes must exist in this project", profile.name)),
        None => Ok(()),
    }
}

/// Whether any profile carries a class binding, which needs the binding board header.
pub(crate) fn has_bindings(profiles: &[Profile]) -> bool {
    profiles.iter().any(|profile| profile.classes.is_some())
}

/// Whether any profile carries stale status or a bound calculation, which needs `board/103`.
pub(crate) fn needs_stale_format(profiles: &[Profile]) -> bool {
    profiles.iter().any(|profile| profile.is_stale() || profile.layers.iter().any(|row| row.calculation.is_some()))
}

/// Require the same hyphenated, non-nil UUID representation as the public schema.
fn profile_id<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Uuid, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text.len() == 36
        && let Ok(id) = Uuid::parse_str(&text)
        && !id.is_nil()
    {
        return Ok(id);
    }
    Err(serde::de::Error::custom("expected a non-nil hyphenated UUID"))
}

/// Require an object without buffering keys: derived field readers still reject duplicates.
fn object<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<T, D::Error> {
    struct Object<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Object<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an impedance profile record object")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    de.deserialize_map(Object(std::marker::PhantomData))
}

impl<'de> Deserialize<'de> for Target {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            mode: Mode,
            nominal_milliohm: u32,
            tolerance_milliohm: u32,
        }
        let fields: Fields = object(de)?;
        Ok(Self { mode: fields.mode, nominal_milliohm: fields.nominal_milliohm, tolerance_milliohm: fields.tolerance_milliohm })
    }
}

impl<'de> Deserialize<'de> for Dimensions {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            width_nm: u32,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            gap_nm: Option<u32>,
        }
        let fields: Fields = object(de)?;
        Ok(Self { width_nm: fields.width_nm, gap_nm: fields.gap_nm })
    }
}

fn profile_ids<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Uuid>, D::Error> {
    struct Entry(Uuid);
    impl<'de> Deserialize<'de> for Entry {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            profile_id(deserializer).map(Self)
        }
    }
    Vec::<Entry>::deserialize(deserializer).map(|ids| ids.into_iter().map(|id| id.0).collect())
}

fn selector<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<super::DielectricSelector>, D::Error> {
    let value = Value::deserialize(de)?;
    super::check_selector_shape(&value).map_err(serde::de::Error::custom)?;
    super::DielectricSelector::deserialize(value).map(Some).map_err(serde::de::Error::custom)
}

impl<'de> Deserialize<'de> for CalculationBinding {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            status: CalculationStatus,
            method: String,
            topology: Topology,
            #[serde(deserialize_with = "profile_ids")]
            reference_layers: Vec<Uuid>,
            #[serde(default, deserialize_with = "selector")]
            selector: Option<super::DielectricSelector>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            z0_milliohm: Option<u32>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            zdiff_milliohm: Option<u32>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            stack_fingerprint: Option<String>,
        }
        let fields: Fields = object(de)?;
        Ok(Self {
            status: fields.status,
            method: fields.method,
            topology: fields.topology,
            reference_layers: fields.reference_layers,
            selector: fields.selector,
            z0_milliohm: fields.z0_milliohm,
            zdiff_milliohm: fields.zdiff_milliohm,
            stack_fingerprint: fields.stack_fingerprint.unwrap_or_default(),
        })
    }
}

impl<'de> Deserialize<'de> for Layer {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(deserialize_with = "profile_id")]
            signal: Uuid,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            dimensions: Option<Dimensions>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            calculation: Option<CalculationBinding>,
        }
        let fields: Fields = object(de)?;
        Ok(Self { signal: fields.signal, dimensions: fields.dimensions, calculation: fields.calculation })
    }
}

impl<'de> Deserialize<'de> for Profile {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(deserialize_with = "profile_id")]
            id: Uuid,
            name: String,
            target: Target,
            layers: Vec<Layer>,
            #[serde(default, deserialize_with = "optional_profile_ids")]
            classes: Option<Vec<Uuid>>,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            status: Option<Status>,
        }
        let fields: Fields = object(de)?;
        Ok(Self { id: fields.id, name: fields.name, target: fields.target, layers: fields.layers, classes: fields.classes, status: fields.status })
    }
}

/// Canonical spellings let JSON Schema's string uniqueness match UUID equality.
fn optional_profile_ids<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<Uuid>>, D::Error> {
    struct ProfileId(Uuid);
    impl<'de> Deserialize<'de> for ProfileId {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let text = String::deserialize(deserializer)?;
            if let Ok(id) = Uuid::parse_str(&text)
                && !id.is_nil()
                && id.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == text.as_str()
            {
                return Ok(Self(id));
            }
            Err(serde::de::Error::custom("expected a non-nil lowercase hyphenated class UUID"))
        }
    }
    Vec::<ProfileId>::deserialize(deserializer).map(|ids| Some(ids.into_iter().map(|id| id.0).collect()))
}

/// Describe the integer token rule JSON Schema's numeric model cannot enforce itself.
fn integer_schema(minimum: u32, maximum: u32) -> Value {
    json!({"type":"integer","minimum":minimum,"maximum":maximum,"description":"Use an integer JSON token, not decimal or exponent notation."})
}

fn profile_uuid_schema() -> Value {
    json!({"type":"string","format":"uuid","pattern":"^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$","not":{"const":"00000000-0000-0000-0000-000000000000"}})
}

/// Schema for the optional `review_profiles` list on `pcb.set_impedance_profiles`.
pub(crate) fn review_profiles_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_PROFILES,"uniqueItems":true,"items":profile_uuid_schema()})
}

/// Publish static shape and bounds. Identity uniqueness, target arithmetic and physical stack checks run in the engine.
pub(crate) fn schema() -> Value {
    let uuid = profile_uuid_schema();
    let mut class_id = uuid.clone();
    class_id["pattern"] = json!("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$");
    class_id["maxLength"] = json!(36);
    // Match Rust's Unicode White_Space/Control classes explicitly so ECMA and Rust validators agree.
    let edge = r"[^\u0000-\u0020\u007F-\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]";
    let name = json!({"type":"string","minLength":1,"maxLength":MAX_NAME,"pattern":format!("^{edge}(?:[\\s\\S]*{edge})?$"),"not":{"pattern":r"[\u0000-\u001F\u007F-\u009F]"}});
    let method = json!({"type":"string","minLength":1,"maxLength":MAX_METHOD_NAME,"pattern":format!("^{edge}(?:[\\s\\S]*{edge})?$"),"not":{"pattern":r"[\u0000-\u001F\u007F-\u009F]"}});
    let dimension = integer_schema(1, MAX_DIMENSION_NM);
    let impedance_value = json!({"type":"integer","minimum":1,"maximum":u32::MAX});
    let selector = crate::ParamKind::ImpedanceSelector.schema();
    let profile = |mode: &str, differential: bool| {
        let dimensions = if differential {
            json!({"type":"object","additionalProperties":false,"required":["width_nm","gap_nm"],"properties":{"width_nm":dimension,"gap_nm":dimension}})
        } else {
            json!({"type":"object","additionalProperties":false,"required":["width_nm"],"properties":{"width_nm":dimension}})
        };
        let calculation = if differential {
            json!({
                "type":"object","additionalProperties":false,"required":["status","method","topology","reference_layers"],"properties":{
                    "status":{"type":"string","enum":["estimated","qualified","external","missing_input","unsupported"]},
                    "method":method,
                    "topology":{"type":"string","enum":["edge_coupled_microstrip","edge_coupled_stripline"]},
                    "reference_layers":{"type":"array","minItems":1,"maxItems":2,"items":uuid},
                    "selector":selector,
                    "zdiff_milliohm":impedance_value
                }
            })
        } else {
            json!({
                "type":"object","additionalProperties":false,"required":["status","method","topology","reference_layers"],"properties":{
                    "status":{"type":"string","enum":["estimated","qualified","external","missing_input","unsupported"]},
                    "method":method,
                    "topology":{"type":"string","enum":["surface_microstrip","embedded_microstrip","symmetric_stripline","asymmetric_stripline"]},
                    "reference_layers":{"type":"array","minItems":1,"maxItems":2,"items":uuid},
                    "selector":selector,
                    "z0_milliohm":impedance_value
                }
            })
        };
        json!({
            "type":"object", "additionalProperties":false, "required":["id","name","target","layers"], "properties":{
                "id":uuid, "name":name,
                "target":{"type":"object","additionalProperties":false,"required":["mode","nominal_milliohm","tolerance_milliohm"],"properties":{
                    "mode":{"type":"string","const":mode},
                    "nominal_milliohm":integer_schema(1, u32::MAX),
                    "tolerance_milliohm":integer_schema(0, u32::MAX / 2)
                }},
                "layers":{"type":"array","maxItems":MAX_LAYERS,"items":{
                    "type":"object","additionalProperties":false,"required":["signal"],"properties":{
                        "signal":uuid,
                        "dimensions":dimensions,
                        "calculation":calculation
                    }
                }},
                "classes":{"type":"array","minItems":1,"maxItems":crate::net_classes::MAX_CLASSES,"uniqueItems":true,"items":class_id}
            }
        })
    };
    json!({"type":"array", "maxItems":MAX_PROFILES, "items":{"oneOf":[profile("single_ended", false), profile("differential", true)]}})
}

/// Refuse ambiguous or dangling records and invalid geometry against the current physical stack.
/// Empty catalogs are valid without setup. A profile may retain just its target; reference coverage
/// and whether the declared geometry reaches that target are intentionally not evaluated here.
pub(crate) fn validate(profiles: &[Profile], setup: Option<&BoardSetup>) -> Result<(), String> {
    if profiles.is_empty() {
        return Ok(());
    }
    if profiles.len() > MAX_PROFILES {
        return Err(format!("impedance profiles exceed the limit of {MAX_PROFILES}"));
    }
    let stack = &setup.ok_or("impedance profiles require board setup")?.stackup().strata;
    let copper: BTreeSet<_> = stack
        .iter()
        .filter_map(|stratum| match stratum {
            Stratum::Copper { layer, .. } => Some(*layer),
            Stratum::Dielectric { .. } => None,
        })
        .collect();
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut bound = BTreeSet::new();
    for profile in profiles {
        if profile.id.is_nil() || !ids.insert(profile.id) {
            return Err("impedance profile IDs must be non-nil and unique".into());
        }
        let name = &profile.name;
        if name.is_empty()
            || name.trim() != name
            || name.chars().count() > MAX_NAME
            || name.chars().any(char::is_control)
            || !names.insert(Profile::name_key(name))
        {
            return Err(format!("impedance profile names must be unique, with 1 to {MAX_NAME} characters and no padding or controls"));
        }
        let target = &profile.target;
        if target.tolerance_milliohm >= target.nominal_milliohm || target.nominal_milliohm.checked_add(target.tolerance_milliohm).is_none() {
            return Err(format!("impedance profile {name}: target and tolerance must give a positive, representable range"));
        }
        if profile.layers.len() > MAX_LAYERS {
            return Err(format!("impedance profile {name}: too many signal layers"));
        }
        let mut signals = BTreeSet::new();
        for row in &profile.layers {
            if !copper.contains(&row.signal) {
                return Err(format!("impedance profile {name}: signal layer must be copper on this board"));
            }
            if !signals.insert(row.signal) {
                return Err(format!("impedance profile {name}: duplicate signal layer"));
            }
            if let Some(dimensions) = &row.dimensions
                && (!(1..=MAX_DIMENSION_NM).contains(&dimensions.width_nm)
                    || match (target.mode, dimensions.gap_nm) {
                        (Mode::SingleEnded, None) => false,
                        (Mode::Differential, Some(gap)) => !(1..=MAX_DIMENSION_NM).contains(&gap),
                        _ => true,
                    })
            {
                return Err(format!("impedance profile {name}: dimensions need a bounded positive width and a gap only for a differential pair"));
            }
            if let Some(calc) = &row.calculation {
                if calc.method.is_empty()
                    || calc.method.trim() != calc.method
                    || calc.method.chars().count() > MAX_METHOD_NAME
                    || calc.method.chars().any(char::is_control)
                {
                    return Err(format!(
                        "impedance profile {name}: bound calculation method must be 1 to {MAX_METHOD_NAME} trimmed non-control characters"
                    ));
                }
                if calc.topology.is_differential() != (target.mode == Mode::Differential) {
                    return Err(format!("impedance profile {name}: bound calculation topology must match target mode"));
                }
                let expected_refs = if calc.topology.requires_two_references() { 2 } else { 1 };
                if calc.reference_layers.len() != expected_refs
                    || calc.reference_layers.iter().any(|r| !copper.contains(r) || *r == row.signal)
                    || (calc.reference_layers.len() == 2 && calc.reference_layers[0] == calc.reference_layers[1])
                {
                    return Err(format!(
                        "impedance profile {name}: bound calculation reference_layers must list {expected_refs} distinct copper layer(s) different from signal"
                    ));
                }
                if row.dimensions.is_none() {
                    return Err(format!("impedance profile {name}: bound calculation requires declared dimensions"));
                }
                let invalid_figure = if !calc.status.has_number() {
                    calc.z0_milliohm.is_some() || calc.zdiff_milliohm.is_some()
                } else {
                    match target.mode {
                        Mode::SingleEnded => calc.zdiff_milliohm.is_some() || calc.z0_milliohm.unwrap_or_default() == 0,
                        Mode::Differential => calc.z0_milliohm.is_some() || calc.zdiff_milliohm.unwrap_or_default() == 0,
                    }
                };
                if invalid_figure {
                    return Err(format!(
                        "impedance profile {name}: bound calculation impedance figure must match mode and be omitted when status has no number"
                    ));
                }
                if calc.stack_fingerprint.len() != 64 || !calc.stack_fingerprint.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                    return Err(format!("impedance profile {name}: bound calculation stack_fingerprint must be 64 lowercase hexadecimal digits"));
                }
            }
        }
        if let Some(classes) = &profile.classes
            && (classes.is_empty() || classes.len() > crate::net_classes::MAX_CLASSES)
        {
            return Err(format!(
                "impedance profile {name}: bound classes must list 1 to {} classes; omit them to leave the profile unbound",
                crate::net_classes::MAX_CLASSES
            ));
        }
        // A class bound to two profiles would leave its routing width on a layer ambiguous.
        if profile.bound_classes().iter().any(|class| class.is_nil() || !bound.insert(*class)) {
            return Err(format!("impedance profile {name}: bound net classes must be non-nil and bound to only one profile"));
        }
    }
    Ok(())
}

/// Validate once, then put profiles and layer rows in stable identity order for no-op comparisons and saves.
pub(crate) fn canonicalize(profiles: &mut [Profile], setup: Option<&BoardSetup>) -> Result<(), String> {
    validate(profiles, setup)?;
    let fingerprints = StackFingerprints::default();
    for profile in profiles.iter_mut() {
        if let Some(setup) = setup
            && profile.layers.iter().any(|row| {
                let (Some(calc), Some(dimensions)) = (&row.calculation, &row.dimensions) else { return false };
                calc.stack_fingerprint != calc.fingerprint(fingerprints.get(setup, row.signal), row.signal, dimensions)
            })
        {
            profile.mark_stale();
        }
        profile.layers.sort_by_key(|layer| layer.signal);
        if let Some(classes) = &mut profile.classes {
            classes.sort();
        }
    }
    profiles.sort_by_key(|profile| profile.id);
    Ok(())
}

/// Immutable profile admission plus resumable preparation. Dropping the job does not edit the session.
pub struct ProfileJob {
    source: Source,
    work: Pin<Box<dyn Future<Output = Result<PreparedProfiles, CommandError>> + Send>>,
    units: usize,
    result: Option<Result<PreparedProfiles, CommandError>>,
}

impl ProfileJob {
    /// Board and revision captured at admission.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Completed preparation units (not an elapsed-time estimate).
    pub fn progress(&self) -> Progress {
        Progress { stage: "Impedance profiles", completed: self.units, total: 0 }
    }

    /// Poll at most the requested number of work units.
    pub fn step(&mut self, budget: usize) -> bool {
        let context = &mut Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if self.result.is_some() {
                return true;
            }
            match self.work.as_mut().poll(context) {
                Poll::Pending => self.units += 1,
                Poll::Ready(result) => {
                    self.result = Some(result);
                    return true;
                }
            }
        }
        self.result.is_some()
    }

    /// Consume a completed preparation result without exposing a writable candidate.
    pub fn take_result(&mut self) -> Result<Option<PreparedProfiles>, CommandError> {
        self.result.take().transpose()
    }

    /// Synchronous hosts drive the identical preparation to completion.
    pub fn finish(mut self) -> Result<PreparedProfiles, CommandError> {
        while !self.step(256) {}
        self.take_result()?.ok_or_else(|| CommandError::Unavailable("profile preparation did not return a result".into()))
    }
}

/// Validated candidate with its originating snapshot and command report.
pub struct PreparedProfiles {
    source: Source,
    candidate: Option<Project>,
    params: Value,
    report: Value,
}

impl PreparedProfiles {
    /// An effectful application needs the originating host's commit authority.
    pub fn is_effectful(&self) -> bool {
        self.candidate.is_some()
    }
}

impl Project {
    /// The existing board-owned catalog in stable identity order.
    pub fn impedance_profiles(&self) -> &[Profile] {
        &self.board.impedance_profiles
    }
}

impl Session {
    /// Admit the shared edit without copying the board or running the native writer.
    pub fn prepare_impedance_profiles(&self, params: Value) -> Result<ProfileJob, CommandError> {
        self.authorize_command(SET)?;
        self.refuse_stale(SET, &params)?;
        self.validate_project_command(SET, &params)?;
        self.check_revision(&params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = snapshot.board_target().ok_or_else(|| CommandError::Unavailable("no board is open".into()))?;
        let view = snapshot.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board target".into()))?;
        let effective = view.effective_rules();
        let source = Source {
            fill_authority: snapshot.fill_authority(),
            fill_slot_stamp: None,
            snapshot,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            target,
            effective,
        };
        Ok(ProfileJob { work: Box::pin(prepare(source.clone(), params)), source, units: 0, result: None })
    }

    /// Recheck the originating session and board, then acquire host authority immediately before
    /// publication. Preview and no-op never ask for an edit grant or write history.
    pub fn commit_impedance_profiles<E: From<CommandError>>(
        &mut self,
        prepared: PreparedProfiles,
        authorize: impl FnOnce() -> Result<(), E>,
    ) -> Result<Value, E> {
        self.authorize_command(SET)?;
        if !prepared.source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() }.into());
        }
        if let Some(project) = prepared.candidate {
            authorize()?;
            self.publish_prepared_change(project, 0);
            self.report_committed(SET, &prepared.params);
        }
        Ok(prepared.report)
    }

    pub(crate) fn set_impedance_profiles(&mut self, params: &Value) -> Result<Value, CommandError> {
        let prepared = self.prepare_impedance_profiles(params.clone())?.finish()?;
        self.commit_impedance_profiles(prepared, || Ok(()))
    }
}

async fn prepare(source: Source, params: Value) -> Result<PreparedProfiles, CommandError> {
    let project = &source.snapshot;
    let value = &params["profiles"];
    let Some(rows) = value.as_array().filter(|rows| rows.len() <= MAX_PROFILES) else {
        return Err(CommandError::InvalidParams(format!("profiles must be an array with no more than {MAX_PROFILES} entries")));
    };
    let mut review_set = BTreeSet::new();
    if let Some(review_value) = params.get("review_profiles") {
        let Some(ids) = review_value.as_array().filter(|ids| !ids.is_empty() && ids.len() <= MAX_PROFILES) else {
            return Err(CommandError::InvalidParams(format!(
                "review_profiles must be a nonempty array of at most {MAX_PROFILES} unique profile UUIDs"
            )));
        };
        for entry in ids {
            let Some(text) = entry.as_str() else {
                return Err(CommandError::InvalidParams("review_profiles entries must be non-nil hyphenated UUIDs".into()));
            };
            let Ok(id) = Uuid::parse_str(text) else {
                return Err(CommandError::InvalidParams("review_profiles entries must be non-nil hyphenated UUIDs".into()));
            };
            if text.len() != 36 || id.is_nil() || !review_set.insert(id) {
                return Err(CommandError::InvalidParams("review_profiles entries must be unique non-nil hyphenated UUIDs".into()));
            }
        }
    }
    let mut profiles = Vec::<Profile>::with_capacity(rows.len());
    for row in rows {
        yield_unit().await;
        let Some(layers) = row["layers"].as_array().filter(|layers| layers.len() <= MAX_LAYERS) else {
            return Err(CommandError::InvalidParams(format!("each profile must list no more than {MAX_LAYERS} signal layers")));
        };
        if layers.iter().any(|layer| layer.get("calculation").and_then(|calc| calc.get("stack_fingerprint")).is_some()) {
            return Err(CommandError::InvalidParams("impedance profile calculation stack_fingerprint is read-only".into()));
        }
        if let Some(classes) = row.get("classes")
            && classes.as_array().is_none_or(|classes| classes.is_empty() || classes.len() > crate::net_classes::MAX_CLASSES)
        {
            return Err(CommandError::InvalidParams(format!(
                "bound classes must list 1 to {} classes; omit them to leave the profile unbound",
                crate::net_classes::MAX_CLASSES
            )));
        }
        if row.get("status").is_some() {
            return Err(CommandError::InvalidParams("impedance profile status is read-only".into()));
        }
        profiles.push(Profile::deserialize(row).map_err(|error| CommandError::InvalidParams(error.to_string()))?);
    }
    if review_set.iter().any(|id| !profiles.iter().any(|profile| profile.id == *id)) {
        return Err(CommandError::InvalidParams("review_profiles must name profiles in the submitted catalog".into()));
    }
    let setup = project.board.setup.as_ref();
    let fingerprints = StackFingerprints::default();
    for profile in &mut profiles {
        profile.layers.sort_by_key(|layer| layer.signal);
        let reviewed = review_set.contains(&profile.id);
        let old = project.board.impedance_profiles.iter().find(|old| old.id == profile.id);
        // Restore fingerprints only on previously saved summaries. Merely renaming a profile
        // or changing a class must not certify its old results against a different stack.
        for row in &mut profile.layers {
            if let Some(calc) = &mut row.calculation
                && let Some(previous) = old.and_then(|p| p.layers.iter().find(|layer| layer.signal == row.signal))
                && let Some(saved) = &previous.calculation
            {
                calc.stack_fingerprint.clone_from(&saved.stack_fingerprint);
                if calc != saved {
                    calc.stack_fingerprint.clear();
                }
            }
        }
        if let Some(old) = old
            && old.layers == profile.layers
            && !reviewed
        {
            if !profile.layers.is_empty() && (old.is_stale() || old.target != profile.target) {
                profile.mark_stale();
            }
            continue;
        }
        for row in &mut profile.layers {
            let Some(calc) = &mut row.calculation else { continue };
            yield_unit().await;
            let setup = setup.ok_or_else(|| CommandError::InvalidParams("impedance profiles require board setup".into()))?;
            let Some(dimensions) = &row.dimensions else {
                return Err(CommandError::InvalidParams("bound calculation requires declared dimensions".into()));
            };
            let mut actual = calc.reproduce(setup, row.signal, dimensions)?;
            if calc.stack_fingerprint.is_empty() && *calc != actual {
                return Err(CommandError::InvalidParams("bound calculation must match the board-stack forward result for these dimensions".into()));
            }
            actual.stack_fingerprint = actual.fingerprint(fingerprints.get(setup, row.signal), row.signal, dimensions);
            *calc = actual;
        }
    }
    canonicalize(&mut profiles, setup).map_err(CommandError::InvalidParams)?;
    validate_bindings(&profiles, &project.net_classes).map_err(CommandError::InvalidParams)?;
    let changed = profiles != project.board.impedance_profiles;
    let preview = params["dry_run"].as_bool() == Some(true);
    let report = if preview {
        json!({"revision": source.revision(), "changed": changed, "before": project.board.impedance_profiles, "after": profiles})
    } else {
        json!({"revision": source.revision() + u64::from(changed), "changed": changed})
    };
    let mut candidate = None;
    if changed {
        yield_unit().await;
        let mut next = Project::clone(project);
        next.board = Arc::new(copy_board(&project.board, profiles).await);
        // Preserve first-edit registration of legacy boards; no topology or object IDs change.
        if matches!(next.board.ownership, super::super::identity::Ownership::Legacy) {
            let registration = super::super::identity::Registration { id: source.target().board, name: "Board".into(), file: "board.json".into() };
            if !registration.id_collides(&next) {
                Arc::make_mut(&mut next.board).ownership = super::super::identity::Ownership::Explicit(Some(registration));
                next.numeric_id_high_water = Some(next.allocation_high_water());
                next.refresh_board_folder();
            }
        }
        let mut check = crate::persistence::BoardSizeCheck::new(false);
        while !check.step(&next, 1).map_err(CommandError::InvalidParams)? {
            yield_unit().await;
        }
        if !preview {
            candidate = Some(next);
        }
    }
    Ok(PreparedProfiles { source, candidate, params, report })
}

/// Copy the board in record units rather than cloning every track in one worker step.
async fn copy_records<T: Clone>(records: &[T]) -> Vec<T> {
    let mut copy = Vec::with_capacity(records.len());
    for record in records {
        yield_unit().await;
        copy.push(record.clone());
    }
    copy
}

async fn copy_entries<K: Clone + Ord, V: Clone>(records: &BTreeMap<K, V>) -> BTreeMap<K, V> {
    let mut copy = BTreeMap::new();
    for (key, value) in records {
        yield_unit().await;
        copy.insert(key.clone(), value.clone());
    }
    copy
}

async fn copy_board(board: &Board, impedance_profiles: Vec<Profile>) -> Board {
    let drawings = if let Some(drawings) = &board.drawings {
        let layers = copy_records(&drawings.layers).await;
        let mut items = Vec::with_capacity(drawings.items.len());
        for item in &drawings.items {
            yield_unit().await;
            let points = copy_records(&item.points).await;
            items.push(super::super::drawing::Drawing {
                id: item.id,
                layer: item.layer,
                points,
                closed: item.closed,
                filled: item.filled,
                stroke_nm: item.stroke_nm,
                arcs: copy_records(&item.arcs).await,
                code: item.code.clone(),
                text: item.text.clone(),
            });
        }
        Some(super::super::drawing::Drawings { layers, items })
    } else {
        None
    };
    Board {
        relations: board.relations.clone(),
        dimension_follow: board.dimension_follow,
        reference_intent: board.reference_intent.clone(),
        local_nets: board.local_nets.clone(),
        via_protection: board.via_protection,
        matching_groups: board.matching_groups.clone(),
        zones: copy_records(&board.zones).await,
        pour_keepouts: copy_records(&board.pour_keepouts).await,
        ownership: board.ownership.clone(),
        pad_override_format: board.pad_override_format,
        baseline: board.baseline.clone(),
        assignments: copy_entries(&board.assignments).await,
        outline: board.outline,
        drawings,
        setup: board.setup.clone(),
        impedance_profiles,
        silkscreen: board.silkscreen,
        rules: board.rules.clone(),
        waivers: board.waivers.clone(),
        placement_origin: board.placement_origin.clone(),
        assembly_profiles: copy_records(&board.assembly_profiles).await,
        tracks: copy_records(&board.tracks).await,
        vias: copy_records(&board.vias).await,
        arcs: copy_records(&board.arcs).await,
        teardrops: copy_records(&board.teardrops).await,
        definitions: copy_entries(&board.definitions).await,
        footprints: copy_records(&board.footprints).await,
        by_component: copy_entries(&board.by_component).await,
    }
}

#[cfg(test)]
mod tests;
