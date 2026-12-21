//! Board-owned impedance targets and declared layer dimensions. No solver or verification.
//! Net classes bound to a profile take its declared width (and pair gap) on each layer.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Waker};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::super::work::{Progress, Source, yield_unit};
use super::super::{
    Board,
    setup::{BoardSetup, Stratum},
};
use crate::{CommandError, Project, Session};

/// Replace the board's impedance profile catalog, optionally as a dry run.
pub const SET: &str = "pcb.set_impedance_profiles";
/// Maximum number of profiles on one board.
pub const MAX_PROFILES: usize = 64;
/// Maximum number of signal rows in a profile.
pub const MAX_LAYERS: usize = 64;
const MAX_NAME: usize = 80;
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

/// One signal copper layer. Reference assignments belong exclusively to reference intent.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Layer {
    pub signal: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Dimensions>,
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

/// Reference selection is a calculation input, not owned by a profile. Without a
/// pinned reference, a signal row can span the stack. Cover affects only its surface.
pub(crate) fn affected_profiles(profiles: &[Profile], before: &BoardSetup, after: &BoardSetup) -> BTreeSet<Uuid> {
    let old = before.stackup();
    let new = after.stackup();
    let changed = old.strata != new.strata;
    let front = old.front_solder_mask != new.front_solder_mask;
    let back = old.back_solder_mask != new.back_solder_mask;
    profiles
        .iter()
        .filter(|profile| {
            profile.layers.iter().any(|row| {
                changed
                    || (front && matches!(old.strata.first(), Some(Stratum::Copper {layer,..}) if *layer == row.signal))
                    || (back && matches!(old.strata.last(), Some(Stratum::Copper {layer,..}) if *layer == row.signal))
            })
        })
        .map(|profile| profile.id)
        .collect()
}

/// Attach matching declared trials to the result, not a second copy of solver data.
/// A stale declaration never promotes the calculation to a qualification.
pub(super) fn matches_for_trial(project: &Project, signal: Uuid, width: i64, gap: Option<i64>) -> Vec<Value> {
    project
        .impedance_profiles()
        .iter()
        .filter_map(|profile| {
            let row = profile.layers.binary_search_by_key(&signal, |row| row.signal).ok()?;
            let dimensions = profile.layers[row].dimensions.as_ref()?;
            (i64::from(dimensions.width_nm) == width && dimensions.gap_nm.map(i64::from) == gap)
                .then(|| json!({"profile":profile.id,"target":profile.target,"stale":profile.is_stale()}))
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

impl<'de> Deserialize<'de> for Layer {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(deserialize_with = "profile_id")]
            signal: Uuid,
            #[serde(default, deserialize_with = "crate::persistence::present")]
            dimensions: Option<Dimensions>,
        }
        let fields: Fields = object(de)?;
        Ok(Self { signal: fields.signal, dimensions: fields.dimensions })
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

/// Publish static shape and bounds. Identity uniqueness, target arithmetic and physical stack checks run in the engine.
pub(crate) fn schema() -> Value {
    let uuid = json!({"type":"string","format":"uuid","pattern":"^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$","not":{"const":"00000000-0000-0000-0000-000000000000"}});
    let mut class_id = uuid.clone();
    class_id["pattern"] = json!("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$");
    class_id["maxLength"] = json!(36);
    // Match Rust's Unicode White_Space/Control classes explicitly so ECMA and Rust validators agree.
    let edge = r"[^\u0000-\u0020\u007F-\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]";
    let name = json!({"type":"string","minLength":1,"maxLength":MAX_NAME,"pattern":format!("^{edge}(?:[\\s\\S]*{edge})?$"),"not":{"pattern":r"[\u0000-\u001F\u007F-\u009F]"}});
    let dimension = integer_schema(1, MAX_DIMENSION_NM);
    let profile = |mode: &str, differential: bool| {
        let dimensions = if differential {
            json!({"type":"object","additionalProperties":false,"required":["width_nm","gap_nm"],"properties":{"width_nm":dimension,"gap_nm":dimension}})
        } else {
            json!({"type":"object","additionalProperties":false,"required":["width_nm"],"properties":{"width_nm":dimension}})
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
                        "dimensions":dimensions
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
    for profile in profiles.iter_mut() {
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
    let mut profiles = Vec::<Profile>::with_capacity(rows.len());
    for row in rows {
        yield_unit().await;
        if row["layers"].as_array().is_none_or(|layers| layers.len() > MAX_LAYERS) {
            return Err(CommandError::InvalidParams(format!("each profile must list no more than {MAX_LAYERS} signal layers")));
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
    canonicalize(&mut profiles, project.board.setup.as_ref()).map_err(CommandError::InvalidParams)?;
    validate_bindings(&profiles, &project.net_classes).map_err(CommandError::InvalidParams)?;
    for profile in &mut profiles {
        if let Some(old) = project.board.impedance_profiles.iter().find(|old| old.id == profile.id)
            && (old.is_stale() || old.layers != profile.layers || old.target != profile.target)
        {
            profile.mark_stale();
        }
    }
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
