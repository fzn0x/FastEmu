//! `java.lang.StringBuffer` and `java.lang.StringBuilder`, one Rust
//! implementation for both. `javac` turns string concatenation into
//! `StringBuilder` calls (`StringBuffer` before Java 5).
//!
//! `append` has one body per type of its argument, chosen when the class
//! is built, and adds the text straight to the buffer: the digits of a
//! number from a buffer on the stack, the characters of a `String`, a
//! buffer or a `char[]` from where they live.

use std::ops::Range;

use super::float_fmt::{double_to_string, float_to_string};
use super::string::{self, JString};
use super::{check_range, this, throw};
use crate::ctx::{Ctx, JResult, Throw};
use crate::heap::{Body, HeapObject, Payload};
use crate::native::{Leaf, NativeClass};
use crate::value::{ObjRef, Value};
use crate::vm::VmState;

/// The contents of a string buffer.
pub(crate) struct StrBuf {
    pub(crate) chars: Vec<u16>,
    /// The capacity Java would report: 16 to start, growing to twice
    /// plus two (or the length needed, if more) when the text outgrows it.
    /// The heap counts the buffer at this capacity.
    capacity: usize,
}

impl StrBuf {
    /// The capacity after the text grows to `needed` characters.
    fn grown(&self, needed: usize) -> usize {
        if needed > self.capacity {
            self.capacity
                .saturating_mul(2)
                .saturating_add(2)
                .max(needed)
        } else {
            self.capacity
        }
    }

    fn ensure(&mut self, needed: usize) {
        self.capacity = self.grown(needed);
    }

    /// The bytes a buffer of `capacity` characters counts against the
    /// heap.
    fn bytes(capacity: usize) -> usize {
        24usize.saturating_add(capacity.saturating_mul(2))
    }
}

impl Default for StrBuf {
    fn default() -> Self {
        Self {
            chars: Vec::with_capacity(16),
            capacity: 16,
        }
    }
}

impl Payload for StrBuf {
    fn heap_bytes(&self) -> usize {
        Self::bytes(self.capacity)
    }
}

/// The buffer `a[0]`, for reading.
fn text<'a>(ctx: &'a Ctx<'_>, a: &[Value]) -> JResult<&'a StrBuf> {
    ctx.payload::<StrBuf>(this(a))
}

fn len(ctx: &Ctx<'_>, a: &[Value]) -> JResult<usize> {
    Ok(text(ctx, a)?.chars.len())
}

/// The buffer of `obj`, a `StringBuffer` or `StringBuilder`.
fn buffer<'a>(ctx: &'a mut Ctx<'_>, obj: ObjRef) -> &'a mut StrBuf {
    ctx.state
        .heap
        .get_mut(obj)
        .payload_mut::<StrBuf>()
        .expect("a string buffer has a StrBuf payload")
}

/// Checks, before the buffer of `obj` takes `grow` more characters, that
/// the heap can hold the capacity it will grow to; returns the capacity
/// it has now, for [`counted`].
fn make_room(ctx: &mut Ctx<'_>, obj: ObjRef, grow: usize) -> JResult<usize> {
    let sb = buffer(ctx, obj);
    let before = sb.capacity;
    let needed = sb.chars.len().saturating_add(grow);
    if needed > before {
        let capacity = sb.grown(needed);
        ctx.check_alloc(StrBuf::bytes(capacity))?;
    }
    Ok(before)
}

/// After the text of `obj` changed: the capacity it needs now, and the
/// heap told when that differs from `before`.
fn counted(ctx: &mut Ctx<'_>, obj: ObjRef, before: usize) {
    let sb = buffer(ctx, obj);
    sb.ensure(sb.chars.len());
    if sb.capacity != before {
        ctx.recount(obj);
    }
}

/// Changes the text of the buffer `a[0]` with `f`, which adds at most
/// `grow` characters, and counts the buffer's new size against the heap.
/// Every method that changes a buffer goes through here or through
/// [`make_room`] and [`counted`] as this does, so none can forget to
/// count.
///
/// When the text will outgrow the buffer's capacity, the new capacity is
/// checked against the heap before `f` makes the host grow the text, and
/// the heap is told once `f` is done. The capacity grows by doubling, so
/// a buffer is counted again only a few times as it fills.
fn edit<R>(
    ctx: &mut Ctx<'_>,
    a: &[Value],
    grow: usize,
    f: impl FnOnce(&mut Vec<u16>) -> R,
) -> JResult<R> {
    let obj = this(a);
    let before = make_room(ctx, obj, grow)?;
    let result = f(&mut buffer(ctx, obj).chars);
    counted(ctx, obj, before);
    Ok(result)
}

