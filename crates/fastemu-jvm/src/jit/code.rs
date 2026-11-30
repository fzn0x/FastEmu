//! Executable memory for compiled code.
//!
//! One arena serves every machine of the process. It reserves address
//! space once, with nothing in it usable, and hands out chunks of whole
//! pages. Code is copied in while its pages are writable and not
//! executable, then they become executable and not writable, and stay so
//! until the chunk is freed. A freed chunk is made inaccessible before it
//! goes back to the arena, so its pages are never executable while they
//! hold other bytes. On macOS on arm64, where the system can, it keeps
//! that rule for each thread instead: the arena is mapped once with
//! `MAP_JIT`, and the thread that copies code in makes the arena writable
//! for itself alone while it does.
//!
//! On arm64 a thread that runs code another thread loaded synchronizes its
//! instructions first, as Arm's architecture asks: see
//! [`sync_instructions`].
//!
//! When the system refuses any of it, or the arena's self-test does not
//! run, no code is compiled and the interpreter runs everything.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;

use super::isa;

/// The address space the arena reserves. Nothing of it is memory until a
/// chunk is handed out.
const RESERVE: usize = 256 << 20;

/// A step of mapping code, which a test makes fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Cranelift's setup for this machine.
    Isa,
    /// Reserving the arena's address space.
    Reserve,
    /// Making a chunk's pages writable.
    Write,
    /// Making them executable.
    Execute,
    /// Running the self-test function.
    Run,
}

/// A range of address space for code, with the chunks handed out of it.
pub(crate) struct Arena {
    /// The first byte of the reservation.
    base: usize,
    /// Bytes reserved, a multiple of `page`.
    len: usize,
    /// The system's page size.
    page: usize,
    chunks: Mutex<Chunks>,
    /// Set when the system refused a step after the arena was made: no
    /// more code is loaded.
    refused: AtomicBool,
    /// The step a test makes fail.
    fail: Option<Step>,
}

/// What the arena has handed out.
struct Chunks {
    /// Bytes from `base` handed out at least once.
    used: usize,
    /// Freed chunks, as offsets and lengths, handed out again first.
    free: Vec<(usize, usize)>,
}

/// Code loaded into the arena. Dropping it gives its pages back.
pub(crate) struct Chunk<'a> {
    arena: &'a Arena,
    offset: usize,
    len: usize,
}

impl Chunk<'_> {
    /// The address of the code's first byte.
    pub(crate) fn entry(&self) -> usize {
        self.arena.base + self.offset
    }
}

impl Drop for Chunk<'_> {
    fn drop(&mut self) {
        self.arena.give_back(self.offset, self.len);
    }
}

/// The chunks loaded so far in the process, counted once each is in place
/// and its caches are flushed, before its address leaves [`Arena::load`].
#[cfg(target_arch = "aarch64")]
static LOADED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(target_arch = "aarch64")]
mod seen {
    // The initializer is `const` already; see `descriptor::counts` for why
    // Clippy asks for it on Android.
    #![cfg_attr(target_os = "android", allow(clippy::missing_const_for_thread_local))]

    thread_local! {
        /// [`super::LOADED`] when this thread last synchronized its
        /// instructions.
        pub(super) static SEEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
}

/// Makes this thread see the code other threads loaded, as Arm's
/// architecture asks of a core that runs code another core wrote: after
/// the writer's cache maintenance, which [`Arena::load`] did, a context
/// synchronization event on the core that runs it, an `isb`. A thread
/// calls this before it runs compiled code that may be new to it: when it
/// enters compiled code, and when a helper returns to compiled code, since
/// the helper may have filled a call site's cell, or taken the VM lock
/// after another thread filled one. It synchronizes only when a chunk was
/// loaded since its last time, so otherwise it is a load and a compare.
/// Other machines keep instruction fetches coherent with stores, and do
/// nothing here.
#[inline]
pub(crate) fn sync_instructions() {
    #[cfg(target_arch = "aarch64")]
    {
        let loaded = LOADED.load(Ordering::Acquire);
        seen::SEEN.with(|seen| {
            if seen.get() != loaded {
                // SAFETY: `isb` only flushes this core's pipeline, so the
                // instructions it fetches next are read again from memory;
                // it touches no memory, stack or flags.
                unsafe { std::arch::asm!("isb", options(nostack, preserves_flags)) };
                seen.set(loaded);
            }
        });
    }
}

#[cfg(test)]
mod inject {
    // The initializer is `const` already; see `descriptor::counts` for why
    // Clippy asks for it on Android.
    #![cfg_attr(target_os = "android", allow(clippy::missing_const_for_thread_local))]

