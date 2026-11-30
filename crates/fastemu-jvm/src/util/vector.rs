//! `java.util.Vector`, `Stack` and the `Enumeration` of a vector.
//!
//! As in Java, the elements live in the protected `elementData` array
//! and `elementCount`, which a subclass may read and change, so every
//! method reads them afresh. The methods Java declares `synchronized`
//! hold the vector's monitor here too, so a game that locks a vector
//! while it walks it keeps other threads out. Those that neither wait
//! nor call Java skip a monitor no thread holds or waits for, which no
//! thread can tell apart (see [`Ctx::may_skip_monitor`]).

use super::{Members, brief, keys, library_class};
use crate::class::ClassId;
use crate::classfile::access::{PROTECTED, PUBLIC, SYNCHRONIZED};
use crate::ctx::{Ctx, FieldId, JResult, Throw};
use crate::heap::{Body, Payload, Tracer};
use crate::lang::{string_value, this, throw};
use crate::native::{Leaf, NativeClass};
use crate::value::{ObjRef, Value};
use crate::vm::VmState;

const VECTOR: &str = "java/util/Vector";
const STACK: &str = "java/util/Stack";
const ELEMENTS: &str = "java/util/Vector$Elements";
const DATA: &str = "[Ljava/lang/Object;";

/// The protected fields of a `Vector`.
#[derive(Clone, Copy)]
pub(super) struct Fields {
    data: FieldId,
    count: FieldId,
    increment: FieldId,
}

/// The fields, looked up by name the first time only: every method
/// reads them.
fn fields(ctx: &mut Ctx<'_>) -> JResult<Fields> {
    if let Some(f) = ctx.state.library.vector {
        return Ok(f);
    }
    let f = Fields {
        data: ctx.field_id(VECTOR, "elementData", DATA)?,
        count: ctx.field_id(VECTOR, "elementCount", "I")?,
        increment: ctx.field_id(VECTOR, "capacityIncrement", "I")?,
    };
    ctx.state.library.vector = Some(f);
    Ok(f)
}

/// A vector's array and count as its fields hold them now.
struct View {
    data: ObjRef,
    count: i32,
    capacity: usize,
}

fn view(ctx: &mut Ctx<'_>, f: &Fields, vector: ObjRef) -> JResult<View> {
    let data = ctx.get_field(vector, f.data);
    let data = ctx.non_null(data)?;
    let count = ctx.get_field(vector, f.count).int();
    let capacity = ctx.array_len(data)?;
    Ok(View {
        data,
        count,
        capacity,
    })
}

/// The error Java's array access throws for `index` in an array of
/// `len`.
fn bad_index(ctx: &mut Ctx<'_>, index: i64, len: usize) -> Throw {
    let message = format!("Index {index} out of bounds for length {len}");
    ctx.new_exception("java/lang/ArrayIndexOutOfBoundsException", Some(&message))
}

/// `elementData[index]`, rooted, with Java's array bounds check.
fn get(ctx: &mut Ctx<'_>, v: &View, index: i32) -> JResult<Option<ObjRef>> {
    match usize::try_from(index).ok().filter(|&i| i < v.capacity) {
        Some(i) => {
            let e = ctx.array::<Option<ObjRef>>(v.data)?[i];
            Ok(e.map(|e| ctx.root(e)))
        }
        None => Err(bad_index(ctx, i64::from(index), v.capacity)),
    }
}

/// `elementData[index] = e`, with Java's array checks: the bounds, and
/// the element type of an array a subclass put there in place of an
/// `Object[]`.
fn set(ctx: &mut Ctx<'_>, v: &View, index: i32, e: Option<ObjRef>) -> JResult<()> {
    let Some(i) = usize::try_from(index).ok().filter(|&i| i < v.capacity) else {
        return Err(bad_index(ctx, i64::from(index), v.capacity));
    };
    if let Some(e) = e
        && let Some(elem) = ctx.array_element_class(ctx.class_of(v.data))
        && !ctx.is_instance(e, elem)
    {
        let name = ctx.class_name(ctx.class_of(e)).replace('/', ".");
        return throw(ctx, "java/lang/ArrayStoreException", &name);
    }
    ctx.array_mut::<Option<ObjRef>>(v.data)?[i] = e;
    Ok(())
}

fn object_class(ctx: &Ctx<'_>) -> ClassId {
    ctx.state.wk.object
}

/// Replaces the array with one of `capacity` holding the first `keep`
/// elements.
fn reallocate(
    ctx: &mut Ctx<'_>,
    f: &Fields,
    vector: ObjRef,
    v: &View,
    capacity: usize,
    keep: usize,
) -> JResult<View> {
    let object = object_class(ctx);
    let data = ctx.new_object_array(object, capacity as i32)?;
    let keep = keep.min(v.capacity).min(capacity);
    let old = ctx.array::<Option<ObjRef>>(v.data)?[..keep].to_vec();
    ctx.array_mut::<Option<ObjRef>>(data)?[..keep].copy_from_slice(&old);
    ctx.set_field(vector, f.data, data.into());
    Ok(View {
        data,
        count: v.count,
        capacity,
    })
}