/// Adds `chars` to the buffer `a[0]`.
fn append_slice(ctx: &mut Ctx<'_>, a: &[Value], chars: &[u16]) -> JResult<Value> {
    edit(ctx, a, chars.len(), |text| text.extend_from_slice(chars))?;
    Ok(a[0])
}

/// The text of a `String` or a string buffer, where it lives.
fn text_in(obj: &HeapObject) -> Option<&[u16]> {
    if let Some(s) = obj.payload::<JString>() {
        return Some(&s.chars);
    }
    obj.payload::<StrBuf>().map(|b| &b.chars[..])
}

/// The characters of `obj` that `append` and `insert` copy without
/// calling Java: a `String`'s, a string buffer's, or a `char[]`'s when
/// `array` allows one.
fn chars_in(obj: &HeapObject, array: bool) -> Option<&[u16]> {
    match &obj.body {
        Body::Chars(chars) if array => Some(chars),
        _ => text_in(obj),
    }
}

/// Adds `range` of the characters of `src` (see [`chars_in`]) to the
/// buffer `obj`, copied straight from `src`.
fn append_from(
    ctx: &mut Ctx<'_>,
    obj: ObjRef,
    src: ObjRef,
    array: bool,
    range: Range<usize>,
) -> JResult<()> {
    let before = make_room(ctx, obj, range.len())?;
    if src == obj {
        buffer(ctx, obj).chars.extend_from_within(range);
    } else {
        let (to, from) = ctx.state.heap.pair_mut(obj, src);
        let from = chars_in(from, array).expect("the caller checked what src holds");
        to.payload_mut::<StrBuf>()
            .expect("a string buffer has a StrBuf payload")
            .chars
            .extend_from_slice(&from[range]);
    }
    counted(ctx, obj, before);
    Ok(())
}

/// How many characters `src` holds that [`append_from`] can copy, or
/// `None` when it holds none it can (another object, whose `toString`
/// gives its text).
fn copyable(ctx: &Ctx<'_>, src: ObjRef, array: bool) -> Option<usize> {
    chars_in(ctx.state.heap.get(src), array).map(<[u16]>::len)
}

const NULL: [u16; 4] = [b'n' as u16, b'u' as u16, b'l' as u16, b'l' as u16];
const TRUE: [u16; 4] = [b't' as u16, b'r' as u16, b'u' as u16, b'e' as u16];
const FALSE: [u16; 5] = [
    b'f' as u16,
    b'a' as u16,
    b'l' as u16,
    b's' as u16,
    b'e' as u16,
];

/// The decimal digits of `v`, as `Long.toString` writes them, at the end
/// of `digits`; returns where they start.
fn decimal(v: i64, digits: &mut [u16; 20]) -> usize {
    let mut n = v.unsigned_abs();
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = u16::from(b'0') + (n % 10) as u16;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if v < 0 {
        i -= 1;
        digits[i] = u16::from(b'-');
    }
    i
}

/// `append(String)`.
fn append_string(ctx: &mut Ctx<'_>, a: &[Value]) -> JResult<Value> {
    let Some(s) = a[1].obj() else {
        return append_slice(ctx, a, &NULL);
    };
    let n = ctx.string_utf16(s)?.len();
    append_from(ctx, this(a), s, false, 0..n)?;
    Ok(a[0])
}

/// `append(Object)`, and `append(StringBuffer)` and `append(CharSequence)`
/// with them: `"null"`, the text of a string or buffer, or the object's
/// `toString()`.
fn append_object(ctx: &mut Ctx<'_>, a: &[Value]) -> JResult<Value> {
    let Some(obj) = a[1].obj() else {
        return append_slice(ctx, a, &NULL);
    };
    if let Some(n) = copyable(ctx, obj, false) {
        append_from(ctx, this(a), obj, false, 0..n)?;
        return Ok(a[0]);
    }
    let s = ctx.call_virtual(obj, "toString", "()Ljava/lang/String;", &[])?;
    let Some(s) = s.obj() else {
        return append_slice(ctx, a, &NULL);
    };
    let n = ctx.string_utf16(s)?.len();
    append_from(ctx, this(a), s, false, 0..n)?;
    Ok(a[0])
}

