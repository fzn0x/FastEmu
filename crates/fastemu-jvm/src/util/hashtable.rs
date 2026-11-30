//! `java.util.Hashtable` and the `Enumeration` of its keys and values.
//!
//! The table is the JDK's own design, bucket for bucket: an array of
//! chained entries, 11 buckets to start, a bucket index of `(hash &
//! 0x7FFFFFFF) % length`, new entries at the head of their chain, and a
//! rehash to `2n + 1` buckets past a load of 0.75. Enumerations walk the
//! buckets from the last one down, so keys come out in the order they do
//! on Java, and games that save or draw in key order see the same order.
//!
//! Keys are hashed and compared through their own `hashCode` and
//! `equals` (see [`super::keys`] for the fast paths). Every public method
//! holds the table's monitor, as Java's `synchronized` ones do. A method
//! that neither waits nor calls Java skips a monitor no thread holds or
//! waits for (see [`Ctx::may_skip_monitor`]); one that looks a key up
//! does so when the key hashes in Rust and no key in the table has an
//! `equals` of its own.

use super::vector::element_text;
use super::{Members, brief, keys, library_class};
use crate::class::InitState;
use crate::classfile::access::{PROTECTED, PUBLIC, SYNCHRONIZED};
use crate::ctx::{Ctx, JResult};
use crate::heap::{Body, HeapObject, Payload, Tracer};
use crate::lang::{string_value, this, throw};
use crate::native::{Leaf, NativeClass};
use crate::value::{ObjRef, Value};
use crate::vm::VmState;

const HASHTABLE: &str = "java/util/Hashtable";
const ENTRY: &str = "java/util/Hashtable$Entry";
const ENUMERATOR: &str = "java/util/Hashtable$Enumerator";

/// Java's load factor, applied in `float` as Java computes thresholds.
const LOAD_FACTOR: f32 = 0.75;

/// What a `Hashtable` keeps.
#[derive(Default)]
struct Table {
    /// The buckets: an `Object[]` of entries, so enumerations can hold on
    /// to the array they started on, as Java's do.
    buckets: Option<ObjRef>,
    count: i32,
    threshold: i32,
    /// The entries whose key has an `equals` of its own, which a lookup
    /// may call.
    own_equals: u32,
}

impl Payload for Table {
    fn trace(&self, tracer: &mut Tracer<'_>) {
        tracer.mark_opt(self.buckets);
    }
}

/// One mapping, chained to the next entry of its bucket.
#[derive(Default)]
struct Entry {
    hash: i32,
    key: Option<ObjRef>,
    value: Option<ObjRef>,
    next: Option<ObjRef>,
    /// Whether the key has an `equals` of its own (see
    /// [`Table::own_equals`]).
    own_equals: bool,
}

impl Payload for Entry {
    fn trace(&self, tracer: &mut Tracer<'_>) {
        tracer.mark_opt(self.key);
        tracer.mark_opt(self.value);
        tracer.mark_opt(self.next);
    }
}

/// What an enumeration keeps: Java's `Hashtable.Enumerator`.
#[derive(Default)]
struct Cursor {
    /// The bucket array the enumeration started on.
    buckets: Option<ObjRef>,
    /// Buckets left to visit, from this index down.
    index: usize,
    /// The next entry of the current bucket.
    entry: Option<ObjRef>,
    /// Whether it returns keys (`keys()`) or values (`elements()`).
    keys: bool,
}

impl Payload for Cursor {
    fn trace(&self, tracer: &mut Tracer<'_>) {
        tracer.mark_opt(self.buckets);
        tracer.mark_opt(self.entry);
    }
}

/// The threshold of a table of `capacity` buckets.
fn threshold(capacity: usize) -> i32 {
    (capacity as f32 * LOAD_FACTOR) as i32
}

fn bucket_of(hash: i32, len: usize) -> usize {
    (hash & 0x7FFF_FFFF) as usize % len
}