    thread_local! {
        /// The step that fails for machines this test thread makes.
        pub(super) static FAIL: std::cell::Cell<Option<super::Step>> =
            const { std::cell::Cell::new(None) };
    }
}
#[cfg(test)]
use inject::FAIL;

/// The process's arena, made and tested on the first call, or why there
/// is none.
pub(crate) fn arena() -> Result<&'static Arena, String> {
    #[cfg(test)]
    if let Some(step) = FAIL.get() {
        let arena = Arena::new(1 << 20, Some(step))?;
        return Ok(Box::leak(Box::new(arena)));
    }
    static ARENA: OnceLock<Result<Arena, String>> = OnceLock::new();
    match ARENA.get_or_init(|| Arena::new(RESERVE, None)) {
        Ok(arena) => Ok(arena),
        Err(why) => Err(why.clone()),
    }
}

impl Arena {
    /// Reserves `len` bytes and runs the self-test in them.
    pub(crate) fn new(len: usize, fail: Option<Step>) -> Result<Arena, String> {
        let page = os::page_size();
        let len = len.div_ceil(page) * page;
        if fail == Some(Step::Reserve) {
            return Err(refused(Step::Reserve, "a test"));
        }
        let base = os::reserve(len).map_err(|e| refused(Step::Reserve, &e))?;
        let arena = Arena {
            base,
            len,
            page,
            chunks: Mutex::new(Chunks {
                used: 0,
                free: Vec::new(),
            }),
            refused: AtomicBool::new(false),
            fail,
        };
        // A failed test drops the arena, which gives its address space back.
        arena.self_test()?;
        Ok(arena)
    }

    /// Compiles `fn(x: i32) -> i32 { x + 1 }`, loads it and runs it.
    fn self_test(&self) -> Result<(), String> {
        if self.fail == Some(Step::Isa) {
            return Err(refused(Step::Isa, "a test"));
        }
        let isa = isa::host()?;
        let code = isa::add_one(&*isa)?;
        let chunk = self.load(&code)?;
        let ptr = std::ptr::with_exposed_provenance::<u8>(chunk.entry());
        // SAFETY: the chunk holds the code Cranelift made for
        // `fn(i32) -> i32` in the host's default calling convention, which
        // is C's, and its pages are executable while `chunk` lives. The
        // function reads and writes nothing but its registers.
        let add_one = unsafe { std::mem::transmute::<*const u8, extern "C" fn(i32) -> i32>(ptr) };
        let got = add_one(41);
        if got != 42 || self.fail == Some(Step::Run) {
            return Err(format!(
                "the self-test of compiled code returned {got}, not 42"
            ));
        }
        Ok(())
    }

    /// The bytes of address space code of `len` bytes takes: whole pages.
    pub(crate) fn pages(&self, len: usize) -> usize {
        len.max(1).div_ceil(self.page) * self.page
    }