/// `append(char[])`.
fn append_chars(ctx: &mut Ctx<'_>, a: &[Value]) -> JResult<Value> {
    let arr = ctx.non_null(a[1])?;
    let n = ctx.array_len(arr)?;
    append_from(ctx, this(a), arr, true, 0..n)?;
    Ok(a[0])
}

/// `append(int)` and `append(long)`.
fn append_decimal(ctx: &mut Ctx<'_>, a: &[Value], v: i64) -> JResult<Value> {
    let mut digits = [0; 20];
    let start = decimal(v, &mut digits);
    append_slice(ctx, a, &digits[start..])
}

/// `append(float)` and `append(double)`. A text's UTF-16 length is at
/// most its UTF-8 length, so that bounds what it adds.
fn append_text(ctx: &mut Ctx<'_>, a: &[Value], text: &str) -> JResult<Value> {
    edit(ctx, a, text.len(), |chars| {
        chars.extend(text.encode_utf16());
    })?;
    Ok(a[0])
}

/// Sets the capacity of the buffer `a[0]` to `capacity` characters, after
/// checking that the heap can hold it, and counts it.
fn set_capacity(ctx: &mut Ctx<'_>, a: &[Value], capacity: usize) -> JResult<()> {
    ctx.check_alloc(StrBuf::bytes(capacity))?;
    let obj = this(a);
    ctx.payload_mut::<StrBuf>(obj)?.capacity = capacity;
    ctx.recount(obj);
    Ok(())
}

/// The constructors that take text: the buffer starts holding `chars`
/// with 16 characters of room.
fn init_text(ctx: &mut Ctx<'_>, a: &[Value], chars: &[u16]) -> JResult<Value> {
    set_capacity(ctx, a, chars.len().saturating_add(16))?;
    edit(ctx, a, chars.len(), |text| text.extend_from_slice(chars))?;
    Ok(Value::Void)
}

/// `new StringBuffer(String)`: the buffer starts holding the string's
/// characters, copied straight from it, with 16 characters of room.
fn init_string(ctx: &mut Ctx<'_>, a: &[Value]) -> JResult<Value> {
    let s = ctx.non_null(a[1])?;
    let n = ctx.string_utf16(s)?.len();
    set_capacity(ctx, a, n.saturating_add(16))?;
    append_from(ctx, this(a), s, false, 0..n)?;
    Ok(Value::Void)
}

fn index_error(ctx: &mut Ctx<'_>, message: String) -> Throw {
    ctx.new_exception("java/lang/StringIndexOutOfBoundsException", Some(&message))
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// The text `insert(int, Object)` and the `CharSequence` methods add:
/// `"null"` or the object's `toString()`.
fn object_text(ctx: &mut Ctx<'_>, v: Value) -> JResult<Vec<u16>> {
    let Some(obj) = v.obj() else {
        return Ok(NULL.to_vec());
    };
    if let Some(text) = text_in(ctx.state.heap.get(obj)) {
        return Ok(text.to_vec());
    }
    let s = ctx.call_virtual(obj, "toString", "()Ljava/lang/String;", &[])?;
    match s.obj() {
        Some(s) => Ok(ctx.string_utf16(s)?.to_vec()),
        None => Ok(NULL.to_vec()),
    }
}

// The leaves of the methods games call most: each does what the
// method's body does, without a native frame, and answers `None`, having
// changed nothing, where the body would throw or call Java, or the heap
// would refuse the buffer's new capacity.

/// The buffer of `obj`, if it is a string buffer.
fn buffer_in(state: &VmState, obj: ObjRef) -> Option<&StrBuf> {
    state.heap.get(obj).payload::<StrBuf>()
}

fn buffer_in_mut(state: &mut VmState, obj: ObjRef) -> Option<&mut StrBuf> {
    state.heap.get_mut(obj).payload_mut::<StrBuf>()
}

/// [`make_room`] in a leaf: the capacity the buffer of `obj` has now, or
/// `None` when it is not a buffer or the heap would refuse the capacity
/// it grows to with `grow` more characters.
fn room_in(state: &mut VmState, obj: ObjRef, grow: usize) -> Option<usize> {
    let sb = buffer_in(state, obj)?;
    let before = sb.capacity;
    let needed = sb.chars.len().saturating_add(grow);
    if needed > before && state.heap.refuses(StrBuf::bytes(sb.grown(needed))) {
        return None;
    }
    Some(before)
}

/// [`counted`] in a leaf.
fn counted_in(state: &mut VmState, obj: ObjRef, before: usize) {
    let Some(sb) = buffer_in_mut(state, obj) else {
        return;
    };
    sb.ensure(sb.chars.len());
    if sb.capacity != before {
        state.heap.recount(obj);
    }
}

/// Adds `chars` to the buffer `obj` in a leaf, as [`append_slice`] does.
fn append_in(state: &mut VmState, obj: ObjRef, chars: &[u16]) -> Option<()> {
    let before = room_in(state, obj, chars.len())?;
    buffer_in_mut(state, obj)?.chars.extend_from_slice(chars);
    counted_in(state, obj, before);
    Some(())
}

/// `append(String)`: `"null"`, or the string's characters copied straight
/// from it.
fn append_string_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let sb = a[0].obj()?;
    let Some(s) = a[1].obj() else {
        append_in(on.state, sb, &NULL)?;
        return Some(a[0]);
    };
    let n = string::chars(on.state, s)?.len();
    if s == sb {
        return None;
    }
    let before = room_in(on.state, sb, n)?;
    let (to, from) = on.state.heap.pair_mut(sb, s);
    let from = from.payload::<JString>()?;
    to.payload_mut::<StrBuf>()?
        .chars
        .extend_from_slice(&from.chars);
    counted_in(on.state, sb, before);
    Some(a[0])
}