/// Grows the array to hold at least `min` elements, as Java's does: by
/// `capacityIncrement`, or doubling when that is not positive.
fn grow(ctx: &mut Ctx<'_>, f: &Fields, vector: ObjRef, v: &View, min: usize) -> JResult<View> {
    let increment = ctx.get_field(vector, f.increment).int();
    let step = if increment > 0 {
        increment as usize
    } else {
        v.capacity
    };
    let capacity = v.capacity.saturating_add(step).max(min);
    if capacity > i32::MAX as usize {
        return Err(ctx.out_of_memory());
    }
    reallocate(ctx, f, vector, v, capacity, v.count.max(0) as usize)
}

fn set_count(ctx: &mut Ctx<'_>, f: &Fields, vector: ObjRef, count: i32) {
    ctx.set_field(vector, f.count, Value::Int(count));
}

/// `addElement`.
fn add(ctx: &mut Ctx<'_>, vector: ObjRef, e: Option<ObjRef>) -> JResult<()> {
    let f = fields(ctx)?;
    let mut v = view(ctx, &f, vector)?;
    if v.count >= 0 && v.count as usize == v.capacity {
        v = grow(ctx, &f, vector, &v, v.capacity + 1)?;
    }
    set(ctx, &v, v.count, e)?;
    set_count(ctx, &f, vector, v.count + 1);
    Ok(())
}

/// `elementAt`, with Java's message for an index past the count.
fn element_at(ctx: &mut Ctx<'_>, vector: ObjRef, index: i32) -> JResult<Option<ObjRef>> {
    let f = fields(ctx)?;
    let v = view(ctx, &f, vector)?;
    if index >= v.count {
        let message = format!("{index} >= {}", v.count);
        return throw(ctx, "java/lang/ArrayIndexOutOfBoundsException", &message);
    }
    get(ctx, &v, index)
}

/// `removeElementAt`.
fn remove_at(ctx: &mut Ctx<'_>, vector: ObjRef, index: i32) -> JResult<()> {
    let f = fields(ctx)?;
    let v = view(ctx, &f, vector)?;
    if index >= v.count {
        let message = format!("{index} >= {}", v.count);
        return throw(ctx, "java/lang/ArrayIndexOutOfBoundsException", &message);
    }
    if index < 0 {
        let message = format!("Array index out of range: {index}");
        return throw(ctx, "java/lang/ArrayIndexOutOfBoundsException", &message);
    }
    let last = v.count - 1;
    if last as usize >= v.capacity {
        return Err(bad_index(ctx, i64::from(last), v.capacity));
    }
    let (i, end) = (index as usize, last as usize);
    ctx.array_mut::<Option<ObjRef>>(v.data)?
        .copy_within(i + 1..=end, i);
    set(ctx, &v, last, None)?;
    set_count(ctx, &f, vector, last);
    Ok(())
}

/// `indexOf(o, from)`: the first index at or after `from` whose element
/// `o` equals (or that is null, for a null `o`), or -1.
fn index_of(ctx: &mut Ctx<'_>, vector: ObjRef, o: Option<ObjRef>, from: i32) -> JResult<i32> {
    let f = fields(ctx)?;
    let mut i = from;
    loop {
        // A game's equals may change the vector, so look again each time.
        let v = view(ctx, &f, vector)?;
        if i >= v.count {
            return Ok(-1);
        }
        let e = get(ctx, &v, i)?;
        let found = match o {
            None => e.is_none(),
            Some(o) => keys::equals(ctx, o, e)?,
        };
        if found {
            return Ok(i);
        }
        i += 1;
    }
}

/// `lastIndexOf(o, from)`.
fn last_index_of(ctx: &mut Ctx<'_>, vector: ObjRef, o: Option<ObjRef>, from: i32) -> JResult<i32> {
    let f = fields(ctx)?;
    let count = view(ctx, &f, vector)?.count;
    if from >= count {
        let message = format!("{from} >= {count}");
        return throw(ctx, "java/lang/IndexOutOfBoundsException", &message);
    }
    let mut i = from;
    while i >= 0 {
        let v = view(ctx, &f, vector)?;
        let e = get(ctx, &v, i)?;
        let found = match o {
            None => e.is_none(),
            Some(o) => keys::equals(ctx, o, e)?,
        };
        if found {
            return Ok(i);
        }
        i -= 1;
    }
    Ok(-1)
}

// The leaves of the methods games call most: each does what the
// method's body does, without a native frame, when the monitor may be
// skipped and the fields hold what the library's own code puts there: an
// array of references and a count within it. Anything else, a bad index
// or an array to grow among it, goes to the body.