    /// Copies `code` into a chunk of its own and makes it executable.
    pub(crate) fn load(&self, code: &[u8]) -> Result<Chunk<'_>, String> {
        if self.refused.load(Ordering::Relaxed) {
            return Err("the system refused executable memory before".to_owned());
        }
        let len = self.pages(code.len());
        let offset = self.take(len)?;
        // From here on the chunk goes back to the arena if a step fails.
        let chunk = Chunk {
            arena: self,
            offset,
            len,
        };
        let start = chunk.entry();
        let step = if self.fail == Some(Step::Write) {
            Err(refused(Step::Write, "a test"))
        } else {
            os::write(start, len, code).map_err(|e| refused(Step::Write, &e))
        }
        .and_then(|()| {
            if self.fail == Some(Step::Execute) {
                Err(refused(Step::Execute, "a test"))
            } else {
                os::seal(start, len).map_err(|e| refused(Step::Execute, &e))
            }
        });
        if let Err(why) = step {
            self.refused.store(true, Ordering::Relaxed);
            return Err(why);
        }
        os::flush(start, code.len());
        // Counted after the flush and before the chunk's address leaves
        // here, so a thread that has the address sees the count too.
        #[cfg(target_arch = "aarch64")]
        LOADED.fetch_add(1, Ordering::Release);
        Ok(chunk)
    }

    /// Hands out `len` bytes of address space, a freed chunk first.
    fn take(&self, len: usize) -> Result<usize, String> {
        let mut chunks = self.chunks.lock();
        if let Some(i) = chunks.free.iter().position(|&(_, n)| n >= len) {
            let (offset, n) = chunks.free[i];
            if n == len {
                chunks.free.swap_remove(i);
            } else {
                chunks.free[i] = (offset + len, n - len);
            }
            return Ok(offset);
        }
        if self.len - chunks.used < len {
            return Err("the arena of compiled code is full".to_owned());
        }
        let offset = chunks.used;
        chunks.used += len;
        Ok(offset)
    }

    /// Makes a chunk inaccessible and keeps it for the next one.
    fn give_back(&self, offset: usize, len: usize) {
        if os::retire(self.base + offset, len).is_err() {
            // The pages keep what they hold, so they are never handed out
            // again.
            return;
        }
        let mut chunks = self.chunks.lock();
        chunks.free.push((offset, len));
        // Neighbours join, so a large chunk fits where small ones were.
        chunks.free.sort_unstable();
        let mut joined: Vec<(usize, usize)> = Vec::with_capacity(chunks.free.len());
        for &(o, n) in &chunks.free {
            match joined.last_mut() {
                Some((lo, ln)) if *lo + *ln == o => *ln += n,
                _ => joined.push((o, n)),
            }
        }
        chunks.free = joined;
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        os::release(self.base, self.len);
    }
}

/// The message of a refused step.
fn refused(step: Step, why: &str) -> String {
    let what = match step {
        Step::Isa => "setting up Cranelift",
        Step::Reserve => "reserving address space for code",
        Step::Write => "making code memory writable",
        Step::Execute => "making code memory executable",
        Step::Run => "running the self-test",
    };
    format!("the system refused {what}: {why}")
}

#[cfg(windows)]
mod os {
    //! VirtualAlloc reserves and commits, VirtualProtect seals, and
    //! FlushInstructionCache follows every change to code, as
    //! VirtualProtect's documentation asks.

    use std::ffi::c_void;
    use std::ptr;

    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_NOACCESS,
        PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    fn last_error(call: &str) -> String {
        // SAFETY: reads the calling thread's last error; no arguments.
        let code = unsafe { GetLastError() };
        format!("{call} failed with error {code}")
    }

    fn at(addr: usize) -> *mut c_void {
        ptr::with_exposed_provenance_mut(addr)
    }

    pub(super) fn page_size() -> usize {
        let mut info = SYSTEM_INFO::default();
        // SAFETY: GetSystemInfo fills the struct it is given.
        unsafe { GetSystemInfo(&raw mut info) };
        info.dwPageSize as usize
    }