/// `append(char)`.
fn append_char_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    append_in(on.state, a[0].obj()?, &[a[1].char()])?;
    Some(a[0])
}

/// `append(int)`.
fn append_int_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let mut digits = [0; 20];
    let start = decimal(i64::from(a[1].int()), &mut digits);
    append_in(on.state, a[0].obj()?, &digits[start..])?;
    Some(a[0])
}

/// `length()`.
fn length_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let sb = buffer_in(on.state, a[0].obj()?)?;
    Some(Value::Int(sb.chars.len() as i32))
}

/// `charAt(int)`, for an index in the text.
fn char_at_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let sb = buffer_in(on.state, a[0].obj()?)?;
    let c = *sb.chars.get(usize::try_from(a[1].int()).ok()?)?;
    Some(Value::Int(i32::from(c)))
}

/// `toString()`: a new string of the text, when the heap lets it be made.
fn to_string_leaf(on: &mut Leaf<'_>, a: &[Value]) -> Option<Value> {
    let sb = buffer_in(on.state, a[0].obj()?)?;
    if !on.has_room(string::string_bytes(sb.chars.len())) {
        return None;
    }
    let chars = sb.chars.clone();
    Some(string::new_string(on.state, chars).into())
}

/// The type of the value argument of an `append` or `insert`, from its
/// descriptor.
#[derive(Clone, Copy)]
enum Arg {
    Boolean,
    Char,
    Int,
    Long,
    Float,
    Double,
    Chars,
    /// A `String`, `Object`, `StringBuffer` or `CharSequence`.
    Object,
}

/// The text of the value argument of an `insert`.
fn text_of(ctx: &mut Ctx<'_>, arg: Arg, v: Value) -> JResult<Vec<u16>> {
    Ok(match arg {
        Arg::Boolean => utf16(if v.boolean() { "true" } else { "false" }),
        Arg::Char => vec![v.char()],
        Arg::Int => utf16(&v.int().to_string()),
        Arg::Long => utf16(&v.long().to_string()),
        Arg::Float => utf16(&float_to_string(v.float())),
        Arg::Double => utf16(&double_to_string(v.double())),
        Arg::Chars => {
            let arr = ctx.non_null(v)?;
            ctx.array::<u16>(arr)?.to_vec()
        }
        Arg::Object => object_text(ctx, v)?,
    })
}

const VALUE_DESCS: [(&str, Arg); 11] = [
    ("Ljava/lang/String;", Arg::Object),
    ("Ljava/lang/Object;", Arg::Object),
    ("Ljava/lang/StringBuffer;", Arg::Object),
    ("Ljava/lang/CharSequence;", Arg::Object),
    ("Z", Arg::Boolean),
    ("C", Arg::Char),
    ("I", Arg::Int),
    ("J", Arg::Long),
    ("F", Arg::Float),
    ("D", Arg::Double),
    ("[C", Arg::Chars),
];