/// The int field `field` of `obj`.
fn int_in(state: &VmState, obj: ObjRef, field: FieldId) -> Option<i32> {
    match &state.heap.get(obj).body {
        Body::Fields(values) => match values.get(field.slot as usize)? {
            Value::Int(n) => Some(*n),
            _ => None,
        },
        _ => None,
    }
}

/// The fields of `vector` for a leaf, when its monitor may be skipped
/// and the library knows them.
fn fields_in(on: &Leaf<'_>, vector: ObjRef) -> Option<Fields> {
    if !on.may_skip_monitor(vector) {
        return None;
    }
    on.state.library.vector
}

/// The count of `vector`, and its array, when the array is one of
/// references.
fn view_in(state: &VmState, f: &Fields, vector: ObjRef) -> Option<(i32, ObjRef)> {
    let Body::Fields(values) = &state.heap.get(vector).body else {
        return None;
    };
    let (Value::Ref(Some(data)), Value::Int(count)) = (
        *values.get(f.data.slot as usize)?,
        *values.get(f.count.slot as usize)?,
    ) else {
        return None;
    };
    matches!(state.heap.get(data).body, Body::Refs(_)).then_some((count, data))
}

/// `size()`.
fn size_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let vector = a[0].obj()?;
    let f = fields_in(on, vector)?;
    Some(Value::Int(int_in(on.state, vector, f.count)?))
}

/// `isEmpty()`.
fn is_empty_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let vector = a[0].obj()?;
    let f = fields_in(on, vector)?;
    Some(Value::from(int_in(on.state, vector, f.count)? == 0))
}

/// `elementAt(index)`, for an index below the count and in the array.
fn element_at_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let vector = a[0].obj()?;
    let f = fields_in(on, vector)?;
    let (count, data) = view_in(on.state, &f, vector)?;
    let index = a[1].int();
    if index >= count {
        return None;
    }
    let Body::Refs(elements) = &on.state.heap.get(data).body else {
        return None;
    };
    let e = *elements.get(usize::try_from(index).ok()?)?;
    Some(value(e))
}

/// `removeElementAt(index)`, for an index below the count, whose last
/// element is in the array.
fn remove_at_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let vector = a[0].obj()?;
    let f = fields_in(on, vector)?;
    let (count, data) = view_in(on.state, &f, vector)?;
    let index = a[1].int();
    if index < 0 || index >= count {
        return None;
    }
    let (i, last) = (index as usize, (count - 1) as usize);
    let state = &mut *on.state;
    let Body::Refs(elements) = &mut state.heap.get_mut(data).body else {
        return None;
    };
    if last >= elements.len() {
        return None;
    }
    elements.copy_within(i + 1..=last, i);
    elements[last] = None;
    if let Body::Fields(values) = &mut state.heap.get_mut(vector).body
        && let Some(n) = values.get_mut(f.count.slot as usize)
    {
        *n = Value::Int(count - 1);
    }
    Some(Value::Void)
}

/// `addElement(e)`, when the array has room and takes `e`.
fn add_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let vector = a[0].obj()?;
    let e = a[1].obj();
    let f = fields_in(on, vector)?;
    let (count, data) = view_in(on.state, &f, vector)?;
    let i = usize::try_from(count).ok()?;
    let state = &mut *on.state;
    // The element class of an array a subclass put there in place of an
    // `Object[]`, which `e` must be an instance of.
    if let Some(e) = e {
        let classes = &state.classes;
        if let crate::class::ClassKind::RefArray(elem) = classes.get(state.heap.class_of(data)).kind
            && !classes.is_assignable(state.heap.class_of(e), elem)
        {
            return None;
        }
    }
    let Body::Refs(elements) = &mut state.heap.get_mut(data).body else {
        return None;
    };
    *elements.get_mut(i)? = e;
    if let Body::Fields(values) = &mut state.heap.get_mut(vector).body
        && let Some(n) = values.get_mut(f.count.slot as usize)
    {
        *n = Value::Int(count + 1);
    }
    Some(Value::Void)
}

// Java's own Vector and Stack methods call these overridable methods of
// theirs (Stack.pop calls size, peek and removeElementAt). Each runs a
// game's override when the vector has one, as on Java, and the library's
// code in Rust when it has none, holding the monitor the synchronized
// method would (brief when that code neither waits nor calls Java).

/// `size()`.
fn size(ctx: &mut Ctx<'_>, vector: ObjRef) -> JResult<i32> {
    if let Some(n) = ctx.call_if_overridden(vector, VECTOR, "size", "()I", &[])? {
        return Ok(n.int());
    }
    let f = fields(ctx)?;
    Ok(ctx.get_field(vector, f.count).int())
}