fn table<'a>(ctx: &'a mut Ctx<'_>, ht: ObjRef) -> JResult<&'a mut Table> {
    ctx.payload_mut::<Table>(ht)
}

fn entry<'a>(ctx: &'a Ctx<'_>, e: ObjRef) -> JResult<&'a Entry> {
    ctx.payload::<Entry>(e)
}

/// The bucket array and its length; Java's 11 buckets for an object no
/// constructor ran on.
fn buckets(ctx: &mut Ctx<'_>, ht: ObjRef) -> JResult<(ObjRef, usize)> {
    let arr = match table(ctx, ht)?.buckets {
        Some(arr) => arr,
        None => {
            init(ctx, ht, 11)?;
            table(ctx, ht)?.buckets.expect("init made the buckets")
        }
    };
    Ok((arr, ctx.array_len(arr)?))
}

/// The head of bucket `i`, rooted.
fn head(ctx: &mut Ctx<'_>, arr: ObjRef, i: usize) -> JResult<Option<ObjRef>> {
    let e = ctx.array::<Option<ObjRef>>(arr)?[i];
    Ok(e.map(|e| ctx.root(e)))
}

/// The entry after `e`, rooted.
fn next(ctx: &mut Ctx<'_>, e: ObjRef) -> JResult<Option<ObjRef>> {
    let n = entry(ctx, e)?.next;
    Ok(n.map(|n| ctx.root(n)))
}

fn new_buckets(ctx: &mut Ctx<'_>, capacity: usize) -> JResult<ObjRef> {
    let object = ctx.state.wk.object;
    ctx.new_object_array(object, capacity as i32)
}

fn init(ctx: &mut Ctx<'_>, ht: ObjRef, capacity: i32) -> JResult<Value> {
    if capacity < 0 {
        let message = format!("Illegal Capacity: {capacity}");
        return throw(ctx, "java/lang/IllegalArgumentException", &message);
    }
    let capacity = capacity.max(1) as usize;
    let arr = new_buckets(ctx, capacity)?;
    let t = table(ctx, ht)?;
    t.buckets = Some(arr);
    t.threshold = threshold(capacity);
    Ok(Value::Void)
}

/// The entry of `ht` whose key equals `key` (`hash` is the key's hash),
/// with the entry before it in its bucket and the bucket's index.
type Found = (Option<ObjRef>, ObjRef, usize);

fn find(ctx: &mut Ctx<'_>, ht: ObjRef, key: ObjRef, hash: i32) -> JResult<Option<Found>> {
    let (arr, len) = buckets(ctx, ht)?;
    let index = bucket_of(hash, len);
    let mut prev = None;
    let mut cur = head(ctx, arr, index)?;
    while let Some(e) = cur {
        let d = entry(ctx, e)?;
        if d.hash == hash
            && let Some(stored) = d.key
        {
            // As in Java: the stored key's equals, given the argument.
            let stored = ctx.root(stored);
            if keys::equals(ctx, stored, Some(key))? {
                return Ok(Some((prev, e, index)));
            }
        }
        prev = Some(e);
        cur = next(ctx, e)?;
    }
    Ok(None)
}

/// `rehash()`: twice the buckets plus one, the entries moved bucket by
/// bucket from the last, each to the head of its new chain.
fn rehash(ctx: &mut Ctx<'_>, ht: ObjRef) -> JResult<()> {
    let (old, old_len) = buckets(ctx, ht)?;
    let capacity = old_len * 2 + 1;
    if capacity > i32::MAX as usize - 8 {
        return Err(ctx.out_of_memory());
    }
    let new = new_buckets(ctx, capacity)?;
    let t = table(ctx, ht)?;
    t.buckets = Some(new);
    t.threshold = threshold(capacity);
    for i in (0..old_len).rev() {
        let mut cur = ctx.array::<Option<ObjRef>>(old)?[i];
        while let Some(e) = cur {
            let hash = entry(ctx, e)?.hash;
            cur = entry(ctx, e)?.next;
            let index = bucket_of(hash, capacity);
            let head = ctx.array::<Option<ObjRef>>(new)?[index];
            ctx.payload_mut::<Entry>(e)?.next = head;
            ctx.array_mut::<Option<ObjRef>>(new)?[index] = Some(e);
        }
    }
    Ok(())
}

