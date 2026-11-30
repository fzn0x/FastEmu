//! The machine Cranelift compiles for, and the settings of every compile.

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{AbiParam, Function, InstBuilder, Signature, UserFuncName, types};
use cranelift_codegen::isa::{OwnedTargetIsa, TargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};

/// Cranelift's settings for FastEmu's code.
///
/// - The verifier checks every function before it compiles, so bad IR is
///   refused, not compiled.
/// - Stack probes are inline, so compiled code calls no library routine
///   when its frame is large.
/// - Frame pointers stay, so profilers on Linux and macOS walk through
///   compiled frames. No unwind information is made: no panic unwinds
///   through compiled code.
/// - Functions start on 64 bytes, so where one lands moves its timing
///   less.
const SETTINGS: [(&str, &str); 7] = [
    ("opt_level", "speed"),
    ("enable_verifier", "true"),
    ("enable_probestack", "true"),
    ("probestack_strategy", "inline"),
    ("preserve_frame_pointers", "true"),
    ("unwind_info", "false"),
    ("log2_min_function_alignment", "6"),
];

/// The settings that differ for long methods, which compile about twice
/// as fast with them: Cranelift's single-pass register allocator, and no
/// optimization. Their code is about 2.7 times larger and runs loops 2 to
/// 4 times slower than the default's, still 2 to 6 times faster than the
/// interpreter, so they are for methods that would otherwise stay
/// interpreted: a game's main loop and its drawing, which spend their time
/// in the library. The verifier stays on.
const FAST: [(&str, &str); 2] = [("regalloc_algorithm", "single_pass"), ("opt_level", "none")];

/// This machine's instruction set with FastEmu's settings, or why
/// Cranelift cannot compile for it.
pub(crate) fn host() -> Result<OwnedTargetIsa, String> {
    build(&[])
}

/// [`host`] with the settings of [`FAST`].
pub(crate) fn host_fast() -> Result<OwnedTargetIsa, String> {
    build(&FAST)
}

/// This machine's instruction set with [`SETTINGS`], then `more`.
fn build(more: &[(&str, &str)]) -> Result<OwnedTargetIsa, String> {
    let mut flags = settings::builder();
    for &(name, value) in SETTINGS.iter().chain(more) {
        flags
            .set(name, value)
            .map_err(|e| format!("Cranelift refused the setting {name}={value}: {e}"))?;
    }
    let builder = cranelift_native::builder()
        .map_err(|e| format!("Cranelift does not compile for this machine: {e}"))?;
    builder
        .finish(settings::Flags::new(flags))
        .map_err(|e| format!("Cranelift does not compile for this machine: {e}"))
}

/// [`host`], made once for the process.
pub(crate) fn shared() -> Result<&'static OwnedTargetIsa, String> {
    static ISA: std::sync::OnceLock<Result<OwnedTargetIsa, String>> = std::sync::OnceLock::new();
    match ISA.get_or_init(host) {
        Ok(isa) => Ok(isa),
        Err(why) => Err(why.clone()),
    }
}

/// [`host_fast`], made once for the process.
pub(crate) fn shared_fast() -> Result<&'static OwnedTargetIsa, String> {
    static ISA: std::sync::OnceLock<Result<OwnedTargetIsa, String>> = std::sync::OnceLock::new();
    match ISA.get_or_init(host_fast) {
        Ok(isa) => Ok(isa),
        Err(why) => Err(why.clone()),
    }
}

/// The machine code of `fn(x: i32) -> i32 { x + 1 }` in the calling
/// convention of C, for the self-test of executable memory.
pub(crate) fn add_one(isa: &dyn TargetIsa) -> Result<Vec<u8>, String> {
    let mut sig = Signature::new(isa.default_call_conv());
    sig.params.push(AbiParam::new(types::I32));
    sig.returns.push(AbiParam::new(types::I32));
    let mut func = Function::with_name_signature(UserFuncName::default(), sig);
    let mut fctx = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut func, &mut fctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);
    let x = b.block_params(entry)[0];
    let y = b.ins().iadd_imm_s(x, 1);
    b.ins().return_(&[y]);
    b.finalize(isa.frontend_config());

    let mut ctx = Context::for_function(func);
    let code = ctx
        .compile(isa, &mut ControlPlane::default())
        .map_err(|e| format!("Cranelift did not compile a test function: {:?}", e.inner))?;
    // Compiled code is never linked: code that needs it is refused.
    if !code.buffer.relocs().is_empty() {
        return Err("Cranelift made a test function that needs linking".to_owned());
    }
    Ok(code.code_buffer().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cranelift_builds_a_function_for_this_machine() {
        for isa in [host(), host_fast()] {
            let isa = isa.expect("Cranelift compiles for this machine");
            let code = add_one(&*isa).expect("the function compiles");
            assert!(!code.is_empty());
        }
    }

    #[test]
    fn long_methods_take_the_single_pass_allocator_and_no_optimization() {
        use settings::{OptLevel, RegallocAlgorithm};

        let (isa, fast) = (host().unwrap(), host_fast().unwrap());
        let flags = |isa: &OwnedTargetIsa| {
            let f = isa.flags();
            (
                f.regalloc_algorithm(),
                f.opt_level(),
                f.enable_verifier(),
                f.preserve_frame_pointers(),
            )
        };
        assert_eq!(
            flags(&isa),
            (RegallocAlgorithm::Backtracking, OptLevel::Speed, true, true)
        );
        assert_eq!(
            flags(&fast),
            (RegallocAlgorithm::SinglePass, OptLevel::None, true, true)
        );
    }
}
