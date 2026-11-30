//! The CLDC 1.1 `java.util` classes, implemented in Rust: the
//! collections and their `Enumeration`, `Random`, `Date`, `TimeZone`
//! and `Calendar`, and MIDP's `Timer` and `TimerTask`.

mod calendar;
mod date;
mod hashtable;
mod keys;
mod random;
mod time;
pub(crate) mod timer;
mod timezone;
mod vector;

use crate::class::ClassId;
use crate::ctx::{Ctx, JResult};
use crate::lang::this;
use crate::native::NativeClass;
use crate::value::Value;

/// What the collections' natives would otherwise look up by name on
/// every call: each is found the first time a native needs it and kept
/// for the machine's life, since classes never unload.
#[derive(Default)]
pub(crate) struct Members {
    /// `Vector`'s protected fields.
    vector: Option<vector::Fields>,
    /// `Hashtable$Entry`.
    entry: Option<ClassId>,
    /// `Vector$Elements`, a vector's enumeration.
    elements: Option<ClassId>,
    /// `Hashtable$Enumerator`.
    enumerator: Option<ClassId>,
    /// What each class is as a key of a `Hashtable`.
    keys: keys::Classes,
}

/// A public synchronized method whose body neither waits nor calls Java:
/// it skips the monitor when no thread holds it or waits for it (see
/// [`Ctx::may_skip_monitor`]).
fn brief(
    class: NativeClass,
    name: &str,
    desc: &str,
    f: impl Fn(&mut Ctx<'_>, &[Value]) -> JResult<Value> + Send + Sync + 'static,
) -> NativeClass {
    class.locking_method(name, desc, move |ctx, a| {
        ctx.synchronized(this(a), true, |ctx| f(ctx, a))
    })
}

/// The library class `name`, kept in `slot` once found.
fn library_class(
    ctx: &mut Ctx<'_>,
    slot: fn(&mut Members) -> &mut Option<ClassId>,
    name: &str,
) -> JResult<ClassId> {
    if let Some(id) = *slot(&mut ctx.state.library) {
        return Ok(id);
    }
    let id = ctx.find_class(name)?;
    *slot(&mut ctx.state.library) = Some(id);
    Ok(id)
}

/// Every `java.util` class but the exceptions, which live with the other
/// throwables.
pub(crate) fn classes() -> Vec<NativeClass> {
    let mut all = vec![
        NativeClass::interface("java/util/Enumeration")
            .abstract_method("hasMoreElements", "()Z")
            .abstract_method("nextElement", "()Ljava/lang/Object;"),
    ];
    all.extend(vector::classes());
    all.extend(hashtable::classes());
    all.extend(random::classes());
    all.extend(date::classes());
    all.extend(timezone::classes());
    all.extend(calendar::classes());
    all.extend(timer::classes());
    all
}