fn reverse(chars: &mut [u16]) {
    chars.reverse();
    // Surrogate pairs were reversed too; put each back in order.
    let mut i = 0;
    while i + 1 < chars.len() {
        if (0xDC00..0xE000).contains(&chars[i]) && (0xD800..0xDC00).contains(&chars[i + 1]) {
            chars.swap(i, i + 1);
            i += 2;
        } else {
            i += 1;
        }
    }
}

fn class(name: &str) -> NativeClass {
    let me = format!("L{name};");
    let mut class = NativeClass::new(name)
        .final_class()
        .implements("java/lang/CharSequence")
        .payload::<StrBuf>()
        // The payload is the empty buffer, so the constructor has nothing
        // to do and runs without a native frame.
        .empty_method("<init>", "()V")
        .method("<init>", "(I)V", |ctx, a| {
            let capacity = a[1].int();
            if capacity < 0 {
                return throw(
                    ctx,
                    "java/lang/NegativeArraySizeException",
                    &capacity.to_string(),
                );
            }
            set_capacity(ctx, a, capacity as usize)?;
            Ok(Value::Void)
        })
        .method("<init>", "(Ljava/lang/String;)V", init_string)
        .method("<init>", "(Ljava/lang/CharSequence;)V", |ctx, a| {
            ctx.non_null(a[1])?;
            let chars = object_text(ctx, a[1])?;
            init_text(ctx, a, &chars)
        })
        .method("length", "()I", |ctx, a| {
            Ok(Value::Int(len(ctx, a)? as i32))
        })
        .leaf(length_leaf)
        .method("capacity", "()I", |ctx, a| {
            Ok(Value::Int(text(ctx, a)?.capacity as i32))
        })
        .method("ensureCapacity", "(I)V", |ctx, a| {
            let want = a[1].int().max(0) as usize;
            let sb = text(ctx, a)?;
            let capacity = sb.grown(want);
            if capacity != sb.capacity {
                set_capacity(ctx, a, capacity)?;
            }
            Ok(Value::Void)
        })
        .method("toString", "()Ljava/lang/String;", |ctx, a| {
            let chars = text(ctx, a)?.chars.clone();
            Ok(ctx.new_string_utf16(chars)?.into())
        })
        .leaf(to_string_leaf)
        .method("charAt", "(I)C", |ctx, a| {
            let i = a[1].int();
            let c = text(ctx, a)?.chars.get(i as usize).copied();
            match c {
                Some(c) => Ok(Value::Int(i32::from(c))),
                None => {
                    let n = len(ctx, a)?;
                    Err(index_error(ctx, format!("index {i},length {n}")))
                }
            }
        })
        .leaf(char_at_leaf)
        .method("setCharAt", "(IC)V", |ctx, a| {
            let i = a[1].int();
            let c = a[2].char();
            let n = len(ctx, a)?;
            if i < 0 || i as usize >= n {
                return Err(index_error(ctx, format!("index {i},length {n}")));
            }
            edit(ctx, a, 0, |text| text[i as usize] = c)?;
            Ok(Value::Void)
        })
        .method("setLength", "(I)V", |ctx, a| {
            let n = a[1].int();
            if n < 0 {
                return Err(index_error(ctx, format!("String index out of range: {n}")));
            }
            let grow = (n as usize).saturating_sub(len(ctx, a)?);
            edit(ctx, a, grow, |text| text.resize(n as usize, 0))?;
            Ok(Value::Void)
        })
        .method("getChars", "(II[CI)V", |ctx, a| {
            let (begin, end) = (a[1].int(), a[2].int());
            let n = len(ctx, a)?;
            if begin < 0 || end > n as i32 || begin > end {
                return Err(index_error(
                    ctx,
                    format!("start {begin}, end {end}, length {n}"),
                ));
            }
            let part = text(ctx, a)?.chars[begin as usize..end as usize].to_vec();
            let dst = ctx.non_null(a[3])?;
            let dst_len = ctx.array_len(dst)?;
            let (at, k) = check_range(
                ctx,
                "java/lang/ArrayIndexOutOfBoundsException",
                a[4].int(),
                part.len() as i32,
                dst_len,
            )?;
            ctx.array_mut::<u16>(dst)?[at..at + k].copy_from_slice(&part);
            Ok(Value::Void)
        })
        .method("indexOf", "(Ljava/lang/String;)I", |ctx, a| {
            let s = ctx.non_null(a[1])?;
            Ok(Value::Int(super::string::index_of(
                &text(ctx, a)?.chars,
                ctx.string_utf16(s)?,
                0,
            )))
        })
        .method("indexOf", "(Ljava/lang/String;I)I", |ctx, a| {
            let s = ctx.non_null(a[1])?;
            Ok(Value::Int(super::string::index_of(
                &text(ctx, a)?.chars,
                ctx.string_utf16(s)?,
                a[2].int(),
            )))
        })
        .method("lastIndexOf", "(Ljava/lang/String;)I", |ctx, a| {
            let s = ctx.non_null(a[1])?;
            let b = &text(ctx, a)?.chars;
            Ok(Value::Int(super::string::last_index_of(
                b,
                ctx.string_utf16(s)?,
                b.len() as i32,
            )))
        })
        .method("substring", "(I)Ljava/lang/String;", |ctx, a| {
            let n = len(ctx, a)? as i32;
            substring(ctx, a, a[1].int(), n)
        })
        .method("substring", "(II)Ljava/lang/String;", |ctx, a| {
            substring(ctx, a, a[1].int(), a[2].int())
        })
        .method("subSequence", "(II)Ljava/lang/CharSequence;", |ctx, a| {
            substring(ctx, a, a[1].int(), a[2].int())
        })
        .method("reverse", &format!("(){me}"), |ctx, a| {
            edit(ctx, a, 0, |text| reverse(text))?;
            Ok(a[0])
        })
        .method("delete", &format!("(II){me}"), |ctx, a| {
            let n = len(ctx, a)?;
            let start = a[1].int();
            let end = a[2].int().min(n as i32);
            if start < 0 || start > end {
                return Err(index_error(
                    ctx,
                    format!("start {start}, end {end}, length {n}"),
                ));
            }
            edit(ctx, a, 0, |text| {
                text.drain(start as usize..end as usize);
            })?;
            Ok(a[0])
        })
        .method("deleteCharAt", &format!("(I){me}"), |ctx, a| {
            let i = a[1].int();
            let n = len(ctx, a)?;
            if i < 0 || i as usize >= n {
                return Err(index_error(ctx, format!("index {i},length {n}")));
            }
            edit(ctx, a, 0, |text| {
                text.remove(i as usize);
            })?;
            Ok(a[0])
        })
        .method(
            "replace",
            &format!("(IILjava/lang/String;){me}"),
            |ctx, a| {
                let s = ctx.non_null(a[3])?;
                let with = ctx.string_utf16(s)?.to_vec();
                let n = len(ctx, a)?;
                let start = a[1].int();
                let end = a[2].int().min(n as i32);
                if start < 0 || start as usize > n || start > end {
                    return Err(index_error(
                        ctx,
                        format!("start {start}, end {end}, length {n}"),
                    ));
                }
                edit(ctx, a, with.len(), |text| {
                    text.splice(start as usize..end as usize, with.iter().copied());
                })?;
                Ok(a[0])
            },
        )
        .method("append", &format!("([CII){me}"), |ctx, a| {
            let arr = ctx.non_null(a[1])?;
            let size = ctx.array_len(arr)?;
            let (off, n) = check_range(
                ctx,
                "java/lang/IndexOutOfBoundsException",
                a[2].int(),
                a[3].int(),
                size,
            )?;
            append_from(ctx, this(a), arr, true, off..off + n)?;
            Ok(a[0])
        })
        .method(
            "append",
            &format!("(Ljava/lang/CharSequence;II){me}"),
            |ctx, a| {
                let text = object_text(ctx, a[1])?;
                let (start, end) = (a[2].int(), a[3].int());
                if start < 0 || start > end || end as usize > text.len() {
                    let message = format!("start {start}, end {end}, length {}", text.len());
                    return throw(ctx, "java/lang/IndexOutOfBoundsException", &message);
                }
                let part = &text[start as usize..end as usize];
                edit(ctx, a, part.len(), |chars| chars.extend_from_slice(part))?;
                Ok(a[0])
            },
        )
        .method("insert", &format!("(I[CII){me}"), |ctx, a| {
            let arr = ctx.non_null(a[2])?;
            let size = ctx.array_len(arr)?;
            let (off, n) = check_range(
                ctx,
                "java/lang/StringIndexOutOfBoundsException",
                a[3].int(),
                a[4].int(),
                size,
            )?;
            let part = ctx.array::<u16>(arr)?[off..off + n].to_vec();
            insert_at(ctx, a, a[1].int(), part)
        });
    let append = |desc: &str| format!("({desc}){me}");
    class = class
        .method("append", &append("Ljava/lang/String;"), append_string)
        .leaf(append_string_leaf)
        .method("append", &append("Ljava/lang/Object;"), append_object)
        .method("append", &append("Ljava/lang/StringBuffer;"), append_object)
        .method("append", &append("Ljava/lang/CharSequence;"), append_object)
        .method("append", &append("[C"), append_chars)
        .method("append", &append("Z"), |ctx, a| {
            let text: &[u16] = if a[1].boolean() { &TRUE } else { &FALSE };
            append_slice(ctx, a, text)
        })
        .method("append", &append("C"), |ctx, a| {
            append_slice(ctx, a, &[a[1].char()])
        })
        .leaf(append_char_leaf)
        .method("append", &append("I"), |ctx, a| {
            append_decimal(ctx, a, i64::from(a[1].int()))
        })
        .leaf(append_int_leaf)
        .method("append", &append("J"), |ctx, a| {
            append_decimal(ctx, a, a[1].long())
        })
        .method("append", &append("F"), |ctx, a| {
            append_text(ctx, a, &float_to_string(a[1].float()))
        })
        .method("append", &append("D"), |ctx, a| {
            append_text(ctx, a, &double_to_string(a[1].double()))
        });
    for (desc, arg) in VALUE_DESCS {
        class = class.method("insert", &format!("(I{desc}){me}"), move |ctx, a| {
            let text = text_of(ctx, arg, a[2])?;
            insert_at(ctx, a, a[1].int(), text)
        });
    }
    class
}