/// `elementAt(index)`.
fn element_at_call(ctx: &mut Ctx<'_>, vector: ObjRef, index: i32) -> JResult<Value> {
    let desc = "(I)Ljava/lang/Object;";
    let args = [Value::Int(index)];
    if let Some(e) = ctx.call_if_overridden(vector, VECTOR, "elementAt", desc, &args)? {
        return Ok(e);
    }
    ctx.synchronized(vector, true, |ctx| {
        Ok(value(element_at(ctx, vector, index)?))
    })
}

/// `removeElementAt(index)`.
fn remove_at_call(ctx: &mut Ctx<'_>, vector: ObjRef, index: i32) -> JResult<()> {
    let args = [Value::Int(index)];
    if ctx
        .call_if_overridden(vector, VECTOR, "removeElementAt", "(I)V", &args)?
        .is_some()
    {
        return Ok(());
    }
    ctx.synchronized(vector, true, |ctx| remove_at(ctx, vector, index))
}

/// `addElement(e)`.
fn add_call(ctx: &mut Ctx<'_>, vector: ObjRef, e: Value) -> JResult<()> {
    let desc = "(Ljava/lang/Object;)V";
    if ctx
        .call_if_overridden(vector, VECTOR, "addElement", desc, &[e])?
        .is_some()
    {
        return Ok(());
    }
    ctx.synchronized(vector, true, |ctx| add(ctx, vector, e.obj()))
}

/// `indexOf(o, from)`.
fn index_from_call(ctx: &mut Ctx<'_>, vector: ObjRef, o: Value, from: i32) -> JResult<i32> {
    let desc = "(Ljava/lang/Object;I)I";
    let args = [o, Value::Int(from)];
    if let Some(i) = ctx.call_if_overridden(vector, VECTOR, "indexOf", desc, &args)? {
        return Ok(i.int());
    }
    ctx.synchronized(vector, false, |ctx| index_of(ctx, vector, o.obj(), from))
}

/// `indexOf(o)`, which is `indexOf(o, 0)`.
fn index_of_call(ctx: &mut Ctx<'_>, vector: ObjRef, o: Value) -> JResult<i32> {
    let desc = "(Ljava/lang/Object;)I";
    if let Some(i) = ctx.call_if_overridden(vector, VECTOR, "indexOf", desc, &[o])? {
        return Ok(i.int());
    }
    index_from_call(ctx, vector, o, 0)
}

/// `lastIndexOf(o, from)`.
fn last_index_from_call(ctx: &mut Ctx<'_>, vector: ObjRef, o: Value, from: i32) -> JResult<i32> {
    let desc = "(Ljava/lang/Object;I)I";
    let args = [o, Value::Int(from)];
    if let Some(i) = ctx.call_if_overridden(vector, VECTOR, "lastIndexOf", desc, &args)? {
        return Ok(i.int());
    }
    ctx.synchronized(vector, false, |ctx| {
        last_index_of(ctx, vector, o.obj(), from)
    })
}

/// `lastIndexOf(o)`, which is `lastIndexOf(o, elementCount - 1)`.
fn last_index_of_call(ctx: &mut Ctx<'_>, vector: ObjRef, o: Value) -> JResult<i32> {
    let desc = "(Ljava/lang/Object;)I";
    if let Some(i) = ctx.call_if_overridden(vector, VECTOR, "lastIndexOf", desc, &[o])? {
        return Ok(i.int());
    }
    ctx.synchronized(vector, false, |ctx| last_index_of_body(ctx, vector, o))
}

/// The body of `lastIndexOf(o)`.
fn last_index_of_body(ctx: &mut Ctx<'_>, vector: ObjRef, o: Value) -> JResult<i32> {
    let f = fields(ctx)?;
    let count = ctx.get_field(vector, f.count).int();
    last_index_from_call(ctx, vector, o, count.wrapping_sub(1))
}

/// `Stack.peek()`.
fn peek_call(ctx: &mut Ctx<'_>, stack: ObjRef) -> JResult<Value> {
    let desc = "()Ljava/lang/Object;";
    if let Some(top) = ctx.call_if_overridden(stack, STACK, "peek", desc, &[])? {
        return Ok(top);
    }
    ctx.synchronized(stack, false, |ctx| peek_body(ctx, stack))
}

/// The body of `Stack.peek()`.
fn peek_body(ctx: &mut Ctx<'_>, stack: ObjRef) -> JResult<Value> {
    let len = size(ctx, stack)?;
    if len == 0 {
        return Err(ctx.new_exception("java/util/EmptyStackException", None));
    }
    element_at_call(ctx, stack, len.wrapping_sub(1))
}

fn init(ctx: &mut Ctx<'_>, vector: ObjRef, capacity: i32, increment: i32) -> JResult<Value> {
    if capacity < 0 {
        let message = format!("Illegal Capacity: {capacity}");
        return throw(ctx, "java/lang/IllegalArgumentException", &message);
    }
    let object = object_class(ctx);
    let data = ctx.new_object_array(object, capacity)?;
    let f = fields(ctx)?;
    ctx.set_field(vector, f.data, data.into());
    ctx.set_field(vector, f.increment, Value::Int(increment));
    Ok(Value::Void)
}