fn put(ctx: &mut Ctx<'_>, ht: ObjRef, key: Value, value: Value) -> JResult<Value> {
    let value = ctx.non_null(value)?;
    let key = ctx.non_null(key)?;
    let mut hash = keys::hash_code(ctx, key)?;
    if let Some((_, e, _)) = find(ctx, ht, key, hash)? {
        let d = ctx.payload_mut::<Entry>(e)?;
        let old = d.value.replace(value);
        return Ok(old.map_or(Value::NULL, |o| ctx.root(o).into()));
    }
    let t = table(ctx, ht)?;
    if t.count >= t.threshold {
        // Java calls the protected rehash() virtually: a game's table may
        // override it.
        if ctx
            .call_if_overridden(ht, HASHTABLE, "rehash", "()V", &[])?
            .is_none()
        {
            rehash(ctx, ht)?;
        }
        // Java hashes the key again after a rehash.
        hash = keys::hash_code(ctx, key)?;
    }
    let (arr, len) = buckets(ctx, ht)?;
    let index = bucket_of(hash, len);
    let class = library_class(ctx, |m: &mut Members| &mut m.entry, ENTRY)?;
    let e = ctx.new_object(class)?;
    let head = ctx.array::<Option<ObjRef>>(arr)?[index];
    let own_equals = !keys::compares_in_rust(&mut ctx.state, key);
    ctx.set_payload(
        e,
        Entry {
            hash,
            key: Some(key),
            value: Some(value),
            next: head,
            own_equals,
        },
    );
    ctx.array_mut::<Option<ObjRef>>(arr)?[index] = Some(e);
    let t = table(ctx, ht)?;
    t.count += 1;
    t.own_equals += u32::from(own_equals);
    Ok(Value::NULL)
}

fn get(ctx: &mut Ctx<'_>, ht: ObjRef, key: Value) -> JResult<Option<ObjRef>> {
    let key = ctx.non_null(key)?;
    let hash = keys::hash_code(ctx, key)?;
    match find(ctx, ht, key, hash)? {
        Some((_, e, _)) => {
            let v = entry(ctx, e)?.value;
            Ok(v.map(|v| ctx.root(v)))
        }
        None => Ok(None),
    }
}

fn remove(ctx: &mut Ctx<'_>, ht: ObjRef, key: Value) -> JResult<Value> {
    let key = ctx.non_null(key)?;
    let hash = keys::hash_code(ctx, key)?;
    let Some((prev, e, index)) = find(ctx, ht, key, hash)? else {
        return Ok(Value::NULL);
    };
    let (after, own_equals) = {
        let d = entry(ctx, e)?;
        (d.next, d.own_equals)
    };
    match prev {
        Some(p) => ctx.payload_mut::<Entry>(p)?.next = after,
        None => {
            let (arr, _) = buckets(ctx, ht)?;
            ctx.array_mut::<Option<ObjRef>>(arr)?[index] = after;
        }
    }
    let t = table(ctx, ht)?;
    t.count -= 1;
    t.own_equals -= u32::from(own_equals);
    // The entry keeps its next link, so an enumeration standing on it
    // goes on to the rest of the bucket, as in Java.
    let old = ctx.payload_mut::<Entry>(e)?.value.take();
    Ok(old.map_or(Value::NULL, |o| ctx.root(o).into()))
}