    pub(super) fn reserve(len: usize) -> Result<usize, String> {
        // SAFETY: asks for fresh address space anywhere; nothing is read
        // or written.
        let p = unsafe { VirtualAlloc(ptr::null(), len, MEM_RESERVE, PAGE_NOACCESS) };
        if p.is_null() {
            return Err(last_error("VirtualAlloc"));
        }
        Ok(p.expose_provenance())
    }

    pub(super) fn write(start: usize, len: usize, code: &[u8]) -> Result<(), String> {
        // SAFETY: commits the chunk's pages of the arena's own
        // reservation, which no other chunk covers.
        let p = unsafe { VirtualAlloc(at(start), len, MEM_COMMIT, PAGE_READWRITE) };
        if p.is_null() {
            return Err(last_error("VirtualAlloc"));
        }
        // SAFETY: the chunk's `len` bytes from `start` are committed and
        // writable, `code` is no longer, and nothing else refers to them.
        unsafe { ptr::copy_nonoverlapping(code.as_ptr(), p.cast::<u8>(), code.len()) };
        Ok(())
    }

    pub(super) fn seal(start: usize, len: usize) -> Result<(), String> {
        let mut old: PAGE_PROTECTION_FLAGS = 0;
        // SAFETY: changes the protection of the chunk's committed pages.
        let ok = unsafe { VirtualProtect(at(start), len, PAGE_EXECUTE_READ, &raw mut old) };
        if ok == 0 {
            return Err(last_error("VirtualProtect"));
        }
        Ok(())
    }

    pub(super) fn flush(start: usize, len: usize) {
        // SAFETY: flushes the instruction cache over the chunk's pages of
        // this process.
        unsafe { FlushInstructionCache(GetCurrentProcess(), at(start), len) };
    }

    pub(super) fn retire(start: usize, len: usize) -> Result<(), String> {
        // SAFETY: decommits the chunk's pages; no code runs in them and
        // nothing refers to them any more.
        let ok = unsafe { VirtualFree(at(start), len, MEM_DECOMMIT) };
        if ok == 0 {
            return Err(last_error("VirtualFree"));
        }
        Ok(())
    }

    pub(super) fn release(base: usize, _len: usize) {
        // SAFETY: frees the whole reservation, which nothing uses once
        // the arena is dropped.
        unsafe { VirtualFree(at(base), 0, MEM_RELEASE) };
    }
}

#[cfg(all(unix, not(all(target_vendor = "apple", target_arch = "aarch64"))))]
mod os {
    //! mmap reserves, mprotect makes pages writable and then executable,
    //! and a fresh inaccessible mapping over a chunk frees it. Linux,
    //! Android and macOS on x86_64.

    use std::ffi::c_void;
    use std::ptr;

    fn errno(call: &str) -> String {
        format!("{call} failed: {}", std::io::Error::last_os_error())
    }

    fn at(addr: usize) -> *mut c_void {
        ptr::with_exposed_provenance_mut(addr)
    }

    /// Anonymous private memory that takes no swap until it is used.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const FLAGS: libc::c_int = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const FLAGS: libc::c_int = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;

    pub(super) fn page_size() -> usize {
        // SAFETY: sysconf reads a constant of the system.
        let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        usize::try_from(n).unwrap_or(4096)
    }

    pub(super) fn reserve(len: usize) -> Result<usize, String> {
        // SAFETY: maps fresh inaccessible memory anywhere.
        let p = unsafe { libc::mmap(ptr::null_mut(), len, libc::PROT_NONE, FLAGS, -1, 0) };
        if p == libc::MAP_FAILED {
            return Err(errno("mmap"));
        }
        Ok(p.expose_provenance())
    }