/// The text of `e` in a collection's `toString`.
pub(super) fn element_text(ctx: &mut Ctx<'_>, e: Option<ObjRef>) -> JResult<String> {
    let Some(e) = e else {
        return Ok("null".to_owned());
    };
    let s = ctx.call_virtual(e, "toString", "()Ljava/lang/String;", &[])?;
    Ok(ctx.opt_string(s)?.unwrap_or_else(|| "null".to_owned()))
}

/// What a vector's enumeration keeps: the vector and the next index.
#[derive(Default)]
struct Elements {
    vector: Option<ObjRef>,
    next: i32,
}

impl Payload for Elements {
    fn trace(&self, tracer: &mut Tracer<'_>) {
        tracer.mark_opt(self.vector);
    }
}

fn elements_class() -> NativeClass {
    NativeClass::new(ELEMENTS)
        .final_class()
        .implements("java/util/Enumeration")
        .payload::<Elements>()
        .method("hasMoreElements", "()Z", |ctx, a| {
            let state = ctx.payload::<Elements>(this(a))?;
            let (Some(vector), next) = (state.vector, state.next) else {
                return Ok(Value::from(false));
            };
            let f = fields(ctx)?;
            Ok(Value::from(next < ctx.get_field(vector, f.count).int()))
        })
        .method("nextElement", "()Ljava/lang/Object;", |ctx, a| {
            let state = ctx.payload::<Elements>(this(a))?;
            let (Some(vector), next) = (state.vector, state.next) else {
                return throw(
                    ctx,
                    "java/util/NoSuchElementException",
                    "Vector Enumeration",
                );
            };
            // Java reads the element with the vector locked.
            let found = ctx.synchronized(vector, true, |ctx| {
                let f = fields(ctx)?;
                let v = view(ctx, &f, vector)?;
                if next < v.count {
                    get(ctx, &v, next).map(Some)
                } else {
                    Ok(None)
                }
            })?;
            match found {
                Some(e) => {
                    ctx.payload_mut::<Elements>(this(a))?.next = next + 1;
                    Ok(e.map_or(Value::NULL, Value::from))
                }
                None => throw(
                    ctx,
                    "java/util/NoSuchElementException",
                    "Vector Enumeration",
                ),
            }
        })
}