/// Every entry in enumeration order, rooted.
fn entries(ctx: &mut Ctx<'_>, ht: ObjRef) -> JResult<Vec<ObjRef>> {
    let (arr, len) = buckets(ctx, ht)?;
    let mut all = Vec::new();
    for i in (0..len).rev() {
        let mut cur = head(ctx, arr, i)?;
        while let Some(e) = cur {
            all.push(e);
            cur = next(ctx, e)?;
        }
    }
    Ok(all)
}

fn enumerate(ctx: &mut Ctx<'_>, ht: ObjRef, keys: bool) -> JResult<Value> {
    let (arr, len) = buckets(ctx, ht)?;
    let class = library_class(ctx, |m: &mut Members| &mut m.enumerator, ENUMERATOR)?;
    let cursor = ctx.new_object(class)?;
    ctx.set_payload(
        cursor,
        Cursor {
            buckets: Some(arr),
            index: len,
            entry: None,
            keys,
        },
    );
    Ok(cursor.into())
}

/// Moves the enumeration `obj` to its next entry, if it is not on one,
/// and returns that entry.
fn advance(ctx: &mut Ctx<'_>, obj: ObjRef) -> JResult<Option<ObjRef>> {
    let c = ctx.payload::<Cursor>(obj)?;
    let (arr, mut index, mut e) = (c.buckets, c.index, c.entry);
    let Some(arr) = arr else {
        return Ok(None);
    };
    while e.is_none() && index > 0 {
        index -= 1;
        e = ctx.array::<Option<ObjRef>>(arr)?[index];
    }
    let c = ctx.payload_mut::<Cursor>(obj)?;
    c.index = index;
    c.entry = e;
    Ok(e.map(|e| ctx.root(e)))
}

fn enumerator_class() -> NativeClass {
    NativeClass::new(ENUMERATOR)
        .final_class()
        .implements("java/util/Enumeration")
        .payload::<Cursor>()
        .method("hasMoreElements", "()Z", |ctx, a| {
            Ok(Value::from(advance(ctx, this(a))?.is_some()))
        })
        .method("nextElement", "()Ljava/lang/Object;", |ctx, a| {
            let Some(e) = advance(ctx, this(a))? else {
                return throw(
                    ctx,
                    "java/util/NoSuchElementException",
                    "Hashtable Enumerator",
                );
            };
            let d = entry(ctx, e)?;
            let (after, key, value) = (d.next, d.key, d.value);
            let c = ctx.payload_mut::<Cursor>(this(a))?;
            c.entry = after;
            let out = if c.keys { key } else { value };
            Ok(out.map_or(Value::NULL, |o| ctx.root(o).into()))
        })
}

