// SPDX-License-Identifier: LGPL-3.0-or-later
//! Mod-owned field state: the bounded `FieldStore`, the `ModFieldHost` decorator that adds
//! scalar field access to any `SubsetVmHost`, and the widened host trait.

use super::*;

// Mod-owned field state
// ---------------------------------------------------------------------------

/// In-memory [`SubsetVmHost`] field backing for mod-owned scalar state:
/// the interpreter needs *some* store for a mod's own counters, and this
/// one is bounded, typed, and readable, instead of an opaque fallback.
/// Unset fields read as the JVMS zero value of their declared type.
#[derive(Clone, Debug, Default)]
pub struct FieldStore {
    pub(super) fields: HashMap<(String, String), WideValue>,
}

impl FieldStore {
    /// A new, empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Current value of `field`, if it was written.
    pub fn get(&self, field: &ModFieldRef) -> Option<&WideValue> {
        self.fields
            .get(&(field.class.clone(), field.name.clone()))
    }

    /// Value of `field`, or the JVMS zero value of its declared type.
    pub fn get_or_zero(&self, field: &ModFieldRef) -> WideValue {
        match self.get(field) {
            Some(value) => value.clone(),
            None => WideValue::zero_of(field.value_type),
        }
    }

    /// Write one field. A value of the wrong declared kind is rejected.
    pub fn set(&mut self, field: &ModFieldRef, value: WideValue) -> Result<(), VmError> {
        if value.ty() != field.value_type {
            return Err(VmError::TypeMismatch("mod field write kind"));
        }
        self.fields
            .insert((field.class.clone(), field.name.clone()), value);
        Ok(())
    }

    /// Number of stored fields (bounded by the mod's own declared set).
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// `true` when nothing was written yet.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
}

/// A [`SubsetVmHost`] decorator that answers mod-owned field reads and
/// writes from an in-memory [`FieldStore`] while delegating every other
/// host call to the wrapped host.
pub struct ModFieldHost<H: SubsetVmHost> {
    pub(super) inner: H,
    pub(super) fields: FieldStore,
}

impl<H: SubsetVmHost> ModFieldHost<H> {
    /// Wrap `inner`, starting with empty mod-owned field state.
    pub fn new(inner: H) -> Self {
        Self {
            inner,
            fields: FieldStore::new(),
        }
    }

    /// The wrapped host.
    pub fn inner(&self) -> &H {
        &self.inner
    }

    /// The wrapped host, mutably.
    pub fn inner_mut(&mut self) -> &mut H {
        &mut self.inner
    }

    /// The mod-owned field store.
    pub fn fields(&self) -> &FieldStore {
        &self.fields
    }

    /// Unwrap, discarding the field store.
    pub fn into_inner(self) -> H {
        self.inner
    }
}

impl<H: SubsetVmHost> SubsetVmHost for ModFieldHost<H> {
    fn call(&mut self, kind: HostCallKind, args: &[VmValue]) -> Result<Option<VmValue>, VmError> {
        self.inner.call(kind, args)
    }

    fn get_mod_field(&mut self, field: &ModFieldRef) -> Result<VmValue, VmError> {
        self.fields.get_or_zero(field).to_narrow()
    }

    fn set_mod_field(&mut self, field: &ModFieldRef, value: VmValue) -> Result<(), VmError> {
        self.fields.set(field, value.to_wide())
    }
}

/// The widened host bridge: every [`SubsetVmHost`] capability plus the
/// multi-subsystem calls and category-1/2 mod-owned field access.
///
/// It extends [`SubsetVmHost`] rather than replacing it, so an existing
/// narrow host keeps working unchanged and only gains the widened surface
/// when it opts in.
pub trait WideSubsetVmHost: SubsetVmHost {
    /// Answer one multi-subsystem call. `args` holds the receiver (for
    /// instance calls) at index 0 followed by the parameters in push
    /// order; kinds were already checked against
    /// [`ModHostCall::signature`].
    fn call_wide(
        &mut self,
        kind: ModHostCall,
        args: &[WideValue],
    ) -> Result<Option<WideValue>, VmError>;

    /// `true` when this host resolves hook-local arena handles — arrays and
    /// `new` value-object records — itself (for example by projecting a
    /// constructor record onto [`crate::tier2_arena_cache::ArenaValue`]).
    ///
    /// The default is `false`, and while it is `false` the VM refuses to hand
    /// an arena handle to a host call at all
    /// ([`VmError::ArenaHandleEscaped`]). That is what keeps an arena
    /// allocation from ever being mistaken for a live engine object.
    fn accepts_arena_handles(&self) -> bool {
        false
    }

    /// Runtime JVM internal class name of a non-zero host handle (e.g.
    /// `net/minecraft/server/level/ServerPlayer`), used by `checkcast` and
    /// `instanceof`.
    ///
    /// Defaults to `None` (fail-closed for non-`Object` type checks so an
    /// untyped host handle is never guessed).
    fn ref_class(&self, _handle: u32) -> Option<&str> {
        None
    }

    /// Read one mod-owned field in the widened value universe. Defaults
    /// to the narrow bridge, which is exact for every category-1 type.
    fn get_mod_field_wide(&mut self, field: &ModFieldRef) -> Result<WideValue, VmError> {
        Ok(self.get_mod_field(field)?.to_wide())
    }

    /// Write one mod-owned field in the widened value universe.
    fn set_mod_field_wide(
        &mut self,
        field: &ModFieldRef,
        value: WideValue,
    ) -> Result<(), VmError> {
        if value.ty() != field.value_type {
            return Err(VmError::TypeMismatch("mod field write kind"));
        }
        match value.to_narrow() {
            Ok(narrow) => self.set_mod_field(field, narrow),
            Err(_) => Err(VmError::HostError(format!(
                "narrow host cannot store the category-2 value of {}",
                field.display_name()
            ))),
        }
    }
}

impl<H: SubsetVmHost> WideSubsetVmHost for ModFieldHost<H> {
    fn call_wide(
        &mut self,
        _kind: ModHostCall,
        _args: &[WideValue],
    ) -> Result<Option<WideValue>, VmError> {
        Err(VmError::HostError(
            "ModFieldHost answers mod-owned field state only".into(),
        ))
    }

    fn get_mod_field_wide(&mut self, field: &ModFieldRef) -> Result<WideValue, VmError> {
        Ok(self.fields.get_or_zero(field))
    }

    fn set_mod_field_wide(
        &mut self,
        field: &ModFieldRef,
        value: WideValue,
    ) -> Result<(), VmError> {
        self.fields.set(field, value)
    }
}

// ---------------------------------------------------------------------------