    pub(super) fn write(start: usize, len: usize, code: &[u8]) -> Result<(), String> {
        // SAFETY: changes the protection of the chunk's pages of the
        // arena's own mapping, which no other chunk covers.
        if unsafe { libc::mprotect(at(start), len, libc::PROT_READ | libc::PROT_WRITE) } != 0 {
            return Err(errno("mprotect"));
        }
        // SAFETY: the chunk's `len` bytes from `start` are writable,
        // `code` is no longer, and nothing else refers to them.
        unsafe { ptr::copy_nonoverlapping(code.as_ptr(), at(start).cast::<u8>(), code.len()) };
        Ok(())
    }

    pub(super) fn seal(start: usize, len: usize) -> Result<(), String> {
        // SAFETY: as in `write`; the pages stop being writable.
        if unsafe { libc::mprotect(at(start), len, libc::PROT_READ | libc::PROT_EXEC) } != 0 {
            return Err(errno("mprotect"));
        }
        Ok(())
    }

    #[cfg(target_arch = "aarch64")]
    pub(super) fn flush(start: usize, len: usize) {
        super::flush_aarch64(start, len);
    }

    #[cfg(not(target_arch = "aarch64"))]
    pub(super) fn flush(_start: usize, _len: usize) {
        // x86_64 keeps instruction fetches coherent with stores.
    }

    pub(super) fn retire(start: usize, len: usize) -> Result<(), String> {
        // SAFETY: maps fresh inaccessible pages over the chunk, which
        // drops what it held; no code runs in it and nothing refers to it.
        let p = unsafe {
            libc::mmap(
                at(start),
                len,
                libc::PROT_NONE,
                FLAGS | libc::MAP_FIXED,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(errno("mmap"));
        }
        Ok(())
    }

    pub(super) fn release(base: usize, len: usize) {
        // SAFETY: unmaps the whole arena, which nothing uses once it is
        // dropped.
        unsafe { libc::munmap(at(base), len) };
    }
}

#[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
mod os {
    //! macOS on Apple silicon, in one of two ways, chosen once when the
    //! arena is reserved.
    //!
    //! Where the system switches write protection per thread, one
    //! `MAP_JIT` mapping, readable, writable and executable, in which each
    //! thread is either allowed to write or to run, never both. The thread
    //! that loads code turns writing on for itself with
    //! `pthread_jit_write_protect_np(0)`, copies and turns it off, as
    //! Apple's guide to porting just-in-time compilers asks. The
    //! protection of the mapping never changes, so a freed chunk only goes
    //! back to the arena.
    //!
    //! Where it does not, as in a virtual machine, the arena works as on
    //! Linux: mmap reserves, mprotect makes a chunk's pages writable and
    //! then executable, and a fresh inaccessible mapping frees it.
    //!
    //! Either way the instruction cache over a chunk is invalidated after
    //! the copy.

    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};

    unsafe extern "C" {
        // libkern/OSCacheControl.h
        fn sys_icache_invalidate(start: *mut c_void, len: libc::size_t);
    }

    /// Whether the arena is a `MAP_JIT` mapping, written with writing
    /// switched on per thread. Set once, before any chunk exists.
    static PER_THREAD: AtomicBool = AtomicBool::new(false);

    fn per_thread() -> bool {
        PER_THREAD.load(Ordering::Relaxed)
    }

    fn errno(call: &str) -> String {
        format!("{call} failed: {}", std::io::Error::last_os_error())
    }

    fn at(addr: usize) -> *mut c_void {
        ptr::with_exposed_provenance_mut(addr)
    }

    pub(super) fn page_size() -> usize {
        // SAFETY: sysconf reads a constant of the system.
        let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        usize::try_from(n).unwrap_or(16384)
    }