/// A public method that holds the table's monitor, as Java's
/// `synchronized` methods do.
fn sync(
    class: NativeClass,
    name: &str,
    desc: &str,
    f: impl Fn(&mut Ctx<'_>, &[Value]) -> JResult<Value> + Send + Sync + 'static,
) -> NativeClass {
    class.method_with(name, desc, PUBLIC | SYNCHRONIZED, f)
}

/// Whether looking `key` up in `ht` runs no Java, so a method that only
/// does that may skip a free monitor: the key hashes in Rust, and every
/// key it may be compared with uses an `equals` in Rust. For `put`, a
/// rehash that may be due must be the table's own.
fn lookup_in_rust(ctx: &mut Ctx<'_>, ht: ObjRef, key: Value, puts: bool) -> JResult<bool> {
    let Some(key) = key.obj() else {
        return Ok(false);
    };
    let t = table(ctx, ht)?;
    let (own_equals, due) = (t.own_equals, t.count >= t.threshold);
    if own_equals != 0 || !keys::hashes_in_rust(&mut ctx.state, key) {
        return Ok(false);
    }
    Ok(!(puts && due && ctx.is_overridden(ht, HASHTABLE, "rehash", "()V")))
}

/// A public synchronized method that looks its key, `a[1]`, up: it skips
/// a free monitor when [`lookup_in_rust`] says the lookup runs no Java.
fn keyed(
    class: NativeClass,
    name: &str,
    desc: &str,
    puts: bool,
    f: impl Fn(&mut Ctx<'_>, &[Value]) -> JResult<Value> + Send + Sync + 'static,
) -> NativeClass {
    class.locking_method(name, desc, move |ctx, a| {
        let ht = this(a);
        let brief = lookup_in_rust(ctx, ht, a[1], puts)?;
        ctx.synchronized(ht, brief, |ctx| f(ctx, a))
    })
}

// The leaves of `get` and `put`: each does what the method's body does,
// without a native frame, when that runs no Java and skips the monitor,
// as the body's own brief rule has it: a key that hashes in Rust, no key
// in the table with an `equals` of its own, and a monitor no other thread
// holds or waits for. `put` also needs no rehash and no class to load.
// Anything else, `null` among it, goes to the body.

/// The table of `ht` and its buckets, for a leaf that looks `key` up:
/// `None` unless the lookup runs no Java and the monitor may be skipped.
fn lookup_in(on: &mut Leaf<'_>, ht: ObjRef, key: ObjRef) -> Option<(ObjRef, i32)> {
    if !on.may_skip_monitor(ht) {
        return None;
    }
    let t = on.state.heap.get(ht).payload::<Table>()?;
    if t.own_equals != 0 {
        return None;
    }
    let arr = t.buckets?;
    let hash = keys::hash_in_rust(on.state, key)?;
    Some((arr, hash))
}

/// What a leaf's lookup of a key found.
enum Lookup {
    /// The entry whose key equals the key.
    Found(ObjRef),
    Absent,
}

/// [`find`] in a leaf: the entry in buckets `arr` whose key equals `key`,
/// whose hash is `hash`; `None` when the comparison would run Java.
fn find_in(state: &mut VmState, arr: ObjRef, key: ObjRef, hash: i32) -> Option<Lookup> {
    let Body::Refs(buckets) = &state.heap.get(arr).body else {
        return None;
    };
    if buckets.is_empty() {
        return None;
    }
    let mut cur = buckets[bucket_of(hash, buckets.len())];
    while let Some(e) = cur {
        let d = state.heap.get(e).payload::<Entry>()?;
        let (same_hash, stored, next) = (d.hash == hash, d.key, d.next);
        if same_hash
            && let Some(stored) = stored
            && keys::equals_in_rust(state, stored, Some(key))?
        {
            return Some(Lookup::Found(e));
        }
        cur = next;
    }
    Some(Lookup::Absent)
}

/// `get(key)`.
fn get_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let (ht, key) = (a[0].obj()?, a[1].obj()?);
    let (arr, hash) = lookup_in(on, ht, key)?;
    let value = match find_in(on.state, arr, key, hash)? {
        Lookup::Found(e) => on.state.heap.get(e).payload::<Entry>()?.value,
        Lookup::Absent => None,
    };
    Some(value.map_or(Value::NULL, Value::from))
}

/// `put(key, value)`: a key the table has gets the new value; a new one
/// a new entry at the head of its bucket, when no rehash is due.
fn put_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let (ht, key, value) = (a[0].obj()?, a[1].obj()?, a[2].obj()?);
    let (arr, hash) = lookup_in(on, ht, key)?;
    if let Lookup::Found(e) = find_in(on.state, arr, key, hash)? {
        let d = on.state.heap.get_mut(e).payload_mut::<Entry>()?;
        let old = d.value.replace(value);
        return Some(old.map_or(Value::NULL, Value::from));
    }
    let t = on.state.heap.get(ht).payload::<Table>()?;
    if t.count >= t.threshold {
        return None;
    }
    let class = on.state.library.entry?;
    if on.state.classes.init.get(class.index()) != Some(&InitState::Done) {
        return None;
    }
    let Body::Refs(buckets) = &on.state.heap.get(arr).body else {
        return None;
    };
    let index = bucket_of(hash, buckets.len());
    let head = buckets[index];
    let own_equals = !keys::compares_in_rust(on.state, key);
    let entry = Entry {
        hash,
        key: Some(key),
        value: Some(value),
        next: head,
        own_equals,
    };
    let template = on.state.classes.get(class).template.clone();
    let obj = HeapObject::new(class, Body::Fields(template), Some(Box::new(entry)));
    if !on.has_room(obj.size()) {
        return None;
    }
    let e = on.state.heap.alloc(obj);
    if let Body::Refs(buckets) = &mut on.state.heap.get_mut(arr).body {
        buckets[index] = Some(e);
    }
    let t = on.state.heap.get_mut(ht).payload_mut::<Table>()?;
    t.count += 1;
    t.own_equals += u32::from(own_equals);
    Some(Value::NULL)
}

