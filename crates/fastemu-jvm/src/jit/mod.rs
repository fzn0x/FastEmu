//! The compiler of hot methods: Cranelift turns a method that runs often
//! into machine code that runs in the interpreter's own frame.
//!
//! It is built with the `jit` feature, which is on by default. Without
//! it the interpreter runs everything.

#[cfg(test)]
mod tests {
    use cranelift_codegen::Context;
    use cranelift_codegen::control::ControlPlane;
    use cranelift_codegen::ir::{AbiParam, Function, InstBuilder, Signature, UserFuncName, types};
    use cranelift_codegen::settings::{self, Configurable};
    use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};

    #[test]
    fn cranelift_builds_a_function_for_this_machine() {
        let mut flags = settings::builder();
        flags.set("opt_level", "speed").expect("a known setting");
        let isa = cranelift_native::builder()
            .expect("this machine is one Cranelift targets")
            .finish(settings::Flags::new(flags))
            .expect("the settings fit together");

        // fn(x: i32) -> i32 { x + 1 }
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
            .compile(&*isa, &mut ControlPlane::default())
            .expect("the function compiles");
        assert!(!code.code_buffer().is_empty());
        // Compiled code needs no linking: it holds no relocations.
        assert!(code.buffer.relocs().is_empty());
    }
}
