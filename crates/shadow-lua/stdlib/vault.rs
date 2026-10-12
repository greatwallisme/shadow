//! `shadow.vault` — the credential-read bridge (global tier only,
//! REQ-SHADOW-040-LUA).
//!
//! `vault.get(reference)` returns an OPAQUE secret object: every
//! stringification path (tostring / concat / comparison / script return
//! values) surfaces the reference text, never the resolved value. The only
//! value-extraction points are the whitelisted sinks — the `http` header
//! face, which resolves the secret at outbound-request construction. A
//! malformed or unknown reference is a classified error naming the
//! reference; values never enter error messages.

use std::sync::Arc;

use mlua::{Lua, MetaMethod, Table, UserData, UserDataMethods, Value};
use shadow_vault::VaultReference;
use zeroize::Zeroizing;

use crate::sandbox::{SandboxError, VaultResolver};

/// An opaque credential handle. The resolved value is held in
/// [`Zeroizing`] memory and NEVER leaves this type except through the
/// crate-internal sink accessor ([`OpaqueSecret::sink_value`], consumed by
/// the `http` header face).
#[derive(Clone)]
pub(crate) struct OpaqueSecret {
    reference: VaultReference,
    value: Zeroizing<String>,
}

impl OpaqueSecret {
    pub(crate) fn new(reference: VaultReference, value: Zeroizing<String>) -> Self {
        Self { reference, value }
    }

    /// The whitelisted-sink accessor: the ONLY value-extraction point
    /// (http header construction).
    pub(crate) fn sink_value(&self) -> &str {
        &self.value
    }
}

impl UserData for OpaqueSecret {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // Every stringification shows the REFERENCE. A script return value,
        // print, or error interpolation of a secret can therefore only ever
        // propagate the pointer text into the model context.
        methods.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(this.reference.to_string())
        });
        // Concatenation degrades to the reference text when the secret is
        // the LEFT operand (`secret .. "x"`): any composed string a script
        // could build from a secret carries the pointer, never the value.
        // A RIGHT-operand concat (`"Bearer " .. secret`) cannot reach this
        // callback — mlua requires the userdata at stack position one — and
        // raises a classified bad-argument error instead; both directions
        // keep the value sealed, only the left direction keeps the script
        // running.
        methods.add_meta_method(MetaMethod::Concat, |_, this, ()| {
            Ok(this.reference.to_string())
        });
        // Comparison is refused (always unequal): a value-derived equality
        // would leak a comparison oracle into the script face.
        methods.add_meta_method(MetaMethod::Eq, |_, _, (a, b): (Value, Value)| {
            let _ = (a, b);
            Ok(false)
        });
    }
}

/// Installs the `shadow.vault` module table (global tier only).
pub(super) fn install(
    lua: &Lua,
    vault: Option<&Arc<dyn VaultResolver>>,
) -> Result<Table, SandboxError> {
    let vault = vault.cloned();
    let module = lua.create_table()?;
    module.set(
        "get",
        lua.create_function(move |_, reference: String| {
            let resolver = vault.as_ref().ok_or_else(|| {
                mlua::Error::runtime("shadow.vault: no vault resolver installed in this sandbox")
            })?;
            let parsed = VaultReference::parse(reference.trim()).ok_or_else(|| {
                mlua::Error::runtime(format!(
                    "shadow.vault.get: malformed vault reference `{reference}` \
                     (expected vault://user/<name> or vault://project/<name>)"
                ))
            })?;
            let value = resolver.resolve(&parsed).map_err(mlua::Error::runtime)?;
            Ok(OpaqueSecret::new(parsed, Zeroizing::new(value)))
        })?,
    )?;
    Ok(module)
}