fn hashtable_class() -> NativeClass {
    let class = NativeClass::new(HASHTABLE)
        .payload::<Table>()
        .method("<init>", "()V", |ctx, a| init(ctx, this(a), 11))
        .method("<init>", "(I)V", |ctx, a| init(ctx, this(a), a[1].int()))
        .method_with("rehash", "()V", PROTECTED, |ctx, a| {
            rehash(ctx, this(a))?;
            Ok(Value::Void)
        });
    let class = brief(class, "size", "()I", |ctx, a| {
        Ok(Value::Int(table(ctx, this(a))?.count))
    });
    let class = brief(class, "isEmpty", "()Z", |ctx, a| {
        Ok(Value::from(table(ctx, this(a))?.count == 0))
    });
    let class = brief(class, "keys", "()Ljava/util/Enumeration;", |ctx, a| {
        enumerate(ctx, this(a), true)
    });
    let class = brief(class, "elements", "()Ljava/util/Enumeration;", |ctx, a| {
        enumerate(ctx, this(a), false)
    });
    let class = sync(class, "contains", "(Ljava/lang/Object;)Z", |ctx, a| {
        let wanted = ctx.non_null(a[1])?;
        for e in entries(ctx, this(a))? {
            let Some(v) = entry(ctx, e)?.value else {
                continue;
            };
            let v = ctx.root(v);
            if keys::equals(ctx, v, Some(wanted))? {
                return Ok(Value::from(true));
            }
        }
        Ok(Value::from(false))
    });
    let class = keyed(
        class,
        "containsKey",
        "(Ljava/lang/Object;)Z",
        false,
        |ctx, a| {
            let key = ctx.non_null(a[1])?;
            let hash = keys::hash_code(ctx, key)?;
            Ok(Value::from(find(ctx, this(a), key, hash)?.is_some()))
        },
    );
    let class = keyed(
        class,
        "get",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        false,
        |ctx, a| Ok(get(ctx, this(a), a[1])?.map_or(Value::NULL, Value::from)),
    )
    .leaf(get_leaf);
    let class = keyed(
        class,
        "put",
        "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
        true,
        |ctx, a| put(ctx, this(a), a[1], a[2]),
    )
    .leaf(put_leaf);
    let class = keyed(
        class,
        "remove",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        false,
        |ctx, a| remove(ctx, this(a), a[1]),
    );
    let class = brief(class, "clear", "()V", |ctx, a| {
        let (arr, _) = buckets(ctx, this(a))?;
        ctx.array_mut::<Option<ObjRef>>(arr)?.fill(None);
        let t = table(ctx, this(a))?;
        t.count = 0;
        t.own_equals = 0;
        Ok(Value::Void)
    });
    sync(class, "toString", "()Ljava/lang/String;", |ctx, a| {
        let ht = this(a);
        let mut text = String::from("{");
        for (i, e) in entries(ctx, ht)?.into_iter().enumerate() {
            if i > 0 {
                text.push_str(", ");
            }
            let d = entry(ctx, e)?;
            let (key, value) = (d.key, d.value);
            // The key's toString may remove the entry, so hold both.
            let (key, value) = (key.map(|k| ctx.root(k)), value.map(|v| ctx.root(v)));
            for (part, sep) in [(key, "="), (value, "")] {
                if part == Some(ht) {
                    text.push_str("(this Map)");
                } else {
                    text.push_str(&element_text(ctx, part)?);
                }
                text.push_str(sep);
            }
        }
        text.push('}');
        string_value(ctx, &text)
    })
}

