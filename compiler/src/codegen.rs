//! LLVM IR codegen backend (inkwell 0.10 / LLVM 22.1, opaque pointers).
//!
//! Lowering scheme:
//! - Int -> i64, Float -> f64, Bool -> i1, Str -> aegis_str* (ptr), Error -> i64
//! - Empty -> unit `{}` (function return of Empty is lowered to void)
//! - Option[T] -> `{ i1, payload }`, Result[T,E] -> `{ i1, payload }`
//!   (Empty payloads use an i64 slot)
//! - List[T] -> `{ i64, ptr }`, Map -> `{ ptr, i64 }` (opaque)
//! - structs -> named struct types; state-gated structs gain a trailing
//!   implicit `__state: i64` field. State discriminants are 0..n in
//!   declaration order.
//! Method mangling: `aegis_<Struct>_<method>`. Events: `aegis_event_<Name>`
//! (compiler-generated default no-op). Contracts lower to calls of the
//! external `@aegis_assert_fail(i8*)` supplied by the Aegis runtime.

use crate::ast::{block_tail, BinaryOp, Expr, ExportFnDef, ImplDef, InterpPart, Item, LambdaBody, LambdaDef, Method, Program, Stmt, Type, UnaryOp};
use crate::semantic::{Analyzer, FieldInfo, RType, NULL_TAG};
use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::basic_block::BasicBlock;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::types::{AnyType, BasicMetadataTypeEnum, BasicType, BasicTypeEnum, StructType};
use inkwell::values::{
    AggregateValue, AggregateValueEnum, BasicMetadataValueEnum, BasicValueEnum, FunctionValue,
    IntValue, PointerValue, StructValue,
};
use inkwell::DLLStorageClass;
use inkwell::{AddressSpace, FloatPredicate, IntPredicate};
use inkwell::targets::TargetTriple;
use std::collections::{HashMap, HashSet};

/// L4: Mangle struct names for LLVM symbols.
/// Generic instantiations like "Box[Int]" become "Box_Int_" to be valid LLVM identifiers.
fn mangle_name(name: &str) -> String {
    name.replace('[', "_")
        .replace(']', "_")
        .replace(", ", "_")
        .replace(',', "_")
        .replace(' ', "_")
}

/// The build host's target triple: COFF on Windows, ELF on Linux.
pub fn host_triple() -> &'static str {
    if cfg!(windows) {
        "x86_64-pc-windows-msvc"
    } else {
        "x86_64-unknown-linux-gnu"
    }
}

/// X-track: resolve the effective target triple for a compilation.
/// Precedence: explicit CLI/session target > `AEGIS_TARGET` env > host triple.
pub fn resolve_target(cli: Option<&str>) -> String {
    if let Some(t) = cli {
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Ok(t) = std::env::var("AEGIS_TARGET") {
        if !t.is_empty() {
            return t;
        }
    }
    host_triple().to_string()
}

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
        .map_err(|e| {
            let _ = std::fs::write(
                "aegis_failed.ll",
                module.print_to_string().to_string(),
            );
            format!("LLVM verification failed: {} (IR dumped to aegis_failed.ll)", e)
        })?;

    let ir = String::from(module.print_to_string().to_string().trim());
    emit_object(&module, host_triple()).map(|obj| (ir, obj.len()))
}

fn emit_object<'ctx>(module: &Module<'ctx>, target: &str) -> Result<Vec<u8>, String> {
    use inkwell::targets::{
        CodeModel, FileType, InitializationConfig, RelocMode, Target, TargetTriple,
    };
    use inkwell::OptimizationLevel;
    Target::initialize_x86(&InitializationConfig::default());
    Target::initialize_arm(&InitializationConfig::default());
    Target::initialize_aarch64(&InitializationConfig::default());
    Target::initialize_riscv(&InitializationConfig::default());
    Target::initialize_webassembly(&InitializationConfig::default());
    Target::initialize_bpf(&InitializationConfig::default());
    Target::initialize_nvptx(&InitializationConfig::default());
    let triple = TargetTriple::create(target);
    let llvm_target = Target::from_triple(&triple)
        .map_err(|_| format!("could not find LLVM target for triple '{}'", target))?;
    let cpuid = if target.contains("x86_64") {
        "x86-64"
    } else {
        ""
    };
    let machine = llvm_target
        .create_target_machine(
            &triple,
            cpuid,
            "",
            OptimizationLevel::Aggressive,
            RelocMode::PIC,
            CodeModel::Default,
        )
        .ok_or_else(|| String::from("could not create target machine"))?;
    // Run the new-pass-manager optimization pipeline (mem2reg, instcombine,
    // inlining, loop opts, vectorization...) before emitting the object.
    let obj = machine
        .write_to_memory_buffer(module, FileType::Object)
        .map_err(|e| e.to_string())?;
    Ok(obj.as_slice().to_vec())
}

/// Compile an analyzed program to a native object for `target` (COFF/ELF per
/// target triple). Returns the pretty-printed IR and the object bytes.
/// `dll_mode` marks the object as destined for a shared library, so `export fn`
/// symbols are tagged dllexport on Windows (see `declare_export_fns`).
pub fn compile<'p>(
    program: &'p Program,
    analyzer: &'p Analyzer,
    main: Option<&str>,
    dll_mode: bool,
    target: &str,
) -> Result<(String, Vec<u8>), String> {
    let context = Context::create();
    let mut backend = Backend::new(&context, analyzer, dll_mode, target);
    if let Some(spec) = main {
        backend.set_main(spec)?;
    }
    backend.declare_types(program)?;
    backend.declare_extern_fns(analyzer)?;
    backend.compile_items(program)?;
    backend.define_thread_trampoline()?;
    backend.compile_entry_point(program)?;
    let module = &backend.module;
    module
        .verify()
        .map_err(|e| {
            let _ = std::fs::write(
                "aegis_failed.ll",
                module.print_to_string().to_string(),
            );
            format!(
                "LLVM verification failed: {} (IR dumped to aegis_failed.ll)",
                e.to_string_lossy()
            )
        })?;
    let ir = String::from(module.print_to_string().to_string().trim());
    let obj = emit_object(module, target)?;
    Ok((ir, obj))
}

struct StructLayout<'ctx> {
    fields: Vec<FieldInfo>,
    ty: StructType<'ctx>,
    gated: bool,
    state_idx: Option<u32>,
}

#[derive(Clone)]
struct VarValue<'ctx> {
    ptr: PointerValue<'ctx>,
    ty: RType,
    /// True when `ptr` already points at the value (e.g. `self`), so an
    /// rvalue is the pointer itself rather than a load.
    is_ref: bool,
}

#[derive(Clone, Copy)]
struct LoopCtx<'ctx> {
    continue_block: BasicBlock<'ctx>,
    break_block: BasicBlock<'ctx>,
    /// owned_containers length when the body was entered: break/continue
    /// release everything declared inside the iteration.
    owned_base: usize,
    /// region depth when the body was entered: break/continue pop every
    /// region opened inside the iteration.
    region_base: usize,
}

/// I3: a declared extern param plus whether the C callee writes through it
/// (`out name: T` lowers to `T*`, i.e. a pointer to a slot we allocate).
#[derive(Clone)]
struct ExternParam {
    ty: RType,
    is_out: bool,
}

/// One match arm seen through either form: pattern/guard shape is shared,
/// only the body differs (statement block vs value expression).
struct MatchArmView<'a> {
    pattern: &'a Expr,
    or_patterns: &'a [Expr],
    guard: Option<&'a Expr>,
    body: MatchBody<'a>,
}

enum MatchBody<'a> {
    Stmts(&'a [Stmt]),
    Expr(&'a Expr),
}

impl MatchArmView<'_> {
    fn all_patterns(&self) -> impl Iterator<Item = &Expr> {
        std::iter::once(self.pattern).chain(self.or_patterns.iter())
    }
}

/// The result slot of a match expression: allocated from the first arm's
/// value type, then every arm stores into it and the join loads it.
struct MatchResult<'ctx> {
    slot: Option<(PointerValue<'ctx>, BasicTypeEnum<'ctx>)>,
    rt: Option<RType>,
    /// Promote every arm value at its own site (region boundary intent).
    promote: bool,
}

/// Snapshot of the per-function `Backend` state. Closure function bodies are
/// generated in the middle of lowering the enclosing function, so the outer
/// state is saved here and restored afterwards.
struct FnState<'ctx, 'p> {
    cur_fn: Option<FunctionValue<'ctx>>,
    entry_block: Option<BasicBlock<'ctx>>,
    cur_block: Option<BasicBlock<'ctx>>,
    block_terminated: bool,
    result_ptr: Option<PointerValue<'ctx>>,
    scopes: Vec<HashMap<String, VarValue<'ctx>>>,
    loop_stack: Vec<LoopCtx<'ctx>>,
    alloca_seq: usize,
    owned_containers: Vec<(PointerValue<'ctx>, RType)>,
    /// Struct locals whose heap fields the current function owns (R7b).
    owned_structs: Vec<(PointerValue<'ctx>, RType)>,
    /// Popped boxed elements whose box the current function owns.
    /// compile_stmts nesting depth: 0 inside a function/closure body, >0 in a
    /// block whose declarations must leave the release set at block exit.
    stmt_depth: usize,
    cur_ret_rt: Option<RType>,
    cur_ensures: Option<(&'p Expr, String)>,
    closure_mode: bool,
    /// L8: inferred return type of the innermost block-bodied closure being
    /// compiled (None when not inferring). Mirrors the semantic analyzer.
    inferred_closure_ret: Option<RType>,
    /// R-5.2: active `region` blocks in the current function (stack depth).
    region_depth: usize,
}

struct Backend<'ctx, 'p> {
    ctx: &'ctx Context,
    analyzer: &'p Analyzer,
    module: Module<'ctx>,
    builder: Builder<'ctx>,
    /// X-track: the effective target triple this module is lowered for.
    /// Host-conditional ABI decisions read this instead of `cfg!(windows)`.
    target: String,
    layouts: HashMap<String, StructLayout<'ctx>>,
    states: HashMap<String, Vec<String>>,
    gates: HashMap<String, Option<String>>,
    unit_ty: StructType<'ctx>,
    assert_fail: FunctionValue<'ctx>,
    string_globals: HashMap<Vec<u8>, PointerValue<'ctx>>,
    str_seq: usize,
    // struct::method -> FunctionValue and return type
    method_fns: HashMap<String, FunctionValue<'ctx>>,
    method_returns: HashMap<String, Option<RType>>,
    // R9: container-returning method name -> every method with that name
    // returns a fresh (uniquely owned) container handle. Consulted when the
    // receiver type is not available; a mixed set is conservatively false.
    fresh_returns: HashMap<String, bool>,
    event_fns: HashMap<String, FunctionValue<'ctx>>,
    extern_fn_fns: HashMap<String, FunctionValue<'ctx>>,
    extern_fn_returns: HashMap<String, Option<RType>>,
    // I1: declared extern param types, so call args are coerced to the exact
    // C-ABI width (e.g. passing a literal to a `u32` parameter). I3: records
    // out-ness so `out name: T` passes a `T*` slot instead of a value.
    extern_fn_params: HashMap<String, Vec<ExternParam>>,
    // I8: `export fn` name -> function (exact C symbol name, scalar ABI).
    export_fn_fns: HashMap<String, FunctionValue<'ctx>>,
    export_fn_params: HashMap<String, Vec<RType>>,
    // I8: true when the emitted object is destined for a shared library, so
    // `export fn` symbols are tagged dllexport on Windows.
    dll_mode: bool,
    // `--main Struct::method` turns `emit` into an enqueue and makes the
    // compiler generate an `aegis_main` entry point that drains the queue.
    main_spec: Option<(String, String)>,
    // event name -> stable queue id and slot-typed payload signature
    event_ids: HashMap<String, u64>,
    event_payloads: HashMap<String, Vec<RType>>,
    event_next_id: u64,
    // L5b: event name -> actor struct that owns it (actor-message events);
    // such events carry a target handle in the queue header.
    event_actors: HashMap<String, String>,
    // L5b: structs declared with `actor`.
    actor_types: HashSet<String>,
    // L7: enum name -> variant names (in declaration order, disc indices).
    enums: HashMap<String, Vec<String>>,
    // L7: enum name -> the {i64 disc, i64 p0..p3} struct type.
    enum_tys: HashMap<String, StructType<'ctx>>,
    // R-3: generated per-type drop functions for boxed payloads.
    drop_fns: HashMap<String, FunctionValue<'ctx>>,
    // R-5.3: generated per-type copy functions for boxed payloads.
    copy_fns: HashMap<String, FunctionValue<'ctx>>,
    // R7b: generated per-type retain functions for boxed payloads.
    retain_fns: HashMap<String, FunctionValue<'ctx>>,
    // R-5.3: arg addresses whose recorded promotion was applied (the
    // analyzer's table must be fully consumed - see compile_items).
    promoted_args: HashSet<usize>,
    // R7b: struct locals whose heap fields this block owns and releases.
    owned_structs: Vec<(PointerValue<'ctx>, RType)>,
    // Popped boxed elements whose box reference this block owns.
    // per-function state
    cur_fn: Option<FunctionValue<'ctx>>,
    entry_block: Option<BasicBlock<'ctx>>,
    cur_block: Option<BasicBlock<'ctx>>,
    block_terminated: bool,
    // Set when this method returns an aggregate type: the value is built in
    // `result_ptr` and the function returns void (x86_64 win64 sret-style,
    // decided explicitly so C callers are unambiguous).
    result_ptr: Option<PointerValue<'ctx>>,
    scopes: Vec<HashMap<String, VarValue<'ctx>>>,
    loop_stack: Vec<LoopCtx<'ctx>>,
    alloca_seq: usize,
    // alloca slots of List/Map locals that own a runtime handle (inited by a
    // literal). Released at the declaring block's exit or once per method exit.
    owned_containers: Vec<(PointerValue<'ctx>, RType)>,
    // compile_stmts nesting depth: 0 in a function/closure body, >0 in a block
    // whose declarations leave the release set when the block ends.
    stmt_depth: usize,
    // R-5.2: active `region` blocks in the current function (stack depth).
    region_depth: usize,
    // old(expr) address -> (slot, value type)
    old_slots: HashMap<usize, (PointerValue<'ctx>, RType)>,
    cur_ensures: Option<(&'p Expr, String)>,
    /// L2: top-level `const` name -> literal initializer (value-folded at use).
    consts: HashMap<String, Expr>,
    /// L2: top-level mutable/immutable globals (storage slot + type).
    globals: HashMap<String, (PointerValue<'ctx>, RType)>,
    /// L2d: declared return type of the method being filled (for `?`).
    cur_ret_rt: Option<RType>,
    /// L3: monotonically increasing id of generated closure functions.
    closure_seq: usize,
    /// L3: true while lowering the body of a generated closure function, so
    /// `return` slots its value instead of using the method ABI.
    closure_mode: bool,
    /// L8: inferred return type of the innermost block-bodied closure being
    /// compiled (None when not inferring). Mirrors the semantic analyzer.
    inferred_closure_ret: Option<RType>,
    /// L3: vtable information for trait objects. Maps trait name to vtable struct type.
    vtable_types: HashMap<String, StructType<'ctx>>,
    /// L3: Maps "TraitName::StructName" to the vtable global variable.
    vtable_globals: HashMap<String, PointerValue<'ctx>>,
}

impl<'ctx, 'p> Backend<'ctx, 'p> {
    fn new(ctx: &'ctx Context, analyzer: &'p Analyzer, dll_mode: bool, target: &str) -> Self {
        let module = ctx.create_module("aegis_module");
        module.set_triple(&TargetTriple::create(target));
        let builder = ctx.create_builder();
        let unit_ty = ctx.struct_type(&[], false);
        let assert_fail = module.add_function(
            "aegis_assert_fail",
            ctx.void_type()
                .fn_type(&[ctx.ptr_type(AddressSpace::default()).into()], false),
            Some(Linkage::External),
        );
        let mut layouts = HashMap::new();
        let mut states = HashMap::new();
        let mut gates = HashMap::new();
        let mut actor_types = HashSet::new();
        for (name, info) in analyzer.states() {
            states.insert(name.clone(), info.variants.clone());
        }
        for (name, gate) in analyzer.impl_gates() {
            gates.insert(name.clone(), gate.clone());
        }
        for (name, info) in analyzer.structs() {
            layouts.insert(
                name.clone(),
                StructLayout {
                    fields: info.fields.clone(),
                    ty: ctx.opaque_struct_type(&format!("aegis.{}", mangle_name(name))),
                    // refined in declare_types
                    gated: false,
                    state_idx: None,
                },
            );
            if info.is_actor {
                actor_types.insert(name.clone());
            }
        }
        for (name, gate) in analyzer.impl_gates() {
            if let Some(layout) = layouts.get_mut(name) {
                layout.gated = gate.is_some();
            }
            gates.insert(name.clone(), gate.clone());
        }
        Backend {
            ctx,
            analyzer,
            module,
            builder,
            target: target.to_string(),
            layouts,
            states,
            gates,
            unit_ty,
            assert_fail,
            string_globals: HashMap::new(),
            str_seq: 0,
            method_fns: HashMap::new(),
            method_returns: HashMap::new(),
            fresh_returns: HashMap::new(),
            event_fns: HashMap::new(),
            extern_fn_fns: HashMap::new(),
            extern_fn_returns: HashMap::new(),
            extern_fn_params: HashMap::new(),
            export_fn_fns: HashMap::new(),
            export_fn_params: HashMap::new(),
            dll_mode,
            main_spec: None,
            event_ids: HashMap::new(),
            event_payloads: HashMap::new(),
            event_next_id: 1,
            event_actors: HashMap::new(),
            actor_types,
            enums: HashMap::new(),
            enum_tys: HashMap::new(),
            drop_fns: HashMap::new(),
            copy_fns: HashMap::new(),
            retain_fns: HashMap::new(),
            promoted_args: HashSet::new(),
            owned_structs: Vec::new(),
            cur_fn: None,
            entry_block: None,
            cur_block: None,
block_terminated: false,
    result_ptr: None,
    scopes: Vec::new(),
            loop_stack: Vec::new(),
            alloca_seq: 0,
            owned_containers: Vec::new(),
            stmt_depth: 0,
            region_depth: 0,
            old_slots: HashMap::new(),
            cur_ensures: None,
            consts: HashMap::new(),
            globals: HashMap::new(),
            cur_ret_rt: None,
            closure_seq: 0,
            closure_mode: false,
            inferred_closure_ret: None,
            vtable_types: HashMap::new(),
            vtable_globals: HashMap::new(),
        }
    }

    // ----- entry point / event queue -------------------------------------

    fn set_main(&mut self, spec: &str) -> Result<(), String> {
        let mut parts = spec.splitn(2, "::");
        let struct_name = parts.next().unwrap_or("").trim();
        let method_name = parts.next().unwrap_or("").trim();
        if struct_name.is_empty() || method_name.is_empty() {
            return Err(format!(
                "codegen: --main expects 'Struct::method', got '{}'",
                spec
            ));
        }
        self.main_spec = Some((struct_name.to_string(), method_name.to_string()));
        Ok(())
    }

    /// Stable queue id for an event name (assigned in source order).
    fn event_id(&mut self, name: &str) -> u64 {
        if let Some(id) = self.event_ids.get(name) {
            return *id;
        }
        let id = self.event_next_id;
        self.event_next_id += 1;
        self.event_ids.insert(name.to_string(), id);
        id
    }

    /// Payloads that can cross the event queue by value. Handles and struct
    /// references are excluded: they would dangle once the emitting frame
    /// unwinds and the loop dispatches later.
    fn queueable(rt: &RType) -> bool {
        matches!(
            rt,
            RType::Int
                | RType::Bool
                | RType::Float
                | RType::Str
                | RType::I8
                | RType::I16
                | RType::I32
                | RType::U8
                | RType::U16
                | RType::U32
                | RType::U64
                | RType::F32
        )
    }

    // ----- types ---------------------------------------------------------

    fn rtype_of(&self, ty: &Type, self_struct: Option<&str>) -> RType {
        match ty {
            Type::Named(n) => match n.as_str() {
                "Self" => self_struct
                    .map(|s| RType::Named(s.to_string()))
                    .unwrap_or(RType::Any),
                "Int" => RType::Int,
                "Float" => RType::Float,
                "Bool" => RType::Bool,
                "String" | "Str" => RType::Str,
                "Empty" => RType::Empty,
                "Error" => RType::Error,
                "i8" => RType::I8,
                "i16" => RType::I16,
                "i32" => RType::I32,
                "u8" => RType::U8,
                "u16" => RType::U16,
                "u32" => RType::U32,
                "u64" => RType::U64,
                "f32" => RType::F32,
                other => RType::Named(other.to_string()),
            },
            Type::Option(i) => RType::Option(Box::new(self.rtype_of(i, self_struct))),
            Type::Result(t, e) => RType::Result(
                Box::new(self.rtype_of(t, self_struct)),
                Box::new(self.rtype_of(e, self_struct)),
            ),
            Type::List(i) => RType::List(Box::new(self.rtype_of(i, self_struct))),
            Type::Map(k, v) => RType::Map(
                Box::new(self.rtype_of(k, self_struct)),
                Box::new(self.rtype_of(v, self_struct)),
            ),
            Type::Func(args, ret) => RType::Func(
                args.iter()
                    .map(|a| self.rtype_of(a, self_struct))
                    .collect(),
                Box::new(self.rtype_of(ret, self_struct)),
            ),
            Type::TraitRef(name) => RType::TraitRef(name.clone()),
            Type::Handle(tag) => RType::Handle(tag.clone()),
        }
    }

    fn basic_ty(&self, rt: &RType) -> Result<BasicTypeEnum<'ctx>, String> {
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        Ok(match rt {
            RType::Int => self.ctx.i64_type().into(),
            RType::Float => self.ctx.f64_type().into(),
            RType::Bool => self.ctx.bool_type().into(),
            // I1: sized widths map to their native LLVM types so C signatures
            // match exactly (i8 -> i8, u32 -> i32, u64 -> i64, f32 -> f32).
            RType::I8 | RType::U8 => self.ctx.i8_type().into(),
            RType::I16 | RType::U16 => self.ctx.i16_type().into(),
            RType::I32 | RType::U32 => self.ctx.i32_type().into(),
            RType::U64 => self.ctx.i64_type().into(),
            RType::F32 => self.ctx.f32_type().into(),
            RType::Str | RType::Map(_, _) | RType::Func(_, _) => ptr.into(),
            // I2: an opaque handle is one raw pointer, never dereferenced.
            RType::Handle(_) => ptr.into(),
            RType::Empty => self.unit_ty.into(),
            RType::Error => self.ctx.i64_type().into(),
            RType::Named(name) => {
                if self.states.contains_key(name) {
                    self.ctx.i64_type().into()
                } else if let Some(ty) = self.enum_tys.get(name) {
                    (*ty).into()
                } else {
                    let l = self
                        .layouts
                        .get(name)
                        .ok_or_else(|| format!("codegen: unknown struct type '{}'", name))?;
                    l.ty.into()
                }
            }
            RType::Option(_inner) => self
                .ctx
                .struct_type(&[self.ctx.bool_type().into(), self.ctx.i64_type().into()], false)
                .into(),
            RType::Result(_t, _e) => self
                .ctx
                .struct_type(&[self.ctx.bool_type().into(), self.ctx.i64_type().into()], false)
                .into(),
            RType::List(_) => self
                .ctx
                .struct_type(&[self.ctx.i64_type().into(), ptr.into()], false)
                .into(),
            RType::Any => self.ctx.i64_type().into(),
            // L5b: actor handles are opaque instance ids.
            RType::Actor(_) => self.ctx.i64_type().into(),
            // L3: trait references are (object_ptr, vtable_ptr) pairs.
            RType::TraitRef(_) => self
                .ctx
                .struct_type(&[ptr.into(), ptr.into()], false)
                .into(),
        })
    }

    /// Build a `{i64 disc, i64 p0..p3}` enum value: the discriminant plus
    /// slot-encoded payloads. A unit variant passes an empty `args` slice.
    fn build_enum_value(
        &mut self,
        enum_name: &str,
        variant: &str,
        disc: i64,
        args: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let i64t = self.ctx.i64_type();
        let fields = self.enum_fields(enum_name, variant)?;
        if args.len() > 4 {
            return Err(format!(
                "codegen: enum variant '{}::{}' has {} payloads (max 4)",
                enum_name,
                variant,
                args.len()
            ));
        }
        if args.len() != fields.len() {
            return Err(format!(
                "codegen: variant '{}::{}' expects {} payloads, got {}",
                enum_name,
                variant,
                fields.len(),
                args.len()
            ));
        }
        let mut agg = self.enum_tys.get(enum_name).unwrap().const_zero();
        agg = self.insert_struct(agg, i64t.const_int(disc as u64, false).into(), 0)?.into_struct_value();
        for (i, a) in args.iter().enumerate() {
            let (v, rt) = self.lower_expr(a)?;
            let slot = self.to_slot64(v, &rt)?;
            agg = self.insert_struct(agg, slot.into(), (i + 1) as u32)?.into_struct_value();
        }
        // Zero the unused payload slots.
        for slot in args.len() + 1..5 {
            agg = self.insert_struct(agg, i64t.const_zero().into(), slot as u32)?.into_struct_value();
        }
        Ok((agg.into(), RType::Named(enum_name.to_string())))
    }

    fn struct_ty(&self, name: &str) -> Result<StructType<'ctx>, String> {
        let l = self
            .layouts
            .get(name)
            .ok_or_else(|| format!("codegen: unknown struct '{}'", name))?;
        Ok(l.ty)
    }

    fn field_index(&self, name: &str, field: &str) -> Result<u32, String> {
        let l = self
            .layouts
            .get(name)
            .ok_or_else(|| format!("codegen: unknown struct '{}'", name))?;
        l.fields
            .iter()
            .position(|f| f.name == field)
            .map(|i| i as u32)
            .ok_or_else(|| format!("codegen: unknown field '{}.{}'", name, field))
    }

    /// I6: `extern struct` declarations carry a `repr(C)` marker in semantic;
    /// they cross the boundary by value (params) / by pointer (`out`).
    fn is_c_struct(&self, name: &str) -> bool {
        self.analyzer.structs().get(name).map(|s| s.repr_c).unwrap_or(false)
    }

    /// I9: whether a C-layout struct returned by value uses the platform's
    /// hidden struct-return pointer instead of registers. Win64 MS returns
    /// only <=8-byte aggregates in RAX (everything larger goes through a
    /// hidden pointer in rcx); SysV returns <=16-byte aggregates in registers
    /// (RAX/RDX or XMM0/1) and routes larger ones through memory.
    fn c_struct_return_sret(&self, name: &str) -> bool {
        match self.analyzer.structs().get(name) {
            Some(s) if s.repr_c => {
                if self.target.contains("windows") {
                    s.c_size > 8
                } else {
                    s.c_size > 16
                }
            }
            _ => false,
        }
    }

    /// I9: whether a C-layout struct passed *by value* is a memory-class
    /// aggregate on the target ABI. SysV routes aggregates larger than 16
    /// bytes through memory, so the parameter must be lowered as a `byval`
    /// pointer (LLVM then copies it into the outgoing argument area, exactly
    /// like clang does). Win64 instead passes anything larger than 8 bytes by
    /// reference, which needs no attribute.
    fn c_struct_param_byval(&self, name: &str) -> bool {
        match self.analyzer.structs().get(name) {
            Some(s) if s.repr_c => !self.target.contains("windows") && s.c_size > 16,
            _ => false,
        }
    }

    /// I9: the typed `byval` attribute for a C-layout struct, marking the
    /// pointer parameter as "the callee receives a copy of this aggregate".
    fn byval_attribute(&self, sname: &str) -> Result<Attribute, String> {
        let kind = Attribute::get_named_enum_kind_id("byval");
        if kind == 0 {
            return Err("codegen: LLVM does not know the 'byval' attribute".to_string());
        }
        let ty = match self.basic_ty(&RType::Named(sname.to_string()))? {
            BasicTypeEnum::StructType(st) => st,
            other => {
                return Err(format!(
                    "codegen: '{}' is not a C-layout struct type ({:?})",
                    sname, other
                ))
            }
        };
        Ok(self.ctx.create_type_attribute(kind, ty.as_any_type_enum()))
    }

    fn discriminant(&self, state: &str, variant: &str) -> Result<i64, String> {
        let vars = self
            .states
            .get(state)
            .ok_or_else(|| format!("codegen: unknown state '{}'", state))?;
        vars.iter()
            .position(|v| v == variant)
            .map(|i| i as i64)
            .ok_or_else(|| format!("codegen: unknown variant '{}::{}'", state, variant))
    }

    /// L7: variant index for an enum (the discriminant slot value).
    fn enum_disc(&self, enum_name: &str, variant: &str) -> Result<i64, String> {
        let vars = self
            .enums
            .get(enum_name)
            .ok_or_else(|| format!("codegen: unknown enum '{}'", enum_name))?;
        vars.iter()
            .position(|v| v == variant)
            .map(|i| i as i64)
            .ok_or_else(|| format!("codegen: unknown variant '{}::{}'", enum_name, variant))
    }

    /// L7: payload field types for an enum variant (in declaration order).
    fn enum_fields(&self, enum_name: &str, variant: &str) -> Result<Vec<RType>, String> {
        let info = self
            .analyzer
            .enums()
            .get(enum_name)
            .ok_or_else(|| format!("codegen: unknown enum '{}'", enum_name))?;
        let v = info
            .variants
            .iter()
            .find(|v| v.name == variant)
            .ok_or_else(|| format!("codegen: unknown variant '{}::{}'", enum_name, variant))?;
        Ok(v.fields.clone())
    }

    // ----- program lowering ---------------------------------------------

    fn declare_types(&mut self, program: &Program) -> Result<(), String> {
        // Declare the thread trampoline early so thread_spawn calls can resolve it;
        // its body is filled in after items are compiled.
        let i64t = self.ctx.i64_type();
        let fn_ty = self.ctx.void_type().fn_type(&[i64t.into()], false);
        self.module.add_function("aegis_thread_entry", fn_ty, Some(Linkage::External));
        for item in &program.items {
            if let Item::Const(c) = item {
                self.consts.insert(c.name.clone(), c.value.clone());
            }
        }
        for item in &program.items {
            if let Item::Global(g) = item {
                let ty = if let Some(t) = &g.ty {
                    self.rtype_of(t, None)
                } else {
                    // infer from analyzer
                    self.analyzer
                        .globals()
                        .get(&g.name)
                        .map(|v| v.ty.clone())
                        .unwrap_or(RType::Any)
                };
                let bt = self.basic_ty(&ty)?;
                let gv = self.module.add_global(bt, Some(AddressSpace::default()), &format!("aegis_global_{}", g.name));
                // zero initializer
                match bt {
                    BasicTypeEnum::IntType(it) => gv.set_initializer(&it.const_zero()),
                    BasicTypeEnum::FloatType(ft) => gv.set_initializer(&ft.const_zero()),
                    BasicTypeEnum::PointerType(pt) => gv.set_initializer(&pt.const_null()),
                    _ => gv.set_initializer(&bt.const_zero()),
                }
                let ptr = gv.as_pointer_value();
                self.globals.insert(g.name.clone(), (ptr, ty));
            }
        }
        for item in &program.items {
            if let Item::State(s) = item {
                self.states.insert(s.name.clone(), s.variants.clone());
            }
        }
        // L7: enum types are `{i64 disc, i64 p0, i64 p1, i64 p2, i64 p3}` â€”
        // a discriminant plus four slot-encoded payload slots (the max payload
        // arity the compiler supports per variant).
        for item in &program.items {
            if let Item::Enum(e) = item {
                let disc = self.ctx.i64_type();
                self.enums.insert(
                    e.name.clone(),
                    e.variants.iter().map(|v| v.name.clone()).collect(),
                );
                let ty = self.ctx.struct_type(
                    &[
                        disc.into(),
                        disc.into(),
                        disc.into(),
                        disc.into(),
                        disc.into(),
                    ],
                    false,
                );
                self.enum_tys.insert(e.name.clone(), ty);
            }
        }
        for item in &program.items {
            if let Item::Struct(s) = item {
                // Skip generic struct definitions (they're only kept for bound checking)
                if !s.ty_params.is_empty() {
                    continue;
                }
                let mut field_tys: Vec<BasicTypeEnum<'ctx>> = Vec::new();
                for f in &s.fields {
                    let rt = self.rtype_of(&f.ty, Some(&s.name));
                    field_tys.push(self.basic_ty(&rt)?);
                }
                let (state_idx, gated) = {
                    let layout = self.layouts.get(&s.name).unwrap();
                    (layout.state_idx, layout.gated)
                };
                if gated {
                    field_tys.push(self.ctx.i64_type().into());
                }
                let layout = self.layouts.get_mut(&s.name).unwrap();
                if gated && state_idx.is_none() {
                    layout.state_idx = Some(s.fields.len() as u32);
                }
                layout.ty.set_body(&field_tys, false);
            }
        }
        Ok(())
    }

    fn define_thread_trampoline(&mut self) -> Result<(), String> {
        let i64t = self.ctx.i64_type();
        let ptr_ty = self.ctx.ptr_type(AddressSpace::default());
        let fnv = self
            .module
            .get_function("aegis_thread_entry")
            .ok_or(String::from("codegen: missing thread trampoline"))?;
        self.begin_function(fnv);
        let env_i = fnv.get_nth_param(0).unwrap().into_int_value();
        let envp = self.builder.build_int_to_ptr(env_i, ptr_ty, "env").map_err(|e| e.to_string())?;
        let get = self.ensure_function("aegis_env_get", vec![ptr_ty.into(), i64t.into()], Some(i64t.into()))?;
        let fslot = self
            .builder
            .build_call(get, &[envp.into(), i64t.const_zero().into()], "cfn")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        let closure_fn_ty = i64t.fn_type(&[i64t.into()], false);
        let fptr = self.builder.build_int_to_ptr(fslot, ptr_ty, "cfnp").map_err(|e| e.to_string())?;
        self.builder
            .build_indirect_call(closure_fn_ty, fptr, &[env_i.into()], "call")
            .map_err(|e| e.to_string())?;
        self.builder.build_return(None).map_err(|e| e.to_string())?;
        self.block_terminated = true;
        self.cur_fn = None;
        self.cur_block = None;
        self.entry_block = None;
        Ok(())
    }

    fn declare_extern_fns(&mut self, analyzer: &Analyzer) -> Result<(), String> {
        for (name, info) in analyzer.extern_fns() {
            let mut param_tys: Vec<BasicMetadataTypeEnum<'ctx>> = Vec::new();
            // I9: params that must carry the typed `byval` attribute, with
            // their LLVM parameter index.
            let mut byval_params: Vec<(usize, String)> = Vec::new();
            for p in &info.params {
                let rt = &p.ty;
                if p.is_out {
                    // I3: `out name: T` - the C callee writes through a `T*`
                    // slot; the address is just a pointer.
                    param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into());
                    continue;
                }
                match rt {
                    RType::List(_) => {
                        param_tys.push(self.ctx.i64_type().into());
                        param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into());
                    }
                    // I6: `extern struct` (C layout) params. On Windows x64 clang passes
                    // aggregates >8 bytes by REFERENCE (the callee copies), so
                    // the declared param is a C pointer there; SysV and
                    // <=8-byte structs pass the aggregate itself.
                    RType::Named(n) if self.is_c_struct(n) => {
                        let c = self.analyzer.structs().get(n).cloned().unwrap();
                        if self.c_struct_param_byval(n) {
                            // SysV memory class: the callee reads the aggregate
                            // from the stack, so the param is a `byval` pointer.
                            byval_params.push((param_tys.len(), n.clone()));
                            param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into());
                        } else if self.target.contains("windows") && c.c_size > 8 {
                            param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into());
                        } else {
                            param_tys.push(self.basic_ty(rt)?.into());
                        }
                    }
                    RType::Named(_) => param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into()),
                    RType::Empty => {}
                    other => param_tys.push(self.basic_ty(other)?.into()),
                }
            }
            let ret_ty: BasicTypeEnum<'ctx> = match &info.ret_ty {
                None | Some(RType::Empty) => {
                    // Void return - use unit type instead
                    self.unit_ty.into()
                }
                // I9: a C struct too large for register return crosses as a
                // hidden struct-return pointer (the first parameter on both
                // Win64 and SysV), so the declared return is void.
                Some(RType::Named(n)) if self.c_struct_return_sret(n) => {
                    param_tys.insert(0, self.ctx.ptr_type(AddressSpace::default()).into());
                    self.unit_ty.into()
                }
                Some(rt) => self.basic_ty(rt)?,
            };
            let fn_ty = ret_ty.fn_type(&param_tys, false);
            let fnv = self.module.add_function(name, fn_ty, Some(Linkage::External));
            for (idx, sname) in &byval_params {
                let attr = self.byval_attribute(sname)?;
                fnv.add_attribute(AttributeLoc::Param(*idx as u32), attr);
            }
            self.extern_fn_fns.insert(name.clone(), fnv);
            self.extern_fn_returns.insert(name.clone(), info.ret_ty.clone());
            self.extern_fn_params.insert(
                name.clone(),
                info.params
                    .iter()
                    .map(|p| ExternParam { ty: p.ty.clone(), is_out: p.is_out })
                    .collect(),
            );
        }
        Ok(())
    }

    /// I8: declare each `export fn` as an exact-symbol external function with
    /// scalar C-ABI params (validated in semantic collect). On Windows shared
    /// libraries the symbols are also tagged dllexport so the linker exports
    /// precisely these names from the emitted DLL.
    fn declare_export_fns(&mut self) -> Result<(), String> {
        for (name, info) in self.analyzer.export_fns() {
            let mut param_tys: Vec<BasicMetadataTypeEnum<'ctx>> = Vec::new();
            for p in &info.params {
                match &p.ty {
                    RType::Empty => {}
                    other => param_tys.push(self.basic_ty(other)?.into()),
                }
            }
            let fn_ty = match &info.ret_ty {
                None | Some(RType::Empty) => {
                    self.ctx.void_type().fn_type(&param_tys, false)
                }
                Some(rt) => self.basic_ty(rt)?.fn_type(&param_tys, false),
            };
            let fnv = self.module.add_function(name, fn_ty, Some(Linkage::External));
            if self.dll_mode && self.target.contains("windows") {
                fnv.as_global_value().set_dll_storage_class(DLLStorageClass::Export);
            }
            self.export_fn_fns.insert(name.clone(), fnv);
            self.export_fn_params
                .insert(name.clone(), info.params.iter().map(|p| p.ty.clone()).collect());
        }
        Ok(())
    }

    /// I8: lower an `export fn` body. v1 restricts params and returns to C
    /// scalars, so each param slot is one machine word and the value is
    /// returned directly (no sret, no result struct).
    fn fill_export_fn(&mut self, e: &'p ExportFnDef) -> Result<(), String> {
        let fnv = self
            .export_fn_fns
            .get(&e.name)
            .copied()
            .ok_or_else(|| format!("codegen: export fn '{}' was never declared", e.name))?;
        let ret_rt = self
            .analyzer
            .export_fns()
            .get(&e.name)
            .and_then(|i| i.ret_ty.clone());

        self.begin_function(fnv);
        self.cur_ret_rt = ret_rt.clone();
        let mut abi_idx: u32 = 0;
        for p in &e.params {
            let rt = self.rtype_of(&p.ty, None);
            match &rt {
                RType::Empty => {}
                other => {
                    let pty = self.basic_ty(other)?;
                    let slot = self.entry_alloca(pty, &p.name)?;
                    let param = fnv
                        .get_nth_param(abi_idx)
                        .ok_or_else(|| format!("codegen: param {} missing", p.name))?;
                    self.builder
                        .build_store(slot, param)
                        .map_err(|e| e.to_string())?;
                    self.define_var(&p.name, slot, rt, false);
                    abi_idx += 1;
                }
            }
        }

        self.compile_stmts(&e.body)?;

        if !self.block_terminated {
            self.arc_release_all(None)?;
            self.release_struct_scope(0)?;
            self.emit_ret_implied(&ret_rt)?;
        }
        Ok(())
    }

    fn compile_items(&mut self, program: &'p Program) -> Result<(), String> {
        // R9: ownership facts first - call sites need to know which methods
        // return a fresh container before any body is lowered.
        self.analyze_fresh_returns(program);
        // Declare every event handler and every method before any body is
        // lowered: methods emit events, call other methods (possibly defined
        // in a later impl block), and report state -- each direction needs its
        // callee to exist first. Bodies are filled in afterwards.
        let mut pending: Vec<(FunctionValue<'ctx>, crate::ast::OnStmt)> = Vec::new();
        for item in &program.items {
            if let Item::Impl(im) = item {
                self.declare_event_handlers(im, &mut pending)?;
            }
        }
        for item in &program.items {
            if let Item::Impl(im) = item {
                for m in &im.methods {
                    self.declare_method(im, m)?;
                }
            }
        }
        self.declare_export_fns()?;
        // L3: Generate vtables for trait implementations before filling method bodies
        // so that trait reference creation and method calls can find the vtables.
        self.generate_vtables(program)?;
        for item in &program.items {
            if let Item::Impl(im) = item {
                for m in &im.methods {
                    self.fill_method(im, m)?;
                }
            }
        }
        // I8: export bodies are filled after method bodies so they can call
        // methods (and extern fns) that are already fully lowered.
        for item in &program.items {
            if let Item::ExportFn(e) = item {
                self.fill_export_fn(e)?;
            }
        }
        for (fnv, on) in &pending {
            self.compile_event_body(*fnv, on)?;
        }
        self.compile_global_init(program)?;
        // Fail closed: every recorded argument promotion must have been
        // applied at a lowering site, or a region value would dangle.
        for a in &self.analyzer.region_arg_promotions {
            if !self.promoted_args.contains(a) {
                return Err(format!(
                    "codegen: region argument promotion recorded but never applied (address {:#x})",
                    a
                ));
            }
        }
        Ok(())
    }

    /// L3: Generate vtables for trait implementations.
    /// For each `impl Trait for Struct`, create a vtable global containing
    /// function pointers to the trait methods.
    fn generate_vtables(&mut self, program: &'p Program) -> Result<(), String> {
        let ptr_ty = self.ctx.ptr_type(AddressSpace::default());

        for item in &program.items {
            if let Item::Impl(im) = item {
                // Only process trait implementations
                if let Some(trait_name) = &im.trait_name {
                    let struct_name = &im.target;
                    let vtable_key = format!("{}::{}", trait_name, struct_name);

                    // Get the trait's method signatures to determine vtable layout
                    let trait_methods = self.get_trait_methods(trait_name)?;

                    // Create vtable struct type: one function pointer per method
                    let fn_ptr_ty = ptr_ty;
                    let vtable_fields: Vec<_> = trait_methods.iter().map(|_| fn_ptr_ty.into()).collect();
                    let vtable_ty = self.ctx.struct_type(&vtable_fields, false);

                    // Store the vtable type for this trait
                    self.vtable_types.insert(trait_name.clone(), vtable_ty);

                    // Create the vtable global with initializers
                    let mut initializers: Vec<BasicValueEnum<'ctx>> = Vec::new();
                    for method_name in &trait_methods {
                        let method_key = format!("{}::{}", struct_name, method_name);
                        let fnv = self.method_fns.get(&method_key)
                            .ok_or_else(|| format!("codegen: missing method '{}' for trait impl '{}'", method_name, vtable_key))?;
                        initializers.push(fnv.as_global_value().as_pointer_value().into());
                    }

                    // Create the global vtable constant
                    let vtable_global = self.module.add_global(vtable_ty, None, &format!("aegis_vtable_{}", mangle_name(&vtable_key)));
                    let vtable_const = vtable_ty.const_named_struct(&initializers);
                    vtable_global.set_initializer(&vtable_const);
                    vtable_global.set_constant(true);
                    vtable_global.set_linkage(Linkage::Internal);

                    self.vtable_globals.insert(vtable_key, vtable_global.as_pointer_value());
                }
            }
        }
        Ok(())
    }

    /// Get the method names declared in a trait.
    fn get_trait_methods(&self, trait_name: &str) -> Result<Vec<String>, String> {
        // Handle generic trait names like "Sink[Int]" - extract base name "Sink"
        let base_name = if let Some(bracket_pos) = trait_name.find('[') {
            &trait_name[..bracket_pos]
        } else {
            trait_name
        };
        
        let traits = self.analyzer.traits();
        let trait_info = traits.get(base_name)
            .ok_or_else(|| format!("codegen: unknown trait '{}'", base_name))?;
        Ok(trait_info.methods.iter().map(|m| m.name.clone()).collect())
    }

    fn declare_event_handlers(
        &mut self,
        im: &'p ImplDef,
        pending: &mut Vec<(FunctionValue<'ctx>, crate::ast::OnStmt)>,
    ) -> Result<(), String> {
        for m in &im.methods {
            for stmt in &m.body {
                if let Stmt::On(on) = stmt {
                    let Some(name) = event_name(&on.event) else {
                        return Err(format!(
                            "codegen: 'on' at {}:{} needs a named event",
                            on.line, on.col
                        ));
                    };
                    let mut param_tys: Vec<BasicMetadataTypeEnum<'ctx>> = Vec::new();
                    let mut payloads: Vec<RType> = Vec::new();
                    // L5b: an on-handler inside an actor impl also receives the
                    // targeted instance as its first argument.
                    if self.actor_types.contains(&im.target) {
                        param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into());
                    }
                    for p in &on.params {
                        let rt = self.rtype_of(&p.ty, Some(&im.target));
                        payloads.push(rt.clone());
                        match &rt {
                            RType::List(_) => {
                                param_tys.push(self.ctx.i64_type().into());
                                param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into());
                            }
                            RType::Named(_) => {
                                param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into())
                            }
                            RType::Empty => {}
                            other => param_tys.push(self.basic_ty(other)?.into()),
                        }
                    }
                    let fnv = self.ensure_function(
                        &format!("aegis_event_{}", name),
                        param_tys,
                        None,
                    )?;
                    self.event_id(&name);
                    self.event_payloads.insert(name.clone(), payloads);
                    if self.actor_types.contains(&im.target) {
                        self.event_actors.insert(name.clone(), im.target.clone());
                    }
                    self.event_fns.insert(name, fnv);
                    pending.push((fnv, on.clone()));
                }
            }
        }
        Ok(())
    }

    /// One shim per event whose payload can cross the queue: it reads the
    /// slot-encoded payload out of the runtime's current event and calls the
    /// real handler with natively typed arguments. Events whose payload is not
    /// queueable (or that have no handler at all) get no shim; `emit` of those
    /// is rejected in async mode, and handler-less events are dropped.
    fn compile_event_shims(&mut self) -> Result<Vec<(u64, FunctionValue<'ctx>)>, String> {
        let mut events: Vec<(u64, String)> = self
            .event_ids
            .iter()
            .map(|(name, id)| (*id, name.clone()))
            .collect();
        events.sort();
        let i64t = self.ctx.i64_type();
        let mut out = Vec::new();
        for (id, name) in events {
            let payloads = match self.event_payloads.get(&name) {
                Some(p) => p.clone(),
                None => continue,
            };
            if !payloads.iter().all(Self::queueable) {
                continue;
            }
            let Some(handler) = self.event_fns.get(&name).copied() else {
                continue;
            };
            let arg_fn =
                self.ensure_function("aegis_event_arg", vec![i64t.into()], Some(i64t.into()))?;
            let shim = self.module.add_function(
                &format!("aegis_shim_{}", name),
                self.ctx.void_type().fn_type(&[], false),
                Some(Linkage::External),
            );
            self.begin_function(shim);
            let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
            // L5b: route the message to the targeted actor instance, which the
            // handler takes as its first argument.
            if self.event_actors.contains_key(&name) {
                let ptr = self.ctx.ptr_type(AddressSpace::default());
                let target_fn =
                    self.ensure_function("aegis_event_target", vec![], Some(i64t.into()))?;
                let inst_fn = self.ensure_function(
                    "aegis_actor_instance",
                    vec![i64t.into()],
                    Some(ptr.into()),
                )?;
                let handle = self
                    .builder
                    .build_call(target_fn, &[], "ev_target")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                let inst = self
                    .builder
                    .build_call(inst_fn, &[handle.into()], "actor_inst")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                call_args.push(inst.into());
            }
            for (idx, rt) in payloads.iter().enumerate() {
                let raw = self
                    .builder
                    .build_call(
                        arg_fn,
                        &[i64t.const_int(idx as u64, false).into()],
                        "ev_arg",
                    )
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                let native = self.from_slot64(raw, rt)?;
                call_args.push(native.into());
            }
            self.builder
                .build_call(handler, &call_args, "")
                .map_err(|e| e.to_string())?;
            self.builder.build_return(None).map_err(|e| e.to_string())?;
            self.block_terminated = true;
            out.push((id, shim));
        }
        Ok(out)
    }

    /// Generate `aegis_main` for `--main Struct::method`: call the entry method
    /// on a zeroed instance, then drain the event queue through the shims until
    /// it is empty (handlers that emit in turn are drained by the same loop).
    /// The entry method's Int result becomes the returned exit code.
    fn compile_global_init(&mut self, program: &'p Program) -> Result<(), String> {
        if self.globals.is_empty() {
            return Ok(());
        }
        let has_init = program.items.iter().any(|i| matches!(i, Item::Global(g) if g.value.is_some()));
        if !has_init {
            return Ok(());
        }
        let voidt = self.ctx.void_type();
        let fnv = self.module.add_function(
            "aegis_globals_init",
            voidt.fn_type(&[], false),
            Some(Linkage::Internal),
        );
        self.begin_function(fnv);
        self.scopes.push(HashMap::new());
        for item in &program.items {
            if let Item::Global(g) = item {
                if let Some(vexpr) = &g.value {
                    if let Some((ptr, ty)) = self.globals.get(&g.name).cloned() {
                        let (v0, vt) = self.lower_expr(vexpr)?;
                        let v = (self.value_expr(v0, &vt)?, vt);
                        self.builder.build_store(ptr, v.0).map_err(|e| e.to_string())?;
                        let _ = ty;
                    }
                }
            }
        }
        self.builder.build_return(None).map_err(|e| e.to_string())?;
        self.scopes.pop();
        self.block_terminated = true;
        Ok(())
    }

    fn compile_entry_point(&mut self, program: &'p Program) -> Result<(), String> {
        let Some((sname, mname)) = self.main_spec.clone() else {
            return Ok(());
        };
        let mut target: Option<&'p Method> = None;
        for item in &program.items {
            if let Item::Impl(im) = item {
                if im.target == sname {
                    for m in &im.methods {
                        if m.name == mname {
                            target = Some(m);
                        }
                    }
                }
            }
        }
        let m = target.ok_or_else(|| {
            format!("codegen: --main target '{}::{}' does not exist", sname, mname)
        })?;
        if m.params.len() != 1 || m.params[0].name != "self" {
            return Err(format!(
                "codegen: --main target '{}::{}' must take only `self`; aegis_main builds the instance",
                sname, mname
            ));
        }
        let key = format!("{}::{}", sname, mname);
        let ret_rt = self.method_returns.get(&key).cloned().flatten();
        match &ret_rt {
            None | Some(RType::Int) | Some(RType::Result(_, _)) => {}
            Some(other) => {
                return Err(format!(
                    "codegen: --main target '{}::{}' must return nothing, Int or Result, returns {:?}",
                    sname, mname, other
                ))
            }
        }
        let returns_result = matches!(ret_rt, Some(RType::Result(_, _)));
        let callee = *self
            .method_fns
            .get(&key)
            .ok_or_else(|| format!("codegen: entry method '{}' was not compiled", key))?;
        let self_ty = self
            .layouts
            .get(&sname)
            .map(|l| l.ty)
            .ok_or_else(|| format!("codegen: unknown struct '{}' for --main", sname))?;

        let shims = self.compile_event_shims()?;

        let i32t = self.ctx.i32_type();
        let i64t = self.ctx.i64_type();
        let main_fn = self.module.add_function(
            "aegis_main",
            i32t.fn_type(&[], false),
            Some(Linkage::External),
        );
        self.begin_function(main_fn);
        let crash_handler = self.ensure_function("aegis_install_crash_handler", vec![], None)?;
        self.builder
            .build_call(crash_handler, &[], "")
            .map_err(|e| e.to_string())?;

        let threads = crate::report::get_threads();
        if threads > 1 {
            let init_fn = self.ensure_function("aegis_threads_init", vec![i64t.into()], Some(i64t.into()))?;
            self.builder
                .build_call(init_fn, &[i64t.const_int(threads as u64, false).into()], "threads.init")
                .map_err(|e| e.to_string())?;
        }


        let self_ptr = self.entry_alloca(self_ty.into(), "main_self")?;
        self.builder
            .build_store(self_ptr, self_ty.const_zero())
            .map_err(|e| e.to_string())?;
        if let Some(init_fn) = self.module.get_function("aegis_globals_init") {
            self.builder.build_call(init_fn, &[], "globals_init").map_err(|e| e.to_string())?;
        }
        // A Result-returning entry uses the sret convention: out-ptr first.
        let res_slot = if returns_result {
            let wty = self.ctx.struct_type(
                &[self.ctx.bool_type().into(), i64t.into()],
                false,
            );
            let slot = self.entry_alloca(wty.into(), "main_res")?;
            self.builder
                .build_store(slot, wty.const_zero())
                .map_err(|e| e.to_string())?;
            Some(slot)
        } else {
            None
        };
        let seed = match res_slot {
            Some(slot) => {
                self.builder
                    .build_call(callee, &[slot.into(), self_ptr.into()], "seed")
                    .map_err(|e| e.to_string())?
            }
            None => self
                .builder
                .build_call(callee, &[self_ptr.into()], "seed")
                .map_err(|e| e.to_string())?,
        };
        let seed_code = match &ret_rt {
            Some(RType::Int) => Some(seed.try_as_basic_value().unwrap_basic().into_int_value()),
            _ => None,
        };

        let done_bb = self.append_block("ev_done");

        // Register event shims with the runtime dispatcher (MT3).
        let register = self.ensure_function(
            "aegis_event_register",
            vec![i64t.into(), self.ctx.ptr_type(AddressSpace::default()).into()],
            None,
        )?;
        let mut cases = shims;
        cases.sort_by_key(|(id, _)| *id);
        for (id, shim) in cases.iter() {
            self.builder
                .build_call(
                    register,
                    &[
                        i64t.const_int(*id as u64, false).into(),
                        shim.as_global_value().as_pointer_value().into(),
                    ],
                    "",
                )
                .map_err(|e| e.to_string())?;
        }
        let loop_fn = self.ensure_function("aegis_event_loop", vec![], None)?;
        self.builder
            .build_call(loop_fn, &[], "")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_unconditional_branch(done_bb)
            .map_err(|e| e.to_string())?;

        self.move_to(done_bb);
        let code = if let (Some(slot), true) = (res_slot, returns_result) {
            // exit = ok ? 0 : (err payload as Int when E is Int, else 1)
            let wty = self.ctx.struct_type(
                &[self.ctx.bool_type().into(), i64t.into()],
                false,
            );
            let agg = self
                .builder
                .build_load(wty.as_basic_type_enum(), slot, "res")
                .map_err(|e| e.to_string())?
                .into_struct_value();
            let tag = self
                .builder
                .build_extract_value(agg, 0, "res.tag")
                .map_err(|e| e.to_string())?
                .into_int_value();
            let payload = self
                .builder
                .build_extract_value(agg, 1, "res.payload")
                .map_err(|e| e.to_string())?
                .into_int_value();
            // Surface the error before exiting: an exit code alone is not a
            // diagnostic. Str/Int payloads print; other payloads only exit.
            let err_bb = self.append_block("main_err");
            let exit_bb = self.append_block("main_exit");
            self.builder
                .build_conditional_branch(tag, exit_bb, err_bb)
                .map_err(|e| e.to_string())?;
            self.move_to(err_bb);
            if let Some(RType::Result(_, err_ty)) = &ret_rt {
                match &**err_ty {
                    RType::Str => {
                        let f = self.ensure_function(
                            "aegis_print_exit_error_str",
                            vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                            None,
                        )?;
                        let p = self
                            .builder
                            .build_int_to_ptr(payload, self.ctx.ptr_type(AddressSpace::default()), "errp")
                            .map_err(|e| e.to_string())?;
                        self.builder.build_call(f, &[p.into()], "").map_err(|e| e.to_string())?;
                    }
                    RType::Int => {
                        let f = self.ensure_function(
                            "aegis_print_exit_error_int",
                            vec![i64t.into()],
                            None,
                        )?;
                        self.builder.build_call(f, &[payload.into()], "").map_err(|e| e.to_string())?;
                    }
                    _ => {}
                }
            }
            self.builder
                .build_unconditional_branch(exit_bb)
                .map_err(|e| e.to_string())?;
            self.move_to(exit_bb);
            // ok carries no exit code for Result[Empty, _]: exit 0. When the
            // error payload is an Int, it IS the exit code (err(42) -> 42);
            // any other payload (String, ...) falls back to 1.
            let ok_code = match &ret_rt {
                Some(RType::Result(ok_ty, _)) if matches!(**ok_ty, RType::Empty) => {
                    i32t.const_zero()
                }
                _ => self
                    .builder
                    .build_int_truncate(payload, i32t, "exit_ok")
                    .map_err(|e| e.to_string())?,
            };
            let err_code = match &ret_rt {
                Some(RType::Result(_, err_ty)) if matches!(**err_ty, RType::Int) => self
                    .builder
                    .build_int_truncate(payload, i32t, "exit_err")
                    .map_err(|e| e.to_string())?,
                _ => i32t.const_int(1, false),
            };
            self.builder
                .build_select(tag, ok_code, err_code, "exit")
                .map_err(|e| e.to_string())?
                .into_int_value()
        } else {
            match seed_code {
                Some(v) => self
                    .builder
                    .build_int_truncate(v, i32t, "exit_code")
                    .map_err(|e| e.to_string())?,
                None => i32t.const_zero(),
            }
        };
        self.builder
            .build_return(Some(&code))
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;
        Ok(())
    }

    /// Pass 1: register the method's ABI + function symbol so any other method
    /// (in this or a later impl block) can already call it by name.
    fn declare_method(&mut self, im: &'p ImplDef, m: &'p Method) -> Result<(), String> {
        let struct_name = im.target.clone();
        let base = format!("aegis_{}_{}", mangle_name(&struct_name), mangle_name(&m.name));
        let mut fn_name = base.clone();
        let mut n = 0;
        while self.module.get_function(&fn_name).is_some() {
            n += 1;
            fn_name = format!("{}_{}", base, n);
        }

        let mut param_tys: Vec<BasicMetadataTypeEnum<'ctx>> = Vec::new();
        for p in &m.params {
            // Sealed builtin methods take `self` by value (i64/f64/i8*);
            // struct methods pass `self` by pointer so they can mutate state.
            let rt = if p.name == "self" {
                builtin_impl_rt(&struct_name).unwrap_or_else(|| RType::Named(struct_name.clone()))
            } else {
                self.rtype_of(&p.ty, Some(&struct_name))
            };
            match &rt {
                // A List[T] crosses the C ABI as two scalars: {i64 len, ptr handle}.
                // The Microsoft x64 convention passes >8-byte aggregates by hidden
                // reference, so a single by-value {i64, ptr} param would receive
                // garbage from a clang-compiled caller.
                RType::List(_) => {
                    param_tys.push(self.ctx.i64_type().into());
                    param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into());
                }
                RType::Named(_) => param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into()),
                // L3: Trait references are passed as pointers to the { object_ptr, vtable_ptr } struct
                RType::TraitRef(_) => param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into()),
                RType::Empty => {}
                other => param_tys.push(self.basic_ty(other)?.into()),
            }
        }
        let ret_rt = m.ret_ty.as_ref().map(|t| self.rtype_of(t, Some(&struct_name)));
        let is_agg = ret_rt.as_ref().is_some_and(|rt| match rt {
            RType::Result(_, _) | RType::Option(_) | RType::Named(_) => true,
            _ => false,
        });
        let mut abi_params: Vec<BasicMetadataTypeEnum<'ctx>> = Vec::new();
        if is_agg {
            abi_params.push(self.ctx.ptr_type(AddressSpace::default()).into());
        }
        abi_params.extend(param_tys);
        let ret_ty = match &ret_rt {
            None | Some(RType::Empty) => None,
            Some(rt) => Some(self.basic_ty(rt)?),
        };
        let fn_ty = if is_agg {
            self.ctx.void_type().fn_type(&abi_params, false)
        } else {
            match &ret_ty {
                None => self.ctx.void_type().fn_type(&abi_params, false),
                Some(rt) => rt.fn_type(&abi_params, false),
            }
        };
        let fnv = self.module.add_function(&fn_name, fn_ty, Some(Linkage::External));
        self.method_fns
            .insert(format!("{}::{}", struct_name, m.name), fnv);
        self.method_returns
            .insert(format!("{}::{}", struct_name, m.name), ret_rt.clone());
        Ok(())
    }

    /// Pass 2: lower a declared method's body.
    fn fill_method(&mut self, im: &'p ImplDef, m: &'p Method) -> Result<(), String> {
        let struct_name = im.target.clone();
        let key = format!("{}::{}", struct_name, m.name);
        let fnv = self
            .method_fns
            .get(&key)
            .copied()
            .ok_or_else(|| format!("codegen: method '{}' was never declared", key))?;
        let ret_rt = self.method_returns.get(&key).cloned().unwrap_or(None);
        let is_agg = ret_rt.as_ref().is_some_and(|rt| match rt {
            RType::Result(_, _) | RType::Option(_) | RType::Named(_) => true,
            _ => false,
        });

        self.begin_function(fnv);
        if is_agg {
            self.result_ptr = Some(
                fnv.get_nth_param(0)
                    .ok_or("codegen: result pointer param missing")?
                    .into_pointer_value(),
            );
        }
        self.cur_ret_rt = ret_rt.clone();
        self.cur_ensures = m
            .ensures
            .as_ref()
            .map(|e| (e, format!("{}.{}: ensures failed at {}:{}", struct_name, m.name, m.line, m.col)));

        let mut abi_idx = if is_agg { 1 } else { 0 };
        for (_i, p) in m.params.iter().enumerate() {
            let abi_i = abi_idx;
            let rt = if p.name == "self" {
                builtin_impl_rt(&struct_name).unwrap_or_else(|| RType::Named(struct_name.clone()))
            } else {
                self.rtype_of(&p.ty, Some(&struct_name))
            };
            match &rt {
                RType::Empty => {}
                RType::List(_) => {
                    let pty = self.basic_ty(&rt)?;
                    let slot = self.entry_alloca(pty, &p.name)?;
                    let len = fnv
                        .get_nth_param(abi_i as u32)
                        .ok_or_else(|| format!("codegen: list len param missing ({})", p.name))?;
                    let handle = fnv
                        .get_nth_param((abi_i + 1) as u32)
                        .ok_or_else(|| format!("codegen: list handle param missing ({})", p.name))?;
                    let mut agg = pty.const_zero().into_struct_value();
                    agg = self.insert_struct(agg, len.into(), 0)?.into_struct_value();
                    agg = self.insert_struct(agg, handle.into(), 1)?.into_struct_value();
                    self.builder
                        .build_store(slot, agg)
                        .map_err(|e| e.to_string())?;
                    self.define_var(&p.name, slot, rt, false);
                    abi_idx += 2;
                }
                RType::Named(_) => {
                    // self / by-pointer struct params
                    let param = fnv
                        .get_nth_param(abi_i as u32)
                        .ok_or_else(|| format!("codegen: param {} missing", p.name))?;
                    let ptr = param.into_pointer_value();
                    self.define_var(&p.name, ptr, rt, true);
                    abi_idx += 1;
                }
                RType::TraitRef(_) => {
                    // L3: Trait references are passed as pointers to the { object_ptr, vtable_ptr } struct
                    let param = fnv
                        .get_nth_param(abi_i as u32)
                        .ok_or_else(|| format!("codegen: param {} missing", p.name))?;
                    let ptr = param.into_pointer_value();
                    self.define_var(&p.name, ptr, rt, true);
                    abi_idx += 1;
                }
                other => {
                    let pty = self.basic_ty(other)?;
                    let slot = self.entry_alloca(pty, &p.name)?;
                    let param = fnv
                        .get_nth_param(abi_i as u32)
                        .ok_or_else(|| format!("codegen: param {} missing", p.name))?;
                    self.builder.build_store(slot, param).map_err(|e| e.to_string())?;
                    self.define_var(&p.name, slot, rt, false);
                    abi_idx += 1;
                }
            }
        }

        if let Some(req) = &m.requires {
            self.emit_assert(req, &format!("{}.{}: requires failed at {}:{}", struct_name, m.name, m.line, m.col))?;
        }

        self.old_slots.clear();
        let mut olds = collect_olds(&m.body);
        if let Some(r) = &m.requires {
            collect_olds_expr(r, &mut olds);
        }
        if let Some(e) = &m.ensures {
            collect_olds_expr(e, &mut olds);
        }
        for (addr, expr) in olds {
            let (val, rty) = self.lower_expr(expr)?;
            let slot = self.entry_alloca(val.get_type(), "old")?;
            self.builder.build_store(slot, val).map_err(|e| e.to_string())?;
            self.old_slots.insert(addr, (slot, rty));
        }

        self.compile_stmts(&m.body)?;

        if !self.block_terminated {
            self.emit_ensures()?;
            self.arc_release_all(None)?;
            self.release_struct_scope(0)?;
            self.emit_ret_implied(&ret_rt)?;
        }
        Ok(())
    }

    /// Emit the function's epilogue value for a fall-through path.
    fn emit_ret_implied(&mut self, ret_rt: &Option<RType>) -> Result<(), String> {
        match ret_rt {
            None | Some(RType::Empty) => {
                self.builder.build_return(None).map_err(|e| e.to_string())?;
            }
            Some(rt) => {
                let ty = self.basic_ty(rt)?;
                self.emit_ret(Some(ty.const_zero()))?;
            }
        }
        self.block_terminated = true;
        Ok(())
    }

    /// Emit a `return`, storing into the result pointer first when the
    /// function uses the explicit aggregate out-parameter ABI.
    fn emit_ret(&mut self, v: Option<BasicValueEnum<'ctx>>) -> Result<(), String> {
        self.pop_regions_to(0)?;
        if let Some(rp) = self.result_ptr {
            if let Some(v) = v {
                self.builder.build_store(rp, v).map_err(|e| e.to_string())?;
            }
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        } else if let Some(v) = v {
            self.builder.build_return(Some(&v)).map_err(|e| e.to_string())?;
        } else {
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        }
        self.block_terminated = true;
        Ok(())
    }

    // ----- function plumbing ---------------------------------------------

    fn begin_function(&mut self, fnv: FunctionValue<'ctx>) {
        self.cur_fn = Some(fnv);
        self.scopes.clear();
        self.loop_stack.clear();
        self.alloca_seq = 0;
        self.owned_containers.clear();
        self.owned_structs.clear();
        self.stmt_depth = 0;
        self.region_depth = 0;
        self.block_terminated = false;
        self.result_ptr = None;
        self.cur_ret_rt = None;
        let entry = self.ctx.append_basic_block(fnv, "entry");
        self.cur_block = Some(entry);
        self.entry_block = Some(entry);
        self.builder.position_at_end(entry);
    }

    // L3: closure state snapshot / restore --------------------------------

    fn save_fn_state(&self) -> FnState<'ctx, 'p> {
        FnState {
            cur_fn: self.cur_fn,
            entry_block: self.entry_block,
            cur_block: self.cur_block,
            block_terminated: self.block_terminated,
            result_ptr: self.result_ptr,
            scopes: self.scopes.clone(),
            loop_stack: self.loop_stack.clone(),
            alloca_seq: self.alloca_seq,
            owned_containers: self.owned_containers.clone(),
            owned_structs: self.owned_structs.clone(),
            stmt_depth: self.stmt_depth,
            region_depth: self.region_depth,
            cur_ret_rt: self.cur_ret_rt.clone(),
            cur_ensures: self.cur_ensures.clone(),
            closure_mode: self.closure_mode,
            inferred_closure_ret: self.inferred_closure_ret.clone(),
        }
    }

    fn restore_fn_state(&mut self, s: FnState<'ctx, 'p>) {
        self.cur_fn = s.cur_fn;
        self.entry_block = s.entry_block;
        self.cur_block = s.cur_block;
        self.block_terminated = s.block_terminated;
        self.result_ptr = s.result_ptr;
        self.scopes = s.scopes;
        self.loop_stack = s.loop_stack;
        self.alloca_seq = s.alloca_seq;
        self.owned_containers = s.owned_containers;
        self.owned_structs = s.owned_structs;
        self.stmt_depth = s.stmt_depth;
        self.region_depth = s.region_depth;
        self.cur_ret_rt = s.cur_ret_rt;
        self.cur_ensures = s.cur_ensures;
        self.closure_mode = s.closure_mode;
        self.inferred_closure_ret = s.inferred_closure_ret;
        if let Some(b) = self.cur_block {
            self.builder.position_at_end(b);
        }
    }

    fn append_block(&self, name: &str) -> BasicBlock<'ctx> {
        self.ctx.append_basic_block(self.cur_fn.unwrap(), name)
    }

    fn move_to(&mut self, block: BasicBlock<'ctx>) {
        self.cur_block = Some(block);
        self.block_terminated = false;
        self.builder.position_at_end(block);
    }

    fn define_var(&mut self, name: &str, ptr: PointerValue<'ctx>, ty: RType, is_ref: bool) {
        if self.scopes.is_empty() {
            self.scopes.push(HashMap::new());
        }
        self.scopes
            .last_mut()
            .unwrap()
            .insert(name.to_string(), VarValue { ptr, ty, is_ref });
    }

    fn lookup_var(&self, name: &str) -> Option<&VarValue<'ctx>> {
        for scope in self.scopes.iter().rev() {
            if let Some(v) = scope.get(name) {
                return Some(v);
            }
        }
        None
    }

    fn entry_alloca(&mut self, ty: BasicTypeEnum<'ctx>, name: &str) -> Result<PointerValue<'ctx>, String> {
        let entry = self.entry_block.ok_or("codegen: no entry block")?;
        let saved = self.cur_block;
        let was_terminated = self.block_terminated;
        // Insert at the very top of the entry block so allocas dominate every
        // use even after the entry has been terminated by a contract branch.
        if let Some(first) = entry.get_first_instruction() {
            self.builder.position_before(&first);
        } else {
            self.builder.position_at_end(entry);
        }
        self.alloca_seq += 1;
        let p = self
            .builder
            .build_alloca(ty, &format!("{}_{}", name, self.alloca_seq))
            .map_err(|e| e.to_string())?;
        if let Some(block) = saved {
            self.builder.position_at_end(block);
            self.cur_block = saved;
            self.block_terminated = was_terminated;
        }
        Ok(p)
    }

    fn string_ptr(&mut self, s: &str) -> PointerValue<'ctx> {
        let key = s.as_bytes().to_vec();
        if let Some(p) = self.string_globals.get(&key) {
            return *p;
        }
        self.str_seq += 1;
        let gname = format!("aegis.str.{}", self.str_seq);
        // S5: a literal is an `aegis_str` header {len, hash, data} over a
        // separate NUL-terminated bytes global. hash stays 0 (the runtime
        // caches lazily), so the header global must remain writable.
        let arr = self.ctx.const_string(s.as_bytes(), true);
        let arr_ty = arr.get_type();
        let bytes = self.module.add_global(
            arr_ty,
            Some(AddressSpace::default()),
            &format!("{}.bytes", gname),
        );
        bytes.set_initializer(&arr);
        let i64t = self.ctx.i64_type();
        let ptrt = self.ctx.ptr_type(AddressSpace::default());
        let sty = self
            .ctx
            .struct_type(&[i64t.into(), i64t.into(), ptrt.into()], false);
        let hdr = self.ctx.const_struct(
            &[
                i64t.const_int(s.len() as u64, false).into(),
                i64t.const_zero().into(),
                bytes.as_pointer_value().into(),
            ],
            false,
        );
        let gv = self.module.add_global(sty, Some(AddressSpace::default()), &gname);
        gv.set_initializer(&hdr);
        gv.set_alignment(8);
        let p = gv.as_pointer_value().const_cast(ptrt);
        self.string_globals.insert(key, p);
        p
    }

    fn to_str_value(
        &mut self,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let i64t = self.ctx.i64_type();
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        match (rt.clone(), v) {
            (RType::Str, BasicValueEnum::PointerValue(pv)) => Ok(pv.into()),
            // I1: sized ints print through the i64 path after widening to i64
            // (sign-extend signed widths, zero-extend unsigned so the decimal
            // is the value). f32 widens to f64 for the float path.
            (RType::I8 | RType::I16 | RType::I32, BasicValueEnum::IntValue(i)) => {
                let w = self
                    .builder
                    .build_int_s_extend(i, i64t, "sext64")
                    .map_err(|e| e.to_string())?;
                let f =
                    self.ensure_function("aegis_str_of_int", vec![i64t.into()], Some(ptr.into()))?;
                let r = self
                    .builder
                    .build_call(f, &[w.into()], "str")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok(r)
            }
            (RType::U8 | RType::U16 | RType::U32 | RType::U64, BasicValueEnum::IntValue(i)) => {
                let w = if i.get_type() == i64t {
                    i
                } else {
                    self.builder
                        .build_int_z_extend(i, i64t, "zext64")
                        .map_err(|e| e.to_string())?
                };
                let f =
                    self.ensure_function("aegis_str_of_int", vec![i64t.into()], Some(ptr.into()))?;
                let r = self
                    .builder
                    .build_call(f, &[w.into()], "str")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok(r)
            }
            (RType::F32, BasicValueEnum::FloatValue(fv)) => {
                let w = self
                    .builder
                    .build_float_ext(fv, self.ctx.f64_type(), "fpext64")
                    .map_err(|e| e.to_string())?;
                let f = self.ensure_function(
                    "aegis_str_of_float",
                    vec![self.ctx.f64_type().into()],
                    Some(ptr.into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[w.into()], "str")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok(r)
            }
            (RType::Int, BasicValueEnum::IntValue(i)) => {
                let f =
                    self.ensure_function("aegis_str_of_int", vec![i64t.into()], Some(ptr.into()))?;
                let r = self
                    .builder
                    .build_call(f, &[i.into()], "str")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok(r)
            }
            (RType::Bool, BasicValueEnum::IntValue(i)) => {
                let w = self
                    .builder
                    .build_int_z_extend(i, i64t, "b64")
                    .map_err(|e| e.to_string())?;
                let f = self.ensure_function(
                    "aegis_str_of_bool",
                    vec![i64t.into()],
                    Some(ptr.into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[w.into()], "str")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok(r)
            }
            (RType::Float, BasicValueEnum::FloatValue(fv)) => {
                let f = self.ensure_function(
                    "aegis_str_of_float",
                    vec![self.ctx.f64_type().into()],
                    Some(ptr.into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[fv.into()], "str")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok(r)
            }
            (other, _) => Err(format!("codegen: cannot convert {:?} to string", other)),
        }
    }

    /// L6: lower an interpolation hole that carries a format specifier. The
    /// value is converted with the spec's type conversion, then padded to the
    /// field width with the alignment/fill. Runtime helpers:
    /// `aegis_str_fmt_float(double, i64 prec)`, `aegis_str_fmt_int(i64, i64
    /// width, i64 fill, i64 align)`, `aegis_str_pad(char*, i64 width, i64
    /// fill, i64 align)`.
    fn lower_formatted_hole(
        &mut self,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
        spec: &crate::ast::FormatSpec,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        use crate::ast::{Align, SpecType};
        let i64t = self.ctx.i64_type();
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let fill = spec.fill.unwrap_or(' ');
        let align = match spec.align {
            Some(Align::Left) => 0i64,
            Some(Align::Right) => 1i64,
            Some(Align::Center) => 2i64,
            None => {
                // numeric defaults to right, strings to left
                if matches!(rt, RType::Str) {
                    0i64
                } else {
                    1i64
                }
            }
        };

        // 1. type conversion.
        let base: BasicValueEnum<'ctx> = match (rt, spec.ty) {
            (RType::Float, SpecType::F | SpecType::G) => {
                let prec = spec.precision.unwrap_or(if spec.ty == SpecType::F { 6 } else { -1 });
                let f = self.ensure_function(
                    "aegis_str_fmt_float",
                    vec![self.ctx.f64_type().into(), i64t.into()],
                    Some(ptr.into()),
                )?;
                let p = v.into_float_value();
                self.builder
                    .build_call(f, &[p.into(), i64t.const_int(prec as u64, false).into()], "fmt")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
            }
            (RType::Int, SpecType::D | SpecType::G) => {
                let iv = v.into_int_value();
                let width = spec.width.unwrap_or(0);
                let f = self.ensure_function(
                    "aegis_str_fmt_int",
                    vec![i64t.into(), i64t.into(), i64t.into(), i64t.into()],
                    Some(ptr.into()),
                )?;
                self.builder
                    .build_call(
                        f,
                        &[
                            iv.into(),
                            i64t.const_int(width as u64, false).into(),
                            i64t.const_int(fill as u64, false).into(),
                            i64t.const_int(align as u64, false).into(),
                        ],
                        "fmt",
                    )
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
            }
            _ => self.to_str_value(v, rt)?,
        };

        // 2. width padding for non-numeric or non-width-handled conversions.
        if let Some(width) = spec.width {
            if !matches!((rt, spec.ty), (RType::Int, SpecType::D | SpecType::G)) {
                let f = self.ensure_function(
                    "aegis_str_pad",
                    vec![ptr.into(), i64t.into(), i64t.into(), i64t.into()],
                    Some(ptr.into()),
                )?;
                let w = self.builder
                    .build_call(
                        f,
                        &[
                            base.into(),
                            i64t.const_int(width as u64, false).into(),
                            i64t.const_int(fill as u64, false).into(),
                            i64t.const_int(align as u64, false).into(),
                        ],
                        "pad",
                    )
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok(w);
            }
        }
        Ok(base)
    }

    fn assert_fail(&mut self, msg: &str) -> Result<(), String> {
        let msg_ptr = self.string_ptr(msg);
        self.builder
            .build_call(self.assert_fail, &[msg_ptr.into()], "")
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// `if (!cond) assert_fail(msg)` inside a fresh live block.
    fn emit_assert(&mut self, expr: &Expr, msg: &str) -> Result<(), String> {
        let (cond, _) = self.lower_expr(expr)?;
        let i1 = self.to_i1(cond)?;
        let zero = self.ctx.bool_type().const_zero();
        let negated = self
            .builder
            .build_int_compare(IntPredicate::EQ, i1, zero, "")
            .map_err(|e| e.to_string())?;
        let fail = self.append_block("contract.fail");
        let cont = self.append_block("contract.cont");
        self.builder
            .build_conditional_branch(negated, fail, cont)
            .map_err(|e| e.to_string())?;
        self.move_to(fail);
        self.assert_fail(msg)?;
        self.builder
            .build_unreachable()
            .map_err(|e| e.to_string())?;
        self.move_to(cont);
        Ok(())
    }

    fn to_i1(&self, v: BasicValueEnum<'ctx>) -> Result<IntValue<'ctx>, String> {
        match v {
            BasicValueEnum::IntValue(i) => Ok(i),
            other => Err(format!("codegen: expected boolean condition, got {}", other.get_type())),
        }
    }

    /// Evaluate the current method's `ensures` expression (if any) and assert
    /// it. Called right before every `return`.
    fn emit_ensures(&mut self) -> Result<(), String> {
        let pair = self.cur_ensures.as_ref().map(|(e, m)| (*e, m.clone()));
        if let Some((expr, msg)) = pair {
            self.emit_assert(expr, &msg)?;
        }
        Ok(())
    }

    // ----- ARC (reference-counted List/Map handles) -----------------------

    /// A `List[T]` value is `{ i64 len, ptr runtime }`; a `Map[K,V]` value is
    /// a bare handle (`ptr`). Return the runtime handle for either.
    fn container_handle(&self, v: BasicValueEnum<'ctx>, rt: &RType) -> Result<PointerValue<'ctx>, String> {
        match (rt, v) {
            // An `is_ref` List (match payload / parameter) is already the raw
            // runtime handle; a by-value List is {len, handle}.
            (RType::List(_), BasicValueEnum::PointerValue(p)) => Ok(p),
            (RType::List(_), v) => self
                .builder
                .build_extract_value(v.into_struct_value(), 1, "l.rt")
                .map_err(|e| e.to_string())
                .map(|b| b.into_pointer_value()),
            (RType::Map(_, _) | RType::Func(_, _), v) => Ok(v.into_pointer_value()),
            (other, _) => Err(format!("codegen: {:?} is not a container", other)),
        }
    }

    /// A referenced container (`is_ref` var: match-bound payload or parameter)
    /// holds the raw runtime handle. Spill it into a fresh slot holding the
    /// ordinary by-value representation so builtin method lowering can load it.
    fn spill_container_ref(
        &mut self,
        handle: PointerValue<'ctx>,
        rt: &RType,
    ) -> Result<PointerValue<'ctx>, String> {
        let i64t = self.ctx.i64_type();
        match rt {
            RType::List(elem) => {
                let lenf = self.ensure_function(
                    "aegis_list_len",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(i64t.into()),
                )?;
                let len = self
                    .builder
                    .build_call(lenf, &[handle.into()], "ref.len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let lv = self.make_list_value(handle, len, elem)?;
                let slot = self.entry_alloca(lv.get_type(), "_refsl")?;
                self.builder.build_store(slot, lv).map_err(|e| e.to_string())?;
                Ok(slot)
            }
            RType::Map(_, _) => {
                let pt = self.ctx.ptr_type(AddressSpace::default());
                let slot = self.entry_alloca(pt.into(), "_refsl")?;
                self.builder.build_store(slot, handle).map_err(|e| e.to_string())?;
                Ok(slot)
            }
            other => Err(format!("codegen: {:?} is not a container", other)),
        }
    }

    fn container_ty(rt: &RType) -> bool {
        // Closures are reference-counted like List/Map: values are pointers
        // to an `aegis_env` with the same retain/release discipline.
        matches!(rt, RType::List(_) | RType::Map(_, _) | RType::Func(_, _))
    }

    /// R-5.3: a promoted value is a brand-new global allocation, so it owns
    /// its reference exactly like a fresh container expression.
    fn expr_fresh_or_promoted(&self, e: &Expr) -> bool {
        self.expr_fresh_container(e) || self.analyzer.region_promotions.contains(&e.addr())
    }

    /// Runtime slot kind for an element type: the tag a container stores so
    /// it can release its elements when it dies. Unknown/never-freed classes
    /// map to 0 (conservative: leak, never double free).
    fn slot_kind(rt: &RType) -> i64 {
        match rt {
            RType::List(_) => 1,
            RType::Map(_, _) => 2,
            RType::Str => 3,
            RType::Func(_, _) => 4,
            RType::Named(_) => 5,
            _ => 0,
        }
    }

    /// Compiler/runtime builtin methods that return a freshly allocated
    /// container (nothing else owns it). `pop` transfers the removed slot's
    /// reference to the caller (the runtime does not release it).
    fn builtin_fresh_name(name: &str) -> bool {
        matches!(
            name,
            "reverse" | "dedupe" | "slice" | "map" | "filter" | "sort" | "keys" | "values"
                | "split" | "pop"
        )
    }

    /// R9: freshness of a method name when the receiver type is unknown.
    /// `fresh_returns` holds every container-returning method name of the
    /// program: true only when all of them are fresh, so a name shared by a
    /// fresh and a borrowing method is conservatively treated as borrowing.
    fn name_is_fresh(&self, name: &str) -> bool {
        match self.fresh_returns.get(name) {
            Some(all_fresh) => *all_fresh,
            None => Self::builtin_fresh_name(name),
        }
    }

    /// Whether evaluating `e` yields an already-owned *fresh* container
    /// handle (nothing else holds a reference), as opposed to borrowing an
    /// existing one. Fresh values must not be retained when a local takes
    /// ownership; borrowed ones must.
    fn expr_fresh_container(&self, e: &Expr) -> bool {
        match e {
            Expr::List(_) | Expr::Map(_) | Expr::Lambda(_) => true,
            Expr::MethodCall(_, name, _) => self.name_is_fresh(name),
            // A closure call returns the reference its env slot retained on
            // return, so the caller owns it (see the closure return path).
            Expr::Call(callee, _) => match &**callee {
                Expr::Lambda(_) => true,
                Expr::Ident(n) => {
                    matches!(self.lookup_var(n).map(|v| &v.ty), Some(RType::Func(_, _)))
                }
                _ => false,
            },
            // Value blocks hand out an owned reference (transferred,
            // retained, promoted or freshly produced).
            Expr::Match(_) | Expr::If(_) | Expr::Block(_) | Expr::Region(_) => true,
            _ => false,
        }
    }

    /// R9: decide, for every container-returning method, whether all of its
    /// return paths hand back a fresh handle. The result is stored by name
    /// (conservatively, see `name_is_fresh`) in `fresh_returns` so call sites
    /// stop retaining results that are already owned. Runs to a least
    /// fixpoint starting from "borrowed": a recursive method never promotes
    /// itself, and a shared name only stays fresh when every method agrees.
    fn analyze_fresh_returns(&mut self, program: &'p Program) {
        let mut methods: Vec<(&str, &'p Method)> = Vec::new();
        for item in &program.items {
            if let Item::Impl(im) = item {
                for m in &im.methods {
                    if matches!(
                        m.ret_ty,
                        Some(Type::List(_) | Type::Map(_, _) | Type::Func(_, _))
                    ) {
                        methods.push((im.target.as_str(), m));
                    }
                }
            }
        }
        let mut fresh: HashMap<String, bool> = HashMap::new();
        loop {
            let by_name = Self::aggregate_fresh_by_name(&methods, &fresh);
            let mut changed = false;
            for (target, m) in &methods {
                let key = format!("{}::{}", target, m.name);
                let mut vars = HashSet::new();
                let val = Self::stmts_returns_fresh(&m.body, &mut vars, &by_name).unwrap_or(false);
                if fresh.get(&key).copied().unwrap_or(false) != val {
                    fresh.insert(key, val);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        self.fresh_returns = Self::aggregate_fresh_by_name(&methods, &fresh);
    }

    fn aggregate_fresh_by_name(
        methods: &[(&str, &'p Method)],
        fresh: &HashMap<String, bool>,
    ) -> HashMap<String, bool> {
        let mut out: HashMap<String, bool> = HashMap::new();
        for (target, m) in methods {
            let key = format!("{}::{}", target, m.name);
            let v = fresh.get(&key).copied().unwrap_or(false);
            out.entry(m.name.clone())
                .and_modify(|e| *e = *e && v)
                .or_insert(v);
        }
        out
    }

    /// All `return` statements in `stmts` hand back a fresh container?
    /// `None` when the block has no returns. `vars` tracks locals currently
    /// holding a fresh handle; branch-local changes are dropped afterwards.
    fn stmts_returns_fresh(
        stmts: &[Stmt],
        vars: &mut HashSet<String>,
        by_name: &HashMap<String, bool>,
    ) -> Option<bool> {
        let mut seen = false;
        let mut all = true;
        for st in stmts {
            match st {
                Stmt::Let(ls) => {
                    if Self::expr_fresh_in_method(&ls.value, vars, by_name) {
                        vars.insert(ls.name.clone());
                    } else {
                        vars.remove(&ls.name);
                    }
                }
                Stmt::Assign(a) => {
                    if let Expr::Ident(n) = &a.target {
                        if Self::expr_fresh_in_method(&a.value, vars, by_name) {
                            vars.insert(n.clone());
                        } else {
                            vars.remove(n);
                        }
                    }
                }
                Stmt::Return(Some(e), ..) => {
                    seen = true;
                    all = all && Self::expr_fresh_in_method(e, vars, by_name);
                }
                Stmt::Return(None, ..) => {
                    seen = true;
                    all = false;
                }
                Stmt::If(ifs) => {
                    let mut tv = vars.clone();
                    let t = Self::stmts_returns_fresh(&ifs.then_body, &mut tv, by_name);
                    let mut ev = vars.clone();
                    let e = ifs
                        .else_body
                        .as_ref()
                        .and_then(|b| Self::stmts_returns_fresh(b, &mut ev, by_name));
                    for v in vars.clone() {
                        if !tv.contains(&v) || !ev.contains(&v) {
                            vars.remove(&v);
                        }
                    }
                    if let Some(t) = t {
                        seen = true;
                        all = all && t;
                    }
                    if let Some(e) = e {
                        seen = true;
                        all = all && e;
                    }
                }
                Stmt::Match(ms) => {
                    for arm in &ms.arms {
                        let mut av = vars.clone();
                        let mut bound = Vec::new();
                        Self::pattern_bindings(&arm.pattern, &mut bound);
                        for pat in &arm.or_patterns {
                            Self::pattern_bindings(pat, &mut bound);
                        }
                        for b in bound {
                            av.remove(&b);
                        }
                        let r = Self::stmts_returns_fresh(&arm.body, &mut av, by_name);
                        for v in vars.clone() {
                            if !av.contains(&v) {
                                vars.remove(&v);
                            }
                        }
                        if let Some(r) = r {
                            seen = true;
                            all = all && r;
                        }
                    }
                }
                Stmt::Loop(ls) => {
                    let mut lv = vars.clone();
                    if let Some(r) = Self::stmts_returns_fresh(&ls.body, &mut lv, by_name) {
                        seen = true;
                        all = all && r;
                    }
                }
                _ => {}
            }
        }
        if seen { Some(all) } else { None }
    }

    fn pattern_bindings(e: &Expr, out: &mut Vec<String>) {
        match e {
            Expr::Ident(n) if !n.contains("::") => out.push(n.clone()),
            Expr::Call(_, args) => {
                for a in args {
                    Self::pattern_bindings(a, out);
                }
            }
            _ => {}
        }
    }

    fn expr_fresh_in_method(
        e: &Expr,
        vars: &HashSet<String>,
        by_name: &HashMap<String, bool>,
    ) -> bool {
        match e {
            Expr::List(_) | Expr::Map(_) | Expr::Lambda(_) => true,
            Expr::Ident(n) => vars.contains(n),
            Expr::MethodCall(_, name, _) => match by_name.get(name) {
                Some(v) => *v,
                None => Self::builtin_fresh_name(name),
            },
            _ => false,
        }
    }

    /// Normalize a lowered expression for a *value* context (let, assign,
    /// return). An `is_ref` binding (a match payload or a `Named` parameter)
    /// lowers to the raw box pointer, but the value is the struct/enum the
    /// pointer points at: loading it keeps the store into an aggregate slot
    /// type-correct (otherwise the pointer's bytes would land in the
    /// discriminant).
    fn value_expr(
        &mut self,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        match (rt, v) {
            (RType::Named(_), BasicValueEnum::PointerValue(p)) => {
                let bt = self.basic_ty(rt)?;
                self.builder.build_load(bt, p, "ref.val").map_err(|e| e.to_string())
            }
            // A container slot and an `is_ref` binding both carry the bare
            // runtime handle; materialize the `{len, handle}` value form.
            (RType::List(elem), BasicValueEnum::PointerValue(handle)) => {
                let i64t = self.ctx.i64_type();
                let ptr = self.ctx.ptr_type(AddressSpace::default());
                let f = self.ensure_function("aegis_list_len", vec![ptr.into()], Some(i64t.into()))?;
                let len = self
                    .builder
                    .build_call(f, &[handle.into()], "len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                self.make_list_value(handle, len, elem)
            }
            (_, v) => Ok(v),
        }
    }

    /// Bind a value decoded out of a container slot to a non-ref variable. A
    /// variable read loads `basic_ty(rt)` from its slot, so the raw handle
    /// (List) or box pointer (enum) must first be brought into by-value form.
    fn bind_elem_var(
        &mut self,
        raw: BasicValueEnum<'ctx>,
        rt: &RType,
        name: &str,
    ) -> Result<(), String> {
        let v = self.value_expr(raw, rt)?;
        let slot = self.entry_alloca(v.get_type(), name)?;
        self.builder.build_store(slot, v).map_err(|e| e.to_string())?;
        self.define_var(name, slot, rt.clone(), false);
        Ok(())
    }

    fn container_retain_fn(&self, rt: &RType) -> Result<FunctionValue<'ctx>, String> {
        let name = match rt {
            RType::List(_) => "aegis_list_retain",
            RType::Map(_, _) => "aegis_map_retain",
            RType::Func(_, _) => "aegis_env_retain",
            other => return Err(format!("codegen: {:?} is not a container", other)),
        };
        self.ensure_function(
            name,
            vec![self.ctx.ptr_type(AddressSpace::default()).into()],
            None,
        )
    }

    fn container_release_fn(&self, rt: &RType) -> Result<FunctionValue<'ctx>, String> {
        let name = match rt {
            RType::List(_) => "aegis_list_release",
            RType::Map(_, _) => "aegis_map_release",
            RType::Func(_, _) => "aegis_env_release",
            other => return Err(format!("codegen: {:?} is not a container", other)),
        };
        self.ensure_function(
            name,
            vec![self.ctx.ptr_type(AddressSpace::default()).into()],
            None,
        )
    }

    /// R-3: the generated drop function for a boxed payload type. Named types
    /// have one; containers are released inline and return `None`.
    fn drop_fn_for(&mut self, rt: &RType) -> Result<Option<FunctionValue<'ctx>>, String> {
        let RType::Named(n) = rt else {
            return Ok(None);
        };
        let name = mangle_name(n);
        if let Some(f) = self.drop_fns.get(&name) {
            return Ok(Some(*f));
        }
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let fn_ty = self.ctx.void_type().fn_type(&[ptr.into()], false);
        let f = self.module.add_function(
            &format!("aegis.drop.{}", name),
            fn_ty,
            Some(Linkage::Internal),
        );
        // Insert before filling: a recursive payload type resolves to the
        // declared function instead of looping.
        self.drop_fns.insert(name, f);
        self.fill_drop_fn(n, f)?;
        Ok(Some(f))
    }

    /// R-5.3: the generated copy function for a boxed payload type. Named
    /// types have one; it promotes every heap field of the payload in place.
    /// The caller (runtime slot copy, or `promote_value`) owns the box.
    fn copy_fn_for(&mut self, rt: &RType) -> Result<Option<FunctionValue<'ctx>>, String> {
        let RType::Named(n) = rt else {
            return Ok(None);
        };
        let name = mangle_name(n);
        if let Some(f) = self.copy_fns.get(&name) {
            return Ok(Some(*f));
        }
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let f = self.module.add_function(
            &format!("aegis.copy.{}", name),
            self.ctx.void_type().fn_type(&[ptr.into()], false),
            Some(Linkage::Internal),
        );
        // Insert before filling: a recursive payload type resolves to the
        // declared function instead of looping.
        self.copy_fns.insert(name, f);
        self.fill_copy_fn(n, f)?;
        Ok(Some(f))
    }

    /// Emit the body of `aegis.copy.<Type>`: promote every heap field the
    /// payload owns (struct fields, or the active enum variant's slots).
    fn fill_copy_fn(&mut self, name: &str, f: FunctionValue<'ctx>) -> Result<(), String> {
        let state = self.save_fn_state();
        self.begin_function(f);
        let i64t = self.ctx.i64_type();
        let p = f
            .get_nth_param(0)
            .ok_or("codegen: copy function has no parameter")?
            .into_pointer_value();
        if self.enums.contains_key(name) {
            let enum_ty = *self.enum_tys.get(name).unwrap();
            let variants = self.enums.get(name).unwrap().clone();
            let merge = self.ctx.append_basic_block(f, "copy.merge");
            let default = self.ctx.append_basic_block(f, "copy.default");
            let disc_p = self
                .builder
                .build_struct_gep(enum_ty, p, 0, "disc.p")
                .map_err(|e| e.to_string())?;
            let disc = self
                .builder
                .build_load(i64t, disc_p, "disc")
                .map_err(|e| e.to_string())?
                .into_int_value();
            let mut cases: Vec<(IntValue<'ctx>, BasicBlock<'ctx>)> = Vec::new();
            for i in 0..variants.len() {
                cases.push((i64t.const_int(i as u64, false), self.ctx.append_basic_block(f, &format!("copy.c{}", i))));
            }
            self.builder
                .build_switch(disc, default, &cases)
                .map_err(|e| e.to_string())?;
            for (i, vname) in variants.iter().enumerate() {
                self.move_to(cases[i].1);
                let fields = self.enum_fields(name, vname)?;
                for (fi, fty) in fields.iter().enumerate() {
                    let sp = self
                        .builder
                        .build_struct_gep(enum_ty, p, (fi + 1) as u32, "pl.p")
                        .map_err(|e| e.to_string())?;
                    let sv = self
                        .builder
                        .build_load(i64t, sp, "pl")
                        .map_err(|e| e.to_string())?
                        .into_int_value();
                    let native = self.from_slot64(sv.into(), fty)?;
                    let promoted = self.promote_value(native, fty)?;
                    let slot = self.promoted_slot(promoted, fty)?;
                    self.builder.build_store(sp, slot).map_err(|e| e.to_string())?;
                }
                self.builder
                    .build_unconditional_branch(merge)
                    .map_err(|e| e.to_string())?;
            }
            self.move_to(default);
            self.builder
                .build_unconditional_branch(merge)
                .map_err(|e| e.to_string())?;
            self.move_to(merge);
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        } else {
            let (sty, fields) = self
                .layouts
                .get(name)
                .map(|l| (l.ty, l.fields.clone()))
                .ok_or_else(|| format!("codegen: unknown copy type '{}'", name))?;
            for (i, field) in fields.iter().enumerate() {
                let fp = self
                    .builder
                    .build_struct_gep(sty, p, i as u32, "fld.p")
                    .map_err(|e| e.to_string())?;
                let fty = field.ty.clone();
                let fv = self
                    .builder
                    .build_load(self.basic_ty(&fty)?, fp, "fld.v")
                    .map_err(|e| e.to_string())?;
                let nv = self.promote_value(fv, &fty)?;
                self.builder.build_store(fp, nv).map_err(|e| e.to_string())?;
            }
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        }
        self.restore_fn_state(state);
        Ok(())
    }

    /// Drop + copy glue pointers for a boxed payload type (null when absent).
    fn box_glue(
        &mut self,
        rt: &RType,
    ) -> Result<(PointerValue<'ctx>, PointerValue<'ctx>), String> {
        let null = self.ctx.ptr_type(AddressSpace::default()).const_null();
        let drop = self
            .drop_fn_for(rt)?
            .map(|d| d.as_global_value().as_pointer_value())
            .unwrap_or(null);
        // Only types the region checker can promote get copy glue; others get
        // a null callback (copying them faults, which the checker prevents).
        let promotable = self.analyzer.region_promotable_ty(rt);
        let copy = if promotable {
            self.copy_fn_for(rt)?
                .map(|c| c.as_global_value().as_pointer_value())
                .unwrap_or(null)
        } else {
            null
        };
        Ok((drop, copy))
    }

    /// Release one heap reference held by a slot value of type `rt`.
    fn emit_slot_release(&mut self, slot: IntValue<'ctx>, rt: &RType) -> Result<(), String> {
        let name = match Self::slot_kind(rt) {
            1 => "aegis_list_release",
            2 => "aegis_map_release",
            4 => "aegis_env_release",
            5 => "aegis_box_release",
            _ => return Ok(()),
        };
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let f = self.ensure_function(name, vec![ptr.into()], None)?;
        let p = self
            .builder
            .build_int_to_ptr(slot, ptr, "rel.p")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_call(f, &[p.into()], "")
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Release one heap reference held by a struct field.
    fn emit_field_release(&mut self, fp: PointerValue<'ctx>, rt: &RType) -> Result<(), String> {
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        match rt {
            RType::List(_) => {
                let v = self
                    .builder
                    .build_load(self.basic_ty(rt)?, fp, "fld")
                    .map_err(|e| e.to_string())?;
                let h = self
                    .builder
                    .build_extract_value(v.into_struct_value(), 1, "fld.h")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let f = self.ensure_function("aegis_list_release", vec![ptr.into()], None)?;
                self.builder
                    .build_call(f, &[h.into()], "")
                    .map_err(|e| e.to_string())?;
            }
            RType::Map(_, _) | RType::Func(_, _) => {
                let v = self
                    .builder
                    .build_load(self.basic_ty(rt)?, fp, "fld")
                    .map_err(|e| e.to_string())?;
                let f = self.container_release_fn(rt)?;
                self.builder
                    .build_call(f, &[v.into()], "")
                    .map_err(|e| e.to_string())?;
            }
            RType::Named(_) => {
                if let Some(df) = self.drop_fn_for(rt)? {
                    self.builder
                        .build_call(df, &[fp.into()], "")
                        .map_err(|e| e.to_string())?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Emit the body of `aegis.drop.<Type>`: release every heap reference the
    /// payload owns (struct fields, or the active enum variant's slots).
    fn fill_drop_fn(&mut self, name: &str, f: FunctionValue<'ctx>) -> Result<(), String> {
        let state = self.save_fn_state();
        self.begin_function(f);
        let i64t = self.ctx.i64_type();
        let p = f
            .get_nth_param(0)
            .ok_or("codegen: drop function has no parameter")?
            .into_pointer_value();
        if self.enums.contains_key(name) {
            let enum_ty = *self.enum_tys.get(name).unwrap();
            let variants = self.enums.get(name).unwrap().clone();
            let merge = self.ctx.append_basic_block(f, "drop.merge");
            let default = self.ctx.append_basic_block(f, "drop.default");
            let disc_p = self
                .builder
                .build_struct_gep(enum_ty, p, 0, "disc.p")
                .map_err(|e| e.to_string())?;
            let disc = self
                .builder
                .build_load(i64t, disc_p, "disc")
                .map_err(|e| e.to_string())?
                .into_int_value();
            let mut cases: Vec<(IntValue<'ctx>, BasicBlock<'ctx>)> = Vec::new();
            for i in 0..variants.len() {
                let bb = self.ctx.append_basic_block(f, &format!("drop.c{}", i));
                cases.push((i64t.const_int(i as u64, false), bb));
            }
            self.builder
                .build_switch(disc, default, &cases)
                .map_err(|e| e.to_string())?;
            for (i, vname) in variants.iter().enumerate() {
                self.move_to(cases[i].1);
                let fields = self.enum_fields(name, vname)?;
                for (fi, fty) in fields.iter().enumerate() {
                    let sp = self
                        .builder
                        .build_struct_gep(enum_ty, p, (fi + 1) as u32, "pl.p")
                        .map_err(|e| e.to_string())?;
                    let sv = self
                        .builder
                        .build_load(i64t, sp, "pl")
                        .map_err(|e| e.to_string())?
                        .into_int_value();
                    self.emit_slot_release(sv, fty)?;
                }
                self.builder
                    .build_unconditional_branch(merge)
                    .map_err(|e| e.to_string())?;
            }
            self.move_to(default);
            self.builder
                .build_unconditional_branch(merge)
                .map_err(|e| e.to_string())?;
            self.move_to(merge);
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        } else {
            let (sty, fields) = self
                .layouts
                .get(name)
                .map(|l| (l.ty, l.fields.clone()))
                .ok_or_else(|| format!("codegen: unknown drop type '{}'", name))?;
            for (i, field) in fields.iter().enumerate() {
                let fp = self
                    .builder
                    .build_struct_gep(sty, p, i as u32, "fld.p")
                    .map_err(|e| e.to_string())?;
                let fty = field.ty.clone();
                self.emit_field_release(fp, &fty)?;
            }
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        }
        self.restore_fn_state(state);
        Ok(())
    }

    /// R7b: the generated retain function for a payload type. It takes one
    /// reference per heap field the payload owns, mirroring the drop glue.
    fn retain_fn_for(&mut self, rt: &RType) -> Result<Option<FunctionValue<'ctx>>, String> {
        let RType::Named(n) = rt else {
            return Ok(None);
        };
        let name = mangle_name(n);
        if let Some(f) = self.retain_fns.get(&name) {
            return Ok(Some(*f));
        }
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let f = self.module.add_function(
            &format!("aegis.retain.{}", name),
            self.ctx.void_type().fn_type(&[ptr.into()], false),
            Some(Linkage::Internal),
        );
        // Insert before filling: recursive payload types resolve to the
        // declared function instead of looping.
        self.retain_fns.insert(name, f);
        self.fill_retain_fn(n, f)?;
        Ok(Some(f))
    }

    /// Take one reference to the heap fields of a struct value, so the
    /// destination owner and the source each release exactly once.
    fn retain_struct_value(
        &mut self,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
    ) -> Result<(), String> {
        if !matches!(rt, RType::Named(_)) {
            return Ok(());
        }
        let arg = match v {
            BasicValueEnum::PointerValue(p) => p,
            BasicValueEnum::StructValue(sv) => {
                let slot = self.entry_alloca(sv.get_type().into(), "retain.tmp")?;
                self.builder.build_store(slot, sv).map_err(|e| e.to_string())?;
                slot
            }
            _ => return Ok(()),
        };
        if let Some(rf) = self.retain_fn_for(rt)? {
            self.builder
                .build_call(rf, &[arg.into()], "")
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// The box now owns one reference per heap field of its payload.
    fn retain_box_payload(
        &mut self,
        rt: &RType,
        payload: PointerValue<'ctx>,
    ) -> Result<(), String> {
        if let Some(rf) = self.retain_fn_for(rt)? {
            self.builder
                .build_call(rf, &[payload.into()], "")
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Take one reference held by a slot value of type `rt`.
    fn emit_slot_retain(&mut self, slot: IntValue<'ctx>, rt: &RType) -> Result<(), String> {
        let name = match Self::slot_kind(rt) {
            1 => "aegis_list_retain",
            2 => "aegis_map_retain",
            4 => "aegis_env_retain",
            5 => "aegis_box_retain",
            _ => return Ok(()),
        };
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let f = self.ensure_function(name, vec![ptr.into()], None)?;
        let p = self
            .builder
            .build_int_to_ptr(slot, ptr, "ret.p")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_call(f, &[p.into()], "")
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Take one reference held by a struct field.
    fn emit_field_retain(&mut self, fp: PointerValue<'ctx>, rt: &RType) -> Result<(), String> {
        match rt {
            RType::List(_) | RType::Map(_, _) | RType::Func(_, _) => {
                let v = self
                    .builder
                    .build_load(self.basic_ty(rt)?, fp, "fld")
                    .map_err(|e| e.to_string())?;
                self.arc_retain_value(v, rt)?;
            }
            RType::Named(_) => {
                if let Some(rf) = self.retain_fn_for(rt)? {
                    self.builder
                        .build_call(rf, &[fp.into()], "")
                        .map_err(|e| e.to_string())?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Emit the body of `aegis.retain.<Type>`: take one reference per heap
    /// field the payload owns (struct fields, or the active enum variant).
    fn fill_retain_fn(&mut self, name: &str, f: FunctionValue<'ctx>) -> Result<(), String> {
        let state = self.save_fn_state();
        self.begin_function(f);
        let i64t = self.ctx.i64_type();
        let p = f
            .get_nth_param(0)
            .ok_or("codegen: retain function has no parameter")?
            .into_pointer_value();
        if self.enums.contains_key(name) {
            let enum_ty = *self.enum_tys.get(name).unwrap();
            let variants = self.enums.get(name).unwrap().clone();
            let merge = self.ctx.append_basic_block(f, "retain.merge");
            let default = self.ctx.append_basic_block(f, "retain.default");
            let disc_p = self
                .builder
                .build_struct_gep(enum_ty, p, 0, "disc.p")
                .map_err(|e| e.to_string())?;
            let disc = self
                .builder
                .build_load(i64t, disc_p, "disc")
                .map_err(|e| e.to_string())?
                .into_int_value();
            let mut cases: Vec<(IntValue<'ctx>, BasicBlock<'ctx>)> = Vec::new();
            for i in 0..variants.len() {
                cases.push((i64t.const_int(i as u64, false), self.ctx.append_basic_block(f, &format!("retain.c{}", i))));
            }
            self.builder
                .build_switch(disc, default, &cases)
                .map_err(|e| e.to_string())?;
            for (i, vname) in variants.iter().enumerate() {
                self.move_to(cases[i].1);
                let fields = self.enum_fields(name, vname)?;
                for (fi, fty) in fields.iter().enumerate() {
                    let sp = self
                        .builder
                        .build_struct_gep(enum_ty, p, (fi + 1) as u32, "pl.p")
                        .map_err(|e| e.to_string())?;
                    let sv = self
                        .builder
                        .build_load(i64t, sp, "pl")
                        .map_err(|e| e.to_string())?
                        .into_int_value();
                    self.emit_slot_retain(sv, fty)?;
                }
                self.builder
                    .build_unconditional_branch(merge)
                    .map_err(|e| e.to_string())?;
            }
            self.move_to(default);
            self.builder
                .build_unconditional_branch(merge)
                .map_err(|e| e.to_string())?;
            self.move_to(merge);
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        } else {
            let (sty, fields) = self
                .layouts
                .get(name)
                .map(|l| (l.ty, l.fields.clone()))
                .ok_or_else(|| format!("codegen: unknown retain type '{}'", name))?;
            for (i, field) in fields.iter().enumerate() {
                let fp = self
                    .builder
                    .build_struct_gep(sty, p, i as u32, "fld.p")
                    .map_err(|e| e.to_string())?;
                let fty = field.ty.clone();
                self.emit_field_retain(fp, &fty)?;
            }
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        }
        self.restore_fn_state(state);
        Ok(())
    }

    fn arc_list_ty(&self) -> Result<BasicTypeEnum<'ctx>, String> {
        self.basic_ty(&RType::List(Box::new(RType::Any)))
    }

    /// Retain the handle of a freshly-loaded container value.
    fn arc_retain_value(&mut self, v: BasicValueEnum<'ctx>, rt: &RType) -> Result<(), String> {
        let f = self.container_retain_fn(rt)?;
        let handle = self.container_handle(v, rt)?;
        self.builder
            .build_call(f, &[handle.into()], "arc.retain")
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Register a fresh container value as owned by the enclosing block, so
    /// the existing release set reclaims it at scope exit. Used for
    /// temporaries (receivers, closure operands) that have no local slot.
    fn adopt_temp(&mut self, v: BasicValueEnum<'ctx>, rt: &RType) -> Result<(), String> {
        if !Self::container_ty(rt) {
            return Ok(());
        }
        let slot = self.entry_alloca(self.basic_ty(rt)?, "arc.tmp")?;
        self.builder.build_store(slot, v).map_err(|e| e.to_string())?;
        self.owned_containers.push((slot, rt.clone()));
        Ok(())
    }

    /// Adopt a freshly-created List handle (raw runtime pointer) so the
    /// enclosing block releases it.
    fn adopt_list_handle(&mut self, h: PointerValue<'ctx>) -> Result<(), String> {
        let len = self.ctx.i64_type().const_zero();
        let v = self.make_list_value(h, len, &RType::Any)?;
        self.adopt_temp(v, &RType::List(Box::new(RType::Any)))
    }

    /// Emit a `release` for a `v` that owns a fresh reference, if `v` is a
    /// container. No-op for non-containers / borrowed values (callers check).
    fn emit_release_temp(&mut self, v: BasicValueEnum<'ctx>, rt: &RType) -> Result<(), String> {
        if !Self::container_ty(rt) {
            return Ok(());
        }
        let release = self.container_release_fn(rt)?;
        let handle = self.container_handle(v, rt)?;
        self.builder
            .build_call(release, &[handle.into()], "temp.release")
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// `to_slot64`-equivalent for a container value we already own: marshal
    /// into the i64 slot WITHOUT emitting a retain (caller releases `v`
    /// afterwards). Only called for `container_ty(rt)`.
    fn container_to_slot64_noretain(
        &mut self,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
    ) -> Result<IntValue<'ctx>, String> {
        let i64t = self.ctx.i64_type();
        let p = self.container_handle(v, rt)?;
        self.builder
            .build_ptr_to_int(p, i64t, "slot")
            .map_err(|e| e.to_string())
    }

    /// Marshal `v` into an owning slot (list element, map value, envelope
    /// payload). A fresh container hands its reference to the slot, so it is
    /// not retained; anything else is retained because another owner keeps
    /// its reference.
    fn slot_for_store(
        &mut self,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
        fresh: bool,
    ) -> Result<IntValue<'ctx>, String> {
        if Self::container_ty(rt) && fresh {
            self.container_to_slot64_noretain(v, rt)
        } else {
            self.to_slot64(v, rt)
        }
    }

    /// Release every owned container local, optionally keeping one slot alive
    /// (e.g. the slot being returned by value).
    fn arc_release_all(&mut self, skip: Option<PointerValue<'ctx>>) -> Result<(), String> {
        self.release_range(0, skip)
    }

    /// R-5.2: open an arena region (the matching `pop_regions_to` closes it).
    fn region_push(&mut self) -> Result<(), String> {
        let push = self.ensure_function(
            "aegis_region_push",
            vec![],
            Some(self.ctx.i64_type().into()),
        )?;
        self.builder
            .build_call(push, &[], "")
            .map_err(|e| e.to_string())?;
        self.region_depth += 1;
        Ok(())
    }

    /// Pop every region above `base` (leaving a region block, a loop body, a
    /// return or a `?` propagation all unwind arena entries).
    fn pop_regions_to(&mut self, base: usize) -> Result<(), String> {
        let pop = self.ensure_function(
            "aegis_region_pop",
            vec![],
            Some(self.ctx.i64_type().into()),
        )?;
        while self.region_depth > base {
            self.builder
                .build_call(pop, &[], "")
                .map_err(|e| e.to_string())?;
            self.region_depth -= 1;
        }
        Ok(())
    }

    /// R-5.3: deep-copy a value out of the active region into the global heap.
    /// Only types with copy glue are accepted; anything else fails closed.
    fn promote_value(
        &mut self,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        match rt {
            RType::Str => {
                let f = self.ensure_function(
                    "aegis_str_promote",
                    vec![ptr.into()],
                    Some(ptr.into()),
                )?;
                Ok(self
                    .builder
                    .build_call(f, &[v.into()], "promote.s")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic())
            }
            RType::List(elem) => {
                let handle = self.container_handle(v, rt)?;
                let f = self.ensure_function(
                    "aegis_list_promote",
                    vec![ptr.into()],
                    Some(ptr.into()),
                )?;
                let new_h = self
                    .builder
                    .build_call(f, &[handle.into()], "promote.l")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                let len = match v {
                    BasicValueEnum::StructValue(sv) => self
                        .builder
                        .build_extract_value(sv, 0, "promote.len")
                        .map_err(|e| e.to_string())?
                        .into_int_value(),
                    _ => {
                        let lenf = self.ensure_function(
                            "aegis_list_len",
                            vec![ptr.into()],
                            Some(self.ctx.i64_type().into()),
                        )?;
                        self.builder
                            .build_call(lenf, &[new_h.into()], "promote.len")
                            .map_err(|e| e.to_string())?
                            .try_as_basic_value()
                            .unwrap_basic()
                            .into_int_value()
                    }
                };
                self.make_list_value(new_h, len, elem.as_ref())
            }
            RType::Map(_, _) => {
                let f = self.ensure_function(
                    "aegis_map_promote",
                    vec![ptr.into()],
                    Some(ptr.into()),
                )?;
                Ok(self
                    .builder
                    .build_call(f, &[v.into()], "promote.m")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic())
            }
            // Named values are aggregates: copy them into a temp slot and let
            // the per-type copy glue promote every heap field in place. The
            // glue may materialize enum payload boxes through `to_slot64`, so
            // the arena is suspended for the whole copy (nested suspends are
            // balanced).
            RType::Named(_) => {
                let bt = self.basic_ty(rt)?;
                let tmp = self.entry_alloca(bt, "promo.n")?;
                self.builder.build_store(tmp, v).map_err(|e| e.to_string())?;
                let susp =
                    self.ensure_function("aegis_region_suspend", vec![], Some(ptr.into()))?;
                let prev = self
                    .builder
                    .build_call(susp, &[], "susp")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                if let Some(cf) = self.copy_fn_for(rt)? {
                    self.builder
                        .build_call(cf, &[tmp.into()], "")
                        .map_err(|e| e.to_string())?;
                }
                let res = self.ensure_function("aegis_region_resume", vec![ptr.into()], None)?;
                self.builder
                    .build_call(res, &[prev.into()], "")
                    .map_err(|e| e.to_string())?;
                self.builder.build_load(bt, tmp, "promo.nv").map_err(|e| e.to_string())
            }
            RType::Option(t) => {
                let sv = v.into_struct_value();
                let sty = sv.get_type();
                let flag = self
                    .builder
                    .build_extract_value(sv, 0, "of")
                    .map_err(|e| e.to_string())?;
                let payload = self
                    .builder
                    .build_extract_value(sv, 1, "op")
                    .map_err(|e| e.to_string())?
                    .into_int_value();
                let some_b = self.append_block("promo.some");
                let none_b = self.append_block("promo.none");
                let join = self.append_block("promo.join");
                let cond = self.to_i1(flag)?;
                self.builder
                    .build_conditional_branch(cond, some_b, none_b)
                    .map_err(|e| e.to_string())?;
                self.move_to(some_b);
                let sv2 = self.promote_slot_value(payload, t)?;
                let some_end = self.cur_block.unwrap();
                self.builder
                    .build_unconditional_branch(join)
                    .map_err(|e| e.to_string())?;
                self.move_to(none_b);
                let nv = self.ctx.i64_type().const_zero();
                let none_end = self.cur_block.unwrap();
                self.builder
                    .build_unconditional_branch(join)
                    .map_err(|e| e.to_string())?;
                self.move_to(join);
                let phi = self
                    .builder
                    .build_phi(self.ctx.i64_type(), "oval")
                    .map_err(|e| e.to_string())?;
                phi.add_incoming(&[(&sv2, some_end), (&nv, none_end)]);
                let mut agg = sty.const_zero();
                agg = self.insert_struct(agg, flag, 0)?.into_struct_value();
                agg = self.insert_struct(agg, phi.as_basic_value(), 1)?.into_struct_value();
                Ok(agg.into())
            }
            RType::Result(t, e) => {
                let sv = v.into_struct_value();
                let sty = sv.get_type();
                let flag = self
                    .builder
                    .build_extract_value(sv, 0, "rf")
                    .map_err(|er| er.to_string())?;
                let payload = self
                    .builder
                    .build_extract_value(sv, 1, "rp")
                    .map_err(|er| er.to_string())?
                    .into_int_value();
                let ok_b = self.append_block("promo.ok");
                let err_b = self.append_block("promo.err");
                let join = self.append_block("promo.join");
                let cond = self.to_i1(flag)?;
                self.builder
                    .build_conditional_branch(cond, ok_b, err_b)
                    .map_err(|er| er.to_string())?;
                self.move_to(ok_b);
                let okv = self.promote_slot_value(payload, t)?;
                let ok_end = self.cur_block.unwrap();
                self.builder
                    .build_unconditional_branch(join)
                    .map_err(|er| er.to_string())?;
                self.move_to(err_b);
                let errv = self.promote_slot_value(payload, e)?;
                let err_end = self.cur_block.unwrap();
                self.builder
                    .build_unconditional_branch(join)
                    .map_err(|er| er.to_string())?;
                self.move_to(join);
                let phi = self.builder.build_phi(self.ctx.i64_type(), "rval").map_err(|er| er.to_string())?;
                phi.add_incoming(&[(&okv, ok_end), (&errv, err_end)]);
                let mut agg = sty.const_zero();
                agg = self.insert_struct(agg, flag, 0)?.into_struct_value();
                agg = self.insert_struct(agg, phi.as_basic_value(), 1)?.into_struct_value();
                Ok(agg.into())
            }
            // Scalars carry no region pointer.
            RType::Int | RType::Float | RType::Bool | RType::I8 | RType::I16 | RType::I32
            | RType::U8 | RType::U16 | RType::U32 | RType::U64 | RType::F32 | RType::Empty
            | RType::Error | RType::Handle(_) | RType::Actor(_) => Ok(v),
            other => Err(format!(
                "codegen: region promotion of {} is not implemented yet",
                describe_rt(other)
            )),
        }
    }

    /// Promote one slot-encoded value. The promoted copy is fresh, so a
    /// container is handed to the slot without an extra retain.
    fn promote_slot_value(
        &mut self,
        slot: IntValue<'ctx>,
        rt: &RType,
    ) -> Result<IntValue<'ctx>, String> {
        let native = self.from_slot64(slot.into(), rt)?;
        let promoted = self.promote_value(native, rt)?;
        self.promoted_slot(promoted, rt)
    }

    /// Encode a promoted value into a slot. Promoted containers are fresh
    /// references: hand them over instead of retaining.
    fn promoted_slot(
        &mut self,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
    ) -> Result<IntValue<'ctx>, String> {
        if Self::container_ty(rt) {
            self.container_to_slot64_noretain(v, rt)
        } else {
            self.to_slot64(v, rt)
        }
    }

    /// An empty container literal carries no element type: take the slot
    /// kinds from the annotation so the runtime can release stored elements.
    /// A non-empty literal already sets them from its first entry.
    fn set_literal_kinds(
        &mut self,
        val: BasicValueEnum<'ctx>,
        rt: &RType,
        expr: &Expr,
    ) -> Result<(), String> {
        let i64t = self.ctx.i64_type();
        match (expr, rt) {
            (Expr::List(items), RType::List(e)) if items.is_empty() => {
                let h = self.container_handle(val, rt)?;
                let f = self.ensure_function(
                    "aegis_list_set_kind",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into(), i64t.into()],
                    None,
                )?;
                self.builder
                    .build_call(f, &[h.into(), i64t.const_int(Self::slot_kind(e) as u64, false).into()], "list.kind")
                    .map_err(|e| e.to_string())?;
            }
            (Expr::Map(kvs), RType::Map(k, v)) if kvs.is_empty() => {
                let h = self.container_handle(val, rt)?;
                let f = self.ensure_function(
                    "aegis_map_set_kind",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into(), i64t.into(), i64t.into()],
                    None,
                )?;
                self.builder
                    .build_call(
                        f,
                        &[
                            h.into(),
                            i64t.const_int(Self::slot_kind(k) as u64, false).into(),
                            i64t.const_int(Self::slot_kind(v) as u64, false).into(),
                        ],
                        "map.kind",
                    )
                    .map_err(|e| e.to_string())?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Promote the value expression when the region checker recorded it.
    /// `addr` is `Expr::addr` of the expression being stored.
    fn promote_stmt_value(
        &mut self,
        addr: usize,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if self.analyzer.region_promotions.contains(&addr) {
            let fn_name = self
                .cur_fn
                .map(|f| f.get_name().to_string_lossy().to_string())
                .unwrap_or_default();
            self.promote_value(v, rt).map_err(|e| {
                format!("{} (value address {:#x} in {})", e, addr, fn_name)
            })
        } else {
            Ok(v)
        }
    }

    /// Release owned container locals from index `base` upward, optionally
    /// keeping one slot alive (e.g. the slot being returned by value).
    fn release_range(&mut self, base: usize, skip: Option<PointerValue<'ctx>>) -> Result<(), String> {
        let start = base.min(self.owned_containers.len());
        let owned: Vec<(PointerValue<'ctx>, RType)> = self.owned_containers[start..].to_vec();
        for (slot, rt) in owned {
            if skip == Some(slot) {
                continue;
            }
            let loaded = match &rt {
                RType::List(_) => self
                    .builder
                    .build_load(self.arc_list_ty()?, slot, "arc.l")
                    .map_err(|e| e.to_string())?,
                RType::Map(_, _) | RType::Func(_, _) => self
                    .builder
                    .build_load(self.basic_ty(&rt)?, slot, "arc.m")
                    .map_err(|e| e.to_string())?,
                _ => continue,
            };
            let f = self.container_release_fn(&rt)?;
            let handle = self.container_handle(loaded, &rt)?;
            self.builder
                .build_call(f, &[handle.into()], "arc.release")
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Close a block scope: release the containers the block declared, unless
    /// it exited through return/break/continue (those already released or
    /// handed the values off), then drop the slots from the release set so no
    /// later path can release a slot its own control flow never initialized.
    fn release_owned_scope(&mut self, base: usize) -> Result<(), String> {
        if !self.block_terminated && self.owned_containers.len() > base {
            self.release_range(base, None)?;
        }
        self.owned_containers.truncate(base);
        Ok(())
    }

    /// S8: a borrowed container local can alias its source without taking a
    /// reference when nothing in the rest of the block can release the source
    /// or hand the alias off. Conservative - any doubt keeps the retain.
    fn can_borrow_local(&self, name: &str, init: &Expr, rest: &[Stmt]) -> bool {
        let mut escaped = false;
        Self::scan_escape(rest, name, init, &mut escaped);
        !escaped
    }

    /// Release the heap fields of tracked struct locals from `base` upward,
    /// keeping the compile-time entries: sibling paths after a `return` still
    /// own their drops.
    fn release_struct_range(&mut self, base: usize) -> Result<(), String> {
        let start = base.min(self.owned_structs.len());
        let items: Vec<(PointerValue<'ctx>, RType)> = self.owned_structs[start..].to_vec();
        if !self.block_terminated {
            for (slot, rt) in items {
                if let Some(df) = self.drop_fn_for(&rt)? {
                    self.builder
                        .build_call(df, &[slot.into()], "")
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(())
    }

    /// Release the heap fields of tracked struct locals from `base` upward and
    /// drop the entries (block exit).
    fn release_struct_scope(&mut self, base: usize) -> Result<(), String> {
        self.release_struct_range(base)?;
        self.owned_structs.truncate(base);
        Ok(())
    }

    fn scan_escape(stmts: &[Stmt], name: &str, init: &Expr, escaped: &mut bool) {
        if *escaped {
            return;
        }
        for st in stmts {
            match st {
                Stmt::Assign(a) => match &a.target {
                    Expr::Ident(n) => {
                        if n == name || Self::expr_mentions(init, n) {
                            *escaped = true;
                        }
                    }
                    Expr::Index(base, _) => {
                        let mut base_idents = Vec::new();
                        Self::lvalue_idents(base, &mut base_idents);
                        for b in base_idents {
                            if Self::expr_mentions(init, &b) {
                                *escaped = true;
                            }
                        }
                    }
                    _ => {}
                },
                Stmt::Return(Some(e), ..) => {
                    if Self::expr_mentions(e, name) {
                        *escaped = true;
                    }
                }
                Stmt::If(ifs) => {
                    Self::scan_escape(&ifs.then_body, name, init, escaped);
                    if let Some(b) = &ifs.else_body {
                        Self::scan_escape(b, name, init, escaped);
                    }
                }
                Stmt::Match(ms) => {
                    for arm in &ms.arms {
                        Self::scan_escape(&arm.body, name, init, escaped);
                    }
                }
                Stmt::Loop(ls) => Self::scan_escape(&ls.body, name, init, escaped),
                _ => {}
            }
        }
    }

    fn lvalue_idents(e: &Expr, out: &mut Vec<String>) {
        match e {
            Expr::Ident(n) => out.push(n.clone()),
            Expr::Field(b, _) => Self::lvalue_idents(b, out),
            Expr::Index(b, i) => {
                Self::lvalue_idents(b, out);
                Self::lvalue_idents(i, out);
            }
            _ => {}
        }
    }

    /// Whether `e` reads `name` (conservatively true for shapes this walk
    /// does not know, so an escape is never missed).
    fn expr_mentions(e: &Expr, name: &str) -> bool {
        match e {
            Expr::Ident(n) => n == name,
            Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Null
            | Expr::None | Expr::Out(_) => false,
            Expr::Interp(parts) => parts.iter().any(|p| match p {
                InterpPart::Expr(h, _) => Self::expr_mentions(h, name),
                InterpPart::Lit(_) => false,
            }),
            Expr::Old(x) | Expr::Unary(_, x) | Expr::Try(x) | Expr::Spawn(x)
            | Expr::TraitRef(x, _) => Self::expr_mentions(x, name),
            Expr::Ok(x) | Expr::Err(x) | Expr::Some(x) => {
                x.as_ref().map(|x| Self::expr_mentions(x, name)).unwrap_or(false)
            }
            Expr::Binary(_, l, r) | Expr::Range(l, r) | Expr::Index(l, r) => {
                Self::expr_mentions(l, name) || Self::expr_mentions(r, name)
            }
            Expr::Call(c, args) => {
                Self::expr_mentions(c, name)
                    || args.iter().any(|a| Self::expr_mentions(a, name))
            }
            Expr::MethodCall(b, _, args) => {
                Self::expr_mentions(b, name)
                    || args.iter().any(|a| Self::expr_mentions(a, name))
            }
            Expr::Field(b, _) => Self::expr_mentions(b, name),
            Expr::StructInit(_, fields) => {
                fields.iter().any(|(_, v)| Self::expr_mentions(v, name))
            }
            Expr::List(xs) => xs.iter().any(|x| Self::expr_mentions(x, name)),
            Expr::Map(entries) => entries
                .iter()
                .any(|(k, v)| Self::expr_mentions(k, name) || Self::expr_mentions(v, name)),
            // Captures copy the handle into the env, so a lambda body never
            // reassigns the enclosing binding.
            Expr::Lambda(_) => false,
            Expr::Match(me) => {
                Self::expr_mentions(&me.value, name)
                    || me.arms.iter().any(|a| {
                        a.guard
                            .as_ref()
                            .map(|g| Self::expr_mentions(g, name))
                            .unwrap_or(false)
                            || Self::expr_mentions(&a.body, name)
                    })
            }
            // Conservative: shapes this walk does not know are assumed to
            // read `name`, so an escape is never missed.
            Expr::Block(_) | Expr::If(_) | Expr::Region(_) => true,
        }
    }

    // ----- statements -------------------------------------------------------

    fn compile_stmts(&mut self, stmts: &[Stmt]) -> Result<(), String> {
        self.compile_stmts_value(stmts, None, false)
    }

    /// Compile a statement list. With `tail_out`, the final expression is the
    /// block's value: it is not released, and an owning local used as the tail
    /// is handed to the caller instead of released at scope exit. With
    /// `promote_tail`, the tail must be promoted at its own production site,
    /// before any block releases its locals.
    fn compile_stmts_value(
        &mut self,
        stmts: &[Stmt],
        mut tail_out: Option<&mut Option<(BasicValueEnum<'ctx>, RType)>>,
        promote_tail: bool,
    ) -> Result<(), String> {
        let owned_base = self.owned_containers.len();
        let struct_base = self.owned_structs.len();
        let region_base = self.region_depth;
        let nested = self.stmt_depth > 0;
        self.stmt_depth += 1;
        if nested {
            self.scopes.push(HashMap::new());
        }
        for (si, stmt) in stmts.iter().enumerate() {
            // After a terminator (return/break/continue/...) later statements
            // are dead: continue them in an unreachable join block, exactly
            // like `if` and `loop` do, so the IR stays valid.
            if self.block_terminated {
                let join = self.append_block("dead.join");
                self.move_to(join);
            }
            match stmt {
                Stmt::Let(ls) => {
                    let (val0, mut rt) = self.lower_expr(&ls.value)?;
                    let val = self.value_expr(val0, &rt)?;
                    // `pop` removes the slot and transfers its box to us, but
                    // this binding holds an inline copy of the payload: take
                    // the copy's own field references and let the box die.
                    if matches!(rt, RType::Named(_))
                        && matches!(&ls.value, Expr::MethodCall(_, n, _) if n == "pop")
                        && val0.is_pointer_value()
                    {
                        self.retain_struct_value(val, &rt)?;
                        let f = self.ensure_function(
                            "aegis_box_release",
                            vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                            None,
                        )?;
                        self.builder
                            .build_call(f, &[val0.into()], "")
                            .map_err(|e| e.to_string())?;
                    }
                    // An empty literal carries no element type; the annotation
                    // does. Record the annotation's type for shape-sensitive
                    // methods (append/contains/insert/...).
                    if (matches!(&rt, RType::List(e) if **e == RType::Empty)
                        || matches!(&rt, RType::Map(k, v) if **k == RType::Any && **v == RType::Any))
                    {
                        if let Some(ann) = &ls.ty {
                            rt = self.rtype_of(ann, None);
                        }
                    }
                    // I1: an annotated sized width coerces the (numeric)
                    // value to its native LLVM type so `let x: i32 = 5`
                    // allocates an i32 slot and the variable is typed i32.
                    if let Some(ann) = &ls.ty {
                        let ann_rt = self.rtype_of(ann, None);
                        if matches!(
                            ann_rt,
                            RType::I8
                                | RType::I16
                                | RType::I32
                                | RType::U8
                                | RType::U16
                                | RType::U32
                                | RType::U64
                                | RType::F32
                        ) && is_numeric_codegen(&rt)
                        {
                            let coerced = self.coerce_numeric(val, &rt, &ann_rt)?;
                            rt = ann_rt;
                            let slot = self.entry_alloca(coerced.get_type(), &ls.name)?;
                            self.builder
                                .build_store(slot, coerced)
                                .map_err(|e| e.to_string())?;
                            self.define_var(&ls.name, slot, rt, false);
                            continue;
                        }
                    }
                    if let Some(ann) = &ls.ty {
                        rt = self.rtype_of(ann, None);
                    }
                    self.set_literal_kinds(val, &rt, &ls.value)?;
                    let slot = self.entry_alloca(val.get_type(), &ls.name)?;
                    self.builder.build_store(slot, val).map_err(|e| e.to_string())?;
                    if Self::container_ty(&rt) {
                        // Every container local is released at scope end. A
                        // value that already owns a fresh handle (literal,
                        // known-fresh constructor/builtin result) needs no
                        // retain; anything borrowed retains so both sides
                        // hold a reference.
                        let fresh = self.expr_fresh_container(&ls.value);
                        // S8: a read-only alias that cannot outlive its
                        // source needs neither the retain nor the release.
                        let borrow = !fresh
                            && self.can_borrow_local(&ls.name, &ls.value, &stmts[si + 1..]);
                        if !fresh && !borrow {
                            self.arc_retain_value(val, &rt)?;
                        }
                        if !borrow {
                            self.owned_containers.push((slot, rt.clone()));
                        }
                    }
                    // R7b2: a struct constructed here owns its heap fields;
                    // every copy into another owner retains, so release is
                    // unconditional. A value block hands out an owned struct
                    // too (transferred, retained or promoted - see
                    // `hand_out_tail_value`).
                    let constructed = matches!(&ls.value, Expr::StructInit(_, _))
                        || matches!(&ls.value, Expr::Call(c, _)
                            if matches!(c.as_ref(), Expr::Ident(n) if n.contains("::")))
                        || matches!(
                            &ls.value,
                            Expr::Region(_) | Expr::If(_) | Expr::Block(_) | Expr::Match(_)
                        );
                    if matches!(rt, RType::Named(_)) {
                        if constructed {
                            self.owned_structs.push((slot, rt.clone()));
                        } else if matches!(
                            &ls.value,
                            Expr::Ident(_) | Expr::Field(_, _) | Expr::Index(_, _)
                        ) {
                            // A copy of a value another owner keeps: take a
                            // reference so both release exactly once.
                            if let Some(rf) = self.retain_fn_for(&rt)? {
                                self.builder
                                    .build_call(rf, &[slot.into()], "")
                                    .map_err(|e| e.to_string())?;
                            }
                            self.owned_structs.push((slot, rt.clone()));
                        }
                    }
                    self.define_var(&ls.name, slot, rt, false);
                }
                Stmt::Assign(a) => {
                    if let Expr::Index(base, idx) = &a.target {
                        // index assignment: xs[i] = v  /  m[k] = v
                        let (bv, bt) = self.lower_expr(base)?;
                        let runtime_ptr = match bv {
                            BasicValueEnum::PointerValue(p) => p,
                            _ => {
                                let slot = self.entry_alloca(bv.get_type(), "_ix")?;
                                self.builder.build_store(slot, bv).map_err(|e| e.to_string())?;
                                let st = self.builder.build_load(bv.get_type(), slot, "ix.l").map_err(|e| e.to_string())?;
                                self.builder.build_extract_value(st.into_struct_value(), 1, "ix.rt").map_err(|e| e.to_string())?.into_pointer_value()
                            }
                        };
                        let (iv, irt) = self.lower_expr(idx)?;
                        if irt != RType::Int {
                            // allow non-int keys for maps: coerce via map_key_slot path below only for list;
                            // for maps we re-derive below. Here just require Int for lists.
                        }
                        let (v0, vt) = self.lower_expr(&a.value)?;
                        let mut v = (self.value_expr(v0, &vt)?, vt);
                        v.0 = self.promote_stmt_value(a.value.addr(), v.0, &v.1)?;
                        // A fresh handle is handed to the element slot; a
                        // borrowed one is retained by to_slot64.
                        let slot = if Self::container_ty(&v.1) && self.expr_fresh_or_promoted(&a.value) {
                            self.container_to_slot64_noretain(v.0, &v.1)?
                        } else {
                            self.to_slot64(v.0, &v.1)?
                        };
                        match &bt {
                            RType::List(_) => {
                                if irt != RType::Int {
                                    return Err(String::from("codegen: list index must be an Int"));
                                }
                                let f = self.ensure_function(
                                    "aegis_list_set",
                                    vec![
                                        self.ctx.ptr_type(AddressSpace::default()).into(),
                                        self.ctx.i64_type().into(),
                                        self.ctx.i64_type().into(),
                                    ],
                                    None,
                                )?;
                                self.builder.build_call(f, &[runtime_ptr.into(), iv.into(), slot.into()], "list.set").map_err(|e| e.to_string())?;
                            }
                            RType::Map(_, _) => {
                                let (kind, a, b, _) = self.map_key_slot(idx)?;
                                let f = self.ensure_function(
                                    "aegis_map_set",
                                    vec![
                                        self.ctx.ptr_type(AddressSpace::default()).into(),
                                        kind.get_type().into(),
                                        a.get_type().into(),
                                        b.get_type().into(),
                                        self.ctx.i64_type().into(),
                                    ],
                                    Some(self.ctx.i64_type().into()),
                                )?;
                                self.builder.build_call(f, &[runtime_ptr.into(), kind.into(), a.into(), b.into(), slot.into()], "map.set").map_err(|e| e.to_string())?;
                            }
                            _ => return Err(format!("codegen: '{}' is not an assignable target", describe_expr(&a.target))),
                        }
                        continue;
                    }
                    let (ptr, target_ty) = self.lower_lvalue(&a.target)?;
                    if let Some(owned_rt) = self
                        .owned_containers
                        .iter()
                        .find(|(p, _)| *p == ptr)
                        .map(|(_, rt)| rt.clone())
                    {
                        let (v0, vt) = self.lower_expr(&a.value)?;
                        let mut v = (self.value_expr(v0, &vt)?, vt);
                        v.0 = self.promote_stmt_value(a.value.addr(), v.0, &v.1)?;
                        // retain first: if src == dst the old handle must not
                        // drop below 1 before the new value is stored. A fresh
                        // (or promoted) RHS already owns its reference and is
                        // handed over; either way the old value loses its owner.
                        if Self::container_ty(&v.1) {
                            if !self.expr_fresh_or_promoted(&a.value) {
                                self.arc_retain_value(v.0, &v.1)?;
                            }
                            let old = self.builder
                                .build_load(
                                    match &owned_rt {
                                        RType::List(_) => self.arc_list_ty()?,
                                        other => self.basic_ty(other)?,
                                    },
                                    ptr,
                                    "arc.old",
                                )
                                .map_err(|e| e.to_string())?;
                            let f = self.container_release_fn(&owned_rt)?;
                            let handle = self.container_handle(old, &owned_rt)?;
                            self.builder
                                .build_call(f, &[handle.into()], "")
                                .map_err(|e| e.to_string())?;
                        }
                        self.builder.build_store(ptr, v.0).map_err(|e| e.to_string())?;
                    } else {
                        let (v0, vt) = self.lower_expr(&a.value)?;
                        let mut v = (self.value_expr(v0, &vt)?, vt);
                        v.0 = self.promote_stmt_value(a.value.addr(), v.0, &v.1)?;
                        // A struct field owns its old value: overwriting it
                        // without releasing leaks one container per store.
                        // (Locals are handled above through owned_containers.)
                        let field_target = matches!(&a.target, Expr::Field(_, _));
                        if field_target && Self::container_ty(&target_ty) && self.expr_fresh_or_promoted(&a.value) {
                            if !self.expr_fresh_or_promoted(&a.value) {
                                self.arc_retain_value(v.0, &v.1)?;
                            }
                            let old = self
                                .builder
                                .build_load(
                                    match &target_ty {
                                        RType::List(_) => self.arc_list_ty()?,
                                        other => self.basic_ty(other)?,
                                    },
                                    ptr,
                                    "fld.old",
                                )
                                .map_err(|e| e.to_string())?;
                            let f = self.container_release_fn(&target_ty)?;
                            let handle = self.container_handle(old, &target_ty)?;
                            self.builder
                                .build_call(f, &[handle.into()], "")
                                .map_err(|e| e.to_string())?;
                        } else if Self::container_ty(&v.1) {
                            self.arc_retain_value(v.0, &v.1)?;
                        }
                        self.builder.build_store(ptr, v.0).map_err(|e| e.to_string())?;
                        if field_target {
                            self.set_literal_kinds(v.0, &target_ty, &a.value)?;
                        }
                    }
                }
                Stmt::Return(Some(e), _, ..) => {
                if self.closure_mode {
                    let (v0, vt) = self.lower_expr(e)?;
                    let v = (self.promote_stmt_value(e.addr(), v0, &vt)?, vt);
                    if self.inferred_closure_ret.is_some() {
                        self.inferred_closure_ret = Some(v.1.clone());
                    }
                    // The env slot keeps its own reference to a container
                    // return. Hand a fresh handle to the slot instead of
                    // retaining it, then release the closure's owned locals -
                    // the slot is what the caller reads back.
                    let slot = if Self::container_ty(&v.1) && self.expr_fresh_or_promoted(e) {
                        self.container_to_slot64_noretain(v.0, &v.1)?
                    } else {
                        self.to_slot64(v.0, &v.1)?
                    };
                    self.arc_release_all(None)?;
                    self.release_struct_scope(0)?;
                    self.pop_regions_to(0)?;
                    let bv: BasicValueEnum<'ctx> = slot.into();
                    self.builder
                        .build_return(Some(&bv))
                        .map_err(|er| er.to_string())?;
                    self.block_terminated = true;
                    continue;
                }
                self.emit_ensures()?;
                let (rv, rt) = self.lower_expr(e)?;
                let mut v = (self.value_expr(rv, &rt)?, rt);
                v.0 = self.promote_stmt_value(e.addr(), v.0, &v.1)?;
                    let skip = if Self::container_ty(&v.1) {
                        if let Expr::Ident(name) = e {
                            if let Some(cv) = self.lookup_var(name) {
                                if self.owned_containers.iter().any(|(p, _)| *p == cv.ptr) {
                                    Some(cv.ptr)
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    self.arc_release_all(skip)?;
                    // The returned struct transfers to the caller: it must not
                    // be dropped here. The entry is kept so sibling paths
                    // still emit their own drops.
                    let mut transferred: Option<(PointerValue<'ctx>, RType)> = None;
                    if let Expr::Ident(name) = e {
                        if let Some(cv) = self.lookup_var(name) {
                            if let Some(pos) =
                                self.owned_structs.iter().position(|(p, _)| *p == cv.ptr)
                            {
                                transferred = Some(self.owned_structs.remove(pos));
                            }
                        }
                    }
                    self.release_struct_range(0)?;
                    if let Some(t) = transferred {
                        self.owned_structs.push(t);
                    }
                    self.emit_ret(Some(v.0))?;
                }
                Stmt::Return(None, ..) => {
                    if self.closure_mode {
                        self.pop_regions_to(0)?;
                        let bv: BasicValueEnum<'ctx> = self.ctx.i64_type().const_zero().into();
                        self.builder
                            .build_return(Some(&bv))
                            .map_err(|er| er.to_string())?;
                        self.block_terminated = true;
                        continue;
                    }
                    self.emit_ensures()?;
                    self.arc_release_all(None)?;
                    self.release_struct_range(0)?;
                    self.emit_ret(None)?;
                }
                Stmt::Emit(em) => {
                    self.lower_emit(&em.event, em.delay.as_ref())?;
                }
                Stmt::On(_) => {}
                Stmt::Loop(ls) => self.compile_loop(ls)?,
                Stmt::If(ifs) => self.compile_if(ifs)?,
                Stmt::Match(ms) => self.compile_match(ms)?,
                Stmt::Expr(e, _, _, _) => {
                    if tail_out.is_some() && si + 1 == stmts.len() {
                        // The block's value: promote at the leaf when the
                        // enclosing region boundary asked for it (so inner
                        // blocks still hold their locals), else hand it out as
                        // an owned reference.
                        let (v, rt) = if promote_tail {
                            self.lower_expr_promoting(e)?
                        } else {
                            let (v, rt) = self.lower_expr(e)?;
                            let v = self.hand_out_tail_value(e, v, &rt, owned_base, struct_base)?;
                            (v, rt)
                        };
                        if let Some(out) = tail_out.as_deref_mut() {
                            *out = Some((v, rt));
                        }
                    } else {
                        let (v, rt) = self.lower_expr(e)?;
                        if self.expr_fresh_container(e) {
                            // Discarded expression result: a freshly created container
                            // (e.g. `xs.slice(1,3);`, `m.keys();`, `[1,2];`) would
                            // otherwise leak; release it. Borrowed values untouched.
                            self.emit_release_temp(v, &rt)?;
                        }
                    }
                }
                Stmt::Transition(e) => {
                    let _ = self.lower_expr(e)?;
                }
                Stmt::Region(rg) => {
                    self.region_push()?;
                    let depth = self.region_depth;
                    self.compile_stmts(&rg.body)?;
                    if !self.block_terminated {
                        self.pop_regions_to(depth - 1)?;
                    }
                    self.region_depth = depth - 1;
                    // A terminated body (return/break/continue) leaves the
                    // builder in a terminated block; later statements continue
                    // in an unreachable join, mirroring `if` and `loop`.
                    if self.block_terminated {
                        let join = self.append_block("region.join");
                        self.move_to(join);
                    }
                }
                Stmt::Break => {
                    let lc = *self
                        .loop_stack
                        .last()
                        .ok_or("codegen: 'break' outside loop")?;
                    if !self.block_terminated {
                        self.release_range(lc.owned_base, None)?;
                        self.pop_regions_to(lc.region_base)?;
                    }
                    self.builder
                        .build_unconditional_branch(lc.break_block)
                        .map_err(|e| e.to_string())?;
                    self.block_terminated = true;
                }
                Stmt::Continue => {
                    let lc = *self
                        .loop_stack
                        .last()
                        .ok_or("codegen: 'continue' outside loop")?;
                    if !self.block_terminated {
                        self.release_range(lc.owned_base, None)?;
                        self.pop_regions_to(lc.region_base)?;
                    }
                    self.builder
                        .build_unconditional_branch(lc.continue_block)
                        .map_err(|e| e.to_string())?;
                    self.block_terminated = true;
                }
            }
        }
        self.stmt_depth -= 1;
        if nested {
            self.release_owned_scope(owned_base)?;
            self.scopes.pop();
        }
        self.release_struct_scope(struct_base)?;
        // A terminated path (return/break/continue) unwinds arena regions on
        // its own; the counter is compile-time state shared by sibling arms,
        // so it returns to the block's base here.
        self.region_depth = region_base;
        Ok(())
    }

    fn compile_if(&mut self, if_stmt: &crate::ast::IfStmt) -> Result<(), String> {
        let (cond, _) = self.lower_expr(&if_stmt.condition)?;
        let i1 = self.to_i1(cond)?;
        let then_b = self.append_block("if.then");
        let else_b: Option<BasicBlock<'ctx>> = if if_stmt.else_body.is_some() {
            Some(self.append_block("if.else"))
        } else {
            None
        };
        let join = self.append_block("if.join");
        match else_b {
            Some(eb) => {
                self.builder
                    .build_conditional_branch(i1, then_b, eb)
                    .map_err(|e| e.to_string())?;
            }
            None => {
                self.builder
                    .build_conditional_branch(i1, then_b, join)
                    .map_err(|e| e.to_string())?;
            }
        }
        self.block_terminated = true;

        self.move_to(then_b);
        self.compile_stmts(&if_stmt.then_body)?;
        if !self.block_terminated {
            self.builder.build_unconditional_branch(join).map_err(|e| e.to_string())?;
            self.block_terminated = true;
        }

        if let Some(eb) = else_b {
            self.move_to(eb);
            self.compile_stmts(if_stmt.else_body.as_ref().unwrap())?;
            if !self.block_terminated {
                self.builder.build_unconditional_branch(join).map_err(|e| e.to_string())?;
                self.block_terminated = true;
            }
        }

        self.move_to(join);
        Ok(())
    }

    fn compile_loop(&mut self, ls: &crate::ast::LoopStmt) -> Result<(), String> {
        if let (Some((k, v)), Some(iterable)) = (&ls.pair, &ls.iterable) {
            // L8b: `loop (k, v) in xs.enumerate()` and `loop (k, v) in xs.zip(ys)`
            // are pair-loop views over lists, dispatched on the method call.
            if let crate::ast::Expr::MethodCall(base, name, args) = iterable {
                if name == "enumerate" && args.is_empty() {
                    return self.compile_enumerate_loop(k, v, base, &ls.body);
                }
                if name == "zip" && args.len() == 1 {
                    return self.compile_zip_loop(k, v, base, &args[0], &ls.body);
                }
            }
            return self.compile_pair_loop(k, v, iterable, &ls.body);
        }
        match (&ls.item, &ls.iterable) {
            (Some(item), Some(iterable)) => {
                return self.compile_for_loop(item, iterable, &ls.body)
            }
            (None, None) => {}
            _ => {
                return Err(String::from(
                    "codegen: malformed loop (item must be paired with an iterable)",
                ))
            }
        }
        let body_b = self.append_block("loop.body");
        let exit = self.append_block("loop.exit");
        // header: unconditional entry into the body (the continue target)
        let header = self.append_block("loop.header");
        self.builder
            .build_unconditional_branch(header)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.move_to(header);
        self.builder
            .build_unconditional_branch(body_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.loop_stack.push(LoopCtx {
            continue_block: header,
            break_block: exit,
            owned_base: self.owned_containers.len(),
            region_base: self.region_depth,
        });
        self.move_to(body_b);
        self.compile_stmts(&ls.body)?;
        if !self.block_terminated {
            self.builder.build_unconditional_branch(header).map_err(|e| e.to_string())?;
            self.block_terminated = true;
        }
        self.loop_stack.pop();

        self.move_to(exit);
        Ok(())
    }

    /// `loop item in <List> { body }` â€” iterates the runtime list by index.
    fn compile_for_loop(
        &mut self,
        item: &str,
        iterable: &crate::ast::Expr,
        body: &[crate::ast::Stmt],
    ) -> Result<(), String> {
        // `loop i in lo..hi {}` lowers as a counter loop, not a list walk.
        if let crate::ast::Expr::Range(lo, hi) = iterable {
            return self.compile_range_loop(item, lo, hi, body);
        }
        let (iter_v, iter_rt) = self.lower_expr(iterable)?;
        // A fresh iterable (literal/slice/...) stays alive for the loop; adopt
        // it so the enclosing block reclaims it.
        if self.expr_fresh_container(iterable) {
            self.adopt_temp(iter_v, &iter_rt)?;
        }
        // `loop c in s {}` walks a String one char at a time.
        if matches!(iter_rt, RType::Str) {
            return self.compile_str_loop(item, iter_v, body);
        }
        // L8e: a user type with `next(mut self) -> Option[T]` iterates by
        // repeatedly calling `next` until it yields `none`.
        if matches!(iter_rt, RType::Named(_)) {
            let next_ret = match &iter_rt {
                RType::Named(s) => self
                    .analyzer
                    .method_ret(&s, "next"),
                _ => None,
            };
            if matches!(next_ret, Some(RType::Option(_))) {
                return self.compile_next_loop(item, iter_v, iter_rt, body);
            }
        }
        let RType::List(elem_rt) = &iter_rt else {
            return Err(format!(
                "codegen: 'loop item in' expects a list, got {}",
                describe_rt(&iter_rt)
            ));
        };
        let elem_rt: RType = (**elem_rt).clone();
        let i64t = self.ctx.i64_type();
        let ptr = self.ctx.ptr_type(AddressSpace::default());

        // Materialize the list value at an address; slide 1 = runtime handle.
        // A match-bound list var already holds the runtime handle directly.
        let runtime_ptr = match iter_v {
            BasicValueEnum::PointerValue(p) => p,
            _ => {
                let iter_slot = self.entry_alloca(iter_v.get_type(), "_it")?;
                self.builder
                    .build_store(iter_slot, iter_v)
                    .map_err(|e| e.to_string())?;
                let it_struct = self
                    .builder
                    .build_load(iter_v.get_type(), iter_slot, "it")
                    .map_err(|e| e.to_string())?;
                self.builder
                    .build_extract_value(it_struct.into_struct_value(), 1, "it.rt")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value()
            }
        };

        let idx_ptr = self.entry_alloca(i64t.into(), "_i")?;
        self.builder
            .build_store(idx_ptr, i64t.const_zero())
            .map_err(|e| e.to_string())?;

        let cond_b = self.append_block("loop.cond");
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        let body_b = self.append_block("loop.body");
        let inc_b = self.append_block("loop.inc");
        let exit = self.append_block("loop.exit");

        self.loop_stack.push(LoopCtx {
            continue_block: inc_b,
            break_block: exit,
            owned_base: self.owned_containers.len(),
            region_base: self.region_depth,
        });

        // cond: i < len(runtime)
        self.move_to(cond_b);
        let i = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let len_fn = self.ensure_function(
            "aegis_list_len",
            vec![ptr.into()],
            Some(i64t.into()),
        )?;
        let len = self
            .builder
            .build_call(len_fn, &[runtime_ptr.into()], "len")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        let has_more = self
            .builder
            .build_int_compare(IntPredicate::SLT, i, len, "has")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_conditional_branch(has_more, body_b, exit)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        // body: item = from_slot(runtime[i])
        self.move_to(body_b);
        let i_b = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let get_fn = self.ensure_function(
            "aegis_list_get",
            vec![ptr.into(), i64t.into()],
            Some(i64t.into()),
        )?;
        let raw = self
            .builder
            .build_call(get_fn, &[runtime_ptr.into(), i_b.into()], "item")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic();
        let item_v = self.from_slot64(raw, &elem_rt)?;
        self.bind_elem_var(item_v, &elem_rt, item)?;
        self.compile_stmts(body)?;
        if !self.block_terminated {
            self.builder
                .build_unconditional_branch(inc_b)
                .map_err(|e| e.to_string())?;
            self.block_terminated = true;
        }

        // inc: i += 1; -> cond
        self.move_to(inc_b);
        let i_c = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let one = i64t.const_int(1, false);
        let i_n = self.builder.build_int_add(i_c, one, "i+1").map_err(|e| e.to_string())?;
        self.builder.build_store(idx_ptr, i_n).map_err(|e| e.to_string())?;
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.loop_stack.pop();
        self.move_to(exit);
        Ok(())
    }

    /// `loop item in x` where `x: Struct` with `next(mut self) -> Option[T]` â€”
    /// the L8e user iteration protocol. The iterable is materialized into a
    /// mutable slot, then the loop calls `next()` on it each iteration, binds
    /// the `some` payload to `item`, and exits on `none`.
    fn compile_next_loop(
        &mut self,
        item: &str,
        iter_v: BasicValueEnum<'ctx>,
        iter_rt: RType,
        body: &[crate::ast::Stmt],
    ) -> Result<(), String> {
        let opt_ty = match &iter_rt {
            RType::Named(_) => {
                let r = self.analyzer.method_ret(struct_name_of(&iter_rt), "next");
                match r {
                    Some(RType::Option(t)) => (*t).clone(),
                    _ => {
                        return Err(format!(
                            "codegen: 'loop item in' requires a next() -> Option[T] method"
                        ))
                    }
                }
            }
            _ => return Err(String::from("codegen: next loop needs a Named iterable")),
        };
        // Materialize the iterable into a mutable local slot.
        let it_slot = self.entry_alloca(iter_v.get_type(), "_it")?;
        self.builder.build_store(it_slot, iter_v).map_err(|e| e.to_string())?;
        self.define_var("_it", it_slot, iter_rt.clone(), false);

        let cond_b = self.append_block("nextloop.cond");
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        let body_b = self.append_block("nextloop.body");
        let inc_b = self.append_block("nextloop.inc");
        let exit = self.append_block("nextloop.exit");

        self.loop_stack.push(LoopCtx {
            continue_block: inc_b,
            break_block: exit,
            owned_base: self.owned_containers.len(),
            region_base: self.region_depth,
        });

        // cond: opt = _it.next(); some? -> body, none -> exit
        self.move_to(cond_b);
        let opt_v = self.call_next("_it")?;
        let opt_sv = opt_v.into_struct_value();
        let flag = self
            .builder
            .build_extract_value(opt_sv, 0, "next.ok")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let has = self
            .builder
            .build_int_compare(IntPredicate::EQ, flag, self.ctx.bool_type().const_int(1, false), "has")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_conditional_branch(has, body_b, exit)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        // body: item = payload
        self.move_to(body_b);
        let raw = self
            .builder
            .build_extract_value(opt_sv, 1, "next.val")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let item_v = self.from_slot64(raw.into(), &opt_ty)?;
        self.bind_elem_var(item_v, &opt_ty, item)?;
        self.compile_stmts(body)?;
        if !self.block_terminated {
            self.builder
                .build_unconditional_branch(inc_b)
                .map_err(|e| e.to_string())?;
            self.block_terminated = true;
        }

        // inc: -> cond
        self.move_to(inc_b);
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.loop_stack.pop();
        self.move_to(exit);
        Ok(())
    }

    /// Emit a `name.next()` method call (L8e iterator protocol) and return the
    /// resulting `Option[T]` struct value.
    fn call_next(&mut self, name: &str) -> Result<BasicValueEnum<'ctx>, String> {
        let base = crate::ast::Expr::Ident(name.to_string());
        let (v, _rt) = self.lower_method_call(&base, "next", &[])?;
        Ok(v)
    }

    /// `loop (k, v) in xs.enumerate() { body }` â€” walk a list's elements in
    /// order, binding `k` to the running index (Int) and `v` to the element.
    /// Indexes are the loop counter itself, so no index list is materialized.
    fn compile_enumerate_loop(
        &mut self,
        k: &str,
        v: &str,
        base: &crate::ast::Expr,
        body: &[crate::ast::Stmt],
    ) -> Result<(), String> {
        let (list_v, list_rt) = self.lower_expr(base)?;
        if self.expr_fresh_container(base) {
            self.adopt_temp(list_v, &list_rt)?;
        }
        let RType::List(elem_rt) = &list_rt else {
            return Err(format!(
                "codegen: enumerate() requires a list, got {}",
                describe_rt(&list_rt)
            ));
        };
        let elem_rt: RType = (**elem_rt).clone();
        let i64t = self.ctx.i64_type();
        let ptr = self.ctx.ptr_type(AddressSpace::default());

        let list_slot = self.entry_alloca(list_v.get_type(), "_en")?;
        self.builder.build_store(list_slot, list_v).map_err(|e| e.to_string())?;
        let it_struct = self
            .builder
            .build_load(list_v.get_type(), list_slot, "en")
            .map_err(|e| e.to_string())?;
        let runtime_ptr = self
            .builder
            .build_extract_value(it_struct.into_struct_value(), 1, "en.rt")
            .map_err(|e| e.to_string())?
            .into_pointer_value();

        let idx_ptr = self.entry_alloca(i64t.into(), "_ei")?;
        self.builder
            .build_store(idx_ptr, i64t.const_zero())
            .map_err(|e| e.to_string())?;

        let cond_b = self.append_block("enloop.cond");
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        let body_b = self.append_block("enloop.body");
        let inc_b = self.append_block("enloop.inc");
        let exit = self.append_block("enloop.exit");

        self.loop_stack.push(LoopCtx {
            continue_block: inc_b,
            break_block: exit,
            owned_base: self.owned_containers.len(),
            region_base: self.region_depth,
        });

        self.move_to(cond_b);
        let i = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let len_fn = self.ensure_function(
            "aegis_list_len",
            vec![ptr.into()],
            Some(i64t.into()),
        )?;
        let len = self
            .builder
            .build_call(len_fn, &[runtime_ptr.into()], "len")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        let has_more = self
            .builder
            .build_int_compare(IntPredicate::SLT, i, len, "has")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_conditional_branch(has_more, body_b, exit)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.move_to(body_b);
        let i_b = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let get_fn = self.ensure_function(
            "aegis_list_get",
            vec![ptr.into(), i64t.into()],
            Some(i64t.into()),
        )?;
        let raw = self
            .builder
            .build_call(get_fn, &[runtime_ptr.into(), i_b.into()], "item")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic();
        let item_v = self.from_slot64(raw, &elem_rt)?;
        let k_slot = self.entry_alloca(i64t.into(), k)?;
        self.builder.build_store(k_slot, i_b).map_err(|e| e.to_string())?;
        self.define_var(k, k_slot, RType::Int, false);
        self.bind_elem_var(item_v, &elem_rt, v)?;
        self.compile_stmts(body)?;
        if !self.block_terminated {
            self.builder
                .build_unconditional_branch(inc_b)
                .map_err(|e| e.to_string())?;
            self.block_terminated = true;
        }

        self.move_to(inc_b);
        let i_c = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let one = i64t.const_int(1, false);
        let i_n = self.builder.build_int_add(i_c, one, "i+1").map_err(|e| e.to_string())?;
        self.builder.build_store(idx_ptr, i_n).map_err(|e| e.to_string())?;
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.loop_stack.pop();
        self.move_to(exit);
        Ok(())
    }

    /// `loop (k, v) in xs.zip(ys) { body }` â€” walk two lists in lockstep,
    /// binding `k` to `xs[i]` and `v` to `ys[i]`, stopping at the shorter list.
    fn compile_zip_loop(
        &mut self,
        k: &str,
        v: &str,
        a: &crate::ast::Expr,
        b: &crate::ast::Expr,
        body: &[crate::ast::Stmt],
    ) -> Result<(), String> {
        let (a_v, a_rt) = self.lower_expr(a)?;
        if self.expr_fresh_container(a) {
            self.adopt_temp(a_v, &a_rt)?;
        }
        let (b_v, b_rt) = self.lower_expr(b)?;
        if self.expr_fresh_container(b) {
            self.adopt_temp(b_v, &b_rt)?;
        }
        let RType::List(a_elem) = &a_rt else {
            return Err(format!(
                "codegen: zip() requires a list, got {}",
                describe_rt(&a_rt)
            ));
        };
        let RType::List(b_elem) = &b_rt else {
            return Err(format!(
                "codegen: zip() requires a list, got {}",
                describe_rt(&b_rt)
            ));
        };
        let a_elem: RType = (**a_elem).clone();
        let b_elem: RType = (**b_elem).clone();
        let i64t = self.ctx.i64_type();
        let ptr = self.ctx.ptr_type(AddressSpace::default());

        let a_slot = self.entry_alloca(a_v.get_type(), "_za")?;
        self.builder.build_store(a_slot, a_v).map_err(|e| e.to_string())?;
        let a_struct = self
            .builder
            .build_load(a_v.get_type(), a_slot, "za")
            .map_err(|e| e.to_string())?;
        let a_ptr = self
            .builder
            .build_extract_value(a_struct.into_struct_value(), 1, "za.rt")
            .map_err(|e| e.to_string())?
            .into_pointer_value();
        let b_slot = self.entry_alloca(b_v.get_type(), "_zb")?;
        self.builder.build_store(b_slot, b_v).map_err(|e| e.to_string())?;
        let b_struct = self
            .builder
            .build_load(b_v.get_type(), b_slot, "zb")
            .map_err(|e| e.to_string())?;
        let b_ptr = self
            .builder
            .build_extract_value(b_struct.into_struct_value(), 1, "zb.rt")
            .map_err(|e| e.to_string())?
            .into_pointer_value();

        let idx_ptr = self.entry_alloca(i64t.into(), "_zi")?;
        self.builder
            .build_store(idx_ptr, i64t.const_zero())
            .map_err(|e| e.to_string())?;

        let cond_b = self.append_block("ziploop.cond");
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        let body_b = self.append_block("ziploop.body");
        let inc_b = self.append_block("ziploop.inc");
        let exit = self.append_block("ziploop.exit");

        self.loop_stack.push(LoopCtx {
            continue_block: inc_b,
            break_block: exit,
            owned_base: self.owned_containers.len(),
            region_base: self.region_depth,
        });

        // cond: i < len(a) && i < len(b)
        self.move_to(cond_b);
        let i = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let len_fn = self.ensure_function(
            "aegis_list_len",
            vec![ptr.into()],
            Some(i64t.into()),
        )?;
        let la = self
            .builder
            .build_call(len_fn, &[a_ptr.into()], "len.a")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        let lb = self
            .builder
            .build_call(len_fn, &[b_ptr.into()], "len.b")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        let in_a = self
            .builder
            .build_int_compare(IntPredicate::SLT, i, la, "in.a")
            .map_err(|e| e.to_string())?;
        let in_b = self
            .builder
            .build_int_compare(IntPredicate::SLT, i, lb, "in.b")
            .map_err(|e| e.to_string())?;
        let has_more = self
            .builder
            .build_and(in_a, in_b, "has")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_conditional_branch(has_more, body_b, exit)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        // body: k = a[i]; v = b[i]
        self.move_to(body_b);
        let i_b = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let get_fn = self.ensure_function(
            "aegis_list_get",
            vec![ptr.into(), i64t.into()],
            Some(i64t.into()),
        )?;
        let ra = self
            .builder
            .build_call(get_fn, &[a_ptr.into(), i_b.into()], "ka")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic();
        let k_v = self.from_slot64(ra, &a_elem)?;
        let rb = self
            .builder
            .build_call(get_fn, &[b_ptr.into(), i_b.into()], "vb")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic();
        let v_v = self.from_slot64(rb, &b_elem)?;
        self.bind_elem_var(k_v, &a_elem, k)?;
        self.bind_elem_var(v_v, &b_elem, v)?;
        self.compile_stmts(body)?;
        if !self.block_terminated {
            self.builder
                .build_unconditional_branch(inc_b)
                .map_err(|e| e.to_string())?;
            self.block_terminated = true;
        }

        self.move_to(inc_b);
        let i_c = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let one = i64t.const_int(1, false);
        let i_n = self.builder.build_int_add(i_c, one, "i+1").map_err(|e| e.to_string())?;
        self.builder.build_store(idx_ptr, i_n).map_err(|e| e.to_string())?;
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.loop_stack.pop();
        self.move_to(exit);
        Ok(())
    }

    /// `loop (k, v) in <Map> { body }` â€” iterate a map's entries. The map's
    /// keys and values are materialized as two fresh lists (aegis_map_keys /
    /// aegis_map_values), then walked in lockstep by index, binding `k` to the
    /// key and `v` to the value each iteration.
    fn compile_pair_loop(
        &mut self,
        k: &str,
        v: &str,
        iterable: &crate::ast::Expr,
        body: &[crate::ast::Stmt],
    ) -> Result<(), String> {
        let (m_v, m_rt) = self.lower_expr(iterable)?;
        if self.expr_fresh_container(iterable) {
            self.adopt_temp(m_v, &m_rt)?;
        }
        let RType::Map(kty, vty) = &m_rt else {
            return Err(format!(
                "codegen: 'loop (k, v) in' expects a Map, got {}",
                describe_rt(&m_rt)
            ));
        };
        let kty: RType = (**kty).clone();
        let vty: RType = (**vty).clone();
        let i64t = self.ctx.i64_type();
        let ptr = self.ctx.ptr_type(AddressSpace::default());

        // A Map value is a raw runtime pointer (no {len,ptr} wrapper).
        let mp = match m_v {
            BasicValueEnum::PointerValue(p) => p,
            _ => {
                return Err(String::from(
                    "codegen: 'loop (k, v) in' map did not lower to a runtime pointer",
                ))
            }
        };

        // keys = aegis_map_keys(m); values = aegis_map_values(m)
        let keys_fn = self.ensure_function(
            "aegis_map_keys",
            vec![ptr.into()],
            Some(ptr.into()),
        )?;
        let keys_handle = self
            .builder
            .build_call(keys_fn, &[mp.into()], "keys")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_pointer_value();
        let vals_fn = self.ensure_function(
            "aegis_map_values",
            vec![ptr.into()],
            Some(ptr.into()),
        )?;
        let vals_handle = self
            .builder
            .build_call(vals_fn, &[mp.into()], "values")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_pointer_value();
        // The keys/values snapshots are fresh lists owned here.
        self.adopt_list_handle(keys_handle)?;
        self.adopt_list_handle(vals_handle)?;

        let idx_ptr = self.entry_alloca(i64t.into(), "_i")?;
        self.builder
            .build_store(idx_ptr, i64t.const_zero())
            .map_err(|e| e.to_string())?;

        let cond_b = self.append_block("mploop.cond");
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        let body_b = self.append_block("mploop.body");
        let inc_b = self.append_block("mploop.inc");
        let exit = self.append_block("mploop.exit");

        self.loop_stack.push(LoopCtx {
            continue_block: inc_b,
            break_block: exit,
            owned_base: self.owned_containers.len(),
            region_base: self.region_depth,
        });

        // cond: i < len(keys)
        self.move_to(cond_b);
        let i = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let len_fn = self.ensure_function(
            "aegis_list_len",
            vec![ptr.into()],
            Some(i64t.into()),
        )?;
        let len = self
            .builder
            .build_call(len_fn, &[keys_handle.into()], "len")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        let has_more = self
            .builder
            .build_int_compare(IntPredicate::SLT, i, len, "has")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_conditional_branch(has_more, body_b, exit)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        // body: k = from_slot(keys[i]); v = from_slot(values[i])
        self.move_to(body_b);
        let i_b = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let get_fn = self.ensure_function(
            "aegis_list_get",
            vec![ptr.into(), i64t.into()],
            Some(i64t.into()),
        )?;
        let raw_k = self
            .builder
            .build_call(get_fn, &[keys_handle.into(), i_b.into()], "k")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic();
        let k_v = self.from_slot64(raw_k, &kty)?;
        let raw_v = self
            .builder
            .build_call(get_fn, &[vals_handle.into(), i_b.into()], "v")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic();
        let v_v = self.from_slot64(raw_v, &vty)?;
        self.bind_elem_var(k_v, &kty, k)?;
        self.bind_elem_var(v_v, &vty, v)?;
        self.compile_stmts(body)?;
        if !self.block_terminated {
            self.builder
                .build_unconditional_branch(inc_b)
                .map_err(|e| e.to_string())?;
            self.block_terminated = true;
        }

        // inc: i += 1; -> cond
        self.move_to(inc_b);
        let i_c = self
            .builder
            .build_load(i64t, idx_ptr, "i")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let one = i64t.const_int(1, false);
        let i_n = self.builder.build_int_add(i_c, one, "i+1").map_err(|e| e.to_string())?;
        self.builder.build_store(idx_ptr, i_n).map_err(|e| e.to_string())?;
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.loop_stack.pop();
        self.move_to(exit);
        Ok(())
    }

    /// `loop i in lo..hi { body }` â€” a half-open counter loop: `i` takes every
    /// Int value `lo <= i < hi`. Bounds are evaluated once before entry.
    fn compile_range_loop(
        &mut self,
        item: &str,
        lo: &crate::ast::Expr,
        hi: &crate::ast::Expr,
        body: &[crate::ast::Stmt],
    ) -> Result<(), String> {
        let i64t = self.ctx.i64_type();
        let (lo_v, lo_rt) = self.lower_expr(lo)?;
        if lo_rt != RType::Int {
            return Err(format!(
                "codegen: range lower bound must be Int, got {}",
                describe_rt(&lo_rt)
            ));
        }
        let (hi_v, hi_rt) = self.lower_expr(hi)?;
        if hi_rt != RType::Int {
            return Err(format!(
                "codegen: range upper bound must be Int, got {}",
                describe_rt(&hi_rt)
            ));
        }

        let idx = self.entry_alloca(i64t.into(), "_ri")?;
        self.builder
            .build_store(idx, lo_v.into_int_value())
            .map_err(|e| e.to_string())?;
        let upper = self.entry_alloca(i64t.into(), "_rh")?;
        self.builder
            .build_store(upper, hi_v.into_int_value())
            .map_err(|e| e.to_string())?;

        let cond_b = self.append_block("loop.cond");
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        let body_b = self.append_block("loop.body");
        let inc_b = self.append_block("loop.inc");
        let exit = self.append_block("loop.exit");

        self.loop_stack.push(LoopCtx {
            continue_block: inc_b,
            break_block: exit,
            owned_base: self.owned_containers.len(),
            region_base: self.region_depth,
        });

        self.move_to(cond_b);
        let i = self
            .builder
            .build_load(i64t, idx, "ri")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let h = self
            .builder
            .build_load(i64t, upper, "rh")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let more = self
            .builder
            .build_int_compare(IntPredicate::SLT, i, h, "rmore")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_conditional_branch(more, body_b, exit)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.move_to(body_b);
        let iv = self
            .builder
            .build_load(i64t, idx, "rv")
            .map_err(|e| e.to_string())?;
        let item_slot = self.entry_alloca(i64t.into(), item)?;
        self.builder.build_store(item_slot, iv).map_err(|e| e.to_string())?;
        self.define_var(item, item_slot, RType::Int, false);
        self.compile_stmts(body)?;
        if !self.block_terminated {
            self.builder
                .build_unconditional_branch(inc_b)
                .map_err(|e| e.to_string())?;
            self.block_terminated = true;
        }

        self.move_to(inc_b);
        let ci = self
            .builder
            .build_load(i64t, idx, "ri")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let ni = self
            .builder
            .build_int_add(ci, i64t.const_int(1, false), "ri+1")
            .map_err(|e| e.to_string())?;
        self.builder.build_store(idx, ni).map_err(|e| e.to_string())?;
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.loop_stack.pop();
        self.move_to(exit);
        Ok(())
    }

    /// `loop c in s { body }` â€” walks a String, binding `c` to a fresh 1-char
    /// String each iteration (empty never occurs; `i < len` guards it).
    fn compile_str_loop(
        &mut self,
        item: &str,
        iter_v: BasicValueEnum<'ctx>,
        body: &[crate::ast::Stmt],
    ) -> Result<(), String> {
        let i64t = self.ctx.i64_type();
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let s_slot = self.entry_alloca(ptr.into(), "_str")?;
        self.builder
            .build_store(s_slot, iter_v.into_pointer_value())
            .map_err(|e| e.to_string())?;
        let idx = self.entry_alloca(i64t.into(), "_si")?;
        self.builder
            .build_store(idx, i64t.const_zero())
            .map_err(|e| e.to_string())?;

        let cond_b = self.append_block("loop.cond");
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        let body_b = self.append_block("loop.body");
        let inc_b = self.append_block("loop.inc");
        let exit = self.append_block("loop.exit");

        self.loop_stack.push(LoopCtx {
            continue_block: inc_b,
            break_block: exit,
            owned_base: self.owned_containers.len(),
            region_base: self.region_depth,
        });

        self.move_to(cond_b);
        let i = self
            .builder
            .build_load(i64t, idx, "si")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let sp = self
            .builder
            .build_load(ptr, s_slot, "sp")
            .map_err(|e| e.to_string())?;
        let len_fn =
            self.ensure_function("aegis_str_len", vec![ptr.into()], Some(i64t.into()))?;
        let len = self
            .builder
            .build_call(len_fn, &[sp.into()], "slen")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        let more = self
            .builder
            .build_int_compare(IntPredicate::SLT, i, len, "smore")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_conditional_branch(more, body_b, exit)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.move_to(body_b);
        let ib = self
            .builder
            .build_load(i64t, idx, "si")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let spb = self
            .builder
            .build_load(ptr, s_slot, "sp")
            .map_err(|e| e.to_string())?;
        let char_fn = self.ensure_function(
            "aegis_str_char",
            vec![ptr.into(), i64t.into()],
            Some(ptr.into()),
        )?;
        let c = self
            .builder
            .build_call(char_fn, &[spb.into(), ib.into()], "ch")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic();
        let item_slot = self.entry_alloca(ptr.into(), item)?;
        self.builder.build_store(item_slot, c).map_err(|e| e.to_string())?;
        self.define_var(item, item_slot, RType::Str, false);
        self.compile_stmts(body)?;
        if !self.block_terminated {
            self.builder
                .build_unconditional_branch(inc_b)
                .map_err(|e| e.to_string())?;
            self.block_terminated = true;
        }

        self.move_to(inc_b);
        let ci = self
            .builder
            .build_load(i64t, idx, "si")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let ni = self
            .builder
            .build_int_add(ci, i64t.const_int(1, false), "si+1")
            .map_err(|e| e.to_string())?;
        self.builder.build_store(idx, ni).map_err(|e| e.to_string())?;
        self.builder
            .build_unconditional_branch(cond_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        self.loop_stack.pop();
        self.move_to(exit);
        Ok(())
    }

    fn compile_match(&mut self, ms: &crate::ast::MatchStmt) -> Result<(), String> {
        let views: Vec<MatchArmView<'_>> = ms
            .arms
            .iter()
            .map(|a| MatchArmView {
                pattern: &a.pattern,
                or_patterns: &a.or_patterns,
                guard: a.guard.as_ref(),
                body: MatchBody::Stmts(&a.body),
            })
            .collect();
        self.compile_match_arms(&ms.value, &views, None)
    }

    /// Lower a match in either form. With `result`, arm bodies are value
    /// expressions stored into a result slot; without it, bodies are
    /// statement blocks.
    fn compile_match_arms(
        &mut self,
        value: &Expr,
        arms: &[MatchArmView<'_>],
        mut result: Option<&mut MatchResult<'ctx>>,
    ) -> Result<(), String> {
        let (val, val_rt) = self.lower_expr(value)?;
        let join = self.append_block("match.join");
        // arm bindings (catch-all and ok/err payloads) scope to the match
        self.scopes.push(HashMap::new());

        // Lowered today: Int / Bool / Str literal equality, State::Variant paths,
        // `A | B` alternatives (one shared body), and a final `_`/binding catch-all.
        let mut cur = self.cur_block.unwrap().clone();
        let mut cur_terminated = self.block_terminated;

        for (i, arm) in arms.iter().enumerate() {
            let pats: Vec<&Expr> = arm.all_patterns().collect();
            // `ok(v)`/`err(e)`/`some(v)`/`none` destructuring: flag test +
            // optional payload binding. (bool, bool, bind): (option-only tag,
            // want-ok flag, payload binding).
            let tag = match pats[0] {
                Expr::Ok(b) => Some((false, true, b.as_deref())),
                Expr::Err(b) => Some((false, false, b.as_deref())),
                Expr::Some(b) => Some((true, true, b.as_deref())),
                Expr::None => Some((true, false, None)),
                _ => None,
            };
            if let Some((is_option_pat, want_ok, bind)) = tag {
                let pat_kind = if is_option_pat { "some/none" } else { "ok/err" };
                if pats.len() > 1 {
                    return Err(format!(
                        "codegen: {} patterns cannot use `|` alternatives",
                        pat_kind
                    ));
                }
                if is_option_pat && !matches!(val_rt, RType::Option(_) | RType::Any) {
                    return Err(format!(
                        "codegen: some/none pattern needs an Option scrutinee, got {}",
                        describe_rt(&val_rt)
                    ));
                }
                if !is_option_pat && !matches!(val_rt, RType::Result(_, _) | RType::Option(_) | RType::Any) {
                    return Err(format!(
                        "codegen: ok/err pattern needs a Result/Option scrutinee, got {}",
                        describe_rt(&val_rt)
                    ));
                }
                let val_sv = match val {
                    BasicValueEnum::StructValue(s) => s,
                    _ => {
                        return Err(format!(
                            "codegen: {} pattern needs a Result/Option scrutinee",
                            pat_kind
                        ))
                    }
                };
                let pay_ty: RType = match &val_rt {
                    RType::Result(t, e) => {
                        if want_ok {
                            (**t).clone()
                        } else {
                            (**e).clone()
                        }
                    }
                    RType::Option(t) if want_ok => (**t).clone(),
                    RType::Option(_) if is_option_pat => RType::Any,
                    _ => RType::Any,
                };
                let body = self.append_block("match.arm");
                if !cur_terminated {
                    self.move_to(cur);
                    let flag = self
                        .builder
                        .build_extract_value(val_sv, 0, "res.ok")
                        .map_err(|e| e.to_string())?
                        .into_int_value();
                    let want = self.ctx.bool_type().const_int(want_ok as u64, false);
                    let eq = self
                        .builder
                        .build_int_compare(IntPredicate::EQ, flag, want, "res.test")
                        .map_err(|e| e.to_string())?;
                    let next = self.append_block("match.test");
                    self.builder
                        .build_conditional_branch(eq, body, next)
                        .map_err(|e| e.to_string())?;
                    cur = next;
                }
                self.move_to(body);
                if let Some(be) = bind {
                    let name = match be {
                        Expr::Ident(n) => n.clone(),
                        _ => {
                            return Err(format!(
                                "codegen: {} patterns bind a name or `_`",
                                pat_kind
                            ))
                        }
                    };
                    if name != "_" {
                        let raw = self
                            .builder
                            .build_extract_value(val_sv, 1, "res.val")
                            .map_err(|e| e.to_string())?;
                        self.bind_pattern_value(&name, raw, &pay_ty)?;
                    }
                }
                self.compile_match_body(&arm.body, result.as_mut().map(|r| &mut **r))?;
                if !self.block_terminated {
                    self.builder
                        .build_unconditional_branch(join)
                        .map_err(|e| e.to_string())?;
                    self.block_terminated = true;
                }
                cur_terminated = false;
                continue;
            }
            // A bare `_`/binding catch-all must be last, but a *guarded*
            // binding arm (`x if cond =>`) can appear anywhere: its binding
            // covers the value but the guard may reject it.
            let catchall = matches!(pats[0], Expr::Ident(n) if !n.contains("::"));
            if catchall {
                if pats.len() > 1 {
                    return Err(String::from(
                        "codegen: a wildcard/binding arm cannot use `|` alternatives",
                    ));
                }
                if i != arms.len() - 1 && arm.guard.is_none() {
                    return Err(String::from(
                        "codegen: a binding match arm must be the last arm",
                    ));
                }
                let name = match pats[0] {
                    Expr::Ident(n) => n.clone(),
                    _ => String::from("?"),
                };
                // L7: a guarded catch-all (`x if cond =>`) is a full arm that
                // binds the value, tests the guard, and falls through on guard
                // failure â€” it does not reuse the terminal catch-all path.
                if arm.guard.is_some() {
                    if !cur_terminated {
                        self.move_to(cur);
                        let slot = self.entry_alloca(val.get_type(), &name)?;
                        self.builder.build_store(slot, val).map_err(|e| e.to_string())?;
                        self.define_var(&name, slot, val_rt.clone(), false);
                        let body = self.append_block("match.arm");
                        let gb = self.append_block("match.guard");
                        let next = self.append_block("match.test");
                        self.builder
                            .build_unconditional_branch(gb)
                            .map_err(|e| e.to_string())?;
                        self.move_to(gb);
                        let g = self.arm_guard_eq(arm.guard)?.unwrap();
                        self.builder
                            .build_conditional_branch(g, body, next)
                            .map_err(|e| e.to_string())?;
                        self.move_to(body);
                        self.compile_match_body(&arm.body, result.as_mut().map(|r| &mut **r))?;
                        if !self.block_terminated {
                            self.builder
                                .build_unconditional_branch(join)
                                .map_err(|e| e.to_string())?;
                            self.block_terminated = true;
                        }
                        cur = next;
                        cur_terminated = false;
                    } else {
                        self.move_to(cur);
                        self.compile_match_body(&arm.body, result.as_mut().map(|r| &mut **r))?;
                    }
                    continue;
                }
                let body = self.append_block("match.arm");
                if !cur_terminated {
                    self.move_to(cur);
                    self.builder
                        .build_unconditional_branch(body)
                        .map_err(|e| e.to_string())?;
                    self.move_to(body);
                } else {
                    self.move_to(body);
                }
                let slot = self.entry_alloca(val.get_type(), &name)?;
                self.builder.build_store(slot, val).map_err(|e| e.to_string())?;
                self.define_var(&name, slot, val_rt.clone(), false);
                self.compile_match_body(&arm.body, result.as_mut().map(|r| &mut **r))?;
                if !self.block_terminated {
                    self.builder
                        .build_unconditional_branch(join)
                        .map_err(|e| e.to_string())?;
                    self.block_terminated = true;
                }
                cur_terminated = true;
                continue;
            }

            // L7: enum variant patterns ï¿½ `Shape::Circle(r)` (payload) or
            // `Shape::Empty` (unit). `A | B` alternatives each dispatch on the
            // discriminant into the shared body; payloads bind per pattern.
            let enum_pats: Vec<(String, String, Vec<&Expr>)> = pats
                .iter()
                .filter_map(|p| Self::enum_pattern(p, &self.enums))
                .collect();
            if !enum_pats.is_empty() {
                let body = self.append_block("match.arm");
                if !cur_terminated {
                    // One discriminant chain per alternative (nested patterns
                    // descend through enum-typed payload slots), each branching
                    // into `body` (through a guard block if one exists); each
                    // chain's failure falls through into the next alternative's
                    // test block.
                    let mut fallthrough = cur;
                    for (enum_name, variant, binds) in &enum_pats {
                        if !self.enums.contains_key(enum_name) {
                            return Err(format!("codegen: unknown enum '{}'", enum_name));
                        }
                        let cont = self.append_block("match.test");
                        self.move_to(fallthrough);
                        let val_sv = self.enum_scrutinee_value(val, &val_rt)?;
                        // L7: a guard is tested per alternative after binding
                        // its payloads (so the guard can reference them).
                        if arm.guard.is_some() {
                            let gb = self.append_block("match.guard");
                            let gtest = self.append_block("match.gtest");
                            self.enum_alt_chain(val_sv, enum_name, variant, binds, gb, cont)?;
                            self.move_to(gb);
                            self.bind_enum_alt_binds(val_sv, enum_name, variant, binds, gtest)?;
                            self.move_to(gtest);
                            let g = self.arm_guard_eq(arm.guard)?.unwrap();
                            self.builder
                                .build_conditional_branch(g, body, cont)
                                .map_err(|e| e.to_string())?;
                        } else {
                            self.enum_alt_chain(val_sv, enum_name, variant, binds, body, cont)?;
                        }
                        fallthrough = cont;
                    }
                    cur = fallthrough;
                }
                // Bind the payloads in the shared body from the first enum
                // alternative (alternatives must bind the same names).
                self.move_to(body);
                let (fname, _fv, fbinds) = &enum_pats[0];
                let val_sv = self.enum_scrutinee_value(val, &val_rt)?;
                let bind_cont = self.append_block("match.bind");
                self.bind_enum_alt_binds(val_sv, fname, _fv, fbinds, bind_cont)?;
                self.move_to(bind_cont);
                self.compile_match_body(&arm.body, result.as_mut().map(|r| &mut **r))?;
                if !self.block_terminated {
                    self.builder
                        .build_unconditional_branch(join)
                        .map_err(|e| e.to_string())?;
                    self.block_terminated = true;
                }
                cur_terminated = false;
                continue;
            }

            // equality arm: every pattern branches into one shared body
            let body = self.append_block("match.arm");
            if !cur_terminated {
                for pat in &pats {
                    self.move_to(cur);
                    let eq = self.match_eq_cond(pat, val)?;
                    // L7: a guard adds a test between the pattern match and the
                    // body: match && guard -> body, else -> next arm.
                    if arm.guard.is_some() {
                        let gb = self.append_block("match.guard");
                        let next = self.append_block("match.test");
                        self.builder
                            .build_conditional_branch(eq, gb, next)
                            .map_err(|e| e.to_string())?;
                        self.move_to(gb);
                        let g = self.arm_guard_eq(arm.guard)?.unwrap();
                        let next2 = self.append_block("match.test");
                        self.builder
                            .build_conditional_branch(g, body, next2)
                            .map_err(|e| e.to_string())?;
                        cur = next2;
                        continue;
                    } else {
                        let next = self.append_block("match.test");
                        self.builder
                            .build_conditional_branch(eq, body, next)
                            .map_err(|e| e.to_string())?;
                        cur = next;
                        continue;
                    }
                }
            }
            self.move_to(body);
            self.compile_match_body(&arm.body, result.as_mut().map(|r| &mut **r))?;
            if !self.block_terminated {
                self.builder
                    .build_unconditional_branch(join)
                    .map_err(|e| e.to_string())?;
                self.block_terminated = true;
            }
            cur_terminated = false;
        }

        // terminate any dangling match.test block (no arm matched)
        if !cur_terminated {
            self.move_to(cur);
            self.builder
                .build_unconditional_branch(join)
                .map_err(|e| e.to_string())?;
        }

        self.move_to(join);
        if !self.scopes.is_empty() {
            self.scopes.pop();
        }
        Ok(())
    }

    /// Lower a match-expression arm body into the shared result slot.
    fn compile_match_body(
        &mut self,
        body: &MatchBody<'_>,
        result: Option<&mut MatchResult<'ctx>>,
    ) -> Result<(), String> {
        match body {
            MatchBody::Stmts(stmts) => self.compile_stmts(stmts),
            MatchBody::Expr(e) => {
                let promote = result.as_ref().map(|r| r.promote).unwrap_or(false);
                let (v, rt) = if promote {
                    self.lower_expr_promoting(e)?
                } else {
                    self.lower_expr(e)?
                };
                // A terminating arm never reaches the join: no value to store.
                if self.block_terminated {
                    return Ok(());
                }
                // Every arm hands an owned reference to the result slot.
                let v = if promote {
                    v
                } else {
                    self.own_value_copy(e, v, &rt)?
                };
                let result = result.ok_or_else(|| {
                    String::from("codegen: match arm expression without a result slot")
                })?;
                let (slot, slot_ty) = match result.slot {
                    Some((s, t)) => (s, t),
                    None => {
                        let s = self.entry_alloca(v.get_type(), "match.res")?;
                        result.slot = Some((s, v.get_type()));
                        (s, v.get_type())
                    }
                };
                if result.rt.is_none() {
                    result.rt = Some(rt);
                }
                let v = self.coerce_match_value(v, slot_ty)?;
                self.builder.build_store(slot, v).map_err(|e| e.to_string())?;
                Ok(())
            }
        }
    }

    /// Fit an arm value into the result slot's LLVM type (arms can agree
    /// semantically yet differ in representation, e.g. `Any` vs a pointer).
    fn coerce_match_value(
        &mut self,
        v: BasicValueEnum<'ctx>,
        target: BasicTypeEnum<'ctx>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if v.get_type() == target {
            return Ok(v);
        }
        let r = match (v, target) {
            (BasicValueEnum::IntValue(i), BasicTypeEnum::IntType(t)) => self
                .builder
                .build_int_cast(i, t, "mres")
                .map_err(|e| e.to_string())?
                .into(),
            (BasicValueEnum::IntValue(i), BasicTypeEnum::PointerType(t)) => self
                .builder
                .build_int_to_ptr(i, t, "mres")
                .map_err(|e| e.to_string())?
                .into(),
            (BasicValueEnum::PointerValue(p), BasicTypeEnum::IntType(t)) => self
                .builder
                .build_ptr_to_int(p, t, "mres")
                .map_err(|e| e.to_string())?
                .into(),
            (BasicValueEnum::PointerValue(p), BasicTypeEnum::PointerType(t)) => self
                .builder
                .build_pointer_cast(p, t, "mres")
                .map_err(|e| e.to_string())?
                .into(),
            (BasicValueEnum::FloatValue(f), BasicTypeEnum::FloatType(t)) => self
                .builder
                .build_float_cast(f, t, "mres")
                .map_err(|e| e.to_string())?
                .into(),
            (BasicValueEnum::IntValue(i), BasicTypeEnum::FloatType(t)) => self
                .builder
                .build_signed_int_to_float(i, t, "mres")
                .map_err(|e| e.to_string())?
                .into(),
            (BasicValueEnum::FloatValue(f), BasicTypeEnum::IntType(t)) => self
                .builder
                .build_float_to_signed_int(f, t, "mres")
                .map_err(|e| e.to_string())?
                .into(),
            (v, t) => {
                return Err(format!(
                    "codegen: match arm value {:?} does not fit result type {:?}",
                    v.get_type(),
                    t
                ))
            }
        };
        Ok(r)
    }

    /// `match value { ... }` in expression position: arms store into a result
    /// slot and the join loads it.
    fn compile_match_expr(
        &mut self,
        me: &crate::ast::MatchExpr,
        promote: bool,
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let views: Vec<MatchArmView<'_>> = me
            .arms
            .iter()
            .map(|a| MatchArmView {
                pattern: &a.pattern,
                or_patterns: &a.or_patterns,
                guard: a.guard.as_ref(),
                body: MatchBody::Expr(&a.body),
            })
            .collect();
        let mut res = MatchResult { slot: None, rt: None, promote };
        self.compile_match_arms(&me.value, &views, Some(&mut res))?;
        let (slot, slot_ty) = match res.slot {
            Some(x) => x,
            // Every arm terminated (return/break): no value is ever used.
            None => return Ok((self.empty_value(), RType::Empty)),
        };
        let v = self
            .builder
            .build_load(slot_ty, slot, "match.val")
            .map_err(|e| e.to_string())?;
        Ok((v, res.rt.unwrap_or(RType::Any)))
    }

    /// Empty value: the i64 zero every no-payload form uses.
    fn empty_value(&self) -> BasicValueEnum<'ctx> {
        self.ctx.i64_type().const_zero().into()
    }

    /// Lower an expression whose value must be promoted at the active region
    /// boundary. Composite value forms push the intent into their branches, so
    /// every leaf promotes before its block releases locals.
    fn lower_expr_promoting(
        &mut self,
        e: &Expr,
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        match e {
            Expr::If(i) => self.compile_if_expr(i, true),
            Expr::Match(m) => self.compile_match_expr(m, true),
            Expr::Block(b) => self.compile_block_expr(b, true),
            // A region promotes its own tail; its result is already owned.
            Expr::Region(r) => self.compile_region_expr(r),
            _ => {
                let (v, rt) = self.lower_expr(e)?;
                let promoted = self.promote_value(v, &rt)?;
                // A struct initializer owns one reference per heap field. The
                // promoted copy is independent, so drop the original - its
                // fields would otherwise leak (there is no local owner for an
                // aggregate tail). Call-returned structs stay borrowed.
                if matches!(rt, RType::Named(_)) && matches!(e, Expr::StructInit(_, _)) {
                    if let Some(df) = self.drop_fn_for(&rt)? {
                        let tmp = self.entry_alloca(v.get_type(), "promo.src")?;
                        self.builder
                            .build_store(tmp, v)
                            .map_err(|e| e.to_string())?;
                        self.builder
                            .build_call(df, &[tmp.into()], "")
                            .map_err(|e| e.to_string())?;
                    }
                }
                Ok((promoted, rt))
            }
        }
    }

    /// `{ ... }` in value position: the tail expression is the value.
    fn compile_block_expr(
        &mut self,
        b: &crate::ast::BlockExpr,
        promote: bool,
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let mut tail: Option<(BasicValueEnum<'ctx>, RType)> = None;
        self.compile_stmts_value(&b.stmts, Some(&mut tail), promote)?;
        Ok(tail.unwrap_or_else(|| (self.empty_value(), RType::Empty)))
    }

    /// `if c { ... } else { ... }` in value position: both branches store into
    /// a result slot and the join loads it (the match-expression pattern).
    fn compile_if_expr(
        &mut self,
        i: &crate::ast::IfExpr,
        promote: bool,
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let (cond, _) = self.lower_expr(&i.condition)?;
        let i1 = self.to_i1(cond)?;
        let then_b = self.append_block("ifx.then");
        let else_b = self.append_block("ifx.else");
        let join = self.append_block("ifx.join");
        self.builder
            .build_conditional_branch(i1, then_b, else_b)
            .map_err(|e| e.to_string())?;
        self.block_terminated = true;

        let mut res = MatchResult { slot: None, rt: None, promote: false };
        for (bb, body) in [(then_b, &i.then_body), (else_b, &i.else_body)] {
            self.move_to(bb);
            let mut tail: Option<(BasicValueEnum<'ctx>, RType)> = None;
            self.compile_stmts_value(body, Some(&mut tail), promote)?;
            if self.block_terminated {
                continue;
            }
            let (v, rt) = tail.unwrap_or_else(|| (self.empty_value(), RType::Empty));
            let (slot, slot_ty) = match res.slot {
                Some((s, t)) => (s, t),
                None => {
                    let s = self.entry_alloca(v.get_type(), "ifx.res")?;
                    res.slot = Some((s, v.get_type()));
                    (s, v.get_type())
                }
            };
            if res.rt.is_none() {
                res.rt = Some(rt);
            }
            let v = self.coerce_match_value(v, slot_ty)?;
            self.builder.build_store(slot, v).map_err(|e| e.to_string())?;
            self.builder
                .build_unconditional_branch(join)
                .map_err(|e| e.to_string())?;
            self.block_terminated = true;
        }
        self.move_to(join);
        match res.slot {
            Some((slot, slot_ty)) => {
                let v = self
                    .builder
                    .build_load(slot_ty, slot, "ifx.val")
                    .map_err(|e| e.to_string())?;
                Ok((v, res.rt.unwrap_or(RType::Any)))
            }
            // Both branches terminated (return/break): no value is ever used.
            None => Ok((self.empty_value(), RType::Empty)),
        }
    }

    /// `region { ... }` in value position: the arena pops at the boundary. A
    /// tainted tail is promoted at its own site before the pop.
    fn compile_region_expr(
        &mut self,
        r: &crate::ast::RegionExpr,
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        self.region_push()?;
        let depth = self.region_depth;
        let promote = block_tail(&r.body)
            .map(|t| self.analyzer.region_promotions.contains(&t.addr()))
            .unwrap_or(false);
        let mut tail: Option<(BasicValueEnum<'ctx>, RType)> = None;
        self.compile_stmts_value(&r.body, Some(&mut tail), promote)?;
        let mut value = None;
        if !self.block_terminated {
            self.pop_regions_to(depth - 1)?;
            value = Some(tail.unwrap_or_else(|| (self.empty_value(), RType::Empty)));
        }
        self.region_depth = depth - 1;
        if self.block_terminated {
            let join = self.append_block("regionx.join");
            self.move_to(join);
            value = Some((self.empty_value(), RType::Empty));
        }
        Ok(value.unwrap_or_else(|| (self.empty_value(), RType::Empty)))
    }

    /// A value block hands its tail out as an owned reference: a block-local
    /// owner transfers its reference, a borrowed value is retained first.
    fn hand_out_tail_value(
        &mut self,
        e: &Expr,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
        owned_base: usize,
        struct_base: usize,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if matches!(rt, RType::Named(_)) {
            if let Expr::Ident(name) = e {
                if let Some(ptr) = self.lookup_var(name).map(|cv| cv.ptr) {
                    if let Some(idx) = self.owned_structs.iter().position(|(p, _)| *p == ptr) {
                        if idx >= struct_base {
                            self.owned_structs.remove(idx);
                            return Ok(v);
                        }
                    }
                }
            }
            return self.own_value_copy(e, v, rt);
        }
        if !Self::container_ty(rt) {
            return Ok(v);
        }
        if let Expr::Ident(name) = e {
            if let Some(ptr) = self.lookup_var(name).map(|cv| cv.ptr) {
                if let Some(idx) = self
                    .owned_containers
                    .iter()
                    .position(|(p, _)| *p == ptr)
                {
                    if idx >= owned_base {
                        self.owned_containers.remove(idx);
                        return Ok(v);
                    }
                }
            }
        }
        self.own_value_copy(e, v, rt)
    }

    /// Take a reference on a value this scope does not own, so the result owns
    /// exactly one. Fresh, promoted and value-block expressions already own.
    fn own_value_copy(
        &mut self,
        e: &Expr,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if matches!(rt, RType::Named(_)) {
            let owns = matches!(e, Expr::StructInit(_, _))
                || matches!(e, Expr::Call(c, _)
                    if matches!(c.as_ref(), Expr::Ident(n) if n.contains("::")))
                || matches!(
                    e,
                    Expr::If(_) | Expr::Block(_) | Expr::Region(_) | Expr::Match(_)
                );
            if !owns {
                self.retain_struct_value(v, rt)?;
            }
        } else if Self::container_ty(rt) && !self.expr_fresh_or_promoted(e) {
            self.arc_retain_value(v, rt)?;
        }
        Ok(v)
    }

    /// Bind a pattern payload slot (raw i64) of type `ty` into a fresh local.
    /// Named payloads are box pointers (kept by reference like `self`).
    fn bind_pattern_value(
        &mut self,
        name: &str,
        raw: BasicValueEnum<'ctx>,
        ty: &RType,
    ) -> Result<(), String> {
        let ty2 = if matches!(ty, RType::Any) { RType::Int } else { ty.clone() };
        let v = self.from_slot64(raw, &ty2)?;
        if matches!(
            ty2,
            RType::Named(_) | RType::Str | RType::List(_) | RType::Map(_, _)
        ) {
            let p = v.into_pointer_value();
            self.define_var(name, p, ty2, true);
            return Ok(());
        }
        let bty = self.basic_ty(&ty2)?;
        let slot = self.entry_alloca(bty, name)?;
        self.builder.build_store(slot, v).map_err(|e| e.to_string())?;
        self.define_var(name, slot, ty2, false);
        Ok(())
    }

/// L7: the enum scrutinee's struct value ï¿½ either a direct struct value or a
    /// pointee pointer to load (struct params arrive as pointers).
    fn enum_scrutinee_value(
        &mut self,
        val: BasicValueEnum<'ctx>,
        val_rt: &RType,
    ) -> Result<StructValue<'ctx>, String> {
        match val {
            BasicValueEnum::StructValue(s) => Ok(s),
            BasicValueEnum::PointerValue(p) => {
                let ty = self.basic_ty(val_rt)?;
                let loaded = self.builder
                    .build_load(ty, p, "enum.ld")
                    .map_err(|e| e.to_string())?;
                Ok(loaded.into_struct_value())
            }
            _ => Err(String::from("codegen: enum pattern needs an enum scrutinee")),
        }
    }

    /// L7: classify a match pattern as an enum variant reference. Returns
    /// `(enum name, variant name, payload binding exprs)` for `Shape::Circle(r)`
    /// and `Shape::Empty` patterns, else None. A free function so the returned
    /// refs (borrowed from the AST) don't pin `&self`. `enums` gates the
    /// classification: only paths whose first segment is a declared enum are
    /// enum patterns (state paths like `OrderState::Pending` stay state paths).
    fn enum_pattern<'a>(
        pat: &'a Expr,
        enums: &HashMap<String, Vec<String>>,
    ) -> Option<(String, String, Vec<&'a Expr>)> {
        let (e, v, binds) = match pat {
            Expr::Call(callee, binds) => match callee.as_ref() {
                Expr::Ident(n) => n.split_once("::").map(|(e, v)| (e, v, binds.iter().collect())),
                _ => None,
            },
            Expr::Ident(n) => n.split_once("::").map(|(e, v)| (e, v, Vec::new())),
            _ => None,
        }?;
        if !enums.contains_key(e) {
            return None;
        }
        Some((e.to_string(), v.to_string(), binds))
    }

    /// L7 nested: emit the discriminant chain for one enum alternative
    /// (`Outer::A(Inner::B(x))` and deeper). `sv` is the outer enum struct at
    /// the current position; every level recurses through enum-typed payload
    /// slots whose patterns are enum variants. A full match branches to `ok`
    /// (the shared body, or a guard block); any mismatch branches to `cont`
    /// (the next alternative's test). Emits a terminating branch, so callers
    /// position the builder before invoking and move through `cont` after.
    fn enum_alt_chain(
        &mut self,
        sv: StructValue<'ctx>,
        enum_name: &str,
        variant: &str,
        binds: &[&Expr],
        ok: BasicBlock<'ctx>,
        cont: BasicBlock<'ctx>,
    ) -> Result<(), String> {
        let i64t = self.ctx.i64_type();
        // If the payload is a box pointer, load the inner enum struct so the
        // discriminant test below operates on this level's own struct.
        let disc = self.enum_disc(enum_name, variant)?;
        let d = self
            .builder
            .build_extract_value(sv, 0, "enum.disc")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let kv = i64t.const_int(disc as u64, false);
        let eq = self
            .builder
            .build_int_compare(IntPredicate::EQ, d, kv, "enum.test")
            .map_err(|e| e.to_string())?;
        let lbody = self.append_block("match.nest");
        self.builder
            .build_conditional_branch(eq, lbody, cont)
            .map_err(|e| e.to_string())?;
        self.move_to(lbody);
        let fields = self.enum_fields(enum_name, variant)?;
        let mut nested: Vec<(usize, String, String, Vec<&Expr>)> = Vec::new();
        for (i, b) in binds.iter().enumerate() {
            let Some(np) = Self::enum_pattern(*b, &self.enums) else { continue };
            let Some(ft) = fields.get(i) else { continue };
            let RType::Named(inn) = ft else { continue };
            if inn != &np.0 {
                continue;
            }
            nested.push((i, np.0, np.1, np.2));
        }
        if nested.is_empty() {
            self.builder
                .build_unconditional_branch(ok)
                .map_err(|e| e.to_string())?;
            return Ok(());
        }
        // Slot success chains into the next slot's test; the last slot's
        // success is the whole-pattern match (`ok`).
        let mut slots: Vec<BasicBlock<'ctx>> = Vec::new();
        for _ in &nested {
            slots.push(self.append_block("match.nest"));
        }
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        for (k, (i, ien, ivar, ibinds)) in nested.iter().enumerate() {
            let target = if k + 1 == nested.len() { ok } else { slots[k + 1] };
            self.move_to(slots[k]);
            let raw = self
                .builder
                .build_extract_value(sv, (i + 1) as u32, "enum.pay")
                .map_err(|e| e.to_string())?;
            let p = self
                .builder
                .build_int_to_ptr(raw.into_int_value(), ptr, "nboxp")
                .map_err(|e| e.to_string())?;
            let ity = self.basic_ty(&RType::Named(ien.clone()))?;
            let inner_sv = self
                .builder
                .build_load(ity, p, "enum.inner")
                .map_err(|e| e.to_string())?
                .into_struct_value();
            self.enum_alt_chain(inner_sv, ien, ivar, ibinds, target, cont)?;
        }
        self.move_to(lbody);
        self.builder
            .build_unconditional_branch(slots[0])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// L7 nested: bind an alternative's payload names from the scrutinee
    /// struct, descending through enum-typed payload slots whose patterns are
    /// enum variants, then branch to `cont`. Wildcards bind nothing; plain
    /// names bind via `bind_pattern_value`. A nested slot whose box pointer is
    /// null (a `A | B` alternative where B matched without that payload) skips
    /// its subtree instead of dereferencing ï¿½ reading the left-over name then
    /// yields garbage, matching how flat alternatives bind on mismatch.
    fn bind_enum_alt_binds(
        &mut self,
        sv: StructValue<'ctx>,
        enum_name: &str,
        variant: &str,
        binds: &[&Expr],
        cont: BasicBlock<'ctx>,
    ) -> Result<(), String> {
        let fields = self.enum_fields(enum_name, variant)?;
        if binds.is_empty() {
            self.builder
                .build_unconditional_branch(cont)
                .map_err(|e| e.to_string())?;
            return Ok(());
        }
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let i64t = self.ctx.i64_type();
        // Entry block per element; element 0 emits into the caller's current
        // position, later elements each get their own block (so a split slot's
        // dive/skip paths can converge into the following element). Each
        // element ends by branching to the next element's entry (or `cont`).
        let mut entries: Vec<BasicBlock<'ctx>> = Vec::new();
        for _ in binds.iter().skip(1) {
            entries.push(self.append_block("enum.bind"));
        }
        for (i, b) in binds.iter().enumerate() {
            let next_entry = match entries.get(i) {
                Some(e) => *e,
                None => cont,
            };
            let entry = if i == 0 {
                self.cur_block.unwrap().clone()
            } else {
                entries[i - 1]
            };
            self.move_to(entry);
            match Self::enum_pattern(*b, &self.enums) {
                Some(np) => {
                    let fits = match fields.get(i) {
                        Some(RType::Named(inn)) => inn == &np.0,
                        _ => false,
                    };
                    if !fits {
                        self.builder
                            .build_unconditional_branch(next_entry)
                            .map_err(|e| e.to_string())?;
                        continue;
                    }
                    let raw = self
                        .builder
                        .build_extract_value(sv, (i + 1) as u32, "enum.pay")
                        .map_err(|e| e.to_string())?
                        .into_int_value();
                    let zero = i64t.const_zero();
                    let isnull = self
                        .builder
                        .build_int_compare(IntPredicate::EQ, raw, zero, "nbox.null")
                        .map_err(|e| e.to_string())?;
                    let dive = self.append_block("enum.dive");
                    let skip = self.append_block("enum.skip");
                    self.builder
                        .build_conditional_branch(isnull, skip, dive)
                        .map_err(|e| e.to_string())?;
                    self.move_to(dive);
                    let p = self
                        .builder
                        .build_int_to_ptr(raw, ptr, "nboxp")
                        .map_err(|e| e.to_string())?;
                    let ity = self.basic_ty(&RType::Named(np.0.clone()))?;
                    let inner_sv = self
                        .builder
                        .build_load(ity, p, "enum.inner")
                        .map_err(|e| e.to_string())?
                        .into_struct_value();
                    self.bind_enum_alt_binds(inner_sv, &np.0, &np.1, &np.2, next_entry)?;
                    self.move_to(skip);
                    self.builder
                        .build_unconditional_branch(next_entry)
                        .map_err(|e| e.to_string())?;
                }
                None => match b {
                    Expr::Ident(name) if name != "_" => {
                        let raw = self
                            .builder
                            .build_extract_value(sv, (i + 1) as u32, "enum.pay")
                            .map_err(|e| e.to_string())?;
                        let ft = fields.get(i).cloned().unwrap_or(RType::Any);
                        self.bind_pattern_value(name, raw, &ft)?;
                        self.builder
                            .build_unconditional_branch(next_entry)
                            .map_err(|e| e.to_string())?;
                    }
                    _ => {
                        self.builder
                            .build_unconditional_branch(next_entry)
                            .map_err(|e| e.to_string())?;
                    }
                },
            }
        }
        Ok(())
    }

/// L7: evaluate an arm's `if <guard>` to an i1 (after its pattern has
    /// matched). Guard bindings were bound when the pattern test succeeded.
    fn arm_guard_eq(&mut self, guard: Option<&Expr>) -> Result<Option<IntValue<'ctx>>, String> {
        let Some(g) = guard else {
            return Ok(None);
        };
        let (v, rt) = self.lower_expr(g)?;
        if !matches!(rt, RType::Bool | RType::Any) {
            return Err(format!(
                "codegen: match guard must be Bool, got {}",
                describe_rt(&rt)
            ));
        }
        Ok(Some(self.to_i1(v)?))
    }

    /// Emit an i1 "does `pat` match `val`" test for a non-binding pattern.
    fn match_eq_cond(
        &mut self,
        pat: &Expr,
        val: BasicValueEnum<'ctx>,
    ) -> Result<IntValue<'ctx>, String> {
        let i64t = self.ctx.i64_type();
        match pat {
            Expr::Int(k) => {
                let kv = i64t.const_int(*k as u64, false);
                self.builder
                    .build_int_compare(IntPredicate::EQ, val.into_int_value(), kv, "mteq")
                    .map_err(|e| e.to_string())
            }
            Expr::Bool(b) => {
                let l = self.to_i1(val)?;
                let r = self.ctx.bool_type().const_int(*b as u64, false);
                self.builder
                    .build_int_compare(IntPredicate::EQ, l, r, "mteq")
                    .map_err(|e| e.to_string())
            }
            Expr::Str(s) => {
                let l = val.into_pointer_value();
                let r = self.string_ptr(s);
                let ptr = self.ctx.ptr_type(AddressSpace::default());
                let f =
                    self.ensure_function("aegis_str_eq", vec![ptr.into(), ptr.into()], Some(i64t.into()))?;
                let res = self
                    .builder
                    .build_call(f, &[l.into(), r.into()], "mcmp")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                self.builder
                    .build_int_compare(IntPredicate::NE, res, i64t.const_zero(), "mteq")
                    .map_err(|e| e.to_string())
            }
            Expr::Ident(name) if name.contains("::") => {
                if !self.states.contains_key(name.split("::").next().unwrap_or("")) {
                    return Err(format!("codegen: unknown state path '{}'", name));
                }
                let d = self.lower_state_ref(name)?;
                let kv = i64t.const_int(d as u64, false);
                self.builder
                    .build_int_compare(IntPredicate::EQ, val.into_int_value(), kv, "mteq")
                    .map_err(|e| e.to_string())
            }
            // L7: `lo..hi` range pattern â€” `lo <= val && val < hi` (half-open).
            Expr::Range(lo, hi) => {
                let (lov, lort) = self.lower_expr(lo)?;
                let (hiv, hirt) = self.lower_expr(hi)?;
                if lort != RType::Int || hirt != RType::Int {
                    return Err(String::from(
                        "codegen: range pattern bounds must be Int",
                    ));
                }
                let vi = val.into_int_value();
                let lo_le = self
                    .builder
                    .build_int_compare(
                        IntPredicate::SLE,
                        lov.into_int_value(),
                        vi,
                        "mt.lo",
                    )
                    .map_err(|e| e.to_string())?;
                let lt_hi = self
                    .builder
                    .build_int_compare(
                        IntPredicate::SLT,
                        vi,
                        hiv.into_int_value(),
                        "mt.hi",
                    )
                    .map_err(|e| e.to_string())?;
                self.builder
                    .build_and(lo_le, lt_hi, "mt.range")
                    .map_err(|e| e.to_string())
            }
            other => Err(format!(
                "codegen: unsupported match pattern {}",
                describe_expr(other)
            )),
        }
    }

    fn compile_event_body(
        &mut self,
        fnv: FunctionValue<'ctx>,
        on: &crate::ast::OnStmt,
    ) -> Result<(), String> {
        self.begin_function(fnv);
        let mut abi_idx = 0u32;
        // L5b: actor-message handlers take the targeted instance pointer first,
        // bound as a mutable `self`.
        let actor_ev = event_name(&on.event)
            .and_then(|n| self.event_actors.get(&n).cloned());
        if let Some(actor) = actor_ev {
            let param = fnv
                .get_nth_param(0)
                .ok_or_else(|| String::from("codegen: actor event self param missing"))?;
            let ptr = param.into_pointer_value();
            self.define_var("self", ptr, RType::Named(actor), true);
            abi_idx = 1;
        }
        for p in &on.params {
            let rt = self.rtype_of(&p.ty, None);
            match &rt {
                RType::Empty => {}
                RType::List(_) => {
                    let pty = self.basic_ty(&rt)?;
                    let slot = self.entry_alloca(pty, &p.name)?;
                    let len = fnv
                        .get_nth_param(abi_idx)
                        .ok_or_else(|| format!("codegen: event list len param missing ({})", p.name))?;
                    let handle = fnv
                        .get_nth_param(abi_idx + 1)
                        .ok_or_else(|| format!("codegen: event list handle param missing ({})", p.name))?;
                    let mut agg = pty.const_zero().into_struct_value();
                    agg = self.insert_struct(agg, len.into(), 0)?.into_struct_value();
                    agg = self.insert_struct(agg, handle.into(), 1)?.into_struct_value();
                    self.builder.build_store(slot, agg).map_err(|e| e.to_string())?;
                    self.define_var(&p.name, slot, rt, false);
                    abi_idx += 2;
                }
                RType::Named(_) => {
                    let param = fnv
                        .get_nth_param(abi_idx)
                        .ok_or_else(|| format!("codegen: event param {} missing", p.name))?;
                    let ptr = param.into_pointer_value();
                    self.define_var(&p.name, ptr, rt, true);
                    abi_idx += 1;
                }
                other => {
                    let pty = self.basic_ty(other)?;
                    let slot = self.entry_alloca(pty, &p.name)?;
                    let param = fnv
                        .get_nth_param(abi_idx)
                        .ok_or_else(|| format!("codegen: event param {} missing", p.name))?;
                    self.builder.build_store(slot, param).map_err(|e| e.to_string())?;
                    self.define_var(&p.name, slot, rt, false);
                    abi_idx += 1;
                }
            }
        }
        self.compile_stmts(&on.body)?;
        if !self.block_terminated {
            self.arc_release_all(None)?;
            self.builder.build_return(None).map_err(|e| e.to_string())?;
            self.block_terminated = true;
        }
        Ok(())
    }

    /// Lower an emit/event dispatch expression.
    fn lower_emit(&mut self, event: &Expr, delay: Option<&Expr>) -> Result<(), String> {
        let (name, args) = match event {
            Expr::Call(callee, args) => {
                let Expr::Ident(n) = &**callee else {
                    return Err(String::from("codegen: event must be a named call"));
                };
                (n.clone(), args)
            }
            Expr::Ident(n) => (n.clone(), &Vec::new()),
            other => {
                return Err(format!(
                    "codegen: cannot emit event from {}",
                    describe_expr(other)
                ))
            }
        };
        let mut arg_vals = Vec::new();
        for a in args {
            let v = self.lower_expr(a)?;
            arg_vals.push((v.0, v.1));
        }
        if self.main_spec.is_some() {
            return self.lower_emit_async(&name, &arg_vals, delay, None);
        }
        let fnv = if let Some(f) = self.event_fns.get(&name) {
            *f
        } else {
            let mut param_tys: Vec<BasicMetadataTypeEnum<'ctx>> = Vec::new();
            for (v, rt) in &arg_vals {
                match rt {
                    RType::Named(_) | RType::Empty => {
                        param_tys.push(self.ctx.ptr_type(AddressSpace::default()).into())
                    }
                    _ => param_tys.push(v.get_type().into()),
                }
            }
            let fname = format!("aegis_event_{}", name);
            let fnv = self.module.add_function(
                &fname,
                self.ctx.void_type().fn_type(&param_tys, false),
                Some(Linkage::External),
            );
            // default no-op body; save and restore the caller's position
            let caller_block = self.cur_block;
            let caller_terminated = self.block_terminated;
            let entry = self.ctx.append_basic_block(fnv, "entry");
            self.builder.position_at_end(entry);
            self.builder.build_return(None).map_err(|e| e.to_string())?;
            self.event_fns.insert(name.clone(), fnv);
            if let Some(block) = caller_block {
                self.builder.position_at_end(block);
                self.cur_block = Some(block);
                self.block_terminated = caller_terminated;
            }
            fnv
        };
        let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
        for (v, rt) in &arg_vals {
            match rt {
                RType::Empty => continue,
                _ => call_args.push((*v).into()),
            }
        }
        self.builder
            .build_call(fnv, &call_args, "")
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Queue the event for `aegis_main` instead of calling the handler inline.
    /// Payloads are slot-encoded into the fixed 8-argument enqueue call. When
    /// `target` is set the event is a message addressed to that actor handle;
    /// otherwise it carries the sentinel -1 and dispatches globally.
    fn lower_emit_async(
        &mut self,
        name: &str,
        arg_vals: &[(BasicValueEnum<'ctx>, RType)],
        delay: Option<&Expr>,
        target: Option<IntValue<'ctx>>,
    ) -> Result<(), String> {
        let id = self.event_id(name);
        let mut payloads: Vec<RType> = Vec::new();
        for (_, rt) in arg_vals {
            if !Self::queueable(rt) {
                return Err(format!(
                    "codegen: event '{}' payload {:?} cannot be queued by aegis_main; \
                     async emit supports Int, Bool, Float and String payloads",
                    name, rt
                ));
            }
            payloads.push(rt.clone());
        }
        if payloads.len() > 8 {
            return Err(format!(
                "codegen: event '{}' has {} payload arguments; the event queue holds at most 8",
                name,
                payloads.len()
            ));
        }
        match self.event_payloads.get(name) {
            Some(existing) if *existing != payloads => {
                return Err(format!(
                    "codegen: event '{}' queued with payload {:?} but its handler declares {:?}",
                    name, payloads, existing
                ));
            }
            Some(_) => {}
            None => {
                self.event_payloads.insert(name.to_string(), payloads.clone());
            }
        }

        let i64t = self.ctx.i64_type();
        
        // L5: handle delayed events
        let target = target.unwrap_or_else(|| i64t.const_int((-1i64) as u64, true));
        if let Some(delay_expr) = delay {
            let delay_val = self.lower_expr(delay_expr)?;
            let delay_i64 = match delay_val.0 {
                BasicValueEnum::IntValue(iv) => iv,
                _ => return Err("codegen: delay must be an integer".to_string()),
            };
            
            let enqueue_delayed = self.ensure_function(
                "aegis_event_enqueue_delayed",
                vec![i64t.into(); 12],  // id, target, n, args[8], delay_ms
                None,
            )?;
            let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> =
                Vec::with_capacity(12);
            call_args.push(i64t.const_int(id, false).into());
            call_args.push(target.into());
            call_args.push(i64t.const_int(arg_vals.len() as u64, false).into());
            for (v, rt) in arg_vals {
                let slot = self.to_slot64(*v, rt)?;
                call_args.push(slot.into());
            }
            while call_args.len() < 11 {
                call_args.push(i64t.const_zero().into());
            }
            call_args.push(delay_i64.into());
            self.builder
                .build_call(enqueue_delayed, &call_args, "")
                .map_err(|e| e.to_string())?;
        } else {
            let enqueue = self.ensure_function(
                "aegis_event_enqueue",
                vec![i64t.into(); 11],  // id, target, n, args[8]
                None,
            )?;
            let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> =
                Vec::with_capacity(11);
            call_args.push(i64t.const_int(id, false).into());
            call_args.push(target.into());
            call_args.push(i64t.const_int(arg_vals.len() as u64, false).into());
            for (v, rt) in arg_vals {
                let slot = self.to_slot64(*v, rt)?;
                call_args.push(slot.into());
            }
            while call_args.len() < 11 {
                call_args.push(i64t.const_zero().into());
            }
            self.builder
                .build_call(enqueue, &call_args, "")
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    // ----- closures / higher-order list methods (L3) --------------------

    /// A closure value is a pointer to an `aegis_env` block: slot 0 holds the
    /// generated function's address, slots 1+i hold captured scalar values.
    /// The declared/inferred param types only matter inside the generated
    /// body; the ABI is always `i64 (i64 env, i64 a1, ...) -> i64`.
    fn lower_lambda(&mut self, lam: &LambdaDef, expected: Option<&[RType]>) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let i64t = self.ctx.i64_type();
        // 1. Resolve param types: annotation > expected (HOF inference) > Any.
        let mut param_tys: Vec<RType> = Vec::new();
        for (i, p) in lam.params.iter().enumerate() {
            let t = match &p.ty {
                Type::Named(n) if n == "Any" => match expected {
                    Some(ps) if i < ps.len() => ps[i].clone(),
                    _ => RType::Any,
                },
                other => self.rtype_of(other, None),
            };
            param_tys.push(t);
        }
        // 2. Captured free variables, resolved from the enclosing scope. A
        // builtin or extern fn used as a call target is a direct call, not a
        // captured slot (semantic filters the same way), so drop it here.
        let mut free = lam.free_vars();
        free.retain(|n| {
            !(crate::symbols::is_builtin_call(n) || self.extern_fn_fns.contains_key(n))
                && !n.chars().next().map(|c| c.is_uppercase()).unwrap_or(false)
                && n != "self"
        });
        let mut cap_tys: Vec<(String, RType)> = Vec::new();
        for n in &free {
            let v = self
                .lookup_var(n)
                .ok_or_else(|| format!("codegen: cannot capture unknown '{}'", n))?;
            cap_tys.push((n.clone(), v.ty.clone()));
        }
        for (n, t) in &cap_tys {
            // L8: scalars plus List/Map/String may be captured, and (I2/L3)
            // one-pointer handles and closure values. A captured container is
            // retained into the env block and released when the env is freed
            // (see aegis_env_release kinds).
            if !matches!(
                t,
                RType::Int | RType::Float | RType::Bool | RType::Any
                    | RType::Str
                    | RType::List(_)
                    | RType::Map(_, _)
                    | RType::Handle(_)
                    | RType::Func(_, _)
                    | RType::Named(_)
            ) {
                return Err(format!(
                    "codegen: closure cannot capture '{}' of type {:?} (v1: scalars + List/Map/String/handle/closure)",
                    n, t
                ));
            }
        }
        // 3. Materialize capture values in the enclosing function. Each entry
        // carries its env-slot kind (0 scalar, 1 List, 2 Map, 3 String) so the
        // runtime can ARC-release captured containers on env free.
        let mut cap_slots: Vec<(IntValue<'ctx>, i64)> = Vec::new();
        for (n, t) in &cap_tys {
            let v = self
                .lookup_var(n)
                .ok_or_else(|| format!("codegen: cannot capture unknown '{}'", n))?;
            let (sv, kind): (IntValue<'ctx>, i64) = match t {
                RType::List(_) => {
                    // A List value is {len, ptr}; the env slot holds the
                    // runtime handle, which is what aegis_list_retain/release
                    // operate on. `is_ref` (match-bound) vars already hold the
                    // handle directly.
                    let handle = if v.is_ref {
                        v.ptr
                    } else {
                        let ty = self.basic_ty(t)?;
                        let lv = self.builder.build_load(ty, v.ptr, n).map_err(|e| e.to_string())?;
                        self.container_handle(lv, t)?
                    };
                    let ret = self.container_retain_fn(t)?;
                    self.builder
                        .build_call(ret, &[handle.into()], "cap.retain")
                        .map_err(|e| e.to_string())?;
                    let sv = self
                        .builder
                        .build_ptr_to_int(handle, i64t, "cap.slot")
                        .map_err(|e| e.to_string())?;
                    (sv, 1)
                }
                RType::Map(_, _) => {
                    let val = if v.is_ref {
                        v.ptr.into()
                    } else {
                        let ty = self.basic_ty(t)?;
                        self.builder.build_load(ty, v.ptr, n).map_err(|e| e.to_string())?
                    };
                    let handle = val.into_pointer_value();
                    let ret = self.container_retain_fn(t)?;
                    self.builder
                        .build_call(ret, &[handle.into()], "cap.retain")
                        .map_err(|e| e.to_string())?;
                    let sv = self
                        .builder
                        .build_ptr_to_int(handle, i64t, "cap.slot")
                        .map_err(|e| e.to_string())?;
                    (sv, 2)
                }
                RType::Str => {
                    // S5: Str is an `aegis_str*`, heap-allocated (or a
                    // static literal global) and never freed, so a plain
                    // pointer copy is safe (no retain/release).
                    let val = if v.is_ref {
                        v.ptr.into()
                    } else {
                        let ty = self.basic_ty(t)?;
                        self.builder.build_load(ty, v.ptr, n).map_err(|e| e.to_string())?
                    };
                    (self.to_slot64(val, t)?, 3)
                }
                _ => {
                    let val = if v.is_ref {
                        v.ptr.into()
                    } else {
                        let ty = self.basic_ty(t)?;
                        let lv = self.builder.build_load(ty, v.ptr, n).map_err(|e| e.to_string())?;
                        lv
                    };
                    // A captured closure value is a pointer to a nested env;
                    // kind 4 lets env release drop that reference. A Named
                    // capture is boxed by to_slot64 (or retains an existing
                    // box), so kind 5 releases that reference.
                    let kind = if matches!(t, RType::Func(_, _)) {
                        4
                    } else if matches!(t, RType::Named(_)) {
                        5
                    } else {
                        0
                    };
                    (self.to_slot64(val, t)?, kind)
                }
            };
            cap_slots.push((sv, kind));
        }
        // 4. Generate the closure function (temporarily switches function).
        let (fnv, body_rt) = self.gen_closure_fn(lam, &param_tys, &free)?;
        // 5. Allocate the environment and stash fn ptr + captures.
        let ncaps = i64t.const_int(cap_tys.len() as u64, false);
        let alloc = self.ensure_function(
            "aegis_env_alloc",
            vec![i64t.into()],
            Some(self.ctx.ptr_type(AddressSpace::default()).into()),
        )?;
        let envp = self
            .builder
            .build_call(alloc, &[ncaps.into()], "env.alloc")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_pointer_value();
        let set = self.ensure_function(
            "aegis_env_set",
            vec![self.ctx.ptr_type(AddressSpace::default()).into(), i64t.into(), i64t.into()],
            None,
        )?;
        let fptr_i = self
            .builder
            .build_ptr_to_int(fnv.as_global_value().as_pointer_value(), i64t, "fptr")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_call(set, &[envp.into(), i64t.const_zero().into(), fptr_i.into()], "env.setfn")
            .map_err(|e| e.to_string())?;
        for (i, (sv, kind)) in cap_slots.iter().enumerate() {
            let idx = i64t.const_int((i + 1) as u64, false);
            self.builder
                .build_call(set, &[envp.into(), idx.into(), (*sv).into()], "env.set")
                .map_err(|e| e.to_string())?;
            if *kind != 0 {
                let tag = self.ensure_function(
                    "aegis_env_tag",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into(), i64t.into(), i64t.into()],
                    None,
                )?;
                self.builder
                    .build_call(tag, &[envp.into(), idx.into(), i64t.const_int(*kind as u64, false).into()], "env.tag")
                    .map_err(|e| e.to_string())?;
            }
        }
        let fty = RType::Func(param_tys, Box::new(body_rt));
        Ok((envp.into(), fty))
    }

    /// Generate the LLVM function backing a closure literal, lowering its
    /// body while the enclosing function's state is parked (snapshot).
    fn gen_closure_fn(
        &mut self,
        lam: &LambdaDef,
        param_tys: &[RType],
        free: &[String],
    ) -> Result<(FunctionValue<'ctx>, RType), String> {
        let state = self.save_fn_state();
        let i64t = self.ctx.i64_type();
        let free_tys: Vec<RType> = free
            .iter()
            .map(|n| {
                self.lookup_var(n)
                    .map(|v| v.ty.clone())
                    .unwrap_or(RType::Any)
            })
            .collect();

        self.closure_seq += 1;
        let seq = self.closure_seq;
        let name = format!("aegis.lambda.{}", seq);
        let mut sig = vec![i64t.into()];
        for _p in param_tys {
            sig.push(i64t.into());
        }
        let fn_ty = i64t.fn_type(&sig, false);
        let fnv = self.module.add_function(&name, fn_ty, Some(Linkage::External));

        self.begin_function(fnv);
        self.closure_mode = true;
        self.cur_ensures = None;

        let env_slot = fnv
            .get_nth_param(0)
            .ok_or("codegen: env param missing")?
            .into_int_value();
        let envp = self
            .builder
            .build_int_to_ptr(env_slot, self.ctx.ptr_type(AddressSpace::default()), "env")
            .map_err(|e| e.to_string())?;
        let get = self.ensure_function(
            "aegis_env_get",
            vec![self.ctx.ptr_type(AddressSpace::default()).into(), i64t.into()],
            Some(i64t.into()),
        )?;

        // Bind captured variables by un-slotting them from the environment.
        for (i, (n, t)) in free.iter().zip(free_tys.iter()).enumerate() {
            let idx = i64t.const_int((i + 1) as u64, false);
            let slotv = self
                .builder
                .build_call(get, &[envp.into(), idx.into()], "cap.get")
                .map_err(|e| e.to_string())?
                .try_as_basic_value()
                .unwrap_basic();
            // L8: a captured List's env slot holds the runtime handle; rebuild
            // the {len, ptr} wrapper so the body sees a normal List value.
            if let RType::List(elem) = t {
                let handle = self.from_slot64(slotv, t)?.into_pointer_value();
                let len_fn = self.ensure_function(
                    "aegis_list_len",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(i64t.into()),
                )?;
                let len = self
                    .builder
                    .build_call(len_fn, &[handle.into()], "cap.len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let lv = self.make_list_value(handle, len, elem)?;
                let ty = self.basic_ty(t)?;
                let slot = self.entry_alloca(ty, n)?;
                self.builder.build_store(slot, lv).map_err(|e| e.to_string())?;
                self.define_var(n, slot, t.clone(), false);
                continue;
            }
            let val = self.from_slot64(slotv, t)?;
            let val = self.value_expr(val, t)?;
            let ty = self.basic_ty(t)?;
            let slot = self.entry_alloca(ty, n)?;
            self.builder.build_store(slot, val).map_err(|e| e.to_string())?;
            self.define_var(n, slot, t.clone(), false);
        }

        // Bind parameters.
        for (i, (p, t)) in lam.params.iter().zip(param_tys.iter()).enumerate() {
            let arg = fnv
                .get_nth_param((i + 1) as u32)
                .ok_or("codegen: closure param missing")?
                .into_int_value();
            let val = self.from_slot64(arg.into(), t)?;
            let ty = self.basic_ty(t)?;
            let slot = self.entry_alloca(ty, &p.name)?;
            if matches!(t, RType::Named(_)) {
                // The slot ABI hands a struct over as a box pointer; copy the
                // aggregate out so the parameter is an ordinary struct local
                // (field access and by-value passing both expect that).
                let boxed = val.into_pointer_value();
                let v = self
                    .builder
                    .build_load(ty, boxed, "cap.ld")
                    .map_err(|e| e.to_string())?;
                self.builder.build_store(slot, v).map_err(|e| e.to_string())?;
            } else {
                self.builder.build_store(slot, val).map_err(|e| e.to_string())?;
            }
            self.define_var(&p.name, slot, t.clone(), false);
        }

        let body_rt: RType = match &lam.body {
            LambdaBody::Expr(e) => {
                let (v, rt) = self.lower_expr(e)?;
                let sv = self.to_slot64(v, &rt)?;
                let bv: BasicValueEnum<'ctx> = sv.into();
                self.builder
                    .build_return(Some(&bv))
                    .map_err(|e| e.to_string())?;
                self.block_terminated = true;
                rt
            }
            LambdaBody::Block(stmts) => {
                // Infer the closure's return type from its `return` exprs when
                // no `-> Ret` annotation is present (e.g. curried closures).
                let inferring = lam.ret_ty.is_none();
                let prev_infer = self.inferred_closure_ret.take();
                if inferring {
                    self.inferred_closure_ret = Some(RType::Any);
                }
                self.compile_stmts(stmts)?;
                if !self.block_terminated {
                    let bv: BasicValueEnum<'ctx> = i64t.const_zero().into();
                    self.builder
                        .build_return(Some(&bv))
                        .map_err(|e| e.to_string())?;
                    self.block_terminated = true;
                }
                let body_ret = match &lam.ret_ty {
                    Some(t) => self.rtype_of(t, None),
                    None => self.inferred_closure_ret.take().unwrap_or(RType::Any),
                };
                self.inferred_closure_ret = prev_infer;
                body_ret
            }
        };

        self.restore_fn_state(state);
        Ok((fnv, body_rt))
    }

    /// Call a closure value: load its fn pointer from the env, slot the
    /// arguments, and make an indirect call through the slot ABI.
    fn lower_closure_call(
        &mut self,
        cv: BasicValueEnum<'ctx>,
        crt: &RType,
        args: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let RType::Func(_, ret) = crt else {
            return Err(format!("codegen: calling non-closure value ({})", describe_rt(crt)));
        };
        let ret = (**ret).clone();
        let i64t = self.ctx.i64_type();
        let envp = cv.into_pointer_value();
        let env_i = self
            .builder
            .build_ptr_to_int(envp, i64t, "cenva")
            .map_err(|e| e.to_string())?;
        let get = self.ensure_function(
            "aegis_env_get",
            vec![self.ctx.ptr_type(AddressSpace::default()).into(), i64t.into()],
            Some(i64t.into()),
        )?;
        let fslot = self
            .builder
            .build_call(get, &[envp.into(), i64t.const_zero().into()], "cfn")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> = vec![env_i.into()];
        let mut arg_temps: Vec<(BasicValueEnum<'ctx>, RType)> = Vec::new();
        for a in args {
            let (v, rt) = self.lower_expr(a)?;
            let fresh_container = Self::container_ty(&rt) && self.expr_fresh_container(a);
            let s = if fresh_container {
                // Value is already owned + fresh: marshal without an extra
                // retain; release caller's reference after the call.
                self.container_to_slot64_noretain(v, &rt)?
            } else {
                self.to_slot64(v, &rt)?
            };
            call_args.push(s.into());
            if fresh_container {
                arg_temps.push((v, rt.clone()));
            }
        }
        let sig = vec![i64t.into(); call_args.len()];
        let fn_ty = i64t.fn_type(&sig, false);
        let fptr = self
            .builder
            .build_int_to_ptr(fslot, self.ctx.ptr_type(AddressSpace::default()), "cfnp")
            .map_err(|e| e.to_string())?;
        let r = self
            .builder
            .build_indirect_call(fn_ty, fptr, &call_args, "closure.call")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic();
        for (v, rt) in arg_temps {
            self.emit_release_temp(v, &rt)?;
        }
        let out = self.from_slot64(r, &ret)?;
        // A struct returns through the slot ABI as a box pointer. Load it here,
        // before anything can reuse the callee's frame, so callers see a struct
        // value (matching what a direct method call returns).
        let out = match (&ret, out) {
            (RType::Named(_), BasicValueEnum::PointerValue(p)) => {
                let sty = self.basic_ty(&ret)?;
                self.builder
                    .build_load(sty, p, "cbox")
                    .map_err(|e| e.to_string())?
            }
            (_, v) => v,
        };
        Ok((out, ret))
    }

    /// I5: lower a closure literal bound to a C-callback parameter. The
    /// closure's env block is registered against its generated C-ABI thunk
    /// (`aegis.cb.N`), and the thunk's address is what C receives and calls.
    fn lower_cb_arg(
        &mut self,
        name: &str,
        idx: usize,
        arg: &Expr,
        cb_params: &[RType],
        cb_ret: &RType,
    ) -> Result<PointerValue<'ctx>, String> {
        let Expr::Lambda(lam) = arg else {
            return Err(format!(
                "codegen: '{}' callback param {} needs a closure literal",
                name, idx
            ));
        };
        let ptr_ty = self.ctx.ptr_type(AddressSpace::default());
        let (cval, crt) = self.lower_lambda(lam, Some(cb_params))?;
        if !matches!(&crt, RType::Func(_, _)) {
            return Err("codegen: callback literal did not resolve to a closure".to_string());
        }
        let envp = cval.into_pointer_value();
        let thunk = self.gen_cb_thunk(cb_params, cb_ret)?;
        let reg_set = self.ensure_function(
            "aegis_registry_set",
            vec![ptr_ty.into(), ptr_ty.into()],
            None,
        )?;
        self.builder
            .build_call(
                reg_set,
                &[
                    thunk.as_global_value().as_pointer_value().into(),
                    envp.into(),
                ],
                "cb.reg",
            )
            .map_err(|e| e.to_string())?;
        Ok(thunk.as_global_value().as_pointer_value())
    }

    /// Generate the C-ABI trampoline for a callback. Its LLVM type is
    /// `cb_ret(cb_params...)`; the body recovers the registered env block,
    /// converts the C arguments into i64 slots, calls the slot-ABI closure
    /// function (loaded from env slot 0), and marshals the slot result back
    /// to the C return type.
    fn gen_cb_thunk(
        &mut self,
        cb_params: &[RType],
        cb_ret: &RType,
    ) -> Result<FunctionValue<'ctx>, String> {
        let state = self.save_fn_state();
        let i64t = self.ctx.i64_type();
        let ptr_ty = self.ctx.ptr_type(AddressSpace::default());

        self.closure_seq += 1;
        let name = format!("aegis.cb.{}", self.closure_seq);
        let mut sig: Vec<BasicMetadataTypeEnum<'ctx>> = Vec::new();
        for p in cb_params {
            sig.push(self.basic_ty(p)?.into());
        }
        let ret_ty: BasicTypeEnum = match cb_ret {
            RType::Empty => self.unit_ty.into(),
            other => self.basic_ty(other)?,
        };
        let fn_ty = ret_ty.fn_type(&sig, false);
        let fnv = self.module.add_function(&name, fn_ty, Some(Linkage::External));
        self.begin_function(fnv);
        self.closure_mode = true;
        self.cur_ensures = None;

        let reg_get = self.ensure_function(
            "aegis_registry_get",
            vec![ptr_ty.into()],
            Some(ptr_ty.into()),
        )?;
        let envp = self
            .builder
            .build_call(
                reg_get,
                &[fnv.as_global_value().as_pointer_value().into()],
                "cb.env",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_pointer_value();

        let get = self.ensure_function(
            "aegis_env_get",
            vec![ptr_ty.into(), i64t.into()],
            Some(i64t.into()),
        )?;
        let fslot = self
            .builder
            .build_call(get, &[envp.into(), i64t.const_zero().into()], "cb.fn")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();

        let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
        let env_i = self
            .builder
            .build_ptr_to_int(envp, i64t, "cb.envi")
            .map_err(|e| e.to_string())?;
        call_args.push(env_i.into());
        for (j, t) in cb_params.iter().enumerate() {
            let carg = fnv
                .get_nth_param(j as u32)
                .ok_or("codegen: callback param missing")?;
            let slot = self.cb_arg_to_slot(carg, t)?;
            call_args.push(slot.into());
        }
        let slot_sig = vec![i64t.into(); call_args.len()];
        let slot_ty = i64t.fn_type(&slot_sig, false);
        let fptr = self
            .builder
            .build_int_to_ptr(fslot, ptr_ty, "cb.fnp")
            .map_err(|e| e.to_string())?;
        let call = self
            .builder
            .build_indirect_call(slot_ty, fptr, &call_args, "cb.call")
            .map_err(|e| e.to_string())?;

        match cb_ret {
            RType::Empty => {
                self.builder.build_return(None).map_err(|e| e.to_string())?;
            }
            other => {
                let slotv = call.try_as_basic_value().unwrap_basic();
                let rv = self.cb_slot_to_ret(slotv, other)?;
                self.builder
                    .build_return(Some(&rv))
                    .map_err(|e| e.to_string())?;
            }
        }
        self.block_terminated = true;
        self.restore_fn_state(state);
        Ok(fnv)
    }

/// Convert a C-ABI callback argument to its i64 slot encoding.
    fn cb_arg_to_slot(
        &mut self,
        carg: BasicValueEnum<'ctx>,
        t: &RType,
    ) -> Result<IntValue<'ctx>, String> {
        let i64t = self.ctx.i64_type();
        let ptr_ty = self.ctx.ptr_type(AddressSpace::default());
        Ok(match t {
            RType::Int | RType::U64 => carg.into_int_value(),
            RType::I8 | RType::I16 | RType::I32 => self
                .builder
                .build_int_s_extend(carg.into_int_value(), i64t, "cb.sext")
                .map_err(|e| e.to_string())?,
            RType::U8 | RType::U16 | RType::U32 => self
                .builder
                .build_int_z_extend(carg.into_int_value(), i64t, "cb.zext")
                .map_err(|e| e.to_string())?,
            RType::Bool => self
                .builder
                .build_int_z_extend(carg.into_int_value(), i64t, "cb.bool")
                .map_err(|e| e.to_string())?,
            RType::F32 => {
                let f64 = self
                    .builder
                    .build_float_ext(carg.into_float_value(), self.ctx.f64_type(), "cb.fpext")
                    .map_err(|e| e.to_string())?;
                self.builder
                    .build_bit_cast(f64, i64t, "cb.bits")
                    .map_err(|e| e.to_string())?
                    .into_int_value()
            }
            RType::Float => self
                .builder
                .build_bit_cast(carg.into_float_value(), i64t, "cb.bits")
                .map_err(|e| e.to_string())?
                .into_int_value(),
            RType::Str => {
                // Snapshot the transient C string into an owned Str so the
                // closure may keep it after the callback returns.
                let from_cstr = self.ensure_function(
                    "aegis_str_from_cstr",
                    vec![ptr_ty.clone().into()],
                    Some(ptr_ty.clone().into()),
                )?;
                let owned = self
                    .builder
                    .build_call(from_cstr, &[carg.into()], "cb.str")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                self.builder
                    .build_ptr_to_int(owned, i64t, "cb.strslot")
                    .map_err(|e| e.to_string())?
            }
            other => {
                return Err(format!(
                    "codegen: unsupported C callback parameter type {:?}",
                    other
                ))
            }
        })
    }

    /// Convert the closure's i64 slot result to the C-ABI return type.
    fn cb_slot_to_ret(
        &mut self,
        slotv: BasicValueEnum<'ctx>,
        t: &RType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        Ok(match t {
            RType::Int | RType::U64 => slotv.into_int_value().into(),
            RType::I8 | RType::U8 | RType::I16 | RType::U16 | RType::I32 | RType::U32 => {
                let target = self.basic_ty(t)?.into_int_type();
                let tr = self
                    .builder
                    .build_int_truncate(slotv.into_int_value(), target, "cb.trunc")
                    .map_err(|e| e.to_string())?;
                tr.into()
            }
            RType::Bool => {
                let b = self
                    .builder
                    .build_int_truncate(slotv.into_int_value(), self.ctx.bool_type(), "cb.bool")
                    .map_err(|e| e.to_string())?;
                b.into()
            }
            RType::F32 => {
                let f64 = self
                    .builder
                    .build_bit_cast(slotv.into_int_value(), self.ctx.f64_type(), "cb.f")
                    .map_err(|e| e.to_string())?;
                self.builder
                    .build_float_trunc(f64.into_float_value(), self.ctx.f32_type(), "cb.fptrunc")
                    .map_err(|e| e.to_string())?
                    .into()
            }
            RType::Float => self
                .builder
                .build_bit_cast(slotv.into_int_value(), self.ctx.f64_type(), "cb.f")
                .map_err(|e| e.to_string())?
                .into(),
            RType::Str => {
                // S5: the slot holds an `aegis_str*`; hand C the borrowed
                // NUL-terminated buffer (strings are never freed, so the
                // pointer stays valid for the callee to retain).
                let sp = self
                    .builder
                    .build_int_to_ptr(
                        slotv.into_int_value(),
                        self.ctx.ptr_type(AddressSpace::default()),
                        "cb.str",
                    )
                    .map_err(|e| e.to_string())?;
                let f = self.ensure_function(
                    "aegis_str_data",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                self.builder
                    .build_call(f, &[sp.into()], "cb.cstr")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
            }
            other => {
                return Err(format!(
                    "codegen: unsupported C callback return type {:?}",
                    other
                ))
            }
        })
    }

    /// Lower a closure operand to its (env, fn ptr, Func type). Lambda
    /// literals get their untyped params inferred from `expected`.
    fn lower_closure_operand(
        &mut self,
        arg: &Expr,
        expected: &[RType],
    ) -> Result<(IntValue<'ctx>, PointerValue<'ctx>, RType), String> {
        let (cv, crt) = if let Expr::Lambda(lam) = arg {
            self.lower_lambda(lam, Some(expected))?
        } else {
            self.lower_expr(arg)?
        };
        let i64t = self.ctx.i64_type();
        match &crt {
            RType::Func(_, _) => {
                let v2 = self.lookup_env_of(cv, &crt)?;
                let envp = v2.0;
                // The HOF runtime uses the closure only for the duration of
                // the call and does not retain it; a fresh operand's env is
                // adopted by the enclosing block.
                if self.expr_fresh_container(arg) {
                    self.adopt_temp(envp.into(), &crt)?;
                }
                let env_i = self
                    .builder
                    .build_ptr_to_int(envp, i64t, "cenv")
                    .map_err(|e| e.to_string())?;
                let get = self.ensure_function(
                    "aegis_env_get",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into(), i64t.into()],
                    Some(i64t.into()),
                )?;
                let fslot = self
                    .builder
                    .build_call(get, &[envp.into(), i64t.const_zero().into()], "cf")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let fptr = self
                    .builder
                    .build_int_to_ptr(fslot, self.ctx.ptr_type(AddressSpace::default()), "cfp")
                    .map_err(|e| e.to_string())?;
                Ok((env_i, fptr, crt))
            }
            other => Err(format!(
                "codegen: expected a closure argument, got {}",
                describe_rt(other)
            )),
        }
    }

    fn lookup_env_of(
        &mut self,
        cv: BasicValueEnum<'ctx>,
        crt: &RType,
    ) -> Result<(PointerValue<'ctx>, RType), String> {
        let _ = crt;
        Ok((cv.into_pointer_value(), RType::Any))
    }

    /// Load the runtime list handle out of a List-valued slot.
    fn list_handle(&mut self, base_ptr: PointerValue<'ctx>) -> Result<PointerValue<'ctx>, String> {
        let lt = self.basic_ty(&RType::List(Box::new(RType::Any)))?;
        let lv = self.builder.build_load(lt, base_ptr, "l").map_err(|e| e.to_string())?;
        self.builder
            .build_extract_value(lv.into_struct_value(), 1, "l.rt")
            .map_err(|e| e.to_string())
            .map(|b| b.into_pointer_value())
    }

    /// Build a List-typed value out of (len, runtime handle).
    fn make_list_value(
        &mut self,
        handle: PointerValue<'ctx>,
        len: IntValue<'ctx>,
        out_rt: &RType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let list_rt = RType::List(Box::new(out_rt.clone()));
        let wrapper = self.basic_ty(&list_rt)?;
        let mut agg = wrapper.const_zero().into_struct_value();
        agg = self.insert_struct(agg, len.into(), 0)?.into_struct_value();
        agg = self.insert_struct(agg, handle.into(), 1)?.into_struct_value();
        Ok(agg.into())
    }

    fn lower_hof_map(
        &mut self,
        base_ptr: PointerValue<'ctx>,
        elem: RType,
        args: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let handle = self.list_handle(base_ptr)?;
        let farg = args
            .first()
            .ok_or_else(|| String::from("codegen: map needs a closure"))?;
        let (env_i, fptr, crt) = self.lower_closure_operand(farg, &[elem.clone()])?;
        let out_rt = match &crt {
            RType::Func(_, r) => (**r).clone(),
            _ => RType::Any,
        };
        let i64t = self.ctx.i64_type();
        let f = self.ensure_function(
            "aegis_list_map",
            vec![
                self.ctx.ptr_type(AddressSpace::default()).into(),
                i64t.into(),
                self.ctx.ptr_type(AddressSpace::default()).into(),
            ],
            Some(self.ctx.ptr_type(AddressSpace::default()).into()),
        )?;
        let out = self
            .builder
            .build_call(f, &[handle.into(), env_i.into(), fptr.into()], "map")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_pointer_value();
        let set_kind = self.ensure_function(
            "aegis_list_set_kind",
            vec![self.ctx.ptr_type(AddressSpace::default()).into(), i64t.into()],
            None,
        )?;
        let ok_kind = i64t.const_int(Self::slot_kind(&out_rt) as u64, false);
        self.builder
            .build_call(set_kind, &[out.into(), ok_kind.into()], "map.kind")
            .map_err(|e| e.to_string())?;
        let lenf = self.ensure_function(
            "aegis_list_len",
            vec![self.ctx.ptr_type(AddressSpace::default()).into()],
            Some(i64t.into()),
        )?;
        let len = self
            .builder
            .build_call(lenf, &[out.into()], "map.len")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        let val = self.make_list_value(out, len, &out_rt)?;
        Ok((val, RType::List(Box::new(out_rt))))
    }

    fn lower_hof_filter(
        &mut self,
        base_ptr: PointerValue<'ctx>,
        elem: RType,
        args: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let handle = self.list_handle(base_ptr)?;
        let farg = args
            .first()
            .ok_or_else(|| String::from("codegen: filter needs a closure"))?;
        let (env_i, fptr, crt) = self.lower_closure_operand(farg, &[elem.clone()])?;
        if let RType::Func(_, r) = &crt {
            if !matches!(&**r, RType::Bool | RType::Any) {
                return Err(format!(
                    "codegen: filter predicate must return Bool, got {}",
                    describe_rt(r)
                ));
            }
        }
        let i64t = self.ctx.i64_type();
        let f = self.ensure_function(
            "aegis_list_filter",
            vec![
                self.ctx.ptr_type(AddressSpace::default()).into(),
                i64t.into(),
                self.ctx.ptr_type(AddressSpace::default()).into(),
            ],
            Some(self.ctx.ptr_type(AddressSpace::default()).into()),
        )?;
        let out = self
            .builder
            .build_call(f, &[handle.into(), env_i.into(), fptr.into()], "filter")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_pointer_value();
        let lenf = self.ensure_function(
            "aegis_list_len",
            vec![self.ctx.ptr_type(AddressSpace::default()).into()],
            Some(i64t.into()),
        )?;
        let len = self
            .builder
            .build_call(lenf, &[out.into()], "f.len")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        let val = self.make_list_value(out, len, &elem)?;
        Ok((val, RType::List(Box::new(elem))))
    }

    fn lower_hof_fold(
        &mut self,
        base_ptr: PointerValue<'ctx>,
        elem: RType,
        args: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let handle = self.list_handle(base_ptr)?;
        let init = args
            .first()
            .ok_or_else(|| String::from("codegen: fold needs an accumulator"))?;
        let farg = args
            .get(1)
            .ok_or_else(|| String::from("codegen: fold needs a closure"))?;
        let (iv, irt) = self.lower_expr(init)?;
        let islot = self.to_slot64(iv, &irt)?;
        let (env_i, fptr, _crt) = self.lower_closure_operand(farg, &[irt.clone(), elem])?;
        let i64t = self.ctx.i64_type();
        let f = self.ensure_function(
            "aegis_list_fold",
            vec![
                self.ctx.ptr_type(AddressSpace::default()).into(),
                i64t.into(),
                i64t.into(),
                self.ctx.ptr_type(AddressSpace::default()).into(),
            ],
            Some(i64t.into()),
        )?;
        let r = self
            .builder
            .build_call(f, &[handle.into(), islot.into(), env_i.into(), fptr.into()], "fold")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic();
        let out = self.from_slot64(r, &irt)?;
        Ok((out, irt))
    }

    fn lower_hof_sort(
        &mut self,
        base_ptr: PointerValue<'ctx>,
        elem: RType,
        args: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let handle = self.list_handle(base_ptr)?;
        let farg = args
            .first()
            .ok_or_else(|| String::from("codegen: sort needs a closure"))?;
        let (env_i, fptr, _crt) = self.lower_closure_operand(farg, &[elem.clone(), elem.clone()])?;
        let i64t = self.ctx.i64_type();
        let f = self.ensure_function(
            "aegis_list_sort_copy",
            vec![
                self.ctx.ptr_type(AddressSpace::default()).into(),
                i64t.into(),
                self.ctx.ptr_type(AddressSpace::default()).into(),
            ],
            Some(self.ctx.ptr_type(AddressSpace::default()).into()),
        )?;
        let out = self
            .builder
            .build_call(f, &[handle.into(), env_i.into(), fptr.into()], "sort")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_pointer_value();
        let lenf = self.ensure_function(
            "aegis_list_len",
            vec![self.ctx.ptr_type(AddressSpace::default()).into()],
            Some(i64t.into()),
        )?;
        let len = self
            .builder
            .build_call(lenf, &[out.into()], "s.len")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        let val = self.make_list_value(out, len, &elem)?;
        Ok((val, RType::List(Box::new(elem))))
    }

    // ----- lvalues / rvalues ----------------------------------------------

    fn lower_lvalue(&mut self, expr: &Expr) -> Result<(PointerValue<'ctx>, RType), String> {
        match expr {
            Expr::Ident(name) => {
                if let Some(var) = self.lookup_var(name) {
                    return Ok((var.ptr, var.ty.clone()));
                }
                if let Some((ptr, ty)) = self.globals.get(name).cloned() {
                    return Ok((ptr, ty));
                }
                Err(format!("codegen: unknown variable '{}'", name))
            }
            Expr::Field(base, field) => {
                let (bptr, bty) = self.lower_lvalue(base)?;
                let RType::Named(sname) = bty else {
                    return Err(format!(
                        "codegen: cannot access field '{}' on non-struct value",
                        field
                    ));
                };
                if field == "state" {
                    let Some(Some(gate)) = self.gates.get(&sname).cloned() else {
                        return Err(format!(
                            "codegen: '{}' has no state machine (no @ State gate)",
                            sname
                        ));
                    };
                    let state = gate.split("::").next().unwrap_or("").to_string();
                    if !self.states.contains_key(&state) {
                        return Err(format!("codegen: unknown state '{}'", state));
                    }
                    let layout = self.layouts.get(&sname).unwrap();
                    let state_idx = layout
                        .state_idx
                        .ok_or_else(|| format!("codegen: '{}' has no state field", sname))?;
                    let fptr = self
                        .builder
                        .build_struct_gep(layout.ty, bptr, state_idx, "state")
                        .map_err(|e| e.to_string())?;
                    return Ok((fptr, RType::Named(state)));
                }
                let idx = self.field_index(&sname, field)?;
                let sty = self.struct_ty(&sname)?;
                let fptr = self
                    .builder
                    .build_struct_gep(sty, bptr, idx, field)
                    .map_err(|e| e.to_string())?;
                let layout = self.layouts.get(&sname).unwrap();
                let fty = layout.fields[idx as usize].ty.clone();
                Ok((fptr, fty))
            }
            other => Err(format!(
                "codegen: '{}' is not an assignable target",
                describe_expr(other)
            )),
        }
    }

    /// R-5.3: lower an expression, promoting it first when the region checker
    /// recorded an escaping call argument. The promoted copy is fresh, so a
    /// container is adopted by the enclosing block (the callee retains its
    /// own reference if it stores it).
    fn lower_expr(&mut self, expr: &Expr) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let (v, rt) = self.lower_expr_inner(expr)?;
        if self.analyzer.region_arg_promotions.contains(&expr.addr()) {
            let promoted = self.promote_value(v, &rt)?;
            self.promoted_args.insert(expr.addr());
            if Self::container_ty(&rt) {
                self.adopt_temp(promoted, &rt)?;
            }
            return Ok((promoted, rt));
        }
        Ok((v, rt))
    }

    fn lower_expr_inner(&mut self, expr: &Expr) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        match expr {
            Expr::Int(i) => Ok((self.ctx.i64_type().const_int(*i as u64, false).into(), RType::Int)),
            Expr::Float(f) => Ok((self.ctx.f64_type().const_float(*f).into(), RType::Float)),
            Expr::Bool(b) => {
                Ok((self.ctx.bool_type().const_int(*b as u64, false).into(), RType::Bool))
            }
            Expr::Str(s) => {
                let p = self.string_ptr(s);
                Ok((p.into(), RType::Str))
            }
            // I2: the null opaque pointer.
            Expr::Null => {
                let p = self.ctx.ptr_type(AddressSpace::default()).const_null();
                Ok((p.into(), RType::Handle(NULL_TAG.to_string())))
            }
            // I3: handled by lower_extern_call (alloca + store + bind).
            Expr::Out(n) => Err(format!(
                "codegen: 'out {}' must be a direct argument of an extern call",
                n
            )),
            Expr::Interp(parts) => {
                let mut cur: Option<BasicValueEnum<'ctx>> = None;
                for part in parts {
                    let piece = match part {
                        InterpPart::Lit(s) => self.string_ptr(s).into(),
                        InterpPart::Expr(hole, spec) => {
                            let (v, rt) = self.lower_expr(hole)?;
                            if !matches!(
                                rt,
                                RType::Int | RType::Float | RType::Bool | RType::Str
                            ) {
                                return Err(format!(
                                    "codegen: interpolated value of type {:?} is not str()-able",
                                    rt
                                ));
                            }
                            match spec {
                                Some(spec) => self.lower_formatted_hole(v, &rt, spec)?,
                                None => self.to_str_value(v, &rt)?,
                            }
                        }
                    };
                    cur = Some(match cur {
                        None => piece,
                        Some(prev) => {
                            let ptr = self.ctx.ptr_type(AddressSpace::default());
                            let f = self.ensure_function(
                                "aegis_str_cat",
                                vec![ptr.into(), ptr.into()],
                                Some(ptr.into()),
                            )?;
                            self.builder
                                .build_call(f, &[prev.into(), piece.into()], "cat")
                                .map_err(|e| e.to_string())?
                                .try_as_basic_value()
                                .unwrap_basic()
                        }
                    });
                }
                let p = cur.ok_or_else(|| String::from("codegen: empty interpolation"))?;
                Ok((p, RType::Str))
            }
            Expr::Ident(name) => {
                if name.contains("::") {
                    // L7: `Shape::Empty` â€” a unit enum variant as a value.
                    if let Some((enum_name, variant)) = name.split_once("::") {
                        if self.enums.contains_key(enum_name) {
                            let disc = self.enum_disc(enum_name, variant)?;
                            return self.build_enum_value(enum_name, variant, disc, &[]);
                        }
                    }
                    let disc = self.lower_state_ref(name)?;
                    let state = name.split("::").next().unwrap_or("").to_string();
                    return Ok((
                        self.ctx.i64_type().const_int(disc as u64, false).into(),
                        RType::Named(state),
                    ));
                }
                if self.lookup_var(name).is_none() {
                    if let Some(lit) = self.consts.get(name).cloned() {
                        return self.lower_expr(&lit);
                    }
                    if let Some((ptr, ty)) = self.globals.get(name).cloned() {
                        let bt = self.basic_ty(&ty)?;
                        let v = self.builder.build_load(bt, ptr, name).map_err(|e| e.to_string())?;
                        return Ok((v, ty));
                    }
                }
                let var = self
                    .lookup_var(name)
                    .ok_or_else(|| format!("codegen: unknown variable '{}'", name))?;
                if var.is_ref {
                    Ok((var.ptr.into(), var.ty.clone()))
                } else {
                    let ty = self.basic_ty(&var.ty)?;
                    let v = self.builder.build_load(ty, var.ptr, name).map_err(|e| e.to_string())?;
                    Ok((v, var.ty.clone()))
                }
            }
            Expr::Old(inner) => {
                let addr = &**inner as *const Expr as usize;
                let (slot, rty) = self
                    .old_slots
                    .get(&addr)
                    .cloned()
                    .ok_or_else(|| {
                        String::from("codegen: old() outside a contract")
                    })?;
                let ty = self.basic_ty(&rty)?;
                let v = self.builder.build_load(ty, slot, "old").map_err(|e| e.to_string())?;
                Ok((v, rty))
            }
            Expr::Ok(inner) => {
                let payload = match inner {
                    Some(e) => self.lower_expr(e)?,
                    None => (self.ctx.i64_type().const_zero().into(), RType::Empty),
                };
                let slot = self.to_slot64(payload.0, &payload.1)?;
                let wrapper = self
                    .ctx
                    .struct_type(&[self.ctx.bool_type().into(), self.ctx.i64_type().into()], false);
                let mut agg = wrapper.const_zero();
                agg = self.insert_struct(agg, self.ctx.bool_type().const_int(1, false).into(), 0)?.into_struct_value();
                agg = self.insert_struct(agg, slot.into(), 1)?.into_struct_value();
                let agg: BasicValueEnum<'ctx> = agg.into();
                Ok((agg, RType::Result(Box::new(payload.1), Box::new(RType::Error))))
            }
            Expr::Err(inner) => {
                let payload = match inner {
                    Some(e) => self.lower_expr(e)?,
                    None => (self.ctx.i64_type().const_zero().into(), RType::Empty),
                };
                let slot = self.to_slot64(payload.0, &payload.1)?;
                let wrapper = self
                    .ctx
                    .struct_type(&[self.ctx.bool_type().into(), self.ctx.i64_type().into()], false);
                let mut agg = wrapper.const_zero();
                agg = self.insert_struct(agg, self.ctx.bool_type().const_int(0, false).into(), 0)?.into_struct_value();
                agg = self.insert_struct(agg, slot.into(), 1)?.into_struct_value();
                let agg: BasicValueEnum<'ctx> = agg.into();
                Ok((agg, RType::Result(Box::new(RType::Empty), Box::new(payload.1))))
            }
            Expr::Some(inner) => {
                let payload = match inner {
                    Some(e) => self.lower_expr(e)?,
                    None => (self.ctx.i64_type().const_zero().into(), RType::Empty),
                };
                let slot = self.to_slot64(payload.0, &payload.1)?;
                let wrapper = self
                    .ctx
                    .struct_type(&[self.ctx.bool_type().into(), self.ctx.i64_type().into()], false);
                let mut agg = wrapper.const_zero();
                agg = self.insert_struct(agg, self.ctx.bool_type().const_int(1, false).into(), 0)?.into_struct_value();
                agg = self.insert_struct(agg, slot.into(), 1)?.into_struct_value();
                let agg: BasicValueEnum<'ctx> = agg.into();
                Ok((agg, RType::Option(Box::new(payload.1))))
            }
            Expr::None => {
                let wrapper = self
                    .ctx
                    .struct_type(&[self.ctx.bool_type().into(), self.ctx.i64_type().into()], false);
                let mut agg = wrapper.const_zero();
                agg = self.insert_struct(agg, self.ctx.bool_type().const_int(0, false).into(), 0)?.into_struct_value();
                let agg: BasicValueEnum<'ctx> = agg.into();
                Ok((agg, RType::Option(Box::new(RType::Any))))
            }
            Expr::StructInit(name, fields) => self.lower_struct_init(name, fields),
            Expr::Spawn(inner) => self.lower_spawn(inner),
            Expr::Lambda(lam) => self.lower_lambda(lam, None),
            Expr::Match(me) => self.compile_match_expr(me, false),
            Expr::Block(b) => self.compile_block_expr(b, false),
            Expr::If(i) => self.compile_if_expr(i, false),
            Expr::Region(r) => self.compile_region_expr(r),
            Expr::Field(base, field) => {
                // Field access on a container element: m[k].field or xs[i].field.
                // The element is stored (boxed for structs) in a slot; convert
                // it to a pointer and treat it like a struct lvalue.
                if let Expr::Index(idx_base, idx) = base.as_ref() {
                    let (bv, bty) = self.lower_expr(idx_base)?;
                    let elem_rt = match &bty {
                        RType::List(e) => (**e).clone(),
                        RType::Map(_, v) => (**v).clone(),
                        _ => {
                            return Err(format!(
                                "codegen: cannot index '{}' (not a List or Map)",
                                describe_expr(idx_base)
                            ))
                        }
                    };
                    let RType::Named(sname) = &elem_rt else {
                        return Err(format!(
                            "codegen: field access on non-struct element {:?}",
                            elem_rt
                        ));
                    };
                    let runtime_ptr = self.container_handle(bv, &bty)?;
                    let (iv, irt) = self.lower_expr(idx)?;
                    let iv = if irt != RType::Int {
                        // coerce sized ints to Int
                        if matches!(irt, RType::I8 | RType::I16 | RType::I32 | RType::U8 | RType::U16 | RType::U32 | RType::U64) {
                            self.coerce_numeric(iv, &irt, &RType::Int)?
                        } else {
                            return Err(String::from("codegen: index must be an Int"));
                        }
                    } else {
                        iv
                    };
                    let raw = if matches!(bty, RType::List(_)) {
                        let f = self.ensure_function(
                            "aegis_list_get",
                            vec![self.ctx.ptr_type(AddressSpace::default()).into(), iv.get_type().into()],
                            Some(self.ctx.i64_type().into()),
                        )?;
                        self.builder
                            .build_call(f, &[runtime_ptr.into(), iv.into()], "idx.get")
                            .map_err(|e| e.to_string())?
                            .try_as_basic_value()
                            .unwrap_basic()
                    } else {
                        let (kind, a, b, _) = self.map_key_slot(idx)?;
                        let f = self.ensure_function(
                            "aegis_map_get",
                            vec![
                                self.ctx.ptr_type(AddressSpace::default()).into(),
                                kind.get_type().into(),
                                a.get_type().into(),
                                b.get_type().into(),
                            ],
                            Some(self.ctx.i64_type().into()),
                        )?;
                        self.builder
                            .build_call(f, &[runtime_ptr.into(), kind.into(), a.into(), b.into()], "idx.get")
                            .map_err(|e| e.to_string())?
                            .try_as_basic_value()
                            .unwrap_basic()
                    };
                    let ptr = self.from_slot64(raw, &elem_rt)?.into_pointer_value();
                    let idx = self.field_index(sname, field)?;
                    let sty = self.struct_ty(sname)?;
                    let fptr = self
                        .builder
                        .build_struct_gep(sty, ptr, idx, field)
                        .map_err(|e| e.to_string())?;
                    let layout = self.layouts.get(sname).unwrap();
                    let fty = layout.fields[idx as usize].ty.clone();
                    let v = self.builder.build_load(self.basic_ty(&fty)?, fptr, field).map_err(|e| e.to_string())?;
                    return Ok((v, fty));
                }
                // Any other base is an lvalue (ident or field chain) - except
                // value expressions like a call result or a block, which are
                // parked in a temp slot and read through it.
                if !matches!(base.as_ref(), Expr::Ident(_) | Expr::Field(_, _)) {
                    let (bv, bty) = self.lower_expr(base)?;
                    let sname = match &bty {
                        RType::Named(n) => n.clone(),
                        _ => {
                            return Err(format!(
                                "codegen: cannot access field '{}' on non-struct value",
                                field
                            ))
                        }
                    };
                    let slot = match bv {
                        BasicValueEnum::PointerValue(p) => p,
                        other => {
                            let slot = self.entry_alloca(other.get_type(), "fld.tmp")?;
                            self.builder
                                .build_store(slot, other)
                                .map_err(|e| e.to_string())?;
                            slot
                        }
                    };
                    let idx = self.field_index(&sname, field)?;
                    let sty = self.struct_ty(&sname)?;
                    let fptr = self
                        .builder
                        .build_struct_gep(sty, slot, idx, field)
                        .map_err(|e| e.to_string())?;
                    let layout = self.layouts.get(&sname).unwrap();
                    let fty = layout.fields[idx as usize].ty.clone();
                    let v = self
                        .builder
                        .build_load(self.basic_ty(&fty)?, fptr, field)
                        .map_err(|e| e.to_string())?;
                    return Ok((v, fty));
                }
                let (ptr, ty) = self.lower_lvalue(expr)?;
                let v = self.builder.build_load(self.basic_ty(&ty)?, ptr, field).map_err(|e| e.to_string())?;
                Ok((v, ty))
            }
            Expr::Call(callee, args) => {
                // L7: `Shape::Circle(2.5)` â€” enum variant construction.
                if let Expr::Ident(n) = &**callee {
                    if let Some((enum_name, variant)) = n.split_once("::") {
                        if self.enums.contains_key(enum_name) {
                            let disc = self.enum_disc(enum_name, variant)?;
                            return self.build_enum_value(enum_name, variant, disc, args);
                        }
                    }
                }
                if let Expr::Ident(n) = &**callee {
                    if n == "send" {
                        let sent = self.lower_send(args)?;
                        return Ok((sent, RType::Bool));
                    }
                    if n == "actor_id" {
                        if args.len() != 1 {
                            return Err(format!("codegen: actor_id takes one argument, got {}", args.len()));
                        }
                        let (v, _rt) = self.lower_expr(&args[0])?;
                        // Actor handles are already i64 routing ids; no bitcast.
                        return Ok((v, RType::Int));
                    }
                    if n == "thread_spawn" {
                        return self.lower_thread_spawn(args);
                    }
                    if n == "io_watch" {
                        return self.lower_io_watch(args);
                    }
                    if n == "io_unwatch" {
                        return self.lower_io_unwatch(args);
                    }
                    if matches!(
                        n.as_str(),
                        "print" | "println" | "str" | "argc" | "arg" | "read_file"
                            | "write_file" | "file_exists" | "read_line" | "list_dir"
                            | "now_ms" | "rand_seed" | "rand_int" | "rand_float" | "hash"
                            | "str_from_chars" | "str_to_int" | "secure_rand"
                            | "sleep" | "ord" | "chr" | "sha256" | "hmac_sha256"
                            | "aes_encrypt" | "aes_decrypt" | "regex_match"
                    ) {
                        return self.lower_io_builtin(n, args);
                    }
                    if let Some(v) = self.lookup_var(n) {
                        if matches!(v.ty, RType::Func(_, _)) {
                            let (cv, crt) = self.lower_expr(callee)?;
                            return self.lower_closure_call(cv, &crt, args);
                        }
                    }
                    // Check if it's an extern function
                    if let Some(fnv) = self.extern_fn_fns.get(n) {
                        return self.lower_extern_call(*fnv, n, args);
                    }
                }
                if matches!(&**callee, Expr::Lambda(_)) {
                    let (cv, crt) = self.lower_expr(callee)?;
                    return self.lower_closure_call(cv, &crt, args);
                }
                // L8: a call's callee may be any Func-typed expression (e.g. a
                // curried call result: `add(5)(3)`), not just an Ident.
                let (cv, crt) = self.lower_expr(callee)?;
                if matches!(crt, RType::Func(_, _)) {
                    return self.lower_closure_call(cv, &crt, args);
                }
                let Expr::Ident(n) = &**callee else {
                    return Err(String::from("codegen: only named event calls are supported"));
                };
                self.lower_event_call(n.clone(), args)
            }
            Expr::MethodCall(base, name, args) => self.lower_method_call(base, name, args),
            Expr::Binary(op, l, r) => {
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    let (lv, lrt) = self.lower_expr(l)?;
                    if lrt == RType::Bool {
                        if let BasicValueEnum::IntValue(i) = lv {
                            return self.lower_logical(op, i, r);
                        }
                    }
                    // non-Bool LHS: keep the eager path so the error stays precise
                    let rv = self.lower_expr(r)?;
                    return self.lower_binary(op, (lv, lrt), rv);
                }
                let mut lv = self.lower_expr(l)?;
                let mut rv = self.lower_expr(r)?;
                // I1: a literal operand adopts the other side's width (`c + 1`
                // where c is u32) ï¿½ mirrors the semantic coercion.
                if is_numeric_codegen(&lv.1) && is_numeric_codegen(&rv.1) && lv.1 != rv.1 {
                    let int_width = matches!(
                        &rv.1,
                        RType::I8 | RType::I16 | RType::I32 | RType::U8 | RType::U16 | RType::U32 | RType::U64
                    ) || matches!(
                        &lv.1,
                        RType::I8 | RType::I16 | RType::I32 | RType::U8 | RType::U16 | RType::U32 | RType::U64
                    );
                    let l_int = matches!(l.as_ref(), Expr::Int(_))
                        || matches!(l.as_ref(), Expr::Unary(UnaryOp::Neg, e) if matches!(e.as_ref(), Expr::Int(_)));
                    let r_int = matches!(r.as_ref(), Expr::Int(_))
                        || matches!(r.as_ref(), Expr::Unary(UnaryOp::Neg, e) if matches!(e.as_ref(), Expr::Int(_)));
                    let l_float = matches!(l.as_ref(), Expr::Float(_))
                        || matches!(l.as_ref(), Expr::Unary(UnaryOp::Neg, e) if matches!(e.as_ref(), Expr::Float(_)));
                    let r_float = matches!(r.as_ref(), Expr::Float(_))
                        || matches!(r.as_ref(), Expr::Unary(UnaryOp::Neg, e) if matches!(e.as_ref(), Expr::Float(_)));
                    if l_int && int_width {
                        lv = (self.coerce_numeric(lv.0, &lv.1, &rv.1)?, rv.1.clone());
                    } else if r_int && int_width {
                        rv = (self.coerce_numeric(rv.0, &rv.1, &lv.1)?, lv.1.clone());
                    } else if l_float && rv.1 == RType::F32 {
                        lv = (self.coerce_numeric(lv.0, &lv.1, &rv.1)?, rv.1.clone());
                    } else if r_float && lv.1 == RType::F32 {
                        rv = (self.coerce_numeric(rv.0, &rv.1, &lv.1)?, lv.1.clone());
                    }
                }
                self.lower_binary(op, lv, rv)
            }
            Expr::Unary(UnaryOp::Neg, e) => {
                let (v, rt) = self.lower_expr(e)?;
                match (&rt, v) {
                    (RType::Int, BasicValueEnum::IntValue(i)) => {
                        let z = self.ctx.i64_type().const_zero();
                        let r = self.builder.build_int_sub(z, i, "neg").map_err(|e| e.to_string())?;
                        Ok((r.into(), rt))
                    }
                    (RType::I8 | RType::I16 | RType::I32 | RType::U8 | RType::U16 | RType::U32
                        | RType::U64, BasicValueEnum::IntValue(i)) => {
                        let ty = self.basic_ty(&rt)?.into_int_type();
                        let z = ty.const_zero();
                        let r = self.builder.build_int_sub(z, i, "neg").map_err(|e| e.to_string())?;
                        Ok((r.into(), rt))
                    }
                    (RType::Float, BasicValueEnum::FloatValue(f)) => {
                        let z = self.ctx.f64_type().const_zero();
                        let r = self.builder.build_float_sub(z, f, "neg").map_err(|e| e.to_string())?;
                        Ok((r.into(), rt))
                    }
                    (RType::F32, BasicValueEnum::FloatValue(f)) => {
                        let ty = self.ctx.f32_type();
                        let z = ty.const_zero();
                        let r = self.builder.build_float_sub(z, f, "neg").map_err(|e| e.to_string())?;
                        Ok((r.into(), rt))
                    }
                    other => Err(format!("codegen: cannot negate {}", other.1.get_type())),
                }
            }
            Expr::Unary(UnaryOp::Not, e) => {
                let (v, _rt) = self.lower_expr(e)?;
                let i1 = self.to_i1(v)?;
                let r = self.builder.build_not(i1, "not").map_err(|e| e.to_string())?;
                Ok((r.into(), RType::Bool))
            }
            Expr::Unary(UnaryOp::Bnot, e) => {
                let (v, rt) = self.lower_expr(e)?;
                match (&rt, v) {
                    (RType::Int | RType::I8 | RType::I16 | RType::I32 | RType::U8 | RType::U16
                        | RType::U32 | RType::U64, BasicValueEnum::IntValue(i)) => {
                        let r = self.builder.build_not(i, "bnot").map_err(|e| e.to_string())?;
                        Ok((r.into(), rt))
                    }
                    other => Err(format!("codegen: cannot bitwise-not a {}", other.1.get_type())),
                }
            }
            Expr::List(items) => self.lower_list_literal(items),
            Expr::Map(kvs) => self.lower_map_literal(kvs),
            Expr::Range(_, _) => {
                Err(String::from("codegen: ranges are only valid as loop iterables"))
            }
            Expr::Try(inner) => {
                let (v, vt) = self.lower_expr(inner)?;
                let ok_ty: RType = match &vt {
                    RType::Result(t, _) => (**t).clone(),
                    RType::Option(t) => (**t).clone(),
                    RType::Any => RType::Any,
                    other => {
                        return Err(format!(
                            "codegen: '?' expects Result/Option, got {}",
                            describe_rt(other)
                        ))
                    }
                };
                if !matches!(
                    self.cur_ret_rt.as_ref(),
                    Some(RType::Result(_, _)) | Some(RType::Option(_)) | Some(RType::Any)
                ) {
                    return Err(String::from(
                        "codegen: '?' used outside a Result/Option-returning method",
                    ));
                }
                let rp = self
                    .result_ptr
                    .ok_or("codegen: '?' needs an aggregate-returning method")?;
                let sv = v.into_struct_value();
                let tag = self
                    .builder
                    .build_extract_value(sv, 0, "try.tag")
                    .map_err(|e| e.to_string())?
                    .into_int_value();
                let slot = self
                    .builder
                    .build_extract_value(sv, 1, "try.slot")
                    .map_err(|e| e.to_string())?
                    .into_int_value();
                let cont = self.append_block("try.ok");
                let abort = self.append_block("try.err");
                self.builder
                    .build_conditional_branch(tag, cont, abort)
                    .map_err(|e| e.to_string())?;
                self.block_terminated = true;

                // abort: forward the SAME slot-encoded error/none and return
                self.move_to(abort);
                // The abort path pops the arena and returns; the ok path keeps
                // it open, so restore the compile-time depth afterwards.
                let depth_before_abort = self.region_depth;
                // R-5.3: the error payload outlives the region - promote it
                // by the declared error type (`none` carries no payload).
                // The ok path below keeps the original slot.
                let mut err_slot = slot;
                if self.region_depth > 0 {
                    if let Some(RType::Result(_, e_ty)) = self.cur_ret_rt.clone() {
                        if self.analyzer.region_arg_promotable_ty(&e_ty) {
                            err_slot = self.promote_slot_value(slot, &e_ty)?;
                        }
                    }
                }
                self.arc_release_all(None)?;
                self.pop_regions_to(0)?;
                let wty = self.ctx.struct_type(
                    &[self.ctx.bool_type().into(), self.ctx.i64_type().into()],
                    false,
                );
                let mut agg = wty.const_zero();
                agg = self
                    .insert_struct(agg, self.ctx.bool_type().const_zero().into(), 0)?
                    .into_struct_value();
                agg = self.insert_struct(agg, err_slot.into(), 1)?.into_struct_value();
                self.builder.build_store(rp, agg).map_err(|e| e.to_string())?;
                self.builder.build_return(None).map_err(|e| e.to_string())?;
                self.block_terminated = true;

                // continue: un-slot the success payload
                self.move_to(cont);
                self.region_depth = depth_before_abort;
                let out = self.from_slot64(slot.into(), &ok_ty)?;
                Ok((out, ok_ty))
            }
            Expr::Index(base, idx) => {
                let (bv, bt) = self.lower_expr(base)?;
                match &bt {
                    RType::List(elem_rt) => {
                        let elem_rt: RType = (**elem_rt).clone();
                        // A match-bound/parameter List is already the runtime
                        // handle; a local List value is a {len, ptr} struct.
                        let runtime_ptr = match bv {
                            BasicValueEnum::PointerValue(p) => p,
                            _ => {
                                let slot = self.entry_alloca(bv.get_type(), "_ix")?;
                                self.builder.build_store(slot, bv).map_err(|e| e.to_string())?;
                                let st = self
                                    .builder
                                    .build_load(bv.get_type(), slot, "ix.l")
                                    .map_err(|e| e.to_string())?;
                                self.builder
                                    .build_extract_value(st.into_struct_value(), 1, "ix.rt")
                                    .map_err(|e| e.to_string())?
                                    .into_pointer_value()
                            }
                        };
                        let (iv, irt) = self.lower_expr(idx)?;
                        let iv = if irt != RType::Int {
                            if matches!(irt, RType::I8 | RType::I16 | RType::I32 | RType::U8 | RType::U16 | RType::U32 | RType::U64) {
                                self.coerce_numeric(iv, &irt, &RType::Int)?
                            } else {
                                return Err(String::from("codegen: list index must be an Int"));
                            }
                        } else {
                            iv
                        };
                        let f = self.ensure_function(
                            "aegis_list_get",
                            vec![self.ctx.ptr_type(AddressSpace::default()).into(), iv.get_type().into()],
                            Some(self.ctx.i64_type().into()),
                        )?;
                        let got = self
                            .builder
                            .build_call(f, &[runtime_ptr.into(), iv.into()], "list.get")
                            .map_err(|e| e.to_string())?
                            .try_as_basic_value()
                            .unwrap_basic();
                        let out = self.from_slot64(got, &elem_rt)?;
                        Ok((out, elem_rt))
                    }
                    RType::Map(_, v_rt) => {
                        let v_rt: RType = (**v_rt).clone();
                        let m = bv.into_pointer_value();
                        let (kind, a, b, _) = self.map_key_slot(idx)?;
                        let f = self.ensure_function(
                            "aegis_map_get",
                            vec![
                                self.ctx.ptr_type(AddressSpace::default()).into(),
                                kind.get_type().into(),
                                a.get_type().into(),
                                b.get_type().into(),
                            ],
                            Some(self.ctx.i64_type().into()),
                        )?;
                        let got = self
                            .builder
                            .build_call(f, &[m.into(), kind.into(), a.into(), b.into()], "map.get")
                            .map_err(|e| e.to_string())?
                            .try_as_basic_value()
                            .unwrap_basic();
                        let out = self.from_slot64(got, &v_rt)?;
                        Ok((out, v_rt))
                    }
                    RType::Str => {
                        let sp = bv.into_pointer_value();
                        let (iv, irt) = self.lower_expr(idx)?;
                        let iv = if irt != RType::Int {
                            if matches!(irt, RType::I8 | RType::I16 | RType::I32 | RType::U8 | RType::U16 | RType::U32 | RType::U64) {
                                self.coerce_numeric(iv, &irt, &RType::Int)?
                            } else {
                                return Err(String::from("codegen: string index must be an Int"));
                            }
                        } else {
                            iv
                        };
                        let f = self.ensure_function(
                            "aegis_str_char",
                            vec![
                                self.ctx.ptr_type(AddressSpace::default()).into(),
                                self.ctx.i64_type().into(),
                            ],
                            Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                        )?;
                        let ch = self
                            .builder
                            .build_call(f, &[sp.into(), iv.into()], "str.get")
                            .map_err(|e| e.to_string())?
                            .try_as_basic_value()
                            .unwrap_basic();
                        Ok((ch, RType::Str))
                    }
                    other => Err(format!(
                        "codegen: '[]' requires a list or map, got {}",
                        describe_rt(other)
                    )),
                }
            }
            Expr::TraitRef(inner, trait_name) => {
                // L3: Create a trait reference { object_ptr, vtable_ptr }
                let (inner_val, inner_ty) = self.lower_expr(inner)?;

                // Get the concrete type name
                let struct_name = match &inner_ty {
                    RType::Named(name) => name.clone(),
                    _ => return Err(format!("codegen: trait reference requires a struct type, got {:?}", inner_ty)),
                };

                // Get the vtable global for this trait + struct combination
                let vtable_key = format!("{}::{}", trait_name, struct_name);
                let vtable_global = *self.vtable_globals.get(&vtable_key)
                    .ok_or_else(|| format!("codegen: no vtable for trait '{}' implemented by '{}'", trait_name, struct_name))?;

                // Get the object pointer
                // If the inner value is a struct, we need to get its pointer
                let object_ptr = match &inner_ty {
                    RType::Named(_) => {
                        // For struct types, we need to allocate and store the value, then get the pointer
                        let struct_ty = self.basic_ty(&inner_ty)?;
                        let alloca = self.entry_alloca(struct_ty, "trait.obj")?;
                        self.builder.build_store(alloca, inner_val).map_err(|e| e.to_string())?;
                        alloca
                    }
                    _ => return Err(format!("codegen: trait reference requires a struct type, got {:?}", inner_ty)),
                };

                // Create the trait reference struct { object_ptr, vtable_ptr }
                let trait_ref_ty = self.ctx.struct_type(&[
                    self.ctx.ptr_type(AddressSpace::default()).into(),
                    self.ctx.ptr_type(AddressSpace::default()).into(),
                ], false);
                let mut trait_ref = trait_ref_ty.const_zero();
                trait_ref = self.builder.build_insert_value(trait_ref, object_ptr, 0, "trait.ref.obj")
                    .map_err(|e| e.to_string())?
                    .into_struct_value();
                trait_ref = self.builder.build_insert_value(trait_ref, vtable_global, 1, "trait.ref.vtable")
                    .map_err(|e| e.to_string())?
                    .into_struct_value();

                Ok((trait_ref.into(), RType::TraitRef(trait_name.clone())))
            }
        }
    }

    fn lower_state_ref(&self, name: &str) -> Result<i64, String> {
        let mut it = name.split("::");
        let state = it.next().unwrap_or("");
        let variant = it.next().ok_or_else(|| format!("codegen: bad state path '{}'", name))?;
        self.discriminant(state, variant)
    }

    fn lower_event_call(
        &mut self,
        name: String,
        args: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        self.lower_emit(&Expr::Call(Box::new(Expr::Ident(name)), args.to_vec()), None)?;
        Ok((self.ctx.i64_type().const_zero().into(), RType::Empty))
    }

    /// The `self` value for a method on a sealed builtin type: a temporary
    /// value receiver (literal/temp expr) passes through as-is, otherwise the
    /// i64/f64/i8* value is loaded from the receiver's slot.
    fn method_self_value(
        &mut self,
        tmp: &Option<(BasicValueEnum<'ctx>, RType)>,
        ptr: PointerValue<'ctx>,
        rt: &RType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if let Some((v, _)) = tmp {
            return Ok(*v);
        }
        let ty = self.basic_ty(rt)?;
        self.builder.build_load(ty, ptr, "self").map_err(|e| e.to_string())
    }

    /// I1: convert a numeric value from one numeric RType to another (width
    /// conversion used by `to_i8()..to_f32()`/`to_int`/`to_float`).
    fn coerce_numeric(
        &mut self,
        v: BasicValueEnum<'ctx>,
        from: &RType,
        to: &RType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if from == to {
            return Ok(v);
        }
        let int_bits = |rt: &RType| -> Option<u32> {
            match rt {
                RType::Int | RType::U64 => Some(64),
                RType::I32 | RType::U32 => Some(32),
                RType::I16 | RType::U16 => Some(16),
                RType::I8 | RType::U8 => Some(8),
                _ => None,
            }
        };
        let is_signed = |rt: &RType| -> bool {
            matches!(rt, RType::Int | RType::I8 | RType::I16 | RType::I32)
        };
        // int -> int (widen signed/unsigned, truncate when narrowing).
        if let (Some(sb), Some(db)) = (int_bits(from), int_bits(to)) {
            let iv = v.into_int_value();
            let target = self.basic_ty(to)?.into_int_type();
            let r = if db > sb {
                if is_signed(from) {
                    self.builder
                        .build_int_s_extend(iv, target, "sext")
                        .map_err(|e| e.to_string())?
                } else {
                    self.builder
                        .build_int_z_extend(iv, target, "zext")
                        .map_err(|e| e.to_string())?
                }
            } else if db < sb {
                self.builder
                    .build_int_truncate(iv, target, "trunc")
                    .map_err(|e| e.to_string())?
            } else {
                iv
            };
            return Ok(r.into());
        }
        // float -> float (extend/truncate).
        if matches!(from, RType::Float | RType::F32) && matches!(to, RType::Float | RType::F32) {
            let fv = v.into_float_value();
            let target = self.basic_ty(to)?.into_float_type();
            let is_to_f64 = matches!(to, RType::Float);
            let r = if is_to_f64 {
                self.builder.build_float_ext(fv, target, "fpext")
            } else {
                self.builder.build_float_trunc(fv, target, "fptrunc")
            }
            .map_err(|e| e.to_string())?;
            return Ok(r.into());
        }
        // int -> float (signed/unsigned to f32/f64).
        if let Some(_) = int_bits(from) {
            let iv = v.into_int_value();
            let target = self.basic_ty(to)?.into_float_type();
            let r = if is_signed(from) {
                self.builder.build_signed_int_to_float(iv, target, "sitofp")
            } else {
                self.builder.build_unsigned_int_to_float(iv, target, "uitofp")
            }
            .map_err(|e| e.to_string())?;
            return Ok(r.into());
        }
        // float -> int (to signed/unsigned target).
        if matches!(from, RType::Float | RType::F32) {
            let fv = v.into_float_value();
            let target = self.basic_ty(to)?.into_int_type();
            let r = if is_signed(to) {
                self.builder.build_float_to_signed_int(fv, target, "fptosi")
            } else {
                self.builder.build_float_to_unsigned_int(fv, target, "fptoui")
            }
            .map_err(|e| e.to_string())?;
            return Ok(r.into());
        }
        Err(format!(
            "codegen: cannot convert numeric {:?} to {:?}",
            from, to
        ))
    }

    fn lower_extern_call(
        &mut self,
        fnv: FunctionValue<'ctx>,
        name: &str,
        args: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
        let mut arg_types: Vec<RType> = Vec::new();
        let declared_params = self.extern_fn_params.get(name).cloned().unwrap_or_default();
        let mut out_slots: Vec<(String, PointerValue<'ctx>, RType)> = Vec::new();
        // I9: call arguments that must carry the typed `byval` attribute,
        // with their index in `call_args`.
        let mut byval_args: Vec<(usize, String)> = Vec::new();

        // I9: a C struct returned by value that the platform ABI returns via a
        // hidden pointer ï¿½ allocate the return slot up front and pass its
        // address as the first argument; the value is loaded back after the
        // call.
        let sret_slot = match self.extern_fn_returns.get(name).cloned().flatten() {
            Some(RType::Named(ref n)) if self.c_struct_return_sret(n) => {
                let rt = RType::Named(n.clone());
                let ty = self.basic_ty(&rt)?;
                Some(self.entry_alloca(ty, "sret.ret")?)
            }
            _ => None,
        };

        for (i, arg) in args.iter().enumerate() {
            // I3: an `out name` argument ï¿½ allocate a slot of the declared
            // param type, pass the address, and bind `name` to the slot after
            // the call returns (the callee's write is then the local's value).
            if let (Expr::Out(name), Some(p)) = (arg, declared_params.get(i)) {
                if !p.is_out {
                    return Err(format!(
                        "codegen: '{}' has no out param {} for 'out {}'",
                        name, i, name
                    ));
                }
                let slot = self
                    .entry_alloca(self.basic_ty(&p.ty)?, &format!("out.{}", name))?;
                let zero: BasicValueEnum<'ctx> = match self.basic_ty(&p.ty)? {
                    BasicTypeEnum::IntType(t) => t.const_zero().into(),
                    BasicTypeEnum::FloatType(t) => t.const_zero().into(),
                    BasicTypeEnum::PointerType(_) => self
                        .ctx
                        .ptr_type(AddressSpace::default())
                        .const_null()
                        .into(),
                    BasicTypeEnum::StructType(t) => t.const_zero().into(),
                    BasicTypeEnum::ArrayType(t) => t.const_zero().into(),
                    BasicTypeEnum::VectorType(t) => t.const_zero().into(),
                    BasicTypeEnum::ScalableVectorType(t) => t.const_zero().into(),
                };
                self.builder.build_store(slot, zero).map_err(|e| e.to_string())?;
                call_args.push(slot.into());
                out_slots.push((name.clone(), slot, p.ty.clone()));
                continue;
            } else if let Expr::Out(name) = arg {
                return Err(format!(
                    "codegen: '{}' has no out param {} for 'out {}'",
                    name, i, name
                ));
            }
            if let Some(p) = declared_params.get(i) {
                if let RType::Func(dp, dr) = &p.ty {
                    // I5: a C-callback param ï¿½ marshal the closure literal to
                    // a generated thunk and pass the thunk's function pointer.
                    let thunk_ptr = self.lower_cb_arg(name, i, arg, dp, dr)?;
                    call_args.push(thunk_ptr.into());
                    arg_types.push(p.ty.clone());
                    continue;
                }
            }
            let (mut v, mut rt) = self.lower_expr(arg)?;
            // I1: coerce a numeric arg to the extern's declared C-ABI width
            // (`f(5)` for a `u32` param passes an i32).
            if let Some(p) = declared_params.get(i) {
                if is_numeric_codegen(&rt) && is_numeric_codegen(&p.ty) && rt != p.ty {
                    let coerced = self.coerce_numeric(v, &rt, &p.ty)?;
                    v = coerced;
                    rt = p.ty.clone();
                }
            }
            match &rt {
                RType::List(_) => {
                    // List is passed as two scalars: len and ptr
                    let len = self.builder.build_int_cast(
                        self.builder.build_extract_value(v.into_struct_value(), 0, "list.len")
                            .map_err(|e| e.to_string())?.into_int_value(),
                        self.ctx.i64_type(),
                        "list.len.cast",
                    ).map_err(|e| e.to_string())?;
                    let ptr = self.builder.build_extract_value(v.into_struct_value(), 1, "list.ptr")
                        .map_err(|e| e.to_string())?.into_pointer_value();
                    call_args.push(len.into());
                    call_args.push(ptr.into());
                }
                RType::Empty => {
                    // Empty is not passed
                }
                RType::Str => {
                    // S5: an Aegis Str value is an `aegis_str*`, but extern C
                    // functions keep taking `char*`. Convert through
                    // aegis_str_data (borrowed, NUL-terminated; strings are
                    // never freed so the buffer outlives the call). The
                    // aegis_str_cstr intrinsic takes an `aegis_str*` directly
                    // and is exempt.
                    if name == "aegis_str_cstr" {
                        call_args.push(v.into());
                    } else {
                        let f = self.ensure_function(
                            "aegis_str_data",
                            vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                            Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                        )?;
                        let r = self
                            .builder
                            .build_call(f, &[v.into()], "str.data")
                            .map_err(|e| e.to_string())?
                            .try_as_basic_value()
                            .unwrap_basic();
                        call_args.push(r.into());
                    }
                }
                RType::Named(n) => {
                    if self.is_c_struct(n) {
                        let c = self.analyzer.structs().get(n).cloned().unwrap();
                        if self.c_struct_param_byval(n) {
                            // SysV memory class: the aggregate is copied into
                            // the outgoing argument area, so the call passes a
                            // pointer to a private copy of the struct.
                            let sty = self.basic_ty(&rt)?;
                            let sv = match v {
                                BasicValueEnum::StructValue(sv) => sv,
                                BasicValueEnum::PointerValue(p) => self
                                    .builder
                                    .build_load(sty, p, "cstruct.load")
                                    .map_err(|e| e.to_string())?
                                    .into_struct_value(),
                                other => {
                                    return Err(format!(
                                        "codegen: cannot pass {:?} as a C struct by value",
                                        other
                                    ))
                                }
                            };
                            let slot = self.entry_alloca(sty, "cstruct.byval")?;
                            self.builder
                                .build_store(slot, sv)
                                .map_err(|e| e.to_string())?;
                            byval_args.push((call_args.len(), n.clone()));
                            call_args.push(slot.into());
                        } else if self.target.contains("windows") && c.c_size > 8 {
                            // MS x64 passes >8-byte aggregates by reference;
                            // C hands the callee a private copy, so the call
                            // passes a pointer to a snapshot of the struct.
                            let sty = self.basic_ty(&rt)?;
                            let sv = match v {
                                BasicValueEnum::StructValue(sv) => sv,
                                BasicValueEnum::PointerValue(p) => self
                                    .builder
                                    .build_load(sty, p, "cstruct.load")
                                    .map_err(|e| e.to_string())?
                                    .into_struct_value(),
                                other => {
                                    return Err(format!(
                                        "codegen: cannot pass {:?} as a C struct by value",
                                        other
                                    ))
                                }
                            };
                            let slot = self.entry_alloca(sty, "cstruct.byref")?;
                            self.builder
                                .build_store(slot, sv)
                                .map_err(|e| e.to_string())?;
                            call_args.push(slot.into());
                        } else {
                            // I6: C-layout structs cross by value ï¿½ the
                            // aggregate itself; a ref-bound local is loaded
                            // into one.
                            let sty = self.basic_ty(&rt)?;
                            let sv = match v {
                                BasicValueEnum::StructValue(sv) => sv,
                                BasicValueEnum::PointerValue(p) => self
                                    .builder
                                    .build_load(sty, p, "cstruct.load")
                                    .map_err(|e| e.to_string())?
                                    .into_struct_value(),
                                other => {
                                    return Err(format!(
                                        "codegen: cannot pass {:?} as a C struct by value",
                                        other
                                    ))
                                }
                            };
                            call_args.push(sv.into());
                        }
                    } else {
                        // Structs are passed as pointers
                        if let BasicValueEnum::StructValue(sv) = v {
                            let ptr = self.entry_alloca(self.basic_ty(&rt)?, "struct.ptr")?;
                            self.builder.build_store(ptr, sv).map_err(|e| e.to_string())?;
                            call_args.push(ptr.into());
                        } else {
                            call_args.push(v.into());
                        }
                    }
                }
                _ => {
                    call_args.push(v.into());
                }
            }
            arg_types.push(rt);
        }
        
        // I9: the hidden struct-return slot is passed as the first argument.
        let had_sret = sret_slot.is_some();
        if let Some(slot) = sret_slot {
            call_args.insert(0, slot.into());
        }

        let call = self.builder.build_call(fnv, &call_args, "extern_call")
            .map_err(|e| e.to_string())?;

        // I9: memory-class aggregates are passed as `byval` pointers; the
        // attribute shifts the argument index when a hidden return slot was
        // prepended.
        let arg_shift = u32::from(had_sret);
        for (idx, sname) in &byval_args {
            let attr = self.byval_attribute(sname)?;
            call.add_attribute(AttributeLoc::Param(*idx as u32 + arg_shift), attr);
        }

        // I3+I4: bind each out local to its slot now that the callee has
        // written through it, marshaling an out-Str readback into an owned
        // copy (a C callee may leave a transient buffer address in the slot).
        // `is_ref: false` so a later `db = x` stores into the slot.
        for (name, slot, rt) in out_slots {
            if rt == RType::Str {
                let ptr_ty = self.ctx.ptr_type(AddressSpace::default());
                let raw = self
                    .builder
                    .build_load(ptr_ty, slot, "out.raw")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let from_cstr = self.ensure_function(
                    "aegis_str_from_cstr",
                    vec![ptr_ty.into()],
                    Some(ptr_ty.into()),
                )?;
                let copied = self
                    .builder
                    .build_call(from_cstr, &[raw.into()], "out.str")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                self.builder
                    .build_store(slot, copied)
                    .map_err(|e| e.to_string())?;
            }
            self.define_var(&name, slot, rt, false);
        }

        // Get return type from stored map
        let ret_rt = self.extern_fn_returns.get(name).cloned().flatten();
        
        match ret_rt {
            None | Some(RType::Empty) => {
                // void-returning function: discard the value
                Ok((self.ctx.i64_type().const_zero().into(), RType::Empty))
            }
            Some(rt) => {
                // I9: the callee wrote the struct through the hidden return
                // slot; load it back as the by-value result.
                if let Some(slot) = sret_slot {
                    let v = self
                        .builder
                        .build_load(self.basic_ty(&rt)?, slot, "sret.load")
                        .map_err(|e| e.to_string())?;
                    return Ok((v, rt));
                }
                // Get the return value
                let v = call.try_as_basic_value().unwrap_basic();
                // I4: a C `char*` return is at best transient - snapshot it
                // into an owned Str. The marshal intrinsics already return
                // owned copies, so they pass through untouched.
                let v = if rt == RType::Str && !is_str_marshal_intrinsic(name) {
                    let ptr_ty = self.ctx.ptr_type(AddressSpace::default());
                    let from_cstr = self.ensure_function(
                        "aegis_str_from_cstr",
                        vec![ptr_ty.into()],
                        Some(ptr_ty.into()),
                    )?;
                    self.builder
                        .build_call(from_cstr, &[v.into()], "ret.str")
                        .map_err(|e| e.to_string())?
                        .try_as_basic_value()
                        .unwrap_basic()
                } else {
                    v
                };
                Ok((v, rt))
            }
        }
    }

    /// Whether a fresh temporary receiver can be released after this call.
    /// Scalar results never alias the receiver; for container results the R9
    /// freshness fixpoint answers it - a fresh return is a new allocation, so
    /// it cannot alias the receiver. A borrowed return (a stored element, the
    /// accumulator, the receiver itself) keeps the receiver alive.
    fn receiver_can_be_released(&self, name: &str) -> bool {
        matches!(name, "length" | "join" | "contains" | "index_of") || self.name_is_fresh(name)
    }

    fn lower_method_call(
        &mut self,
        base: &Expr,
        name: &str,
        args: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        if name == "transition" {
            if let Expr::Ident(b) = base {
                if b == "self" {
                    let Some(Expr::Ident(state_ref)) = args.first() else {
                        return Err(String::from("codegen: transition needs a State::Variant"));
                    };
                    let disc = self.lower_state_ref(state_ref)?;
                    let self_var = self
                        .lookup_var("self")
                        .ok_or_else(|| String::from("codegen: 'self' not in scope"))?;
                    let RType::Named(sname) = &self_var.ty else {
                        return Err(String::from("codegen: self is not a struct"));
                    };
                    let layout = self.layouts.get(sname).unwrap();
                    let state_idx = layout
                        .state_idx
                        .ok_or_else(|| format!("codegen: '{}' has no state machine", sname))?;
                    let ptr = self
                        .builder
                        .build_struct_gep(layout.ty, self_var.ptr, state_idx, "state")
                        .map_err(|e| e.to_string())?;
                    let disc_val = self.ctx.i64_type().const_int(disc as u64, false);
                    self.builder.build_store(ptr, disc_val).map_err(|e| e.to_string())?;
                    return Ok((self.ctx.i64_type().const_zero().into(), RType::Empty));
                }
            }
        }
        let mut base_ptr: PointerValue<'ctx>;
        let mut base_ty: RType;
        let mut tmp_self: Option<(BasicValueEnum<'ctx>, RType)> = None;
        match self.lower_lvalue(base) {
            Ok((p, t)) => {
                // A match-bound payload is stored by reference (`is_ref`): its
                // pointer *is* the value. The by-value sealed builtins must be
                // passed as a temporary, not dereferenced as a slot address.
                // Container references hold the raw runtime handle, so they are
                // spilled into a throwaway slot that the builtin method bodies
                // load from like any other container value.
                let is_ref_ident = matches!(base, Expr::Ident(n)
                    if self.lookup_var(n).map(|v| v.is_ref).unwrap_or(false));
                let ref_scalar = matches!(t, RType::Int | RType::Float | RType::Str)
                    && is_ref_ident;
                if ref_scalar {
                    let v: BasicValueEnum<'ctx> = p.into();
                    tmp_self = Some((v, t.clone()));
                    base_ptr = self.ctx.ptr_type(AddressSpace::default()).const_null();
                    base_ty = t;
                } else if is_ref_ident && matches!(t, RType::List(_) | RType::Map(_, _)) {
                    base_ptr = self.spill_container_ref(p, &t)?;
                    base_ty = t;
                } else {
                    base_ptr = p;
                    base_ty = t;
                }
            }
            Err(_) => {
                // Non-lvalue receivers (literals, parenthesized temps) lower as
                // values. Only the sealed builtin scalars can use them: they
                // take `self` by value. Struct methods need a pointee.
                let (v, t) = self.lower_expr(base)?;
                base_ty = t.clone();
                tmp_self = Some((v, t));
                base_ptr = self.ctx.ptr_type(AddressSpace::default()).const_null();
            }
        }
        if tmp_self.is_some()
            && !matches!(
                &base_ty,
                RType::Int
                    | RType::Float
                    | RType::Str
                    | RType::I8
                    | RType::I16
                    | RType::I32
                    | RType::U8
                    | RType::U16
                    | RType::U32
                    | RType::U64
                    | RType::F32
            )
        {
            // Spill a non-primitive temp receiver into a slot so methods that
            // need an lvalue (containers, structs, Os, ...) can run on it.
            if let Some((v, t)) = tmp_self.take() {
                // A container/index result can be the bare runtime handle;
                // materialize the full value form before storing it.
                let v = self.value_expr(v, &t)?;
                let slot = self.entry_alloca(self.basic_ty(&t)?, "tmprecv")?;
                self.builder.build_store(slot, v).map_err(|e| e.to_string())?;
                // A fresh container receiver is a temporary: adopt it so the
                // enclosing block's release set reclaims it. Methods whose
                // result may alias the receiver are excluded.
                if Self::container_ty(&t)
                    && self.receiver_can_be_released(name)
                    && self.expr_fresh_container(base)
                {
                    self.owned_containers.push((slot, t.clone()));
                }
                base_ptr = slot;
                base_ty = t;
            }
        }
        match (base_ty.clone(), name) {
            (RType::Str, "length") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                let f = self.ensure_function(
                    "aegis_str_len",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[p.into()], "len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Int));
            }
            // L3c: trim/split are allocation-returning compiler builtins. A
            // string receiver may be a literal/expression (temp receiver); a
            // list receiver for join must remain an lvalue (like map/filter).
            (RType::Str, "trim") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                let f = self.ensure_function(
                    "aegis_str_trim",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[p.into()], "trim")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                return Ok((r.into(), RType::Str));
            }
            (RType::Str, "split") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: split needs a delimiter argument"));
                };
                let (d, dt) = self.lower_expr(arg)?;
                if dt != RType::Str {
                    return Err(format!("codegen: split delimiter must be a String, got {:?}", dt));
                }
                let f = self.ensure_function(
                    "aegis_str_split",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                    ],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let handle = self
                    .builder
                    .build_call(f, &[p.into(), d.into_pointer_value().into()], "split")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                let lenf = self.ensure_function(
                    "aegis_list_len",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.i64_type().into()),
                )?;
                let len = self
                    .builder
                    .build_call(lenf, &[handle.into()], "split.len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let v = self.make_list_value(handle, len, &RType::Str)?;
                return Ok((v, RType::List(Box::new(RType::Str))));
            }
            // New string helpers: index_of / substring / replace, backed by
            // runtime helpers for O(n) performance on large inputs.
            (RType::Str, "index_of") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: index_of needs an argument"));
                };
                let (sub, st) = self.lower_expr(arg)?;
                if st != RType::Str {
                    return Err(format!("codegen: index_of argument must be a String, got {:?}", st));
                }
                let subp = match sub {
                    BasicValueEnum::PointerValue(pv) => pv,
                    _ => return Err(String::from("codegen: index_of argument must be a String")),
                };
                let f = self.ensure_function(
                    "aegis_str_index_of",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[p.into(), subp.into()], "idxof")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                return Ok((r.into(), RType::Int));
            }
            (RType::Str, "substring") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                if args.len() != 2 {
                    return Err(String::from("codegen: substring needs two Int bounds"));
                }
                let (a, at) = self.lower_expr(&args[0])?;
                let (b, bt) = self.lower_expr(&args[1])?;
                if at != RType::Int || bt != RType::Int {
                    return Err(format!("codegen: substring bounds must be Ints"));
                }
                let ai = a.into_int_value();
                let bi = b.into_int_value();
                let f = self.ensure_function(
                    "aegis_str_substring",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        self.ctx.i64_type().into(),
                        self.ctx.i64_type().into(),
                    ],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[p.into(), ai.into(), bi.into()], "substr")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                return Ok((r.into(), RType::Str));
            }
            (RType::Str, "byte_at") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                if args.len() != 1 {
                    return Err(String::from("codegen: byte_at needs one Int index"));
                }
                let (a, at) = self.lower_expr(&args[0])?;
                if at != RType::Int {
                    return Err(format!("codegen: byte_at index must be an Int"));
                }
                let ai = a.into_int_value();
                let f = self.ensure_function(
                    "aegis_str_byte_at",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        self.ctx.i64_type().into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[p.into(), ai.into()], "byteat")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                return Ok((r.into(), RType::Int));
            }
            (RType::Str, "replace") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                if args.len() != 2 {
                    return Err(String::from("codegen: replace needs two String args"));
                }
                let (f, ft) = self.lower_expr(&args[0])?;
                let (t, tt) = self.lower_expr(&args[1])?;
                if ft != RType::Str || tt != RType::Str {
                    return Err(format!("codegen: replace args must be Strings"));
                }
                let fp = f.into_pointer_value();
                let tp = t.into_pointer_value();
                let helper = self.ensure_function(
                    "aegis_str_replace",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                    ],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let r = self
                    .builder
                    .build_call(helper, &[p.into(), fp.into(), tp.into()], "replace")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                return Ok((r.into(), RType::Str));
            }
            // L3: string case mapping and repetition (both fresh buffers).
            (RType::Str, "to_upper") | (RType::Str, "to_lower") => {
                let helper = if name == "to_upper" {
                    "aegis_str_to_upper"
                } else {
                    "aegis_str_to_lower"
                };
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                let f = self.ensure_function(
                    helper,
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[p.into()], "case")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                return Ok((r.into(), RType::Str));
            }
            // S7: UTF-8 aware methods (len-based, code-point semantics).
            (RType::Str, "char_count") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                let f = self.ensure_function(
                    "aegis_str_char_count",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[p.into()], "char_count")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Int));
            }
            (RType::Str, "char_at") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: char_at needs an index argument"));
                };
                let (i, it) = self.lower_expr(arg)?;
                if it != RType::Int {
                    return Err(format!("codegen: char_at index must be an Int, got {:?}", it));
                }
                let f = self.ensure_function(
                    "aegis_str_char_at",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        i.get_type().into(),
                    ],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[p.into(), i.into()], "char_at")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                return Ok((r.into(), RType::Str));
            }
            (RType::Str, "byte_index_of_char") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: byte_index_of_char needs a character argument"));
                };
                let (c, ct) = self.lower_expr(arg)?;
                if ct != RType::Str {
                    return Err(format!(
                        "codegen: byte_index_of_char argument must be a String, got {:?}",
                        ct
                    ));
                }
                let f = self.ensure_function(
                    "aegis_str_byte_index_of_char",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[p.into(), c.into()], "bico")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Int));
            }
            (RType::Str, "to_lower_utf8") | (RType::Str, "to_upper_utf8") => {
                let helper = if name == "to_upper_utf8" {
                    "aegis_str_to_upper_utf8"
                } else {
                    "aegis_str_to_lower_utf8"
                };
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                let f = self.ensure_function(
                    helper,
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[p.into()], "case8")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                return Ok((r.into(), RType::Str));
            }
            (RType::Str, "repeat") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &RType::Str)?;
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: repeat needs a count argument"));
                };
                let (n, nt) = self.lower_expr(arg)?;
                if nt != RType::Int {
                    return Err(format!("codegen: repeat count must be an Int, got {:?}", nt));
                }
                let f = self.ensure_function(
                    "aegis_str_repeat",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        n.get_type().into(),
                    ],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[p.into(), n.into()], "repeat")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                return Ok((r.into(), RType::Str));
            }
            // L3b: floor/sqrt can't be expressed in Aegis, so they dispatch to
            // runtime helpers; abs/min/max are real `impl Float` methods.
            (RType::Float, "floor") => {
                let fv = self.method_self_value(&tmp_self, base_ptr, &base_ty)?;
                let f = self.ensure_function(
                    "aegis_math_floor",
                    vec![self.ctx.f64_type().into()],
                    Some(self.ctx.f64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[fv.into()], "floor")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Float));
            }
            (RType::Float, "sqrt") => {
                let fv = self.method_self_value(&tmp_self, base_ptr, &base_ty)?;
                let f = self.ensure_function(
                    "aegis_math_sqrt",
                    vec![self.ctx.f64_type().into()],
                    Some(self.ctx.f64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[fv.into()], "sqrt")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Float));
            }
            // M1 + I1: numeric conversions (compiler builtins). Any numeric
            // receiver converts to any numeric target via coerce_numeric:
            // Int.to_float / Float.to_int (M1) and the sized widths
            // to_i8()..to_u64()/to_f32() (I1), plus to_int/to_float from a
            // sized receiver.
            (recv, conv)
                if matches!(
                    conv,
                    "to_int"
                        | "to_float"
                        | "to_i8"
                        | "to_i16"
                        | "to_i32"
                        | "to_i64"
                        | "to_u8"
                        | "to_u16"
                        | "to_u32"
                        | "to_u64"
                        | "to_f32"
                        | "to_f64"
                ) && matches!(
                    recv,
                    RType::Int
                        | RType::Float
                        | RType::I8
                        | RType::I16
                        | RType::I32
                        | RType::U8
                        | RType::U16
                        | RType::U32
                        | RType::U64
                        | RType::F32
                ) =>
            {
                let target = match conv {
                    "to_int" | "to_i64" => RType::Int,
                    "to_float" | "to_f64" => RType::Float,
                    "to_i8" => RType::I8,
                    "to_i16" => RType::I16,
                    "to_i32" => RType::I32,
                    "to_u8" => RType::U8,
                    "to_u16" => RType::U16,
                    "to_u32" => RType::U32,
                    "to_u64" => RType::U64,
                    _ => RType::F32,
                };
                let v = self.method_self_value(&tmp_self, base_ptr, &base_ty)?;
                let r = self.coerce_numeric(v, &base_ty, &target)?;
                return Ok((r, target));
            }
            (RType::Float, "round")
            | (RType::Float, "ceil")
            | (RType::Float, "trunc")
            | (RType::Float, "sin")
            | (RType::Float, "cos")
            | (RType::Float, "tan")
            | (RType::Float, "log")
            | (RType::Float, "log10")
            | (RType::Float, "exp") => {
                let helper = match name {
                    "round" => "aegis_math_round",
                    "ceil" => "aegis_math_ceil",
                    "trunc" => "aegis_math_trunc",
                    "sin" => "aegis_math_sin",
                    "cos" => "aegis_math_cos",
                    "tan" => "aegis_math_tan",
                    "log" => "aegis_math_log",
                    "log10" => "aegis_math_log10",
                    _ => "aegis_math_exp",
                };
                let fv = self.method_self_value(&tmp_self, base_ptr, &base_ty)?;
                let f = self.ensure_function(
                    helper,
                    vec![self.ctx.f64_type().into()],
                    Some(self.ctx.f64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[fv.into()], "math")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Float));
            }
            (RType::Float, "pow") => {
                let bv = self.method_self_value(&tmp_self, base_ptr, &base_ty)?;
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: pow needs an exponent argument"));
                };
                let (ev, et) = self.lower_expr(arg)?;
                if et != RType::Float {
                    return Err(format!("codegen: pow exponent must be a Float, got {:?}", et));
                }
                let f = self.ensure_function(
                    "aegis_math_pow",
                    vec![self.ctx.f64_type().into(), self.ctx.f64_type().into()],
                    Some(self.ctx.f64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[bv.into(), ev.into()], "pow")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Float));
            }
            // L6: Float.format(digits) â€” fixed decimal places via %.*f.
            (RType::Float, "format") => {
                let fv = self.method_self_value(&tmp_self, base_ptr, &base_ty)?;
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: format needs a digits argument"));
                };
                let (dv, dt) = self.lower_expr(arg)?;
                if dt != RType::Int {
                    return Err(format!("codegen: format digits must be an Int, got {:?}", dt));
                }
                let f = self.ensure_function(
                    "aegis_str_fmt_float",
                    vec![self.ctx.f64_type().into(), self.ctx.i64_type().into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[fv.into(), dv.into()], "format")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                return Ok((r.into(), RType::Str));
            }
            // L6: Int.pad(width) â€” zero-pad a decimal string to `width`.
            (RType::Int, "pad") => {
                let iv = self.method_self_value(&tmp_self, base_ptr, &base_ty)?;
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: pad needs a width argument"));
                };
                let (wv, wt) = self.lower_expr(arg)?;
                if wt != RType::Int {
                    return Err(format!("codegen: pad width must be an Int, got {:?}", wt));
                }
                let f = self.ensure_function(
                    "aegis_str_fmt_int",
                    vec![
                        self.ctx.i64_type().into(),
                        self.ctx.i64_type().into(),
                        self.ctx.i64_type().into(),
                        self.ctx.i64_type().into(),
                    ],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let r = self
                    .builder
                    .build_call(
                        f,
                        &[
                            iv.into(),
                            wv.into(),
                            self.ctx.i64_type().const_int('0' as u64, false).into(),
                            self.ctx.i64_type().const_int(1, false).into(),
                        ],
                        "pad",
                    )
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                return Ok((r.into(), RType::Str));
            }
            (RType::Str, "to_float") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &base_ty)?;
                let out = self
                    .entry_alloca(self.ctx.f64_type().into(), "tf.out")?;
                let f = self.ensure_function(
                    "aegis_str_to_float",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let ok = self
                    .builder
                    .build_call(f, &[p.into(), out.into()], "tf.ok")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let okb = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::NE,
                        ok,
                        self.ctx.i64_type().const_zero(),
                        "tf.okb",
                    )
                    .map_err(|e| e.to_string())?;
                let ok_slot = {
                    let fv = self
                        .builder
                        .build_load(self.ctx.f64_type(), out, "tf.v")
                        .map_err(|e| e.to_string())?
                        .into_float_value();
                    self.builder
                        .build_bit_cast(fv, self.ctx.i64_type(), "tf.bits")
                        .map_err(|e| e.to_string())?
                        .into_int_value()
                };
                let err_s = self.string_ptr("invalid float literal");
                let err_slot = self
                    .builder
                    .build_ptr_to_int(err_s, self.ctx.i64_type(), "tf.err")
                    .map_err(|e| e.to_string())?;
                let slot = self
                    .builder
                    .build_select::<inkwell::values::IntValue<'ctx>, inkwell::values::IntValue<'ctx>>(
                        okb,
                        ok_slot,
                        err_slot,
                        "tf.slot",
                    )
                    .map_err(|e| e.to_string())?;
                let wrapper = self
                    .ctx
                    .struct_type(&[self.ctx.bool_type().into(), self.ctx.i64_type().into()], false);
                let mut agg = wrapper.const_zero();
                agg = self
                    .insert_struct(agg, okb.into(), 0)?
                    .into_struct_value();
                agg = self
                    .insert_struct(agg, slot.into(), 1)?
                    .into_struct_value();
                let agg: BasicValueEnum<'ctx> = agg.into();
                return Ok((
                    agg,
                    RType::Result(Box::new(RType::Float), Box::new(RType::Str)),
                ));
            }
            (RType::Str, "to_int") => {
                let p = self.method_self_value(&tmp_self, base_ptr, &base_ty)?;
                let out = self.entry_alloca(self.ctx.i64_type().into(), "ti.out")?;
                let f = self.ensure_function("aegis_str_to_int", vec![self.ctx.ptr_type(AddressSpace::default()).into(), self.ctx.ptr_type(AddressSpace::default()).into()], Some(self.ctx.i64_type().into()))?;
                let ok = self.builder.build_call(f, &[p.into(), out.into()], "ti.ok").map_err(|e| e.to_string())?.try_as_basic_value().unwrap_basic().into_int_value();
                let okb = self.builder.build_int_compare(inkwell::IntPredicate::NE, ok, self.ctx.i64_type().const_zero(), "ti.okb").map_err(|e| e.to_string())?;
                let ok_slot = self.builder.build_load(self.ctx.i64_type(), out, "ti.v").map_err(|e| e.to_string())?.into_int_value();
                let err_s = self.string_ptr("invalid int");
                let err_slot = self.builder.build_ptr_to_int(err_s, self.ctx.i64_type(), "ti.err").map_err(|e| e.to_string())?;
                let slot = self.builder.build_select::<inkwell::values::IntValue<'ctx>, inkwell::values::IntValue<'ctx>>(okb, ok_slot, err_slot, "ti.slot").map_err(|e| e.to_string())?;
                let wrapper = self.ctx.struct_type(&[self.ctx.bool_type().into(), self.ctx.i64_type().into()], false);
                let mut agg = wrapper.const_zero();
                agg = self.insert_struct(agg, okb.into(), 0)?.into_struct_value();
                agg = self.insert_struct(agg, slot.into(), 1)?.into_struct_value();
                let agg: BasicValueEnum<'ctx> = agg.into();
                return Ok((agg, RType::Result(Box::new(RType::Int), Box::new(RType::Str))));
            }
            (RType::List(_), "length") => {
                let lv = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "l")
                    .map_err(|e| e.to_string())?;
                let runtime = self
                    .builder
                    .build_extract_value(lv.into_struct_value(), 1, "l.rt")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let f = self.ensure_function(
                    "aegis_list_len",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[runtime.into()], "len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Int));
            }
            (RType::List(elem), "get") => {
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: get needs one argument"));
                };
                let lv = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "l")
                    .map_err(|e| e.to_string())?;
                let runtime = self
                    .builder
                    .build_extract_value(lv.into_struct_value(), 1, "l.rt")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let (idx, it) = self.lower_expr(arg)?;
                if it != RType::Int {
                    return Err(format!("codegen: list get index must be Int, got {:?}", it));
                }
                let slot = self.entry_alloca(self.ctx.i64_type().into(), "get.slot")?;
                let f = self.ensure_function(
                    "aegis_list_try_get",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        self.ctx.i64_type().into(),
                        slot.get_type().into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let found = self
                    .builder
                    .build_call(f, &[runtime.into(), idx.into_int_value().into(), slot.into()], "get")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let raw = self
                    .builder
                    .build_load(self.ctx.i64_type(), slot, "get.raw")
                    .map_err(|e| e.to_string())?;
                let payload = self.to_slot64(raw, &elem)?;
                let tag = self
                    .builder
                    .build_int_compare(IntPredicate::NE, found, found.get_type().const_zero(), "get.tag")
                    .map_err(|e| e.to_string())?;
                let wrapper = self
                    .ctx
                    .struct_type(&[self.ctx.bool_type().into(), self.ctx.i64_type().into()], false);
                let mut agg = wrapper.const_zero();
                agg = self.insert_struct(agg, tag.into(), 0)?.into_struct_value();
                agg = self.insert_struct(agg, payload.into(), 1)?.into_struct_value();
                return Ok((agg.into(), RType::Option(elem.clone())));
            }
            (RType::List(elem), "append") => {
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: append needs one argument"));
                };
                let lv = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "l")
                    .map_err(|e| e.to_string())?;
                let runtime = self
                    .builder
                    .build_extract_value(lv.into_struct_value(), 1, "l.rt")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let (av, art) = self.lower_expr(arg)?;
                if art != *elem {
                    return Err(format!(
                        "codegen: append type mismatch ({:?} vs {:?})",
                        art, elem
                    ));
                }
                let sv = if Self::container_ty(&art) && self.expr_fresh_or_promoted(arg) {
                    self.container_to_slot64_noretain(av, &art)?
                } else {
                    self.to_slot64(av, &art)?
                };
                let f = self.ensure_function(
                    "aegis_list_append",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        sv.get_type().into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[runtime.into(), sv.into()], "append")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Int));
            }
            (RType::List(elem), "pop") if args.is_empty() => {
                let lv = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "l")
                    .map_err(|e| e.to_string())?;
                let runtime = self
                    .builder
                    .build_extract_value(lv.into_struct_value(), 1, "l.rt")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let f = self.ensure_function(
                    "aegis_list_pop",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[runtime.into()], "pop")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                let v = self.from_slot64(r, &*elem)?;
                return Ok((v, (*elem).clone()));
            }
            (RType::List(elem), "contains") => {
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: contains needs one argument"));
                };
                let lv = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "l")
                    .map_err(|e| e.to_string())?;
                let runtime = self
                    .builder
                    .build_extract_value(lv.into_struct_value(), 1, "l.rt")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let (av, art) = self.lower_expr(arg)?;
                if art != *elem {
                    return Err(format!(
                        "codegen: contains type mismatch ({:?} vs {:?})",
                        art, elem
                    ));
                }
                let sv = self.to_slot64(av, &art)?;
                let contains_fn = if matches!(elem.as_ref(), RType::Str) {
                    "aegis_list_contains_str"
                } else {
                    "aegis_list_contains"
                };
                let f = self.ensure_function(
                    contains_fn,
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        sv.get_type().into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[runtime.into(), sv.into()], "contains")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                let b = self
                    .builder
                    .build_int_truncate(r.into_int_value(), self.ctx.bool_type(), "b")
                    .map_err(|e| e.to_string())?;
                return Ok((b.into(), RType::Bool));
            }
            (RType::List(elem), "index_of") => {
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: index_of needs one argument"));
                };
                let lv = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "l")
                    .map_err(|e| e.to_string())?;
                let runtime = self
                    .builder
                    .build_extract_value(lv.into_struct_value(), 1, "l.rt")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let (av, art) = self.lower_expr(arg)?;
                if art != *elem {
                    return Err(format!(
                        "codegen: index_of type mismatch ({:?} vs {:?})",
                        art, elem
                    ));
                }
                let sv = self.to_slot64(av, &art)?;
                let index_of_fn = if matches!(elem.as_ref(), RType::Str) {
                    "aegis_list_index_of_str"
                } else {
                    "aegis_list_index_of"
                };
                let f = self.ensure_function(
                    index_of_fn,
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        sv.get_type().into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[runtime.into(), sv.into()], "index_of")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Int));
            }
            (RType::List(elem), "reverse") => {
                let lv = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "l")
                    .map_err(|e| e.to_string())?;
                let runtime = self
                    .builder
                    .build_extract_value(lv.into_struct_value(), 1, "l.rt")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let len = self
                    .builder
                    .build_extract_value(lv.into_struct_value(), 0, "l.len")
                    .map_err(|e| e.to_string())?
                    .into_int_value();
                let f = self.ensure_function(
                    "aegis_list_reverse",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let handle = self
                    .builder
                    .build_call(f, &[runtime.into()], "reverse")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                let v = self.make_list_value(handle, len, &elem)?;
                return Ok((v, RType::List(elem)));
            }
            (RType::List(elem), "dedupe") => {
                let lv = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "l")
                    .map_err(|e| e.to_string())?;
                let runtime = self
                    .builder
                    .build_extract_value(lv.into_struct_value(), 1, "l.rt")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let dedupe_fn = if matches!(elem.as_ref(), RType::Str) {
                    "aegis_list_dedupe_str"
                } else {
                    "aegis_list_dedupe"
                };
                let f = self.ensure_function(
                    dedupe_fn,
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let handle = self
                    .builder
                    .build_call(f, &[runtime.into()], "dedupe")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                let lenf = self.ensure_function(
                    "aegis_list_len",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.i64_type().into()),
                )?;
                let len = self
                    .builder
                    .build_call(lenf, &[handle.into()], "dedupe.len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let v = self.make_list_value(handle, len, &elem)?;
                return Ok((v, RType::List(elem)));
            }
            (RType::List(elem), "slice") => {
                let lv = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "l")
                    .map_err(|e| e.to_string())?;
                let runtime = self
                    .builder
                    .build_extract_value(lv.into_struct_value(), 1, "l.rt")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let (Some(sarg), Some(ea)) = (args.first(), args.get(1)) else {
                    return Err(String::from("codegen: slice needs two arguments"));
                };
                let (sv, st) = self.lower_expr(sarg)?;
                if st != RType::Int {
                    return Err(format!("codegen: slice bounds must be Ints, got {:?}", st));
                }
                let (ev, et) = self.lower_expr(ea)?;
                if et != RType::Int {
                    return Err(format!("codegen: slice bounds must be Ints, got {:?}", et));
                }
                let f = self.ensure_function(
                    "aegis_list_slice",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        self.ctx.i64_type().into(),
                        self.ctx.i64_type().into(),
                    ],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let handle = self
                    .builder
                    .build_call(
                        f,
                        &[runtime.into(), sv.into_int_value().into(), ev.into_int_value().into()],
                        "slice",
                    )
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                let lenf = self.ensure_function(
                    "aegis_list_len",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.i64_type().into()),
                )?;
                let len = self
                    .builder
                    .build_call(lenf, &[handle.into()], "slice.len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let v = self.make_list_value(handle, len, &elem)?;
                return Ok((v, RType::List(elem)));
            }
            (RType::List(elem), "map") => {
                return self.lower_hof_map(base_ptr, (*elem).clone(), args);
            }
            (RType::List(elem), "filter") => {
                return self.lower_hof_filter(base_ptr, (*elem).clone(), args);
            }
            (RType::List(elem), "fold") => {
                return self.lower_hof_fold(base_ptr, (*elem).clone(), args);
            }
            (RType::List(elem), "sort") => {
                return self.lower_hof_sort(base_ptr, (*elem).clone(), args);
            }
            (RType::List(elem), "join") if matches!(&*elem, RType::Str) => {
                let lv = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "l")
                    .map_err(|e| e.to_string())?;
                let runtime = self
                    .builder
                    .build_extract_value(lv.into_struct_value(), 1, "l.rt")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: join needs a separator argument"));
                };
                let (sv, st) = self.lower_expr(arg)?;
                if st != RType::Str {
                    return Err(format!("codegen: join separator must be a String, got {:?}", st));
                }
                let f = self.ensure_function(
                    "aegis_list_join",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                    ],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[runtime.into(), sv.into_pointer_value().into()], "join")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                return Ok((r.into(), RType::Str));
            }
            (RType::Map(_, _), "length") => {
                let mp = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "m")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let f = self.ensure_function(
                    "aegis_map_len",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[mp.into()], "len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Int));
            }
            (RType::Map(_, _), "contains") => {
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: contains needs one argument"));
                };
                let mp = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "m")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let (kind, a, b, _) = self.map_key_slot(arg)?;
                let f = self.ensure_function(
                    "aegis_map_contains",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        kind.get_type().into(),
                        a.get_type().into(),
                        b.get_type().into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[mp.into(), kind.into(), a.into(), b.into()], "contains")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                let b = self
                    .builder
                    .build_int_truncate(r.into_int_value(), self.ctx.bool_type(), "b")
                    .map_err(|e| e.to_string())?;
                return Ok((b.into(), RType::Bool));
            }
            (RType::Map(_, vty), "get") => {
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: get needs one argument"));
                };
                let mp = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "m")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let (kind, a, b, _) = self.map_key_slot(arg)?;
                let slot = self.entry_alloca(self.ctx.i64_type().into(), "get.slot")?;
                let f = self.ensure_function(
                    "aegis_map_try_get",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        kind.get_type().into(),
                        a.get_type().into(),
                        b.get_type().into(),
                        slot.get_type().into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let found = self
                    .builder
                    .build_call(f, &[mp.into(), kind.into(), a.into(), b.into(), slot.into()], "get")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let raw = self
                    .builder
                    .build_load(self.ctx.i64_type(), slot, "get.raw")
                    .map_err(|e| e.to_string())?;
                // The map stores slot-encoded values, so the loaded i64 is
                // already the Option payload (same as the m[k] index path).
                // Re-encoding it through to_slot64 would box a Named value a
                // second time and corrupt the payload.
                let payload = raw.into_int_value();
                let tag = self
                    .builder
                    .build_int_compare(IntPredicate::NE, found, found.get_type().const_zero(), "get.tag")
                    .map_err(|e| e.to_string())?;
                let wrapper = self
                    .ctx
                    .struct_type(&[self.ctx.bool_type().into(), self.ctx.i64_type().into()], false);
                let mut agg = wrapper.const_zero();
                agg = self.insert_struct(agg, tag.into(), 0)?.into_struct_value();
                agg = self.insert_struct(agg, payload.into(), 1)?.into_struct_value();
                return Ok((agg.into(), RType::Option(vty.clone())));
            }
            (RType::Map(_, vty), "insert") => {
                let (Some(karg), Some(varg)) = (args.first(), args.get(1)) else {
                    return Err(String::from("codegen: insert needs two arguments"));
                };
                let mp = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "m")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let (kind, a, b, _) = self.map_key_slot(karg)?;
                let (vv, vrt) = self.lower_expr(varg)?;
                if vrt != *vty {
                    return Err(format!(
                        "codegen: insert value type mismatch ({:?} vs {:?})",
                        vrt, vty
                    ));
                }
                let sv = if Self::container_ty(&vrt) && self.expr_fresh_or_promoted(varg) {
                    self.container_to_slot64_noretain(vv, &vrt)?
                } else {
                    self.to_slot64(vv, &vrt)?
                };
                let f = self.ensure_function(
                    "aegis_map_set",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        kind.get_type().into(),
                        a.get_type().into(),
                        b.get_type().into(),
                        sv.get_type().into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(
                        f,
                        &[mp.into(), kind.into(), a.into(), b.into(), sv.into()],
                        "insert",
                    )
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                return Ok((r, RType::Int));
            }
            (RType::Map(_, _), "remove") => {
                let Some(arg) = args.first() else {
                    return Err(String::from("codegen: remove needs one argument"));
                };
                let mp = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "m")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let (kind, a, b, _) = self.map_key_slot(arg)?;
                let f = self.ensure_function(
                    "aegis_map_remove",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        kind.get_type().into(),
                        a.get_type().into(),
                        b.get_type().into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[mp.into(), kind.into(), a.into(), b.into()], "remove")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                let b = self
                    .builder
                    .build_int_truncate(r.into_int_value(), self.ctx.bool_type(), "b")
                    .map_err(|e| e.to_string())?;
                return Ok((b.into(), RType::Bool));
            }
            (RType::Map(kty, _vty), "keys") => {
                let mp = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "m")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let f = self.ensure_function(
                    "aegis_map_keys",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let handle = self
                    .builder
                    .build_call(f, &[mp.into()], "keys")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                let lenf = self.ensure_function(
                    "aegis_list_len",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.i64_type().into()),
                )?;
                let len = self
                    .builder
                    .build_call(lenf, &[handle.into()], "keys.len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let v = self.make_list_value(handle, len, &kty)?;
                return Ok((v, RType::List(kty)));
            }
            (RType::Map(_kty, vty), "values") => {
                let mp = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "m")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let f = self.ensure_function(
                    "aegis_map_values",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let handle = self
                    .builder
                    .build_call(f, &[mp.into()], "values")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                let lenf = self.ensure_function(
                    "aegis_list_len",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.i64_type().into()),
                )?;
                let len = self
                    .builder
                    .build_call(lenf, &[handle.into()], "values.len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let v = self.make_list_value(handle, len, &vty)?;
                return Ok((v, RType::List(vty)));
            }
            (RType::Map(_kty, vty), "get_or") => {
                let (Some(karg), Some(darg)) = (args.first(), args.get(1)) else {
                    return Err(String::from("codegen: get_or needs two arguments"));
                };
                let mp = self
                    .builder
                    .build_load(self.basic_ty(&base_ty)?, base_ptr, "m")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let (kind, a, b, _) = self.map_key_slot(karg)?;
                let (dv, drt) = self.lower_expr(darg)?;
                // Allow an empty literal default to adopt the map's value type.
                let drt = if matches!(&drt, RType::List(e) if **e == RType::Empty) && matches!(&*vty, RType::List(_)) {
                    (*vty).clone()
                } else if matches!(&drt, RType::Map(k, v) if **k == RType::Any && **v == RType::Any) && matches!(&*vty, RType::Map(_, _)) {
                    (*vty).clone()
                } else {
                    drt
                };
                if drt != *vty {
                    return Err(format!(
                        "codegen: get_or default type mismatch ({:?} vs {:?})",
                        drt, vty
                    ));
                }
                let ds = self.to_slot64(dv, &drt)?;
                let f = self.ensure_function(
                    "aegis_map_get_or",
                    vec![
                        self.ctx.ptr_type(AddressSpace::default()).into(),
                        kind.get_type().into(),
                        a.get_type().into(),
                        b.get_type().into(),
                        ds.get_type().into(),
                    ],
                    Some(self.ctx.i64_type().into()),
                )?;
                let r = self
                    .builder
                    .build_call(
                        f,
                        &[mp.into(), kind.into(), a.into(), b.into(), ds.into()],
                        "get_or",
                    )
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                let v = self.from_slot64(r, &vty)?;
                return Ok((v, (*vty).clone()));
            }
            _ => {}
        }
        // L3: trait references - dynamic dispatch through vtable
        if let RType::TraitRef(trait_name) = &base_ty {
            return self.lower_trait_method_call(base, trait_name, name, args);
        }
        // Sealed builtin types resolve their impl methods by receiver type just
        // like structs do (Int -> "Int", Float -> "Float", String -> "String").
        let sname = match &base_ty {
            RType::Named(s) => s.clone(),
            RType::Int => "Int".to_string(),
            RType::Float => "Float".to_string(),
            RType::Str => "String".to_string(),
            _ => return Err(format!("codegen: method '{}' called on non-struct", name)),
        };
        let key = format!("{}::{}", sname, name);
        let fnv = self
            .method_fns
            .get(&key)
            .copied()
            .ok_or_else(|| format!("codegen: unknown method '{}::{}'", sname, name))?;
        let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
        // Builtin receivers pass `self` by value; struct receivers pass a
        // pointer to the pointee so methods can mutate their state.
        if matches!(&base_ty, RType::Int | RType::Float | RType::Str) {
            call_args.push(self.method_self_value(&tmp_self, base_ptr, &base_ty)?.into());
        } else {
            call_args.push(base_ptr.into());
        }
        let mut arg_temps: Vec<(BasicValueEnum<'ctx>, RType)> = Vec::new();
        for a in args {
            let v = self.lower_expr(a)?;
            if v.1 == RType::Empty {
                continue;
            }
            let fresh_container = Self::container_ty(&v.1) && self.expr_fresh_container(a);
            if let RType::List(_) = &v.1 {
                self.push_list_call_arg(&mut call_args, v.0)?;
            } else if let RType::TraitRef(_) = &v.1 {
                // L3: Trait references are passed as pointers to the { object_ptr, vtable_ptr } struct
                let trait_ref_ty = self.basic_ty(&v.1)?;
                let slot = self.entry_alloca(trait_ref_ty, "trait.arg")?;
                self.builder.build_store(slot, v.0).map_err(|e| e.to_string())?;
                call_args.push(slot.into());
            } else if let RType::Named(_) = &v.1 {
                // A struct argument crosses as a pointee pointer (the declared
                // parameter is `ptr`). A match-bound (`is_ref`) value lowers to
                // that pointer already (it *is* the box); a by-value struct
                // needs a temporary slot so the signature matches.
                match v.0 {
                    BasicValueEnum::PointerValue(p) => {
                        call_args.push(p.into());
                    }
                    _ => {
                        let slot = self.entry_alloca(self.basic_ty(&v.1)?, "struct.arg")?;
                        self.builder.build_store(slot, v.0).map_err(|e| e.to_string())?;
                        call_args.push(slot.into());
                    }
                }
            } else {
                call_args.push(v.0.into());
            }
            if fresh_container {
                arg_temps.push((v.0, v.1.clone()));
            }
        }
        let ret_rt = self.method_returns.get(&key).cloned().unwrap_or(None);
        match ret_rt {
            None | Some(RType::Empty) => {
                // void-returning method: still emit the call, discard the value
                self.builder
                    .build_call(fnv, &call_args, name)
                    .map_err(|e| e.to_string())?;
                for (v, rt) in arg_temps {
                    self.emit_release_temp(v, &rt)?;
                }
                Ok((self.ctx.i64_type().const_zero().into(), RType::Empty))
            }
            Some(rt) => {
                // Aggregate returns (Result/Option/struct) use the win64 sret
                // convention: a hidden out-pointer first argument, void return,
                // and the body stores the aggregate into it. Match that here.
                let is_agg = matches!(
                    rt,
                    RType::Result(_, _) | RType::Option(_) | RType::Named(_)
                );
                let v = if is_agg {
                    let slot_ty = self.basic_ty(&rt)?;
                    let slot = self.entry_alloca(slot_ty, "agg.ret")?;
                    let mut abi_args: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
                    abi_args.push(slot.into());
                    abi_args.extend(call_args);
                    self.builder
                        .build_call(fnv, &abi_args, name)
                        .map_err(|e| e.to_string())?;
                    self.builder
                        .build_load(slot_ty, slot, "agg.v")
                        .map_err(|e| e.to_string())?
                } else {
                    let r = self
                        .builder
                        .build_call(fnv, &call_args, name)
                        .map_err(|e| e.to_string())?;
                    r.try_as_basic_value().unwrap_basic()
                };
                for (tv, trt) in arg_temps {
                    self.emit_release_temp(tv, &trt)?;
                }
                Ok((v, rt))
            }
        }
    }

    /// L3: Lower a method call on a trait reference (dynamic dispatch).
    /// The trait reference is a struct { object_ptr, vtable_ptr }.
    /// We load the function pointer from the vtable and call it with the object pointer.
    fn lower_trait_method_call(
        &mut self,
        base: &Expr,
        trait_name: &str,
        method_name: &str,
        args: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        // Lower the trait reference expression
        let (trait_ref_val, trait_ref_ty) = self.lower_expr(base)?;

        // The trait reference might be a pointer (if it's a parameter) or a struct value
        let trait_ref_struct = if matches!(trait_ref_ty, RType::TraitRef(_)) {
            // Check if it's a pointer (parameter) or a struct value (local)
            if trait_ref_val.is_pointer_value() {
                // It's a pointer, load the struct
                let struct_ty = self.ctx.struct_type(&[
                    self.ctx.ptr_type(AddressSpace::default()).into(),
                    self.ctx.ptr_type(AddressSpace::default()).into(),
                ], false);
                self.builder.build_load(struct_ty, trait_ref_val.into_pointer_value(), "trait.ref")
                    .map_err(|e| e.to_string())?
                    .into_struct_value()
            } else {
                // It's already a struct value
                trait_ref_val.into_struct_value()
            }
        } else {
            return Err(format!("codegen: expected trait reference, got {:?}", trait_ref_ty));
        };

        // Extract object pointer and vtable pointer
        let object_ptr = self.builder.build_extract_value(trait_ref_struct, 0, "obj.ptr")
            .map_err(|e| e.to_string())?
            .into_pointer_value();
        let vtable_ptr = self.builder.build_extract_value(trait_ref_struct, 1, "vtable.ptr")
            .map_err(|e| e.to_string())?
            .into_pointer_value();

        // Get the trait's method list to find the method index
        let trait_methods = self.get_trait_methods(trait_name)?;
        let method_idx = trait_methods.iter().position(|m| m == method_name)
            .ok_or_else(|| format!("codegen: trait '{}' has no method '{}'", trait_name, method_name))?;

        // Get the vtable type
        let vtable_ty = *self.vtable_types.get(trait_name)
            .ok_or_else(|| format!("codegen: no vtable type for trait '{}'", trait_name))?;

        // Load the function pointer from the vtable
        let fn_ptr_ptr = self.builder.build_struct_gep(vtable_ty, vtable_ptr, method_idx as u32, "fn.ptr.ptr")
            .map_err(|e| e.to_string())?;
        let fn_ptr = self.builder.build_load(self.ctx.ptr_type(AddressSpace::default()), fn_ptr_ptr, "fn.ptr")
            .map_err(|e| e.to_string())?
            .into_pointer_value();

        // Get the method's function type from the concrete implementation
        // We need to find any implementation of this trait to get the function signature
        let trait_impls = self.analyzer.trait_impls();
        let impl_types = trait_impls.get(trait_name)
            .ok_or_else(|| format!("codegen: no implementations for trait '{}'", trait_name))?;
        let first_impl = impl_types.first()
            .ok_or_else(|| format!("codegen: trait '{}' has no implementations", trait_name))?;
        let method_key = format!("{}::{}", first_impl, method_name);
        let fnv = self.method_fns.get(&method_key)
            .ok_or_else(|| format!("codegen: unknown method '{}'", method_key))?;
        let fn_type = fnv.get_type();

        // Build the call arguments: object_ptr first, then the method arguments
        let mut call_args: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
        call_args.push(object_ptr.into());

        for a in args {
            let v = self.lower_expr(a)?;
            if v.1 == RType::Empty {
                continue;
            }
            if let RType::List(_) = &v.1 {
                self.push_list_call_arg(&mut call_args, v.0)?;
            } else {
                call_args.push(v.0.into());
            }
        }

        // Call the function pointer
        let ret_rt = self.method_returns.get(&method_key).cloned().unwrap_or(None);
        let result = self.builder.build_indirect_call(fn_type, fn_ptr, &call_args, "trait.call")
            .map_err(|e| e.to_string())?;

        match ret_rt {
            None => Ok((self.ctx.i64_type().const_zero().into(), RType::Empty)),
            Some(rt) => {
                let v = result.try_as_basic_value().unwrap_basic();
                Ok((v, rt))
            }
        }
    }

    fn lower_struct_init(
        &mut self,
        name: &str,
        fields: &[(String, Expr)],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let (sty, init_fields, state_idx) = {
            let l = self
                .layouts
                .get(name)
                .ok_or_else(|| format!("codegen: unknown struct '{}'", name))?;
            (l.ty, l.fields.clone(), l.state_idx)
        };
        let mut agg = sty.const_zero();
        let mut by_name: HashMap<&str, &Expr> = HashMap::new();
        for (fname, fexpr) in fields {
            by_name.insert(fname.as_str(), fexpr);
        }
        for (i, f) in init_fields.iter().enumerate() {
            if let Some(e) = by_name.get(f.name.as_str()) {
                let v = self.lower_expr(e)?;
                // The field outlives this expression, so it takes its own
                // reference to a container value. A fresh handle transfers
                // its reference to the field instead.
                if Self::container_ty(&f.ty) && !self.expr_fresh_container(e) {
                    self.arc_retain_value(v.0, &f.ty)?;
                }
                // A Named field is an owner too: a copied struct value takes
                // its own reference, a freshly constructed one hands over.
                let fresh_struct = matches!(e, Expr::StructInit(_, _))
                    || matches!(e, Expr::Call(c, _)
                        if matches!(c.as_ref(), Expr::Ident(n) if n.contains("::")));
                if matches!(f.ty, RType::Named(_)) && !fresh_struct {
                    self.retain_struct_value(v.0, &f.ty)?;
                }
                // A Named value may be a reference (pointer) to the struct -
                // e.g. a parameter, which the ABI passes by reference - but the
                // aggregate stores the struct inline, so load it first.
                let mut field_val = v.0;
                if matches!(f.ty, RType::Named(_)) && field_val.is_pointer_value() {
                    let want = sty.get_field_type_at_index(i as u32).ok_or_else(|| {
                        format!("codegen: missing field #{} of '{}'", i, name)
                    })?;
                    field_val = self
                        .builder
                        .build_load(want, field_val.into_pointer_value(), "field")
                        .map_err(|e| e.to_string())?;
                }
                self.set_literal_kinds(v.0, &f.ty, e)?;
                agg = self.insert_struct(agg, field_val, i as u32)?.into_struct_value();
            }
        }
        if let Some(si) = state_idx {
            agg = self.insert_struct(agg, self.ctx.i64_type().const_zero().into(), si)?.into_struct_value();
        }
        let agg: BasicValueEnum<'ctx> = agg.into();
        Ok((agg, RType::Named(name.to_string())))
    }

    /// L5b: `spawn Name { ... }` boxes the built aggregate and hands the block
    /// to the runtime, which takes an owned heap copy; the returned handle is
    /// the Actor[Name] value that event `send` cannot use.
    fn lower_spawn(
        &mut self,
        inner: &Expr,
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let Expr::StructInit(name, fields) = inner else {
            return Err(String::from("codegen: spawn requires an actor initializer"));
        };
        if !self.actor_types.contains(name) {
            return Err(format!(
                "codegen: cannot spawn non-actor '{}'",
                name
            ));
        }
        let sty = self.struct_ty(name)?;
        let (agg, _rt) = self.lower_struct_init(name, fields)?;
        let BasicValueEnum::StructValue(sv) = agg else {
            return Err(format!(
                "codegen: actor '{}' did not lower to a struct value",
                name
            ));
        };
        let box_ptr = self.entry_alloca(sty.into(), "actor_box")?;
        self.builder
            .build_store(box_ptr, sv)
            .map_err(|e| e.to_string())?;
        let i64t = self.ctx.i64_type();
        // sizeof(Name): `&((T*)0)[1]` â€” a single pointer-array index, valid
        // even against an as-yet-opaque struct type.
        let null_base = self.ctx.ptr_type(AddressSpace::default()).const_null();
        let gep = unsafe {
            self.builder.build_gep(
                sty,
                null_base,
                &[i64t.const_int(1, false)],
                "size_gep",
            )
        }
        .map_err(|e| e.to_string())?;
        let size = self
            .builder
            .build_ptr_to_int(gep, i64t, "sizeof")
            .map_err(|e| e.to_string())?;
        let spawn = self.ensure_function(
            "aegis_actor_spawn",
            vec![self.ctx.ptr_type(AddressSpace::default()).into(), i64t.into()],
            Some(i64t.into()),
        )?;
        let handle = self
            .builder
            .build_call(
                spawn,
                &[box_ptr.into(), size.into()],
                "actor_handle",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic();
        Ok((handle, RType::Actor(name.to_string())))
    }
    fn lower_send(&mut self, args: &[Expr]) -> Result<BasicValueEnum<'ctx>, String> {
        if args.len() != 2 {
            return Err(format!(
                "codegen: send takes exactly two arguments, got {}",
                args.len()
            ));
        }
        let (handle, hrt) = self.lower_expr(&args[0])?;
        let RType::Actor(actor) = &hrt else {
            return Err(format!(
                "codegen: send first argument must be an actor handle, got {:?}",
                describe_rt(&hrt)
            ));
        };
        let target = match handle {
            BasicValueEnum::IntValue(iv) => iv,
            _ => return Err(String::from("codegen: actor handle is not an Int")),
        };
        let (name, ev_args) = match &args[1] {
            Expr::Call(callee, a) => {
                let Expr::Ident(n) = &**callee else {
                    return Err(String::from("codegen: send requires a named event call"));
                };
                (n.clone(), a)
            }
            _ => return Err(String::from("codegen: send requires a named event call")),
        };
        match self.event_actors.get(&name) {
            Some(owner) if *owner == *actor => {}
            Some(owner) => {
                return Err(format!(
                    "codegen: '{}' is a message of actor '{}', but this handle is for '{}'",
                    name, owner, actor
                ));
            }
            None => {
                return Err(format!(
                    "codegen: '{}' is not an actor message",
                    name
                ));
            }
        }
        let mut arg_vals = Vec::new();
        for a in ev_args {
            let (v, rt) = self.lower_expr(a)?;
            arg_vals.push((v, rt));
        }
        self.lower_emit_async(&name, &arg_vals, None, Some(target))?;
        Ok(self.ctx.bool_type().const_int(1, false).into())
    }

    fn lower_thread_spawn(&mut self, args: &[Expr]) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        if args.len() != 1 {
            return Err(format!(
                "codegen: thread_spawn takes one closure argument, got {}",
                args.len()
            ));
        }
        let (cv, crt) = self.lower_expr(&args[0])?;
        let RType::Func(_, _) = crt else {
            return Err(format!(
                "codegen: thread_spawn requires a closure, got {:?}",
                describe_rt(&crt)
            ));
        };
        let ptr_ty = self.ctx.ptr_type(AddressSpace::default());
        let i64t = self.ctx.i64_type();
        let env_ptr = match cv {
            BasicValueEnum::PointerValue(p) => p,
            BasicValueEnum::IntValue(iv) => self
                .builder
                .build_int_to_ptr(iv, ptr_ty, "tsp")
                .map_err(|e| e.to_string())?,
            _ => return Err(String::from("codegen: thread_spawn closure is not a pointer")),
        };
        let tramp = self
            .module
            .get_function("aegis_thread_entry")
            .ok_or(String::from("codegen: missing thread trampoline"))?;
        let spawn_fn = self.ensure_function(
            "aegis_thread_spawn",
            vec![ptr_ty.into(), ptr_ty.into()],
            Some(i64t.into()),
        )?;
        let spawned = self
            .builder
            .build_call(
                spawn_fn,
                &[tramp.as_global_value().as_pointer_value().into(), env_ptr.into()],
                "thread_spawn",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic();
        // `aegis_thread_spawn` retains the env for the spawned thread; a
        // fresh closure passed inline owns a caller reference nothing else
        // will release.
        if self.expr_fresh_container(&args[0]) {
            let release = self.container_release_fn(&crt)?;
            self.builder
                .build_call(release, &[env_ptr.into()], "")
                .map_err(|e| e.to_string())?;
        }
        Ok((spawned, RType::Int))
    }

    fn lower_io_watch(&mut self, args: &[Expr]) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        if args.len() != 3 {
            return Err(format!("codegen: io_watch takes 3 args, got {}", args.len()));
        }
        // arg0: handle
        let (hv, _) = self.lower_expr(&args[0])?;
        let ptr_ty = self.ctx.ptr_type(AddressSpace::default());
        let handle_ptr = match hv {
            BasicValueEnum::PointerValue(p) => p,
            BasicValueEnum::IntValue(iv) => self.builder.build_int_to_ptr(iv, ptr_ty, "iow").map_err(|e| e.to_string())?,
            _ => return Err(String::from("codegen: io_watch handle is not a pointer")),
        };
        // arg1: events int
        let (ev, _) = self.lower_expr(&args[1])?;
        let ev_i = match ev {
            BasicValueEnum::IntValue(iv) => iv,
            _ => return Err(String::from("codegen: io_watch events must be Int")),
        };
        // arg2: closure
        let (cv, crt) = self.lower_expr(&args[2])?;
        let RType::Func(_, _) = crt else {
            return Err(format!("codegen: io_watch requires a closure, got {:?}", describe_rt(&crt)));
        };
        let i64t = self.ctx.i64_type();
        let env_ptr = match cv {
            BasicValueEnum::PointerValue(p) => p,
            BasicValueEnum::IntValue(iv) => self.builder.build_int_to_ptr(iv, ptr_ty, "iowe").map_err(|e| e.to_string())?,
            _ => return Err(String::from("codegen: io_watch closure is not a pointer")),
        };
        let tramp = self.module.get_function("aegis_thread_entry")
            .ok_or(String::from("codegen: missing thread trampoline"))?;
        let watch_fn = self.ensure_function(
            "aegis_io_watch",
            vec![ptr_ty.into(), i64t.into(), ptr_ty.into(), ptr_ty.into()],
            Some(i64t.into()),
        )?;
        let r = self.builder.build_call(
            watch_fn,
            &[
                handle_ptr.into(),
                ev_i.into(),
                tramp.as_global_value().as_pointer_value().into(),
                env_ptr.into(),
            ],
            "io_watch",
        ).map_err(|e| e.to_string())?
         .try_as_basic_value().unwrap_basic();
        Ok((r, RType::Int))
    }

    fn lower_io_unwatch(&mut self, args: &[Expr]) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        if args.len() != 1 { return Err(format!("codegen: io_unwatch takes 1 arg, got {}", args.len())); }
        let (hv, _) = self.lower_expr(&args[0])?;
        let ptr_ty = self.ctx.ptr_type(AddressSpace::default());
        let handle_ptr = match hv {
            BasicValueEnum::PointerValue(p) => p,
            BasicValueEnum::IntValue(iv) => self.builder.build_int_to_ptr(iv, ptr_ty, "iou").map_err(|e| e.to_string())?,
            _ => return Err(String::from("codegen: io_unwatch handle is not a pointer")),
        };
        let i64t = self.ctx.i64_type();
        let unwatch_fn = self.ensure_function(
            "aegis_io_unwatch",
            vec![ptr_ty.into()],
            Some(i64t.into()),
        )?;
        let r = self.builder.build_call(unwatch_fn, &[handle_ptr.into()], "io_unwatch")
            .map_err(|e| e.to_string())?
            .try_as_basic_value().unwrap_basic();
        Ok((r, RType::Empty))
    }

    fn insert_struct<AV: AggregateValue<'ctx>>(
        &self,
        agg: AV,
        val: BasicValueEnum<'ctx>,
        idx: u32,
    ) -> Result<AggregateValueEnum<'ctx>, String> {
        self.builder
            .build_insert_value(agg, val, idx, "")
            .map_err(|e| e.to_string())
    }

    /// A List[T] value is `{ i64 len, ptr runtime }`. The runtime handle is
    /// the `aegis_list` bookkeeping struct; slide 0 is a best-effort length
    /// mirror. All reads go through the runtime hooks.
    fn lower_list_literal(
        &mut self,
        items: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let lowered: Vec<(BasicValueEnum<'ctx>, RType)> = items
            .iter()
            .map(|e| self.lower_expr(e))
            .collect::<Result<_, _>>()?;
        let elem_rt = match lowered.first() {
            Some((_, rt)) => rt.clone(),
            None => RType::Empty,
        };
        for (_, rt) in &lowered {
            if *rt != elem_rt {
                return Err(format!(
                    "codegen: heterogeneous list ({:?} vs {:?})",
                    elem_rt, rt
                ));
            }
        }
        let list_rt = RType::List(Box::new(elem_rt));
        let wrapper = self.basic_ty(&list_rt)?;
        let i64t = self.ctx.i64_type();
        let alloc = self.ensure_function(
            "aegis_list_alloc_typed",
            vec![i64t.into(), i64t.into()],
            Some(self.ctx.ptr_type(AddressSpace::default()).into()),
        )?;
        let n = i64t.const_int(items.len() as u64, false);
        let elem_kind = match &list_rt { RType::List(e) => Self::slot_kind(e), _ => 0 };
        let kind = i64t.const_int(elem_kind as u64, false);
        let runtime = self
            .builder
            .build_call(alloc, &[n.into(), kind.into()], "list.alloc")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_pointer_value();
        let mut agg = wrapper.const_zero().into_struct_value();
        agg = self.insert_struct(agg, n.into(), 0)?.into_struct_value();
        agg = self.insert_struct(agg, runtime.into(), 1)?.into_struct_value();
        let set = self.ensure_function(
            "aegis_list_set",
            vec![
                self.ctx.ptr_type(AddressSpace::default()).into(),
                i64t.into(),
                i64t.into(),
            ],
            None,
        )?;
        for (i, (v, rt)) in lowered.iter().enumerate() {
            let fresh = Self::container_ty(rt) && self.expr_fresh_container(&items[i]);
            let sv = self.slot_for_store(*v, rt, fresh)?;
            let idx = i64t.const_int(i as u64, false);
            self.builder
                .build_call(set, &[runtime.into(), idx.into(), sv.into()], "list.set")
                .map_err(|e| e.to_string())?;
        }
        Ok((agg.into(), list_rt))
    }

    /// A `Map[K, V]` value is a single pointer to an `aegis_map`. Keys are
    /// slot-encoded as `{ i64 kind, i64 a, i64 b }` (kind: 1=Int, 2=Bool,
    /// 3=Str with `a`=aegis_str* and `b`=byte length).
    fn map_key_slot(
        &mut self,
        key: &Expr,
    ) -> Result<(IntValue<'ctx>, IntValue<'ctx>, IntValue<'ctx>, RType), String> {
        let (kv, krt) = self.lower_expr(key)?;
        let i64t = self.ctx.i64_type();
        Ok(match krt {
            RType::Int => (
                i64t.const_int(1, false),
                kv.into_int_value(),
                i64t.const_zero(),
                krt,
            ),
            RType::Bool => (
                i64t.const_int(2, false),
                self.builder
                    .build_int_z_extend(kv.into_int_value(), i64t, "k.bool")
                    .map_err(|e| e.to_string())?,
                i64t.const_zero(),
                krt,
            ),
            RType::Str => {
                let p = kv.into_pointer_value();
                let len = self.ensure_function(
                    "aegis_str_len",
                    vec![self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(i64t.into()),
                )?;
                let blen = self
                    .builder
                    .build_call(len, &[p.into()], "kstr.len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                let pv = self
                    .builder
                    .build_ptr_to_int(p, i64t, "kstr.ptr")
                    .map_err(|e| e.to_string())?;
                (i64t.const_int(3, false), pv, blen.into_int_value(), krt)
            }
            other => {
                return Err(format!(
                    "codegen: key type {:?} not supported (Int, Bool, String)",
                    other
                ))
            }
        })
    }

    fn lower_map_literal(
        &mut self,
        kvs: &[(Expr, Expr)],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let i64t = self.ctx.i64_type();
        let alloc = self.ensure_function(
            "aegis_map_alloc",
            vec![i64t.into()],
            Some(self.ctx.ptr_type(AddressSpace::default()).into()),
        )?;
        let n = i64t.const_int(kvs.len() as u64, false);
        let runtime = self
            .builder
            .build_call(alloc, &[n.into()], "map.alloc")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_pointer_value();
        let mut lowered: Vec<(
            IntValue<'ctx>,
            IntValue<'ctx>,
            IntValue<'ctx>,
            RType,
            IntValue<'ctx>,
            RType,
        )> = Vec::new();
        for (k, v) in kvs {
            let (kind, a, b, krt) = self.map_key_slot(k)?;
            let (vv, vrt) = self.lower_expr(v)?;
            let fresh = Self::container_ty(&vrt) && self.expr_fresh_container(v);
            let sv = self.slot_for_store(vv, &vrt, fresh)?;
            lowered.push((kind, a, b, krt, sv, vrt));
        }
        let kt = lowered
            .first()
            .map(|(_, _, _, krt, _, _)| krt.clone())
            .unwrap_or(RType::Any);
        let vt = lowered
            .first()
            .map(|(_, _, _, _, _, vrt)| vrt.clone())
            .unwrap_or(RType::Any);
        let set_kind = self.ensure_function(
            "aegis_map_set_kind",
            vec![self.ctx.ptr_type(AddressSpace::default()).into(), i64t.into(), i64t.into()],
            None,
        )?;
        let kk = i64t.const_int(Self::slot_kind(&kt) as u64, false);
        let vk = i64t.const_int(Self::slot_kind(&vt) as u64, false);
        self.builder
            .build_call(set_kind, &[runtime.into(), kk.into(), vk.into()], "map.kind")
            .map_err(|e| e.to_string())?;
        let set = self.ensure_function(
            "aegis_map_set",
            vec![
                self.ctx.ptr_type(AddressSpace::default()).into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
            ],
            Some(i64t.into()),
        )?;
        for (kind, a, b, _, sv, _) in &lowered {
            self.builder
                .build_call(set, &[runtime.into(), (*kind).into(), (*a).into(), (*b).into(), (*sv).into()], "map.set")
                .map_err(|e| e.to_string())?;
        }
        let map_rt = RType::Map(Box::new(kt), Box::new(vt));
        Ok((runtime.into(), map_rt))
    }

    /// Coerce any slot-encodable value into an i64 slot (pointer slots use
    /// their address bits, Bool is zero-extended, Float keeps its bit pattern).
    fn to_slot64(
        &mut self,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
    ) -> Result<IntValue<'ctx>, String> {
        // A slot is read back long after this frame returns (enum box, container
        // element, struct field, closure capture, event payload), so it takes
        // its own reference to the handle. Without this the owning local's
        // release at `return` drops rc to zero and the slot dangles.
        if matches!(rt, RType::List(_) | RType::Map(_, _) | RType::Func(_, _)) {
            self.arc_retain_value(v, rt)?;
        }
        let i64t = self.ctx.i64_type();
        Ok(match (rt, v) {
            (RType::Int, BasicValueEnum::IntValue(i)) => i,
            // I1: sized signed ints sign-extend into the i64 slot, unsigned
            // zero-extend, so the stored slot is the value.
            (RType::I8 | RType::I16 | RType::I32, BasicValueEnum::IntValue(i)) => self
                .builder
                .build_int_s_extend(i, i64t, "sext")
                .map_err(|e| e.to_string())?,
            (RType::U8 | RType::U16 | RType::U32 | RType::U64, BasicValueEnum::IntValue(i)) => {
                if v.get_type() == i64t.into() {
                    i
                } else {
                    self.builder
                        .build_int_z_extend(i, i64t, "zext")
                        .map_err(|e| e.to_string())?
                }
            }
            (RType::F32, BasicValueEnum::FloatValue(f)) => {
                let f64 = self
                    .builder
                    .build_float_ext(f, self.ctx.f64_type(), "fpext")
                    .map_err(|e| e.to_string())?;
                self.builder
                    .build_bit_cast(f64, i64t, "bits")
                    .map_err(|e| e.to_string())?
                    .into_int_value()
            }
            (RType::Bool, BasicValueEnum::IntValue(i)) => self
                .builder
                .build_int_z_extend(i, i64t, "wid")
                .map_err(|e| e.to_string())?,
            (RType::Float, BasicValueEnum::FloatValue(f)) => self
                .builder
                .build_bit_cast(f, i64t, "bits")
                .map_err(|e| e.to_string())?
                .into_int_value(),
            // I2: a Handle is one pointer wide, so it slots into the i64 box
            // payload (Option[Handle[T]] / event slots) exactly like a Str.
            (RType::Str | RType::List(_) | RType::Map(_, _) | RType::Func(_, _) | RType::Handle(_), BasicValueEnum::PointerValue(p)) => {
                self.builder
                    .build_ptr_to_int(p, i64t, "slot")
                    .map_err(|e| e.to_string())?
            }
            // A compiled List value is {len, handle}; the slot is its handle.
            (RType::List(_), BasicValueEnum::StructValue(sv)) => {
                let p = self
                    .builder
                    .build_extract_value(sv, 1, "l.slot")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                self.builder
                    .build_ptr_to_int(p, i64t, "slot")
                    .map_err(|e| e.to_string())?
            }
            // L5b: actor handle ids pass through verbatim.
            (RType::Actor(_), BasicValueEnum::IntValue(i)) => i,
            (RType::Any, BasicValueEnum::IntValue(i)) => i,
            (RType::Any, BasicValueEnum::FloatValue(f)) => self
                .builder
                .build_bit_cast(f, i64t, "af")
                .map_err(|e| e.to_string())?
                .into_int_value(),
            (RType::Any, BasicValueEnum::PointerValue(p)) => self
                .builder
                .build_ptr_to_int(p, i64t, "ap")
                .map_err(|e| e.to_string())?,
            (RType::Empty | RType::Error, _) => i64t.const_zero(),
            // L7b: enum values are heap-boxed so the box outlives the source
            // frame (container slots are read back long after the builder
            // returns). The box is a plain malloc'd blob sized for the
            // {disc, p0..p3} enum struct (5 x i64).
            (RType::Named(n), v) if self.enums.contains_key(n) => {
                let bt = self.basic_ty(&RType::Named(n.clone()))?;
                let src = match v {
                    BasicValueEnum::PointerValue(p) => self
                        .builder
                        .build_load(bt, p, "nbox")
                        .map_err(|e| e.to_string())?,
                    sv => sv,
                };
                let (drop, copy) = self.box_glue(&RType::Named(n.clone()))?;
                let box_f = self.ensure_function(
                    "aegis_box_alloc",
                    vec![i64t.into(), self.ctx.ptr_type(AddressSpace::default()).into(), self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let box_p = self
                    .builder
                    .build_call(box_f, &[i64t.const_int(40, false).into(), drop.into(), copy.into()], "box")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                self.builder.build_store(box_p, src).map_err(|e| e.to_string())?;
                self.retain_box_payload(&RType::Named(n.clone()), box_p)?;
                self.builder
                    .build_ptr_to_int(box_p, i64t, "slot")
                    .map_err(|e| e.to_string())?
            }
            (RType::Named(n), BasicValueEnum::PointerValue(p)) => {
                // A Named pointer may be a stack reference (a parameter, a
                // literal temporary) that dies with its frame. The slot must
                // own heap storage, so copy the pointee into a box exactly
                // like a struct value - borrowing it would dangle.
                let sty = self.struct_ty(n)?;
                let src = self.builder.build_load(sty, p, "nref").map_err(|e| e.to_string())?;
                let size = sty.size_of().unwrap_or_else(|| i64t.const_zero());
                let (drop, copy) = self.box_glue(&RType::Named(n.clone()))?;
                let box_f = self.ensure_function(
                    "aegis_box_alloc",
                    vec![i64t.into(), self.ctx.ptr_type(AddressSpace::default()).into(), self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let raw = self
                    .builder
                    .build_call(box_f, &[size.into(), drop.into(), copy.into()], "box")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                let box_ptr = self
                    .builder
                    .build_pointer_cast(raw, self.ctx.ptr_type(AddressSpace::default()), "sbox")
                    .map_err(|e| e.to_string())?;
                self.builder.build_store(box_ptr, src).map_err(|e| e.to_string())?;
                self.retain_box_payload(&RType::Named(n.clone()), box_ptr)?;
                self.builder
                    .build_ptr_to_int(box_ptr, i64t, "slot")
                    .map_err(|e| e.to_string())?
            }
            // A struct value is heap-boxed so the box outlives the source
            // frame: a slot is read back long after the builder returns (a
            // Result/Option payload, a container element, an event argument),
            // and a stack alloca would dangle once the frame is gone.
            (RType::Named(n), BasicValueEnum::StructValue(sv)) => {
                let sty = self.struct_ty(n)?;
                let size = sty.size_of().unwrap_or_else(|| i64t.const_zero());
                let (drop, copy) = self.box_glue(&RType::Named(n.clone()))?;
                let box_f = self.ensure_function(
                    "aegis_box_alloc",
                    vec![i64t.into(), self.ctx.ptr_type(AddressSpace::default()).into(), self.ctx.ptr_type(AddressSpace::default()).into()],
                    Some(self.ctx.ptr_type(AddressSpace::default()).into()),
                )?;
                let raw = self
                    .builder
                    .build_call(box_f, &[size.into(), drop.into(), copy.into()], "box")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                let box_ptr = self
                    .builder
                    .build_pointer_cast(raw, self.ctx.ptr_type(AddressSpace::default()), "sbox")
                    .map_err(|e| e.to_string())?;
                self.builder.build_store(box_ptr, sv).map_err(|e| e.to_string())?;
                self.retain_box_payload(&RType::Named(n.clone()), box_ptr)?;
                self.builder
                    .build_ptr_to_int(box_ptr, i64t, "slot")
                    .map_err(|e| e.to_string())?
            }
            (rt @ (RType::Result(_, _) | RType::Option(_)), BasicValueEnum::StructValue(sv)) => {
                let _ = rt;
                let aty = self
                    .ctx
                    .struct_type(&[self.ctx.bool_type().into(), i64t.into()], false);
                let box_ptr = self.entry_alloca(aty.into(), "wbox")?;
                self.builder.build_store(box_ptr, sv).map_err(|e| e.to_string())?;
                self.builder
                    .build_ptr_to_int(box_ptr, i64t, "slot")
                    .map_err(|e| e.to_string())?
            }
            other => {
                return Err(format!(
                    "codegen: cannot slot {:?} ({})",
                    other.0,
                    other.1.get_type()
                ))
            }
        })
    }

    /// Convert a loaded i64 slot back to the element's native value.
    fn from_slot64(
        &mut self,
        v: BasicValueEnum<'ctx>,
        rt: &RType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let v = v.into_int_value();
        Ok(match rt {
            RType::Int => v.into(),
            RType::I8 | RType::I16 | RType::I32 | RType::U8 | RType::U16 | RType::U32
            | RType::U64 => {
                // Truncate the widened slot back to the native width (U64's
                // native type is already i64, so it passes through).
                let target = self.basic_ty(rt)?;
                if target == v.get_type().into() {
                    v.into()
                } else {
                    let t = target.into_int_type();
                    let tr = self
                        .builder
                        .build_int_truncate(v, t, "trunc")
                        .map_err(|e| e.to_string())?;
                    tr.into()
                }
            }
            RType::F32 => {
                let f64 = self
                    .builder
                    .build_bit_cast(v, self.ctx.f64_type(), "f")
                    .map_err(|e| e.to_string())?;
                let f32 = self
                    .builder
                    .build_float_trunc(f64.into_float_value(), self.ctx.f32_type(), "fptrunc")
                    .map_err(|e| e.to_string())?;
                f32.into()
            }
            RType::Float => {
                let f = self
                    .builder
                    .build_bit_cast(v, self.ctx.f64_type(), "f")
                    .map_err(|e| e.to_string())?;
                f.into()
            }
            RType::Bool => {
                let b = self
                    .builder
                    .build_int_truncate(v, self.ctx.bool_type(), "b")
                    .map_err(|e| e.to_string())?;
                b.into()
            }
            RType::Str | RType::List(_) | RType::Map(_, _) | RType::Func(_, _) | RType::TraitRef(_)
            | RType::Handle(_) => {
                let p = self
                    .builder
                    .build_int_to_ptr(v, self.ctx.ptr_type(AddressSpace::default()), "p")
                    .map_err(|e| e.to_string())?;
                p.into()
            }
            RType::Any => v.into(),
            RType::Error => v.into(),
            // L5b: actor handle ids flow through event slots verbatim.
            RType::Actor(_) => v.into(),
            RType::Empty => self.unit_ty.const_zero().into(),
            RType::Named(n) => {
                let _ = n;
                self.builder
                    .build_int_to_ptr(v, self.ctx.ptr_type(AddressSpace::default()), "np")
                    .map_err(|e| e.to_string())?
                    .into()
            }
            RType::Result(_, _) | RType::Option(_) => {
                let aty: BasicTypeEnum<'ctx> = self
                    .ctx
                    .struct_type(&[self.ctx.bool_type().into(), v.get_type().into()], false)
                    .into();
                let p = self
                    .builder
                    .build_int_to_ptr(v, self.ctx.ptr_type(AddressSpace::default()), "wp")
                    .map_err(|e| e.to_string())?;
                self.builder
                    .build_load(aty, p, "wrapped")
                    .map_err(|e| e.to_string())?
            }
        })
    }

    /// Lowers the L1 IO builtins: `print`/`println` (void), `str` (scalar ->
/// String), `argc`/`arg` (process arguments). The C runtime implements them.
fn lower_io_builtin(
        &mut self,
        name: &str,
        args: &[Expr],
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let i64t = self.ctx.i64_type();
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let call_void = |this: &mut Self,
                         fname: &str,
                         params: Vec<BasicMetadataTypeEnum<'ctx>>,
                         argv: Vec<BasicMetadataValueEnum<'ctx>>|
         -> Result<(), String> {
            let f = this.ensure_function(fname, params, None)?;
            this.builder
                .build_call(f, &argv, "")
                .map_err(|e| e.to_string())?;
            Ok(())
        };
        match name {
            "print" | "println" => {
                if args.len() != 1 {
                    return Err(format!(
                        "codegen: {} takes exactly one argument, got {}",
                        name,
                        args.len()
                    ));
                }
                let (v, rt) = self.lower_expr(&args[0])?;
                let nl = i64t.const_int(if name == "println" { 1 } else { 0 }, false);
                match (rt.clone(), v) {
                    (RType::Int, BasicValueEnum::IntValue(i)) => call_void(
                        self,
                        "aegis_print_int",
                        vec![i64t.into(), i64t.into()],
                        vec![i.into(), nl.into()],
                    )?,
                    // I1: sized ints print via the i64 helper after widening.
                    (RType::I8 | RType::I16 | RType::I32, BasicValueEnum::IntValue(i)) => {
                        let w = self
                            .builder
                            .build_int_s_extend(i, i64t, "sext64")
                            .map_err(|e| e.to_string())?;
                        call_void(
                            self,
                            "aegis_print_int",
                            vec![i64t.into(), i64t.into()],
                            vec![w.into(), nl.into()],
                        )?
                    }
                    (RType::U8 | RType::U16 | RType::U32 | RType::U64, BasicValueEnum::IntValue(i)) => {
                        let w = if i.get_type() == i64t {
                            i
                        } else {
                            self.builder
                                .build_int_z_extend(i, i64t, "zext64")
                                .map_err(|e| e.to_string())?
                        };
                        call_void(
                            self,
                            "aegis_print_int",
                            vec![i64t.into(), i64t.into()],
                            vec![w.into(), nl.into()],
                        )?
                    }
                    (RType::F32, BasicValueEnum::FloatValue(fv)) => {
                        let w = self
                            .builder
                            .build_float_ext(fv, self.ctx.f64_type(), "fpext64")
                            .map_err(|e| e.to_string())?;
                        call_void(
                            self,
                            "aegis_print_float",
                            vec![self.ctx.f64_type().into(), i64t.into()],
                            vec![w.into(), nl.into()],
                        )?
                    }
                    (RType::Bool, BasicValueEnum::IntValue(i)) => {
                        let w = self
                            .builder
                            .build_int_z_extend(i, i64t, "b64")
                            .map_err(|e| e.to_string())?;
                        call_void(
                            self,
                            "aegis_print_bool",
                            vec![i64t.into(), i64t.into()],
                            vec![w.into(), nl.into()],
                        )?
                    }
                    (RType::Float, BasicValueEnum::FloatValue(fv)) => call_void(
                        self,
                        "aegis_print_float",
                        vec![self.ctx.f64_type().into(), i64t.into()],
                        vec![fv.into(), nl.into()],
                    )?,
                    (RType::Str, BasicValueEnum::PointerValue(pv)) => call_void(
                        self,
                        "aegis_print_str",
                        vec![ptr.into(), i64t.into()],
                        vec![pv.into(), nl.into()],
                    )?,
                    (other, _) => return Err(format!("codegen: cannot print {:?} values", other)),
                }
                Ok((i64t.const_zero().into(), RType::Empty))
            }
            "str" => {
                if args.len() != 1 {
                    return Err(format!(
                        "codegen: str takes exactly one argument, got {}",
                        args.len()
                    ));
                }
                let (v, rt) = self.lower_expr(&args[0])?;
                let r = self.to_str_value(v, &rt)?;
                Ok((r, RType::Str))
            }
            "argc" => {
                if !args.is_empty() {
                    return Err(String::from("codegen: argc takes no arguments"));
                }
                let f = self.ensure_function("aegis_argc", vec![], Some(i64t.into()))?;
                let v = self
                    .builder
                    .build_call(f, &[], "argc")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok((v, RType::Int))
            }
            "arg" => {
                if args.len() != 1 {
                    return Err(format!(
                        "codegen: arg takes exactly one argument, got {}",
                        args.len()
                    ));
                }
                let (idx, rt) = self.lower_expr(&args[0])?;
                if rt != RType::Int {
                    return Err(format!("codegen: arg index must be Int, got {:?}", rt));
                }
                let f =
                    self.ensure_function("aegis_arg", vec![i64t.into()], Some(ptr.into()))?;
                let v = self
                    .builder
                    .build_call(f, &[idx.into()], "arg")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok((v, RType::Str))
            }
            "read_file" => {
                if args.len() != 1 {
                    return Err(format!(
                        "codegen: read_file takes one argument, got {}",
                        args.len()
                    ));
                }
                let (path, pt) = self.lower_expr(&args[0])?;
                if pt != RType::Str {
                    return Err(format!("codegen: read_file path must be a String, got {:?}", pt));
                }
                let out = self
                    .entry_alloca(ptr.into(), "rf.out")?;
                let f = self.ensure_function(
                    "aegis_file_read",
                    vec![ptr.into(), ptr.into()],
                    Some(i64t.into()),
                )?;
                let ok = self
                    .builder
                    .build_call(f, &[path.into(), out.into()], "rf.ok")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let okb = self
                    .builder
                    .build_int_compare(IntPredicate::NE, ok, i64t.const_zero(), "rf.okb")
                    .map_err(|e| e.to_string())?;
                let ok_slot = {
                    let sp = self
                        .builder
                        .build_load(ptr, out, "rf.str")
                        .map_err(|e| e.to_string())?
                        .into_pointer_value();
                    self.builder
                        .build_ptr_to_int(sp, i64t, "rf.slot")
                        .map_err(|e| e.to_string())?
                };
                let agg = self.build_result_wrapper(okb, ok_slot, "cannot read file")?;
                Ok((agg, RType::Result(Box::new(RType::Str), Box::new(RType::Str))))
            }
            "list_dir" => {
                if args.len() != 1 {
                    return Err(format!(
                        "codegen: list_dir takes one argument, got {}",
                        args.len()
                    ));
                }
                let (path, pt) = self.lower_expr(&args[0])?;
                if pt != RType::Str {
                    return Err(format!("codegen: list_dir path must be a String, got {:?}", pt));
                }
                let f = self.ensure_function(
                    "aegis_list_dir",
                    vec![ptr.into()],
                    Some(ptr.into()),
                )?;
                let handle = self
                    .builder
                    .build_call(f, &[path.into()], "ld.handle")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_pointer_value();
                let handle_i = self
                    .builder
                    .build_ptr_to_int(handle, i64t, "ld.slot")
                    .map_err(|e| e.to_string())?;
                let okb = self
                    .builder
                    .build_int_compare(IntPredicate::NE, handle_i, i64t.const_zero(), "ld.ok")
                    .map_err(|e| e.to_string())?;
                let agg = self.build_result_wrapper(okb, handle_i, "cannot list directory")?;
                Ok((agg, RType::Result(Box::new(RType::List(Box::new(RType::Str))), Box::new(RType::Str))))
            }
            "write_file" => {
                if args.len() != 2 {
                    return Err(format!(
                        "codegen: write_file takes two arguments, got {}",
                        args.len()
                    ));
                }
                let (path, pt) = self.lower_expr(&args[0])?;
                if pt != RType::Str {
                    return Err(format!("codegen: write_file path must be a String, got {:?}", pt));
                }
                let (data, dt) = self.lower_expr(&args[1])?;
                if dt != RType::Str {
                    return Err(format!(
                        "codegen: write_file content must be a String, got {:?}",
                        dt
                    ));
                }
                let f = self.ensure_function(
                    "aegis_file_write",
                    vec![ptr.into(), ptr.into()],
                    Some(i64t.into()),
                )?;
                let n = self
                    .builder
                    .build_call(f, &[path.into(), data.into()], "wf.n")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let okb = self
                    .builder
                    .build_int_compare(IntPredicate::SGE, n, i64t.const_zero(), "wf.okb")
                    .map_err(|e| e.to_string())?;
                let agg = self.build_result_wrapper(okb, n, "cannot write file")?;
                Ok((agg, RType::Result(Box::new(RType::Int), Box::new(RType::Str))))
            }
            "file_exists" => {
                if args.len() != 1 {
                    return Err(format!(
                        "codegen: file_exists takes one argument, got {}",
                        args.len()
                    ));
                }
                let (path, pt) = self.lower_expr(&args[0])?;
                if pt != RType::Str {
                    return Err(format!("codegen: file_exists path must be a String, got {:?}", pt));
                }
                let f = self.ensure_function(
                    "aegis_file_exists",
                    vec![ptr.into()],
                    Some(i64t.into()),
                )?;
                let v = self
                    .builder
                    .build_call(f, &[path.into()], "fe")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let b = self
                    .builder
                    .build_int_truncate(v, self.ctx.bool_type(), "fe.b")
                    .map_err(|e| e.to_string())?;
                Ok((b.into(), RType::Bool))
            }
            "read_line" => {
                if !args.is_empty() {
                    return Err(String::from("codegen: read_line takes no arguments"));
                }
                let out = self
                    .entry_alloca(ptr.into(), "rl.out")?;
                let f = self.ensure_function(
                    "aegis_read_line",
                    vec![ptr.into()],
                    Some(i64t.into()),
                )?;
                let ok = self
                    .builder
                    .build_call(f, &[out.into()], "rl.ok")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let okb = self
                    .builder
                    .build_int_compare(IntPredicate::NE, ok, i64t.const_zero(), "rl.okb")
                    .map_err(|e| e.to_string())?;
                let ok_slot = {
                    let sp = self
                        .builder
                        .build_load(ptr, out, "rl.str")
                        .map_err(|e| e.to_string())?
                        .into_pointer_value();
                    self.builder
                        .build_ptr_to_int(sp, i64t, "rl.slot")
                        .map_err(|e| e.to_string())?
                };
                let agg = self.build_result_wrapper(okb, ok_slot, "no more input")?;
                Ok((agg, RType::Result(Box::new(RType::Str), Box::new(RType::Str))))
            }
            "now_ms" => {
                if !args.is_empty() {
                    return Err(String::from("codegen: now_ms takes no arguments"));
                }
                let f = self.ensure_function("aegis_now_ms", vec![], Some(i64t.into()))?;
                let v = self
                    .builder
                    .build_call(f, &[], "now")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok((v, RType::Int))
            }
            "rand_seed" => {
                if args.len() != 1 {
                    return Err(format!(
                        "codegen: rand_seed takes one argument, got {}",
                        args.len()
                    ));
                }
                let (s, st) = self.lower_expr(&args[0])?;
                if st != RType::Int {
                    return Err(format!("codegen: rand_seed argument must be an Int, got {:?}", st));
                }
                let f = self.ensure_function("aegis_rand_seed", vec![i64t.into()], None)?;
                self.builder
                    .build_call(f, &[s.into()], "")
                    .map_err(|e| e.to_string())?;
                Ok((i64t.const_zero().into(), RType::Empty))
            }
            "rand_int" => {
                if args.len() != 2 {
                    return Err(format!(
                        "codegen: rand_int takes two arguments, got {}",
                        args.len()
                    ));
                }
                let (lo, lot) = self.lower_expr(&args[0])?;
                if lot != RType::Int {
                    return Err(format!("codegen: rand_int bounds must be Ints, got {:?}", lot));
                }
                let (hi, hit) = self.lower_expr(&args[1])?;
                if hit != RType::Int {
                    return Err(format!("codegen: rand_int bounds must be Ints, got {:?}", hit));
                }
                let f = self.ensure_function(
                    "aegis_rand_int",
                    vec![i64t.into(), i64t.into()],
                    Some(i64t.into()),
                )?;
                let v = self
                    .builder
                    .build_call(f, &[lo.into(), hi.into()], "rand")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok((v, RType::Int))
            }
            "rand_float" => {
                if !args.is_empty() {
                    return Err(String::from("codegen: rand_float takes no arguments"));
                }
                let f = self.ensure_function(
                    "aegis_rand_float",
                    vec![],
                    Some(self.ctx.f64_type().into()),
                )?;
                let v = self
                    .builder
                    .build_call(f, &[], "randf")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok((v, RType::Float))
            }
            "hash" => {
                if args.len() != 1 {
                    return Err(format!(
                        "codegen: hash takes exactly one argument, got {}",
                        args.len()
                    ));
                }
                let (v, rt) = self.lower_expr(&args[0])?;
                let (arg, fname): (BasicValueEnum<'ctx>, &str) = match rt {
                    RType::Str => (v, "aegis_hash_str"),
                    RType::Int => (v, "aegis_hash_int"),
                    RType::Bool => {
                        let w = self
                            .builder
                            .build_int_z_extend(v.into_int_value(), i64t, "hash.b")
                            .map_err(|e| e.to_string())?;
                        (w.into(), "aegis_hash_int")
                    }
                    other => {
                        return Err(format!(
                            "codegen: hash argument must be an Int, Bool, or String, got {:?}",
                            other
                        ))
                    }
                };
                let param = if fname == "aegis_hash_str" {
                    ptr.into()
                } else {
                    i64t.into()
                };
                let f = self.ensure_function(fname, vec![param], Some(i64t.into()))?;
                let r = self
                    .builder
                    .build_call(f, &[arg.into()], "hash")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok((r, RType::Int))
            }
            "str_from_chars" => {
                if args.len() != 1 {
                    return Err(format!(
                        "codegen: str_from_chars takes one argument, got {}",
                        args.len()
                    ));
                }
                let (v, rt) = self.lower_expr(&args[0])?;
                if !matches!(rt, RType::List(_) | RType::Any) {
                    return Err(format!(
                        "codegen: str_from_chars argument must be a List, got {:?}",
                        rt
                    ));
                }
                // Extract list handle (ptr).
                let handle: BasicValueEnum<'ctx> = match v {
                    BasicValueEnum::StructValue(sv) => {
                        let h = self
                            .builder
                            .build_extract_value(sv, 1, "sc.handle")
                            .map_err(|e| e.to_string())?;
                        h
                    }
                    BasicValueEnum::PointerValue(p) => p.into(),
                    other => {
                        return Err(format!(
                            "codegen: str_from_chars expected List value, got {:?}",
                            other
                        ))
                    }
                };
                let f = self.ensure_function(
                    "aegis_str_from_chars",
                    vec![ptr.into()],
                    Some(ptr.into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[handle.into()], "str_from_chars")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok((r, RType::Str))
            }
            "str_to_int" => {
                if args.len() != 1 {
                    return Err(format!(
                        "codegen: str_to_int takes one argument, got {}",
                        args.len()
                    ));
                }
                let (s, st) = self.lower_expr(&args[0])?;
                if st != RType::Str {
                    return Err(format!(
                        "codegen: str_to_int argument must be a String, got {:?}",
                        st
                    ));
                }
                let out = self
                    .entry_alloca(i64t.into(), "sti.out")?;
                let f = self.ensure_function(
                    "aegis_str_to_int",
                    vec![ptr.into(), ptr.into()],
                    Some(i64t.into()),
                )?;
                let ok = self
                    .builder
                    .build_call(f, &[s.into(), out.into()], "sti.ok")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic()
                    .into_int_value();
                let okb = self
                    .builder
                    .build_int_compare(IntPredicate::NE, ok, i64t.const_zero(), "sti.okb")
                    .map_err(|e| e.to_string())?;
                let slot = self
                    .builder
                    .build_load(i64t, out, "sti.val")
                    .map_err(|e| e.to_string())?
                    .into_int_value();
                // build result wrapper {bool, i64}
                let agg = self.build_result_wrapper(okb, slot, "invalid integer")?;
                Ok((agg, RType::Result(Box::new(RType::Int), Box::new(RType::Str))))
            }
            "secure_rand" => {
                if !args.is_empty() {
                    return Err(format!(
                        "codegen: secure_rand takes no arguments, got {}",
                        args.len()
                    ));
                }
                let f = self.ensure_function(
                    "aegis_secure_rand",
                    vec![],
                    Some(i64t.into()),
                )?;
                let r = self
                    .builder
                    .build_call(f, &[], "secure_rand")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok((r, RType::Int))
            }
            "sleep" => {
                if args.len() != 1 {
                    return Err(format!(
                        "codegen: sleep takes exactly one argument, got {}",
                        args.len()
                    ));
                }
                let (v, rt) = self.lower_expr(&args[0])?;
                let iv = match (rt, v) {
                    (RType::Int, BasicValueEnum::IntValue(i)) => i,
                    (other, _) => {
                        return Err(format!(
                            "codegen: sleep argument must be an Int, got {:?}",
                            other
                        ))
                    }
                };
                call_void(
                    self,
                    "aegis_sleep_ms",
                    vec![i64t.into()],
                    vec![iv.into()],
                )?;
                Ok((i64t.const_zero().into(), RType::Empty))
            }
            "ord" => {
                if args.len() != 1 {
                    return Err(format!("codegen: ord takes exactly one argument, got {}", args.len()));
                }
                let (v, rt) = self.lower_expr(&args[0])?;
                let arg = match (rt, v) {
                    (RType::Str, BasicValueEnum::PointerValue(p)) => p,
                    (other, _) => {
                        return Err(format!("codegen: ord argument must be a String, got {:?}", other));
                    }
                };
                let f = self.ensure_function("aegis_str_ord", vec![ptr.into()], Some(i64t.into()))?;
                let r = self
                    .builder
                    .build_call(f, &[arg.into()], "ord")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok((r, RType::Int))
            }
            "chr" => {
                if args.len() != 1 {
                    return Err(format!("codegen: chr takes exactly one argument, got {}", args.len()));
                }
                let (v, rt) = self.lower_expr(&args[0])?;
                let arg = match (rt, v) {
                    (RType::Int, BasicValueEnum::IntValue(i)) => i,
                    (other, _) => {
                        return Err(format!("codegen: chr argument must be an Int, got {:?}", other));
                    }
                };
                let f = self.ensure_function("aegis_str_chr", vec![i64t.into()], Some(ptr.into()))?;
                let r = self
                    .builder
                    .build_call(f, &[arg.into()], "chr")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                Ok((r, RType::Str))
            }
            "sha256" => {
                if args.len() != 1 {
                    return Err(format!("codegen: sha256 takes exactly one argument, got {}", args.len()));
                }
                let (v, rt) = self.lower_expr(&args[0])?;
                let arg = match (rt, v) {
                    (RType::Str, BasicValueEnum::PointerValue(p)) => p,
                    (other, _) => return Err(format!("codegen: sha256 argument must be a String, got {:?}", other)),
                };
                let f = self.ensure_function("aegis_sha256_hex", vec![ptr.into()], Some(ptr.into()))?;
                let r = self.builder.build_call(f, &[arg.into()], "sha256").map_err(|e| e.to_string())?.try_as_basic_value().unwrap_basic();
                Ok((r, RType::Str))
            }
            "hmac_sha256" => {
                if args.len() != 2 {
                    return Err(format!("codegen: hmac_sha256 takes exactly two arguments, got {}", args.len()));
                }
                let (k, krt) = self.lower_expr(&args[0])?;
                let (d, drt) = self.lower_expr(&args[1])?;
                let kp = match (krt, k) {
                    (RType::Str, BasicValueEnum::PointerValue(p)) => p,
                    (other, _) => return Err(format!("codegen: hmac key must be a String, got {:?}", other)),
                };
                let dp = match (drt, d) {
                    (RType::Str, BasicValueEnum::PointerValue(p)) => p,
                    (other, _) => return Err(format!("codegen: hmac data must be a String, got {:?}", other)),
                };
                let f = self.ensure_function("aegis_hmac_sha256_hex", vec![ptr.into(), ptr.into()], Some(ptr.into()))?;
                let r = self.builder.build_call(f, &[kp.into(), dp.into()], "hmac").map_err(|e| e.to_string())?.try_as_basic_value().unwrap_basic();
                Ok((r, RType::Str))
            }
            "aes_encrypt" => {
                if args.len() != 2 {
                    return Err(format!("codegen: aes_encrypt takes exactly two arguments, got {}", args.len()));
                }
                let (k, krt) = self.lower_expr(&args[0])?;
                let (d, drt) = self.lower_expr(&args[1])?;
                let kp = match (krt, k) {
                    (RType::Str, BasicValueEnum::PointerValue(p)) => p,
                    (other, _) => return Err(format!("codegen: aes key must be a String, got {:?}", other)),
                };
                let dp = match (drt, d) {
                    (RType::Str, BasicValueEnum::PointerValue(p)) => p,
                    (other, _) => return Err(format!("codegen: aes plaintext must be a String, got {:?}", other)),
                };
                let f = self.ensure_function("aegis_aes_gcm_encrypt", vec![ptr.into(), ptr.into()], Some(ptr.into()))?;
                let r = self.builder.build_call(f, &[kp.into(), dp.into()], "aesenc").map_err(|e| e.to_string())?.try_as_basic_value().unwrap_basic();
                Ok((r, RType::Str))
            }
            "aes_decrypt" => {
                if args.len() != 2 {
                    return Err(format!("codegen: aes_decrypt takes exactly two arguments, got {}", args.len()));
                }
                let (k, krt) = self.lower_expr(&args[0])?;
                let (d, drt) = self.lower_expr(&args[1])?;
                let kp = match (krt, k) {
                    (RType::Str, BasicValueEnum::PointerValue(p)) => p,
                    (other, _) => return Err(format!("codegen: aes key must be a String, got {:?}", other)),
                };
                let dp = match (drt, d) {
                    (RType::Str, BasicValueEnum::PointerValue(p)) => p,
                    (other, _) => return Err(format!("codegen: aes ciphertext must be a String, got {:?}", other)),
                };
                let f = self.ensure_function("aegis_aes_gcm_decrypt", vec![ptr.into(), ptr.into()], Some(ptr.into()))?;
                let r = self.builder.build_call(f, &[kp.into(), dp.into()], "aesdec").map_err(|e| e.to_string())?.try_as_basic_value().unwrap_basic();
                Ok((r, RType::Str))
            }
            "regex_match" => {
                if args.len() != 2 {
                    return Err(format!("codegen: regex_match takes exactly two arguments, got {}", args.len()));
                }
                let (p, prt) = self.lower_expr(&args[0])?;
                let (t, trt) = self.lower_expr(&args[1])?;
                let pp = match (prt, p) {
                    (RType::Str, BasicValueEnum::PointerValue(v)) => v,
                    (other, _) => return Err(format!("codegen: regex pattern must be a String, got {:?}", other)),
                };
                let tp = match (trt, t) {
                    (RType::Str, BasicValueEnum::PointerValue(v)) => v,
                    (other, _) => return Err(format!("codegen: regex text must be a String, got {:?}", other)),
                };
                let f = self.ensure_function("aegis_regex_match", vec![ptr.into(), ptr.into()], Some(i64t.into()))?;
                let r = self.builder.build_call(f, &[pp.into(), tp.into()], "regex").map_err(|e| e.to_string())?.try_as_basic_value().unwrap_basic().into_int_value();
                let b = self.builder.build_int_compare(inkwell::IntPredicate::NE, r, i64t.const_zero(), "regexb").map_err(|e| e.to_string())?;
                Ok((b.into(), RType::Bool))
            }
            other => Err(format!("codegen: unknown builtin '{}'", other)),
        }
    }

    /// Builds a `{ bool, i64 }` Result wrapper from an ok flag and the ok
    /// payload slot; the err slot is a constant message string.
    fn build_result_wrapper(
        &mut self,
        okb: inkwell::values::IntValue<'ctx>,
        ok_slot: inkwell::values::IntValue<'ctx>,
        err_msg: &str,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let i64t = self.ctx.i64_type();
        let err_p = self.string_ptr(err_msg);
        let err_slot = self
            .builder
            .build_ptr_to_int(err_p, i64t, "res.err")
            .map_err(|e| e.to_string())?;
        let slot = self
            .builder
            .build_select::<inkwell::values::IntValue<'ctx>, inkwell::values::IntValue<'ctx>>(
                okb, ok_slot, err_slot, "res.slot",
            )
            .map_err(|e| e.to_string())?;
        let wrapper = self
            .ctx
            .struct_type(&[self.ctx.bool_type().into(), i64t.into()], false);
        let mut agg = wrapper.const_zero();
        agg = self.insert_struct(agg, okb.into(), 0)?.into_struct_value();
        agg = self.insert_struct(agg, slot.into(), 1)?.into_struct_value();
        Ok(agg.into())
    }

    /// Push a `List` argument onto a call's argument vector. A List crosses as
    /// two words `(len, handle)`: a by-value List is the `{len, handle}` struct,
    /// while a ref-represented List (a list index, a match-bound payload, a
    /// List parameter) is just its handle, so its length is recovered through
    /// `aegis_list_len`.
    fn push_list_call_arg(
        &mut self,
        call_args: &mut Vec<BasicMetadataValueEnum<'ctx>>,
        v: BasicValueEnum<'ctx>,
    ) -> Result<(), String> {
        let (len, handle) = match v {
            BasicValueEnum::StructValue(sv) => {
                let len = self
                    .builder
                    .build_extract_value(sv, 0, "arg.len")
                    .map_err(|e| e.to_string())?;
                let handle = self
                    .builder
                    .build_extract_value(sv, 1, "arg.rt")
                    .map_err(|e| e.to_string())?;
                (len, handle)
            }
            BasicValueEnum::PointerValue(p) => {
                let i64t = self.ctx.i64_type();
                let pty = self.ctx.ptr_type(AddressSpace::default());
                let lenf = self.ensure_function(
                    "aegis_list_len",
                    vec![pty.into()],
                    Some(i64t.into()),
                )?;
                let len = self
                    .builder
                    .build_call(lenf, &[p.into()], "arg.len")
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .unwrap_basic();
                (len, p.into())
            }
            _ => {
                return Err(
                    "codegen: cannot pass a value of type List as a List argument".to_string(),
                )
            }
        };
        call_args.push(len.into());
        call_args.push(handle.into());
        Ok(())
    }

    /// Short-circuit lowering for Bool `&&` / `||`: the RHS is evaluated only
    /// when the LHS has not already decided the result.
    fn lower_logical(
        &mut self,
        op: &BinaryOp,
        lhs: IntValue<'ctx>,
        rhs: &Expr,
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let i1t = self.ctx.bool_type();
        let cur = self.cur_block.ok_or("codegen: no current block")?;
        let rhs_b = self.append_block("sc.rhs");
        let skip_b = self.append_block("sc.skip");
        let join_b = self.append_block("sc.join");

        // skip path: the LHS already decided (false for `&&`, true for `||`)
        self.move_to(skip_b);
        let decided = i1t.const_int(if matches!(op, BinaryOp::And) { 0 } else { 1 }, false);
        self.builder
            .build_unconditional_branch(join_b)
            .map_err(|e| e.to_string())?;

        // branch out of the LHS block: `&&` continues on true, `||` on false
        self.move_to(cur);
        let cont = match op {
            BinaryOp::Or => self
                .builder
                .build_not(lhs, "sc.not")
                .map_err(|e| e.to_string())?,
            _ => lhs,
        };
        self.builder
            .build_conditional_branch(cont, rhs_b, skip_b)
            .map_err(|e| e.to_string())?;

        // rhs path: evaluate and carry the value into the join
        self.move_to(rhs_b);
        let (rv, rrt) = self.lower_expr(rhs)?;
        if rrt != RType::Bool {
            return Err(format!(
                "codegen: right side of {:?} must be Bool, got {:?}",
                op, rrt
            ));
        }
        let rv1 = rv.into_int_value();
        // The RHS value lives in the block where it was produced: `rhs_b`
        // for a plain expression, but an inner `sc.join` when the RHS is
        // itself a short-circuit chain (a || (b && c)).
        let rhs_val_block = self.cur_block.clone();
        if !self.block_terminated {
            self.builder
                .build_unconditional_branch(join_b)
                .map_err(|e| e.to_string())?;
        }
        let rhs_term = self.block_terminated;

        self.move_to(join_b);
        let phi = self.builder.build_phi(i1t, "sc").map_err(|e| e.to_string())?;
        if !rhs_term {
            if let Some(b) = rhs_val_block {
                phi.add_incoming(&[(&rv1, b)]);
            }
        }
        phi.add_incoming(&[(&decided, skip_b)]);
        Ok((phi.as_basic_value(), RType::Bool))
    }

    /// Integer division/remainder with defined fault semantics: a zero divisor
    /// or INT_MIN / -1 aborts through the runtime instead of hitting LLVM UB
    /// (which is a silent SIGFPE on x86).
    fn lower_checked_div(
        &self,
        l: IntValue<'ctx>,
        r: IntValue<'ctx>,
        rt: &RType,
        is_rem: bool,
    ) -> Result<IntValue<'ctx>, String> {
        let i64t = self.ctx.i64_type();
        let bits = l.get_type().get_bit_width();
        let signed = matches!(rt, RType::Int | RType::I8 | RType::I16 | RType::I32);
        let (l64, r64) = if bits == 64 {
            (l, r)
        } else if signed {
            (
                self.builder.build_int_s_extend(l, i64t, "div.l").map_err(|e| e.to_string())?,
                self.builder.build_int_s_extend(r, i64t, "div.r").map_err(|e| e.to_string())?,
            )
        } else {
            (
                self.builder.build_int_z_extend(l, i64t, "div.l").map_err(|e| e.to_string())?,
                self.builder.build_int_z_extend(r, i64t, "div.r").map_err(|e| e.to_string())?,
            )
        };
        let f = self.ensure_function(
            "aegis_checked_div",
            vec![i64t.into(), i64t.into(), i64t.into(), i64t.into(), i64t.into()],
            Some(i64t.into()),
        )?;
        let v = self
            .builder
            .build_call(
                f,
                &[
                    l64.into(),
                    r64.into(),
                    i64t.const_int(bits as u64, false).into(),
                    i64t.const_int(u64::from(signed), false).into(),
                    i64t.const_int(u64::from(is_rem), false).into(),
                ],
                "div.checked",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .unwrap_basic()
            .into_int_value();
        if bits == 64 {
            Ok(v)
        } else {
            self.builder.build_int_truncate(v, l.get_type(), "div.trunc").map_err(|e| e.to_string())
        }
    }

    fn lower_binary(
        &self,
        op: &BinaryOp,
        lv: (BasicValueEnum<'ctx>, RType),
        rv: (BasicValueEnum<'ctx>, RType),
    ) -> Result<(BasicValueEnum<'ctx>, RType), String> {
        let (l, rt) = lv;
        let (r, rrt) = rv;
        // I2: `null` lowers with the untagged handle type, so it is a valid
        // partner for any handle.
        let null_pair = matches!((&rt, &rrt), (RType::Handle(_), RType::Handle(t)) | (RType::Handle(t), RType::Handle(_)) if t == NULL_TAG);
        if rt != rrt && !null_pair {
            return Err(format!(
                "codegen: type mismatch in binary op ({} vs {})",
                l.get_type(),
                r.get_type()
            ));
        }
        let _ = rrt;
        match rt {
            // I1: sized integer widths run their arithmetic/comparisons at the
            // native width, with signed vs unsigned div/rem/compare chosen by
            // the type. Int (i64) stays on the signed path below.
            RType::I8 | RType::I16 | RType::I32 | RType::U8 | RType::U16 | RType::U32
            | RType::U64 => {
                let (l, r) = (l.into_int_value(), r.into_int_value());
                let signed = matches!(
                    rt,
                    RType::I8 | RType::I16 | RType::I32
                );
                let lt_cmp = if signed { IntPredicate::SLT } else { IntPredicate::ULT };
                let le_cmp = if signed { IntPredicate::SLE } else { IntPredicate::ULE };
                let gt_cmp = if signed { IntPredicate::SGT } else { IntPredicate::UGT };
                let ge_cmp = if signed { IntPredicate::SGE } else { IntPredicate::UGE };
                Ok(match op {
                    BinaryOp::Add => (self.builder.build_int_add(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Sub => (self.builder.build_int_sub(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Mul => (self.builder.build_int_mul(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Band => (self.builder.build_and(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Bor => (self.builder.build_or(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Bxor => (self.builder.build_xor(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Shl => (self.builder.build_left_shift(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Shr => (self.builder.build_right_shift(l, r, signed, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Div => {
                        let v = self.lower_checked_div(l, r, &rt, false)?;
                        (v.into(), rt)
                    }
                    BinaryOp::Mod => {
                        let v = self.lower_checked_div(l, r, &rt, true)?;
                        (v.into(), rt)
                    }
                    BinaryOp::Eq => (self.builder.build_int_compare(IntPredicate::EQ, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Ne => (self.builder.build_int_compare(IntPredicate::NE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Lt => (self.builder.build_int_compare(lt_cmp, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Lte => (self.builder.build_int_compare(le_cmp, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Gt => (self.builder.build_int_compare(gt_cmp, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Gte => (self.builder.build_int_compare(ge_cmp, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::And | BinaryOp::Or => {
                        return Err(String::from("codegen: cannot and/or sized ints"))
                    }
                })
            }
            RType::F32 => {
                let (l, r) = (l.into_float_value(), r.into_float_value());
                Ok(match op {
                    BinaryOp::Add => (self.builder.build_float_add(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Sub => (self.builder.build_float_sub(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Mul => (self.builder.build_float_mul(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Div => (self.builder.build_float_div(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Mod => (self.builder.build_float_rem(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Eq => (self.builder.build_float_compare(FloatPredicate::OEQ, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Ne => (self.builder.build_float_compare(FloatPredicate::ONE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Lt => (self.builder.build_float_compare(FloatPredicate::OLT, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Lte => (self.builder.build_float_compare(FloatPredicate::OLE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Gt => (self.builder.build_float_compare(FloatPredicate::OGT, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Gte => (self.builder.build_float_compare(FloatPredicate::OGE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::And | BinaryOp::Or | BinaryOp::Band | BinaryOp::Bor
                    | BinaryOp::Bxor | BinaryOp::Shl | BinaryOp::Shr => {
                        return Err(String::from("codegen: cannot and/or f32"))
                    }
                })
            }
            RType::Int => {
                let (l, r) = (l.into_int_value(), r.into_int_value());
                Ok(match op {
                    BinaryOp::Add => (self.builder.build_int_add(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Sub => (self.builder.build_int_sub(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Mul => (self.builder.build_int_mul(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Div => {
                        let v = self.lower_checked_div(l, r, &rt, false)?;
                        (v.into(), rt)
                    }
                    BinaryOp::Mod => {
                        let v = self.lower_checked_div(l, r, &rt, true)?;
                        (v.into(), rt)
                    }
                    BinaryOp::Band => (self.builder.build_and(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Bor => (self.builder.build_or(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Bxor => (self.builder.build_xor(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Shl => (self.builder.build_left_shift(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Shr => (self.builder.build_right_shift(l, r, true, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Eq => (self.builder.build_int_compare(IntPredicate::EQ, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Ne => (self.builder.build_int_compare(IntPredicate::NE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Lt => (self.builder.build_int_compare(IntPredicate::SLT, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Lte => (self.builder.build_int_compare(IntPredicate::SLE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Gt => (self.builder.build_int_compare(IntPredicate::SGT, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Gte => (self.builder.build_int_compare(IntPredicate::SGE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::And => (self.builder.build_and(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Or => (self.builder.build_or(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                })
            }
            RType::Float => {
                let (l, r) = (l.into_float_value(), r.into_float_value());
                Ok(match op {
                    BinaryOp::Add => (self.builder.build_float_add(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Sub => (self.builder.build_float_sub(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Mul => (self.builder.build_float_mul(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Div => (self.builder.build_float_div(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Mod => (self.builder.build_float_rem(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Eq => (self.builder.build_float_compare(FloatPredicate::OEQ, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Ne => (self.builder.build_float_compare(FloatPredicate::ONE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Lt => (self.builder.build_float_compare(FloatPredicate::OLT, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Lte => (self.builder.build_float_compare(FloatPredicate::OLE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Gt => (self.builder.build_float_compare(FloatPredicate::OGT, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Gte => (self.builder.build_float_compare(FloatPredicate::OGE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::And | BinaryOp::Or | BinaryOp::Band | BinaryOp::Bor
                    | BinaryOp::Bxor | BinaryOp::Shl | BinaryOp::Shr => {
                        return Err(String::from("codegen: cannot and/or floats"))
                    }
                })
            }
            RType::Bool => {
                let (l, r) = (l.into_int_value(), r.into_int_value());
                Ok(match op {
                    BinaryOp::And => (self.builder.build_and(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Or => (self.builder.build_or(l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Eq => (self.builder.build_int_compare(IntPredicate::EQ, l, r, "").map_err(|e| e.to_string())?.into(), rt),
                    BinaryOp::Ne => (self.builder.build_int_compare(IntPredicate::NE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    _ => return Err(format!("codegen: unsupported boolean op {:?}", op)),
                })
            }
            RType::Str => {
                let (l, r) = (l.into_pointer_value(), r.into_pointer_value());
                if matches!(op, BinaryOp::Add) {
                    let ptr = self.ctx.ptr_type(AddressSpace::default());
                    let f = self
                        .ensure_function(
                            "aegis_str_cat",
                            vec![ptr.into(), ptr.into()],
                            Some(ptr.into()),
                        )?;
                    let v = self
                        .builder
                        .build_call(f, &[l.into(), r.into()], "cat")
                        .map_err(|e| e.to_string())?
                        .try_as_basic_value()
                        .unwrap_basic();
                    return Ok((v, RType::Str));
                }
                let i1 = self.str_compare(op, l, r)?;
                Ok((i1.into(), RType::Bool))
            }
            RType::Handle(_) => {
                let (l, r) = (l.into_pointer_value(), r.into_pointer_value());
                let i64ty = self.ctx.i64_type();
                let (l, r) = (
                    self.builder.build_ptr_to_int(l, i64ty, "h").map_err(|e| e.to_string())?,
                    self.builder.build_ptr_to_int(r, i64ty, "h").map_err(|e| e.to_string())?,
                );
                Ok(match op {
                    BinaryOp::Eq => (self.builder.build_int_compare(IntPredicate::EQ, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Ne => (self.builder.build_int_compare(IntPredicate::NE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    _ => return Err(format!("codegen: only == and != are defined on a handle, got {:?}", op)),
                })
            }
            RType::Named(n) if self.states.contains_key(&n) => {
                let (l, r) = (l.into_int_value(), r.into_int_value());
                Ok(match op {
                    BinaryOp::Eq => (self.builder.build_int_compare(IntPredicate::EQ, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Ne => (self.builder.build_int_compare(IntPredicate::NE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Lt => (self.builder.build_int_compare(IntPredicate::SLT, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Lte => (self.builder.build_int_compare(IntPredicate::SLE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Gt => (self.builder.build_int_compare(IntPredicate::SGT, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Gte => (self.builder.build_int_compare(IntPredicate::SGE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::And | BinaryOp::Or | BinaryOp::Add | BinaryOp::Sub
                    | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod | BinaryOp::Band
                    | BinaryOp::Bor | BinaryOp::Bxor | BinaryOp::Shl | BinaryOp::Shr => {
                        return Err(format!("codegen: unsupported op on state '{}'", n))
                    }
                })
            }
            RType::Actor(_) => {
                let (l, r) = (l.into_int_value(), r.into_int_value());
                Ok(match op {
                    BinaryOp::Eq => (self.builder.build_int_compare(IntPredicate::EQ, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    BinaryOp::Ne => (self.builder.build_int_compare(IntPredicate::NE, l, r, "").map_err(|e| e.to_string())?.into(), RType::Bool),
                    _ => return Err(String::from("codegen: actor handles only support == and !=")),
                })
            }
            other => Err(format!("codegen: binary op on {:?}", other)),
        }
    }

    fn str_compare(
        &self,
        op: &BinaryOp,
        l: PointerValue<'ctx>,
        r: PointerValue<'ctx>,
    ) -> Result<IntValue<'ctx>, String> {
        let ptr = self.ctx.ptr_type(AddressSpace::default());
        let i64t = self.ctx.i64_type();
        let zero = i64t.const_zero();
        let (i64l, i64r) = (l.into(), r.into());
        let call = |name: &str| {
            let f = self
                .ensure_function(name, vec![ptr.into(), ptr.into()], Some(i64t.into()))?;
            self.builder
                .build_call(f, &[i64l, i64r], "strcmp")
                .map_err(|e| e.to_string())
                .map(|c| c.try_as_basic_value().unwrap_basic().into_int_value())
                .map_err(|e| e)
        };
        match op {
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Gt => {
                let (res, pred) = match op {
                    BinaryOp::Eq => (call("aegis_str_eq")?, IntPredicate::NE),
                    BinaryOp::Ne => (call("aegis_str_eq")?, IntPredicate::EQ),
                    BinaryOp::Lt => (call("aegis_str_lt")?, IntPredicate::NE),
                    BinaryOp::Gt => (call("aegis_str_gt")?, IntPredicate::NE),
                    _ => unreachable!(),
                };
                self.builder
                    .build_int_compare(pred, res, zero, "bool")
                    .map_err(|e| e.to_string())
            }
            // `a <= b` is `!(a > b)`, `a >= b` is `!(a < b)` â€” the runtime
            // comparators return 1/0, so equality-to-zero inverts them.
            BinaryOp::Lte | BinaryOp::Gte => {
                let res = match op {
                    BinaryOp::Lte => call("aegis_str_gt")?,
                    _ => call("aegis_str_lt")?,
                };
                self.builder
                    .build_int_compare(IntPredicate::EQ, res, zero, "bool")
                    .map_err(|e| e.to_string())
            }
            _ => Err(format!("codegen: unsupported string op {:?}", op)),
        }
    }

    fn ensure_function(
        &self,
        name: &str,
        param_tys: Vec<BasicMetadataTypeEnum<'ctx>>,
        ret: Option<BasicTypeEnum<'ctx>>,
    ) -> Result<FunctionValue<'ctx>, String> {
        if let Some(f) = self.module.get_function(name) {
            return Ok(f);
        }
        let fn_ty = match &ret {
            None => self.ctx.void_type().fn_type(&param_tys, false),
            Some(rt) => rt.fn_type(&param_tys, false),
        };
        Ok(self.module.add_function(name, fn_ty, Some(Linkage::External)))
    }
}

fn event_name(e: &Expr) -> Option<String> {
    match e {
        Expr::Call(callee, _) => match &**callee {
            Expr::Ident(n) => Some(n.clone()),
            _ => None,
        },
        Expr::Ident(n) => Some(n.clone()),
        _ => None,
    }
}

/// S5/I4: the string-marshal intrinsics already produce an `aegis_str*`
/// (from_cstr wraps the C string, cstr snapshots an Aegis string), so the
/// automatic `-> Str` boundary copy must not re-wrap them (it would treat
/// the struct pointer as a `char*`).
fn is_str_marshal_intrinsic(name: &str) -> bool {
    // The process stream readers and the file handle readers return an
    // already-owned `aegis_str*` (the bytes may contain NULs, so a C-string
    // snapshot would truncate them).
    matches!(
        name,
        "aegis_str_cstr" | "aegis_str_from_cstr" | "aegis_proc_read_out" | "aegis_proc_read_err"
            | "aegis_file_read_chunk" | "aegis_file_read_line"
            | "aegis_sha1_hex" | "aegis_blake2b_hex"
            | "aegis_buf_to_aegis_str"
    )
}

fn builtin_impl_rt(name: &str) -> Option<RType> {
    match name {
        "Int" => Some(RType::Int),
        "Float" => Some(RType::Float),
        "String" | "Str" => Some(RType::Str),
        "i8" => Some(RType::I8),
        "i16" => Some(RType::I16),
        "i32" => Some(RType::I32),
        "u8" => Some(RType::U8),
        "u16" => Some(RType::U16),
        "u32" => Some(RType::U32),
        "u64" => Some(RType::U64),
        "f32" => Some(RType::F32),
        _ => None,
    }
}

fn struct_name_of(rt: &RType) -> &str {
    match rt {
        RType::Named(s) => s,
        _ => "",
    }
}

fn is_numeric_codegen(rt: &RType) -> bool {
    matches!(
        rt,
        RType::Int
            | RType::Float
            | RType::I8
            | RType::I16
            | RType::I32
            | RType::U8
            | RType::U16
            | RType::U32
            | RType::U64
            | RType::F32
    )
}

fn describe_rt(rt: &RType) -> String {
    match rt {
        RType::Int => "Int".to_string(),
        RType::Float => "Float".to_string(),
        RType::I8 => "i8".to_string(),
        RType::I16 => "i16".to_string(),
        RType::I32 => "i32".to_string(),
        RType::U8 => "u8".to_string(),
        RType::U16 => "u16".to_string(),
        RType::U32 => "u32".to_string(),
        RType::U64 => "u64".to_string(),
        RType::F32 => "f32".to_string(),
        RType::Bool => "Bool".to_string(),
        RType::Str => "String".to_string(),
        RType::Empty => "Empty".to_string(),
        RType::Error => "Error".to_string(),
        RType::Any => "Any".to_string(),
        RType::Named(n) => n.clone(),
        RType::Option(i) => format!("Option[{:?}]", i),
        RType::Result(t, e) => format!("Result[{:?}, {:?}]", t, e),
        RType::List(i) => format!("List[{:?}]", i),
        RType::Map(k, v) => format!("Map[{:?}, {:?}]", k, v),
        RType::Func(args, ret) => format!(
            "fn({}) -> {}",
            args.iter().map(describe_rt).collect::<Vec<_>>().join(", "),
            describe_rt(ret)
        ),
        RType::Actor(name) => format!("Actor[{}]", name),
        RType::TraitRef(name) => format!("&{}", name),
        RType::Handle(tag) if tag == NULL_TAG => "null".to_string(),
        RType::Handle(tag) => format!("Handle[{}]", tag),
    }
}

fn describe_expr(e: &Expr) -> String {
    match e {
        Expr::Int(i) => format!("int {}", i),
        Expr::Float(f) => format!("float {}", f),
        Expr::Bool(b) => format!("bool {}", b),
        Expr::Str(s) => format!("str {:?}", s),
        Expr::Ident(s) => s.clone(),
        _ => String::from("<expression>"),
    }
}

/// Walk a statement list for `old(...)` expressions, returning the unique
/// addresses plus a reference to each inner expression.
fn collect_olds(stmts: &[Stmt]) -> Vec<(usize, &Expr)> {
    let mut out = Vec::new();
    for s in stmts {
        collect_olds_stmt(s, &mut out);
    }
    out
}

fn collect_olds_stmt<'a>(s: &'a Stmt, out: &mut Vec<(usize, &'a Expr)>) {
    match s {
        Stmt::Let(l) => collect_olds_expr(&l.value, out),
        Stmt::Assign(a) => {
            collect_olds_expr(&a.value, out);
        }
        Stmt::Return(Some(e), ..) => collect_olds_expr(e, out),
        Stmt::Return(None, ..) => {}
        Stmt::Expr(e, _, _, _) | Stmt::Transition(e) => collect_olds_expr(e, out),
        Stmt::Emit(em) => collect_olds_expr(&em.event, out),
        Stmt::On(o) => {
            for b in &o.body {
                collect_olds_stmt(b, out);
            }
        }
        Stmt::Loop(l) => {
            if let Some(it) = &l.iterable {
                collect_olds_expr(it, out);
            }
            for b in &l.body {
                collect_olds_stmt(b, out);
            }
        }
        Stmt::If(i) => {
            collect_olds_expr(&i.condition, out);
            for b in &i.then_body {
                collect_olds_stmt(b, out);
            }
            if let Some(eb) = &i.else_body {
                for b in eb {
                    collect_olds_stmt(b, out);
                }
            }
        }
        Stmt::Match(m) => {
            collect_olds_expr(&m.value, out);
            for arm in &m.arms {
                for b in &arm.body {
                    collect_olds_stmt(b, out);
                }
            }
        }
        Stmt::Break | Stmt::Continue => {}
        Stmt::Region(r) => {
            for b in &r.body {
                collect_olds_stmt(b, out);
            }
        }
    }
}

/// Collect `old(...)` addresses within a single expression.
fn collect_olds_expr<'a>(e: &'a Expr, out: &mut Vec<(usize, &'a Expr)>) {
    if let Expr::Old(inner) = e {
        let addr = &**inner as *const Expr as usize;
        out.push((addr, inner));
    }
    match e {
        Expr::Unary(_, x) | Expr::Old(x) => collect_olds_expr(x, out),
        Expr::Binary(_, l, r) => {
            collect_olds_expr(l, out);
            collect_olds_expr(r, out);
        }
        Expr::Call(c, args) => {
            collect_olds_expr(c, out);
            for a in args {
                collect_olds_expr(a, out);
            }
        }
        Expr::Field(b, _) | Expr::Index(b, _) => collect_olds_expr(b, out),
        Expr::MethodCall(b, _, args) => {
            collect_olds_expr(b, out);
            for a in args {
                collect_olds_expr(a, out);
            }
        }
        Expr::StructInit(_, fields) => {
            for (_, v) in fields {
                collect_olds_expr(v, out);
            }
        }
        Expr::List(items) => {
            for it in items {
                collect_olds_expr(it, out);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                collect_olds_expr(k, out);
                collect_olds_expr(v, out);
            }
        }
        Expr::Ok(Some(x)) | Expr::Err(Some(x)) | Expr::Some(Some(x)) => collect_olds_expr(x, out),
        _ => {}
    }
}
