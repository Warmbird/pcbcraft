//! Authored board impedance targets; declarations are not solver results.

mod profiles;
pub use profiles::{
    Binding, Dimensions, Layer, MAX_DIMENSION_NM, MAX_LAYERS, MAX_PROFILES, Mode, PreparedProfiles, Profile, ProfileJob, SET, Target,
};
pub(crate) use profiles::{BindingIndex, affected_profiles, canonicalize, has_bindings, schema, validate, validate_bindings};