pub(crate) fn classes() -> Vec<NativeClass> {
    vec![
        hashtable_class(),
        NativeClass::new(ENTRY).final_class().payload::<Entry>(),
        enumerator_class(),
    ]
}

#[cfg(test)]
mod tests {
    use super::{Table, get_leaf, put_leaf};
    use crate::ctx::Throw;
    use crate::monitor::Monitor;
    use crate::native::Leaf;
    use crate::thread::ThreadId;
    use crate::{MemorySource, Value, Vm, VmConfig};

    /// The leaves of `get` and `put` answer what the bodies would when no
    /// Java runs and the monitor may be skipped, and `None` otherwise: for
    /// `null`, a rehash, a key with its own `hashCode` or `equals` in the
    /// table or looked up, an entry class not loaded yet, a table no
    /// constructor ran on and a monitor another thread holds.
    #[test]
    fn the_leaves_answer_only_when_no_java_runs() {
        let source = std::sync::Arc::new(MemorySource::new());
        let vm = Vm::new(VmConfig::default(), source, Vec::new());
        vm.attach("test", |ctx| {
            let ht = ctx.construct(super::HASHTABLE, "()V", &[]).unwrap();
            let keys: Vec<Value> = (0..9)
                .map(|i| ctx.new_string(&format!("k{i}")).unwrap().into())
                .collect();
            let v = Value::from(ctx.new_string("v").unwrap());
            let put = |ctx: &mut crate::Ctx<'_>, k: Value, v: Value| {
                Leaf::run(ctx, put_leaf, &[ht.into(), k, v])
            };
            let get =
                |ctx: &mut crate::Ctx<'_>, k: Value| Leaf::run(ctx, get_leaf, &[ht.into(), k]);
            // The entry class loads at the body's first put.
            assert_eq!(put(ctx, keys[0], v), None);
            let desc = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";
            ctx.call_virtual(ht, "put", desc, &[keys[0], v]).unwrap();
            for &k in &keys[1..8] {
                assert_eq!(put(ctx, k, v), Some(Value::NULL));
            }
            assert_eq!(put(ctx, keys[1], keys[2]), Some(v));
            assert_eq!(get(ctx, keys[1]), Some(keys[2]));
            assert_eq!(get(ctx, keys[7]), Some(v));
            assert_eq!(get(ctx, keys[8]), Some(Value::NULL));
            // Eight entries reach the threshold of eleven buckets: a new key
            // is the body's, one the table has is not.
            assert_eq!(put(ctx, keys[8], v), None);
            assert_eq!(put(ctx, keys[3], v), Some(v));
            for args in [[keys[8], Value::NULL], [Value::NULL, v]] {
                assert_eq!(put(ctx, args[0], args[1]), None);
            }
            assert_eq!(get(ctx, Value::NULL), None);
            // A key with a hashCode of its own is the body's to look up, and
            // once one is in the table, every key is.
            let date = Value::from(ctx.construct("java/util/Date", "()V", &[]).unwrap());
            assert_eq!(get(ctx, date), None);
            ctx.call_virtual(ht, "put", desc, &[date, v]).unwrap();
            assert_eq!(get(ctx, keys[1]), None);
            ctx.payload_mut::<Table>(ht).unwrap().own_equals = 0;
            assert_eq!(get(ctx, keys[1]), Some(keys[2]));
            let held = Monitor {
                owner: Some(ThreadId(u32::MAX)),
                count: 1,
                ..Monitor::default()
            };
            ctx.state.monitors.insert(ht, held);
            assert_eq!(get(ctx, keys[1]), None);
            ctx.state.monitors.remove(&ht);
            let class = ctx.find_class(super::HASHTABLE).unwrap();
            let bare = ctx.new_object(class).unwrap();
            assert_eq!(Leaf::run(ctx, get_leaf, &[bare.into(), keys[1]]), None);
        });
    }

    /// Bytecode can make an object without running its constructor (no
    /// verifier stops it); the library then acts on defaults instead of
    /// stopping the virtual machine.
    #[test]
    fn objects_no_constructor_ran_on_still_work() {
        let source = std::sync::Arc::new(MemorySource::new());
        let vm = Vm::new(VmConfig::default(), source, Vec::new());
        let (got, more, next) = vm.attach("test", |ctx| {
            let class = ctx.find_class(super::HASHTABLE).unwrap();
            let ht = ctx.new_object(class).unwrap();
            let k = ctx.new_string("k").unwrap();
            let desc = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";
            ctx.call_virtual(ht, "put", desc, &[k.into(), k.into()])
                .unwrap();
            let get = "(Ljava/lang/Object;)Ljava/lang/Object;";
            let got = ctx.call_virtual(ht, "get", get, &[k.into()]).unwrap();
            let class = ctx.find_class("java/util/Vector$Elements").unwrap();
            let e = ctx.new_object(class).unwrap();
            let more = ctx.call_virtual(e, "hasMoreElements", "()Z", &[]).unwrap();
            let next = match ctx.call_virtual(e, "nextElement", "()Ljava/lang/Object;", &[]) {
                Err(Throw::Exception(x)) => ctx.describe_exception(x),
                other => format!("{other:?}"),
            };
            (got == Value::from(k), more, next)
        });
        assert!(got);
        assert_eq!(more, Value::from(false));
        assert_eq!(next, "java.util.NoSuchElementException: Vector Enumeration");
    }

    /// The table counts the keys with an `equals` of their own as they
    /// come and go, so lookups know when they may call one.
    #[test]
    fn keys_with_their_own_equals_are_counted() {
        let source = std::sync::Arc::new(MemorySource::new());
        let vm = Vm::new(VmConfig::default(), source, Vec::new());
        let counts = vm.attach("test", |ctx| {
            let ht = ctx.construct(super::HASHTABLE, "()V", &[]).unwrap();
            let put = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";
            let remove = "(Ljava/lang/Object;)Ljava/lang/Object;";
            // A Date has an equals of its own; a String's and an
            // Object's run in Rust.
            let date = ctx.construct("java/util/Date", "()V", &[]).unwrap();
            let text = ctx.new_string("key").unwrap();
            let object = ctx.construct("java/lang/Object", "()V", &[]).unwrap();
            let own =
                |ctx: &mut crate::Ctx<'_>| ctx.payload::<super::Table>(ht).unwrap().own_equals;
            let mut counts = Vec::new();
            for key in [date, text, object, date] {
                ctx.call_virtual(ht, "put", put, &[key.into(), text.into()])
                    .unwrap();
                counts.push(own(ctx));
            }
            for key in [text, date, date] {
                ctx.call_virtual(ht, "remove", remove, &[key.into()])
                    .unwrap();
                counts.push(own(ctx));
            }
            ctx.call_virtual(ht, "put", put, &[date.into(), text.into()])
                .unwrap();
            counts.push(own(ctx));
            ctx.call_virtual(ht, "clear", "()V", &[]).unwrap();
            counts.push(own(ctx));
            counts
        });
        assert_eq!(counts, [1, 1, 1, 1, 1, 0, 0, 1, 0]);
    }
}