    pub(super) fn reserve(len: usize) -> Result<usize, String> {
        // SAFETY: asks whether this thread can switch writing on and off.
        let supported = unsafe { libc::pthread_jit_write_protect_supported_np() } != 0;
        if supported {
            let prot = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
            let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_JIT;
            // SAFETY: maps fresh memory anywhere. With `MAP_JIT` no thread
            // can write it and run it at once.
            let p = unsafe { libc::mmap(ptr::null_mut(), len, prot, flags, -1, 0) };
            if p == libc::MAP_FAILED {
                return Err(errno("mmap with MAP_JIT"));
            }
            PER_THREAD.store(true, Ordering::Relaxed);
            return Ok(p.expose_provenance());
        }
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON;
        // SAFETY: maps fresh inaccessible memory anywhere.
        let p = unsafe { libc::mmap(ptr::null_mut(), len, libc::PROT_NONE, flags, -1, 0) };
        if p == libc::MAP_FAILED {
            return Err(errno("mmap"));
        }
        PER_THREAD.store(false, Ordering::Relaxed);
        Ok(p.expose_provenance())
    }

    pub(super) fn write(start: usize, len: usize, code: &[u8]) -> Result<(), String> {
        if per_thread() {
            // SAFETY: lets this thread write the arena and not run it; it
            // runs no code of the arena until writing is off again below.
            unsafe { libc::pthread_jit_write_protect_np(0) };
        } else {
            // SAFETY: changes the protection of the chunk's pages of the
            // arena's own mapping, which no other chunk covers.
            let r = unsafe { libc::mprotect(at(start), len, libc::PROT_READ | libc::PROT_WRITE) };
            if r != 0 {
                return Err(errno("mprotect"));
            }
        }
        // SAFETY: the chunk from `start` is at least `code.len()` bytes of
        // the arena, writable for this thread now, and nothing else
        // refers to it.
        unsafe { ptr::copy_nonoverlapping(code.as_ptr(), at(start).cast::<u8>(), code.len()) };
        if per_thread() {
            // SAFETY: lets this thread run the arena again and not write it.
            unsafe { libc::pthread_jit_write_protect_np(1) };
        }
        Ok(())
    }

    pub(super) fn seal(start: usize, len: usize) -> Result<(), String> {
        if per_thread() {
            // Writing is off for this thread again, and was never on for
            // any other.
            return Ok(());
        }
        // SAFETY: as in `write`; the pages stop being writable.
        if unsafe { libc::mprotect(at(start), len, libc::PROT_READ | libc::PROT_EXEC) } != 0 {
            return Err(errno("mprotect"));
        }
        Ok(())
    }

    pub(super) fn flush(start: usize, len: usize) {
        // SAFETY: invalidates the instruction cache over the chunk.
        unsafe { sys_icache_invalidate(at(start), len) };
    }

    pub(super) fn retire(start: usize, len: usize) -> Result<(), String> {
        if per_thread() {
            return Ok(());
        }
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED;
        // SAFETY: maps fresh inaccessible pages over the chunk, which
        // drops what it held; no code runs in it and nothing refers to it.
        let p = unsafe { libc::mmap(at(start), len, libc::PROT_NONE, flags, -1, 0) };
        if p == libc::MAP_FAILED {
            return Err(errno("mmap"));
        }
        Ok(())
    }

    pub(super) fn release(base: usize, len: usize) {
        // SAFETY: unmaps the whole arena, which nothing uses once it is
        // dropped.
        unsafe { libc::munmap(at(base), len) };
    }
}

