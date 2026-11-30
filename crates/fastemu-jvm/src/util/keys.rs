//! `equals` and `hashCode` as the collections call them: through the
//! game's own overrides, but computed in Rust for the keys games use
//! most (strings, boxed numbers, and objects that keep `Object`'s
//! identity), which no game code can change.
//!
//! What a class is as a key is worked out the first time an instance of
//! it is hashed or compared, and kept for the machine's life: a class's
//! methods never change once it is linked.

use crate::class::{ClassId, Selector};
use crate::ctx::{Ctx, JResult};
use crate::heap::{Body, identity_hash};
use crate::lang::string;
use crate::value::{ObjRef, Value};
use crate::vm::VmState;

/// The value of a boxed primitive, as its `equals` compares it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Boxed {
    /// `Integer`, `Short`, `Byte` and `Character`.
    Int(i32),
    Long(i64),
    Bool(bool),
    /// `Float`, by `floatToIntBits`: one NaN, and 0.0 apart from -0.0.
    Float(u32),
    /// `Double`, by `doubleToLongBits`.
    Double(u64),
}

impl Boxed {
    /// `hashCode()` of the box.
    fn hash(self) -> i32 {
        match self {
            Boxed::Int(v) => v,
            Boxed::Long(v) => (v ^ (v >> 32)) as i32,
            Boxed::Bool(v) => {
                if v {
                    1231
                } else {
                    1237
                }
            }
            Boxed::Float(bits) => bits as i32,
            Boxed::Double(bits) => (bits ^ (bits >> 32)) as i32,
        }
    }
}

/// How a box's `value` field reads as a [`Boxed`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unbox {
    Int,
    Long,
    Bool,
    Float,
    Double,
}

/// What a class is as a key.
#[derive(Clone, Copy, Default)]
enum Kind {
    /// Not worked out yet.
    #[default]
    Unknown,
    /// `java.lang.String`.
    String,
    /// A box, with its `value` field's slot.
    Box(Unbox, u32),
    /// Any other class: whether it keeps `Object`'s `hashCode` and
    /// `equals`, which hash and compare by identity.
    Other { hash: bool, equals: bool },
}

/// What each class seen so far is as a key, by class index, and the
/// selectors of `hashCode` and `equals`.
#[derive(Default)]
pub(super) struct Classes {
    kinds: Vec<Kind>,
    selectors: Option<[Selector; 2]>,
}

/// The box a class of this name is, and its `value` field's descriptor.
fn unbox_of(name: &str) -> Option<(Unbox, &'static str)> {
    Some(match name {
        "java/lang/Integer" => (Unbox::Int, "I"),
        "java/lang/Short" => (Unbox::Int, "S"),
        "java/lang/Byte" => (Unbox::Int, "B"),
        "java/lang/Character" => (Unbox::Int, "C"),
        "java/lang/Boolean" => (Unbox::Bool, "Z"),
        "java/lang/Long" => (Unbox::Long, "J"),
        "java/lang/Float" => (Unbox::Float, "F"),
        "java/lang/Double" => (Unbox::Double, "D"),
        _ => return None,
    })
}

/// Works out what `class` is as a key.
fn classify(state: &mut VmState, class: ClassId) -> Kind {
    if class == state.wk.string {
        return Kind::String;
    }
    let classes = &state.classes;
    let c = classes.get(class);
    if let Some((unbox, desc)) = unbox_of(&c.name)
        && let Some(f) = c.declared_field("value", desc)
    {
        return Kind::Box(unbox, f.slot);
    }
    let selectors = match state.library.keys.selectors {
        Some(s) => Some(s),
        None => {
            let found = classes
                .find_selector("hashCode", "()I")
                .zip(classes.find_selector("equals", "(Ljava/lang/Object;)Z"))
                .map(|(h, e)| [h, e]);
            state.library.keys.selectors = found;
            found
        }
    };
    let object = state.wk.object;
    let keeps = |sel: Selector| {
        state
            .classes
            .get(class)
            .virtual_method(sel)
            .is_some_and(|m| m.class == object)
    };
    match selectors {
        Some([hash, equals]) => Kind::Other {
            hash: keeps(hash),
            equals: keeps(equals),
        },
        None => Kind::Other {
            hash: false,
            equals: false,
        },
    }
}

