use inkwell::context::Context;
use inkwell::targets::{
    CodeModel, FileType, InitializationConfig, RelocMode, Target, TargetTriple,
};
use inkwell::OptimizationLevel;

pub fn check_backend() -> Result<(String, usize), String> {
    let context = Context::create();
    let module = context.create_module("aegis_backend_check");
    let builder = context.create_builder();

    let i32_ty = context.i32_type();
    let fn_type = i32_ty.fn_type(&[i32_ty.into(), i32_ty.into()], false);
    let add = module.add_function("aegis_add", fn_type, None);
    let entry = context.append_basic_block(add, "entry");
    builder.position_at_end(entry);
    let a = add.get_nth_param(0).unwrap().into_int_value();
    let b = add.get_nth_param(1).unwrap().into_int_value();
    let sum = builder.build_int_add(a, b, "sum").map_err(|e| e.to_string())?;
    builder.build_return(Some(&sum)).map_err(|e| e.to_string())?;

    module
        .verify()
        .map_err(|e| format!("LLVM verification failed: {}", e))?;

    Target::initialize_x86(&InitializationConfig::default());
    let triple = TargetTriple::create("x86_64-pc-windows-msvc");
    let target = Target::from_triple(&triple)
        .map_err(|_| String::from("could not find x86_64 target in LLVM"))?;
    let machine = target
        .create_target_machine(
            &triple,
            "x86-64",
            "",
            OptimizationLevel::Default,
            RelocMode::PIC,
            CodeModel::Default,
        )
        .ok_or_else(|| String::from("could not create target machine"))?;

    let obj = machine
        .write_to_memory_buffer(&module, FileType::Object)
        .map_err(|e| e.to_string())?;
    let ir = String::from(module.print_to_string().to_string().trim());
    Ok((ir, obj.as_slice().len()))
}