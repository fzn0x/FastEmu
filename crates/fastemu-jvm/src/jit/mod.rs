//! The compiler of hot methods: Cranelift turns a method that runs often
//! into machine code that runs in the interpreter's own frame.
//!
//! It is built with the `jit` feature, which is on by default. Without
//! it, or where the system refuses executable memory, the interpreter
//! runs everything.

// Mapping memory and running code in it takes foreign functions and raw
// pointers. The compiler's `unsafe` code is in these two modules alone,
// and each block says why it is sound. The interpreter, the heap and the
// class table have none.
#[allow(unsafe_code)]
pub(crate) mod code;
#[cfg(test)]
#[allow(unsafe_code)]
mod layout;

mod isa;