/// Makes the instruction cache see code just stored, as LLVM's
/// `__clear_cache` does on arm64: cleans the data cache lines to the point
/// of unification unless the system says it need not (`CTR_EL0.IDC`),
/// invalidates the instruction cache lines unless it need not
/// (`CTR_EL0.DIC`), and synchronizes this core. The pages were never
/// executable while they held other bytes, so no other core holds stale
/// instructions for them, and a core that runs the code synchronizes its
/// own instructions first, in [`sync_instructions`].
#[cfg(all(unix, target_arch = "aarch64", not(target_vendor = "apple")))]
fn flush_aarch64(start: usize, len: usize) {
    use std::arch::asm;

    let end = start + len;
    let ctr: u64;
    // SAFETY: reads the cache type register, which user code may read.
    unsafe { asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack, preserves_flags)) };
    if (ctr >> 28) & 1 == 0 {
        let line = 4usize << ((ctr >> 16) & 15);
        let mut addr = start & !(line - 1);
        while addr < end {
            // SAFETY: cleans a data cache line of the chunk, which is
            // mapped and readable.
            unsafe { asm!("dc cvau, {}", in(reg) addr, options(nostack, preserves_flags)) };
            addr += line;
        }
    }
    // SAFETY: a barrier; it touches no memory of its own.
    unsafe { asm!("dsb ish", options(nostack, preserves_flags)) };
    if (ctr >> 29) & 1 == 0 {
        let line = 4usize << (ctr & 15);
        let mut addr = start & !(line - 1);
        while addr < end {
            // SAFETY: invalidates an instruction cache line of the chunk.
            unsafe { asm!("ic ivau, {}", in(reg) addr, options(nostack, preserves_flags)) };
            addr += line;
        }
        // SAFETY: a barrier.
        unsafe { asm!("dsb ish", options(nostack, preserves_flags)) };
    }
    // SAFETY: synchronizes this core's instruction stream.
    unsafe { asm!("isb sy", options(nostack, preserves_flags)) };
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use fastemu_core::{LogLevel, LogLine};

    use super::*;
    use crate::{JitConfig, JitMode, MemorySource, Value, Vm, VmConfig};

    const SMALL: usize = 1 << 20;

    /// Runs the code of `fn(i32) -> i32` in `chunk` on `x`.
    fn call(chunk: &Chunk<'_>, x: i32) -> i32 {
        let ptr = std::ptr::with_exposed_provenance::<u8>(chunk.entry());
        // SAFETY: the tests load only `isa::add_one`'s code, a
        // `fn(i32) -> i32` in C's calling convention, executable while
        // the chunk lives.
        let f = unsafe { std::mem::transmute::<*const u8, extern "C" fn(i32) -> i32>(ptr) };
        f(x)
    }

    fn add_one() -> Vec<u8> {
        let isa = isa::host().expect("Cranelift compiles for this machine");
        isa::add_one(&*isa).expect("the function compiles")
    }

    #[test]
    fn this_machine_runs_compiled_code() {
        let arena = arena().expect("this machine allows executable memory");
        let chunk = arena.load(&add_one()).expect("the code loads");
        assert_eq!(call(&chunk, 1), 2);
        assert_eq!(call(&chunk, i32::MAX), i32::MIN);
    }

    #[test]
    fn freed_chunks_are_handed_out_again() {
        let arena = Arena::new(SMALL, None).expect("the arena works");
        let code = add_one();
        let first = arena.load(&code).expect("the code loads");
        let second = arena.load(&code).expect("the code loads");
        assert_ne!(first.entry(), second.entry());
        let at = first.entry();
        drop(first);
        let again = arena.load(&code).expect("the code loads");
        assert_eq!(again.entry(), at, "the freed chunk is used first");
        assert_eq!((call(&again, 9), call(&second, -1)), (10, 0));
    }

    #[test]
    fn a_full_arena_refuses_more_code() {
        let arena = Arena::new(SMALL, None).expect("the arena works");
        let code = add_one();
        let chunks: Vec<_> = std::iter::from_fn(|| arena.load(&code).ok()).collect();
        assert_eq!(chunks.len(), SMALL / arena.page);
        assert!(arena.load(&code).is_err());
        drop(chunks);
        // Freed neighbours join into one chunk large enough for anything
        // the arena holds.
        assert!(arena.load(&vec![0xcc; SMALL]).is_ok());
    }

    #[test]
    fn every_refused_step_leaves_no_arena() {
        for step in [
            Step::Isa,
            Step::Reserve,
            Step::Write,
            Step::Execute,
            Step::Run,
        ] {
            let why = Arena::new(SMALL, Some(step)).err();
            assert!(why.is_some(), "{step:?} failed but the arena works");
        }
    }

    #[test]
    fn a_refused_load_stops_later_loads() {
        let mut arena = Arena::new(SMALL, None).expect("the arena works");
        arena.fail = Some(Step::Execute);
        let code = add_one();
        assert!(arena.load(&code).is_err());
        arena.fail = None;
        assert!(arena.load(&code).is_err(), "no code loads after a refusal");
    }

    /// `class J { static int sum(int n) }`: the sum of 0 to `n - 1`, in a
    /// loop.
    fn sum_class() -> Vec<u8> {
        let mut b = vec![0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 49, 0, 8];
        let utf8 = |b: &mut Vec<u8>, s: &str| {
            b.push(1);
            b.extend((s.len() as u16).to_be_bytes());
            b.extend(s.as_bytes());
        };
        utf8(&mut b, "J"); // 1
        b.extend([7, 0, 1]); // 2: class J
        utf8(&mut b, "java/lang/Object"); // 3
        b.extend([7, 0, 3]); // 4: class Object
        utf8(&mut b, "sum"); // 5
        utf8(&mut b, "(I)I"); // 6
        utf8(&mut b, "Code"); // 7
        b.extend([0x00, 0x21, 0, 2, 0, 4, 0, 0, 0, 0, 0, 1]);
        #[rustfmt::skip]
        let code = [
            0x03, 0x3c,             // 0: iconst_0 istore_1
            0x03, 0x3d,             // 2: iconst_0 istore_2
            0x1c, 0x1a,             // 4: iload_2 iload_0
            0xa2, 0x00, 0x0d,       // 6: if_icmpge 19
            0x1b, 0x1c, 0x60, 0x3c, // 9: iload_1 iload_2 iadd istore_1
            0x84, 0x02, 0x01,       // 13: iinc 2 1
            0xa7, 0xff, 0xf4,       // 16: goto 4
            0x1b, 0xac,             // 19: iload_1 ireturn
        ];
        b.extend([0x00, 0x09, 0, 5, 0, 6, 0, 1, 0, 7]);
        b.extend((12 + code.len() as u32).to_be_bytes());
        b.extend([0, 2, 0, 3]);
        b.extend((code.len() as u32).to_be_bytes());
        b.extend(code);
        b.extend([0, 0, 0, 0, 0, 0]);
        b
    }

    #[test]
    fn a_machine_without_executable_memory_runs_its_program_interpreted() {
        for step in [
            Step::Isa,
            Step::Reserve,
            Step::Write,
            Step::Execute,
            Step::Run,
        ] {
            FAIL.set(Some(step));
            let lines: Arc<Mutex<Vec<LogLine>>> = Arc::default();
            let sink = Arc::clone(&lines);
            let config = VmConfig {
                log: Arc::new(move |line| sink.lock().unwrap().push(line)),
                // `FASTEMU_JIT=0` must not keep the arena from being tried.
                jit: JitConfig {
                    mode: JitMode::On,
                    ..JitConfig::default()
                },
                ..VmConfig::default()
            };
            let mut source = MemorySource::new();
            source.add_class("J", sum_class());
            let vm = Vm::new(config, Arc::new(source), Vec::new());
            FAIL.set(None);
            let sum = vm.attach("test", |ctx| {
                ctx.call_static("J", "sum", "(I)I", &[Value::Int(10_000)])
                    .map(Value::int)
            });
            assert_eq!(sum, Ok(49_995_000), "{step:?}");
            assert_eq!(vm.jit_stats().mode, JitMode::Off, "{step:?}");
            let lines = lines.lock().unwrap();
            assert!(
                lines.iter().any(|l| l.level == LogLevel::Warn
                    && l.text.starts_with("compiling to machine code is off")),
                "{step:?}: {:?}",
                *lines
            );
        }
    }
}
