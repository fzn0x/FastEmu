# The virtual machine

The `fastemu-jvm` crate is the Java virtual machine every FastEmu instance
runs its game in: class file parsing, linking, the bytecode interpreter,
the heap and its collector, Java threads, and the CLDC 1.1 class library
(`java.lang`, `java.io`, `java.util`, with MIDP's `Timer`) implemented in
Rust. It runs real J2ME games: class versions 45.3
(javac 1.1) to 52 (Java 8), ProGuard-obfuscated, preverified or not, with
`jsr` and `ret`.

This page is for the people building on it, the MIDP crate first. It
describes the design, the threading and garbage collection rules native
code must follow, and how to define a Java class in Rust.

## Shape

```text
  host thread (UI, launcher)              Java threads (OS threads)
        |  Vm::new, attach, spawn,             |  hold the VM lock while they run,
        |  post, pause, resume, stop           |  give it up at safepoints and waits
        v                                      v
  +-------------------------- VmShared ------------------------------+
  |  Mutex<VmState> (the VM lock)   Condvar   stop and pause flags   |
  |  VmState:                                                        |
  |    ClassTable  classes, statics, init states, Class objects      |
  |    Heap        slab of objects addressed by handles              |
  |    threads     each thread's entry and its parked stack          |
  |    monitors    interned strings  weak refs  global roots         |
  |    posted tasks  extensions  system properties  output buffers   |
  |  MethodArena: every method by id, read without the lock          |
  +------------------------------------------------------------------+
        ^
        |  every native method gets a Ctx: the locked state plus the
        |  calling thread's own stack (frames, slots, native locals)
```

- **`Vm`**: a cheap, cloneable handle to one virtual machine. Each
  FastEmu instance has its own, so instances run in parallel on different
  cores and share nothing but the process's memory for compiled code and
  its compile thread.
- **`Ctx`**: a Java thread's view of its locked machine. Native methods
  receive `&mut Ctx` and do everything through it.
- **`NativeClass`**: a Java class defined in Rust. Bytecode classes and
  native classes share one class table, so a game class can extend
  `javax/microedition/lcdui/Canvas` (native) and override `paint`, and
  the native `Display` code reaches that override through ordinary
  virtual dispatch.
- **`ClassSource`**: where class files and resources come from. This
  crate has `DirSource` (a directory, as `javac -d` writes it) and
  `MemorySource` (tests); the MIDP crate provides the JAR source. A
  source answers `resource_within(path, max)`, which says `TooLarge`
  without building a resource over `max` bytes.

## Modules

| Module | What it holds |
| --- | --- |
| `classfile` | The class file parser and modified UTF-8. Public. |
| `descriptor` | Field and method descriptors. Public. |
| `class` | Runtime classes, fields and methods; the class table; linking (field layout, vtables, interface maps); the arena of every method by id. |
| `interp` | Decoding bytecode to instructions (typed loads and stores, fused sequences), lazy constant pool resolution, the interpreter loop. |
| `typecheck` | The type check that decides which methods may compile: stack maps in both formats, and the kinds of values. Public. |
| `heap`, `gc` | The object slab, payloads, the mark and sweep collector and its roots. |
| `thread`, `monitor`, `init` | Java threads, monitors and `wait`/`notify`, class initialization. |
| `ctx` | The `Ctx` API for natives. |
| `native` | `NativeClass`, the builder for classes defined in Rust. |
| `vm` | `Vm`, `VmConfig`, the shared state. |
| `limits` | `VmLimits`, the limits on what a game can make the VM use. |
| `jit` | The compiler of hot methods, with the `jit` feature: when a method is hot; `lower`, its translation to Cranelift IR; `code`, the executable memory the code of every machine of the process shares; `enter`, the call into compiled code and the helpers it calls back. `code` and `enter` hold the compiler's only `unsafe` code outside its tests. |
| `lang` | `java.lang` in Rust, and the helpers the other library modules share. |
| `io` | `java.io` in Rust. |
| `util` | `java.util` in Rust, with MIDP's `Timer` and `TimerTask`. |
| `charset` | The character encodings every conversion between bytes and text uses. |

## Using a virtual machine from the host

```rust
use std::sync::Arc;
use fastemu_jvm::{Vm, VmConfig};

let config = VmConfig {
    heap_bytes: profile.heap_bytes as usize,
    max_heap_bytes: Some(profile.max_heap_bytes as usize),
    properties: vec![
        ("microedition.platform".into(), profile.platform.clone()),
        ("microedition.encoding".into(), settings.encoding.clone()),
        ("microedition.locale".into(), settings.locale.clone()),
    ],
    log: Arc::new(move |line| log_queue.push(line)),
    diagnostics: Some(Arc::new(|d| eprintln!("{d}"))),
    allow_exit: false, // MIDP: System.exit throws SecurityException
    ..VmConfig::default()
};
let vm = Vm::new(config, Arc::new(jar_source), midp::classes(&profile));
vm.spawn("main", |ctx| {
    // load the MIDlet class, construct it, call startApp ...
    Ok(())
})?;
```

`VmConfig` fields:

- `heap_bytes`: what `Runtime.totalMemory()` reports and the limit past
  which allocation throws `OutOfMemoryError`. Objects are counted at
  about the size a phone's VM would give them.
- `max_heap_bytes` (`None`): the most the heap grows to. `None`, or a
  size at or below `heap_bytes`, keeps the heap at `heap_bytes`. The
  MIDP launcher passes the profile's `max_heap_bytes`, 128 MiB on every
  built-in phone (see [The heap and the collector](#the-heap-and-the-collector)).
- `max_frames` (4096): Java frames per thread before `StackOverflowError`.
  The slots the frames declare are limited as well (see
  [Limits](#limits)).
- `max_native_depth` (256): how many times native code may call back into
  Java on one thread, nested, before `StackOverflowError`. A native that
  calls another native (`Vector.toString` on a vector that holds a
  vector) counts as well as one that calls bytecode. Each level
  uses the OS thread's stack (about 40 KB in a debug build, a few KB in
  release), so this keeps a runaway recursion through natives from
  overflowing it.
- `thread_stack_bytes` (16 MiB): the OS stack of each Java thread.
- `properties`: system properties on top of `microedition.configuration`
  (`CLDC-1.1`), `microedition.encoding` (`UTF-8`), `microedition.platform`
  and `microedition.locale`. `microedition.encoding` is the charset of
  every conversion that names none (see the class library below); one
  FastEmu lacks means ISO-8859-1. No host property (`os.name`,
  `user.home` and the like) is set, so a game reads them as `null`.
- `log`: receives `System.out` and `System.err` line by line
  (`LogLevel::Out`, `LogLevel::Err`, uncaught exceptions included) and
  warnings (`LogLevel::Warn`, diagnostics among them). A line is at most
  `limits.max_log_line_bytes` (4096) bytes: `System.out` text without a
  line break comes out as lines of that size, and any other line is cut
  with a note of how many characters went. It is called with
  the VM lock held: push to a queue and return.
- `diagnostics`: receives each `Diagnostic` once per VM, the first
  `limits.max_reported` (256) different ones (see below).
- `allow_exit`: whether `System.exit` stops the VM (`Vm::exit_code` then
  holds the status) or throws `SecurityException`, as MIDP requires.
- `limits`: a `VmLimits`, the limits on what a game can make the VM use
  besides the heap (see [Limits](#limits)).
- `jit`: a `JitConfig`, whether and when the machine compiles hot methods
  to machine code (see [Compiled code](#compiled-code)). Its default
  follows the `FASTEMU_JIT` environment variable.

`Vm` methods:

| Method | What it does |
| --- | --- |
| `Vm::new(config, source, natives)` | Creates the machine. `natives` adds classes (a class named like a library class replaces it). |
| `spawn(name, body)` | Starts a Java thread whose body is a Rust closure. An exception it returns is printed as uncaught. |
| `run_main(class, args)` | Starts thread `main` running `static void main(String[])`, for tests and tools. |
| `attach(name, f)` | Runs `f` on the calling OS thread as a temporary Java thread, with the lock held. For setup and short work; the host stack is small, so it allows only 16 nested native-to-Java calls. |
| `post(task)` | Queues a task for a thread that drains posted tasks (MIDP's event thread). At most `limits.max_posted` wait; later ones are dropped. |
| `pause()`, `resume()` | Parks every thread at its next safepoint, and lets them go. The run time stands still meanwhile. |
| `stop()` | Every thread unwinds at its next safepoint or wait. `finally` blocks do not run. |
| `wait_finished(timeout)` | Waits until every Java thread has ended. |
| `clock()` | The machine's run time, a `VmClock` (see [Run time](#run-time)). |
| `activity()` | What the threads are doing now: an `Activity` with the live threads, those waiting for something to happen (a sleep, `Object.wait`, `Thread.join`, posted work, a pause, or a wait marked with `Ctx::wait_without_lock`), those waiting for a lock (a monitor, or a class another thread initializes), and the posted tasks. `is_idle()` holds when there are threads, every one waits, and no task is posted. For tools that tell a game waiting on a still screen from a stuck one. |
| `thread_count`, `exit_code`, `heap_stats`, `flush_output` | Status. |
| `jit_stats()` | What the compiler has done: a `JitStats` with the mode the machine runs in, the methods that became hot by their calls and by their loops, those compiled, refused and failed, the exits to the interpreter, the loops entered from it, the call sites that call compiled code directly, the bytes of code held and the time spent compiling. Takes no lock. |
| `downgrade()` | A `WeakVm`, which does not keep the machine alive. `WeakVm::upgrade` gives a `Vm` while anything holds the machine; `WeakVm::is_freed` says whether nothing does, without holding it. |

`Vm` methods take the VM lock, so they are for host threads only. Native
code already holds the lock; a native that called `Vm::post` or
`Vm::stop` would deadlock. Natives use `Ctx::post` and `Ctx::stop_vm`.
A thread that never reaches a safepoint holds the lock for ever, so the
methods a host thread uses to stop the machine wait for it only so long:
`stop`, `pause` and `resume` 100 ms, after which they wake the waiting
threads without the lock; `flush_output` 250 ms, then it skips the
flush; `spawn` and `post` one second, then `spawn` fails with
`ErrorKind::TimedOut` and `post` drops its task and logs a warning (it
drops it too, with a warning the first time, when `max_posted` tasks wait
already);
`activity` 100 ms, then it returns `None`;
`wait_finished` counts the wait for the lock into its timeout and
returns `false` when it runs out. `attach`, `thread_count`,
`exit_code` and `heap_stats` wait for as long as it takes.
`Vm::clock`, `Vm::is_stopping`, `Vm::is_paused`, `Vm::downgrade`,
`WeakVm::is_freed` and `Ctx::clock` take no lock. A host thread that must
not wait, such as an app's UI thread, should not call the ones that take
it: a Java thread keeps the lock until its next safepoint or wait, and
longer when its OS thread is not scheduled. MIDP's instances post the
app's input from a control thread of their own
(`docs/architecture/midp.md`).

The machine is freed when the last `Vm` handle and the last of its
threads let go of it, on the thread that lets go last. A host that holds
a `Vm` decides where that happens. `fastemu-midp`'s instance keeps only a
`WeakVm`, so a game that has ended gives its memory back once its
threads have ended, while its tile stays open. A thread that upgrades a
`WeakVm` holds the machine until it drops the `Vm` it got, and frees it
if every other holder let go meanwhile.

## Values and references

`Value` is one JVM value: `Int` (also `boolean`, `byte`, `char`,
`short`), `Long`, `Float`, `Double`, `Ref(Option<ObjRef>)` (`None` is
`null`), `RetAddr` (for `jsr`) and `Void` (no value: the second slot of a
`long` or `double`, or a `void` result).

`ObjRef` is a handle to an object: a 32-bit index into the heap's slab,
never a pointer. It is `Copy` and `Send`. It is valid only while the
object is reachable from a root; the collector does not move objects, so
a rooted handle never changes.

Both have a fixed layout, which compiled code reads and writes in place.
A `Value` is 16 bytes. Its first byte is the tag: `Void` 0, `Int` 1,
`Long` 2, `Float` 3, `Double` 4, `Ref` 5, `RetAddr` 6. An `int`, a
`float`, a reference or a return address is at byte 4, and a `long` or a
`double` at byte 8. An `ObjRef` is a `u32`, its slab index plus one, so
a `null` reference is 0.

Native methods receive their arguments one `Value` per parameter (a
`long` is one value, not two slots), `this` first for instance methods,
and return a `Value` (`Value::Void` for `void`). `Value::int()`,
`long()`, `float()`, `double()`, `obj()`, `boolean()` and `char()` read
them.

## Threads and the VM lock

Every Java thread is an OS thread. A VM has one mutex over its state (the
VM lock) and one wait queue, which works as a condition variable
(`src/wait`).

- A thread runs Java only while it holds the lock, so at most one thread
  of a VM runs at a time and natives never see another thread change the
  heap under them.
- The interpreter gives other threads a turn every 4096 backward
  branches or calls (a safepoint) with a fair handoff of the lock. An
  exception that a handler catches counts as 16 of them, so a loop of
  nothing but throws and handlers, which has no branch and no call,
  reaches a safepoint every 256 passes. The count is the thread's own:
  Java that a native calls counts on from where its caller was, so a
  native that calls a short loop again and again still reaches
  safepoints.
- Blocking operations wait on the wait queue, which releases the lock:
  `Thread.sleep`, `Object.wait`, `Thread.join`, a contended
  `monitorenter`, class initialization another thread is running,
  `Thread.start` and `new Timer()` at the thread limit while the threads
  of dropped or cancelled timers end, and natives that call
  `Ctx::wait_until`, `Ctx::sleep`, `Ctx::wait_posted`.
- Deadlines are precise to about a millisecond on every platform, so a
  game loop that sleeps 10 ms a frame gets its frame rate. Each waiting
  thread waits on a signal of its own. On Linux and Android it is a
  futex, whose timed wait takes the deadline as a time of the monotonic
  clock (`FUTEX_WAIT_BITSET`, as Rust's `std` waits), and the kernel says
  when it passed, so the wait reads no clock: a `Thread.sleep` that runs
  its time reads the clock once, to set its deadline. A condition
  variable's timed wait read it twice more, and on the Android emulator
  each read is a call into the kernel. On Windows the signal is an event
  and a high-resolution waitable timer, since condition variables there
  time out on the 15.6 ms system tick (a 10 ms sleep took 16 ms);
  elsewhere a mutex and condition variable, whose timeouts are already
  precise. Nothing spins, and a notify, an interrupt or a stop still
  wakes a waiter at once.
- `Ctx::without_lock(f)` runs `f` with the lock released, for slow work
  that does not touch the VM: file and network I/O, image decoding.
- `Ctx::wait_without_lock(f)` does the same for a wait on something
  outside the VM, such as the media thread's channel. `Vm::activity`
  counts a thread in it as waiting, and one in `without_lock` as running.
- Each thread's table entry says what it does: running, waiting for
  something to happen (every wait above, and a pause), or waiting for a
  lock (a contended `monitorenter`, taking a monitor back after
  `Object.wait`, or a class another thread initializes). Only a thread
  that waits changes it, with the lock held, so a thread that never
  waits always counts as running. `Vm::activity` reads it.
- A wake reaches only the threads it concerns. `Thread.sleep`,
  `Object.wait` and a pause wake for their deadline or for what is meant
  for their own thread: a `notify` that chose it, an interrupt. A
  contended `monitorenter`, and taking a monitor back after
  `Object.wait`, wake when that monitor is given up. The other waits
  (`Thread.join`, class initialization, natives in `Ctx::wait_until`
  and `Ctx::wait_posted`, a host thread in `Vm::wait_finished`) wake for
  any change: a task posted, a thread ended, a class initialized, or
  `Ctx::notify_waiters`. A stop, a pause and a resume wake every waiter.
  So a game thread that sleeps between frames is not woken by every
  repaint and key, and reads no clock until its time is up: on the
  Android emulator each read is a call into the kernel. Wakeups are still
  not precise: a woken thread checks its own condition again.

**The thread limit.** A game may have `max_threads` (64) Java threads
alive at once. The count includes the main thread, the event thread, the
lifecycle threads and `Timer` threads: every thread of the machine.
`Thread.start` and `new Timer()` throw `OutOfMemoryError` ("unable to
create a thread: too many threads (limit 64)") when the machine has that
many, and nothing is left behind: a `Thread` that was refused can start
again once there is room, and a refused `Timer` has no queue. The host
has 16 more. `Vm::spawn` and `Ctx::spawn_host_thread` refuse only when
the machine has `max_threads` plus 16 threads, so a game that has used up
its share cannot keep the app from starting the event thread, a lifecycle
thread or the media thread. A thread's stack holds at most 2 MiB (see
[Limits](#limits)), so 64 threads hold 128 MiB at worst, and the 80 the
host may reach hold 160 MiB. The OS name of a
thread is `java ` and Java's name without control characters, cut to 32
characters, since `std` panics on a NUL; the Java name stays as given.

**Timer threads.** A `Timer`'s thread lives until `cancel()`, or, as in
Java, until the game holds no reference to the timer and the timer has
no task left. The collection that finds the timer dropped wakes its
thread, which ends at its next turn without running Java. A repeating
task keeps the thread of its dropped timer until the task is cancelled.
When `Thread.start` or `new Timer()` finds the machine full while a
timer has no task left, it waits for the threads of the dropped and
cancelled timers to end. When none is ending yet, it first collects once
to find the timers the game dropped. It refuses only if no thread can
end. It never waits for a thread that runs the game's code, which could
wait for a monitor the caller holds: one that runs a task, or reports
what a task threw. During a pause it waits until the resume. No
collection runs when every timer thread has a task. So a game that makes
a `Timer` for each screen and drops it never runs out of threads. A game
that keeps its timers, or makes them faster than their tasks run, gets
the error once the machine has 64 threads: after about 62 timers, beside
the event thread and a lifecycle thread.

Monitors have an owner, a recursion count, threads waiting to enter and
a wait set. `wait`, `notify` and `notifyAll` without owning the monitor
throw `IllegalMonitorStateException`; `Thread.interrupt` wakes `sleep`,
`wait` and `join` with `InterruptedException`.

**Safepoints** are where a thread checks the stop and pause flags, lets
other threads in, and runs a requested collection: backward branches and
calls (every 4096), exceptions caught by a handler (every 256),
allocation, the return of every native call, waits, and
`Ctx::yield_now`. A stopping VM makes each thread return
`Err(Throw::Stop)` from its next safepoint or wait; that unwinds every
frame without running handlers. A paused VM parks threads at safepoints;
waits and sleeps that end while it is paused park too.

Every call from native code into Java (`Ctx::call_virtual`,
`call_static`, `construct`) checks the stop flag first and returns
`Err(Throw::Stop)` when it is set, so a native that loops around such
calls, as `InputStream.skip` does around `read`, ends when the VM stops
even if the Java methods it calls hold no backward branch. A native that
never calls back into Java holds the lock until it returns, and a loop of
natives that calls Java and never lets go of the lock starves the VM's
other threads until it ends; natives that loop for long must check
`Ctx::is_stopping` themselves.

## The heap and the collector

The heap is a slab of objects addressed by handles. An object has its
class, its body (instance fields, one `Value` each, or an array's
elements: `boolean` and `byte` as `i8`, `char` as `u16`, `short`, `int`,
`long`, `float`, `double`, or references) and an optional **payload**: a
Rust value attached to the object for classes implemented in Rust (a
string's characters, a buffer's contents, a thread's state, later an
image's pixels).

**Views for compiled code.** Compiled code cannot rely on how Rust lays
out an object's body, so beside the slab the heap keeps a table of views,
16 bytes for each slot: the address of the body, its length in fields or
elements, the kind of body and the class. The kinds are fields, each
array type with `boolean[]` apart from `byte[]`, and a free slot.
Compiled code finds an object's view by its handle and checks three
things before it reads or writes the body: the handle is inside the
table, the kind is the one the instruction needs, and the index is below
the length. A free slot fails every check. So a wrong handle gives a
wrong value inside the same game, never a read or write outside its
objects. The heap sets a slot's view when it places an object there,
clears it when a collection frees the object, and cuts the table with
the slab. A body never moves or changes size once it is placed. Debug
builds compare every live object with its view at each collection. A
machine that compiles nothing keeps no views: one with `FASTEMU_JIT=0`,
one whose system refused compiling, and every machine of a build
without the `jit` feature.

The collector is a precise, non-moving mark and sweep. Its roots:

- every thread's frames: the locals and operand stacks of each frame,
  and the monitor a synchronized frame holds;
- every thread's **native locals**: each reference created or returned
  while a native frame is active, dropped when that native returns;
- static fields, interned strings and `Class` objects;
- global roots (`GlobalRef`), thread objects, and objects whose monitor
  is owned or waited on.

Payloads report the references they hold through `Payload::trace`.
`WeakReference` referents are not roots; a collection clears the ones
that died. Each `Timer`'s queue holds its timer the same way, in the same
table. The timer's thread keeps the queue and its tasks alive, not the
timer. So the collection that finds a timer dropped marks its queue and
wakes the thread (see [Threads and the VM lock](#threads-and-the-vm-lock)).

**Allocation never collects.** It counts the object against the limit
and asks for a collection when the heap fills up; the collection runs at
the next safepoint, where every reference the thread holds is in a root.
The interpreter's allocation instructions are safepoints: they collect
first when the heap is full and throw `OutOfMemoryError` if it still has
no room. `multianewarray` asks for the arrays of every level at once:
the outer array and each array below it, at the length and element size
of its level, so `new byte[1000000][0]` is refused on a small heap before
it builds the first of a million arrays. `System.gc()` and `Ctx::gc()`
collect at once.

**The heap may grow.** With `max_heap_bytes` set, the heap starts at
`heap_bytes` and doubles, up to the maximum, when a collection leaves its
live data filling more than three quarters of it, or when an allocation
still has no room after the collection. It never shrinks. A game first
sees the phone's size in `Runtime.totalMemory()`, then each size the heap
grew to: from a power of two of MiB, every size is one, as the memory
checks of some games expect ([08-system-properties.md](../compat/notes/08-system-properties.md)).
`Runtime.maxMemory()`, which CLDC lacks, reports the maximum. Some games
keep what they load and never read `freeMemory()`: an online game that
keeps every picture its server sends ran out of a fixed 8 MiB heap
([#166](https://github.com/fzn0x/FastEmu/issues/166)). A collection's
work follows the objects, not the heap's size, so a heap that grew
collects no slower; it collects less often.

**Natives follow a deferred rule**, because a native may hold references
the collector cannot see, so it cannot collect in the middle:

1. *Counted at once.* What a native makes counts as it is made: a string
   counts its characters however it is made, `Ctx::set_payload` counts
   the change in the object's size, and `Ctx::recount(obj)` counts a
   payload that changed size afterwards (a buffer that grew, a stack trace
   that was stored, a thread's name). Every heap object remembers the
   size it was counted at, so `recount` adds only the difference. Call it
   where the size changes, not on every call: `StringBuffer` calls it once
   per doubling. A payload that changes size and skips it is counted only
   at the next collection, and a loop that allocates nothing else never
   reaches one.
2. *Big requests are refused first.* `Ctx::check_alloc(bytes)` throws
   `OutOfMemoryError` when `bytes` is more than the whole heap, or when
   it and what the heap counts now come to more than twice the heap. For
   a heap that grows, the heap here is the most it grows to, since the
   collection after the native may grow it to hold the object.
   `new_array`, `new_object_array`, `new_byte_array`, `new_string` and
   `new_string_utf16` call it. A native that builds a big host buffer
   (`String.concat`, a growing `StringBuffer`) calls it before it builds
   the buffer. A native that reads a resource of the game's JAR calls
   `Ctx::read_resource`, which asks the source to stop at what
   `check_alloc` would let through, so a resource that expands a
   thousand times is never built whole; it throws `OutOfMemoryError` for
   one over that. The bound is twice the heap, not the heap, because the
   count includes garbage that waits for a collection and a native cannot
   collect.
3. *Judged after the native returns.* The invoke instruction collects
   when the heap asked for it, and if the live data still does not fit in
   the limit it throws `OutOfMemoryError` (message `Java heap space`)
   into the thread whose native grew the count, as on a phone. A native
   grew it when the heap counts more as it returns than it did when the
   interpreter called it, not counting what other threads added while
   this one gave up the lock. So a native that allocated nothing gets no
   error, even while another thread's data keeps the heap over its limit.
   What a native allocated before it called other natives from Rust
   still counts as its own. An exception that a native throws, or the
   interpreter makes (a bad index, a null receiver, a number that does
   not parse), skips that return, so the interpreter judges the heap the
   same way as it throws one and throws `OutOfMemoryError` in its place.
   Without that, a game could keep such exceptions and their stack
   traces in an array it made first, and nothing would check the heap.

A game that fills memory through natives alone (`s = s.concat(s)`,
appending to a `StringBuffer`, keeping exceptions, resource streams or
`toCharArray` results) therefore gets `OutOfMemoryError` after at most a
few times the heap limit, and the host never holds much more than that.
`Throwable` keeps at most 256 stack frames (16 bytes each) and a
`Thread` name is cut to 255 characters, so neither is a way around the
count. The `OutOfMemoryError` itself is made without a check, so it can
always be thrown.

The count follows a phone, not the host. An object counts 8 bytes and 4 or
8 for each field, while the host gives it a slab entry of 48 bytes, the
view of 16 bytes above and 16 bytes a field. So a game made of very many
tiny objects holds several times its heap in real memory: about eight
times for objects with no fields, and about 15 times in a test with many
small timer tasks. `HeapStats::view_bytes` reports what the views take.
A monitor entry for each locked object and a second copy of each
interned string also live outside the count. The heap lives as long as
the machine, which is freed when the last `Vm` handle and the last of its
threads let go of it: a game that has ended gives its memory back once its
threads have ended, while its tile stays open (see [Using a virtual machine
from the host](#using-a-virtual-machine-from-the-host)).

### Limits

`VmConfig::limits` is a `VmLimits`: one struct for every limit on what a
game can make the VM use besides the heap. It is a plain public struct
with a `Default`, so a test lowers one with `VmLimits { max_threads: 8,
..VmLimits::default() }`. Each limit has its own change that enforces it;
the fields are only read while the VM runs.

| Field | Default | What it limits | Enforced by |
| --- | --- | --- | --- |
| `max_threads` | 64 | Java threads alive at once | #36 |
| `max_stack_slots` | 131072 | slots in one thread's stack | #28 |
| `max_class_bytes` | 128 MiB | class data of one machine | #35 |
| `max_log_line_bytes` | 4096 | bytes of one log line | #30 |
| `max_reported` | 256 | different diagnostics reported | #30 |
| `max_posted` | 10000 | posted tasks not yet run | #30 |
| `max_code_bytes` | 8 MiB | machine code and its tables compiled from one game | #114 |

[SECURITY.md](../../SECURITY.md#limits-a-game-cannot-pass) lists these
with every other limit a game meets, and the
[known limits](../../SECURITY.md#known-limits) that remain.

`max_stack_slots` limits how far a thread's stack reaches. A frame starts
at its arguments, which sit on top of its caller's operand stack, and
reserves the `max_locals` and `max_stack` that the class file declares,
and 2 more, whether the method uses them or not. Each slot is 16 bytes
and a thread keeps what it grew to until it ends, so the default of
131072 slots is at most 2 MiB a thread. That is 4096 frames that add 32
slots each, where the largest method in the test corpus declares about a
hundred in all. A call that would pass the limit throws
`StackOverflowError`, which a game can catch, whether the caller is
bytecode or a native that calls into Java. A frame that declares 65535
locals and 65535 stack slots needs 131072 slots, the whole limit, so it
fits only when nothing is below it on the thread's stack. The stack
doubles as it grows, cut at the limit, and reserves its buffer at exactly
that length. A buffer left to double on its own reached 4 MiB when a
frame took all slots but one and the next call took the last. While the
stack grows, it holds the old buffer and the new one for as long as the
copy takes.

A game chooses the text of its output, its log lines and the names it asks
for, and none of that is on the Java heap, so these three bound what the
host keeps for it:

- **Output lines.** `System.out` and `System.err` keep the text since the
  last line break in a buffer of at most `max_log_line_bytes`. When it
  is full the buffer goes to the log as a line and starts again, so a
  game that prints without a line break in a loop makes 4 KiB lines and
  never a large buffer. A cut inside a multi byte character garbles that
  one boundary. `flush_output` and the end of a thread still send what is
  left.
- **Log lines.** `cut_log_text` cuts every line the machine writes to
  the log sink at a character boundary and ends it with ` ... (N more
  characters)`. The cut line fits the limit, so a host that cuts again
  (MIDP's `HostLink` does) changes nothing. It is public, for hosts that
  add lines of their own.
- **Diagnostics.** The names in a `Diagnostic` are cut to 255 characters.
  After `max_reported` different ones the machine reports no more, and
  logs once that it stops; the game still gets its errors. One that is
  reported already is not new.
- **Posted tasks.** `Vm::post` and `Ctx::post` drop a task when
  `max_posted` wait, and log one warning the first time. A native that
  keeps a queue of its own reads the limit with `Ctx::limits`: MIDP's
  `callSerially` throws `OutOfMemoryError` at the same number.

### Payloads and the heap

Every payload that owns data a game can make large either counts it
(`Payload::heap_bytes` and `Ctx::recount`, or `Ctx::check_alloc` before
building it) or is bounded by a named limit in another change. Payloads
that hold only references, flags and numbers are fixed in size and need
neither. A change that adds a payload adds a row.

| Payload | Owns | Counted or bounded by |
| --- | --- | --- |
| `JString` | the characters | `heap_bytes`, counted when the string is made; `new_string*` and `String.concat` check first |
| `StrBuf` (`StringBuffer`, `StringBuilder`) | the text | `heap_bytes` at the capacity; `edit` checks and recounts when the capacity changes |
| `ThrowableData` | the stack trace | `heap_bytes` (16 bytes a frame, at most 256); recounted when stored |
| `ThreadData` | the name | `heap_bytes`; name cut to 255 characters; recounted when set |
| `Table`, `Entry`, `Cursor`, `Elements` | references into heap arrays | fixed; the arrays are heap objects |
| `Queue`, `TimerData`, `Task` (`Timer`) | one slot per scheduled `TimerTask` | bounded by the task objects, which can be scheduled only once |
| `ReaderState`, `WriterState`, `PrintState` | decoder state, a pending character | fixed |
| `Mirror`, `Instant`, `Seed`, `Zone`, calendar `State` | numbers and short ids | fixed |
| `ImageData`, the buffer of `DisplayableData`, the surface of a `CustomItem`, `LayerData` (tiled layers, sprites) | pixels, tile grids, animated tiles, frame sequences | `check_alloc` before building and `recount` on change (#32); a displayable buffer and an item surface are made on the event thread, so they are counted and not refused |
| `StreamBytes` (`Image.createImage(InputStream)`, and `Manager.createPlayer` for a stream it reads through `read`: an `InputStream` or the first `SourceStream` of a `DataSource`) | the bytes read from a game's stream | `heap_bytes` at the room of the vector; `check_alloc` before it grows and `recount` after; held by a plain `java/lang/Object` that the native roots until it returns |
| screen state of `DisplayableData` (`ListState`, `TextBoxState`), `ItemData` (`ChoiceGroup`, `TextField`) | the elements of a choice and the text of an editor | `heap_bytes` at the room of the vector (16 bytes an element, 2 a unit of text); recounted when elements or text change, and a vector that lost items gives room back; a constructor or edit that makes a text longer calls `check_alloc` first |
| `PlayerData` | the sound bytes kept until `realize` | `heap_bytes`; recounted when `realize` or `close` drops them; `check_alloc` before the copy; a stream read through `read` grows in a `StreamBytes` first |
| `PlayerData`, `SoundData`, `Clip` (decoded audio in the engine) | decoded samples, MP3 files, MIDI events | not on the heap: the instance's sound group allows 32 MiB and 128 players, 16 MiB for one sound ([audio.md](audio.md)) |
| `HttpPayload`, `SocketPayload`, `ServerPayload`, `UdpPayload`, `InputPayload`, `OutputPayload` | sockets, a request body, request headers, a connection name | not on the heap: 4 MiB of body a connection and 8 MiB a game, 64 headers and 16 KiB of them, 8 KiB of name, and 64 connections, 8 server sockets and 16 datagram sockets a game ([connections.md](connections.md)) |
| `StoreHandle`, `EnumState` | listeners and the ids of an enumeration | `heap_bytes`; the contents of a record store are not on the heap and are bounded by the suite's quota of 1 MiB in at most 64 stores, and the disk writes by a budget ([rms.md](rms.md)) |
| `GraphicData` (Siemens sprites and backgrounds) | frames and tiles | `heap_bytes`; the constructors call `check_alloc` before cutting the pictures and recount |
| `UiImage`, `ExtendedData`, `LayerData` (Siemens) | pictures, tile grids and sprite sequences | bitmaps, copies, tile layers and sprite sequences: `check_alloc` before building, `recount` on change (#32) |
| `Composer`, `MelodyData` (Siemens) | notes and MIDI bytes | `heap_bytes`; a `Composer` counts the room of its notes and is recounted when notes are added, set or reset |
| `ManagerData` (`LayerManager`), `Manager` (Siemens layers) | a list of layer references | bounded: a layer is in the list once |
| `Manager` (Siemens graphic objects) | a list of object references | `heap_bytes` at the room of the list, recounted on each change; `addObject` keeps an object once, `insertObject` may repeat one and counts it |
| `CommandData`, `FontData`, `GraphicsData`, `AlertTypeData`, `TickerData`, `ControlData`, `Message`, `InfoPayload`, `ConnectionPayload` | references, flags, numbers; `GraphicsData` shares the surface of its target | fixed |

## Rules for native code

These keep the collector precise and the threads safe. The borrow checker
enforces some of them; the rest are on the native's author.

1. **References the `Ctx` hands out are rooted until the native returns.**
   Arguments are rooted (they stay on the caller's operand stack), and
   every `ObjRef` a `Ctx` method creates or returns (`new_string`,
   `new_object`, `construct`, `get_field`, `get_static`, `call_*`
   results, exceptions from calls, `current_thread`, `global`) is added
   to the thread's native locals.
2. **References read from array slices are not rooted.** `ctx.array::<
   Option<ObjRef>>(arr)` gives raw handles; pass any you keep across a
   call that can collect to `ctx.root(obj)`.
3. **A native that calls Java or waits must not hold unrooted references
   across the call.** A collection can run inside `call_virtual`,
   `call_static`, `call_special`, `construct`, `initialize`,
   `wait_until`, `sleep`, `wait_posted`, `without_lock`,
   `wait_without_lock`, `monitor_enter`,
   `monitor_wait`, `yield_now`, `run_posted` and `gc`, on this thread or,
   while the lock is released, on another one. Rooted references survive
   (objects never move); unrooted ones may name freed or reused slots.
4. **Never keep an `ObjRef` beyond the native call** in Rust state: not in
   a `static`, a closure, an extension, a host structure, a thread body or
   a posted task. Keep a `GlobalRef` (`ctx.new_global(obj)`), which is
   `Send` and `Sync` and frees its root when dropped (the next
   `new_global` uses its slot, no collection needed), or store the
   reference in a Java field or in a payload that traces it.
5. **Payloads trace what they hold.** A payload with `ObjRef`s implements
   `Payload::trace` and marks each one; otherwise the collector frees the
   objects.
6. **Long Rust loops bound their locals.** A thread body that loops
   forever (an event loop) wraps each iteration in
   `ctx.local_frame(|ctx| ...)`, which drops the locals made inside it.
   `run_posted` does this for each task.
7. **Do not block while holding the lock.** Wait with `ctx.wait_until`,
   `ctx.sleep` or `ctx.wait_posted`; do slow work in `ctx.without_lock`,
   and wait for something outside the VM in `ctx.wait_without_lock`.
   A native that blocks the OS thread freezes every Java thread of its VM.
8. **Pass `Throw::Stop` on.** Use `?` on every `Ctx` call that returns a
   `JResult`; a long native loop checks `ctx.is_stopping()` and returns
   `Err(Throw::Stop)`.
9. **Use `Ctx`, not `Vm`, from natives** (`Ctx::post`, `Ctx::stop_vm`);
   `Vm` methods take the lock the native holds. State the VM owns (an
   extension, a native's closure, a payload) must not hold a `Vm` either:
   that is a cycle that keeps the machine alive after it stops. Hold a
   `WeakVm` (`vm.downgrade()`) and `upgrade()` it when needed.
10. **A panic is a bug.** It ends the thread, logs an internal error and
    stops the VM. Report Java-visible failures as exceptions instead:
    `return ctx.throw("java/lang/IllegalArgumentException", "why")`.
11. **Count what a game can make large.** A payload that holds data a
    game sizes reports it in `heap_bytes`, calls `ctx.recount(obj)` when
    it changes size, and calls `ctx.check_alloc(bytes)` before it builds a
    big host buffer. A native that makes the host hold memory the heap
    does not count lets a loop of such calls use up the machine.

## Defining a class in Rust

A `NativeClass` describes a class as a class file would. Register it by
passing it to `Vm::new`; it links on first use like any class.

```rust
use fastemu_jvm::{NativeClass, Payload, Value};

/// What a Rust-backed Image keeps beside its Java fields.
#[derive(Default)]
struct ImageData {
    width: i32,
    height: i32,
    pixels: Vec<u32>,
}

impl Payload for ImageData {
    fn heap_bytes(&self) -> usize {
        self.pixels.len() * 4
    }
}

fn image_class() -> NativeClass {
    NativeClass::new("javax/microedition/lcdui/Image")
        .payload::<ImageData>()                       // every instance gets one
        .static_method(
            "createImage",
            "(II)Ljavax/microedition/lcdui/Image;",
            |ctx, args| {
                let (w, h) = (args[0].int(), args[1].int());
                if w <= 0 || h <= 0 {
                    return ctx.throw("java/lang/IllegalArgumentException", "size");
                }
                let class = ctx.find_class("javax/microedition/lcdui/Image")?;
                let image = ctx.new_object(class)?;    // rooted until we return
                let data = ctx.payload_mut::<ImageData>(image)?;
                data.width = w;
                data.height = h;
                data.pixels = vec![0xFFFF_FFFF; (w * h) as usize];
                Ok(image.into())
            },
        )
        .method("getWidth", "()I", |ctx, args| {
            let this = ctx.non_null(args[0])?;
            Ok(Value::Int(ctx.payload::<ImageData>(this)?.width))
        })
}
```

The builder:

| Call | Adds |
| --- | --- |
| `NativeClass::new(name)` | A public class extending `java/lang/Object`. Names are internal (`a/b/C`). |
| `NativeClass::interface(name)` | A public interface. |
| `.extends(super)`, `.implements(iface)` | The superclass, an interface. |
| `.abstract_class()`, `.final_class()`, `.access(flags)` | Class flags (`classfile::access`). |
| `.field(name, desc)`, `.field_with(name, desc, access)` | An instance field (public by default). |
| `.static_field(name, desc)` | A public static field. |
| `.constant(name, desc, value)`, `.string_constant(name, text)` | A `public static final` with a constant value. |
| `.method(name, desc, f)`, `.static_method(...)`, `.method_with(name, desc, access, f)` | A method implemented by `f`. Add `access::SYNCHRONIZED` to hold the monitor of `this` (or the class) around it. |
| `.abstract_method(name, desc)`, `.abstract_method_with(name, desc, access)` | An abstract method for subclasses to implement: public, or with the given flags, such as `PROTECTED`. |
| `.static_init(f)` | The static initializer, run once on first active use. |
| `.payload::<T>()`, `.payload_with(f)` | A payload for every new instance of the class and its subclasses. |

Constructors are methods named `<init>` with a `V` return. A Java
subclass's constructor calls the native one through `invokespecial`, so
define every constructor the game may call (MIDP's `Canvas()` and friends).
`new` in bytecode allocates the object (fields at their defaults, payload
from the factory) before the constructor runs.

### Game classes extending native ones

Bytecode can extend a native class and override its methods. Native code
reaches the override through virtual dispatch:

```rust
NativeClass::new("javax/microedition/lcdui/Canvas")
    .extends("javax/microedition/lcdui/Displayable")
    .abstract_class()
    .method("<init>", "()V", |_, _| Ok(Value::Void))
    .abstract_method("paint", "(Ljavax/microedition/lcdui/Graphics;)V")
    .method("keyPressed", "(I)V", |_, _| Ok(Value::Void)) // games override it
```

and later, on the event thread:

```rust
ctx.call_virtual(canvas, "paint", "(Ljavax/microedition/lcdui/Graphics;)V", &[g.into()])?;
ctx.call_virtual(canvas, "keyPressed", "(I)V", &[Value::Int(code)])?;
```

`call_virtual` runs the game's override if it has one, the native body
otherwise; `call_interface` is the same call for a method of an
interface (a `Runnable`, a `CommandListener`). `call_special(class, obj,
name, desc, args)` calls one class's
method without dispatch (a `super` call), `call_static(class, name, desc,
args)` a static method (initializing the class first), and
`construct(class, desc, args)` makes an object and runs its constructor.
Calls return `Err(Throw::Exception(e))` when Java throws; the exception is
rooted, so the native can inspect it (`ctx.describe_exception(e)`,
`ctx.stack_trace(e)`), return it to rethrow, or drop it to swallow it.

When the Java original of a native calls another overridable method of
its own class (`Stack.pop` calls `size`, `peek` and `removeElementAt`),
the native makes the same call, so a game's override sees it, but keeps
its Rust code for the objects whose class does not override it.
`ctx.is_overridden(obj, class, name, desc)` says whether a virtual call
on `obj` would run anything other than what `class` has for that method
(it answers `true` when it cannot tell); `ctx.call_if_overridden(obj,
class, name, desc, args)` makes that call and returns `Some(result)` if
so, `None` for the native to go on in Rust:

```rust
if ctx.call_if_overridden(ht, "java/util/Hashtable", "rehash", "()V", &[])?.is_none() {
    rehash(ctx, ht)?; // nothing overrides it: the library's own code
}
```

### Fields, arrays and strings

- `ctx.field_id(class, name, desc)` resolves an instance field once
  (inherited fields too); `get_field` and `set_field` use the `FieldId`.
  `static_field_id`, `get_static` and `set_static` do the same for static
  fields and initialize the class first.
- `ctx.new_array(ArrayType::Int, n)`, `new_object_array(elem_class, n)`,
  `new_byte_array(&bytes)` allocate arrays; `array::<T>(arr)` and
  `array_mut::<T>(arr)` view them as slices (`i8`, `u16`, `i16`, `i32`,
  `i64`, `f32`, `f64`, `Option<ObjRef>`); `array_len` gives the length.
  A slice borrows the `Ctx`, so copy out what you need before calling
  anything else.
- `ctx.new_string(&str)`, `new_string_utf16(Vec<u16>)` and `intern`
  make strings; `string(obj)` reads one as Rust text, `string_utf16(obj)`
  borrows its UTF-16, `opt_string(value)` handles `null`.
- `ctx.payload::<T>(obj)`, `payload_mut`, `try_payload` and `set_payload`
  reach a payload.
- `ctx.check_alloc(bytes)` throws `OutOfMemoryError` for a request the
  heap could not hold, and `ctx.recount(obj)` counts a payload that
  changed size. The arrays and strings above call the first themselves;
  see [The heap and the collector](#the-heap-and-the-collector) for when
  a native calls either.

### Exceptions

`ctx.new_exception(class, message)` makes a `Throwable` of a class
defined in Rust, with this thread's stack trace, and returns it as a
`Throw`; `ctx.throw(class, message)` returns it as `Err` directly. Every
`java.lang` exception and error CLDC 1.1 lists exists, plus
`IllegalStateException`, `UnsupportedOperationException`, the linkage
errors and `java.io.IOException` with its CLDC subclasses. Natives in
other crates register their own exception classes as subclasses
(`NativeClass::new("javax/microedition/media/MediaException")
.extends("java/lang/Exception")` with `<init>()V` and
`<init>(Ljava/lang/String;)V` calling `call_special` on the superclass).

### Threads, waiting and posted work

MIDP's event thread, the media events thread and `Timer` threads are
Java threads with Rust bodies:

```rust
let thread = ctx.spawn_thread("event", |ctx| loop {
    // Sleep until the host posts work, then run it, one local frame each.
    ctx.wait_posted(None)?;
    ctx.run_posted()?;
})?;
```

`ctx.spawn_thread` starts a thread of the game's: it counts against
`max_threads` and throws `OutOfMemoryError` past it at once. Unlike
`Thread.start` and `new Timer()`, it never collects or waits for the
threads of dropped timers, so it lets no other thread run. A
thread the library runs for the game on its own account, which the game
never starts, uses `ctx.spawn_host_thread` instead, which draws on the
host's 16 more. `Vm::spawn` is the host's too.

The host thread posts with `vm.post(move |ctx| { ... Ok(()) })`; inside a
native, use `ctx.post`. Tasks run in order. A task that throws is printed
as uncaught and the next one runs. Tasks and thread bodies must not
capture `ObjRef`s; give them `GlobalRef`s. A post is dropped when
`max_posted` tasks wait. A native that posts once for each call a game
makes must be able to lose some when a game floods it.

`ctx.wait_until(deadline)` releases the lock and returns a `Wake`
(`Notified`, `TimedOut`, `Interrupted`, `Paused`) or `Err(Throw::Stop)`.
`ctx.notify_waiters()` wakes the threads in `wait_until`, `wait_posted`
and `Thread.join`; a thread in `Thread.sleep` or `Object.wait`, or one
waiting to enter a monitor, wakes only for its deadline, a `notify` or an
interrupt meant for it, or that monitor. `ctx.sleep(duration)` is
`Thread.sleep`. `ctx.monitor_enter`, `monitor_exit`, `monitor_wait` and
`monitor_notify` give natives Java's monitors. Deadlines are host time
(`Instant`): a sleep or wait that ends during a pause parks until the
resume and then returns.

A thread that waits for something outside the VM, such as a channel the
audio thread feeds, waits in `ctx.wait_without_lock(f)`. It releases
the lock as `ctx.without_lock` does, and `Vm::activity` counts the
thread as waiting, not running, so a game whose threads all wait looks
idle. Wait in slices and check `ctx.is_stopping()` after each.

### Run time

`ctx.clock()` (or `vm.clock()` on a host thread) is the machine's run
time, a `VmClock`: how long the machine has run since `Vm::new`, not
counting the time it spent paused. It never goes back and stands still
during a pause. Timing the library keeps for the game uses it, so a pause
is invisible to it: `Timer` schedules on it, so a fixed-rate timer paused
for a minute does not run a minute of late tasks when the machine
resumes. A media player that keeps its own time (one with no sound
output) should count its media time on it too. `System.currentTimeMillis`
stays the wall clock, which games show and compare with dates.

```rust
let clock = ctx.clock();               // cheap to clone; Send and Sync
let due = clock.elapsed() + Duration::from_millis(500);
while clock.elapsed() < due {
    // instant_at gives the host deadline the run time reaches `due` at
    // if no pause comes first; a pause wakes the wait with Wake::Paused,
    // and yield_now, a safepoint, parks until the resume.
    match ctx.wait_until(clock.instant_at(due))? {
        Wake::Paused => ctx.yield_now()?,
        // The flag stays set, so a wait would return at once and the
        // loop would spin with the lock held: stop waiting, or call
        // take_interrupt() and go on, as Timer's thread does.
        Wake::Interrupted => break,
        Wake::Notified | Wake::TimedOut => {}
    }
}
```

`VmClock` holds no reference to the machine, so a payload, an extension
or a host thread may keep one. `clock.elapsed()` is a `Duration`;
`clock.instant_at(t)` is `None` for a time too far ahead for an
`Instant` (wait without a deadline then), and `clock.is_paused()` says
whether the clock stands still.

### Host data

`ctx.set_extension(value)`, `extension::<T>()` and `extension_mut`
keep one value per type in the VM, for state the natives share (the
current `Displayable` as a `GlobalRef`, the frame buffer, input queues).
Extensions must not hold `ObjRef`s.

## Class loading and initialization

A class name resolves, in order, to an already loaded class, an array
class (made on demand), a native class definition, or a class file from
the source. Superclasses and interfaces load first. Fields are laid out
after the inherited ones; static fields live in the class table. The
vtable copies the superclass's and replaces overridden entries (a
package-private method is overridden only from its own package);
interface methods a class does not implement get an abstract entry, so
calling one throws `AbstractMethodError`.

Methods decode on their first call into an instruction array with
resolved branch targets; constants the pool can give are inlined.
Decoding also checks the operand stack, as a small part of a verifier:
every reachable instruction must have one stack height however it is
reached, stay within `max_stack`, never pop an empty stack, never run
past the end of the code, and name constant pool entries of the right
kind. A return must also leave as many slots as the method's descriptor
says: none for `void`, two for `long` and `double`, one for the rest.
Code that fails throws `VerifyError` on its first call; javac and
ProGuard output always passes. Code that no path reaches is not
checked, as phones accept the dead code that obfuscators leave. An
exception handler counts as reached, whatever its range holds. There is
no type verifier beyond that; see "What the interpreter runs".
Constant pool references resolve lazily, on first execution, into
per-class caches; a failed resolution is not cached and throws again.
`invokeinterface` caches the last receiver class per constant pool
entry.

Initialization follows JVMS 5.5: on first active use (`new`, a static
field, a static call, `Class.forName`, a subclass's initialization), the
superclass first, constant fields set, then `<clinit>` once. A recursive
request from the initializing thread returns at once; other threads wait.
An exception from `<clinit>` that is not an `Error` is wrapped in
`ExceptionInInitializerError`; later uses throw `NoClassDefFoundError`.

**Limits.** Names and hierarchies come from games and from files, and
loading recurses once per class of a hierarchy. So they have limits, set
in `class/table.rs`, as a real VM has. A class name over 255 bytes throws
`NoClassDefFoundError`. An array of over 255 dimensions and a hierarchy
of over 256 classes (`Object` and the class itself included) throw
`ClassFormatError`. Real games stay far below all three. The longest
class name of the test games has 57 bytes, and their chains of game
classes have 5 classes at most.

- Array classes are made in a loop, from the innermost dimension out.
  The stack a name needs does not grow with its length.
- A hierarchy is bounded twice, because a chain loads in two ways. A class
  loaded before its superclass or interfaces nests one load per class, and
  the load stops at 256 nested classes. A class loaded after its whole
  chain nests nothing, so `define` checks the height of the class: the
  most classes on any path up to `Object` through superclasses and
  interfaces. That bounds initialization, which recurses once per
  superclass, and the flat list of all interfaces of a class, which grows
  with a chain of interfaces. Loading and initialization are depth
  bounded for every load order.
- Field resolution searches each class once, in the order of JVMS
  5.4.3.2, so it takes time linear in the size of the interface graph.
  A graph of layers that each extend the two before is no harder than a
  chain.
- A name a game chose is cut to 100 characters in an error message.
  `Class.forName` refuses a name over the limit, counted in characters
  and in bytes, with `ClassNotFoundException`, and does not copy a string
  that is too long.

**Class memory.** A loaded class stays for as long as its machine runs:
classes are never unloaded. None of it is on the Java heap, so a game
could fill the host with classes the heap meter never sees: a pool of
65535 constants is 327 KB of file, 600 bytes in a JAR and 6.3 MiB of
tables, and each subclass copies the method table of its superclass.
`VmLimits::max_class_bytes` (128 MiB) bounds the class data of one
machine. A class that would take the machine past it does not load, and
the game gets `OutOfMemoryError` with the message `class memory limit
reached`, which it can catch. The classes that loaded stay, and a smaller
class can still load.

A class is charged in two parts. What it holds on its own is charged as
soon as it is parsed: its name, pool, fields, methods and code, the
interfaces it names, and a method table slot for each method a subclass
could override. What it copies from the classes above it is charged once
they have loaded: their instance slots, method tables and lists of
classes. A class loaded before its superclass and interfaces waits for
them, parsed, and one load nests up to 256 such classes. Charged only
once linked, 100 chained classes with 2 MiB of code each held 203 MiB
under the 128 MiB limit. Charged as they are parsed, they hold 10 MiB. A
class that does not load gives its charge back, so a refused chain leaves
its room to the classes that fit.

The classes a game can make count: those read from class files, and the
array classes of any name it asks for (an array of 255 dimensions of every
class is 255 classes). The classes of the library do not, and neither do
the eight arrays of primitives, which `new int[n]` needs. The size of a
class is an estimate (`class/budget.rs`), worked out from its definition
before anything of it is built, so a class that does not fit costs little
to refuse and leaves nothing behind. These are the parts, on a 64 bit
machine:

| Part | Bytes |
| --- | --- |
| a class | 512 and the length of its name |
| a constant pool entry | 88 (the entry and the slot that caches what it resolves to), and the text of a `Utf8` entry with its 16 byte header |
| a field | 64, and 16 for its static value or its slot in the instance template |
| the instance slots a subclass copies | 16 each, inherited ones included |
| a string constant of a static field | 16 and 2 per character, once however many fields name it |
| a method | 272 and the lengths of its name and descriptor, with the compiler's 32 bytes of counts and the place of its code |
| a method with code, besides | 208, 21 per byte of code, 24 per exception handler, 4 per line number, 1 per byte of its stack map |
| an entry of a method table | 32: the superclass's entries, a slot for each method a subclass could override, and the methods of interfaces the superclass does not implement |
| an interface the class names | 16 each time it names it, for the name it holds until it links |
| a class on its lists of superclasses, itself included, and of all its interfaces | 4 each, so a chain of interfaces loaded from its root takes memory by the square of its length |
| an array class | 512 and the length of its name, and 32 per entry of the method table of `Object` |

A byte of code is counted at 21 because the decoded instruction takes 16
bytes and its offset 4, and the shortest instruction is one byte. Real
code has two or three bytes to an instruction, so the model counts about
twice what real code takes. The code of every method is counted when the
class links, whether the method ever runs, so the interpreter needs no
hook. A method keeps the bytes of its stack map as the class file has
them, for [the type check](#the-type-check). Code with two map attributes
keeps neither.

The estimate is not exact. Methods that all have names of their own fill
the table of selectors fastest, and a set of classes of 60000 such
methods each held about a fifth more than the estimate says. The static
values of all classes share one list, which doubles as it grows. It can
hold twice the 16 bytes a value is counted at, and while it grows, the
old list too. A set of classes of 65535 static fields each kept 3% more
than the limit. When the list had just doubled and classes of instance
fields filled the rest, they kept 9% more, and 15% more for a moment. A
method's line numbers and the name of a class's source file take exactly
what they are counted at. Kept in a list that doubled as it grew, and in
a copy of the name, they held up to twice that.

By this model the JARs of the test game folder cost 3 KB to 29 MiB. The
largest game (327 classes) costs 7.3 MiB. The 29 MiB is a desktop library
of 1046 classes that is no game, and the largest single class, with
thousands of fields, costs 2.8 MiB. The limit is far above any game and
stops a hostile set of classes: a class with 65535 constants takes 5.5
MiB, a method of 64 KiB of code 1.3 MiB, and a method table of 30000
methods 960 KB for each subclass, so about 23, 100 and 130 of them
load.

What the loader builds before it knows the size stays within a small
multiple of the class file and of the classes already loaded, so a class
that is then refused costs little. A method keeps two numbers of its
descriptor and not its parse, since a descriptor can name tens of
thousands of parameters and every method can share it. A descriptor is
walked once for each text that names it, in the class file parser (by
the index of its pool entry) and in `define` (by its `Arc`), and
`descriptor::method_shape` walks it without making a `String` for each
parameter, so a class of 65535 methods that share one descriptor of
65532 parameters costs a few milliseconds, not six minutes. The
interpreter sizes a call with `method_shape` too, when it checks the
stack of a method. The parser walks a field descriptor once for each
pool entry as well. The names of a class, its superclass, its interfaces
and its source file are the `Arc` of their pool entries, not copies,
since a class can name one interface of 65535 bytes 65535 times. A
text constant is copied to UTF-16 once for each text of the pool,
however many string entries and fields name it. An interface a class
names more than once is added once. The file itself, which the JAR
source caps at 4 MiB (`MAX_CLASS_BYTES`; the largest class of the test
folder has 200 KB), is parsed before any of this, and a refused class
holds a few times its size while it is. The classes that wait for it
are charged already, so it is the only class outside the count.

**Diagnostics.** Something a game needs that FastEmu lacks throws the
usual error and is reported once to the diagnostics hook and the log, by
exact internal name, so it says what to implement next:

```text
missing class com/nokia/mid/ui/FullCanvas
missing method javax/microedition/lcdui/Graphics.drawFoo(II)V
missing field javax/microedition/lcdui/Canvas.FOO:I
```

A catch clause naming a missing class catches nothing (no thrown object
can be of a class that does not exist) and reports it.

## What the interpreter runs

Every instruction of class versions 45.3 to 52, including `wide`,
`tableswitch`, `lookupswitch`, `multianewarray`, `jsr`, `ret`, monitors,
and `checkcast`/`instanceof` for arrays and interfaces. Arithmetic is
Java's exactly: integer division by zero throws `ArithmeticException`,
`MIN_VALUE / -1` wraps, shift counts are masked, float-to-int
conversions saturate with NaN to 0, `fcmpl`/`fcmpg` follow the NaN rules,
and float math is IEEE single and double. `invokedynamic` and method
handle constants (lambdas) throw `IncompatibleClassChangeError`; J2ME
code has none. Exception messages follow HotSpot's where it matters
(`/ by zero`, `Index 5 out of bounds for length 3`), and stack traces
print as HotSpot prints them, with line numbers from `LineNumberTable`.

A thread's frames may hold 131072 slots in all (see [Limits](#limits)),
so a recursion of large frames ends in `StackOverflowError` long before
`max_frames`. A handler that catches an exception counts toward the
safepoint budget (see [Threads and the VM lock](#threads-and-the-vm-lock)).

Decoding does two things for speed. Loads and stores of `int`,
`long`, `float` and `double` locals become typed instructions that copy
only the value of their type, so a value just written is read back at
the size it was written. For crafted code, this means an `istore` of a
slot that holds a reference stores 0, and an `iload` of a slot that
holds a `long` reads 0. A verified class does neither, and no
instruction makes a reference from a number. Compiled code reads every
value at the kind the type check proved, so where the interpreter's
`aload` copies a slot whatever it holds, a compiled `aload` of a slot
that holds a number reads `null`. And common sequences fuse
into one instruction: an `int` load and a load or a constant and an
operation, a local compared with a local or a constant and the branch,
an operation and the store after it, `iinc` and its `goto`, the `long`,
`float` and `double` forms of these, and a `lcmp`, `fcmp` or `dcmp`
with its branch. A fused instruction stands in the place of the first
instruction of its sequence, and the others stay behind it, so every
index keeps its meaning: branch targets, handler ranges, line numbers
and the stack heights `ret` checks need no change. A sequence fuses only
when no branch, switch, handler start, end or target, and no `jsr`
return lands inside it, and none of the fused instructions can throw.
A backward branch in one counts toward the safepoint budget as a plain
one does.

Frames, resolved call sites and stack traces name a method by its id in
the machine's method arena, which lives beside the VM lock and outlives
every thread. The interpreter borrows the method of the frame it runs
from there, so a call and a return count no reference. The library's
empty `Object.<init>`, which every constructor ends in, runs without a
native frame: the call checks its receiver and takes it off the stack.

Speed, from the benchmark (`cargo test -p fastemu-jvm --release --test
bench -- --ignored --nocapture`): about 1200 million bytecodes per
second on a tight arithmetic loop and 440 million with a static call in
every iteration, on the development machine, where version 0.1 ran 590
and 190 million. Phones ran 1 to 20 million. `tests/kernels.rs` times
the bench MIDlet's CPU and memory kernels on the virtual machine alone;
see [Where the time goes](#where-the-time-goes).

What a crafted class can do is limited, as there is no type verifier.
Decoding checks what the interpreter counts on. A reachable return that
leaves another number of slots than the descriptor says throws
`VerifyError` at the first call. A return gives the caller the slots the
descriptor declares, whatever came back, so the caller's operand stack
never drifts from what the stack walk counted. `invokevirtual` runs the
entry of the receiver's vtable only when its selector (the name and the
descriptor) is the one the call names. A receiver that does not have the
method throws `IncompatibleClassChangeError`. A call takes its arguments
off the stack with a checked subtraction.

`athrow` throws `VerifyError` when its object is not a `Throwable`, so
a handler and the report of an uncaught exception always get one. Values
are not typed otherwise. Bytecode can hand a native an object or an
array of another class than it reads, and hundreds of natives read their
arguments with accessors that panic on the wrong type, so this stays a
known limit: a crafted class can stop its own game with an internal
error. The panic ends the thread that ran it, logs `internal error in
the virtual machine` and stops that game, which the host shows as
crashed. No other game is affected. The report of an uncaught exception
has its own guard, so a thread whose exception has a plain `Object` as
its cause still ends, releases its monitors and wakes the threads that
join it.

## The type check

[Compiled code](#compiled-code) keeps values in registers, without the
type each of the interpreter's slots carries. So
before a method compiles, FastEmu must know which kind of value each
local and each operand stack entry holds at each instruction. The class
file says so in the method's stack map, and `typecheck` proves the code
keeps to it. The compiler checks a method when it becomes hot, and a
method the check refuses stays interpreted. The check changes nothing a
game does: a map it refuses never stops a class from loading or a method
from running. It never throws and never panics.

It checks kinds, not classes: `int`, `float`, `long`, `double` and
reference. A `boolean`, `byte`, `char` or `short` is an `int`. `null`, an
object of any class and an object not yet initialized are all references.
So the check loads no class and makes one pass over the instructions, in
order. Compiled code needs no more: it reaches a heap object only
through its view, which checks the object's kind of body on each access,
and leaves classes to the interpreter's paths.

**The maps.** A method keeps the bytes of its map as the class file has
them, and the check reads both formats:

- The CLDC `StackMap`, which the CLDC preverifier writes into classes of
  versions 45 to 49. Every frame is whole, at an absolute offset, and
  every count and offset takes two bytes.
- The `StackMapTable` of JVMS 4.7.4, which classes of version 50 and later
  carry. Each frame is a change to the one before it, and the first one
  changes the frame the method starts with. The bench MIDlet's classes,
  built for Java 8, have these.

In both, a `long` or a `double` is one entry for two locals or two stack
slots. Code without a map has the empty map: straight-line code passes,
and code with a branch does not. The check refuses a map that is cut
short or has bytes after its last frame, has a tag the formats do not
define or a `StackMapTable` frame type JVMS reserves, or names an offset
where no instruction starts. It refuses a CLDC frame that does not follow
the frame before it, an `Object` that is not a class, and an
`Uninitialized` object that no `new` made. It refuses a frame with more
locals or stack slots than the method declares, and a chop of more locals
than the frame has. Code with two map attributes keeps neither and is
refused.

**The walk.** The method starts with `this` and its parameters in its
first locals, Top in the rest, and an empty stack. Each instruction takes
the kinds it needs off the stack, as JVMS 6.5 lists them, and pushes the
kinds it makes. Field and method descriptors in the constant pool give the
kinds of fields, arguments and results. A store gives its local the kind it
stores, and a store into either half of a `long` or a `double` leaves the
other half Top. Where an instruction has a frame, the kinds that fall into
it must match the frame, and then the frame's kinds hold. A branch or a
switch must go to an instruction with a frame, with kinds that match it.
Every instruction an exception handler covers must have the locals of the
handler's frame, and that frame's stack holds the exception alone. Kinds
match when the stacks are as deep and each kind is the frame's, or the
frame has Top there. Classes are not compared. Fused instructions read as
the first instruction of their sequence, which they stand in place of, so
the check sees the class file's code.

Nothing falls into the instruction after a `goto`, a return, `athrow` or a
switch. With no frame, nothing else reaches it either: a branch, a switch
or a handler that went there would need a frame. So the walk passes over
such dead code until the next frame, as phones accept the dead code that
obfuscators leave. Code that a frame starts but no path reaches, which the
decoder does not walk, is checked as any other: it must not pop an empty
stack, grow the stack past `max_stack`, run past the end of the code or
name constant pool entries of the wrong kind.

**What it refuses.** A refused method stays interpreted, and its
`typecheck::Refusal` says why:

- a map that is not sound, as above;
- a branch, a switch or a handler that goes to an instruction without a
  frame, and the refusal says when that instruction follows a `goto`, a
  return, `athrow` or a switch;
- an operand, an argument, a field's value or a result of another kind
  than its use takes: an `iadd` of a float, an `iaload` whose array is an
  int, a `getfield` on an int, an `astore` of an int, a return of another
  kind than the method's;
- a read of a Top local, or of half of a `long` or a `double`;
- a `pop`, `dup` or `swap` that would split a `long` or a `double`;
- kinds that do not match a frame;
- `jsr`, `jsr_w` or `ret` anywhere in the method, and an instruction
  FastEmu does not run, such as `invokedynamic`;
- bytecode over 16 KiB, or locals and stack that declare over 1024 slots
  together, which bounds the time and memory a compile takes;
- `<clinit>`, which runs once;
- a method that would take the check more than about four million steps,
  counted in slots read, copied and compared and descriptor bytes walked.
  The test games' methods take 21 thousand at most, so only a crafted
  method meets the limit, and it costs a few milliseconds.

**What it does not check, and why that is safe.** Classes, protected
access, object initialization and final classes. Compiled code does not
rely on them. A crafted class that passes the check but would fail a real
verifier throws the same `VerifyError`, `IncompatibleClassChangeError` or
`ClassCastException` compiled as interpreted, from the same code. Values
that come into compiled code from memory, the arguments and the locals
and stack of a loop it is entered at, are read at the kind the checked
code expects, as the interpreter's typed loads read them. So a bug in the
check can give a game a wrong value of its own, not a read or a write
outside its frame and its objects.

**Results.** Every method of the differential programs and of the bench
MIDlet's kernels passes: 314 methods in 102 classes, besides their 19
class initializers. They pass with their maps rewritten in the CLDC format
too. Of the 6056 methods of the 20 test games, 5912 pass. The others are
143 class initializers and Shooter's `ObjectMap.getMapSetup`, 26.6 KB of
code that runs once. A class that was never preverified has no maps, so
its methods with a branch stay interpreted. Phones refuse such classes,
and FastEmu's interpreter runs them.

`typecheck::check_class` gives the verdict on each method of a parsed
class file, decoding it as the interpreter would. Tools and tests use it.
The compiler takes more from the check: the kinds it proved for the
method's first locals and for the locals and stack of every frame.

## Compiled code

With the `jit` feature, on by default, a method that runs often compiles
to machine code with Cranelift 0.137.1. The code runs in the
interpreter's own frame. It does arithmetic, locals and branches itself,
reads and writes fields, statics and array elements in place, through
checked views of the heap, calls other compiled methods directly,
pushing their frames itself, and runs small methods inside its own
code, without a call. It makes objects and arrays through a
helper that does only what the interpreter's allocation does when it
need not collect. Other calls, casts, throws, monitors and any
allocation that needs more go through the interpreter's own Rust code,
called from
compiled code, so they count, limit and throw as they always do. The
code leaves its method to the interpreter only when a check fails.

**When a method compiles.** A method is hot after 10000 calls, from
bytecode or from native code, or when the safepoint budget ran out twice
while its frame ran, which samples its loops: each time is 4096 backward
branches or calls. Each method keeps the compiler's state, 32 bytes: the
calls and the runs of the budget left before it is hot, whether it is,
and where its code is. The interpreter's loop does nothing more for it:
a call takes one off a count, and the loops are charged on the
safepoint's path. Every Java thread holds the VM lock, so the counts take
plain loads and stores. A hot method that passes the [type
check](#the-type-check) has its IR built at once, on the thread that
found it hot, with the lock held, and its machine code is made on the
compile thread, below. It runs compiled from its first call after its
code is installed. A method the check or the compiler refuses, or one
past the machine's limit of code, stays interpreted and is never tried
again.

The calls are 10000, as HotSpot's server compiler counts them, since
compiling takes processor time from the game. A game's methods that run
once a frame, or a few times, reached 1000 calls within the first 30
seconds and compiled while the game played, for little gain each: Stick
Fight took 35 ms of processor time a second against 30 interpreted. At
10000 calls they wait minutes, and the game took 30. A method a loop
calls reaches 10000 within a frame or two, and a loop of its own makes
its method hot after 8192 branches, so the kernels compile as early as
before.

**The compile thread.** A compile has two parts. FastEmu's own, the type
check and building Cranelift's IR, reads the machine: the pool's
resolved entries, which classes are initialized, the code and kinds of
the methods it inlines. It runs on the thread that found the method
hot, with the VM lock held, and is about a tenth of the time.
Cranelift's own, `Context::compile`, reads only the IR, and runs on one
compile thread for the process while the game goes on. That thread loads
the code into the arena, checks the machine's limit of code, and sets
the method's code, which the game's threads see at its next call, and a
loop at its next safepoint, where the interpreter looks for compiled
loops already. On arm64 a thread that may run code another thread loaded
first synchronizes its instructions with an `isb`, as Arm's architecture
asks of a core that runs code another core wrote: when it enters
compiled code and when a helper returns to it, only if code was loaded
since its last time. Nothing the code relies on changes meanwhile: a resolved
entry stays resolved, an initialized class initialized, a compiled
method's code where it is, and a virtual call inlines only for the
classes initialized when it was built, by their ids. The queue holds 64
jobs from every machine; a method whose job does not fit goes back to
cold with fresh counts, and becomes hot again later, as HotSpot leaves a
method interpreted while its queue is full. A job holds its machine
weakly: a machine freed meanwhile takes its jobs out of the queue, which
frees their IR and methods at once. `Eager` mode, `FASTEMU_JIT_STRICT=1`
and `JitConfig::background` set to false make the code on the thread
that found the method hot, which waits for it, so a test sees the code
at its next call. `JitStats::compiles_waiting` counts the methods whose
code is not installed yet, and `compile_micros` the time of both parts.

In Stick Fight's first 45 seconds, with the bench's keys, the game's
thread waited 28 ms in all for its 44 compiles, against 361 ms when it
made the code itself, and 4 ms at the most for one method, against 33,
a frame at 30 a second; the compile thread took 342 ms. The process's
processor time and memory stay as they were: from the 10th to the 40th
second, 29.9 ms a second with the compile thread and 29.7 with the same
build waiting for its code, and a peak working set of 59 MiB against
60. These are medians of 4 to 9 runs of `xtask bench-run`, pinned to two
logical processors at high priority.

**Long methods.** A method of more than 500 instructions compiles with
Cranelift's single-pass register allocator and no optimization, and a
shorter one with the default allocator, `backtracking`, and
`opt_level=speed`. A method of more than 2000 stays interpreted. With
the default settings Cranelift takes about 25 microseconds an
instruction for game code, half of it in register allocation, from the
values live across a game method's many calls: Stick Fight's main
loop, 3278 instructions, took 138 ms, four frames at 30 a second, all of
it on the game's thread before the compile thread. The single-pass
allocator compiled the game's methods of 501 to 2000 instructions in 11
microseconds an instruction against 25, and the main loop in 50 ms. Its
code is 2.8 times larger, 139 bytes an instruction against 50, and runs
loops 2 to 4 times slower than the default's, but still faster than the
interpreter. A game's longest methods are its main loop, its drawing
and its key handling, which spend their time in calls more than in
loops of their own. The benchmark's kernels are 107 instructions at the
most.

The limit of 2000 is for memory. With no limit, Stick Fight compiled its
main loop and its 4219-instruction drawing method too, and peaked at 61
MiB, 12 percent above v0.2.0's 54, from Cranelift's working memory for
the main loop and the 0.7 MB of its code. With the limit at 3300, which
compiles the main loop but not the drawing method, it peaked at 62. At
2000 it peaks at 57, 5 percent above, and interpreted at 49. Its six or
seven methods of 501 to 2000 instructions then take 0.1 to 0.2 s of
processor time to compile, and their code about 1 MB of the machine's 8
MiB. The game took 33 ms of processor time a second in the bench's
window, from the 10th to the 40th second, against 37 interpreted and 27
with v0.2.0, whose compiles are fewer. From the 50th to the 80th second
it took 27 (24 to 39), against 29 (26 to 39) interpreted and 38 (29 to
42) with v0.2.0. These are medians and ranges of 3 to 10 runs of `xtask
bench-run` with the bench's keys, pinned to two logical processors at
high priority, on a machine that other work loaded.

Measured again with direct calls, inlining and the compile thread, the
limit holds. At 3300 the main loop compiles on the compile thread, 78
ms, and its IR takes the game's thread 10 ms, but the game peaked at 67
MiB against 60 at 2000 and 55 with v0.2.0, 22 percent above it, and
took no less processor time after: 22.0 ms a second from the 50th to
the 80th second, against 22.3.

Two other ways were measured and dropped. Reading live locals again from
their slots after each helper, so fewer values live across calls, made
the IR 75 percent larger and compiling 24 percent slower. Keeping one
Cranelift context in each compiling thread and reusing it, as
Cranelift's documentation advises, raised Stick Fight's peak by 4 to 20
MiB, since each thread then holds the buffers of the largest method it
compiled.

`VmConfig::jit` is a `JitConfig`:

| Field | Default | What it sets |
| --- | --- | --- |
| `mode` | `FASTEMU_JIT`, else `On` | `Off` compiles nothing, `On` compiles hot methods, `Eager` compiles every method at its first call, for tests |
| `call_threshold` | 10000 | calls that make a method hot; 0 for none |
| `loop_threshold` | 2 | times the safepoint budget runs out in a method's frame that make it hot; 0 for none |
| `max_insns` | 2000 | instructions a hot method may have and compile; a longer one stays interpreted |
| `fast_above` | 500 | instructions above which a method compiles with the single-pass register allocator and no optimization |
| `background` | true | whether the compile thread makes a hot method's machine code while the game goes on; false makes it on the thread that found the method hot, which waits |

`FASTEMU_JIT` is read once per process. `0` or `off` turns compiling
off and `eager` makes it eager; anything else, or no variable, leaves it
on. It is the only switch: the apps have no setting for it, and every
host and test that builds its `VmConfig` from the default follows it. A
machine with `Off` never maps the memory for code. `FASTEMU_JIT_STRICT=1`
makes a method that passed the check and then failed to compile panic,
so that a test run in eager mode proves it ran compiled code; it also
makes every machine compile on the thread that found the method hot.
`VmLimits::max_code_bytes`, 8 MiB, bounds the code of one machine,
counted in whole pages; past it the machine logs once that it holds its
limit, and methods that become hot after stay interpreted.

**What compiles.** Constants, loads and stores of locals, `iinc`, the
stack instructions from `pop` to `swap`, every `int`, `long`, `float` and
`double` operation, the conversions, `lcmp`, `fcmpl`, `fcmpg`, `dcmpl`
and `dcmpg`, every `if`, `goto`, `tableswitch`, `lookupswitch` and the
returns. A fused instruction compiles as the sequence it stands for.
Arithmetic is Java's: shifts mask their count, float to int conversions
saturate with NaN to 0, `frem` and `drem` call Rust's `%`, and a division
by -1 negates, so Cranelift's division never traps. A lookup switch whose
keys do not increase, which only a crafted class has, is refused, since
the interpreter's search could pick another case than compiled code's.

Fields, statics and array elements compile to loads and stores in
place. An object is reached through its view, which [The heap and the
collector](#the-heap-and-the-collector) describes: the handle must be
inside the heap's table, the view of the kind of body the instruction
needs, and the index or the field's slot below its length. A field or a
static is read with its tag checked, and `bastore` keeps the low bit for
a `boolean[]`. `arraylength` reads the view's length. The view checked
last for each kind of body stays in registers, so a loop over one array
checks only its index; a call of a helper, which may collect, empties
them. A static compiles in place when its class was initialized when
the method compiled, and a field when its entry was resolved then.
Compiled code decides a cast itself for `null`, which passes `checkcast`
and is no instance, and for an object whose class is the one the cast
names. A string constant already resolved is the interned string's
handle.

Everything else goes through a helper: `step` runs the one instruction
on the interpreter's own paths, with the operand stack written back, and
the results come back through the slots. That is calls, the allocation
that the next paragraph leaves to it, `aastore` of a reference, casts of
other classes, `athrow`, monitors, the class constants, and fields,
statics and strings not resolved when the method compiled. Allocation
counts, collects when the heap is full and throws `OutOfMemoryError` at
the same allocation as the interpreter, and a monitor waits as it always
does.

**Allocation.** `new` of a class that was initialized when the method
compiled, and has instances, calls `alloc_object` with the class and
the bytes the interpreter's `new` checks the heap for, both fixed in the
code. `newarray` calls `alloc_array` with its type, and `anewarray` of a
class resolved then with the element class, whose array class the helper
reads. A helper makes the object only when the interpreter would make it
at once: when the heap has not asked for a collection and has room for
it, and for an array, when the length is not negative and its class is
made. Then it makes it with the interpreter's own functions, so the
heap counts it, asks for a collection past its threshold and sets its
view as for any object, and the handle comes back in a register. It
answers 0 in every other case, and compiled code runs the instruction
through `step`, which collects, throws `OutOfMemoryError` or
`NegativeArraySizeException`, or makes the array class, as the
interpreter does. So `OutOfMemoryError` comes at the same allocation,
and the collector runs at the same points, as in the interpreter. The
helpers cannot collect, throw or run Java, so compiled code writes
nothing back before them and keeps the views it checked: making an
object frees none. They write the table of views' new address and
length to `env`, since the table grows with the heap. A class not
initialized when the method compiled, an abstract class, an interface,
an entry not resolved then and `multianewarray` go through `step`,
which initializes the class or throws. There is no bump allocator: each
body is a box of its own, and allocating in the code itself needs the
heap's bodies in blocks the machine owns.

A check that fails, and an integer division by zero, leave compiled code
before the instruction. The code writes its operand stack back to the
slots and returns where the interpreter goes on, and the interpreter
runs the instruction, throws as it always does and runs the rest of the
method. The checks of one instruction share the code that writes the
stack back, and every exit, and every helper's status that ends the
function, goes through one return at the function's end: so in the
code a check is a compare and a branch, and Stick Fight's compiled code
came to 1.3 MB, from 2.9 MB with a return at each check. A handler of
the method runs interpreted, and a loop is entered
compiled again at its next run of the budget. A value that a helper
gives back of another kind than the code expects leaves compiled code
too, after the instruction; only a method the check refused can have
stored such a value in a field or a static.

**Calls from compiled code.** An invoke writes the stack back, with the
arguments in the slots where the callee's frame starts, as in the
interpreter. A call of a compiled method then goes straight to its
code, and compiled code pushes the callee's frame itself, as the
interpreter's call would: the caller's frame is written at the call,
with its stack ending where the arguments start, and the callee's
frame, with its method id, its first slot and its stack after its
locals, goes on the thread's vector of frames, past the frames Rust has
counted. The record `env` counts the frames compiled code sees, and
Rust gives the vector that length before it looks at it, in every
helper and when compiled code returns. So a trace, the collector and
the interpreter see the frames the interpreter would have pushed. The
callee's function runs with the same record, and its start sets its
locals past the arguments to `Void`, as `push_frame` does. When it
returns, its frame is popped and its result is where its return leaves
it; nothing more runs, as after a return in the interpreter. When it
leaves its code for the interpreter, or throws, a helper finishes it:
the interpreter runs the callee from where it left, or throws from its
frame, so its handlers come first, until it returns into the caller.

A direct call first checks what the interpreter's call would: that the
thread has the stack, as below, that one more frame fits the frame
limit and the vector's room, and that the thread's slots hold the
callee's frame. With any of them short, the call goes through the
helper, which grows the vector or the slots, runs the callee in the
interpreter, or throws `StackOverflowError` at the same call, with the
same trace. Then it takes one off the safepoint budget, as every call
does, with the safepoint at 0. A synchronized method, a native, an
empty method and a method without code are never called directly.

Any other call goes through a helper, which counts the call in the
budget, picks the method and calls it as the interpreter does, so
natives, empty methods and synchronized methods run as they do from
bytecode, the frame limit throws `StackOverflowError` and a static call
initializes its class. A callee with compiled code runs in it; one
without runs in the interpreter until it returns. Its result comes back
where its return leaves it.

A known target is called without being selected again: a static method
of a class that was initialized when the caller compiled, the method an
`invokespecial` selected, and a final or private method. If it had
compiled code when the caller compiled, the call goes to that code as a
constant. Otherwise the site keeps a cell for the target's call record,
its entry, method id and frame size, which the helper fills once the
target has code. A static or special call whose entry was not resolved,
or whose class was not initialized, when the caller compiled runs on
the interpreter's path until it is, and then keeps its target in a cell
the same way. Every virtual or interface call site keeps two cells,
each with the view of one class of receivers and the method the call
took for it: a method depends on the receiver's class alone, and a
class never changes. A receiver whose view is a cell's goes to that
method without a selection, directly once the method has code. Any
other receiver is selected as in the interpreter and kept, in the first
cell while it is empty and else in the second, so a site that sees two
classes, as the `update` call of `cpu.actors` does, keeps both. A call
of an empty method, `Object.<init>` above all, checks its receiver and
counts in the budget, and does nothing else, unless the heap has asked
for a collection: then it goes through the helper, whose check after
the call collects there, as the interpreter's does. A native that
compiled code calls runs from the helper at once, with the same
arguments, frame and result as from the interpreter's call, and its
leaf, if it has one (see [The class library](#the-class-library)),
first and without a frame: a known target's through the `call_leaf`
helper, which reads the arguments from the slots and writes the result
where the native's goes, and one a virtual site's cell keeps through
the `call` helper. The methods of `Math` that are one instruction, `abs`
of every kind and `max` and `min` of `int` and `long`, compiled code
computes in place: the call counts in the budget and checks the heap's
request for a collection, as an empty method's does, and on a request
goes through `call_leaf`, whose check after the call collects there.
`max` and `min` of `float` and `double` keep the call, for the NaN
their leaf answers. So a call of a library method costs less from
compiled code than from the interpreter.
`JitStats::direct_calls` counts the call sites that went direct.

**Inlining.** A small method runs inside the compiled code of its
caller, without a call, when the caller compiles after the method has
run. It must be bytecode of at most 35 bytes, HotSpot's
`MaxInlineSize`, with no backward branch, no handler and no monitor,
pass the type check, and run only what compiles in place: arithmetic,
locals, forward branches, array elements but an `aastore`'s, fields and
statics resolved when the caller compiled, of classes initialized then,
and calls of empty methods or of methods that inline in turn, two levels
deep at most and never of a method that calls them. Getters, setters,
constructors and small static methods are such methods. A call inlines
its target when nothing is left to select: a static method of a class
initialized then, the method an `invokespecial` selected, a final or
private method. A virtual call inlines the methods it selects for the
classes of receivers initialized when the caller compiled, at most two
methods over at most four classes, each behind a compare of the
receiver's class id from its view, as HotSpot guards a class-hierarchy
inline; a receiver of another class, one of a class loaded later among
them, goes on to the call through the site's cells. A caller inlines at
most 400 instructions, which bounds its compile time.
`JitStats::inlined` counts the methods inlined, a copy at each call.

An inlined method's locals and operand stack are the slots its frame
would have, above its caller's stack from the call's first argument,
and its stores write through to them, as its caller's do. Its return
goes on in the caller, with the result where the arguments were. The
call takes one off the safepoint budget, as every call does, after its
checks: a `null` receiver, and a thread whose vector of frames or frame
limit has no room for the frames the inlined methods stand for, go to
the call as it is without inlining, which throws `NullPointerException`
or `StackOverflowError` where the interpreter does. An inlined method
calls no helper of its own, so nothing collects or runs Java inside it
but at a safepoint, and it initializes no class.

When a check inside an inlined method fails, the exit writes back the
frames the interpreter would have had there: the caller's, at the call,
with its stack ending where the arguments start, and one for each
method inlined there, with its method id, its first slot, its stack and
the instruction that failed for the innermost, pushed past the frames
Rust has counted, as a direct call pushes its callee's. Each method's
stack and the arguments its code never stores to reach their slots
then, and its other locals are `Void` as `push_frame` leaves them. The
interpreter runs the instruction in the innermost frame and throws, so
a trace names the inlined method at its line and then its callers at
their calls, and their handlers run as in the interpreter. The exits of
one inlined method share the code that writes its frames. The same
frames are written for the safepoint of a call inside an inlined
method, and for its call of an empty method while the heap asks for a
collection, which then runs in the helper as the interpreter's check
after an empty method would run it; the frames come off again after
them. So a compiled method reaches past its own frame to the end of the
deepest frame inlined into it, and every entry from the interpreter
first makes the thread's slots that long, or runs the method
interpreted when the thread may not have them.

Compiled code that calls compiled code recurses on the thread's own
stack: a direct call through a call of the machine code, any other
through the helper and the interpreter's call. So compiled code is
entered only with 128 KiB of that stack left, and a direct call checks
the stack pointer against the same mark first. A Java thread knows its
stack, 16 MiB; a thread that attaches is taken to have 256 KiB below the
point where it entered. With less left, the callee runs in the
interpreter's loop, which takes no more stack for its own calls, so a
recursion of 4096 frames never overflows a thread's stack.

**Exceptions and stack traces.** Compiled code makes no exception
itself. A helper writes the frame back at its instruction first, and an
exit inside an inlined method the frames of the methods inlined there,
so a trace names the same methods and instructions, and the same lines,
as the interpreter's. A helper that throws leaves its fault on the thread,
and compiled code returns. The interpreter then throws it from the
compiled frame, and its handlers, those of its callers, or those of a
callee that threw run as in the interpreter.

**The frame.** Compiled code of a method runs for a frame of it that the
interpreter or a direct call pushed: the same slots, the same frame
record, the same method id. It is one function, `extern "C" fn(env, bp, entry) ->
status`, where `bp` is the frame's first slot and `entry` 0 for the
start of the method. It reads and writes the slots in place, as tagged
`Value`s in the layout [Values and references](#values-and-references)
gives. Locals
are Cranelift variables, and every store also writes its slot, so the
slots always hold what the interpreter would have there. The operand
stack lives in variables, one for each slot and kind, and reaches the
slots at an exit and before each helper. A return writes the result to the
frame's first slots, where the interpreter's return leaves it, and the
call pops the frame as a return does. An exit writes the frame's
instruction and the end of its stack itself, with the frames of any
method inlined there above it. The record `env` holds the address of
the slots, the safepoint budget, the frames and the limits a direct
call checks, and what the helpers need; it is the only state compiled
code shares with the machine.

Calls reach compiled code in three places: the interpreter's call, once
it has pushed the callee's frame and taken its monitor; `Ctx::invoke`,
for natives that call Java; and a direct call from compiled code. A
method that returns leaves its result where a bytecode return leaves
it, and nothing more runs after it, as after a return in the
interpreter: the check that follows a native, which runs a collection
the heap asked for, does not, so the collection runs at the next
allocation or safepoint, where the interpreter runs it. A method that
exits leaves its frame for the interpreter to run.

**Loops and safepoints.** A backward branch in compiled code takes one
off the thread's budget, as the interpreter's does, and so does a call.
When it runs out, compiled code writes the stack back and calls a
helper, which does what the interpreter's safepoint does: it stops,
pauses, collects and lets other threads have the lock. So pause, stop
and the collector reach a compiled loop within the same 4096 branches or
calls as an interpreted one. The collector sees the slots it always
scans, all written back, at a safepoint and in every helper.

A loop that becomes hot while the interpreter runs it is entered in the
middle. The compiled function has an entry for each loop header, a
backward branch's target, which has a frame. When the budget runs out on
a backward branch to a header of a compiled method, the interpreter goes
on in the compiled loop: the code reads the frame's locals and stack
from the slots at the kinds of the header's frame. A slot of another
kind reads as 0, or as `null` for a reference, as the interpreter's
typed loads read it.

**Panics.** A helper runs in `catch_unwind`, and a panic in it leaves
compiled code with its payload, which goes on unwinding once compiled
code has returned. No unwinding crosses compiled code, and the panic
ends its own game as any other does.

**The memory.** FastEmu maps the memory for code itself, in one arena
for every machine of the process. The first machine reserves 256 MiB of
address space, of which nothing is memory until code needs it, and hands
out whole pages, a run of them for each method. Code is copied in while
its pages are writable and not executable, and then they become
executable and not writable until the code is freed with its machine. A
freed chunk is made inaccessible before its pages are handed out again,
except in a `MAP_JIT` mapping on macOS on Apple silicon, where the
mapping never changes and the system keeps each thread from writing and
running it at once.
Methods do not share pages, so a page that runs code never changes.

| System | Mapping |
| --- | --- |
| Windows | `VirtualAlloc` reserves and commits, `VirtualProtect` makes pages executable, `FlushInstructionCache` follows |
| Linux and Android | `mmap` reserves, `mprotect` makes pages writable and then executable; on arm64 the caches are cleaned and invalidated by hand, as LLVM's `__clear_cache` does |
| macOS on Apple silicon | one `mmap` with `MAP_JIT`; the thread that copies code in turns writing on for itself alone with `pthread_jit_write_protect_np`. Where the system cannot switch writing per thread, as in a virtual machine, as Linux. `sys_icache_invalidate` follows either way |
| macOS on Intel | as Linux |

The first machine also runs a self-test: Cranelift compiles `x + 1`,
the arena loads it, and it must return 42 for 41. When Cranelift does
not compile for the machine, or the system refuses a step, every machine
of the process logs `compiling to machine code is off` with the reason,
and the interpreter runs everything. A process under Windows' Arbitrary
Code Guard, or a Linux with SELinux's `deny_execmem`, gets this.

Cranelift runs with its verifier on, so IR it would not accept is refused,
not compiled; with stack probes inline; with frame pointers, so profilers
on Linux and macOS walk through compiled frames; and with no unwind
information. A method of up to `fast_above` instructions compiles with
`regalloc_algorithm=backtracking` and `opt_level=speed`, a longer one
with `single_pass` and `none`; the process makes each of the two
settings once.

**Speed.** The kernels of `tests/kernels.rs`, warm milliseconds a
repetition on the development machine, the median of three runs of one
release build alternating, with `FASTEMU_JIT=0` and with the default,
each pinned to one logical processor at high priority. The last column
is v0.2.0's compiled code, built and run the same way, its runs between
these:

| Kernel | Interpreted, ms | Compiled, ms | Compiled / interpreted | v0.2.0 compiled, ms |
| --- | ---: | ---: | ---: | ---: |
| `cpu.int` | 280.21 | 14.64 | 0.052 | 14.40 |
| `cpu.call` | 96.57 | 17.90 | 0.19 | 62.10 |
| `cpu.sieve` | 121.98 | 12.14 | 0.10 | 11.95 |
| `cpu.sort` | 136.05 | 14.07 | 0.10 | 19.79 |
| `cpu.actors` | 160.71 | 15.59 | 0.097 | 65.12 |
| `cpu.long` | 155.88 | 6.93 | 0.044 | 6.88 |
| `cpu.float` | 191.45 | 9.32 | 0.049 | 9.31 |
| `cpu.string` | 120.13 | 107.25 | 0.89 | 102.67 |
| `cpu.collections` | 133.94 | 115.24 | 0.86 | 112.78 |
| `mem.small` | 183.82 | 121.16 | 0.66 | 147.56 |
| `mem.arrays` | 43.71 | 38.34 | 0.88 | 29.64 |
| `mem.gc` | 2.96 | 2.73 | 0.92 | 2.57 |

`cpu.int`, `cpu.long` and `cpu.float` are loops of arithmetic on locals.
Their loop compiles in its first repetition and is entered from the
interpreter, and they run 19, 22 and 21 times faster. `cpu.sieve` and
`cpu.sort` are loops over an array, which compiled code reads and
writes in place with only the index checked, and run 10 times faster;
the heap sort's calls of `down`, which sifts an element down, go
direct.

`cpu.call` and `cpu.actors` are calls. Direct calls made them 3.5 and
4.2 times faster than v0.2.0's compiled code, which called every method
through the helper: `cpu.call`'s 2.67 million calls of `fib` take 6.7
ns each, against 23, and `cpu.actors`' million calls of `update`, whose
two classes of receivers alternate at one site, and half a million of
`super.update` take 10 ns each with their field work, against 43. Both
are still well behind HotSpot, which inlines small methods into their
callers. FastEmu's inlining does not reach them: `fib` calls itself,
and `update` is 79 bytes of bytecode, past the 35 that inline. In a
build that inlined up to 100 bytes, never kept, `update` and
`super.update` ran inside the loop and `cpu.actors` took 10.5 ms (9.7
to 16.2) against 21.7 (17.4 to 27.3), three runs each alternating on a
machine that other work loaded heavily.

The kernels that gain least spend their time in code that is the same
Rust code compiled or not. `cpu.string` and `cpu.collections` call
library natives, `StringBuffer`, `Hashtable` and `Vector`, on every
pass, and gain less from compiling than the other kernels: compiled
code saves the interpreter's instructions between the calls and the
selection of each method, but the natives themselves do the same work.
`mem.small`, `mem.arrays` and `mem.gc` allocate and collect. With the
allocation helpers (#130), against a build of v0.2.0, three runs each
alternating, pinned to one logical processor, `mem.small` takes 129 to
135 ms a repetition, the median of two sets, against 148 to 154, 13
percent less, and `mem.arrays` 26.4 to 28.6 against 27.3 to 31.1, 3 to 8
percent less. `mem.small`'s constructor was a direct call (#128), and
its `Object.<init>` only a count, which on its own took a sixth off its
time. Now the constructor runs inside the loop, inlined: against a build
of the direct calls, three runs each alternating, pinned to one logical
processor, `mem.small` takes 88.1 ms a repetition (86.7 to 88.8)
against 96.2 (90.7 to 97.5), 8 percent less, and 91.9 against 105.4 in
builds aligned to 64 bytes on both sides, which the machine's load
moved more. The other kernels took the same time as with direct calls
alone, within the machine's noise. What is left is the host's
allocation and the sweep's freeing of each body.

The library's leaves (#129) take the native frame off most of those
calls, in both modes. Against a build of the code before them, three
runs each alternating, pinned to one logical processor, `cpu.string`
takes 65.7 ms a repetition compiled against 78.3, 16 percent less, and
74.8 interpreted against 79.8, 6 percent less; `cpu.collections` 50.8
compiled against 61.8, 18 percent less, and 62.1 interpreted against
71.3, 13 percent less. Two earlier sets, before `removeElementAt` had
its leaf and with the machine under other load, gave 5 to 12 percent
less for `cpu.string` and 20 to 21 for `cpu.collections` compiled, and
16 to 21 and 11 to 22 percent less interpreted; the other kernels read
within their noise. What a leaf still costs from compiled code is the
helper around it: in a loop, `String.length` and `charAt` take 22 to 25
ns a call against 24 to 31 with the frame, where their own work is a
few. The methods of `Math` that compiled code computes in place cost
next to nothing: a loop of `Math.max` and `min` of `int` takes 0.8 ns a
call against 20.5 through the helper, and 25 interpreted, with the
leaf, against 28 to 31. Stick Fight, whose drawing calls them 63
thousand times a second from compiled code, now sends 13 thousand
native calls a second into the library instead of 78 thousand.

The memory kernels move with the machine's load more than the others:
in six runs of `mem.arrays` alone the same two builds read 36.81 ms
against v0.2.0's 48.92. The two columns of this build come from one
build, so the layout noise of [Where the time goes](#where-the-time-goes)
is the same on both sides; the interpreted column moves by up to 15
percent from build to build. Against v0.2.0's it read from 7 percent
less to 13 percent more in builds aligned to 64 bytes on both sides.
Every method of the kernels that runs compiles, and none leaves compiled
code at any instruction.

## Where the time goes

`cargo test -p fastemu-jvm --release --test kernels -- --ignored
--nocapture` runs the bench MIDlet's CPU and memory kernels, with the
bench's sizes, on the virtual machine alone. Warm milliseconds a
repetition on the development machine, the median of three runs pinned
to one processor, before and after the interpreter work of
[#77](https://github.com/fzn0x/FastEmu/issues/77), each built as the
repository built it then:

| Kernel | Before, ms | After, ms | After / before |
| --- | ---: | ---: | ---: |
| `cpu.int` | 465.61 | 270.73 | 0.58 |
| `cpu.call` | 165.16 | 80.88 | 0.49 |
| `cpu.sieve` | 170.84 | 110.70 | 0.65 |
| `cpu.sort` | 147.64 | 121.91 | 0.83 |
| `cpu.actors` | 177.11 | 140.35 | 0.79 |
| `cpu.long` | 206.57 | 146.62 | 0.71 |
| `cpu.float` | 225.10 | 169.58 | 0.75 |
| `cpu.string` | 132.88 | 108.63 | 0.82 |
| `cpu.collections` | 164.22 | 118.91 | 0.72 |
| `mem.small` | 236.60 | 161.10 | 0.68 |
| `mem.arrays` | 45.25 | 32.16 | 0.71 |
| `mem.gc` | 3.59 | 2.57 | 0.72 |

Where each kernel's time goes, from a sampler that read the virtual
machine's thread every 250 microseconds and sorted each sample by the
source line it fell in. Before is version 0.1, after is with #77. A
fused instruction does the work of two or three, so its share counts
locals, arithmetic and branches together.

| Kernel | After | Before |
| --- | --- | --- |
| `cpu.int` | fused instructions 41%, dispatch 36%, locals and stack 15%, arithmetic 4% | locals and stack 39%, dispatch 38%, arithmetic and branches 16% |
| `cpu.call` | calls and returns 69%, of which the class's initialization check 5%; dispatch 15%, fused 5% | calls and returns 78%, dispatch 12% |
| `cpu.sieve` | arrays 33%, dispatch 28%, fused 20%, locals and stack 11% | dispatch 52%, locals and stack 18%, arrays 12%, arithmetic 10% |
| `cpu.sort` | arrays 34%, dispatch 26%, locals and stack 17%, arithmetic 9%, fused 6% | dispatch 44%, arrays 19%, locals and stack 16%, arithmetic 9% |
| `cpu.actors` | fields 31%, calls and returns 24%, dispatch 13%, locals and stack 8% | calls and returns 41%, dispatch 20%, fields 20% |
| `cpu.long` | dispatch 39%, fused 30%, locals and stack 14%, arithmetic 13% | locals and stack 41%, dispatch 39%, arithmetic 16% |
| `cpu.float` | arithmetic 29%, fused 28%, dispatch 26%, locals and stack 10% | dispatch 38%, arithmetic 28%, locals and stack 23% |
| `cpu.string` | library natives 51%, the native call 15%, calls 11%, collection 7% | library natives 40%, calls 26%, the native call 17%, collection 6% |
| `cpu.collections` | lookups by name 30%, mostly `Vector`'s natives finding their own fields; monitors 11%, the native call 9%, library natives 8%, calls 7%, allocation 7% | lookups by name 26%, calls 21%, monitors 12%, the native call 12% |
| `mem.small` | allocation 31%, collection 14%, calls 12%, dispatch 8%, fields 7% | calls 31%, allocation 20%, dispatch 12%, collection 9%, the native call of `Object.<init>` 7% |
| `mem.arrays` | allocation 65%, collection 15% | allocation 49%, collection 20%, the array class looked up by name 13% |
| `mem.gc` | the collection, all of it: marking the live objects, then the sweep | marking 63%, measuring every live object again in the sweep 33% |

The loop kernels move by up to 15 percent between builds whose loop is
the same code, with where the loop lands next to the cache lines. Two
such builds measured `cpu.int` at 243.8 and 269.4 ms. So the numbers
above are those of one build, and another build of the same code can
differ by that much. To measure a change, build both sides with every
function on a 64-byte boundary:

```text
RUSTFLAGS="-C llvm-args=-align-all-functions=6" cargo test -p fastemu-jvm --release --test kernels --no-run
```

Aligned, the two builds above measured 257.2 and 257.8 ms, and agreed
within half a percent on every loop kernel, so what is left is the
change. 32-byte alignment did not hold the speed still. The shipped
builds are not aligned: it made every game show its first frame 2 to 5
ms later, about a tenth, `drawRGB` 4 percent slower, and the binaries 6
percent bigger.

What each step bought, measured on the kernels its code touches, over
several runs of each build:

- **Calls.** Frames named their method with an `Arc`, and a call and a
  return took eight atomic reference count operations. Method ids took
  `cpu.call` to 0.57 times its time, and `mem.small`, `cpu.string` and
  `cpu.collections` to about 0.8.
- **Locals.** A load copied the whole 16-byte slot just written as two
  4-byte stores, which the processor cannot forward: the hottest
  instruction of the integer loops waited on it. Typed loads and stores
  copy the value at the size it was written.
- **Dispatch.** Fused sequences run two or three instructions in one
  dispatch. With the typed loads and stores they took `cpu.int` to 0.63
  times its time and `cpu.sieve` to 0.81, and the `long`, `float` and
  `double` forms then took `cpu.float` to 0.87 and `cpu.long` to 0.93.
- **Allocation.** The empty `Object.<init>` without a native frame, the
  primitive array classes cached instead of looked up by name, and a
  sweep that measures only the objects with a payload: `mem.arrays`
  0.76, `mem.gc` 0.86, `mem.small` 0.96. Then a sweep that gathers its
  free list in its own pass, instead of sorting it or walking the slots
  again: `mem.gc` 0.85 and `mem.arrays` 0.91 more, both builds aligned.
- **Monitors.** The monitor table hashes handles with one multiply
  instead of SipHash: `cpu.collections` 0.87.

What is left:

- The interpreter loop keeps its program counter and stack top in
  memory, not in registers, because many of its cases call out and the
  compiler spills around those calls. A loop of only the simple
  instructions kept them in registers, but entering it cost more than
  it saved on calls, so it was not kept.
- `cpu.string` and `cpu.collections` spent most of their time in
  library natives: `Vector`'s natives looked up their field ids by class
  name on each call, and `StringBuffer.append` built a buffer for each
  argument. [#129](https://github.com/fzn0x/FastEmu/issues/129) looks
  the library's own members up once, appends in place and skips free
  monitors (see [The class library](#the-class-library)): against
  v0.2.0, the median of five runs of each, alternated and pinned to one
  processor, `cpu.string` took 72.9 against 103.9 ms compiled (0.70)
  and 78.7 against 109.5 interpreted (0.72), and `cpu.collections` 61.3
  against 112.5 (0.54) and 69.8 against 127.2 (0.55). What is left of a
  small native's cost is the call around it, its frame among it.
- Every call still pushes a frame and every instruction is a dispatch.
  Compiling busy methods to machine code is
  [#78](https://github.com/fzn0x/FastEmu/issues/78).
- The loops' speed depends on where the build puts them, as above.

## The class library

Every class, constant, constructor and method that
`docs/compat/api/cldc-java-lang.md`, `cldc-java-util.md` and
`cldc-java-io.md` list exists, with the listed descriptor and flags; a
unit test (`src/inventory.rs`) checks all 665 members against those files.
The behaviour follows the JDK wherever games can see it, and the
differential tests compare it with the JDK.

- **`java.lang`** (`src/lang`): `Object`, `Class` (`getName`, `forName`,
  `newInstance`, `isInstance`, `isAssignableFrom`, `isArray`,
  `isInterface`, `getResourceAsStream`), `String`, `StringBuffer` and
  `StringBuilder`, `Math`, `Integer`, `Long`, `Short`, `Byte`, `Boolean`,
  `Character`, `Float`, `Double` (parsing as Java does, and printing with
  the `FloatingDecimal` algorithm of Java before 19, which phones ran:
  `1e23` prints as `9.999999999999999E22`, where Java 19 and later print
  `1.0E23`), `Number`, `System`, `Runtime`, `Thread`, `Runnable`,
  `Throwable` and the exceptions, `ref.Reference` and `ref.WeakReference`.
  A few Java SE members that `javac --release 8` output or common code
  uses are there too (`StringBuilder`, `CharSequence`,
  `Integer.valueOf(int)` for autoboxing, `Math.pow`). `Thread` has no
  `stop`, `suspend` or `resume`, so a game's `Thread` subclass may declare
  its own.
- **`java.io`** (`src/io`): `InputStream`, `OutputStream`,
  `ByteArrayInputStream`, `ByteArrayOutputStream`, `DataInput`,
  `DataOutput`, `DataInputStream`, `DataOutputStream` (big-endian
  primitives, modified UTF-8 with the JDK's `UTFDataFormatException`
  messages), `Reader`, `Writer`, `InputStreamReader`,
  `OutputStreamWriter` and `PrintStream`.
- **`java.util`** (`src/util`): `Vector`, `Stack`, `Enumeration`,
  `Hashtable`, `Random`, `Date`, `TimeZone`, `Calendar`, and MIDP's
  `Timer` and `TimerTask`.

What natives and games can rely on:

- **Subclasses work.** Classes keep their protected fields where Java
  does (`Vector.elementData`, `ByteArrayOutputStream.buf`,
  `DataInputStream.in`, `Calendar.fields`), and every method reads them
  afresh. Wrappers (the data streams, readers, writers, `PrintStream`)
  call the wrapped stream's methods through virtual dispatch, and base
  classes call their own overridable methods as the JDK does
  (`InputStream.skip` reads through `read(byte[], int, int)`,
  `Random.nextInt` through `next(int)`, `PrintStream.print` through
  `write(byte[], int, int)` and `println(x)` through `print(x)` and then
  a write of its own for the line break, `Stack.push`, `pop`, `peek`,
  `empty` and `search` through `addElement`, `size`, `peek`, `elementAt`,
  `removeElementAt` and `lastIndexOf`, `Vector.removeElement` through
  `indexOf` and `removeElementAt`, `contains` and `indexOf(Object)`
  through `indexOf(Object, int)`, `Hashtable.put` through `rehash`), so a
  game's own stream, generator, list, table or calendar sees the same
  calls as on Java. An object of exactly the library's own class (a plain
  `ByteArrayInputStream` under a `DataInputStream`, a plain `Random`), or
  of a subclass that does not override the method called, takes a Rust
  fast path instead; `src/io/access.rs` is the byte-level access the
  wrappers share.
- **Collections.** The methods Java declares `synchronized` on `Vector`,
  `Stack` and `Hashtable` hold the object's monitor. `Hashtable` is the
  JDK's design bucket for bucket (11 buckets, chains with new entries
  first, rehash to `2n + 1` past a load of 0.75, enumeration from the last
  bucket down), so keys come out in Java's order and removing while
  enumerating behaves as there. Keys and elements are hashed and compared
  through their own `hashCode` and `equals`; strings, boxed numbers and
  objects that keep `Object`'s methods are hashed and compared in Rust
  (`src/util/keys.rs`).
- **The library's own members, looked up once.** What the collections'
  natives would find by name on every call (`Vector`'s three field ids,
  `Hashtable$Entry` and the enumeration classes, `Object`'s class and the
  selectors of `hashCode` and `equals`) is looked up the first time and
  kept in the machine's `VmState::library` (`util::Members`), since
  classes never unload. What a class is as a key (a string, a box and
  the slot of its `value`, or a class that keeps `Object`'s `hashCode`
  or `equals`) is worked out once per class and kept by class index.
- **A free monitor skipped.** A synchronized collection native whose
  body neither waits nor calls Java (`Vector.size`, `elementAt`,
  `addElement`, `removeElementAt` and the rest that only read and write
  the vector, `Hashtable.size`, `keys`, `clear`, an enumeration's
  `nextElement`) takes the monitor itself (`NativeClass::locking_method`,
  `Ctx::synchronized`), and runs without entering it when no thread owns
  it or waits for it or to enter it, or this thread owns it
  (`Ctx::may_skip_monitor`). Such a body keeps the VM lock throughout, so
  no other thread runs until it is done; entering and leaving the
  monitor around it would leave it as it was, so no thread can tell.
  `Hashtable.get`, `put`, `remove` and `containsKey` count as such a body
  when the key hashes in Rust and the table holds no key with an
  `equals` of its own (the table counts those as they come and go), and,
  for `put`, a rehash that may be due is the table's own. A monitor
  another thread holds, or one threads wait for, is entered as before,
  and the caller blocks. The methods' flags still say `synchronized`.
- **Leaves.** The natives games call most have a leaf beside their body
  (`NativeClass::leaf`): a plain function of the machine's state and the
  arguments that answers the result, or `None`, having changed nothing,
  where the call needs what only the body may do: throw, call Java,
  wait, grow an array, rehash. The interpreter's call and compiled code
  run the leaf first, without a native frame, and the body, with its
  frame, only when the leaf does not answer, so a call gives the same
  result, exception and trace either way, and both modes run the same
  code. The leaf's type keeps it to that: through `native::Leaf` it
  reaches neither the thread's frames nor anything that waits or calls
  Java, and it has no way to throw. A leaf that makes an object
  (`StringBuffer.toString`, a new `Hashtable` entry) or grows a buffer
  first asks the heap whether it would refuse it, as `Ctx::check_alloc`
  does, and the check after a native follows it as for any native: a
  collection the heap asked for runs there, and the heap is judged. The
  leaves: `Math.abs`, `max` and `min` of every kind; `String.length`,
  `charAt` and `indexOf(String)`; the `append` of a `String`, a `char`
  and an `int`, `length`, `charAt` and `toString` of `StringBuffer` and
  `StringBuilder`; `Vector.size`, `isEmpty`, `elementAt`,
  `removeElementAt` and `addElement` while the array has room;
  `Hashtable.get` and `put` under
  the rule above for a brief lookup, `put` of a new key only with no
  rehash due; and `intValue` and the constructor of `Integer`, `Short`
  and `Byte`. The synchronized ones answer only where the body would
  skip the monitor (`Leaf::may_skip_monitor`, for the calling thread), so
  a monitor another thread holds sends the call to the body, which
  blocks. A game's subclass that overrides one of these methods runs its
  own code, and its `super` call reaches the leaf.
- **`StringBuffer.append`** has one body per argument type, chosen when
  the class is built, and adds the text straight to the buffer: an
  `int`'s or `long`'s digits from a buffer on the stack, the characters
  of a `String`, a buffer (itself included) or a `char[]` from where they
  live. The capacity is checked against the heap before the text grows,
  as for every change to a buffer. `String`'s methods that take a string
  (`indexOf`, `startsWith`, `compareTo`, `concat`, ...) read it in place.
- **Encodings** (`src/charset`), under the names, aliases and historical
  names Java accepts (`SJIS`, `EUC_JP`, `UnicodeBig`, `ISO8859_2`,
  `Cp1251`, ...), ignoring case, `-`, `_` and `:`:
  - UTF-8, ISO-8859-1, US-ASCII, windows-1250, windows-1251,
    windows-1252, KOI8-R, the ISO-8859 parts Java has (2 to 9, 13, 15
    and 16; the JDK has no 10, 11 or 14 under those names) and UTF-16
    (`UTF-16` with a byte order mark, `UTF-16BE`, `UTF-16LE`,
    `x-UTF-16LE-BOM`) convert exactly as the JDK's charset does:
    unassigned bytes decode to U+FFFD, what a charset cannot encode
    becomes `?` (U+FFFD in UTF-16), and malformed UTF-8 and UTF-16 become
    as many U+FFFD as in Java (a surrogate in three bytes, or a sequence
    cut off at the end, is one). The ISO-8859 tables after part 2 come
    from encoding_rs, except part 9, which the WHATWG standard reads as
    windows-1254.
  - The multi-byte charsets of East Asia go through encoding_rs, whose
    WHATWG tables are the Microsoft code pages: `Shift_JIS` and
    `windows-31j` (code page 932), `EUC-JP`, `ISO-2022-JP`, `GBK` and
    `GB2312` (code page 936), `GB18030`, `Big5` (with the Hong Kong
    additions) and `EUC-KR` (code page 949). Text of the national
    standards converts as in Java, which the `Charsets` differential
    program checks; the vendor rows a strict Java charset rejects (NEC's
    circled numbers in `Shift_JIS`, the extra hangul of code page 949 in
    `EUC-KR`) decode instead of becoming U+FFFD, malformed bytes give the
    standard's count of U+FFFD, `GBK` encodes the euro sign as 0x80, and
    `ISO-2022-JP` writes halfwidth katakana as fullwidth ones, where Java
    switches to JIS X 0201. What a charset cannot encode becomes `?`.

  Every conversion that names no charset uses `microedition.encoding`:
  `new String(byte[])`, `getBytes()`, `InputStreamReader`,
  `OutputStreamWriter`, `PrintStream`, `ByteArrayOutputStream.toString()`
  and `System.out` itself. A name that is not one of these throws
  `UnsupportedEncodingException` where the API declares it.
- **Readers and writers** behave as on CLDC phones rather than as Java
  SE's buffered ones: `InputStreamReader` takes bytes from its stream
  only as it needs them for the characters asked for (and passes `mark`
  and `reset` to it), and `OutputStreamWriter` writes through at once.
  Each keeps its charset's state from one call to the next, as Java's
  do: a character split between reads waits for its last byte, `UTF-16`
  reads and writes its byte order mark once, and `ISO-2022-JP` keeps its
  shift state until the writer closes.
- **`PrintStream`** never throws `IOException`: a failure of the stream
  under it sets the flag `checkError` returns. `println(x)` holds the
  stream's monitor across its text and its line break, as Java's does,
  so lines two threads print never mix.
- **Time.** `System.currentTimeMillis`, `Date`, `Random()` and `Calendar`
  read the wall clock through `lang::system::current_time_millis`;
  `Timer` schedules on the run time (see [Run time](#run-time)).
  `Random` is the javadoc's 48-bit generator, so seeded sequences match
  every phone. `Calendar` behaves as Java's lenient `GregorianCalendar`
  (proleptic: no Julian dates before 1582), with weeks from Sunday as in
  the US locale. `TimeZone` has GMT,
  UTC and custom `GMT+hh:mm` zones, gives GMT for an ID it does not know,
  and defaults to the host's zone, with the host's daylight saving rules
  (from the jiff crate), under the `GMT+hh:mm` ID of its standard offset
  so the host's zone name never reaches the game.
- **`Timer`** runs its tasks on a Java thread of its own, `Timer-n`, with
  a Rust body. A task that throws is reported as uncaught and cancelled,
  and the timer goes on with its other tasks, as J2ME Loader does; on
  Java SE the whole timer would end. Tasks are due on the run time, so a
  pause neither runs them nor leaves late runs to catch up on: a
  fixed-rate task goes on at its rate after the resume. A `Date` passed
  to `schedule` counts from the wall time now, and
  `scheduledExecutionTime` is wall time (the wall time the machine
  started at, plus the run time, plus the pauses so far), so the
  javadoc's check `currentTimeMillis() - scheduledExecutionTime()` stays
  small after a pause. A timer the game drops ends its thread once it has
  no task left, at the first collection after the drop, as on Java SE and
  in J2ME Loader, whose `Timer` ends its thread from a finalizer.

## Testing

- Unit tests sit next to the code.
- `tests/differential.rs` compiles the programs in `tests/java/` with
  `javac --release 8`, runs each on the installed JDK and on FastEmu, and
  compares their output. Without a JDK the tests pass with a note,
  unless `FASTEMU_REQUIRE_JAVA=1` is set. The class library has one
  program per area (`Vectors`, `Hashtables`, `RandomSequences`,
  `CalendarFields`, `Timers`, `DataStreams`, `Readers`, `PrintStreams`,
  `Charsets`), each with game subclasses of the library classes. Java
  source files are UTF-8.
- `src/inventory.rs` checks the class library against the API inventory
  in `docs/compat/api`, and `tests/encoding.rs` that the encoding setting
  reaches every implicit conversion.
- `tests/old_bytecode.rs` runs `jsr`/`ret` and a version 45.3 class built
  with the small assembler in `tests/support`.
- `tests/stack_maps.rs` runs methods with one stack map of each format,
  with two, and with bytes that are no map: all run as without one.
- `tests/type_check.rs` checks every method of the differential programs
  and of the kernels, with their maps as javac wrote them and rewritten
  in the CLDC format, and then mutations of them: bit flips, tags, local
  indices, branches, limits and handlers, seeded, which are refused or
  pass and never panic. An ignored test runs as many rounds as
  `FASTEMU_MUTATIONS` says, a million in 11 seconds in release. The unit
  tests in `src/typecheck`
  cover each format rule, each instruction group and each refusal.
  `crates/fastemu-midp/tests/type_check_games.rs`, ignored too, checks the
  games in `FASTEMU_GAMES_DIR`.
- `tests/bad_bytecode.rs` runs methods a damaged or crafted class could
  hold: bad stack heights and constant pool operands, returns of the
  wrong width (called a thousand times, so a leak shows), virtual calls
  on an object of another class, and a thread that throws a plain
  `Object`.
- `tests/class_limits.rs` loads deep array names, long chains of classes
  and of interfaces in both load orders and a 40 layer interface diamond,
  each under a deadline, on a VM thread.
- `tests/native_api.rs` covers this page's API: native classes extended
  by bytecode, threads, posted tasks, global roots, waiting, pause,
  resume and stop, diagnostics.
- `tests/nested_budget.rs` checks that a native that calls a short Java
  loop again and again reaches safepoints, where a pause parks it.
- `tests/jit_counts.rs` checks when a method becomes hot: at its
  thousandth call, from bytecode or from native code, once its loop ran
  the safepoint budget out twice, and at its first call when eager.
- The tests of `src/jit` run assembled methods compiled and interpreted
  and compare them: arithmetic at its edges, divisions by 0 and by -1,
  both switches and the stack instructions on `long`s. They also enter a
  loop from the interpreter, pause and stop a compiled loop, and make a
  helper panic, which ends only its own game. Compiled code makes the
  arrays of an allocation loop itself, and only those that find a
  collection asked for go to the interpreter's path; `new` of an
  abstract class throws `InstantiationError` compiled too; and a panic
  in an allocation helper ends only its own game. With the compile
  thread held, a long method answers from the interpreter while its job
  waits and from compiled code once it is installed, a machine freed
  with jobs waiting frees them and its methods at once, and a loop
  pauses and stops while its compile waits and after its code takes
  over.
- `tests/jit_agree.rs` writes a Java program from a seed, of methods of
  arithmetic, conversions, compares, loops, switches and divisions that
  may throw, and runs it on the JDK, interpreted, with every method
  compiled at its first call, and compiled at its second call, waiting
  for its code or with the code made on the compile thread. The outputs
  must match.
  `FASTEMU_AGREE_SEED` and `FASTEMU_AGREE_METHODS` make another run.
- `tests/jit_paths.rs` runs the programs in `tests/jit_java/` on the
  JDK, interpreted, compiled once hot, compiled at the first call, and
  compiled once hot on the compile thread while the program goes on:
  fields, statics and arrays of every type, calls of every kind,
  natives, synchronized methods, allocation, casts, throws, monitors,
  and the exceptions their checks throw; and the library's leaves with
  every way back to their natives' bodies (bad indices, `null`, a full
  array, a rehash, a key with its own `equals`, subclasses that override,
  a vector and a table another thread holds), and `Math` on NaN, -0.0
  and the smallest values. The five outputs must match.
  It also changes methods of the programs and of the kernels at random,
  and runs each one the type check still accepts interpreted and
  compiled; both must print and end the same. `FASTEMU_CRAFTED` runs
  more of them.
- `tests/jit_rules.rs` checks that compiled code keeps the machine's
  rules: a pause and a stop reach a compiled loop that calls and
  allocates, a collection from a callee keeps and frees what the
  interpreter does, the frame limit and eight exceptions give the same
  traces, a native's panic ends only its machine, deep recursions fit
  the stacks of Java and host threads, `OutOfMemoryError` comes at the
  same allocation, of plain objects, buffers with their payload and
  arrays of every type, with the heap's counts the same after it, the
  collections a compiled allocation loop runs free and keep the same
  objects at the same points, and those of a loop of library leaves that
  make strings and table entries, and past the code limit nothing
  compiles.
  With `FASTEMU_JIT=eager`, the heap limit tests of this crate and the
  memory limit tests of `fastemu-midp` check that the methods they ran
  compiled.
- Every test runs in either mode: `FASTEMU_JIT=0` interprets everything,
  and `FASTEMU_JIT=eager FASTEMU_JIT_STRICT=1` compiles every method at
  its first call where the check lets it. CI runs the emulator crates'
  tests interpreted and the virtual machine's and MIDP's tests compiled,
  on Linux, Windows and macOS, and both on arm64 Linux.
- `tests/timing.rs` measures how late sleeps and timed waits wake (run
  it with `--nocapture`) and how quickly an interrupt or a stop ends
  them.
- `tests/thread_activity.rs` runs the programs in `tests/activity_java/`
  and checks what `Vm::activity` counts: threads that sleep, wait or
  join leave the machine idle, a spinning thread never does, threads
  that block each other on monitors, on taking a monitor back after
  `wait` or on a class initializer wait for a lock, a wait outside the
  lock counts only when marked, and a posted task keeps the machine
  busy.
- `tests/heap_limits.rs` runs the programs in `tests/heap_java/` on a
  256 KiB heap. Each fills memory through natives (`String.concat`,
  `StringBuffer.append`, kept exceptions, including ones a native or
  the interpreter throws, resource streams, arrays, interned strings,
  thread names) and must end in `OutOfMemoryError`
  within a few times the heap, in the thread that ran the native. Three
  cases with two threads keep data over the limit and check that a
  thread that allocates nothing, or only sleeps and wakes, never gets
  the error.
- `tests/output_limits.rs` runs the programs in `tests/output_java/`
  and checks output without a line break, long log lines, the diagnostic
  limit and its name cut, and the posted task limit, from a host thread
  and from a native.
- `tests/bench.rs` is the benchmark: a plain loop, static calls and
  `StringBuffer.append`.
- `tests/kernels.rs` runs the bench MIDlet's CPU and memory kernels on
  the virtual machine alone: at scale 1 each must give HotSpot's answer,
  also compiled, where each method that runs compiles and never leaves
  compiled code, and an ignored test times them as the bench does.
- `tests/java/Fused.java` runs every fused sequence at the edges of its
  operands (shifts by 0, 31, 32, 33 and -1, `MIN_VALUE`, NaN compares)
  against the JDK.