/// What the class of `obj` is as a key.
fn kind(state: &mut VmState, obj: ObjRef) -> Kind {
    let class = state.heap.class_of(obj);
    let i = class.index();
    if let Some(&k) = state.library.keys.kinds.get(i)
        && !matches!(k, Kind::Unknown)
    {
        return k;
    }
    let k = classify(state, class);
    let kinds = &mut state.library.keys.kinds;
    if kinds.len() <= i {
        kinds.resize(i + 1, Kind::Unknown);
    }
    kinds[i] = k;
    k
}

/// The value of box `obj`, whose `value` field is in `slot`.
fn unboxed(state: &VmState, obj: ObjRef, unbox: Unbox, slot: u32) -> Option<Boxed> {
    let Body::Fields(values) = &state.heap.get(obj).body else {
        return None;
    };
    let v = *values.get(slot as usize)?;
    Some(match unbox {
        Unbox::Int => Boxed::Int(v.int()),
        Unbox::Bool => Boxed::Bool(v.boolean()),
        Unbox::Long => Boxed::Long(v.long()),
        Unbox::Float => {
            let v = v.float();
            Boxed::Float(if v.is_nan() { 0x7FC0_0000 } else { v.to_bits() })
        }
        Unbox::Double => {
            let v = v.double();
            Boxed::Double(if v.is_nan() {
                0x7FF8_0000_0000_0000
            } else {
                v.to_bits()
            })
        }
    })
}

/// Whether [`hash_code`] of `obj` runs no Java.
pub(crate) fn hashes_in_rust(state: &mut VmState, obj: ObjRef) -> bool {
    match kind(state, obj) {
        Kind::String => string::chars(state, obj).is_some(),
        Kind::Box(..) => true,
        Kind::Other { hash, .. } => hash,
        Kind::Unknown => false,
    }
}

/// Whether [`equals`] with `obj` first runs no Java.
pub(crate) fn compares_in_rust(state: &mut VmState, obj: ObjRef) -> bool {
    match kind(state, obj) {
        Kind::String => string::chars(state, obj).is_some(),
        Kind::Box(..) => true,
        Kind::Other { equals, .. } => equals,
        Kind::Unknown => false,
    }
}

/// `obj.hashCode()` when Rust computes it: `None` when the key's own
/// `hashCode` must run.
pub(crate) fn hash_in_rust(state: &mut VmState, obj: ObjRef) -> Option<i32> {
    match kind(state, obj) {
        Kind::String => string::cached_hash(state, obj),
        Kind::Box(unbox, slot) => unboxed(state, obj, unbox, slot).map(Boxed::hash),
        Kind::Other { hash: true, .. } => Some(identity_hash(obj)),
        Kind::Other { .. } | Kind::Unknown => None,
    }
}

/// `a.equals(b)` when Rust computes it: `None` when the key's own
/// `equals` must run.
pub(crate) fn equals_in_rust(state: &mut VmState, a: ObjRef, b: Option<ObjRef>) -> Option<bool> {
    match kind(state, a) {
        Kind::String => {
            let chars = string::chars(state, a)?;
            Some(b.is_some_and(|b| string::chars(state, b) == Some(chars)))
        }
        Kind::Box(unbox, slot) => {
            let value = unboxed(state, a, unbox, slot)?;
            // Equal boxes are of one class, so `b`'s field is in the same
            // slot.
            let class = state.heap.class_of(a);
            Some(b.is_some_and(|b| {
                state.heap.class_of(b) == class && unboxed(state, b, unbox, slot) == Some(value)
            }))
        }
        Kind::Other { equals: true, .. } => Some(b == Some(a)),
        Kind::Other { .. } | Kind::Unknown => None,
    }
}

/// `obj.hashCode()`.
pub(crate) fn hash_code(ctx: &mut Ctx<'_>, obj: ObjRef) -> JResult<i32> {
    if let Some(h) = hash_in_rust(&mut ctx.state, obj) {
        return Ok(h);
    }
    Ok(ctx.call_virtual(obj, "hashCode", "()I", &[])?.int())
}

/// `a.equals(b)`.
pub(crate) fn equals(ctx: &mut Ctx<'_>, a: ObjRef, b: Option<ObjRef>) -> JResult<bool> {
    if let Some(equal) = equals_in_rust(&mut ctx.state, a, b) {
        return Ok(equal);
    }
    let arg = b.map_or(Value::NULL, Value::from);
    Ok(ctx
        .call_virtual(a, "equals", "(Ljava/lang/Object;)Z", &[arg])?
        .boolean())
}