fn insert_at(ctx: &mut Ctx<'_>, a: &[Value], at: i32, text: Vec<u16>) -> JResult<Value> {
    let n = len(ctx, a)?;
    if at < 0 || at as usize > n {
        return Err(index_error(ctx, format!("offset {at}, length {n}")));
    }
    let at = at as usize;
    edit(ctx, a, text.len(), |chars| {
        chars.splice(at..at, text);
    })?;
    Ok(a[0])
}

fn substring(ctx: &mut Ctx<'_>, a: &[Value], begin: i32, end: i32) -> JResult<Value> {
    let n = len(ctx, a)? as i32;
    if begin < 0 || end > n || begin > end {
        return Err(index_error(
            ctx,
            format!("start {begin}, end {end}, length {n}"),
        ));
    }
    let part = text(ctx, a)?.chars[begin as usize..end as usize].to_vec();
    Ok(ctx.new_string_utf16(part)?.into())
}

pub(crate) fn classes() -> Vec<NativeClass> {
    vec![
        class("java/lang/StringBuffer"),
        class("java/lang/StringBuilder"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::LeafFn;

    #[test]
    fn reverse_keeps_surrogate_pairs() {
        let mut s: Vec<u16> = "ab\u{1F600}c".encode_utf16().collect();
        reverse(&mut s);
        assert_eq!(String::from_utf16(&s).unwrap(), "c\u{1F600}ba");
    }

    #[test]
    fn sizes_past_the_heap_throw_out_of_memory_error() {
        let config = crate::VmConfig {
            heap_bytes: 1 << 20,
            ..crate::VmConfig::default()
        };
        let source = std::sync::Arc::new(crate::MemorySource::new());
        let vm = crate::Vm::new(config, source, Vec::new());
        let thrown = vm.attach("test", |ctx| {
            let mut thrown = Vec::new();
            for (name, size) in [("setLength", 50_000_000), ("ensureCapacity", i32::MAX)] {
                let sb = ctx.construct("java/lang/StringBuffer", "()V", &[]).unwrap();
                match ctx.call_virtual(sb, name, "(I)V", &[Value::Int(size)]) {
                    Err(Throw::Exception(e)) => thrown.push(ctx.describe_exception(e)),
                    other => thrown.push(format!("{name} returned {other:?}")),
                }
            }
            let sized = [Value::Int(i32::MAX)];
            match ctx.construct("java/lang/StringBuffer", "(I)V", &sized) {
                Err(Throw::Exception(e)) => thrown.push(ctx.describe_exception(e)),
                other => thrown.push(format!("<init> returned {other:?}")),
            }
            thrown
        });
        for t in thrown {
            assert!(t.starts_with("java.lang.OutOfMemoryError"), "{t}");
        }
    }

    /// A leaf's append whose text would grow the buffer past what the heap
    /// lets through answers `None` with the text and the heap's count as
    /// they were, for the body to throw; one that fits answers, and the
    /// leaves read the text it made.
    #[test]
    fn a_leaf_append_past_the_heap_answers_none_and_changes_nothing() {
        let config = crate::VmConfig {
            heap_bytes: 1 << 20,
            ..crate::VmConfig::default()
        };
        let source = std::sync::Arc::new(crate::MemorySource::new());
        let vm = crate::Vm::new(config, source, Vec::new());
        vm.attach("test", |ctx| {
            let n = 300_000;
            let text = ctx.new_string_utf16(vec![u16::from(b'a'); n]).unwrap();
            let sb = ctx.construct("java/lang/StringBuffer", "()V", &[]).unwrap();
            let fits = Leaf::run(ctx, append_string_leaf, &[sb.into(), text.into()]);
            assert_eq!(fits, Some(Value::from(sb)));
            let used = ctx.state.heap.used();
            // Each would grow the buffer to twice its 300000 characters,
            // past the whole heap.
            let past: [(LeafFn, Value); 4] = [
                (append_string_leaf, text.into()),
                (append_string_leaf, Value::NULL),
                (append_char_leaf, Value::Int(i32::from(b'x'))),
                (append_int_leaf, Value::Int(i32::MIN)),
            ];
            for (leaf, arg) in past {
                assert_eq!(Leaf::run(ctx, leaf, &[sb.into(), arg]), None);
                assert_eq!(ctx.state.heap.used(), used);
            }
            let args = [Value::from(sb)];
            assert_eq!(
                Leaf::run(ctx, length_leaf, &args),
                Some(Value::Int(300_000))
            );
            let at = |i: i32| [Value::from(sb), Value::Int(i)];
            let a = Some(Value::Int(i32::from(b'a')));
            assert_eq!(Leaf::run(ctx, char_at_leaf, &at(n as i32 - 1)), a);
            assert_eq!(Leaf::run(ctx, char_at_leaf, &at(n as i32)), None);
            assert_eq!(Leaf::run(ctx, char_at_leaf, &at(-1)), None);
            let s = Leaf::run(ctx, to_string_leaf, &args).and_then(Value::obj);
            let made = s.map(|s| ctx.string_utf16(s).unwrap().len());
            assert_eq!(made, Some(n));
        });
    }

    /// An append whose text would grow the buffer past what the heap
    /// allows throws `OutOfMemoryError` before the text grows, for a
    /// `String`, a `char[]`, the buffer itself and a number alike.
    #[test]
    fn an_append_past_the_heap_throws_before_the_text_grows() {
        let me = "Ljava/lang/StringBuffer;";
        for desc in ["Ljava/lang/String;", "[C", me, "I"] {
            let config = crate::VmConfig {
                heap_bytes: 1 << 20,
                ..crate::VmConfig::default()
            };
            let source = std::sync::Arc::new(crate::MemorySource::new());
            let vm = crate::Vm::new(config, source, Vec::new());
            let (outcome, len) = vm.attach("test", |ctx| {
                // 300000 characters take 600 KB: a buffer of them fits in
                // a 1 MiB heap, one grown to twice that does not.
                let n = 300_000;
                let text = ctx.new_string_utf16(vec![u16::from(b'a'); n]).unwrap();
                let sb = ctx.construct("java/lang/StringBuffer", "()V", &[]).unwrap();
                let append = format!("(Ljava/lang/String;){me}");
                ctx.call_virtual(sb, "append", &append, &[text.into()])
                    .unwrap();
                let arg = match desc {
                    "Ljava/lang/String;" => text.into(),
                    "[C" => ctx.new_array(crate::ArrayType::Char, 1).unwrap().into(),
                    "I" => Value::Int(i32::MIN),
                    _ => sb.into(),
                };
                let append = format!("({desc}){me}");
                let outcome = match ctx.call_virtual(sb, "append", &append, &[arg]) {
                    Err(Throw::Exception(e)) => ctx.describe_exception(e),
                    other => format!("{append} returned {other:?}"),
                };
                (outcome, ctx.call_virtual(sb, "length", "()I", &[]).unwrap())
            });
            assert!(
                outcome.starts_with("java.lang.OutOfMemoryError"),
                "{desc}: {outcome}"
            );
            assert_eq!(len, Value::Int(300_000), "{desc}");
        }
    }
}