/// A public method that holds the vector's monitor, as Java's
/// `synchronized` methods do.
fn sync(
    class: NativeClass,
    name: &str,
    desc: &str,
    f: impl Fn(&mut Ctx<'_>, &[Value]) -> JResult<Value> + Send + Sync + 'static,
) -> NativeClass {
    class.method_with(name, desc, PUBLIC | SYNCHRONIZED, f)
}

fn value(e: Option<ObjRef>) -> Value {
    e.map_or(Value::NULL, Value::from)
}

fn vector_class() -> NativeClass {
    let class = NativeClass::new(VECTOR)
        .field_with("elementData", DATA, PROTECTED)
        .field_with("elementCount", "I", PROTECTED)
        .field_with("capacityIncrement", "I", PROTECTED)
        .method("<init>", "()V", |ctx, a| init(ctx, this(a), 10, 0))
        .method("<init>", "(I)V", |ctx, a| init(ctx, this(a), a[1].int(), 0))
        .method("<init>", "(II)V", |ctx, a| {
            init(ctx, this(a), a[1].int(), a[2].int())
        })
        .method("elements", "()Ljava/util/Enumeration;", |ctx, a| {
            let class = library_class(ctx, |m: &mut Members| &mut m.elements, ELEMENTS)?;
            let e = ctx.new_object(class)?;
            ctx.payload_mut::<Elements>(e)?.vector = Some(this(a));
            Ok(e.into())
        })
        .method("contains", "(Ljava/lang/Object;)Z", |ctx, a| {
            Ok(Value::from(index_from_call(ctx, this(a), a[1], 0)? >= 0))
        })
        .method("indexOf", "(Ljava/lang/Object;)I", |ctx, a| {
            Ok(Value::Int(index_from_call(ctx, this(a), a[1], 0)?))
        });
    let class = sync(class, "copyInto", "([Ljava/lang/Object;)V", |ctx, a| {
        let f = fields(ctx)?;
        let v = view(ctx, &f, this(a))?;
        let args = [
            v.data.into(),
            Value::Int(0),
            a[1],
            Value::Int(0),
            Value::Int(v.count),
        ];
        let desc = "(Ljava/lang/Object;ILjava/lang/Object;II)V";
        ctx.call_static("java/lang/System", "arraycopy", desc, &args)?;
        Ok(Value::Void)
    });
    let class = brief(class, "trimToSize", "()V", |ctx, a| {
        let f = fields(ctx)?;
        let v = view(ctx, &f, this(a))?;
        if v.count >= 0 && (v.count as usize) < v.capacity {
            reallocate(ctx, &f, this(a), &v, v.count as usize, v.count as usize)?;
        }
        Ok(Value::Void)
    });
    let class = brief(class, "ensureCapacity", "(I)V", |ctx, a| {
        let min = a[1].int();
        let f = fields(ctx)?;
        let v = view(ctx, &f, this(a))?;
        if min > 0 && min as usize > v.capacity {
            grow(ctx, &f, this(a), &v, min as usize)?;
        }
        Ok(Value::Void)
    });
    let class = brief(class, "setSize", "(I)V", |ctx, a| {
        let size = a[1].int();
        let f = fields(ctx)?;
        let mut v = view(ctx, &f, this(a))?;
        if size > 0 && size as usize > v.capacity {
            v = grow(ctx, &f, this(a), &v, size as usize)?;
        }
        for i in size..v.count {
            set(ctx, &v, i, None)?;
        }
        set_count(ctx, &f, this(a), size);
        Ok(Value::Void)
    });
    let class = brief(class, "capacity", "()I", |ctx, a| {
        let f = fields(ctx)?;
        Ok(Value::Int(view(ctx, &f, this(a))?.capacity as i32))
    });
    let class = brief(class, "size", "()I", |ctx, a| {
        let f = fields(ctx)?;
        Ok(ctx.get_field(this(a), f.count))
    })
    .leaf(size_leaf);
    let class = brief(class, "isEmpty", "()Z", |ctx, a| {
        let f = fields(ctx)?;
        Ok(Value::from(ctx.get_field(this(a), f.count).int() == 0))
    })
    .leaf(is_empty_leaf);
    let class = sync(class, "indexOf", "(Ljava/lang/Object;I)I", |ctx, a| {
        Ok(Value::Int(index_of(ctx, this(a), a[1].obj(), a[2].int())?))
    });
    let class = sync(class, "lastIndexOf", "(Ljava/lang/Object;)I", |ctx, a| {
        Ok(Value::Int(last_index_of_body(ctx, this(a), a[1])?))
    });
    let class = sync(class, "lastIndexOf", "(Ljava/lang/Object;I)I", |ctx, a| {
        Ok(Value::Int(last_index_of(
            ctx,
            this(a),
            a[1].obj(),
            a[2].int(),
        )?))
    });
    let class = brief(class, "elementAt", "(I)Ljava/lang/Object;", |ctx, a| {
        Ok(value(element_at(ctx, this(a), a[1].int())?))
    })
    .leaf(element_at_leaf);
    let class = brief(class, "firstElement", "()Ljava/lang/Object;", |ctx, a| {
        let f = fields(ctx)?;
        let v = view(ctx, &f, this(a))?;
        if v.count == 0 {
            return Err(ctx.new_exception("java/util/NoSuchElementException", None));
        }
        Ok(value(get(ctx, &v, 0)?))
    });
    let class = brief(class, "lastElement", "()Ljava/lang/Object;", |ctx, a| {
        let f = fields(ctx)?;
        let v = view(ctx, &f, this(a))?;
        if v.count == 0 {
            return Err(ctx.new_exception("java/util/NoSuchElementException", None));
        }
        Ok(value(get(ctx, &v, v.count.wrapping_sub(1))?))
    });
    let class = brief(class, "setElementAt", "(Ljava/lang/Object;I)V", |ctx, a| {
        let f = fields(ctx)?;
        let v = view(ctx, &f, this(a))?;
        let index = a[2].int();
        if index >= v.count {
            let message = format!("{index} >= {}", v.count);
            return throw(ctx, "java/lang/ArrayIndexOutOfBoundsException", &message);
        }
        set(ctx, &v, index, a[1].obj())?;
        Ok(Value::Void)
    });
    let class = brief(class, "removeElementAt", "(I)V", |ctx, a| {
        remove_at(ctx, this(a), a[1].int())?;
        Ok(Value::Void)
    })
    .leaf(remove_at_leaf);
    let class = brief(
        class,
        "insertElementAt",
        "(Ljava/lang/Object;I)V",
        |ctx, a| {
            let index = a[2].int();
            let f = fields(ctx)?;
            let mut v = view(ctx, &f, this(a))?;
            if index > v.count {
                let message = format!("{index} > {}", v.count);
                return throw(ctx, "java/lang/ArrayIndexOutOfBoundsException", &message);
            }
            if v.count >= 0 && v.count as usize == v.capacity {
                v = grow(ctx, &f, this(a), &v, v.capacity + 1)?;
            }
            if index < 0 || v.count as usize >= v.capacity {
                let message = format!(
                    "arraycopy: source index {index} out of bounds for object array[{}]",
                    v.capacity
                );
                return throw(ctx, "java/lang/ArrayIndexOutOfBoundsException", &message);
            }
            let (i, end) = (index as usize, v.count as usize);
            ctx.array_mut::<Option<ObjRef>>(v.data)?
                .copy_within(i..end, i + 1);
            set(ctx, &v, index, a[1].obj())?;
            set_count(ctx, &f, this(a), v.count + 1);
            Ok(Value::Void)
        },
    );
    let class = brief(class, "addElement", "(Ljava/lang/Object;)V", |ctx, a| {
        add(ctx, this(a), a[1].obj())?;
        Ok(Value::Void)
    })
    .leaf(add_leaf);
    let class = sync(class, "removeElement", "(Ljava/lang/Object;)Z", |ctx, a| {
        let i = index_of_call(ctx, this(a), a[1])?;
        if i < 0 {
            return Ok(Value::from(false));
        }
        remove_at_call(ctx, this(a), i)?;
        Ok(Value::from(true))
    });
    let class = brief(class, "removeAllElements", "()V", |ctx, a| {
        let f = fields(ctx)?;
        let v = view(ctx, &f, this(a))?;
        for i in 0..v.count {
            set(ctx, &v, i, None)?;
        }
        set_count(ctx, &f, this(a), 0);
        Ok(Value::Void)
    });
    sync(class, "toString", "()Ljava/lang/String;", |ctx, a| {
        let vector = this(a);
        let f = fields(ctx)?;
        let mut text = String::from("[");
        let mut i = 0;
        loop {
            let v = view(ctx, &f, vector)?;
            if i >= v.count {
                break;
            }
            if i > 0 {
                text.push_str(", ");
            }
            let e = get(ctx, &v, i)?;
            if e == Some(vector) {
                text.push_str("(this Collection)");
            } else {
                text.push_str(&element_text(ctx, e)?);
            }
            i += 1;
        }
        text.push(']');
        string_value(ctx, &text)
    })
}

fn stack_class() -> NativeClass {
    let class = NativeClass::new(STACK)
        .extends(VECTOR)
        .method("<init>", "()V", |ctx, a| {
            ctx.call_special(VECTOR, this(a), "<init>", "()V", &[])?;
            Ok(Value::Void)
        })
        .method(
            "push",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            |ctx, a| {
                add_call(ctx, this(a), a[1])?;
                Ok(a[1])
            },
        )
        .method("empty", "()Z", |ctx, a| {
            Ok(Value::from(size(ctx, this(a))? == 0))
        });
    let class = sync(class, "pop", "()Ljava/lang/Object;", |ctx, a| {
        let len = size(ctx, this(a))?;
        let top = peek_call(ctx, this(a))?;
        remove_at_call(ctx, this(a), len.wrapping_sub(1))?;
        Ok(top)
    });
    let class = sync(class, "peek", "()Ljava/lang/Object;", |ctx, a| {
        peek_body(ctx, this(a))
    });
    sync(class, "search", "(Ljava/lang/Object;)I", |ctx, a| {
        let i = last_index_of_call(ctx, this(a), a[1])?;
        if i < 0 {
            return Ok(Value::Int(-1));
        }
        Ok(Value::Int(size(ctx, this(a))?.wrapping_sub(i)))
    })
}

pub(crate) fn classes() -> Vec<NativeClass> {
    vec![vector_class(), stack_class(), elements_class()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::Monitor;
    use crate::native::LeafFn;
    use crate::thread::ThreadId;
    use crate::{MemorySource, Vm, VmConfig};

    /// The leaves answer what the bodies would for a vector as the
    /// library keeps it, and `None` for everything the body must do:
    /// throw for an index, grow the array, wait for a monitor another
    /// thread holds, read an array a subclass put there.
    #[test]
    fn the_leaves_answer_only_what_needs_no_throw_growth_or_wait() {
        let source = std::sync::Arc::new(MemorySource::new());
        let vm = Vm::new(VmConfig::default(), source, Vec::new());
        vm.attach("test", |ctx| {
            let v = ctx.construct(VECTOR, "(I)V", &[Value::Int(2)]).unwrap();
            let a = ctx.new_string("a").unwrap();
            let run = |ctx: &mut Ctx<'_>, leaf: LeafFn, args: &[Value]| Leaf::run(ctx, leaf, args);
            let this = [Value::from(v)];
            assert_eq!(run(ctx, size_leaf, &this), Some(Value::Int(0)));
            assert_eq!(run(ctx, is_empty_leaf, &this), Some(Value::from(true)));
            for e in [Value::from(a), Value::NULL] {
                assert_eq!(run(ctx, add_leaf, &[v.into(), e]), Some(Value::Void));
            }
            // The array is full: the body grows it.
            assert_eq!(run(ctx, add_leaf, &[v.into(), a.into()]), None);
            assert_eq!(run(ctx, size_leaf, &this), Some(Value::Int(2)));
            let at = |i: i32| [Value::from(v), Value::Int(i)];
            assert_eq!(run(ctx, element_at_leaf, &at(0)), Some(Value::from(a)));
            assert_eq!(run(ctx, element_at_leaf, &at(1)), Some(Value::NULL));
            for bad in [2, -1, i32::MIN] {
                assert_eq!(run(ctx, element_at_leaf, &at(bad)), None);
            }
            // Removing takes the rest down one; an index past the count is
            // the body's.
            let b = ctx.new_string("b").unwrap();
            let count = fields(ctx).unwrap().count;
            ctx.set_field(v, count, Value::Int(1));
            assert_eq!(run(ctx, add_leaf, &[v.into(), b.into()]), Some(Value::Void));
            for bad in [2, -1] {
                assert_eq!(run(ctx, remove_at_leaf, &at(bad)), None);
            }
            assert_eq!(run(ctx, remove_at_leaf, &at(0)), Some(Value::Void));
            assert_eq!(run(ctx, element_at_leaf, &at(0)), Some(Value::from(b)));
            assert_eq!(run(ctx, element_at_leaf, &at(1)), None);
            assert_eq!(
                run(ctx, add_leaf, &[v.into(), Value::NULL]),
                Some(Value::Void)
            );
            // A monitor another thread holds is the body's; this thread's
            // own is skipped.
            let held = Monitor {
                owner: Some(ThreadId(u32::MAX)),
                count: 1,
                ..Monitor::default()
            };
            ctx.state.monitors.insert(v, held);
            assert_eq!(run(ctx, size_leaf, &this), None);
            assert_eq!(run(ctx, element_at_leaf, &at(0)), None);
            ctx.state.monitors.remove(&v);
            ctx.monitor_enter(v).unwrap();
            assert_eq!(run(ctx, size_leaf, &this), Some(Value::Int(2)));
            ctx.monitor_exit(v).unwrap();
            // An array of strings takes a string and leaves an Integer to
            // the body, which throws; no array leaves everything to it.
            let f = fields(ctx).unwrap();
            let strings = ctx.find_class("java/lang/String").unwrap();
            let data = ctx.new_object_array(strings, 4).unwrap();
            ctx.set_field(v, f.data, data.into());
            ctx.set_field(v, f.count, Value::Int(0));
            assert_eq!(run(ctx, add_leaf, &[v.into(), a.into()]), Some(Value::Void));
            let boxed = ctx.construct("java/lang/Integer", "(I)V", &[Value::Int(1)]);
            let boxed = boxed.unwrap();
            assert_eq!(run(ctx, add_leaf, &[v.into(), boxed.into()]), None);
            assert_eq!(run(ctx, size_leaf, &this), Some(Value::Int(1)));
            ctx.set_field(v, f.data, Value::NULL);
            assert_eq!(run(ctx, element_at_leaf, &at(0)), None);
            assert_eq!(run(ctx, add_leaf, &[v.into(), a.into()]), None);
        });
    }

    /// A subclass may set `elementCount` to anything; the sums with it
    /// wrap as Java's do, so the methods throw as Java's would instead of
    /// overflowing.
    #[test]
    fn a_count_at_the_end_of_the_range_does_not_overflow() {
        let source = std::sync::Arc::new(MemorySource::new());
        let vm = Vm::new(VmConfig::default(), source, Vec::new());
        let thrown = vm.attach("test", |ctx| {
            let stack = ctx.construct(STACK, "()V", &[]).unwrap();
            let f = fields(ctx).unwrap();
            ctx.set_field(stack, f.count, Value::Int(i32::MIN));
            let calls = [
                ("lastIndexOf", "(Ljava/lang/Object;)I"),
                ("lastElement", "()Ljava/lang/Object;"),
                ("peek", "()Ljava/lang/Object;"),
                ("pop", "()Ljava/lang/Object;"),
                ("search", "(Ljava/lang/Object;)I"),
            ];
            calls.map(|(name, desc)| {
                let args = if desc.starts_with("()") {
                    vec![]
                } else {
                    vec![Value::NULL]
                };
                match ctx.call_virtual(stack, name, desc, &args) {
                    Err(Throw::Exception(e)) => ctx.describe_exception(e),
                    other => format!("{other:?}"),
                }
            })
        });
        let past = "2147483647 >= -2147483648";
        assert_eq!(
            thrown,
            [
                format!("java.lang.IndexOutOfBoundsException: {past}"),
                "java.lang.ArrayIndexOutOfBoundsException: Index 2147483647 out of bounds for length 10"
                    .to_owned(),
                format!("java.lang.ArrayIndexOutOfBoundsException: {past}"),
                format!("java.lang.ArrayIndexOutOfBoundsException: {past}"),
                format!("java.lang.IndexOutOfBoundsException: {past}"),
            ]
        );
    }
}
